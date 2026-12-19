"""Suite H (Joel 18 Dec 2026: "make sure that the one we make with Rust can update itself").

    python selfupdate_test.py <built Jarvis folder> <Jarvis-windows.zip> <app038 dir> <out dir>

A real Rust Jarvis pill, told it is 1.1.0, finds a signed 1.1.5 on a local feed (throwaway test key, same format and
code path as the live feed), downloads it, waits until idle, swaps itself and restarts as the new version.
H1 update downloaded and checked (log update_staged 1.1.5)
H2 swap ran and the watcher saw the new copy stay up (update_done 1.1.5), old exe kept as jarvis.old-update.exe
H3 the restarted Jarvis is the real new one: it reports 1.1.5 and finds nothing newer (update_none 1.1.5)
H4 exactly one jarvis.exe runs afterwards, from the install folder
Planted: a signed update whose jarvis.exe cannot start must roll back: update_rollback, old exe back and running,
1.1.5 marked bad so it is not retried in a loop.
"""
import ctypes, hashlib, http.server, json, os, shutil, subprocess, sys, threading, time, zipfile

jdir, jzip, app038, out = sys.argv[1:5]
out = os.path.abspath(out)
os.makedirs(out, exist_ok=True)
HERE = os.path.dirname(os.path.abspath(__file__))
# The version under test, from Cargo.toml (never hardcoded: 1.2.0 H3 failed on a stale "1.1.5").
V = next((l.split("\"")[1] for l in open(os.path.join(HERE, "..", "Cargo.toml"), encoding="utf-8") if l.startswith("version")), "")
results = []


def record(name, ok, detail=""):
    results.append({"name": name, "ok": bool(ok), "detail": str(detail)[-400:]})
    print(("PASS " if ok else "FAIL ") + name + "  " + str(detail)[-300:], flush=True)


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
        time.sleep(0.5)
    return []


def jarvis_procs():
    r = subprocess.run(["powershell", "-NoProfile", "-Command",
                        "Get-Process jarvis -ErrorAction SilentlyContinue | ForEach-Object { $_.Path }"],
                       capture_output=True, text=True)
    return [l.strip() for l in r.stdout.splitlines() if l.strip()]


def kill_all():
    subprocess.run(["taskkill", "/F", "/IM", "jarvis.exe"], capture_output=True)
    subprocess.run(["taskkill", "/F", "/IM", "jarvis.old-update.exe"], capture_output=True)
    time.sleep(1)


def make_feed(name, rust_zip):
    feed = os.path.join(out, f"feed-{name}")
    work = os.path.join(out, f"work-{name}")
    shutil.rmtree(feed, ignore_errors=True)
    shutil.rmtree(work, ignore_errors=True)
    subprocess.run([sys.executable, os.path.join(HERE, "package_1_0_0.py"), app038, rust_zip, work, V], check=True)
    key = os.path.join(out, "test.key")
    subprocess.run(["node", os.path.join(HERE, "sign-update.cjs"), V, os.path.join(work, f"app-{V}-unsigned.zip"),
                    "--out", feed, "--key", key], check=True)
    shutil.copy(rust_zip, os.path.join(feed, f"Jarvis-{V}.zip"))
    return feed, open(key + ".pub.hex").read().strip()


def serve(directory, port):
    handler = lambda *a, **k: http.server.SimpleHTTPRequestHandler(*a, directory=directory, **k)
    http.server.SimpleHTTPRequestHandler.log_message = lambda *a: None
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", port), handler)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv


STUB_DIR = os.path.join(out, "stubbin")
os.makedirs(STUB_DIR, exist_ok=True)
with open(os.path.join(STUB_DIR, "claude.cmd"), "w") as f:
    f.write(f'@"{sys.executable}" "{os.path.join(HERE, "stub_claude.py")}" %*\r\n')
STUB = os.path.join(out, "stub.json")
json.dump([{"say": "ok", "calls": []}], open(STUB, "w"))


def run_case(name, rust_zip, port):
    kill_all()
    inst = os.path.join("C:\\", f"upd-{name}", "Jarvis")
    shutil.rmtree(os.path.dirname(inst), ignore_errors=True)
    shutil.copytree(jdir, inst)
    old_sha = hashlib.sha256(open(os.path.join(inst, "jarvis.exe"), "rb").read()).hexdigest()
    feed, pub = make_feed(name, rust_zip)
    srv = serve(feed, port)
    log = os.path.join(out, f"h-{name}.log")
    if os.path.exists(log):
        os.remove(log)
    audio = os.path.join(out, f"h-{name}-audio")
    os.makedirs(audio, exist_ok=True)
    env = dict(os.environ, JARVIS_TEST_LOG=log, JARVIS_TEST_AUDIO=audio, JARVIS_UPDATE_URL=f"http://127.0.0.1:{port}",
               JARVIS_UPDATE_PUB=pub, JARVIS_TEST_VERSION="1.1.0", JARVIS_UPDATE_FIRST_MS="3000",
               JARVIS_UPDATE_IDLE_MS="5000", PATH=STUB_DIR + os.pathsep + os.environ["PATH"], STUB_SCRIPT=STUB,
               STUB_LOG=os.path.join(out, f"h-{name}-stub.log"), ANTHROPIC_API_KEY="test-key-must-never-reach-claude-code")
    err = open(os.path.join(out, f"h-{name}.stderr.txt"), "wb")
    subprocess.Popen([os.path.join(inst, "jarvis.exe")], cwd=inst, env=env, stdin=subprocess.DEVNULL, stdout=err, stderr=err)
    return inst, log, old_sha, srv


# --- the real update ---------------------------------------------------------------------------------------------
# The new build must differ from the installed one, as a real release does: same exe plus 16 bytes of overlay.
newer = os.path.join(out, "Jarvis-newer.zip")
with zipfile.ZipFile(jzip) as src, zipfile.ZipFile(newer, "w", zipfile.ZIP_STORED) as dst:
    for i in src.infolist():
        data = src.read(i)
        dst.writestr(i, data + b"\0" * 16 if i.filename.endswith("jarvis.exe") else data)
inst, log, old_sha, srv = run_case("good", newer, 8971)
record(f"H1 update {V} downloaded and signature/sha checked", wait_for(log, f"update_staged {V}", 240), lines(log)[-5:])
done = wait_for(log, f"update_done {V}", 120)
record("H2 swapped while idle; watcher saw the new copy stay up",
       done and os.path.exists(os.path.join(inst, "jarvis.old-update.exe")), lines(log)[-6:])
record(f"H3 restarted Jarvis is the real {V} and finds nothing newer", wait_for(log, f"update_none {V}", 90), lines(log)[-4:])
time.sleep(3)
procs = jarvis_procs()
record("H4 exactly one jarvis.exe runs, from the install folder",
       len(procs) == 1 and procs[0].lower() == os.path.join(inst, "jarvis.exe").lower(), procs)
srv.shutdown()

# --- planted: an update that cannot start must roll back -------------------------------------------------------
broken = os.path.join(out, "Jarvis-broken.zip")
with zipfile.ZipFile(jzip) as src, zipfile.ZipFile(broken, "w", zipfile.ZIP_STORED) as dst:
    for i in src.infolist():
        data = b"this is not a program" if i.filename.endswith("jarvis.exe") else src.read(i)
        dst.writestr(i, data)
inst, log, old_sha, srv = run_case("broken", broken, 8972)
rb = wait_for(log, f"update_rollback {V}", 360)
time.sleep(5)
now_sha = hashlib.sha256(open(os.path.join(inst, "jarvis.exe"), "rb").read()).hexdigest()
bad = os.path.exists(os.path.join(inst, "update", "bad.json")) and V in open(os.path.join(inst, "update", "bad.json")).read()
procs = jarvis_procs()
record("H5 planted broken update rolls back: old exe restored, running, version marked bad",
       rb and now_sha == old_sha and bad and len(procs) == 1, {"rb": bool(rb), "same": now_sha == old_sha, "bad": bad, "procs": procs})
srv.shutdown()
kill_all()

json.dump(results, open(os.path.join(out, "suite-h.json"), "w"), indent=1)
fails = [r for r in results if not r["ok"]]
print(f"Suite H: {len(results) - len(fails)}/{len(results)} pass")
sys.exit(1 if fails else 0)
