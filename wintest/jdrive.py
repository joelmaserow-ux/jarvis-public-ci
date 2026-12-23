"""Drives the REAL jarvis.exe on a Windows runner (real desktop, real SendInput, real whisper, real Windows
speech clips) and records PASS/FAIL plus screenshots.

    python jdrive.py <suite: ui|voice|gate|measure> <Jarvis folder with jarvis.exe + model> <out dir>

Test hooks used (all environment variables, see src/testhook.rs):
  JARVIS_TEST_LOG    one line per app event          JARVIS_TEST_AUDIO  folder of WAVs = the fake microphone
  JARVIS_OVERLAY_IN_SHOTS=1  the pill stays visible to screenshots
The brain is a stub `claude` on PATH (stub_claude.py): no Claude account, no tokens.
"""
import ctypes, ctypes.wintypes as wt, json, os, re, shutil, struct, subprocess, sys, time, traceback

ctypes.windll.shcore.SetProcessDpiAwareness(2)
u32 = ctypes.windll.user32
HERE = os.path.dirname(os.path.abspath(__file__))
SUITE, EXE_DIR, OUT = sys.argv[1], os.path.abspath(sys.argv[2]), os.path.abspath(sys.argv[3])
EXE = os.path.join(EXE_DIR, "jarvis.exe")
# The version under test, read from Cargo.toml in the checkout (never hardcoded: 1.2.0 G1 failed on a stale "1.1.5").
VERSION = next((l.split("\"")[1] for l in open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "Cargo.toml"), encoding="utf-8") if l.startswith("version")), "")
SHOTS = os.path.join(OUT, "shots"); os.makedirs(SHOTS, exist_ok=True)
WORK = os.path.join(OUT, "work"); os.makedirs(WORK, exist_ok=True)
results = []
SW, SH = u32.GetSystemMetrics(0), u32.GetSystemMetrics(1)


def record(name, ok, detail="", shots=()):
    results.append({"test": name, "pass": bool(ok), "detail": detail, "shots": list(shots)})
    print(("PASS " if ok else "FAIL ") + name + ((": " + detail) if detail else ""), flush=True)
    return bool(ok)


# ---------------------------------------------------------------- screen + windows
import mss, mss.tools  # noqa: E402
_n = [0]


def shot(name, rect=None):
    _n[0] += 1
    p = os.path.join(SHOTS, f"{_n[0]:02d}-{name}.png")
    with mss.mss() as m:
        box = m.monitors[1] if rect is None else {"left": rect[0], "top": rect[1], "width": rect[2], "height": rect[3]}
        g = m.grab(box); mss.tools.to_png(g.rgb, g.size, output=p)
    return os.path.basename(p)


def pixels(rect):
    x, y, w, h = [int(v) for v in rect]
    with mss.mss() as m:
        g = m.grab({"left": x, "top": y, "width": max(1, w), "height": max(1, h)})
    return g.rgb  # r,g,b bytes


def lum_stats(rect):
    raw = pixels(rect)
    n = len(raw) // 3
    ls = [(0.299 * raw[i] + 0.587 * raw[i + 1] + 0.114 * raw[i + 2]) for i in range(0, len(raw), 3)]
    return {"mean": sum(ls) / max(1, n), "bright": sum(1 for v in ls if v > 200), "n": n}


def layer_windows():
    """Every Jarvis overlay window: title -> (left, top, right, bottom, visible)."""
    found = {}

    @ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)
    def cb(h, _):
        cls = ctypes.create_unicode_buffer(64); u32.GetClassNameW(h, cls, 64)
        if cls.value == "Jarvis.Layer":
            t = ctypes.create_unicode_buffer(64); u32.GetWindowTextW(h, t, 64)
            r = wt.RECT(); u32.GetWindowRect(h, ctypes.byref(r))
            found[t.value] = (r.left, r.top, r.right, r.bottom, bool(u32.IsWindowVisible(h)))
        return True
    u32.EnumWindows(cb, 0)
    return found


def win(title):
    w = layer_windows().get(title)
    return w if w and w[4] else None


def windows_of_pid(pid):
    out = []

    @ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)
    def cb(h, _):
        p = wt.DWORD(); u32.GetWindowThreadProcessId(h, ctypes.byref(p))
        if p.value == pid:
            cls = ctypes.create_unicode_buffer(64); u32.GetClassNameW(h, cls, 64)
            out.append((cls.value, bool(u32.IsWindowVisible(h))))
        return True
    u32.EnumWindows(cb, 0)
    return out


def find_window(sub):
    res = []

    @ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)
    def cb(h, _):
        n = u32.GetWindowTextLengthW(h)
        b = ctypes.create_unicode_buffer(n + 1); u32.GetWindowTextW(h, b, n + 1)
        if u32.IsWindowVisible(h) and sub.lower() in b.value.lower():
            r = wt.RECT(); u32.GetWindowRect(h, ctypes.byref(r)); res.append((h, (r.left, r.top, r.right, r.bottom)))
        return True
    u32.EnumWindows(cb, 0)
    return res[0] if res else None


# ---------------------------------------------------------------- real input (unmarked: looks like a hand)
def move(x, y):
    u32.SetCursorPos(int(x), int(y)); time.sleep(0.08)


def click(x, y, right=False):
    move(x, y)
    d, u = (0x0008, 0x0010) if right else (0x0002, 0x0004)
    u32.mouse_event(d, 0, 0, 0, 0); time.sleep(0.06); u32.mouse_event(u, 0, 0, 0, 0); time.sleep(0.15)


def drag(x1, y1, x2, y2, steps=14):
    move(x1, y1); u32.mouse_event(0x0002, 0, 0, 0, 0); time.sleep(0.1)
    for i in range(1, steps + 1):
        u32.SetCursorPos(int(x1 + (x2 - x1) * i / steps), int(y1 + (y2 - y1) * i / steps)); time.sleep(0.03)
    time.sleep(0.1); u32.mouse_event(0x0004, 0, 0, 0, 0); time.sleep(0.2)


def key_combo(*vks):
    for v in vks:
        u32.keybd_event(v, 0, 0, 0); time.sleep(0.03)
    for v in reversed(vks):
        u32.keybd_event(v, 0, 2, 0); time.sleep(0.03)


def ctrl_space():
    key_combo(0x11, 0x20)


def ctrl_d():
    key_combo(0x11, 0x44)


def tap(vk):
    key_combo(vk)


def type_keys(text):
    """Real key presses for letters and spaces (what a person typing into the box does)."""
    for c in text:
        vk = 0x20 if c == " " else ord(c.upper())
        u32.keybd_event(vk, 0, 0, 0); time.sleep(0.02); u32.keybd_event(vk, 0, 2, 0); time.sleep(0.03)


def type_text(text):
    """Real key presses for plain text (a hand typing)."""
    for ch in text:
        v = u32.VkKeyScanW(ord(ch))
        vk, shift = v & 0xFF, (v >> 8) & 1
        if shift:
            u32.keybd_event(0x10, 0, 0, 0)
        u32.keybd_event(vk, 0, 0, 0); time.sleep(0.02); u32.keybd_event(vk, 0, 2, 0)
        if shift:
            u32.keybd_event(0x10, 0, 2, 0)
        time.sleep(0.03)


def center(r):
    return (r[0] + r[2]) // 2, (r[1] + r[3]) // 2


# ---------------------------------------------------------------- the app under test
STUB_DIR = os.path.join(WORK, "stubbin"); os.makedirs(STUB_DIR, exist_ok=True)
with open(os.path.join(STUB_DIR, "claude.cmd"), "w") as f:
    f.write(f'@"{sys.executable}" "{os.path.join(HERE, "stub_claude.py")}" %*\r\n')


class App:
    def __init__(self, name, args=(), stub=None, exe=None, extra_env=None, in_shots=False, real=False):
        self.name = name
        self.log_path = os.path.join(WORK, f"{name}.log")
        self.audio = os.path.join(WORK, f"{name}-audio"); shutil.rmtree(self.audio, ignore_errors=True); os.makedirs(self.audio)
        self.stub_log = os.path.join(WORK, f"{name}-stub.log")
        script = os.path.join(WORK, f"{name}-stub.json")
        json.dump(stub or [{"say": "ok", "calls": []}], open(script, "w"))
        for p in (self.log_path, self.stub_log):
            if os.path.exists(p):
                os.remove(p)
        env = dict(os.environ, JARVIS_TEST_LOG=self.log_path, JARVIS_TEST_AUDIO=self.audio, PATH=STUB_DIR + os.pathsep + os.environ["PATH"], STUB_SCRIPT=script, STUB_LOG=self.stub_log,
                   ANTHROPIC_API_KEY="test-key-must-never-reach-claude-code")
        if in_shots:   # only where a test reads pixels: in real use the pill is hidden from Claude's captures, and
            env["JARVIS_OVERLAY_IN_SHOTS"] = "1"   # a pill that showed up in them (countdown text) would trip the drift check
        env.pop("JARVIS_CLAUDE", None)
        if real:   # Suite J: the real Claude Code, signed in with CLAUDE_CODE_OAUTH_TOKEN (CI secret), no stub on PATH
            env["PATH"] = os.environ["PATH"]
            env.pop("ANTHROPIC_API_KEY", None)
            env.pop("STUB_SCRIPT", None)
        env.update(extra_env or {})
        self.err = open(os.path.join(WORK, f"{name}.stderr.txt"), "wb")
        self.p = subprocess.Popen([exe or EXE, *args], cwd=os.path.dirname(exe or EXE), env=env, stdout=self.err, stderr=self.err)
        self.n_clips = 0

    def lines(self):
        try:
            raw = open(self.log_path, encoding="utf-8", errors="replace").read().splitlines()
        except OSError:
            return []
        out = []
        for l in raw:
            m = re.match(r"(\d+) (\S+) ?(.*)", l)
            if m:
                out.append((int(m.group(1)), m.group(2), m.group(3)))
        return out

    def find(self, event, contains=None, after=0):
        for i, (ms, ev, d) in enumerate(self.lines()):
            if i >= after and ev == event and (contains is None or contains.lower() in d.lower()):
                return i, ms, d
        return None

    def wait(self, event, contains=None, timeout=30, after=0):
        t0 = time.time()
        while time.time() - t0 < timeout:
            r = self.find(event, contains, after)
            if r:
                return r
            if self.p.poll() is not None:
                return None
            time.sleep(0.1)
        return None

    def mark(self):
        return len(self.lines())

    def wait_ready(self, model=True):
        t0 = time.time()
        while time.time() - t0 < 60 and not win("Jarvis pill"):
            time.sleep(0.2)
        if model:
            self.wait("voice", "Ready", 120)
        time.sleep(0.5)
        return win("Jarvis pill")

    def say(self, wav):
        """Queue a spoken clip on the fake microphone (it plays while listening)."""
        self.n_clips += 1
        dst = os.path.join(self.audio, f"{self.n_clips:03d}.wav")
        # Copy aside, then rename: the app takes a .wav the moment it sees it, which crashed shutil.copy's chmod (9zqi1).
        shutil.copyfile(wav, dst + ".part")
        os.replace(dst + ".part", dst)
        return dst

    def stub_text(self):
        try:
            return open(self.stub_log, encoding="utf-8").read()
        except OSError:
            return ""

    def stop(self):
        try:
            self.p.terminate(); self.p.wait(10)
        except Exception:
            subprocess.run(["taskkill", "/F", "/T", "/PID", str(self.p.pid)], capture_output=True)
        self.err.close()


# ---------------------------------------------------------------- real speech (Windows' own voices)
CLIPS = {"close": "Close three tabs.", "dismiss": "Dismiss Jarvis.", "dismissed": "You are dismissed.",
         "time": "What time is it?", "claude": "Open Claude Duet.",
         "long": "Find the cheapest flight to Melbourne next week, then compare it with the price for the following week, and write both numbers in a note.",
         "chatter": "Yeah so I was telling her that the meeting got moved to Thursday afternoon, and she said that is fine.",
         "command": "Open the calendar and add lunch with Sam at noon tomorrow."}


def make_clips():
    d = os.path.join(WORK, "clips"); os.makedirs(d, exist_ok=True)
    ps = ["Add-Type -AssemblyName System.Speech"]
    for i, (k, t) in enumerate(CLIPS.items()):
        v = "Microsoft David Desktop" if i % 2 == 0 else "Microsoft Zira Desktop"
        ps.append(f"$s = New-Object System.Speech.Synthesis.SpeechSynthesizer; try {{ $s.SelectVoice('{v}') }} catch {{}}; "
                  f"$fmt = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, [System.Speech.AudioFormat.AudioChannel]::Mono); "
                  f"$s.SetOutputToWaveFile('{os.path.join(d, k)}.wav', $fmt); $s.Speak('{t}'); $s.Dispose()")
    r = subprocess.run(["powershell", "-NoProfile", "-Command", "; ".join(ps)], capture_output=True, text=True)
    if r.returncode:
        print(r.stdout, r.stderr)
    return {k: os.path.join(d, k + ".wav") for k in CLIPS}


def start_form(title="Jarvis CI form", out_name="form-out.txt", left=None, help_title=None):
    out = os.path.join(WORK, out_name)
    open(out, "w").close()
    p = subprocess.Popen(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", os.path.join(HERE, "testform.ps1"),
                          "-Title", title, "-Out", out] + (["-Left", str(left)] if left is not None else []) + (["-HelpTitle", help_title] if help_title else []))
    t0 = time.time()
    while time.time() - t0 < 30 and not find_window(title):
        time.sleep(0.3)
    w = find_window(title)
    if w:
        l, t, r, b = w[1]
        click((l + r) // 2, (t + b) // 2)      # real focus in the text box
    return p, out


def start_keys(title="Jarvis CI keys", out_name="keys-out.txt"):
    out = os.path.join(WORK, out_name)
    open(out, "w").close()
    p = subprocess.Popen(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", os.path.join(HERE, "testkeys.ps1"), "-Title", title, "-Out", out])
    t0 = time.time()
    while time.time() - t0 < 30 and not find_window(title):
        time.sleep(0.3)
    w = find_window(title)
    if w:
        l, t, r, b = w[1]
        click((l + r) // 2, (t + b) // 2)
    return p, out


def form_text(out):
    try:
        return open(out, encoding="utf-8", errors="replace").read()
    except OSError:
        return ""



# ---------------------------------------------------------------- E5 helpers (on-screen drawings)
def drawing_state(app):
    """The newest 'drawings' log line as (count, [(kind, x, y, w, h)]), or None."""
    for ms, ev, d in reversed(app.lines()):
        if ev == "drawings":
            m = re.match(r"count=(\d+) items=(.*)", d)
            if m:
                items = [(k, int(a), int(b), int(c), int(e)) for k, a, b, c, e in re.findall(r"(\w+)@(-?\d+),(-?\d+),(\d+),(\d+)", m.group(2))]
                return int(m.group(1)), items
    return None


def wait_kinds(app, kinds, timeout=60):
    """Wait until the drawing layer holds every kind in `kinds`; returns the items."""
    t0 = time.time()
    while time.time() - t0 < timeout:
        st = drawing_state(app)
        if st and all(any(i[0] == k for i in st[1]) for k in kinds):
            return st[1]
        time.sleep(0.2)
    return None


def item_of(items, kind):
    return next((i for i in items if i[0] == kind), None)


def screen_raw():
    return pixels((0, 0, SW, SH))


def region_diff(base, rect, thresh=60):
    """How many pixels in rect differ from the baseline full-screen grab."""
    x, y, w, h = [int(v) for v in rect]
    x0, y0 = max(0, x), max(0, y)
    x1, y1 = min(SW, x + w), min(SH, y + h)
    if x1 <= x0 or y1 <= y0:
        return 0
    cur = pixels((x0, y0, x1 - x0, y1 - y0))
    n = 0
    for row in range(y1 - y0):
        a = (y0 + row) * SW * 3 + x0 * 3
        b = row * (x1 - x0) * 3
        for i in range(0, (x1 - x0) * 3, 3):
            if abs(base[a + i] - cur[b + i]) + abs(base[a + i + 1] - cur[b + i + 1]) + abs(base[a + i + 2] - cur[b + i + 2]) > thresh:
                n += 1
    return n


def red_count(rect):
    raw = pixels(rect)
    return sum(1 for i in range(0, len(raw), 3) if raw[i] > 190 and raw[i + 1] < 90 and raw[i + 2] < 90)


def npx(nx, ny):
    return {"x": nx, "y": ny}


def suite_parity_draw():
    """E5 (job 7wzey): Claude draws on the screen. The drawing layer is kept out of screenshots (that is what keeps the
    Confirm drift check calm); cases that read pixels turn that off with JARVIS_OVERLAY_IN_SHOTS=1 (in_shots=True)."""
    base = screen_raw()
    # E5a: text written on the desktop. Pixels prove it (layer visible to screenshots in this run mode).
    script = [{"say": "Writing.", "calls": [{"name": "write", "args": {"at": npx(0.3, 0.4), "text": "Yes, I can hear you"}}]}, {"say": "Done.", "calls": []}]
    app = App("draw-text", args=["run", "--prompt", "say it on the screen"], stub=script, in_shots=True)
    try:
        app.wait_ready(model=False)
        items = wait_kinds(app, ["text"])
        t = item_of(items or [], "text")
        time.sleep(0.6)
        diff = region_diff(base, (t[1], t[2], t[3], t[4])) if t else 0
        far = region_diff(base, (20, int(SH * 0.2), 120, 40))
        s = shot("E5a-text")
        record("E5a text written anywhere on the desktop is really drawn (pixels differ inside the text box)", bool(t) and diff > 60, f"item={t} changed_pixels={diff}", [s])
        record("E5a planted: an empty part of the desktop is untouched", far < 5, f"changed_pixels={far}")
    finally:
        app.stop()
    # E5a2: in normal mode the layer is NOT in screenshots (this is what keeps Claude's view and the drift check clean).
    app = App("draw-text-hidden", args=["run", "--prompt", "say it on the screen"], stub=script)
    try:
        app.wait_ready(model=False)
        items = wait_kinds(app, ["text"])
        t = item_of(items or [], "text")
        time.sleep(0.6)
        diff = region_diff(base, (t[1], t[2], t[3], t[4])) if t else 999
        record("E5a2 drawings and reply text never appear in screenshots in normal mode", bool(t) and diff < 25, f"item={t} changed_pixels={diff}")
    finally:
        app.stop()
    # E5b + E5c: circle, arrow, point and rectangle; hover shows the X; the X removes only that drawing.
    ww = int(SW * 0.3); wh = int(SH * 0.12)
    shapes = [{"circle": {"center": npx(0.2, 0.3), "radius_px": 60}},
              {"arrow": {"from": npx(0.45, 0.25), "to": npx(0.6, 0.35)}},
              {"point": {"at": npx(0.75, 0.3)}},
              {"box": {"bounds": {"x": int(SW * 0.15), "y": int(SH * 0.55), "width": ww, "height": wh}}}]
    script = [{"say": "Drawing.", "calls": [{"name": "annotate", "args": {"shapes": shapes}}]}, {"say": "Done.", "calls": []}]
    app = App("draw-shapes", args=["run", "--prompt", "draw some shapes"], stub=script, in_shots=True)
    try:
        app.wait_ready(model=False)
        items = wait_kinds(app, ["circle", "arrow", "point", "rect"])
        time.sleep(0.6)
        diffs = {k: region_diff(base, item_of(items, k)[1:]) if items else 0 for k in ("circle", "arrow", "point", "rect")}
        s = shot("E5b-shapes")
        record("E5b circle, arrow, point and rectangle are all drawn (pixels differ in each)", bool(items) and all(v > 30 for v in diffs.values()), f"changed_pixels={diffs}", [s])
        if items:
            box = item_of(items, "rect")
            circle = item_of(items, "circle")
            # planted negative: a click in the middle of a drawing (not on its X) removes nothing.
            k = app.mark()
            click(box[1] + box[3] // 2, box[2] + box[4] // 2)
            time.sleep(1.0)
            kept = drawing_state(app)
            removed = app.find("drawing_removed", after=k)
            record("E5c planted: a click on a drawing away from its X removes nothing", removed is None and kept and kept[0] >= 4, f"removed={removed} state={kept}")
            # hover shows the X
            k = app.mark()
            move(circle[1] + circle[3] // 2, circle[2] + circle[4] // 2)
            x = app.wait("drawing_x", None, 8, after=k)
            chip = win("Jarvis drawing x")
            record("E5c hovering a drawing shows its small X", bool(x) and bool(chip), f"{x} window={chip}")
            if x and chip:
                k = app.mark()
                click(*center(chip))
                gone = app.wait("drawing_removed", "shape=0", 8, after=k)
                time.sleep(0.8)
                st = drawing_state(app)
                kinds = sorted(i[0] for i in (st[1] if st else []))
                record("E5c clicking the X removes only that drawing (the circle goes, arrow, point and rectangle stay)",
                       bool(gone) and "circle" not in kinds and all(q in kinds for q in ("arrow", "point", "rect")), f"{gone} kinds={kinds}")
    finally:
        app.stop()
    # E5c planted 2: a click away from the X goes through to the window underneath.
    under, under_out = start_form("Jarvis CI under", "under-out.txt", left=SW - 560)
    other, other_out = start_form("Jarvis CI other", "other-out.txt", left=60)
    try:
        ow = find_window("Jarvis CI other")
        if ow:
            l, t, r, b = ow[1]; click((l + r) // 2, (t + b) // 2)
        uw = find_window("Jarvis CI under")
        l, t, r, b = uw[1]
        script = [{"say": "Drawing.", "calls": [{"name": "box", "args": {"bounds": {"x": l + 30, "y": t + 60, "width": r - l - 60, "height": b - t - 120}}}]}, {"say": "Done.", "calls": []}]
        app = App("draw-through", args=["run", "--prompt", "box the form"], stub=script)
        try:
            app.wait_ready(model=False)
            items = wait_kinds(app, ["rect"])
            time.sleep(0.5)
            click((l + r) // 2, (t + b) // 2)
            time.sleep(0.8)
            fg = ctypes.create_unicode_buffer(256); u32.GetWindowTextW(u32.GetForegroundWindow(), fg, 256)
            st = drawing_state(app)
            record("E5c planted: a click on a drawing (away from its X) passes through to the window below and keeps the drawing",
                   bool(items) and fg.value == "Jarvis CI under" and bool(st) and any(i[0] == "rect" for i in st[1]), f"foreground={fg.value!r} state={st}")
        finally:
            app.stop()
    finally:
        under.terminate(); other.terminate()
    # E5d: "clear drawings" removes everything with no Claude round trip; planted: another 'clear ...' request goes to Claude.
    for name, words, want_clear in [("draw-clear", "clear drawings", True), ("draw-clear-neg", "clear my downloads folder", False)]:
        script = [{"say": "Drawing.", "calls": [{"name": "annotate", "args": {"shapes": shapes}}]}, {"say": "Done.", "calls": []}]
        app = App(name, args=["run", "--prompt", "draw some shapes"], stub=script, extra_env={"JARVIS_TEST_STEER": f"14000|{words}"})
        try:
            app.wait_ready(model=False)
            wait_kinds(app, ["circle", "point"])
            t0 = time.time()
            cleared = False
            while time.time() - t0 < 40:
                st = drawing_state(app)
                if app.find("steer") and st and st[0] == 0:
                    cleared = True
                    break
                time.sleep(0.3)
            time.sleep(1.0)
            turns = app.stub_text().count("TURN ")
            if want_clear:
                record("E5d saying 'clear drawings' removes every drawing and the reply text, with no Claude round trip", cleared and turns == 2, f"cleared={cleared} claude_turns={turns}")
            else:
                st = drawing_state(app)
                record("E5d planted: 'clear my downloads folder' is not a drawing command (it goes to Claude, drawings stay)", (not cleared) and bool(st) and st[0] >= 4 and turns >= 3, f"cleared={cleared} state={st} claude_turns={turns}")
        finally:
            app.stop()
    # E5e: the reply is shown on screen as a text item (not on the pill) and restyled by a tool call and by an instant phrase.
    # 1.4.0 runs each action as soon as Claude writes it and shows the sentence after the reply's actions, so the
    # long wait is its own turn: the reply is on screen (white) for ~7 s before the restyle.
    script = [{"say": "Hello there my friend", "calls": [{"name": "wait", "args": {"ms": 100}}]},
              {"say": "", "calls": [{"name": "wait", "args": {"ms": 7000}}]},
              {"say": "", "calls": [{"name": "style", "args": {"color": "red", "size": "bigger"}}]},
              {"say": "", "calls": []}]
    app = App("draw-style", args=["run", "--prompt", "say hello"], stub=script, in_shots=True)
    try:
        app.wait_ready(model=False)
        # 1.2.0 shows "On it..." the instant a task starts; measure Claude's own reply, which replaces it.
        app.wait("reply", "Hello there", 60)
        items = wait_kinds(app, ["reply"], 60)
        time.sleep(0.5)
        r0 = item_of(items or [], "reply")
        before = red_count(r0[1:]) if r0 else -1
        s0 = shot("E5e-reply-before")
        st = app.wait("style", "size=28", 40)
        time.sleep(1.0)
        items2 = (drawing_state(app) or (0, []))[1]
        r1 = item_of(items2, "reply")
        after = red_count(r1[1:]) if r1 else -1
        s1 = shot("E5e-reply-after")
        rep = app.find("reply", "Hello there")
        record("E5e Claude's reply is drawn on screen as a text item, not on the pill", bool(r0) and bool(rep) and "Hello there" in rep[2], f"item={r0} log={rep}", [s0])
        record("E5e the text can be restyled by tool: red and bigger (pixels turn red, box grows)",
               bool(st) and bool(r1) and r0 and after > 25 and before < 5 and r1[3] > r0[3], f"red_before={before} red_after={after} before={r0} after={r1} style={st}", [s1])
    finally:
        app.stop()
    script = [{"say": "Hello there my friend", "calls": []}]
    for name, words, want in [("draw-style-voice", "make the text red", True), ("draw-style-neg", "make the text file", False)]:
        app = App(name, args=["run", "--prompt", "say hello"], stub=script, extra_env={"JARVIS_TEST_STEER": f"6000|{words}"})
        try:
            app.wait_ready(model=False)
            got = app.wait("style", "235", 30) if want else None
            time.sleep(8 if not want else 1.5)
            turns = app.stub_text().count("TURN ")
            if want:
                record("E5e saying 'make the text red' restyles at once with no Claude round trip", bool(got) and turns == 1, f"{got} claude_turns={turns}")
            else:
                record("E5e planted: 'make the text file' is an ordinary request (goes to Claude, no restyle)", app.find("style") is None and turns >= 2, f"claude_turns={turns}")
        finally:
            app.stop()
    # E5f: drawings and reply text on screen during an auto (send) step never cancel it. Normal mode, as in real use.
    script = [{"say": "Drawing.", "calls": [{"name": "circle", "args": {"center": npx(0.5, 0.5), "radius_px": 80}}]},
              {"say": "Sending now.", "calls": [{"name": "key", "args": {"chord": ["Ctrl", "Enter"]}}]},
              {"say": "Sent.", "calls": []}]
    app = App("draw-auto", args=["run", "--prompt", "draw then send it"], stub=script)
    try:
        app.wait_ready(model=False)
        rv = app.wait("pill", "countdown=Doing it in", 60)
        t0 = time.time()
        while time.time() - t0 < 25 and app.stub_text().count("TURN ") < 3:
            time.sleep(0.3)
        st = drawing_state(app)
        record("E5f a drawing and reply text on screen do not cancel an auto step (it shows 'Doing it in' and goes ahead)",
               rv is not None and app.stub_text().count("TURN ") >= 3 and bool(st) and st[0] >= 1, f"{rv} turns={app.stub_text().count('TURN ')} state={st}")
    finally:
        app.stop()


def suite_parity():
    """Suite E (job h47hq, Skydive parity in the Rust build). Each case is a real jarvis.exe on a real desktop with
    the scripted brain, so it proves the app's side of each item; what a real Claude would decide is not tested."""
    # E1 (#1 steer): words added mid-task reach Claude with the next results, on the SAME task (one Claude
    # process, no restart). JARVIS_TEST_STEER makes the exe call the same command() the voice path calls.
    form0, form0_out = start_form("Jarvis CI steer", "steer-out.txt")
    try:
        script = [{"say": "Working.", "calls": [{"name": "wait", "args": {"ms": 4000}}]},
                  {"say": "Typing.", "calls": [{"name": "text", "args": {"text": "steered"}}]},
                  {"say": "Done.", "calls": []}]
        app = App("parity-steer", args=["run", "--prompt", "write something"], stub=script,
                  extra_env={"JARVIS_TEST_STEER": "1500|make it bold too"})
        try:
            app.wait_ready(model=False)
            t0 = time.time()
            while time.time() - t0 < 40 and "steered" not in form_text(form0_out):
                time.sleep(0.3)
            stub = app.stub_text()
            turn1 = next((l for l in stub.splitlines() if l.startswith("TURN 1")), "")
            record("E1 words added mid-task join the SAME task at its next step (no restart, no new task)",
                   "make it bold too" in turn1 and "THIS task" in turn1 and stub.count("TURN 0 ") == 1 and "steered" in form_text(form0_out),
                   f"used={stub.count('TURN 0 ')} turn1={turn1[:300]!r}")
        finally:
            app.stop()
    finally:
        form0.terminate()
    # E7 (#7): a real mouse move pauses the running task and it carries on by itself, never ending it.
    form, form_out = start_form()
    try:
        script = [{"say": "Waiting.", "calls": [{"name": "wait", "args": {"ms": 6000}}]},
                  {"say": "Typing.", "calls": [{"name": "text", "args": {"text": "carried on"}}]},
                  {"say": "Done.", "calls": []}]
        app = App("parity-hold", args=["run", "--prompt", "wait then type"], stub=script,
                  extra_env={"JARVIS_TEST_INJECTED_IS_PHYSICAL": "1"})
        try:
            app.wait_ready(model=False)
            rv = app.wait("pill", "state=Working", 60)
            time.sleep(1.5)
            k = app.mark()
            # Relative mouse_event moves go through the input stream (SetCursorPos does not reach the hook).
            for i in range(12):
                u32.mouse_event(0x0001, 60 if i % 2 == 0 else -60, 0, 0, 0); time.sleep(0.05)
            paused = app.wait("pill", "state=Paused", 5, after=k)
            k2 = app.mark()
            back = app.wait("pill", "state=Working", 10, after=k2)
            t0 = time.time()
            while time.time() - t0 < 30 and "carried on" not in form_text(form_out):
                time.sleep(0.3)
            stub = app.stub_text()
            record("E7 the user's mouse PAUSES a running task (never ends it) and it carries on by itself",
                   bool(rv and paused and back) and "carried on" in form_text(form_out) and "Paused: the user took" in stub,
                   f"working={bool(rv)} paused={bool(paused)} back={bool(back)} form={form_text(form_out)!r}")
            record("E11 every Claude turn starts with the local date and time", "note='Now: " in stub, stub[:300])
        finally:
            app.stop()
        open(form_out, "w").close()
        # E8 (#8): a send key (Ctrl+Enter) shows a visible 'Doing it in Ns' pause, then goes ahead with no click.
        script = [{"say": "Sending.", "calls": [{"name": "key", "args": {"chord": ["Ctrl", "Enter"]}}]}, {"say": "Sent.", "calls": []}]
        app = App("parity-auto", args=["run", "--prompt", "send it"], stub=script)
        try:
            app.wait_ready(model=False)
            rv = app.wait("pill", "countdown=Doing it in", 60)
            t0 = time.time()
            while time.time() - t0 < 20 and "TURN 1" not in app.stub_text():
                time.sleep(0.3)
            record("E8 send/delete/purchase pause visibly ('Doing it in Ns') then go ahead without a click",
                   rv is not None and "TURN 1" in app.stub_text(), f"{rv}")
        finally:
            app.stop()
        # E8b planted fail: a typed shell command still waits for a click and never goes by itself.
        script = [{"say": "Typing it.", "calls": [{"name": "text", "args": {"text": "rm -rf test"}}]}, {"say": "Done.", "calls": []}]
        app = App("parity-shell", args=["run", "--prompt", "type the remove command"], stub=script)
        try:
            app.wait_ready(model=False)
            rv = app.wait("pill", "countdown=Auto-cancels", 60)
            time.sleep(12)
            # The form may still hold earlier cases' text; what matters is that the command was never typed.
            record("E8b a typed shell command is never auto-run (needs Confirm)", rv is not None and "rm -rf" not in form_text(form_out), f"{rv} form={form_text(form_out)!r}")
        finally:
            app.stop()
        open(form_out, "w").close()
    finally:
        form.terminate()
    # E6 + Joel's 18 Dec repro: 'Instagram' in front, then 'go into Discord and message Alan' must land in Discord.
    # Side by side (they must not overlap, or the click meant for Instagram lands in Discord).
    dc, dc_out = start_form("Discord CI", "dc-out.txt", left=SW - 560)
    ig, ig_out = start_form("Instagram CI", "ig-out.txt", left=60)
    ig_w = find_window("Instagram CI")
    if ig_w:
        l, t, r, b = ig_w[1]; click((l + r) // 2, (t + b) // 2)
    fg = ctypes.create_unicode_buffer(256); u32.GetWindowTextW(u32.GetForegroundWindow(), fg, 256)
    record("E6a setup: Instagram is the window in front before the ask", fg.value == "Instagram CI", fg.value)
    try:
        script = [{"say": "Switching to Discord.", "calls": [{"name": "semantic_action", "args": {"intent": "focus_window", "target": "Discord CI", "expected_effect": "Discord CI is in front"}}]},
                  {"say": "Typing.", "calls": [{"name": "text", "args": {"text": "hi Alan"}}]},
                  {"say": "Done.", "calls": []}]
        app = App("parity-discord", args=["run", "--prompt", "go into Discord and message Alan"], stub=script)
        try:
            app.wait_ready(model=False)
            t0 = time.time()
            while time.time() - t0 < 40 and "hi Alan" not in form_text(dc_out):
                time.sleep(0.3)
            s = shot("E6-discord")
            stub = app.stub_text()
            record("E6 repro (Joel 18 Dec): Instagram in front, 'go into Discord and message Alan' ends in Discord, never Instagram",
                   "hi Alan" in form_text(dc_out) and "hi Alan" not in form_text(ig_out),
                   f"discord={form_text(dc_out)!r} instagram={form_text(ig_out)!r}", [s])
            # #14: seconds per step on the app's side (screenshot, act, re-capture), with a zero-delay scripted brain.
            ts = [ms for ms, ev, d in app.lines() if ev == "brain_text"]
            gaps = [round((b - a) / 1000, 2) for a, b in zip(ts, ts[1:])]
            record("E14 MEASURE app-side seconds per step (no Claude time included)", len(gaps) >= 2, f"steps={gaps}")
            record("E6b every screenshot tells Claude which window is in front", "Window in front now: Instagram CI" in stub and "Window in front now: Discord CI" in stub, stub[:600])
        finally:
            app.stop()
    finally:
        ig.terminate(); dc.terminate()
    # E9 (#9): the pill opens top-centre, a drag near the top snaps to a top corner, and it is still there after a restart.
    store = os.path.join(WORK, "pill-store.txt")
    if os.path.exists(store):
        os.remove(store)
    app = App("parity-pill", in_shots=True, extra_env={"JARVIS_TEST_PILL_STORE": store})
    try:
        p = app.wait_ready(model=False)
        centred = bool(p) and abs(center(p)[0] - SW // 2) < 40
        if p:
            drag(*center(p), SW - 150, center(p)[1] + 10)
        time.sleep(1)
        p2 = win("Jarvis pill")
        snapped = bool(p2) and SW - p2[2] < 60 and p2[1] < 80
    finally:
        app.stop()
    app = App("parity-pill2", in_shots=True, extra_env={"JARVIS_TEST_PILL_STORE": store})
    try:
        p3 = app.wait_ready(model=False)
        s = shot("E9-pill-remembered")
        kept = bool(p3) and SW - p3[2] < 60 and p3[1] < 80
        record("E9 pill opens top-centre, snaps to the top-right corner when dragged there, and is still there after a restart",
               centred and snapped and kept, f"first={p} dropped={p2} restarted={p3} store={open(store).read() if os.path.exists(store) else None!r}", [s])
    finally:
        app.stop()
    # E10 (#10): settings.toml picks the model speed and adds standing instructions to every task.
    sfile = os.path.join(WORK, "settings.toml")
    open(sfile, "w", encoding="utf-8").write('model = "fast"\ninstructions = "Always reply in British English."\n')
    app = App("parity-settings", args=["run", "--prompt", "say hi"], stub=[{"say": "Hi.", "calls": []}],
              extra_env={"JARVIS_TEST_SETTINGS": sfile})
    try:
        app.wait_ready(model=False)
        t0 = time.time()
        while time.time() - t0 < 30 and "TURN 0" not in app.stub_text():
            time.sleep(0.3)
        st = app.stub_text()
        record("E10 settings: 'fast' runs the default brain, Claude Sonnet (Joel 18 Dec: smarter), and the standing instructions go with the task",
               "--model sonnet" in st and "Always reply in British English." in st, st[:500])
    finally:
        app.stop()
    # E10a (#10): the Settings window has real controls. Click and type in it; settings.toml gets the choices;
    # the very next task (no restart) runs the chosen model with the instructions; the new shortcut works, the old one does not.
    sfile = os.path.join(WORK, "settings-ui.toml")
    open(sfile, "w", encoding="utf-8").write('model = "fast"\n')
    clips = make_clips()
    app = App("parity-setui", stub=[{"say": "It is noon.", "calls": []}], in_shots=True,
              extra_env={"JARVIS_TEST_SETTINGS": sfile})
    try:
        pill = app.wait_ready()
        px, py = center(pill)
        click(px, py, right=True)
        t0 = time.time()
        while time.time() - t0 < 5 and not win("Jarvis menu"):
            time.sleep(0.1)
        m = win("Jarvis menu")
        if m:
            click(m[0] + 120, m[1] + 6 + 34 + 17)   # item 2: Settings
        got = app.wait("settings_ctl", "close=", 10)
        ctl = {}
        for _, ev, d in app.lines():
            if ev == "settings_ctl" and "=" in d:
                name, rect = d.split("=", 1)
                ctl[name] = [int(v) for v in rect.split(",")]

        def hit(name):
            r = ctl[name]
            click(r[0] + r[2] // 2, r[1] + r[3] // 2)
            time.sleep(0.3)
        record("E10a the Settings window opens from the menu with clickable controls", bool(got) and "instructions" in ctl and "speed:fast" in ctl, f"controls={sorted(ctl)}")
        if ctl:
            hit("model:smartest"); hit("speed:fast"); hit("shortcut:ctrl+alt+j")
            hit("instructions"); time.sleep(0.4)
            type_text("Always reply in British English.")
            time.sleep(0.6)
            sw = win("Jarvis settings")
            s = shot("E10a-settings", sw and (sw[0], sw[1], sw[2] - sw[0], sw[3] - sw[1]))
            hit("close")
            saved = open(sfile, encoding="utf-8").read()
            record("E10a settings.toml has the model speed, action speed, shortcut and typed instructions",
                   'model = "smartest"' in saved and 'action_speed = "fast"' in saved and 'shortcut = "ctrl+alt+j"' in saved
                   and "Always reply in British English." in saved, saved, [s])
            k = app.mark()
            ctrl_space()
            old_dead = app.wait("toggle", None, 3, after=k) is None
            k = app.mark()
            key_combo(0x11, 0x12, 0x4A)
            new_works = app.wait("toggle", None, 5, after=k) is not None and app.wait("listen", "on", 5, after=k) is not None
            hinted = app.find("view", "Ctrl+Alt+J") is not None
            record("E10a the new shortcut opens the box, the old one no longer does, and the pill hint names the new one",
                   old_dead and new_works and hinted, f"old_dead={old_dead} new_works={new_works} hint={hinted}")
            app.say(clips["time"])
            t0 = time.time()
            while time.time() - t0 < 60 and "TURN 0" not in app.stub_text():
                time.sleep(0.3)
            st = app.stub_text()
            record("E10a the next task (no restart) runs the chosen model with the typed instructions",
                   "--model opus" in st and "Always reply in British English." in st, st[:400])
    finally:
        app.stop()
    # E10b (#10): the action speed changes how long the pointer takes to arrive and how fast text is typed.
    timings = {}
    for speed in ("deliberate", "fast"):
        open(sfile, "w", encoding="utf-8").write(f'action_speed = "{speed}"\n')
        form, form_out = start_form(f"Jarvis CI speed {speed}")
        try:
            script = [{"say": "Clicking.", "calls": [{"name": "click", "args": {"target": {"point": {"x": 0.5, "y": 0.5}}}}]},
                      {"say": "Typing.", "calls": [{"name": "text", "args": {"text": "hello speed test"}}]},
                      {"say": "Done.", "calls": []}]
            app = App(f"parity-speed-{speed}", args=["run", "--prompt", "click and type"], stub=script, extra_env={"JARVIS_TEST_SETTINGS": sfile})
            try:
                app.wait_ready(model=False)
                mv = app.wait("act_move", None, 40)
                ty = app.wait("act_type", "chars=16", 40)
                timings[speed] = (int(re.search(r"ms=(\d+)", mv[2]).group(1)) if mv else None,
                                  int(re.search(r"ms=(\d+)", ty[2]).group(1)) if ty else None)
            finally:
                app.stop()
        finally:
            form.terminate()
    d, f = timings.get("deliberate", (None, None)), timings.get("fast", (None, None))
    record("E10b action speed: pointer move and typing take less time on Fast than on Deliberate (timings logged)",
           None not in d and None not in f and f[0] < d[0] and f[1] < d[1] and d[0] >= 300 and d[1] >= 400,
           f"deliberate move/type ms={d} fast move/type ms={f}")
    # E10c (#10) planted: bad values in settings.toml fall back to the normal settings with a plain note, the app still runs.
    for name, text, want in [("parity-badvalue", 'shortcut = "ctrl+banana"\naction_speed = "warp"\n', "not one Jarvis knows"),
                             ("parity-badfile", "shortcut = ===\n", "could not be read")]:
        open(sfile, "w", encoding="utf-8").write(text)
        app = App(name, extra_env={"JARVIS_TEST_SETTINGS": sfile})
        try:
            app.wait_ready(model=False)
            note = app.wait("settings_note", want, 15)
            k = app.mark()
            ctrl_space()
            works = app.wait("toggle", None, 5, after=k) is not None
            record(f"E10c planted: {name} falls back to Ctrl+Space and normal speed with a plain note", bool(note) and works, f"note={note and note[2]!r} ctrl_space_works={works}")
        finally:
            app.stop()
    # E12 (#12): open_help presses F1 in the app in front and the help window it shows reaches the next Claude turn.
    for name, with_help, title in [("parity-help", True, "Jarvis CI helpform"), ("parity-nohelp", False, "Jarvis CI plainform")]:
        form, form_out = start_form(title, help_title="Jarvis CI Help Viewer" if with_help else None)
        try:
            script = [{"say": "Opening help.", "calls": [{"name": "open_help", "args": {"topic": "bold"}}]}, {"say": "Done.", "calls": []}]
            app = App(name, args=["run", "--prompt", "learn this app"], stub=script)
            try:
                app.wait_ready(model=False)
                t0 = time.time()
                while time.time() - t0 < 40 and "TURN 1" not in app.stub_text():
                    time.sleep(0.3)
                st = app.stub_text()
                turn1 = next((l for l in st.splitlines() if l.startswith("TURN 1")), "")
                opened = find_window("Jarvis CI Help Viewer") is not None
                alive = app.p.poll() is None
                if with_help:
                    record("E12 open_help presses F1, the help window opens and its title reaches the next Claude turn",
                           opened and "Jarvis CI Help Viewer" in turn1, f"opened={opened} turn1={turn1[:400]!r}")
                else:
                    record("E12b planted: open_help on an app with no help says plainly 'No help found' and does not crash",
                           (not opened) and "No help found" in turn1 and alive, f"opened={opened} alive={alive} turn1={turn1[:400]!r}")
            finally:
                app.stop()
        finally:
            form.terminate()
    # E13 (#13): a Claude plan limit shows on the pill with the reset time and Claude's words; planted: other errors don't.
    for name, err, want in [("parity-limit", "Claude AI usage limit reached|1797584700", True),
                            ("parity-other", "Some other failure", False)]:
        app = App(name, args=["run", "--prompt", "do a thing"], stub=[{"error": err}])
        try:
            app.wait_ready(model=False)
            got = app.wait("usage_notice", "out of usage", 30)
            if want:
                record("E13 a Claude plan limit shows plainly with its reset time and Claude's own words",
                       bool(got) and "Resets" in got[2] and "usage limit reached" in got[2], f"{got}")
            else:
                record("E13b planted: an ordinary error is not shown as a plan limit", got is None, f"{got}")
        finally:
            app.stop()
    suite_parity_box()


def suite_parity_box():
    """Items 2-4 (job 7wzey): the one box for talk or type, acting while the person is still talking, and
    ignoring talk that is not meant for Jarvis."""
    clips = make_clips()
    # E2 (#2): Ctrl+D switches talk and type while the box is open, the draft is kept, and Ctrl+D is NOT taken
    # from other apps while the box is closed.
    keys, keys_out = start_keys()
    app = App("parity-box", stub=[{"say": "ok", "calls": []}], in_shots=True)
    try:
        app.wait_ready()
        before = form_text(keys_out).count("ctrl+d")
        ctrl_d(); time.sleep(0.8)
        got = form_text(keys_out).count("ctrl+d")
        record("E2c planted: Ctrl+D with Jarvis's box closed still reaches the other app", got == before + 1 and app.find("box_hotkey", "on") is None,
               f"before={before} after={got} hotkey_log={app.find('box_hotkey')}")
        k = app.mark()
        ctrl_space()
        opened = app.wait("listen", "on", 10, after=k)
        hk = app.wait("box_hotkey", "on", 5, after=k)
        k = app.mark()
        ctrl_d()
        typing = app.wait("box", "typing", 10, after=k)
        s1 = shot("E2-typing")
        time.sleep(0.5)
        type_keys("hello there")
        d1 = app.wait("draft", "hello there", 10, after=k)
        k = app.mark()
        ctrl_d()
        voice = app.wait("box", "voice", 10, after=k)
        mic_back = app.wait("mic", "on", 10, after=k)
        s2 = shot("E2-voice")
        k = app.mark()
        ctrl_space(); closed = app.wait("listen", "off", 10, after=k)
        off_hk = app.wait("box_hotkey", "off", 5, after=k)
        k = app.mark()
        ctrl_space(); reopened = app.wait("listen", "on", 10, after=k)
        k = app.mark()
        ctrl_d()
        typing2 = app.wait("box", "typing", 10, after=k)
        v = app.wait("view", "hello there", 10, after=k)
        s3 = shot("E2-draft-back")
        record("E2 Ctrl+D switches voice and typing, the typed draft is kept across the switch and a close/reopen, and the hint says so",
               all([opened, hk, typing, d1, voice, mic_back, closed, reopened, typing2, v]),
               f"opened={opened} hk={hk} typing={typing} draft={d1} voice={voice} mic={mic_back} closed={closed} reopened={reopened} typing2={typing2} view={v}", [s1, s2, s3])
        record("E2b Ctrl+D is released when the box closes", bool(off_hk), f"{off_hk}")
        keys_before = form_text(keys_out).count("ctrl+d")
        tap(0x1B); time.sleep(0.8)
        ctrl_d(); time.sleep(0.8)
        record("E2d planted: after the box closes (Escape) Ctrl+D reaches the other app again", form_text(keys_out).count("ctrl+d") == keys_before + 1,
               f"before={keys_before} after={form_text(keys_out).count('ctrl+d')}")
    finally:
        app.stop(); keys.terminate()
    # E1b (#1 gap): text typed into the box and sent with Enter WHILE a task runs joins that task at its next step.
    script = [{"say": "Working.", "calls": [{"name": "wait", "args": {"ms": 8000}}]}, {"say": "Done.", "calls": []}]
    app = App("parity-typed", args=["run", "--prompt", "write something"], stub=script)
    try:
        app.wait_ready()
        app.wait("pill", "state=Working", 60)
        time.sleep(1)
        k = app.mark()
        ctrl_space(); app.wait("listen", "on", 10, after=k)
        k = app.mark()
        ctrl_d(); typing = app.wait("box", "typing", 10, after=k)
        time.sleep(0.5)
        tap(0x0D); time.sleep(1)
        blank_sent = app.find("typed_sent") is not None
        type_keys("make it bold too"); time.sleep(0.3)
        tap(0x0D)
        sent = app.wait("typed_sent", "make it bold too", 10, after=k)
        t0 = time.time()
        while time.time() - t0 < 40 and "TURN 1" not in app.stub_text():
            time.sleep(0.3)
        stub = app.stub_text()
        turn1 = next((l for l in stub.splitlines() if l.startswith("TURN 1")), "")
        record("E1b typed words sent with Enter mid-task join the SAME task at its next step (one START)",
               bool(typing and sent) and "make it bold too" in turn1 and "THIS task" in turn1 and stub.count("TURN 0 ") == 1,
               f"typing={typing} sent={sent} used={stub.count('TURN 0 ')} turn1={turn1[:300]!r}")
        record("E1c planted: Enter on an empty box sends nothing", not blank_sent)
    finally:
        app.stop()
    # E3 (#3): a long spoken sentence starts the task BEFORE the person finishes, the rest joins as a steer, one task only.
    script = [{"say": "Working.", "calls": [{"name": "wait", "args": {"ms": 14000}}]}, {"say": "Done.", "calls": []}]
    app = App("parity-early", stub=script)
    try:
        app.wait_ready()
        k = app.mark()
        ctrl_space(); app.wait("listen", "on", 10, after=k)
        k = app.mark()
        app.say(clips["long"])
        early = app.wait("early", "task", 90, after=k)
        final = app.wait("heard", "melbourne", 120, after=k)
        t0 = time.time()
        while time.time() - t0 < 60 and "TURN 1" not in app.stub_text():
            time.sleep(0.3)
        stub = app.stub_text()
        turn1 = next((l for l in stub.splitlines() if l.startswith("TURN 1")), "")
        record("E3 the task starts from an interim reading before the sentence is over; the rest joins it as a steer, never a second task",
               bool(early and final) and early[1] < final[1] and stub.count("TURN 0 ") == 1 and "THIS task" in turn1,
               f"early={early} final={final} used={stub.count('TURN 0 ')} turn1={turn1[:300]!r}")
    finally:
        app.stop()
    # E4 (#4): background talk is ignored with a note and starts nothing; planted: a short question and a clear command are not.
    app = App("parity-ignore", stub=[{"say": "ok", "calls": []}])
    try:
        app.wait_ready()
        k = app.mark()
        ctrl_space(); app.wait("listen", "on", 10, after=k)
        time.sleep(4)   # past the 3 s after opening when everything counts as for Jarvis
        k = app.mark()
        app.say(clips["chatter"])
        ign = app.wait("ignored", "Ignored", 120, after=k)
        time.sleep(1)
        record("E4 background chatter is ignored with a pill note and starts no task", bool(ign) and app.find("claude", None, k) is None and "TURN " not in app.stub_text(),
               f"ignored={ign} claude={app.find('claude', None, k)} stub={app.stub_text()[:120]!r}")
        k = app.mark()
        app.say(clips["time"])
        cl = app.wait("claude", None, 120, after=k)
        time.sleep(3)
        # 1.4.0 (Joel 18 Dec 2026 11:12pm, Claude tasks ~1.5 s): a whole short question may now start at the first
        # pause ("early"); what must hold is ONE task, never a second one or a correction for the same words.
        record("E3b planted: a short question is one task, not duplicated and not corrected",
               bool(cl) and sum(1 for _, e, _ in app.lines()[k:] if e == "claude") == 1,
               f"claude={cl} early={app.find('early', None, k)}")
        k = app.mark()
        app.say(clips["command"])
        cmd = app.wait("claude", "calendar", 120, after=k)
        record("E4b planted: a clear command is NOT ignored", bool(cmd) and app.find("ignored", "Ignored", k) is None, f"claude={cmd}")
    finally:
        app.stop()

    suite_parity_draw()


# ---------------------------------------------------------------- suites
def suite_ui():
    clips = make_clips()
    app = App("ui", stub=[{"say": "It is noon.", "calls": []}], in_shots=True)
    try:
        pill = app.wait_ready()
        s = shot("01-pill-idle", pill and (pill[0] - 20, pill[1] - 10, pill[2] - pill[0] + 40, pill[3] - pill[1] + 20))
        record("U0 jarvis.exe started, pill window up", pill is not None, str(pill), [s])
        if not pill:
            return
        w, h = pill[2] - pill[0], pill[3] - pill[1]
        cx = (pill[0] + pill[2]) / 2
        record("U1 pill is the compact 360x40 capsule, top-centre", abs(w - 360) <= 2 and abs(h - 40) <= 2 and abs(cx - SW / 2) <= 4 and pill[1] <= 60,
               f"pill {pill} screen {SW}x{SH}")
        st = lum_stats((pill[0] + 4, pill[1] + 4, w - 8, h - 8))
        record("U2 pill is drawn and dark (pixel sample)", st["mean"] < 90 and st["bright"] > 15, f"mean luminance {st['mean']:.0f}, bright text pixels {st['bright']}")
        # menu clear of the pill
        px, py = center(pill)
        click(px, py, right=True)
        t0 = time.time()
        while time.time() - t0 < 5 and not win("Jarvis menu"):
            time.sleep(0.1)
        m = win("Jarvis menu")
        pill = win("Jarvis pill")
        s = shot("02-menu", (min(pill[0], m[0]) - 10, pill[1] - 10, max(pill[2], m[2]) - min(pill[0], m[0]) + 20, m[3] - pill[1] + 20) if m else None)
        overlap = m and not (m[2] <= pill[0] or m[0] >= pill[2] or m[3] <= pill[1] or m[1] >= pill[3])
        record("U3 right-click menu opens clear of the pill (screen coordinates)", bool(m) and not overlap and m[1] >= pill[3],
               f"menu {m} pill {pill}", [s])
        if m:
            ms = lum_stats((m[0] + 4, m[1] + 4, m[2] - m[0] - 8, m[3] - m[1] - 8))
            record("U3b menu is dark (pixel sample)", ms["mean"] < 90, f"mean luminance {ms['mean']:.0f}")
        click(150, SH - 150)    # click anywhere else closes it
        time.sleep(0.6)
        record("U3c clicking elsewhere closes the menu", win("Jarvis menu") is None)
        # tap to listen
        pill = win("Jarvis pill"); k = app.mark()
        click(pill[0] + 24, pill[1] + 20)
        r = app.wait("listen", "on", 5, after=k)
        v = app.wait("view", "Listening", 5, after=k)
        s = shot("03-listening", (pill[0] - 10, pill[1] - 10, 380, 60))
        record("U4 tap on the pill -> listening state (pill says Listening)", bool(r and v), f"listen={r} view={v}", [s])
        # heard text on the pill (real speech through the fake mic)
        k = app.mark()
        app.say(clips["time"])
        hrd = app.wait("heard", None, 90, after=k)
        view = app.wait("view", "“", 10, after=k)
        pill = win("Jarvis pill")
        t_heard = time.time()
        st = lum_stats((pill[0] + 130, pill[1] + 6, 160, 28)) if pill else {"bright": 0}
        s = shot("04-heard-text", (pill[0] - 10, pill[1] - 10, 380, 60) if pill else None)
        record("U5 spoken words (Windows voice -> whisper) are shown on the pill", bool(hrd and view and "time" in hrd[2].lower() and "time" in view[2].lower()),
               f"heard={hrd and hrd[2]!r} view={view and view[2]!r} text pixels={st['bright']}", [s])
        record("U5b the pill actually has light text pixels in its field", st["bright"] > 25, f"{st['bright']} bright px")
        # the sentence went to Claude (stub), and the stub never saw an API key
        t0 = time.time()
        while time.time() - t0 < 30 and "TURN 0" not in app.stub_text():
            time.sleep(0.3)
        stub = app.stub_text()
        record("U6 non-instant sentence goes to Claude Code (stub); no API key reaches it (subscription only)",
               "TURN 0" in stub and "api_key_in_env=False" in stub, stub.strip().splitlines()[0][:160] if stub else "no stub start")
        click(pill[0] + 24, pill[1] + 20)    # listening off
        app.wait("listen", "off", 5)
        # drag stays put
        time.sleep(1.0)
        pill = win("Jarvis pill"); x0, y0 = pill[0], pill[1]
        drag(*center(pill), center(pill)[0] + 250, center(pill)[1] + 150)
        time.sleep(0.8)
        p1 = win("Jarvis pill")
        ok1 = abs(p1[0] - (x0 + 250)) <= 4 and abs(p1[1] - (y0 + 150)) <= 4
        ctrl_space(); app.wait("listen", "on", 5, after=app.mark() - 1); time.sleep(1.5)
        ctrl_space(); time.sleep(1.5)
        p2 = win("Jarvis pill")
        s = shot("05-dragged", (p2[0] - 20, p2[1] - 20, 400, 80))
        record("U7 dragged pill lands where dropped and stays put through state changes",
               ok1 and abs(p2[0] - p1[0]) <= 1 and abs(p2[1] - p1[1]) <= 1 and p2[0] != x0,
               f"start {(x0, y0)} dropped {p1[:2]} after toggles {p2[:2]}", [s])
        logged = [d for _, e, d in app.lines() if e == "pill"][-1]
        mm = re.search(r"bounds=(-?\d+),(-?\d+),", logged)
        record("U7b the app's own idea of the position matches the window", bool(mm) and abs(int(mm.group(1)) - p2[0]) <= 1 and abs(int(mm.group(2)) - p2[1]) <= 1, logged)
    finally:
        app.stop()


def suite_voice():
    clips = make_clips()
    form, form_out = start_form()
    app = App("voice", stub=[{"say": "Done.", "calls": []}])
    try:
        pill = app.wait_ready()
        record("V0 jarvis.exe started with the speech model loaded", pill is not None and app.find("voice", "Ready") is not None)
        if not pill:
            return
        k = app.mark()
        ctrl_space()
        record("V1 Ctrl+Space (real SendInput) turns listening on", app.wait("toggle", None, 5, after=k) is not None and app.wait("listen", "on", 5, after=k) is not None)
        # 'Close three tabs' routes to the instant command (no Claude)
        k = app.mark()
        app.say(clips["close"])
        hrd = app.wait("heard", None, 90, after=k)
        fast = app.wait("fast", None, 20, after=k)
        record("V2 'close three tabs' (spoken) routes to the instant command ctrl+w x3",
               bool(hrd and fast and "ctrl+w" in fast[2].lower() and "repeat: 3" in fast[2].lower()),
               f"heard={hrd and hrd[2]!r} fast={fast and fast[2][:120]!r}")
        record("V2b ...and not to Claude", app.find("claude", None, k) is None)
        # a normal sentence reaches Claude (stub)
        k = app.mark()
        app.say(clips["time"])
        cl = app.wait("claude", None, 90, after=k)
        record("V3 a normal sentence is handed to Claude Code", bool(cl and "time" in cl[2].lower()), f"{cl}")
        # dismiss phrase ends listening
        k = app.mark()
        app.say(clips["dismiss"])
        off = app.wait("listen", "off", 90, after=k)
        hd = app.find("heard", "Dismissed", k)
        record("V4 spoken 'Dismiss Jarvis' ends listening", bool(off and hd), f"listen off={off} heard={hd}")
        late = app.say(clips["time"])
        time.sleep(8)
        record("V5 after dismiss the mic is really closed (a later clip is never consumed)", os.path.exists(late) and app.find("audio_clip", os.path.basename(late)) is None)
        # take the unheard clip away now, so it is not heard when listening comes back on for V6
        if os.path.exists(late):
            os.remove(late)
        # second dismiss phrase, fresh listening
        k = app.mark()
        ctrl_space()
        app.wait("listen", "on", 5, after=k)
        k = app.mark()
        app.say(clips["dismissed"])
        off = app.wait("listen", "off", 120, after=k)
        record("V6 spoken 'You are dismissed' also ends listening", off is not None)
        # open Claude Duet
        k = app.mark()
        ctrl_space(); app.wait("listen", "on", 5, after=k)
        k = app.mark()
        app.say(clips["claude"])
        fast = app.wait("fast", None, 90, after=k)
        record("V7 'open Claude Duet' (misheard-tolerant) routes to the Launch command", bool(fast and "launch" in fast[2].lower() and "claude" in fast[2].lower()), f"{fast and fast[2][:140]}")
        s = shot("06-voice-end")
    finally:
        app.stop()
        try:
            form.terminate()
        except Exception:
            pass


def suite_gate():
    # console + subsystem
    exe_bytes = open(EXE, "rb").read(4096)
    pe = struct.unpack_from("<I", exe_bytes, 0x3C)[0]
    subsystem = struct.unpack_from("<H", exe_bytes, pe + 24 + 68)[0]
    r = subprocess.run([EXE, "--version"], capture_output=True, text=True, timeout=30)
    record("G1 windows subsystem (no console window) and --version still prints", subsystem == 2 and "jarvis " + VERSION in r.stdout, f"subsystem={subsystem} stdout={r.stdout.strip()!r}")
    form, form_out = start_form()
    try:
        # --- Confirm gate: a destructive typed command waits for Confirm
        script = [{"say": "Typing it.", "calls": [{"name": "text", "args": {"text": "rm -rf test"}}]}, {"say": "Done.", "calls": []}]
        app = App("gate-confirm", args=["run", "--prompt", "type the remove command"], stub=script)
        try:
            app.wait_ready(model=False)
            ws = windows_of_pid(app.p.pid)
            record("G2 no console window belongs to jarvis.exe", not any(c == "ConsoleWindowClass" for c, _ in ws), str(sorted(set(ws))))
            rv = app.wait("pill", "state=Confirm action?", 90)
            s = shot("10-confirm")
            record("G3 destructive action stops at the Confirm prompt", rv is not None, f"{rv}")
            if rv:
                m = re.search(r"confirm=(\d+),(\d+),(\d+),(\d+)", rv[2])
                time.sleep(2)
                held = form_text(form_out) == "" and "TURN 1" not in app.stub_text()
                record("G3b ...and nothing was typed while it waited", held, f"form={form_text(form_out)!r}")
                x, y, w, h = [int(v) for v in m.groups()]
                click(x + w // 2, y + h // 2)
                t0 = time.time()
                while time.time() - t0 < 30 and "rm -rf test" not in form_text(form_out):
                    time.sleep(0.3)
                record("G4 clicking Confirm runs the action", "rm -rf test" in form_text(form_out), f"form={form_text(form_out)!r}")
                t0 = time.time()
                while time.time() - t0 < 30 and "TURN 1" not in app.stub_text():
                    time.sleep(0.3)
                record("G4b Claude gets the result and finishes; no API key was passed to it", "TURN 1" in app.stub_text() and "api_key_in_env=False" in app.stub_text())
        finally:
            app.stop()
        open(form_out, "w").close()
        # --- Cancel
        app = App("gate-cancel", args=["run", "--prompt", "type the remove command"], stub=script)
        try:
            app.wait_ready(model=False)
            rv = app.wait("pill", "state=Confirm action?", 90)
            if rv:
                m = re.search(r"cancel=(\d+),(\d+),(\d+),(\d+)", rv[2])
                x, y, w, h = [int(v) for v in m.groups()]
                click(x + w // 2, y + h // 2)
                time.sleep(4)
                record("G5 clicking Cancel never runs the action", form_text(form_out) == "", f"form={form_text(form_out)!r}")
            else:
                record("G5 clicking Cancel never runs the action", False, "no confirm prompt")
        finally:
            app.stop()
        # --- instant Stop
        slow = [{"say": "Working.", "calls": [{"name": "wait", "args": {"ms": 20000}}]}]
        app = App("gate-stop", args=["run", "--prompt", "keep working"], stub=slow)
        try:
            app.wait_ready(model=False)
            rv = app.wait("pill", "state=Working", 90)
            m = rv and re.search(r"stop=(\d+),(\d+),(\d+),(\d+)", rv[2])
            record("G6 a running task shows Working with a Stop button", bool(m), f"{rv}")
            if m:
                time.sleep(2)
                x, y, w, h = [int(v) for v in m.groups()]
                k = app.mark(); t0 = time.time()
                click(x + w // 2, y + h // 2)
                sc = app.wait("stop_clicked", None, 5, after=k)
                gone = None
                while time.time() - t0 < 6:
                    ls = app.lines()[k:]
                    gone = next((d for _, e, d in ls if e == "pill" and "state=Working" not in d), None)
                    if gone:
                        break
                    time.sleep(0.05)
                dt = time.time() - t0
                record("G7 Stop is instant: the task state drops within 1.5 s although Claude was mid-wait (20 s)", bool(sc and gone) and dt < 1.5, f"stop_clicked={bool(sc)} left Working after {dt:.2f}s: {gone}")
        finally:
            app.stop()
        # --- settings dark + hotkey
        app = App("settings", in_shots=True)
        try:
            pill = app.wait_ready(model=False)
            click(*center(pill), right=True)
            t0 = time.time()
            while time.time() - t0 < 5 and not win("Jarvis menu"):
                time.sleep(0.1)
            m = win("Jarvis menu")
            if m:
                click(m[0] + 120, m[1] + 6 + 34 + 17)   # item 2: Settings
            t0 = time.time()
            while time.time() - t0 < 5 and not win("Jarvis settings"):
                time.sleep(0.1)
            sw = win("Jarvis settings")
            s = shot("11-settings", sw and (sw[0], sw[1], sw[2] - sw[0], sw[3] - sw[1]))
            if sw:
                st = lum_stats((sw[0] + 4, sw[1] + 4, sw[2] - sw[0] - 8, sw[3] - sw[1] - 8))
                record("G8 settings window is dark (pixel sample)", st["mean"] < 70 and st["bright"] > 30, f"mean luminance {st['mean']:.0f}, text pixels {st['bright']}", [s])
            else:
                record("G8 settings window is dark (pixel sample)", False, "settings window never opened", [s])
            k = app.mark()
            ctrl_space()
            record("G9 Ctrl+Space (real SendInput) fires the hotkey", app.wait("toggle", None, 5, after=k) is not None)
        finally:
            app.stop()
    finally:
        try:
            form.terminate()
        except Exception:
            pass


# ---------------------------------------------------------------- Suite I: Joel 18 Dec 2026, "I'd like to see the mouse and everything"
CHROME_EXES = [r"C:\Program Files\Google\Chrome\Application\chrome.exe", r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe"]
UIA_PS = r"""
Add-Type -AssemblyName UIAutomationClient
$root = [System.Windows.Automation.AutomationElement]::RootElement
$cond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Window)
foreach ($w in $root.FindAll([System.Windows.Automation.TreeScope]::Children, $cond)) {
  if ($w.Current.Name -like '*Chrome*') {
    $edit = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Edit)
    foreach ($e in $w.FindAll([System.Windows.Automation.TreeScope]::Descendants, $edit)) {
      if ($e.Current.Name -like '*Address*') { $r = $e.Current.BoundingRectangle; "{0},{1},{2},{3}" -f [int]$r.X, [int]$r.Y, [int]$r.Width, [int]$r.Height; exit }
    }
  }
}
"""


def chrome_address_bar(timeout=25):
    """Centre of Chrome's address bar (screen pixels) from Windows UI Automation, or None."""
    t0 = time.time()
    while time.time() - t0 < timeout:
        r = subprocess.run(["powershell", "-NoProfile", "-Command", UIA_PS], capture_output=True, text=True)
        m = re.match(r"(-?\d+),(-?\d+),(\d+),(\d+)", r.stdout.strip())
        if m and int(m.group(3)) > 50:
            x, y, w, h = [int(v) for v in m.groups()]
            return x + w // 2, y + h // 2, "uia"
        time.sleep(1.5)
    return None


def count_colour(rect, test):
    raw = pixels(rect)
    return sum(1 for i in range(0, len(raw), 3) if test(raw[i], raw[i + 1], raw[i + 2]))


def amber(r, g, b):   # the ring Jarvis draws where its pointer is (255,150,0)
    return r > 235 and 110 < g < 190 and b < 90


def pulse_red(r, g, b):   # the click pulse (255,70,70)
    return r > 235 and g < 120 and b < 120 and r - g > 120


def suite_pointer():
    """Suite I (Joel 18 Dec 2026 7:34pm: 'I'd like to see the mouse and everything, where it's clicking, where it's
    moving'). A real jarvis.exe, a command typed into its box, a scripted brain that answers with ONE multi-tool batch
    (click the address bar, type instagram.com/mrbeast, Enter) and a real Chrome on its own profile:
      I1 the typed command reaches the brain          I2 the batch runs: Chrome goes to instagram.com/mrbeast
      I3 the pointer ring/pulse is drawn at the click (pixels, screenshot)      I4 planted: none of it is drawn elsewhere
      I5 typing shows (blue dots)                     I6 the ring fades away by itself after the task ends"""
    chrome = next((c for c in CHROME_EXES if os.path.exists(c)), None) or shutil.which("chrome")
    if not chrome:
        record("I0 Chrome is installed on the runner", False, str(CHROME_EXES))
        return
    prof = os.path.join(WORK, "chrome-profile")
    shutil.rmtree(prof, ignore_errors=True)
    cp = subprocess.Popen([chrome, f"--user-data-dir={prof}", "--no-first-run", "--no-default-browser-check", "--start-maximized",
                           "--disable-extensions", "--disable-features=Translate", "--test-type",
                           "--host-resolver-rules=MAP instagram.com 127.0.0.1,MAP www.instagram.com 127.0.0.1", "--new-window"])   # a new tab page: the address bar is empty, as on Joel's laptop
    app = None
    try:
        t0 = time.time()
        while time.time() - t0 < 40 and not find_window("Chrome"):
            time.sleep(0.5)
        record("I0 Chrome is open on its own profile", bool(find_window("Chrome")) and os.path.isdir(prof), prof)
        time.sleep(3)
        bar = chrome_address_bar() or (SW // 2, 62, "guess")
        bx, by, how = bar
        print(f"address bar target {bx},{by} via {how}", flush=True)
        script = [{"say": "Opening it.", "calls": [
                      {"name": "click", "args": {"target": {"point": {"x": bx / (SW - 1), "y": by / (SH - 1)}}}},
                      {"name": "text", "args": {"text": "instagram.com/mrbeast"}},
                      {"name": "key", "args": {"chord": ["Enter"]}}]},
                  {"say": "Done.", "calls": [{"name": "wait", "args": {"ms": 6000}}]},
                  {"say": "Done.", "calls": []}]
        app = App("pointer-e2e", stub=script, in_shots=True)
        app.wait_ready()
        # the person's own cursor, parked away from everything (Joel 18 Dec 8:42pm: "its own mouse not mine")
        park = (SW - 40, SH // 2)
        u32.SetCursorPos(*park)
        # a typed command: the same path a person uses (tap the pill's shortcut, switch to typing, type, Enter)
        k = app.mark()
        ctrl_space(); app.wait("listen", "on", 10, after=k)
        k = app.mark()
        ctrl_d(); typing = app.wait("box", "typing", 10, after=k)
        time.sleep(0.5)
        type_keys("open mrbeast on instagram and show me his page"); time.sleep(0.3)
        tap(0x0D)
        sent = app.wait("typed_sent", "mrbeast", 10)
        # watch for the click and photograph the screen the moment Jarvis clicks
        proof = None
        t0 = time.time()
        while time.time() - t0 < 60 and proof is None:
            hit = app.find("fx_click")
            if hit:
                cx, cy = [int(v) for v in hit[2].split(",")]
                rect = (max(0, cx - 80), max(0, cy - 80), 160, 160)
                amb = count_colour(rect, amber); red = count_colour(rect, pulse_red)
                far = (SW - 260, SH - 260, 160, 160) if (cx < SW // 2 or cy < SH // 2) else (60, 60, 160, 160)
                far_amb = count_colour(far, amber)
                proof = (cx, cy, amb, red, far_amb, shot("pointer-at-click"))
            else:
                time.sleep(0.01)
        t0 = time.time()
        while time.time() - t0 < 30 and "TURN 0" not in app.stub_text():
            time.sleep(0.3)
        record("I1 the typed command reaches the brain and starts the task", bool(typing and sent) and "TURN 0" in app.stub_text(), f"typing={typing} sent={sent}")
        t0 = time.time()
        while time.time() - t0 < 45 and not chrome_title().lower().startswith("instagram"):
            time.sleep(0.5)
        title = chrome_title()
        record("I2 the batch ran: click address bar, type, Enter, and Chrome is on instagram.com/mrbeast", title.lower().startswith("instagram") and "chrome://" not in title.lower(), f"chrome title {title!r}")
        if proof:
            cx, cy, amb, red, far_amb, shotname = proof
            near = abs(cx - bx) <= 12 and abs(cy - by) <= 12
            record("I3 the pointer is drawn where Jarvis clicks (ring/pulse pixels at the address bar, screenshot taken at the click)",
                   near and (amb >= 12 or red >= 12), f"click at {cx},{cy} wanted {bx},{by}; amber={amb} pulse-red={red}", [shotname])
            record("I4 planted: the same colours are NOT found far from the click", far_amb < 5, f"amber far away={far_amb}")
        else:
            record("I3 the pointer is drawn where Jarvis clicks", False, "no fx_click event: Jarvis never clicked")
            record("I4 planted: the same colours are NOT found far from the click", False, "no click")
        cur = wt.POINT(); u32.GetCursorPos(ctypes.byref(cur))
        record("I7 Jarvis used its OWN pointer: the person's cursor is back exactly where they left it after the click",
               abs(cur.x - park[0]) <= 2 and abs(cur.y - park[1]) <= 2, f"cursor {cur.x},{cur.y} parked at {park}")
        record("I5 typing shows on the pointer (key event reached the overlay)", app.find("fx_key") is not None, str(app.find("fx_key")))
        # the ring must go away by itself (never stuck on screen)
        time.sleep(4)
        pos = app.find("fx_click")
        gone = True
        if pos:
            cx, cy = [int(v) for v in pos[2].split(",")]
            gone = count_colour((max(0, cx - 80), max(0, cy - 80), 160, 160), amber) < 4
        record("I6 the ring fades away by itself a few seconds after Jarvis stops", gone, shot("pointer-after-fade"))
    finally:
        if app:
            app.stop()
        subprocess.run(["taskkill", "/F", "/T", "/PID", str(cp.pid)], capture_output=True)
        subprocess.run(["taskkill", "/F", "/IM", "chrome.exe"], capture_output=True)


def chrome_title():
    w = find_window("Google Chrome")
    if not w:
        return ""
    b = ctypes.create_unicode_buffer(512); u32.GetWindowTextW(w[0], b, 512)
    return b.value


UIA_URL_PS = UIA_PS.replace('$r = $e.Current.BoundingRectangle; "{0},{1},{2},{3}" -f [int]$r.X, [int]$r.Y, [int]$r.Width, [int]$r.Height; exit',
                            '$v = $e.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern); $v.Current.Value; exit')


def chrome_url():
    r = subprocess.run(["powershell", "-NoProfile", "-Command", UIA_URL_PS], capture_output=True, text=True)
    return r.stdout.strip()


def on_mrbeast(url):
    """On MrBeast's Instagram page. The runner is not signed in to Instagram, so Instagram itself redirects
    to its login page with next=/mrbeast; that counts (on a signed-in laptop it is his profile)."""
    u = url.lower().replace("www.", "")
    return "instagram.com/mrbeast" in u or ("instagram.com/accounts/login" in u and "instagram.com%2fmrbeast" in u)


def suite_real():
    """Suite J (Joel 18 Dec 2026 8:37pm: yes to the real-Claude spoken test). Real jarvis.exe, real Claude Code signed
    in with our token (CI secret), a SPOKEN command from Windows' own voice on the microphone, real Chrome on its own
    profile, real internet. Nothing is scripted: Claude decides every step.
      J0 Claude Code on the runner is signed in      J1 the spoken command is heard
      J2 it is handed to Claude                       J3 Chrome ends on instagram.com/mrbeast (address bar read by UIA)"""
    claude = os.environ.get("JARVIS_CLAUDE", "")
    if not (claude and os.path.exists(claude) and os.environ.get("CLAUDE_CODE_OAUTH_TOKEN")):
        record("J0 Claude Code installed and signed in on the runner", False, f"JARVIS_CLAUDE={claude!r} token set={bool(os.environ.get('CLAUDE_CODE_OAUTH_TOKEN'))}")
        return
    r = subprocess.run([claude, "-p", "Reply with the single word READY."], capture_output=True, text=True, timeout=180)
    record("J0 Claude Code installed and signed in on the runner", "READY" in r.stdout.upper(), (r.stdout + r.stderr)[-300:])
    d = os.path.join(WORK, "clips"); os.makedirs(d, exist_ok=True)
    wav = os.path.join(d, "mrbeast.wav")
    ps = ("Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; "
          "try { $s.SelectVoice('Microsoft David Desktop') } catch {}; "
          "$fmt = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, [System.Speech.AudioFormat.AudioChannel]::Mono); "
          f"$s.SetOutputToWaveFile('{wav}', $fmt); $s.Speak('Go to Mr Beast on Instagram.'); $s.Dispose()")
    subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True, text=True)
    chrome = next((c for c in CHROME_EXES if os.path.exists(c)), None) or shutil.which("chrome")
    # Chrome on its DEFAULT profile, as on Joel's laptop: a link Jarvis opens goes to this same Chrome.
    cp = subprocess.Popen([chrome, "--no-first-run", "--no-default-browser-check", "--start-maximized",
                           "--disable-features=Translate", "--new-window"])
    app = None
    try:
        time.sleep(6)
        app = App("real-claude", real=True, extra_env={"JARVIS_CLAUDE": claude}, in_shots=True)
        app.wait_ready()
        def spoken(name, text):
            w = os.path.join(d, name + ".wav")
            subprocess.run(["powershell", "-NoProfile", "-Command", ps.replace(wav, w).replace("Go to Mr Beast on Instagram.", text)],
                           capture_output=True, text=True)
            return w

        def run_one(tag, clip, limit):
            # After a reply Jarvis keeps listening for a follow-up; Ctrl+Space then would switch it OFF.
            state = [d for _, ev, d in app.lines() if ev == "listen"]
            if not state or state[-1] != "on":
                k = app.mark()
                ctrl_space(); app.wait("listen", "on", 10, after=k)
            k = app.mark(); t_start = time.time()
            app.say(clip)
            hrd = app.wait("heard", None, 90, after=k)
            url, n = "", 0
            while time.time() - t_start < limit:
                url = chrome_url()
                if on_mrbeast(url):
                    break
                n += 1
                if n % 6 == 0:
                    shot(f"real-progress-{tag}")
                time.sleep(0.25)
            took = time.time() - t_start
            cl = app.find("claude", None, after=k)
            return hrd, cl, url, took, k

        # Part 1, Jarvis 1.2.0 reflex (Joel 18 Dec 2026 9:20pm yes): the plain command never waits on Claude.
        hrd, cl, url, took, k = run_one("reflex", wav, 60)
        record("J1 the spoken command is heard", bool(hrd and "beast" in hrd[2].lower().replace(" ", "")), f"heard={hrd and hrd[2]!r}")
        time.sleep(2)
        record("J5 REFLEX: 'Go to Mr Beast on Instagram' opens instagram.com/mrbeast with NO Claude call",
               on_mrbeast(url) and app.find("claude", None, after=k) is None,
               f"address bar {url!r} after {took:.1f}s from the start of speech; claude called={app.find('claude', None, after=k) is not None}",
               [shot("real-reflex")])
        record("J6 REFLEX speed: from start of speech to the page, measured", on_mrbeast(url) and took < 12, f"total={took:.1f}s (speech clip itself ~2s + speech-to-text)")
        # Jarvis 1.3.0 (Joel 18 Dec 2026 10:17pm: under a second): from the LAST spoken word (clip start in the log +
        # the clip's length) to Jarvis acting (the reflex line). Measured on this runner's slower CPU.
        import wave
        with wave.open(wav) as w:
            rate, raw = w.getframerate(), w.readframes(w.getnframes())
        samples = struct.unpack(f"<{len(raw) // 2}h", raw)
        voiced = [i for i in range(0, len(samples), 160) if max(abs(x) for x in samples[i:i + 160]) > 800]
        clip_ms = 1000 * ((voiced[-1] + 160) if voiced else len(samples)) / rate   # the last spoken word, not trailing silence
        ev = app.lines()[k:]
        clip_at = next((ms for ms, e, d in ev if e == "audio_clip"), None)
        acted = next((ms for ms, e, d in ev if e == "reflex"), None)
        after = (acted - clip_at - clip_ms) / 1000 if (clip_at is not None and acted is not None) else None
        record("J7 REFLEX: from your last word to Jarvis acting (measured; bar 1.5 s, Joel 18 Dec 2026 10:20pm)", after is not None and after < 1.5,
               f"after_last_word={after if after is None else round(after, 2)}s last_word_at={clip_ms/1000:.2f}s into the clip")
        # Part 2: a task only Claude can plan still goes to the real Claude, on the warm session.
        subprocess.Popen([chrome, "about:blank"]); time.sleep(3)
        clip2 = spoken("mrbeast2", "Open the Instagram page of Mr Beast, then scroll down a little.")
        hrd2, cl, url, took, k = run_one("claude", clip2, 240)
        record("J2 a two-part task is handed to the real Claude", cl is not None, f"heard={hrd2 and hrd2[2]!r} {cl}")
        time.sleep(4)
        ok = on_mrbeast(url)
        record("J3 Chrome ends on instagram.com/mrbeast, every step chosen by the real Claude", ok,
               f"address bar {url!r} after {took:.0f}s; chrome title {chrome_title()!r}", [shot("real-final")])
        # Jarvis 1.4.0 (Joel 18 Dec 2026 11:12pm: Claude tasks "under 1.5 seconds or around that ... any more than
        # 2.5 seconds is not good"): from the LAST spoken word to Claude's FIRST action on screen.
        with wave.open(clip2) as w:
            rate2, raw2 = w.getframerate(), w.readframes(w.getnframes())
        s2 = struct.unpack(f"<{len(raw2) // 2}h", raw2)
        v2 = [i for i in range(0, len(s2), 160) if max(abs(x) for x in s2[i:i + 160]) > 800]
        clip2_ms = 1000 * ((v2[-1] + 160) if v2 else len(s2)) / rate2
        ev2 = app.lines()[k:]
        clip2_at = next((ms for ms, e, d in ev2 if e == "audio_clip"), None)
        first_act = next((ms for ms, e, d in ev2 if e == "action"), None)
        claude_at = next((ms for ms, e, d in ev2 if e == "claude"), None)
        after2 = (first_act - clip2_at - clip2_ms) / 1000 if (clip2_at is not None and first_act is not None) else None
        start2 = (claude_at - clip2_at - clip2_ms) / 1000 if (clip2_at is not None and claude_at is not None) else None
        record("J8 CLAUDE: from your last word to Claude's first action (measured; bar 2.5 s, aim 1.5 s, Joel 18 Dec 2026 11:12pm)",
               after2 is not None and after2 < 2.5,
               f"after_last_word={after2 if after2 is None else round(after2, 2)}s task_started_at={start2 if start2 is None else round(start2, 2)}s after the last word")
        times = [ms for i, (ms, ev, _) in enumerate(app.lines()) if i >= k and ev in ("claude", "brain_text")]
        gaps = [round((b - a) / 1000, 1) for a, b in zip(times, times[1:])]
        record("J4 speed: seconds from spoken command to Chrome on the page via Claude (measured, warm session)", ok,
               f"model={os.environ.get('JARVIS_CLI_MODEL', 'default')} total={took:.1f}s reply gaps={gaps}")
    finally:
        if app:
            app.stop()
            try:
                shutil.copy(app.log_path, os.path.join(OUT, "real-claude-events.log"))
            except OSError:
                pass
        subprocess.run(["taskkill", "/F", "/T", "/PID", str(cp.pid)], capture_output=True)
        subprocess.run(["taskkill", "/F", "/IM", "chrome.exe"], capture_output=True)


def suite_k():
    import suite_k as _k   # Suite K (19 Dec 2026): spoken, real Claude via the public-CI relay, one scenario per job
    _k.run(sys.modules[__name__])


def suite_t():
    import suite_t as _t   # Suite T: hard jobs and spoken replies, one group per GitHub job
    _t.run(sys.modules[__name__])


SUITES = {"k": suite_k, "t": suite_t, "ui": suite_ui, "voice": suite_voice, "gate": suite_gate, "parity": suite_parity, "pointer": suite_pointer, "real": suite_real}
if __name__ == "__main__":
    if SUITE == "measure":
        import measure
        measure.run(EXE_DIR, OUT, record)
    else:
        try:
            SUITES[SUITE]()
        except Exception:
            record(f"{SUITE} suite crashed", False, traceback.format_exc())
    json.dump(results, open(os.path.join(OUT, f"results-{SUITE}.json"), "w"), indent=1)
    bad = [r["test"] for r in results if not r["pass"]]
    print(f"{SUITE}: {len(results) - len(bad)}/{len(results)} pass" + (f"  FAILED: {bad}" if bad else ""))
    sys.exit(1 if bad else 0)
