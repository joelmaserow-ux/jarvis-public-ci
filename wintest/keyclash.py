"""Suite G (Joel 18 Dec 2026, his laptop): another app holds Ctrl+Space, and Jarvis is started twice.

    python keyclash.py <Jarvis folder> <out dir>

G1 a helper process takes Ctrl+Space first (RegisterHotKey); Jarvis then starts and registers a different
   free shortcut (log: hotkey <other> ok=true), instead of only saying Ctrl+Space is taken.
G2 the shortcut it fell back to really works: pressing it opens listening (log: toggle).
G3 a second start closes the first copy; the second copy holds a shortcut.
G4 started the way the launcher starts it (detached, no console), jarvis.exe writes jarvis.log next to itself.
Planted fail: JARVIS_KEYCLASH_PLANT=1 runs G1 with Ctrl+Space free, which must FAIL G1.
"""
import ctypes, json, os, subprocess, sys, time

jdir, out = sys.argv[1], sys.argv[2]
os.makedirs(out, exist_ok=True)
EXE = os.path.join(jdir, "jarvis.exe")
results = []
def record(name, ok, detail=""):
    results.append({"name": name, "ok": bool(ok), "detail": str(detail)[-400:]})
    print(("PASS " if ok else "FAIL ") + name + "  " + str(detail)[-300:], flush=True)

HOLDER = r'''
import ctypes, sys, time
u = ctypes.windll.user32
ok = u.RegisterHotKey(None, 1, 0x0002 | 0x4000, 0x20)   # MOD_CONTROL|MOD_NOREPEAT, VK_SPACE
print("held" if ok else "notheld", flush=True)
time.sleep(600)
'''
def lines(path):
    try:
        return open(path, encoding="utf-8", errors="replace").read().splitlines()
    except OSError:
        return []
def wait_for(path, needle, secs):
    end = time.time() + secs
    while time.time() < end:
        hit = [l for l in lines(path) if needle in l]
        if hit:
            return hit
        time.sleep(0.3)
    return []
HERE = os.path.dirname(os.path.abspath(__file__))
STUB_DIR = os.path.join(os.path.abspath(out), "stubbin"); os.makedirs(STUB_DIR, exist_ok=True)
with open(os.path.join(STUB_DIR, "claude.cmd"), "w") as f:
    f.write(f'@"{sys.executable}" "{os.path.join(HERE, "stub_claude.py")}" %*\r\n')
STUB = os.path.join(os.path.abspath(out), "stub.json"); json.dump([{"say": "ok", "calls": []}], open(STUB, "w"))
def env_for(name, extra=None):
    log = os.path.join(out, f"g-{name}.log")
    if os.path.exists(log):
        os.remove(log)
    env = dict(os.environ, JARVIS_TEST_LOG=os.path.abspath(log), JARVIS_TEST_AUDIO=os.path.abspath(os.path.join(out, f"g-{name}-audio")),
               PATH=STUB_DIR + os.pathsep + os.environ["PATH"], STUB_SCRIPT=STUB, STUB_LOG=os.path.abspath(os.path.join(out, f"g-{name}-stub.log")),
               ANTHROPIC_API_KEY="test-key-must-never-reach-claude-code")
    os.makedirs(env["JARVIS_TEST_AUDIO"], exist_ok=True)
    env.update(extra or {})
    return env, log
def start(name, extra=None):
    env, log = env_for(name, extra)
    err = open(os.path.join(out, f"g-{name}.stderr.txt"), "wb")
    p = subprocess.Popen([EXE], cwd=jdir, env=env, stdin=subprocess.DEVNULL, stdout=err, stderr=err)
    return p, log
def diag(name):
    try: e = open(os.path.join(out, f"g-{name}.stderr.txt"), encoding="utf-8", errors="replace").read()[-300:]
    except OSError: e = ""
    try: e += " | error.txt: " + open(os.path.join(jdir, "jarvis-error.txt"), encoding="utf-8", errors="replace").read()[-200:]
    except OSError: pass
    return e

def press(mods, vk):
    u = ctypes.windll.user32
    for m in mods: u.keybd_event(m, 0, 0, 0)
    u.keybd_event(vk, 0, 0, 0); time.sleep(0.05); u.keybd_event(vk, 0, 2, 0)
    for m in reversed(mods): u.keybd_event(m, 0, 2, 0)

plant = os.environ.get("JARVIS_KEYCLASH_PLANT") == "1"
holder = None
if not plant:
    holder = subprocess.Popen([sys.executable, "-c", HOLDER], stdout=subprocess.PIPE, text=True)
    record("G0 helper holds Ctrl+Space", holder.stdout.readline().strip() == "held")
p1, log1 = start("first")
hk = wait_for(log1, " hotkey ", 20)
got = hk[-1] if hk else "(no hotkey line) exit=%s %s" % (p1.poll(), diag("first"))
record("G1 Ctrl+Space taken -> Jarvis registers another free shortcut", hk and "ok=true" in got and "ctrl+space" not in got, got)
VK = {"alt+space": ([0x12], 0x20), "ctrl+shift+space": ([0x11, 0x10], 0x20), "ctrl+alt+j": ([0x11, 0x12], 0x4A), "ctrl+space": ([0x11], 0x20)}
key = next((k for k in VK if f" hotkey {k} ok=true" in got), None)
if key:
    # G2 checks the fallback shortcut works, so press it once Jarvis is up (pill drawn). Start-up took 1.75-5.5 s
    # on these runners (1.2.0/1.3.0 rounds); a fixed 2 s wait raced it. A press DURING start-up is a separate
    # known gap (backlog), not what G2 measures.
    wait_for(log1, " pill state=Ready", 30)
    time.sleep(0.5)
    press(*VK[key])
    t = wait_for(log1, " toggle ", 8)
    record(f"G2 pressing the fallback {key} opens listening", bool(t), t[-1] if t else "(no toggle)")
else:
    record("G2 pressing the fallback shortcut opens listening", False, "no fallback registered")
p2, log2 = start("second")
hk2 = wait_for(log2, " hotkey ", 20)
time.sleep(1)
record("G3 a second start closes the first copy", p1.poll() is not None, f"first exit={p1.poll()}")
record("G3b the second copy holds a shortcut", hk2 and "ok=true" in hk2[-1], hk2[-1] if hk2 else "(no hotkey line) " + diag("second"))
for p in (p2,):
    try: p.terminate(); p.wait(10)
    except Exception: pass
if holder:
    holder.kill()
# G5: a blocked microphone (exact zeros) must not sit on "Listening": the pill gets the microphone note
p5, log5 = start("deadmic", extra={"JARVIS_TEST_DEAD_MIC": "1"})
wait_for(log5, " hotkey ", 20); time.sleep(2)
ctypes.windll.user32  # noqa
k5 = next((k for k in VK if any(f" hotkey {k} ok=true" in l for l in lines(log5))), None)
if k5:
    press(*VK[k5])
note = wait_for(log5, "hears only silence", 12) or wait_for(log5, "silence", 1)
record("G5 blocked microphone -> pill says it hears only silence (not just Listening)", bool(note), note[-1] if note else "(no silence note) " + " | ".join(lines(log5)[-6:]))
try: p5.terminate(); p5.wait(10)
except Exception: pass
# G4: detached + no console, exactly like the bridge; jarvis.log must appear next to the exe
jl = os.path.join(jdir, "jarvis.log")
if os.path.exists(jl):
    os.remove(jl)
# the launcher is pythonw (no console to attach to), exactly like boot.py -> bridge on Joel's laptop
pyw = os.path.join(os.path.dirname(sys.executable), "pythonw.exe")
env3, _ = env_for("detached")
launcher = ("import subprocess,sys; subprocess.Popen([sys.argv[1]], cwd=sys.argv[2], creationflags=0x00000008|0x00000200|0x08000000, "
            "stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)")
subprocess.run([pyw, "-c", launcher, EXE, jdir], env=env3, timeout=30)
ok = wait_for(jl, "started (pid", 15)
record("G4 detached start writes jarvis.log next to jarvis.exe", bool(ok), ok[-1] if ok else "(no jarvis.log)")
subprocess.run(["taskkill", "/F", "/IM", "jarvis.exe"], capture_output=True)
json.dump(results, open(os.path.join(out, "suite-g.json"), "w"), indent=1)
bad = [r for r in results if not r["ok"]]
print(f"SUITE G: {len(results) - len(bad)}/{len(results)} pass")
sys.exit(1 if bad else 0)
