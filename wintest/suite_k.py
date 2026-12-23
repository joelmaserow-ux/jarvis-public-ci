"""Suite K (Joel 19 Dec 2026): Jarvis tested the way Joel uses it. SPOKEN (synthetic Australian voices from au-clips, plus
Windows' US voices for K10), the real Claude Code through the public-CI relay (shim/claude-shim.cmd, no secret in this repo),
real Chrome on a clean profile (remote debugging port only to READ tabs and scroll positions), real mouse and screen.
One scenario per job: K_SCEN=1..12. Every scenario records last-word-to-first-action in seconds, raw and minus the measured
US-to-Sydney hop to the relay (K_HOP). Typed input is used nowhere unless a scenario says so."""
import json, os, re, struct, subprocess, sys, time, wave, urllib.request, glob, shutil

J = None      # the jdrive module
CDP = "http://127.0.0.1:9222"
CLIPDIR = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "au-clips")
VOICES = ["en-AU-NatashaNeural", "en-AU-WilliamMultilingualNeural"]
HOP = 0.0
TIMES = []


def clip(name, i=0):
    return os.path.abspath(os.path.join(CLIPDIR, f"k_{name}__{VOICES[i % 2]}.wav"))


def last_word_ms(wav):
    with wave.open(wav) as w:
        rate, raw = w.getframerate(), w.readframes(w.getnframes())
    s = struct.unpack(f"<{len(raw)//2}h", raw)
    v = [i for i in range(0, len(s), 160) if max(abs(x) for x in s[i:i+160]) > 800]
    return 1000 * ((v[-1] + 160) if v else len(s)) / rate


def tabs():
    try:
        return [t for t in json.load(urllib.request.urlopen(CDP + "/json", timeout=3)) if t.get("type") == "page"]
    except Exception:
        return []


def cdp_eval(ws_url, expr):
    from websockets.sync.client import connect
    try:
        with connect(ws_url, max_size=2**24, open_timeout=5) as ws:
            ws.send(json.dumps({"id": 1, "method": "Runtime.evaluate", "params": {"expression": expr, "returnByValue": True}}))
            return json.loads(ws.recv(timeout=5))["result"]["result"].get("value")
    except Exception:
        return None


def tab_state():
    out = []
    for t in tabs():
        u = t.get("url", "")
        if u.startswith("http"):
            out.append({"url": u, "title": t.get("title", ""), "scrollY": cdp_eval(t["webSocketDebuggerUrl"], "Math.round(window.scrollY)") or 0})
    return out


def is_recipe(t):
    s = (t["url"] + " " + t["title"]).lower()
    return any(w in s for w in ("recipe", "cookie", "cake", "chocolate", "brownie", "baking"))


SITE_PORT = 8099
PAGE = """<html><head><title>{name} recipe</title></head><body style="font:20px/1.6 Georgia;max-width:760px;margin:20px auto">
<h1>{name}</h1>{pre}<h2 id="recipe" style="background:#fe0">Recipe: {name}</h2><p>Ingredients: flour, sugar, cocoa, eggs, butter.</p><p>Method: mix, bake 25 minutes.</p>{post}</body></html>"""


def serve_site(root):
    import http.server, threading, functools
    os.makedirs(root, exist_ok=True)
    # 1.6.44 (K28): a stand-in message to reply to; nothing real, nothing private.
    open(os.path.join(root, "mail.html"), "w", encoding="utf-8").write("<html><head><title>Inbox: Lunch on Friday</title></head><body style=\"font:22px/1.6 Arial;max-width:700px;margin:30px auto\">"
        "<h2>From: Sam Test &lt;sam@example.com&gt;</h2><h3>Subject: Lunch on Friday?</h3><p>Hi, are you free for lunch on Friday at 12:30? Tell me what suits.</p>"
        "<textarea id=\"reply\" rows=\"6\" cols=\"60\" placeholder=\"Reply\"></textarea><br><button id=\"send\" onclick=\"window.__sent=(window.__sent||0)+1\">Send</button></body></html>")
    for f, name in (("cake.html", "Chocolate cake"), ("cookies.html", "Chocolate chip cookies")):
        pre = "".join(f"<p>{i}. A long story about {name.lower()} from my grandmother's kitchen, the weather that week and why this is the best one.</p>" for i in range(1, 36))
        open(os.path.join(root, f), "w", encoding="utf-8").write(PAGE.format(name=name, pre=pre, post="<p>Enjoy!</p>" * 30))
    h = functools.partial(http.server.SimpleHTTPRequestHandler, directory=root)
    h.log_message = lambda *a, **k: None
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", SITE_PORT), h); threading.Thread(target=srv.serve_forever, daemon=True).start()


def recipe_tabs_state():
    """[(url, recipe heading visible on screen?)] for the two local recipe tabs, read over the debug port."""
    out = []
    for t in tabs():
        if f"127.0.0.1:{SITE_PORT}" in t.get("url", ""):
            v = cdp_eval(t["webSocketDebuggerUrl"], "(function(){var r=document.getElementById('recipe').getBoundingClientRect();return r.top>=0&&r.top<window.innerHeight*0.7?1:0})()")
            out.append((t["url"].rsplit("/", 1)[1], bool(v), cdp_eval(t["webSocketDebuggerUrl"], "Math.round(window.scrollY)") or 0))
    return out


def hop_seconds():
    """Measured WebSocket ping round trip from this runner (US) to the relay in Sydney: median of 7."""
    from websockets.sync.client import connect
    try:
        with connect("wss://vantageaiadvisory.com/jarvis-relay/", open_timeout=15) as ws:
            r = []
            for _ in range(7):
                t = time.time(); ws.ping().wait(5); r.append(time.time() - t)
            r.sort(); return r[3]
    except Exception as e:
        print("hop measure failed", e); return 0.0


def dismiss_chrome_intro():
    """FIX-CLASS rig-chrome-first-run-page-hides-test-tabs: click Stay signed out on Chrome's first-run page, if it is up."""
    js = ("(function(){var o=[];(function f(x){if(!x)return;if(x.nodeType==1){o.push(x);if(x.shadowRoot)f(x.shadowRoot)}"
          "var c=x.children||[];for(var i=0;i<c.length;i++)f(c[i])})(document);"
          "var b=o.filter(function(e){var t=(e.innerText||e.textContent||'').trim().toLowerCase();"
          "return /BUTTON/.test(e.tagName)&&/^(stay signed out|don.t sign in|no thanks|continue without)/.test(t)});"
          "if(b.length){b[0].click();return 1}return 0})()")
    n = 0
    for t in tabs():
        if t.get("url", "").startswith(("chrome://", "chrome-untrusted://")) or "intro" in t.get("url", ""):
            n += 1 if cdp_eval(t["webSocketDebuggerUrl"], js) else 0
    return n


def site_tab_count():
    return sum(1 for t in tabs() if f"127.0.0.1:{SITE_PORT}" in t.get("url", ""))


def rig_tabs_ready(open_missing, restart_chrome, need, count=None, sleep=time.sleep, rounds=2):
    """FIX-CLASS rig-chrome-debug-port-dead (23 Dec 2026): 1.6.49 rounds 2 and 3 read "recipe tabs open = 0" before Jarvis had
    even started (Chrome answering nothing on 9222, the same tabs opened 7 times), so K8/K26 failed with tabs []. Still missing
    after the retries: Chrome is closed and started again with the port. OWNER: suite_k.py TEST: scripts-151/test-rig-chrome-port.sh"""
    count = count or site_tab_count
    for _ in range(rounds):
        if count() >= need:
            return True
        print("rig: test tabs not readable, restarting Chrome", flush=True)
        restart_chrome(); sleep(6); open_missing(); sleep(4)
    return count() >= need


class Ctx:
    def __init__(self, J_):
        self.J = J_; self.app = None; self.chrome = None
        self.d = os.path.join(J_.WORK, "clips"); os.makedirs(self.d, exist_ok=True)

    def start(self, chrome_first=True):
        J = self.J
        c = next((c for c in J.CHROME_EXES if os.path.exists(c)), None) or shutil.which("chrome")
        for key in (r"HKLM\SOFTWARE\Policies\Google\Chrome", r"HKCU\SOFTWARE\Policies\Google\Chrome"):
            for name in ("BrowserSignin", "SyncDisabled", "PromotionalTabsEnabled", "BrowserGuestModeEnabled"):
                try: subprocess.run(["reg", "add", key, "/v", name, "/t", "REG_DWORD", "/d", "1" if name == "SyncDisabled" else "0", "/f"], capture_output=True, timeout=20)
                except Exception: pass
        chrome_cmd = [c, "--no-first-run", "--no-default-browser-check", "--start-maximized", "--disable-features=Translate,SigninInterceptBubble,ChromeWhatsNewUI", "--disable-sync",
                                        "--remote-debugging-port=9222", "--remote-allow-origins=*", r"--user-data-dir=C:\chrome-k", "--new-window", "about:blank"]
        self.chrome = subprocess.Popen(chrome_cmd)
        time.sleep(6)
        shim = os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "shim", "claude-shim.cmd"))
        if os.environ.get("K_SCEN") in ("1", "3", "5", "6", "8", "9", "15", "16", "25", "26", "28"):
            serve_site(os.path.join(J.WORK, "site"))
            for f in (("mail.html",) if os.environ.get("K_SCEN") == "28" else ("cake.html", "cookies.html")):
                subprocess.Popen([c, r"--user-data-dir=C:\chrome-k", f"http://127.0.0.1:{SITE_PORT}/{f}"]); time.sleep(2)
            time.sleep(2)
            for _try in range(6):
                dismiss_chrome_intro()
                if site_tab_count() >= (1 if os.environ.get("K_SCEN") == "28" else 2): break
                time.sleep(5)
                if site_tab_count() < (1 if os.environ.get("K_SCEN") == "28" else 2):
                    have = " ".join(t.get("url", "") for t in tabs())
                    for f in (("mail.html",) if os.environ.get("K_SCEN") == "28" else ("cake.html", "cookies.html")):
                        if f not in have: subprocess.Popen([c, r"--user-data-dir=C:\chrome-k", f"http://127.0.0.1:{SITE_PORT}/{f}"]); time.sleep(2)
            def open_missing():
                have = " ".join(t.get("url", "") for t in tabs())
                for f in (("mail.html",) if os.environ.get("K_SCEN") == "28" else ("cake.html", "cookies.html")):
                    if f not in have: subprocess.Popen([c, r"--user-data-dir=C:\chrome-k", f"http://127.0.0.1:{SITE_PORT}/{f}"]); time.sleep(2)
            def restart_chrome():
                subprocess.run(["taskkill", "/F", "/T", "/IM", "chrome.exe"], capture_output=True, timeout=30); time.sleep(3)
                self.chrome = subprocess.Popen(chrome_cmd)
            rig_tabs_ready(open_missing, restart_chrome, 1 if os.environ.get("K_SCEN") == "28" else 2)
            print("rig: recipe tabs open =", site_tab_count(), flush=True)
        bg = os.environ.get("K_SCEN") in ("13", "14", "24")   # K13/K14/K24: started the way Windows login starts it (asleep, hidden)
        self.env = {"JARVIS_CHROME_USER_DATA_DIR": r"C:\chrome-k", "JARVIS_CLAUDE": shim, "JARVIS_CLI_MODEL": os.environ.get("JARVIS_CLI_MODEL", "sonnet"), **({"JARVIS_TEST_WAKE": "1"} if bg else {}), **EXTRA_ENV.get(os.environ.get("K_SCEN"), {})}
        self.bg = bg; self.gen = 0
        self.app = J.App("k", args=(["--background"] if bg else []), real=True, extra_env=self.env, in_shots=True)
        if bg:
            self.app.wait("voice", "Ready", 120); time.sleep(2)
        else:
            self.app.wait_ready()

    def restart(self):
        """1.6.44 (K26, K29): stop Jarvis and start it again, same settings and same on-disk state (a new session). The old
        event log is kept as k-events-<n>.log; the new one is k-events.log."""
        self.app.stop()
        self.gen += 1
        try: shutil.copy(self.app.log_path, os.path.join(self.J.OUT, f"k-events-{self.gen}.log"))
        except OSError: pass
        self.app = self.J.App("k", args=[], real=True, extra_env=self.env, in_shots=True)
        self.app.wait_ready()

    def listen_on(self):
        st = [d for _, ev, d in self.app.lines() if ev == "listen"]
        if not st or st[-1] != "on":
            k = self.app.mark(); self.J.ctrl_space(); self.app.wait("listen", "on", 10, after=k)

    def speak(self, wav, wait_clip=True):
        """Queue the clip on the microphone; returns (mark, last_word_at_ms_in_log)."""
        self.listen_on()
        k = self.app.mark(); self.app.say(wav)
        r = self.app.wait("audio_clip", None, 30, after=k)
        if not r:
            self.listen_on(); k = self.app.mark(); self.app.say(wav)
            r = self.app.wait("audio_clip", None, 30, after=k)
        return k, (r[1] + last_word_ms(wav)) if r else None

    def first_action_after(self, k, lw_ms, timeout=90):
        """seconds from the last spoken word to the first on-screen action (log), raw and minus the hop."""
        t0 = time.time()
        while time.time() - t0 < timeout:
            for ms, ev, d in self.app.lines()[k:]:
                if ev in ("action", "reflex", "fast") and lw_ms is not None and ms >= lw_ms - 200:
                    return (ms - lw_ms) / 1000
            time.sleep(0.2)
        return None

    def timing(self, tag, secs):
        TIMES.append({"scenario": tag, "last_word_to_first_action_s": None if secs is None else round(secs, 2),
                      "minus_hop_s": None if secs is None else round(max(0, secs - HOP), 2), "hop_s": round(HOP, 3)})

    def events(self, names, k=0):
        return [(ms, ev, d) for ms, ev, d in self.app.lines()[k:] if ev in names]

    def stop(self):
        if self.app:
            self.app.stop()
            for src, dst in ((self.app.log_path, "k-events.log"),):
                try: shutil.copy(src, os.path.join(self.J.OUT, dst))
                except OSError: pass
        if self.chrome:
            subprocess.run(["taskkill", "/F", "/T", "/PID", str(self.chrome.pid)], capture_output=True)
        subprocess.run(["taskkill", "/F", "/IM", "chrome.exe"], capture_output=True)


def wait_recipes(timeout=240, need_scroll=0):
    t0 = time.time(); st = []
    while time.time() - t0 < timeout:
        st = recipe_tabs_state()
        if len(st) >= 2 and all(v for _, v, _ in st): return True, st, time.time() - t0
        time.sleep(2)
    return False, st, time.time() - t0


def brief(st):
    return [x if isinstance(x, tuple) else (x["url"][:60], x["scrollY"]) for x in st]


def colour_stats(J):
    rect = (0, 0, J.SW, J.SH)
    red = J.count_colour(rect, lambda r, g, b: r > 200 and g < 70 and b < 70)
    blue = J.count_colour(rect, lambda r, g, b: b > 200 and r < 70 and g < 130)
    green = J.count_colour(rect, lambda r, g, b: g > 150 and g > r + 60 and g > b + 60)
    return red, blue, green


def items(c, k=0):
    """[(kind, x, y, w, h)] of every item in every 'drawings' line since mark k."""
    return [(m[0], int(m[1]), int(m[2]), int(m[3]), int(m[4])) for _, _, d in c.events(("drawings",), k)
            for m in re.findall(r"(\w+)@(-?\d+),(-?\d+),(\d+),(\d+)", d)]


# ------------------------------------------------------------------ scenarios (each returns nothing; uses J.record)
def s1(c, J):
    k, lw = c.speak(clip("scrolltabs", 0))
    a = c.first_action_after(k, lw); c.timing("K1", a)
    ok, st, took = wait_recipes()
    J.record("K1 scroll down to the recipe on both tabs: both tabs end with the recipe on screen (spoken, AU voice)", ok, f"{brief(st)} took={took:.0f}s", [J.shot("k1")])
    J.record("K12/K1 last word to first action (bar 1.5 s, max 2 s; raw and minus hop)", a is not None and a - HOP < 2.0, f"raw={a} hop={HOP:.2f}")
    # 22 Dec 2026 (K26): one run in six left a tab unscrolled and still said it was done. Ten more goes, each from the top of both pages.
    missed = []
    for go in range(10):
        for t in tabs():
            if f"127.0.0.1:{SITE_PORT}" in t.get("url", ""): cdp_eval(t["webSocketDebuggerUrl"], "window.getSelection().removeAllRanges();window.scrollTo(0,0);1")
        time.sleep(1); kr, _ = c.speak(clip("scrolltabs", go % 2)); good, sr, tr = wait_recipes(45)
        if not good: missed.append((go, brief(sr), [d[:60] for _, d in ((e, x) for _, e, x in c.events(("fast", "claude"), kr))][:3]))
        c.app.wait("session", "Ready", 5, after=kr); time.sleep(3)
    J.record("K1 ten more times: both tabs end with the recipe on screen every time", not missed, f"missed {len(missed)} of 10: {missed}", [J.shot("k1-ten")])
    # j5-4: the pointer ring hides with Jarvis and comes back on wake (only provable when he has moved the pointer).
    if c.events(("fx",)):
        ke = c.app.mark(); J.key_combo(0x1B); asleep = c.app.wait("sleep", "on", 10, after=ke); time.sleep(2)
        gone = J.win("Jarvis pointer") is None
        kw = c.app.mark(); J.key_combo(0x11, 0x10, 0x20); awake = c.app.wait("sleep", "off", 10, after=kw); time.sleep(3)
        back = J.win("Jarvis pointer") is not None
        J.record("K1 Jarvis's pointer is hidden while dismissed and visible again after wake", asleep is not None and gone and awake is not None and back,
                 f"sleep={asleep} hidden={gone} wake={awake} back={back}")


def count_drawn(c):
    r = [d for ms, ev, d in c.app.lines() if ev == "drawings"]
    return r[-1] if r else ""


def s2(c, J):
    k, lw = c.speak(clip("rocket", 1))
    # Three quick grabs once the drawing and its animation are on screen: drawings move for 40 s, then stand still on purpose (laptop heat).
    c.app.wait("svg_draw", None, 60, after=k); c.app.wait("session", "Ready", 60, after=k); time.sleep(0.5)
    area = (int(J.SW * 0.25), 90, int(J.SW * 0.5), J.SH - 150); frames = []
    for _ in range(3):
        frames.append(J.pixels(area)); time.sleep(0.7)
    moved = [sum(1 for i in range(0, len(x), 3) if abs(x[i] - y[i]) > 40 or abs(x[i + 1] - y[i + 1]) > 40 or abs(x[i + 2] - y[i + 2]) > 40)
             for x, y in zip(frames, frames[1:])]
    t0 = time.time(); r1 = b1 = 0
    while time.time() - t0 < 150 and not (r1 > 400 and b1 > 200):
        time.sleep(4); r1, b1, _ = colour_stats(J)
    s = J.shot("k2-a")
    removed = c.events(("drawing_removed",), k)
    time.sleep(10); r3, b3, _ = colour_stats(J)
    J.record("K2 rocket drawn with red body and blue fins, filled", r1 > 400 and b1 > 200, f"red={r1} blue={b1} drawings={count_drawn(c)}")
    J.record("K2 the rocket moves (animated launch)", max(moved) > 150, f"pixels changed between grabs 0.7 s apart: {moved}; motions: {[d[:160] for ms, e, d in c.events(('svg_draw', 'svg_edit'), k)]}", [s])
    J.record("K2 the drawing is still there afterwards (no removal, colours present 10 s later)", not removed and r3 + b3 > 300, f"removed={len(removed)} red={r3} blue={b3}")
    # 1.6.5 (Joel 20 Dec 2026: drawing speed, bar 1.5 s, 2 s max): last word to the first part of the drawing on screen
    # (a streamed preview part, or the finished drawing if no preview came).
    first = [ms for ms, ev, d in c.events(("svg_preview_shown", "svg_draw"), k) if lw is not None and ms >= lw - 200]
    fs = None if not first or lw is None else round((min(first) - lw) / 1000, 2)
    TIMES.append({"scenario": "K2-first-shape", "last_word_to_first_shape_s": fs})
    full = [ms for ms, ev, d in c.events(("svg_draw",), k)]
    J.record("K2 first part of the rocket on screen within 2 s of the last word", fs is not None and fs <= 2.0,
             f"first shape after last word = {fs}; previews={len(c.events(('svg_preview_shown',), k))}; full drawing at {None if not full or lw is None else round((full[0] - lw) / 1000, 2)}")
    # 1.6.5 (Joel 20 Dec 2026 laptop test: "draw today's weather" came back "garbled twice" three times): it draws.
    k3, lw3 = c.speak(clip("weather", 0)); t0 = time.time(); drawn = []
    while time.time() - t0 < 60 and not drawn:
        time.sleep(2); drawn = c.events(("svg_draw",), k3)
    garbled = [d for ms, ev, d in c.app.lines()[k3:] if "garbled" in str(d).lower()]
    ws = None if not drawn or lw3 is None else round((drawn[0][0] - lw3) / 1000, 2)
    TIMES.append({"scenario": "K2-weather", "last_word_to_drawing_s": ws})
    J.record("K2 'draw today's weather' draws it, never 'garbled'", bool(drawn) and not garbled,
             f"drawn={drawn[0][2] if drawn else None} after {ws} s; garbled lines={len(garbled)}", [J.shot("k2-weather")])


def s3(c, J):
    k, lw = c.speak(clip("scrolltabs", 0)); a = c.first_action_after(k, lw); c.timing("K3", a)
    time.sleep(7)
    k2, lw2 = c.speak(clip("addon", 1)); a2 = c.first_action_after(k2, lw2, 30)
    sessions = len(c.events(("session",), k)); stops = len(c.events(("stop_task",), k))
    ok, st, took = wait_recipes(240)
    t0 = time.time(); yt = False
    while time.time() - t0 < 120 and not yt:
        yt = any("youtube.com" in t["url"] for t in tab_state()); time.sleep(2)
    J.record("K3 the first task still finishes after the add-on", ok, f"{brief(st)}", [J.shot("k3")])
    J.record("K3 the add-on ('and after that open YouTube') runs afterwards", yt, f"{brief(tab_state())}")
    first_done = any(e == "session" and d.strip() == "Ready" for ms, e, d in c.app.lines()[k:k2])
    J.record("K3 nothing restarted (no stop, one session)", stops == 0 and (sessions <= 1 or (first_done and sessions <= 3)), f"stop_task={stops} session events={sessions}" + (" (first task had finished before the add-on was spoken: a new task is right)" if first_done else ""))


def s4(c, J):
    seen = set(); k, lw = c.speak(clip("insta", 0)); a = c.first_action_after(k, lw); c.timing("K4", a)
    t0 = time.time(); yt = False
    while time.time() - t0 < 90:
        for t in tab_state():
            if "instagram" in t["url"]: seen.add(t["url"])
            if "youtube.com" in t["url"]: yt = True
        if yt and time.time() - t0 > 20: break
        time.sleep(1)
    J.record("K4 'open Instagram, actually no, open YouTube' opens only YouTube", yt and not seen, f"youtube={yt} instagram urls seen={sorted(seen)}", [J.shot("k4")])


def s5(c, J):
    k, lw = c.speak(clip("scrolltabs", 1)); c.timing("K5", c.first_action_after(k, lw)); time.sleep(1)
    k2, lw2 = c.speak(clip("dontdo", 0))
    t0 = time.time(); stop = None
    while time.time() - t0 < 15 and stop is None:
        for ms, ev, d in c.app.lines()[k2:]:
            if ev == "stop_task": stop = ms
        time.sleep(0.1)
    after = (stop - lw2) / 1000 if stop and lw2 else None
    n0 = len(c.events(("action",), k)); time.sleep(10); n1 = len(c.events(("action",), k))
    J.record("K5 'actually, don't do that' stops within 1 s of the last word", after is not None and after < 1.0, f"stop_task after last word = {after}")
    J.record("K5 nothing more happens after the stop", n1 - n0 <= 1, f"actions in the 10 s after: {n1 - n0}", [J.shot("k5")])


def s6(c, J):
    # A task Claude is still working on (a drawing takes 4 s or more), paused mid-way: a scroll runs locally and is over before "pause" is heard.
    k, lw = c.speak(clip("rocket", 1))
    k2, lw2 = c.speak(clip("pause", 1)); p = c.app.wait("pause_task", None, 15, after=k2)
    at = p[1] if p and len(p) == 3 else None   # (line, ms, detail)
    ready = [ms for ms, e, d in c.events(("session",), k) if at is not None and ms < at and d.strip() == "Ready"]
    J.record("K6 setup: the task was still running when 'pause' was said", at is not None and not ready and bool(c.events(("claude",), k)), f"pause heard={p} finished first={ready}")
    time.sleep(7); late = [(ms, e) for ms, e, d in c.events(("svg_draw", "action", "brain_text", "svg_preview_shown"), k) if at is not None and ms > at + 1000]
    J.record("K6 voice 'pause' pauses (nothing done or drawn while paused)", at is not None and not late, f"after the pause={late[:4]}", [J.shot("k6-paused")])
    k3, lw3 = c.speak(clip("resume", 0)); heard = c.app.wait("resume_task", None, 15, after=k3)
    said = c.app.wait("brain_text", None, 90, after=k3); c.app.wait("session", "Ready", 60, after=k3); time.sleep(1)
    J.record("K6 voice 'resume' carries on", heard is not None and said is not None, f"resume heard={heard} Claude={str(said)[:160]}")
    r1, b1, _ = colour_stats(J)
    J.record("K6 after resume the task is finished: the rocket is on the screen", r1 > 400 and b1 > 200, f"red={r1} blue={b1} {count_drawn(c)[:120]}", [J.shot("k6-end")])


def s7(c, J):
    k, lw = c.speak(clip("green", 0)); c.timing("K7", c.first_action_after(k, lw)); g1 = 0; t0 = time.time()
    while time.time() - t0 < 120 and g1 < 300:
        time.sleep(4); _, _, g1 = colour_stats(J)
    J.shot("k7-drawn")
    # Drawings stay until cleared on purpose: a stop and a dismiss are not that (j5-1, j5-3).
    time.sleep(3); shape = next((i for i in reversed(items(c, k)) if i[0] != "reply"), None)
    ks, _ = c.speak(clip("dontdo", 0)); stopped = c.app.wait("stop_task", None, 20, after=ks); time.sleep(4)
    _, _, gs = colour_stats(J)
    J.record("K7 the drawing stays on screen after a spoken stop", stopped is not None and g1 > 300 and gs > g1 * 0.7, f"stop_task={stopped} green px {g1}->{gs}", [J.shot("k7-stopped")])
    ke = c.app.mark(); J.key_combo(0x1B); asleep = c.app.wait("sleep", "on", 10, after=ke); xwin = None
    if shape:
        J.move(shape[1] + shape[3] // 2, shape[2] + shape[4] // 2); time.sleep(1.5); xwin = J.win("Jarvis drawing x")
    J.record("K7 no X chip appears over a hidden drawing while Jarvis is dismissed", asleep is not None and shape is not None and xwin is None, f"sleep={asleep} drawing={shape} x={xwin}")
    J.move(20, J.SH // 2)
    kw = c.app.mark(); J.key_combo(0x11, 0x10, 0x20); awake = c.app.wait("sleep", "off", 10, after=kw); time.sleep(2)
    _, _, gw = colour_stats(J)
    J.record("K7 the drawing is still there after dismiss and wake", awake is not None and g1 > 300 and gw > g1 * 0.7, f"wake={awake} green px {g1}->{gw}", [J.shot("k7-woken")])
    k2, lw2 = c.speak(clip("undo", 1)); g2 = g1; t0 = time.time()
    while time.time() - t0 < 40 and g2 > g1 * 0.3:
        time.sleep(3); _, _, g2 = colour_stats(J)
    J.record("K7 a green circle is drawn", g1 > 300, f"green px={g1} {count_drawn(c)}")
    J.record("K7 'undo that' removes it", g1 > 300 and g2 < g1 * 0.3, f"green px {g1}->{g2}", [J.shot("k7-undone")])


def s8(c, J):
    k, lw = c.speak(clip("scrolltabs", 1)); c.timing("K8", c.first_action_after(k, lw)); time.sleep(10)
    J.move(50, 50); J.move(J.SW - 80, J.SH // 2); time.sleep(0.3); J.key_combo(0x11, 0x09); time.sleep(0.5)   # Ctrl+Tab
    J.move(J.SW // 2, J.SH // 2)
    ok, st, took = wait_recipes(300)
    J.record("K8 the test moves the mouse and switches the tab mid-task, the task still finishes", ok, f"{brief(st)} took={took:.0f}s", [J.shot("k8")])


def s9(c, J):
    k, lw = c.speak(clip("scrolltabs", 0)); c.timing("K9", c.first_action_after(k, lw))
    ok, st, _ = wait_recipes(240)
    before = [t[2] for t in st]
    k2, lw2 = c.speak(clip("more", 1)); time.sleep(15); after = [t[2] for t in recipe_tabs_state()]
    J.record("K9 'scroll down a bit more' scrolls the recipe on from where it was", ok and sum(after) > sum(before) + 100, f"{before} -> {after}")
    k3, lw3 = c.speak(clip("understand", 0)); time.sleep(20)
    txt = " ".join(d for ms, ev, d in c.app.lines()[k3:] if ev in ("brain_text", "view", "heard")).lower()
    J.record("K9 'do you understand the task?' is answered about the recipe task", any(w in txt for w in ("recipe", "cake", "cookie", "tab")), txt[:300], [J.shot("k9")])


def s10(c, J):
    import itertools
    cases = [("chrome1", 0), ("chrome1", 1), ("chrome2", 0), ("chrome2", 1), ("chrome3", 0), ("chrome3", 1)]
    bad = []; heard_all = []
    for name, v in cases:
        k, lw = c.speak(clip(name, v)); r = c.app.wait("heard", None, 30, after=k)
        h = (r[2] if r else "").lower(); heard_all.append((name, VOICES[v][3:8], h))
        if "chrome" not in h or "crime" in h or h.count("chrome") > 1: bad.append((name, VOICES[v][3:8], h[:80]))
        time.sleep(2)
    # US Windows voice (SAPI) saying the same, to compare with the Australian ones
    w = os.path.join(c.d, "us_chrome.wav")
    ps = ("Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; try { $s.SelectVoice('Microsoft David Desktop') } catch {}; "
          "$f = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, [System.Speech.AudioFormat.AudioChannel]::Mono); "
          f"$s.SetOutputToWaveFile('{w}', $f); $s.Speak('Open Chrome.'); $s.Dispose()")
    subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True)
    k, lw = c.speak(w); r = c.app.wait("heard", None, 30, after=k); h = (r[2] if r else "").lower(); heard_all.append(("us", "David", h))
    if "chrome" not in h or "crime" in h: bad.append(("us", "David", h))
    J.record("K10 Australian and US voices: 'Chrome' is heard once, as Chrome, never 'crime'", not bad, f"heard={heard_all} bad={bad}", [J.shot("k10")])


def s11(c, J):
    k, lw = c.speak(clip("drawsomething", 0)); c.timing("K11", c.first_action_after(k, lw, 20)); time.sleep(12)
    asked = [d for ms, ev, d in c.app.lines()[k:] if ev in ("brain_text", "view") and "?" in d]
    r0 = colour_stats(J)
    k2, lw2 = c.speak(clip("arocket", 1)); time.sleep(40); r, b, g = colour_stats(J)
    J.record("K11 Jarvis asks what to draw", bool(asked), str(asked[:2]))
    J.record("K11 answering 'a rocket' draws a rocket", any(i[0] in ("svg", "art") for i in items(c, k2)), f"colours before={r0} after={(r, b, g)} {count_drawn(c)}", [J.shot("k11")])


def s12(c, J):
    res = []
    for i in range(3):
        k, lw = c.speak(clip("wiki", i)); a = c.first_action_after(k, lw, 90); c.timing(f"K12.{i+1}", a); res.append(a)
        time.sleep(12)
    good = [a for a in res if a is not None]
    med = sorted(good)[len(good) // 2] if good else None
    J.record("K12 last word to first action, median of 3 (bar 1.5 s, 2 s max; raw)", med is not None and med < 2.0, f"raw={res} median={med} (aim 1.5)")
    J.record("K12 same, minus the measured US-to-Sydney hop", med is not None and med - HOP < 1.5, f"hop={HOP:.2f}s minus_hop={None if med is None else round(med - HOP, 2)}")


def s13(c, J):
    """Joel 20 Dec 9:38pm: 'I did Control + Shift + Space and Jarvis never popped up.' Asleep (login start) -> Ctrl+Shift+Space."""
    reg = c.app.find("summon_hotkey")
    hidden_before = J.win("Jarvis pill") is None
    k = c.app.mark(); J.key_combo(0x11, 0x10, 0x20); t0 = time.time()
    got = c.app.wait("summon", None, 5, after=k)
    lis = c.app.wait("listen", "on", 5, after=k)
    t_vis = None
    while time.time() - t0 < 5:
        if J.win("Jarvis pill"):
            t_vis = round(time.time() - t0, 2); break
        time.sleep(0.1)
    J.record("K13 Ctrl+Shift+Space is registered at a login start", bool(reg) and "ok=true" in reg[2], f"summon_hotkey={reg}")
    J.record("K13 Jarvis starts hidden (asleep) at a login start", hidden_before, f"pill visible before key={not hidden_before}")
    J.record("K13 Ctrl+Shift+Space wakes Jarvis: pill on screen within 2 s and listening", got is not None and lis is not None and t_vis is not None and t_vis <= 2.0,
             f"summon={got} listen={lis} pill_visible_after={t_vis}s", [J.shot("k13")])
    # j5-7: Explorer restarting sends TaskbarCreated: the tray icon is added again.
    import ctypes
    u32 = ctypes.windll.user32
    hwnd = u32.FindWindowW("Jarvis.Layer", "Jarvis pill")
    kt = c.app.mark(); u32.PostMessageW(hwnd, u32.RegisterWindowMessageW("TaskbarCreated"), 0, 0)
    added = c.app.wait("tray", "add", 10, after=kt)
    J.record("K13 the tray icon is put back when the taskbar restarts", bool(hwnd) and added is not None, f"pill hwnd={hwnd} tray={added}")
    # j5-2: the shortcut pressed the moment it is registered, long before Jarvis is ready, still wakes him.
    c.app.stop()
    try: shutil.copy(c.app.log_path, os.path.join(J.OUT, "k-events-1.log"))
    except OSError: pass
    c.app = J.App("k", args=["--background"], real=True, extra_env=c.env, in_shots=True)
    t0 = time.time()
    while time.time() - t0 < 60 and not c.app.find("hotkey", "ok=true"):
        time.sleep(0.02)
    ready_first = c.app.find("voice", "Ready")
    J.key_combo(0x11, 0x10, 0x20)
    woke = c.app.wait("sleep", "off", 90)
    J.record("K13 Ctrl+Shift+Space pressed during start-up is not lost", woke is not None, f"woke={woke} already ready when pressed={ready_first}", [J.shot("k13-early")])


def s14(c, J):
    """Joel 20 Dec 9:38pm: 'I also said Jarvis and nothing happened either.' Asleep -> say 'Jarvis, new tab.'"""
    w = os.path.abspath(os.path.join(CLIPDIR, "jarvis_new_tab__en-AU-NatashaNeural.wav"))
    k = c.app.mark(); c.app.say(w); t0 = time.time()
    clip_ok = c.app.wait("audio_clip", None, 30, after=k)
    heard = c.app.wait("voice", "Heard", 30, after=k)
    woke = c.app.wait("wake_word", None, 30, after=k)
    t_vis = None
    while time.time() - t0 < 30:
        if J.win("Jarvis pill"):
            t_vis = round(time.time() - t0, 2); break
        time.sleep(0.1)
    voice = [d for ms, ev, d in c.app.lines()[k:] if ev == "voice"][:6]
    J.record("K14 the microphone hears speech while asleep", clip_ok is not None and heard is not None, f"audio_clip={clip_ok} voice={voice}")
    J.record("K14 saying 'Jarvis, ...' while asleep wakes Jarvis (pill on screen)", woke is not None and t_vis is not None, f"wake_word={woke} pill_visible_after={t_vis}s", [J.shot("k14")])


# ---- Jarvis 1.6.24 (Joel 20 Dec 2026 picks 18, 19, 20, 31) ----
POSTS = []   # what Jarvis sent to the stand-in for Alan's server (K16)
PHONE = {"tasks": []}
EXTRA_ENV = {"15": {"JARVIS_TEST_SCHEDULE_DIR": r"C:\k15-state"},
             "16": {"JARVIS_TEST_SCHEDULE_DIR": r"C:\k16-state", "JARVIS_TEST_PHONE_URL": "http://127.0.0.1:8097/up", "JARVIS_TEST_SPEED_URL": "http://127.0.0.1:8097/up"},
             "17": {"JARVIS_TEST_SCHEDULE_DIR": r"C:\k17-state", "JARVIS_TEST_INJECTED_IS_PHYSICAL": "1"},
             "19": {"JARVIS_TEST_INJECTED_IS_PHYSICAL": "1"},
             # 1.6.44: reminders and the saved "where I left off" live under this folder in the test (as K15-K17 do for the schedule)
             "23": {"JARVIS_TEST_SCHEDULE_DIR": r"C:\k23-state"}, "24": {"JARVIS_TEST_SCHEDULE_DIR": r"C:\k24-state"},
             "26": {"JARVIS_TEST_SCHEDULE_DIR": r"C:\k26-state"}, "29": {"JARVIS_TEST_SCHEDULE_DIR": r"C:\k29-state"}}


def serve_alan():
    import http.server, threading
    class H(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            b = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or b"{}")
            POSTS.append(b)
            out = {"ok": True}
            if b.get("kind") == "phone":
                out = {"tasks": PHONE["tasks"]}; PHONE["tasks"] = []
            raw = json.dumps(out).encode(); self.send_response(200); self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(raw))); self.end_headers(); self.wfile.write(raw)
        def log_message(self, *a): pass
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 8097), H); threading.Thread(target=srv.serve_forever, daemon=True).start()


def s15(c, J):
    """18: a task that went cleanly is remembered; the same words again replay its steps with no Claude turn."""
    k, lw = c.speak(clip("findbutter", 0)); c.timing("K15", c.first_action_after(k, lw))
    t0 = time.time()
    while time.time() - t0 < 120 and not c.app.find("task_secs", None, after=k):
        time.sleep(1)
    first = c.app.find("task_secs", None, after=k)
    time.sleep(4)
    k2, lw2 = c.speak(clip("findbutter", 0))
    rep = c.app.wait("replay", None, 30, after=k2)
    done = c.app.wait("replay_done", None, 30, after=k2)
    claude2 = [d for ms, ev, d in c.app.lines()[k2:] if ev == "claude"]
    first_act = c.first_action_after(k2, lw2, timeout=20)
    J.record("K15 the first 'find the word butter' task finishes and is timed", first is not None, f"task_secs={first}")
    J.record("K15 saying it again replays the remembered steps (no Claude turn)", rep is not None and done is not None and "ok" in done[2] and not claude2,
             f"replay={rep} done={done} claude after={claude2}", [J.shot("k15")])
    ready = c.app.wait("session", "Ready", 15, after=k2)
    J.record("K15 after the replay the session is Ready again (not stuck Running)", ready is not None, f"ready={ready}")
    J.record("K15 the replay's first action within 1.5 s of the last word", first_act is not None and first_act < 1.5, f"first action after last word = {first_act}")
    # 22 Dec 2026: "replay_done ok" once came with no key pressed at all. act_type is written by the code that sends the keys.
    J.record("K15 the replay really types the words (keys sent, not only logged)", bool(c.events(("act_type",), k2)), f"act_type={c.events(('act_type',), k2)[:2]}")
    # Sixteen or more looks later the screenshot of the last task is gone: the replay must still press its keys, or go to Claude, never claim it.
    c.speak(clip("scrolltabs", 0)); time.sleep(12)
    k3, _ = c.speak(clip("findbutter", 0)); c.app.wait("task_secs", None, 60, after=k3); time.sleep(1)
    J.record("K15 the same task again after other work: the words are really typed", bool(c.events(("act_type",), k3)),
             f"replay={c.events(('replay', 'replay_done', 'replay_failed'), k3)[:3]} act_type={c.events(('act_type',), k3)[:2]}", [J.shot("k15-aged")])


def s16(c, J):
    """31: a task sent from his phone is picked up and run; 20: a task over 4 s is sent to Alan, a quick one is not."""
    serve_alan()
    PHONE["tasks"] = ["open a new tab"]
    k = c.app.mark(); t0 = time.time(); got = None
    while time.time() - t0 < 40 and got is None:
        got = c.app.find("phone_task", None, after=k); time.sleep(0.5)
    ran = c.app.wait("fast", None, 15, after=k) or c.app.wait("claude", None, 15, after=k)
    J.record("K16 a task from his phone is picked up within 25 s", got is not None and time.time() - t0 < 40, f"phone_task={got}")
    J.record("K16 the phone task runs", ran is not None, f"ran={ran}", [J.shot("k16-phone")])
    time.sleep(5)
    k2, lw2 = c.speak(clip("findbutter", 0))
    t1 = time.time(); sec = None
    while time.time() - t1 < 120 and sec is None:
        sec = c.app.find("task_secs", None, after=k2); time.sleep(1)
    time.sleep(3)
    took = float(sec[2].split()[0]) if sec else None
    speed = [p for p in POSTS if p.get("kind") == "speed"]
    if took is not None and took > 4:
        J.record("K16 a task over 4 s is sent to Alan with its time", len(speed) == 1 and abs(speed[0]["speed"]["secs"] - took) < 0.2, f"took={took} posts={speed}")
    else:
        J.record("K16 a task under 4 s is NOT sent to Alan", not speed, f"took={took} posts={speed}")


def s17(c, J):
    """19: 'watch me', the person clicks, 'that's it', 'remember this as the butter thing' saves it as a routine."""
    k, _ = c.speak(clip("watchme", 0)); st = c.app.wait("watch", "start", 20, after=k)
    time.sleep(1.5)
    J.click(J.SW // 3, J.SH // 3); time.sleep(0.8); J.click(J.SW // 2, J.SH // 2); time.sleep(1.5)
    k2, _ = c.speak(clip("thatsit", 0)); dn = c.app.wait("watch", "done", 20, after=k2)
    k3, _ = c.speak(clip("savebutter", 0)); sv = c.app.wait("watch", "saved", 20, after=k3)
    n = int(dn[2].split()[1]) if dn else 0
    J.record("K17 'watch me' starts watching", st is not None, f"watch={st}")
    J.record("K17 'that's it' ends it with the clicks seen", dn is not None and n >= 2, f"done={dn}")
    J.record("K17 'remember this as the butter thing' saves what was shown", sv is not None and "butter thing" in sv[2], f"saved={sv}", [J.shot("k17")])


def s18(c, J):
    """21 (Joel 20 Dec 11:14pm): a long web job starts in Jarvis's own Chrome window where he can see it, keeps going
    after he switches to another app, and the pill says where it is working; it never pulls focus back."""
    import ctypes, subprocess
    k, lw = c.speak(clip("research", 0))
    bg = c.app.wait("background", None, 20, after=k)
    w1 = c.app.wait("working_in", None, 90, after=k)
    np = subprocess.Popen(["notepad.exe"]); time.sleep(3)
    buf = ctypes.create_unicode_buffer(256)
    def front():
        ctypes.windll.user32.GetWindowTextW(ctypes.windll.user32.GetForegroundWindow(), buf, 256); return buf.value
    f0 = front(); m = c.app.mark(); t0 = time.time(); more = None; done = None
    while time.time() - t0 < 120 and not done:
        more = more or c.app.find("working_in", None, after=m); done = c.app.find("task_secs", None, after=m) or c.app.find("session", "Terminated", after=m)
        time.sleep(1)
    f1 = front()
    try: np.kill()
    except Exception: pass
    J.record("K18 a long web job goes to Jarvis's own Chrome window", bg is not None, f"background={bg}")
    J.record("K18 the pill says where it is working", w1 is not None and "Working in Chrome" in w1[2], f"working_in={w1}", [J.shot("k18")])
    J.record("K18 it keeps working after he switches to another app", more is not None or (done is not None and "task_secs" in str(done)), f"after switch: working_in={more} done={done}")
    J.record("K18 it never pulls his app out of the front", "Notepad" in f1 or f1 == f0, f"front before={f0!r} after={f1!r}")


def s19(c, J):
    """A2279 (Joel 21 Dec 2026, see-through drawing window): 'show me where to click ...' draws boxes/arrows/labels on a
    click-through layer instead of acting, the drawing STAYS until Escape or a click (Joel 21 Dec 11:01am), and the mouse is never blocked."""
    import ctypes
    from ctypes import wintypes as wt
    u32 = ctypes.windll.user32
    pt0 = wt.POINT(); u32.GetCursorPos(ctypes.byref(pt0))
    k, lw = c.speak(clip("showme", 0)); sm = c.app.wait("showme", None, 20, after=k)
    t0 = time.time(); dr = []
    while time.time() - t0 < 90 and not dr:
        time.sleep(1.5); dr = [d for ms, ev, d in c.events(("drawings",), k) if any(w in d for w in ("rect@", "arrow@", "label@", "circle@", "point@"))]
    time.sleep(1.0)
    shot = J.shot("k19-drawn")
    hwnd = u32.FindWindowW("Jarvis.Layer", "Jarvis drawings")
    ex = u32.GetWindowLongW(hwnd, -20) & 0xFFFFFFFF if hwnd else 0
    probe = wt.POINT(J.SW // 2, J.SH // 2)
    under = u32.WindowFromPoint(probe)
    acted = [d for ms, ev, d in c.events(("action",), k) if any(w in d for w in ("Click", "Key", "Text", "Scroll", "Drag", "Move"))]
    pt1 = wt.POINT(); u32.GetCursorPos(ctypes.byref(pt1))
    SHAPES = ("rect@", "arrow@", "label@", "circle@", "point@")
    # FOUNDER-RULE Joel 21 Dec 2026 11:01am: the drawing never fades by itself. Wait well past the old 6 s fade.
    time.sleep(20)
    early = c.app.wait("showme_clear", None, 1, after=k)
    still = [d for ms, ev, d in c.events(("drawings",), k)]
    J.shot("k19-after20s")
    # A click removes it (a click does not put Jarvis to sleep, so he still hears the second request).
    u32.SetCursorPos(40, 40); time.sleep(0.3)
    u32.mouse_event(2, 0, 0, 0, 0); u32.mouse_event(4, 0, 0, 0, 0)
    gone_click = c.app.wait("showme_clear", None, 15, after=k)
    time.sleep(1.5)
    after_click = [d for ms, ev, d in c.events(("drawings",), k)]
    # A second drawing stays, then Escape removes it.
    k2, lw2 = c.speak(clip("showme", 0)); dr2 = []
    t1 = time.time()
    while time.time() - t1 < 90 and not dr2:
        time.sleep(1.5); dr2 = [d for ms, ev, d in c.events(("drawings",), k2) if any(w in d for w in SHAPES)]
    time.sleep(8)
    early2 = c.app.wait("showme_clear", None, 1, after=k2)
    VK_ESCAPE = 0x1B
    u32.keybd_event(VK_ESCAPE, 0, 0, 0); u32.keybd_event(VK_ESCAPE, 0, 2, 0)
    gone_esc = c.app.wait("showme_clear", None, 15, after=k2)
    time.sleep(1.5)
    after_esc = [d for ms, ev, d in c.events(("drawings",), k2)]
    J.record("K19 'show me where to click' is read as show-me", sm is not None, f"showme={sm}")
    labels = [i[4] for i in items(c, k) if i[0] == "label"]
    if labels:   # a 28 px label chip is 53 px high; only provable when he chose to draw a label
        J.record("K19 labels are drawn at 28 px (measured from the label boxes)", all(h == 53 for h in labels), f"label box heights={labels}")
    J.record("K19 it draws a box, arrow or label on the screen (not only words)", bool(dr), f"drawings={dr[-1] if dr else None}", [shot])
    J.record("K19 the drawing layer is click-through (WS_EX_TRANSPARENT + layered)", bool(hwnd) and bool(ex & 0x20) and bool(ex & 0x80000), f"hwnd={hwnd} exstyle={hex(ex)}")
    J.record("K19 a click at the middle of the screen lands on the app underneath, not the layer", bool(under) and under != hwnd, f"window at centre={under} layer={hwnd}")
    J.record("K19 it only draws: no click, key, scroll, drag or typing, and the mouse never moved", not acted and abs(pt1.x - pt0.x) < 3 and abs(pt1.y - pt0.y) < 3, f"acted={acted[:3]} cursor {pt0.x},{pt0.y}->{pt1.x},{pt1.y}")
    J.record("K19 the drawing does NOT fade by itself (still up after 20 s)", early is None and bool(still) and any(w in still[-1] for w in SHAPES), f"fade_event={early} last drawings={still[-1] if still else None}")
    J.record("K19 pressing Escape removes the drawing", gone_esc is not None and bool(after_esc) and not any(w in after_esc[-1] for w in SHAPES), f"removed={gone_esc} last drawings={after_esc[-1] if after_esc else None}")
    J.record("K19 a second drawing also stays 8 s without fading", bool(dr2) and early2 is None, f"drawn={dr2[-1] if dr2 else None} fade_event={early2}")
    J.record("K19 a click removes the drawing", gone_click is not None and bool(after_click) and not any(w in after_click[-1] for w in SHAPES), f"removed={gone_click} last drawings={after_click[-1] if after_click else None}")

def s20(c, J):
    """1.6.26 (Joel 21 Dec 2026 laptop test): weather today, then 'Tuesday' drew a second sun/cloud/label on top; 'Bondi at
    7 am tomorrow' did nothing; 'open Discord and message Alan' then the spoken message was carried out as orders."""
    def svg_ids():
        r = [d for ms, ev, d in c.app.lines() if ev == "drawings"]
        last = r[-1] if r else ""
        return last.count("svg@"), last
    k, lw = c.speak(clip("weather", 0)); t0 = time.time(); d1 = []
    while time.time() - t0 < 60 and not d1:
        time.sleep(2); d1 = c.events(("svg_draw",), k)
    time.sleep(3); n1, last1 = svg_ids()
    J.record("K20 'draw today's weather' draws it", bool(d1), f"drawn={d1[0][2] if d1 else None} screen={last1}", [J.shot("k20-today")])
    k2, lw2 = c.speak(clip("tuesday", 1)); t0 = time.time(); ch = []
    while time.time() - t0 < 75 and not ch:
        time.sleep(2); ch = c.events(("svg_draw", "svg_edit"), k2)
    time.sleep(4); n2, last2 = svg_ids()
    draws2 = [d for ms, ev, d in c.events(("svg_draw",), k2)]
    reps = c.events(("svg_replace",), k2)
    # One picture on screen: either it was edited in place, or the new drawing replaced the old one (never both up).
    # An added part (draw add:true) is fine; a second whole picture is not (object count may not jump by a copy).
    one = bool(ch) and n2 <= max(n1, 1) + 2
    J.record("K20 'now show Tuesday' changes the drawing, never a second copy on top", one,
             f"changes={[e for ms, e, d in ch]} replace={len(reps)} svg objects today={n1} after={n2} screen={last2}", [J.shot("k20-tuesday")])
    # Tuesday's picture may still be going up: its last edit (50 ms after the new question on 22 Dec 2026) is not the answer to the next one.
    wait_for(lambda: c.events(("task_secs",), k2) and c.app.wait("session", "Ready", 1, after=k2), 60); time.sleep(2)
    k3, lw3 = c.speak(clip("bondi", 0)); t0 = time.time(); ch3 = []
    about_bondi = lambda: "bondi" in " ".join(d for ms, e, d in c.events(("brain_text",), k3)).lower()
    while time.time() - t0 < 90 and not (ch3 and about_bondi() and c.events(("task_secs",), k3)):
        time.sleep(2); ch3 = c.events(("svg_draw", "svg_edit"), k3)
    time.sleep(4); n3, last3 = svg_ids()
    reps3 = c.events(("svg_replace",), k3); draws3 = c.events(("svg_draw",), k3)
    said3 = " ".join(d for ms, e, d in c.events(("brain_text",), k3)).lower()
    J.record("K20 'weather in Bondi at 7 am tomorrow' is looked up and drawn for Bondi (one picture, never 'already on screen')",
             bool(ch3) and "bondi" in said3 and "already on screen" not in said3 and n3 <= max(n2, 1) + 3,
             f"changes={[(e, d[:120]) for ms, e, d in ch3]} svg objects={n3} said={said3[:200]} screen={last3}", [J.shot("k20-bondi")])
    # The message: 'open Discord and message Alan', then the words of the message. They must never be acted on.
    k4, lw4 = c.speak(clip("msgalan", 1)); time.sleep(4)
    k5, lw5 = c.speak(clip("msgbody", 0)); time.sleep(4)
    # 1.6.30 (FOUNDER-RULE Joel 21 Dec 2026: "the phrase should be 'send that.'"): the message goes only at "send that".
    c.speak(clip("sendthat", 0)); time.sleep(60)
    acts = [d for ms, ev, d in c.events(("action", "fast", "reflex"), k5)]
    obeyed = [d for d in acts if any(w in d.lower() for w in ("settings", "win+i", "ms-settings", "ctrl+,"))]
    typed = [d for d in acts if "Text" in d and any(w in d.lower() for w in ("alan", "drawing", "settings", "doubled"))]
    spoke = [d for ms, ev, d in c.events(("speak",), k4)]
    J.record("K20 the dictated message is never carried out as orders (no settings opened)", not obeyed, f"acted on it={obeyed} all={acts[:8]}", [J.shot("k20-message")])
    J.record("K20 the dictated words are typed as the message (or Jarvis says why it cannot reach Discord)", bool(typed) or any(w in " ".join(spoke).lower() for w in ("sign", "log in", "login", "discord")),
             f"typed={typed} spoke={spoke[-3:]}")


def s21(c, J):
    """1.6.30 (Joel 21 Dec 2026 7:05pm laptop test): 'message Alan in Discord saying ...' was sent at his first pause while he
    was still talking, and his last part became 'Not a task, ignored'. A dictated message is taken down across pauses;
    a pause never sends it; only "send that" does, once, with every sentence, cleaned like Wispr Flow (a self-correction
    keeps only the corrected version)."""
    k1, _ = c.speak(clip("dicta", 0)); time.sleep(3)
    c.speak(clip("dictb", 0))
    time.sleep(12)  # a long quiet spell: nothing may be sent
    early = [d for ms, ev, d in c.events(("claude",), k1)]
    typed_early = [d for ms, ev, d in c.events(("action",), k1) if "Text" in d or "Enter" in d]
    J.record("K21 a dictated message is not sent at a pause or after 12 s of silence (no Claude turn, nothing typed)", not early and not typed_early,
             f"claude={early[:2]} typed={typed_early[:3]}", [J.shot("k21-held")])
    k3, _ = c.speak(clip("dictc", 0)); time.sleep(2)
    k4, _ = c.speak(clip("sendthat", 1)); t0 = time.time(); sent = []
    while time.time() - t0 < 90 and not sent:
        time.sleep(2); sent = c.events(("claude",), k4)
    time.sleep(40)
    wait_for(lambda: c.events(("task_secs",), k4), 50)  # still working: judge the message when the task has ended
    turns = c.events(("claude",), k1)
    whole = " ".join(d for ms, ev, d in turns).lower()
    J.record("K21 'send that' sends it once, with every sentence (first, second and third)", len(turns) == 1 and all(w in whole for w in ("went well", "tabs", "next test")) and "send that" not in whole.split("dictated message")[0],
             f"turns={len(turns)} sent={whole[:400]}")
    # action_full: the whole typed text (the "action" line is cut at 80 characters).
    typed = " ".join(d for ms, ev, d in c.events(("action_full", "typed_text"), k4)).lower()
    J.record("K21 the message keeps only the corrected time (4, not 3)", ("four" in typed or " 4" in typed) and "three" not in typed and not re.search(r"\b3\b", typed),
             f"typed={typed[:300]}", [J.shot("k21-sent")])


# ---- Jarvis 1.6.44 (Joel 21 Dec 2026 picks; A2348 Windows checks) ----
# These read the 1.6.44 behaviour through the same test log as K1-K21. Event names that 1.6.43 already logs (speak, voice_switch,
# memory_learned, timed_set, timed_due, typed_text, heard, brain_text, view, drawings) are used as they are; where 1.6.44 may add its own
# line (reminders, draft, sent, copied, text size) the check accepts any of the listed names AND falls back to what is spoken or on
# the real screen/clipboard/disk, so the scenario stays valid with the stub or the real Claude shim.
def spoken(c, k=0):
    """Words Jarvis said aloud since mark k (the test log's `speak` lines; nothing is played on the runner)."""
    return [d for ms, ev, d in c.events(("speak",), k)]


def written(c, k=0):
    """Everything Jarvis showed or said (spoken, brain text, view, heard lines) since mark k, lower case."""
    return " ".join(d for ms, ev, d in c.events(("speak", "brain_text", "view"), k)).lower()


def nwords(s):
    return len(s.split())


def nsent(s):
    return len([x for x in re.split(r"(?<=[.!?])\s+", s.strip()) if x])


def cfg_file(name):
    """~/.config/jarvis/<name> (USERPROFILE\\.config\\jarvis; same place src/speech.rs voice_file() uses), text or None."""
    try:
        return open(os.path.join(os.environ.get("USERPROFILE", ""), ".config", "jarvis", name), encoding="utf-8").read().strip()
    except OSError:
        return None


def memory_lines():
    """Jarvis's own memory (src/models/brain/memory.rs): %LOCALAPPDATA%\\Jarvis\\memory.txt, one line per saved fact."""
    try:
        return [l.strip() for l in open(os.path.join(os.environ.get("LOCALAPPDATA", ""), "Jarvis", "memory.txt"), encoding="utf-8").read().splitlines() if l.strip()]
    except OSError:
        return []


def get_clip():
    r = subprocess.run(["powershell", "-NoProfile", "-Command", "Get-Clipboard -Raw"], capture_output=True, text=True, timeout=20)
    return (r.stdout or "").strip()


def set_clip(text):
    subprocess.run(["powershell", "-NoProfile", "-Command", f"Set-Clipboard -Value '{text}'"], capture_output=True, timeout=20)


def wait_for(fn, timeout, step=1.0):
    t0 = time.time(); v = fn()
    while not v and time.time() - t0 < timeout:
        time.sleep(step); v = fn()
    return v


def s22(c, J):
    """Voice switch by speaking: 'use Piper' / 'use George' change ~/.config/jarvis/voice each time and say a short line;
    'use Chrome' (no voice word) must leave the voice alone."""
    v0 = cfg_file("voice")
    k1, _ = c.speak(clip("usepiper", 0))
    v1 = wait_for(lambda: (cfg_file("voice") or "").lower() in ("alan", "piper") and cfg_file("voice"), 30)
    s1_ = wait_for(lambda: spoken(c, k1), 20)
    k2, _ = c.speak(clip("usegeorge", 1))
    v2 = wait_for(lambda: (cfg_file("voice") or "").lower() == "george" and cfg_file("voice"), 30)
    s2_ = wait_for(lambda: spoken(c, k2), 20)
    sw = len(c.events(("voice_switch",), k1))
    k3, _ = c.speak(clip("usechrome", 0)); time.sleep(10)
    v3 = cfg_file("voice"); sw3 = len(c.events(("voice_switch",), k3))
    J.record("K22 'Jarvis, use Piper' switches the voice file to the Piper voice (Alan)", bool(v1), f"voice file: {v0!r} -> {v1!r}")
    J.record("K22 then 'Jarvis, use George' switches it again, to George", bool(v2) and v2 != v1, f"voice file: {v1!r} -> {v2!r} voice_switch events={sw}")
    J.record("K22 each switch is confirmed aloud with one short line (12 words or fewer)", bool(s1_) and bool(s2_) and nwords(s1_[0]) <= 12 and nwords(s2_[0]) <= 12, f"piper said={s1_[:1]} george said={s2_[:1]}")
    J.record("K22 'Jarvis, use Chrome' does NOT change the voice", (v3 or "").lower() == "george" and sw3 == 0, f"voice file after={v3!r} voice_switch events={sw3}", [J.shot("k22")])


def s23(c, J):
    """Reminders: 'remind me in two minutes to call Jon' -> listed by 'what are my reminders' -> 'cancel the reminder' removes it -> it never fires."""
    k, _ = c.speak(clip("remind", 0)); t_set = time.time()
    got = wait_for(lambda: c.events(("timed_set", "reminder_set", "reminder_added"), k), 60)
    ack = wait_for(lambda: spoken(c, k), 30)
    secs = None
    for ms, ev, d in got or []:
        m = re.match(r"(\d+)s", d.strip())
        if m: secs = int(m.group(1))
    J.record("K23 'remind me in two minutes to call Jon' is set (a reminder event or a spoken acknowledgement; 100-140 s when the event carries seconds)",
             (bool(got) and (secs is None or 100 <= secs <= 140)) or any(re.search(r"\bjoh?n\b", a.lower()) or "remind" in a.lower() for a in ack or []), f"events={got[:2] if got else None} secs={secs} said={(ack or [])[:2]}")
    time.sleep(3)
    k2, _ = c.speak(clip("listremind", 1)); said2 = wait_for(lambda: " ".join(spoken(c, k2)).lower(), 60)
    J.record("K23 'what are my reminders' lists it (mentions calling Jon)", bool(re.search(r"\bjoh?n\b", (said2 or "").lower())), f"said={said2!r}")
    time.sleep(3)
    k3, _ = c.speak(clip("cancelremind", 0)); said3 = wait_for(lambda: " ".join(spoken(c, k3)).lower(), 60)
    time.sleep(3)
    k4, _ = c.speak(clip("listremind", 0)); said4 = wait_for(lambda: " ".join(spoken(c, k4)).lower(), 60)
    J.record("K23 'cancel the reminder' removes it (confirmed, and the list no longer has Jon)", bool(said3) and not re.search(r"\bjoh?n\b", (said4 or "john").lower()), f"cancel said={said3!r} list now={said4!r}")
    # never fires: wait past the original two minutes
    time.sleep(max(0, 140 - (time.time() - t_set)))
    due = c.events(("timed_due", "reminder_due", "reminder_fired"), k3)
    late = [d for d in spoken(c, k4)[1:] if re.search(r"call joh?n", d.lower())]
    J.record("K23 it never fires after the cancel (nothing due, 'call Jon' not spoken, 140 s after it was set)", not due and not late, f"due={due[:2]} spoken later={late[:2]}", [J.shot("k23")])


CAL = re.compile(r"calendar|meeting|appointment|agenda|schedule|you have \d|your day|good morning", re.I)


def s24(c, J):
    """'What's next today' is two short spoken lines at most; and waking Jarvis never starts a calendar briefing on its own (20 s watched).
    Runs asleep like K13/K14 (login start), woken with Ctrl+Shift+Space."""
    k = c.app.mark(); J.key_combo(0x11, 0x10, 0x20)
    woke = c.app.wait("summon", None, 10, after=k); t_vis = wait_for(lambda: J.win("Jarvis pill"), 10, 0.2)
    time.sleep(20)
    said = [d for d in spoken(c, k)] + [d for ms, ev, d in c.events(("brain_text", "claude", "view"), k)]
    cal = [d for d in said if CAL.search(d)]
    J.record("K24 after waking Jarvis, nothing is said about the calendar for 20 s (no morning briefing)", woke is not None and not cal and not spoken(c, k),
             f"summon={woke} pill={bool(t_vis)} spoken={spoken(c, k)[:2]} calendar lines={cal[:2]}", [J.shot("k24-woken")])
    k2, _ = c.speak(clip("whatsnext", 0)); line = wait_for(lambda: spoken(c, k2), 90)
    txt = " ".join(line or "")
    J.record("K24 'what's next today' is answered aloud in two short lines at most (2 sentences, 40 words)", bool(line) and nsent(txt) <= 2 and nwords(txt) <= 40, f"spoken={txt!r} sentences={nsent(txt)} words={nwords(txt)}", [J.shot("k24")])


def s25(c, J):
    """'Copy that text': with the recipe heading selected on the page, the clipboard gets it and Jarvis says Copied."""
    set_clip("K25-before")
    n = 0
    for t in tabs():
        if f"127.0.0.1:{SITE_PORT}" in t.get("url", ""):
            n += 1 if cdp_eval(t["webSocketDebuggerUrl"], "(function(){var e=document.getElementById('recipe');var r=document.createRange();r.selectNodeContents(e);var s=getSelection();s.removeAllRanges();s.addRange(r);return 1})()") else 0
    k, _ = c.speak(clip("copytext", 0))
    cl = wait_for(lambda: (lambda x: x if x and x != "K25-before" else None)(get_clip()), 60)
    said = wait_for(lambda: " ".join(spoken(c, k)).lower(), 30)
    J.record("K25 'copy that text' puts the selected text on the clipboard", bool(cl) and "recipe" in cl.lower(), f"tabs selected={n} clipboard={cl!r}", [J.shot("k25")])
    J.record("K25 Jarvis says Copied", "copied" in (said or ""), f"said={said!r}")


def s26(c, J):
    """'Pick up where I left off' after a task and a restart of Jarvis."""
    k, lw = c.speak(clip("scrolltabs", 0)); ok, st, _ = wait_recipes(240)
    wait_for(lambda: c.app.find("task_secs", None, after=k), 60); time.sleep(5)
    c.restart()
    k2, _ = c.speak(clip("pickup", 0))
    wait_for(lambda: c.events(("speak", "brain_text", "claude", "action", "fast"), k2), 90); time.sleep(8)
    txt = written(c, k2)   # only what Jarvis said or showed: the prompt sent to Claude carries the saved task words
    words = ("recipe", "cake", "cookie", "chocolate", "tab", "scroll")
    lost = re.search(r"(don't|do not|can't|cannot) (know|remember|recall|find)|nothing (earlier|before|to pick)|no (earlier|previous) task", txt)
    J.record("K26 the first task finished before the restart (setup)", ok, f"{brief(st)}")
    J.record("K26 after a restart, 'pick up where I left off' answers about the earlier task (recipes, tabs, scrolling)", any(w in txt for w in words) and not lost, f"after restart: {txt[:300]!r}", [J.shot("k26")])


def s27(c, J):
    """Correction: 'no, I meant X' is saved to Jarvis's memory file and he says 'Got it'."""
    before = memory_lines()
    k, _ = c.speak(clip("weather", 0)); wait_for(lambda: c.events(("svg_draw",), k), 60)
    k2, _ = c.speak(clip("correct", 1))
    wait_for(lambda: c.events(("memory_learned",), k2) or [l for l in memory_lines() if l not in before], 90)
    time.sleep(2)
    new = [l for l in memory_lines() if l not in before]; said = " ".join(spoken(c, k2)).lower()
    J.record("K27 'no, I meant the Bondi office, not Manly' is saved to the memory file (a new line naming Bondi)", any("bondi" in l.lower() for l in new), f"new lines={new[:3]} event={c.events(('memory_learned',), k2)[:1]}")
    J.record("K27 Jarvis says 'Got it'", "got it" in said, f"said={said[:200]!r}", [J.shot("k27")])


SENDISH = re.compile(r"ctrl\+enter|\bsend\b|\bsent\b", re.I)
SEND_EVENTS = ("typed_sent", "reply_sent", "send_step", "sent", "email_sent")


def s28(c, J):
    """'Reply to this' shows or reads a draft and sends NOTHING; only after 'send' is a send step issued. The page is a local stand-in message."""
    def clicks():
        for t in tabs():
            if f"127.0.0.1:{SITE_PORT}" in t.get("url", "") and "mail" in t.get("url", ""):
                return cdp_eval(t["webSocketDebuggerUrl"], "window.__sent||0") or 0
        return 0
    def send_acts(k):
        return [d for ms, ev, d in c.events(("action", "fast", "reflex", "act_type"), k) if SENDISH.search(d)] + [d for ms, ev, d in c.events(SEND_EVENTS, k)]
    k, _ = c.speak(clip("replythis", 0))
    draft = wait_for(lambda: c.events(("draft", "draft_reply", "reply_draft"), k) or [x for x in spoken(c, k) + [d for ms, ev, d in c.events(("brain_text", "view"), k)] if re.search(r"draft|friday|lunch", x, re.I)], 120)
    time.sleep(15)
    pre = send_acts(k)
    J.record("K28 'reply to this' shows or reads a draft reply (mentions the draft, Friday or lunch)", bool(draft), f"draft={str(draft)[:240]}", [J.shot("k28-draft")])
    J.record("K28 nothing is sent before 'send' (no send action or event, the page's Send button not pressed)", not pre and clicks() == 0, f"send actions={pre[:3]} page send clicks={clicks()}")
    k2, _ = c.speak(clip("send", 1))
    after = wait_for(lambda: send_acts(k2) or clicks() or [x for x in spoken(c, k2) if re.search(r"\bsent\b", x, re.I)], 90)
    J.record("K28 after 'send' a send step is issued (Send pressed, Ctrl+Enter, or a sent event)", bool(after), f"after={str(after)[:240]} page send clicks={clicks()}", [J.shot("k28-sent")])


def s29(c, J):
    """A2348, the four Windows checks: (a) short spoken answers, (b) memory across a restart, (c) text size 34 px / labels 28 px,
    (d) 'close this window' sends Alt+F4 to the focused window while Jarvis stays alive."""
    # (a) short answers, read aloud
    outs = []
    for name in ("capital", "tellsydney"):
        k, _ = c.speak(clip(name, 0)); line = wait_for(lambda: spoken(c, k), 90); outs.append((name, " ".join(line or "")))
        time.sleep(3)
    J.record("K29a spoken answers are short and read aloud (each spoken, 40 words or fewer, 3 sentences or fewer, no paragraphs)",
             all(t and nwords(t) <= 40 and nsent(t) <= 3 for _, t in outs), f"{[(n, nwords(t), nsent(t), t[:90]) for n, t in outs]}")
    # (c) text size, measured on the drawn box: a reply is 45 px a line at 34 px text, plus 20 px of padding.
    heights = [i[4] for i in items(c) if i[0] == "reply"]
    J.record("K29c reply text is drawn at 34 px (measured from the reply boxes)", bool(heights) and all((h - 20) % 45 == 0 for h in heights),
             f"reply box heights={heights}", [J.shot("k29-text")])
    # (d) close this window: a test window is focused; Jarvis says it; the window goes, Jarvis stays
    title = "Jarvis CI close me"
    p, out = J.start_form(title, "k29-form.txt"); time.sleep(1.5)
    k, _ = c.speak(clip("closewindow", 1))
    gone = wait_for(lambda: J.find_window(title) is None and p.poll() is not None, 60, 0.5)
    alive = c.app.p.poll() is None and bool(J.win("Jarvis pill"))
    try: p.kill()
    except Exception: pass
    J.record("K29d 'close this window' closes the focused window (Alt+F4)", bool(gone), f"form window gone={bool(gone)} said={spoken(c, k)[:2]} acts={[d for ms, ev, d in c.events(('action', 'fast', 'reflex'), k)][:3]}", [J.shot("k29-close")])
    J.record("K29d Jarvis itself stays alive (process running, pill on screen)", alive, f"jarvis running={c.app.p.poll() is None} pill={bool(J.win('Jarvis pill'))}")
    # (b) memory across a new session
    k, _ = c.speak(clip("remember", 0)); wait_for(lambda: c.events(("memory_learned",), k) or [l for l in memory_lines() if "biscuit" in l.lower()], 90)
    saved = [l for l in memory_lines() if "biscuit" in l.lower()]
    c.restart()
    k2, _ = c.speak(clip("dogname", 1)); ans = wait_for(lambda: "biscuit" in written(c, k2) and written(c, k2), 90)
    J.record("K29b a fact told earlier ('my dog is called Biscuit') is recalled in a new session", bool(ans), f"saved lines={saved[:2]} after restart said={written(c, k2)[:200]!r}", [J.shot("k29-memory")])


def s30(c, J):
    """22 Dec 2026 laptop test: the weather tab was opened, closed, then looked up again in a new Chrome window.
    Part 1, real Claude: weather, then a follow-up question, never adds a window or loses the first page. Part 2, scripted
    brain (planted): a click on a window's X and Alt+F4 that nobody asked for are both refused and the window stays."""
    web = lambda: [t["url"] for t in tabs() if t.get("url", "").startswith("http")]
    def chrome_windows():
        import ctypes
        u = ctypes.windll.user32; n = []
        @ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)
        def cb(h, _):
            b = ctypes.create_unicode_buffer(300); u.GetWindowTextW(ctypes.c_void_p(h), b, 300)
            if u.IsWindowVisible(ctypes.c_void_p(h)) and b.value.endswith("Google Chrome"): n.append(b.value)
            return True
        u.EnumWindows(cb, 0); return n
    k, _ = c.speak(clip("bondiweb", 0)); done = wait_for(lambda: c.events(("task_secs",), k), 120); time.sleep(3)
    t1, w1 = web(), chrome_windows()
    k2, _ = c.speak(clip("rainstop", 1)); done2 = wait_for(lambda: c.events(("task_secs",), k2), 120); time.sleep(3)
    t2, w2 = web(), chrome_windows()
    plans = [d[:160] for ms, ev, d in c.events(("page_plan",), k)]
    J.record("K30 'go to the weather at Bondi' opens one page", bool(done) and len(t1) == 1, f"pages={t1} windows={w1} plans={plans}", [J.shot("k30-first")])
    J.record("K30 the follow-up question is answered from the page already open (no extra tab, no new window, nothing closed)",
             bool(done2) and len(t1) >= 1 and len(t2) == len(t1) and len(w2) == len(w1),
             f"pages before={t1} after={t2} windows before={w1} after={w2} plans={plans} said={written(c, k2)[-200:]!r}", [J.shot("k30-followup")])
    # Part 2: planted
    title = "Jarvis CI keep me"
    p, _o = J.start_form(title, "k30-form.txt"); time.sleep(1.5)
    import ctypes
    sw, sh = ctypes.windll.user32.GetSystemMetrics(0), ctypes.windll.user32.GetSystemMetrics(1)
    l, t, r, b = J.find_window(title)[1]
    x = {"name": "click", "args": {"target": {"point": {"x": round((r - 28) / (sw - 1), 4), "y": round((t + 16) / (sh - 1), 4)}}}}
    script = os.path.join(J.WORK, "k30-stub.json")
    # the first reply answers the warm-up turn, so the planted steps start at the second
    json.dump([{"calls": [], "say": ""}, {"calls": [x], "say": "x"}, {"calls": [{"name": "key", "args": {"chord": ["Alt", "F4"]}}], "say": "y"}, {"calls": [], "say": "Left it open."}], open(script, "w"))
    c.env = dict(c.env, JARVIS_CLAUDE=os.path.join(J.STUB_DIR, "claude.cmd"), STUB_SCRIPT=script)
    c.restart()
    l, t, r, b = J.find_window(title)[1]; J.click((l + r) // 2, (t + b) // 2)
    k3, _ = c.speak(clip("askcapital", 0)); wait_for(lambda: c.events(("task_secs",), k3), 60); time.sleep(2)
    refused = [d for ms, ev, d in c.events(("unasked_close_refused",), k3)]
    acts = [d for ms, ev, d in c.events(("action",), k3)]
    J.record("K30 an unasked click on a window's X and an unasked Alt+F4 are both refused and the window stays open",
             any(d.startswith("X of") for d in refused) and any("F4" in d for d in refused) and J.find_window(title) is not None and p.poll() is None,
             f"refused={refused} acts={acts} form at={(l, t, r, b)} screen={(sw, sh)}", [J.shot("k30-planted")])
    try: p.kill()
    except Exception: pass


SC = {1: s1, 2: s2, 3: s3, 4: s4, 5: s5, 6: s6, 7: s7, 8: s8, 9: s9, 10: s10, 11: s11, 12: s12, 13: s13, 14: s14, 15: s15, 16: s16, 17: s17, 18: s18, 19: s19, 20: s20, 21: s21, 22: s22, 23: s23, 24: s24, 25: s25, 26: s26, 27: s27, 28: s28, 29: s29, 30: s30}


def run(Jmod):
    global HOP
    n = int(os.environ.get("K_SCEN", "1"))
    HOP = hop_seconds()
    c = Ctx(Jmod)
    try:
        c.start()
        SC[n](c, Jmod)
    finally:
        c.stop()
        try:
            shutil.copy(r"C:\jarvis-relay\relay-rtt.log", os.path.join(Jmod.OUT, "relay-rtt.log"))
        except OSError:
            pass
        json.dump({"scenario": n, "hop_s": HOP, "timings": TIMES}, open(os.path.join(Jmod.OUT, f"k{n}-timings.json"), "w"), indent=1)
