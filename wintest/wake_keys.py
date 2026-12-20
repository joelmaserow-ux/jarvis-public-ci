"""A2282/A2284/A2286 (Joel 20 Dec 2026 7:19pm): Ctrl+Shift+Space wakes Jarvis and listens, Escape = 'dismiss Jarvis',
Jarvis starts with Windows asleep. Real jarvis.exe, real SendInput keys, on a Windows runner.
usage: python wintest\\wake_keys.py <exe dir> <out dir>"""
import os, subprocess, sys, time, json, ctypes, shlex

sys.argv = [sys.argv[0], "wake", sys.argv[1], sys.argv[2]]
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import jdrive as J  # noqa: E402

u32 = ctypes.windll.user32
RUN_KEY = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run"


def pill_visible():
    return J.win("Jarvis pill") is not None


def until(fn, secs):
    t0 = time.time()
    while time.time() - t0 < secs:
        if fn():
            return round(time.time() - t0, 2)
        time.sleep(0.1)
    return None


def reg_value():
    o = subprocess.run(["reg", "query", RUN_KEY, "/v", "Jarvis"], capture_output=True, text=True).stdout
    for l in o.splitlines():
        if "Jarvis" in l and "REG_SZ" in l:
            return l.split("REG_SZ", 1)[1].strip()
    return None


def kill_all():
    subprocess.run(["taskkill", "/F", "/IM", "jarvis.exe"], capture_output=True); time.sleep(2)


def main():
    subprocess.run(["reg", "delete", RUN_KEY, "/v", "Jarvis", "/f"], capture_output=True)
    # --- S1: a normal start (no test hook) writes the Windows login entry, pointing at this exe with --background
    env = {k: v for k, v in os.environ.items() if not k.startswith("JARVIS_")}
    p = subprocess.Popen([J.EXE], cwd=J.EXE_DIR, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    val = None
    t0 = time.time()
    while time.time() - t0 < 30 and not val:
        time.sleep(0.5); val = reg_value()
    J.record("S1 a normal start adds 'start with Windows' (HKCU Run value Jarvis -> this jarvis.exe --background)",
             bool(val) and "--background" in val and os.path.normcase(J.EXE) in os.path.normcase(val), f"value={val!r}")
    p.terminate(); kill_all()
    if not val:
        return
    # --- S2: start EXACTLY the login command line from the registry (what Windows runs at sign-in), with the test log on
    argv = shlex.split(val.replace("\\", "/"))
    argv = [a.replace("/", "\\") for a in argv]
    app = J.App("wake", args=argv[1:], exe=argv[0])
    try:
        ready = app.wait("voice", "Ready", 120)
        hk = app.wait("summon_hotkey", None, 10)
        time.sleep(2)
        J.record("S2 the login start runs, speech model loaded, Ctrl+Shift+Space registered", bool(ready) and bool(hk) and "ok=true" in hk[2], f"ready={bool(ready)} hotkey={hk}")
        J.record("S3 the login start is asleep: no pill on screen, not listening", not pill_visible() and app.find("listen", "on") is None,
                 f"pill={pill_visible()}", [J.shot("asleep")])
        # planted: Escape while asleep does nothing
        k = app.mark(); J.key_combo(0x1B); time.sleep(2)
        J.record("W0 planted: Escape while asleep changes nothing (no listen, no pill)", app.find("listen", None, k) is None and not pill_visible())
        # W1 Ctrl+Shift+Space wakes and listens at once
        k = app.mark(); t = time.time(); J.key_combo(0x11, 0x10, 0x20)
        tog = app.wait("toggle", "summon", 5, after=k); on = app.wait("listen", "on", 5, after=k)
        took = round(time.time() - t, 2)
        vis = until(pill_visible, 5)
        J.record("W1 Ctrl+Shift+Space (real SendInput) wakes Jarvis and starts listening within 2 s", bool(tog and on) and vis is not None and took < 2.0 + 0.5,
                 f"toggle={tog} listen={on} pill_after={vis}s took={took}s", [J.shot("woken")])
        # W2 a second press never turns listening off
        k = app.mark(); J.key_combo(0x11, 0x10, 0x20); time.sleep(2)
        J.record("W2 Ctrl+Shift+Space again keeps listening (never toggles off)", app.find("listen", "off", k) is None)
        # W3 Escape = 'dismiss Jarvis': listening off and back to sleep (pill hidden)
        k = app.mark(); J.key_combo(0x1B)
        off = app.wait("listen", "off", 5, after=k)
        gone = until(lambda: not pill_visible(), 5)
        J.record("W3 Escape (real SendInput) stops listening and puts Jarvis back to sleep, like 'dismiss Jarvis'", bool(off) and gone is not None,
                 f"listen_off={off} pill_hidden_after={gone}s", [J.shot("dismissed")])
        # W4 wakes again after Escape
        k = app.mark(); J.key_combo(0x11, 0x10, 0x20)
        on2 = app.wait("listen", "on", 5, after=k)
        J.record("W4 Ctrl+Shift+Space wakes it again after Escape", bool(on2) and until(pill_visible, 5) is not None, f"listen={on2}")
        # W5 Escape reaches other apps again once Jarvis is asleep (key released)
        k = app.mark(); J.key_combo(0x1B); app.wait("listen", "off", 5, after=k); time.sleep(1)
        form, form_out = J.start_keys()
        before = J.form_text(form_out).lower().count("esc") if hasattr(J, "form_text") else None
        J.key_combo(0x1B); time.sleep(1)
        after = J.form_text(form_out).lower().count("esc") if hasattr(J, "form_text") else None
        J.record("W5 with Jarvis asleep, Escape reaches the other app (not swallowed)", before is not None and after == before + 1, f"before={before} after={after}")
        form.terminate()
    finally:
        app.stop(); kill_all()
        subprocess.run(["reg", "delete", RUN_KEY, "/v", "Jarvis", "/f"], capture_output=True)


if __name__ == "__main__":
    try:
        main()
    except Exception:
        import traceback
        J.record("wake suite crashed", False, traceback.format_exc())
    json.dump(J.results, open(os.path.join(J.OUT, "results-wake.json"), "w"), indent=1)
    bad = [r["test"] for r in J.results if not r["pass"]]
    print(f"wake: {len(J.results) - len(bad)}/{len(J.results)} pass" + (f"  FAILED: {bad}" if bad else ""))
    sys.exit(1 if bad else 0)
