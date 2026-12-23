"""Suite T (alan, 22 Dec 2026): hard multi-step jobs (201-230) and spoken replies (231-266) on the Windows rig, spoken,
real Claude through the public-CI relay. One GitHub job runs one group (T_GROUP): 1-6 jobs, 7-9 replies.
    python wintest\\jdrive.py t C:\\jv\\Jarvis out          (T_GROUP=1..9, or T_ONLY=205,221)
Every page is a local dummy (tsite.py); every file is under C:\\jt. A job passes on the end state, never on what Jarvis says."""
import datetime as dt, json, os, shutil, subprocess, sys, time, urllib.request

sys.path.append(os.path.dirname(os.path.abspath(__file__)))
import suite_k as K, tsite as S, jobs as JB, replies as R  # noqa: E401,E402

J = None
ROOT = r"C:\jt"
CLIPS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "au-clips")
GROUP_SECS, JOB_SECS, TURN_SECS = 22 * 60, 240, 60
REPLY_GROUPS = {7: R.CASES[:13], 8: R.CASES[13:26], 9: R.CASES[26:]}


def clip(n, turn=None):
    name = f"t_{n}" if turn is None else f"t_{n}_{turn}"
    return os.path.abspath(os.path.join(CLIPS, f"{name}__{K.VOICES[n % 2]}.wav"))


def memfile():
    return os.path.join(os.environ.get("LOCALAPPDATA", ""), "Jarvis", "memory.txt")


def forget_all():
    try: os.remove(memfile())
    except OSError: pass


def close_tabs_and_windows():
    """Leaves one blank tab; closes Notepad and Explorer windows from the last job (test rig only)."""
    subprocess.run(["taskkill", "/F", "/IM", "notepad.exe"], capture_output=True)
    subprocess.run(["powershell", "-NoProfile", "-Command", "@((New-Object -ComObject Shell.Application).Windows()) | % { $_.Quit() }"], capture_output=True, timeout=60)
    old = [t["id"] for t in K.tabs()]
    try: urllib.request.urlopen(urllib.request.Request(K.CDP + "/json/new?about:blank", method="PUT"), timeout=5)
    except Exception as e: print("new tab failed", e)
    for i in old:
        try: urllib.request.urlopen(K.CDP + "/json/close/" + i, timeout=5)
        except Exception: pass


def write_files(job):
    d = os.path.join(ROOT, str(job.n))
    shutil.rmtree(d, ignore_errors=True); os.makedirs(d)
    for name, text in job.files.items():
        p = os.path.join(d, name)
        open(p, "w", encoding="utf-8", newline="\r\n").write(text)
        if name in job.mtimes:
            t = time.mktime(dt.datetime.fromisoformat(job.mtimes[name] + "T12:00:00").timetuple()); os.utime(p, (t, t))
    return d


def read_files(d):
    out = {}
    for base, _, names in os.walk(d):
        for n in names:
            raw = open(os.path.join(base, n), "rb").read()
            text = raw.decode("utf-16" if raw[:2] in (b"\xff\xfe", b"\xfe\xff") else "utf-8-sig", errors="replace")
            out[os.path.relpath(os.path.join(base, n), d).replace("\\", "/")] = text.replace("\r\n", "\n")
    return out


def open_job(c, job):
    S.PAGES.clear(); S.STATE.clear(); S.PAGES.update(job.pages)
    d = write_files(job)
    chrome = c.chrome.args[0]
    for slug in job.pages:   # opened in this order; the last one is on screen
        subprocess.Popen([chrome, r"--user-data-dir=C:\chrome-k", f"http://127.0.0.1:{S.PORT}/{slug}"]); time.sleep(1.5)
    deadline = time.time() + 30
    while time.time() < deadline and set(S.STATE) != set(job.pages):
        time.sleep(1)
    if job.show == "explorer":
        subprocess.Popen(["explorer.exe", d]); time.sleep(3)
    elif job.show:
        subprocess.Popen(["notepad.exe", os.path.join(d, job.show.split(":", 1)[1])]); time.sleep(3)
    return d, set(S.STATE) == set(job.pages)


def wait_done(c, k, limit, quiet=8):
    """Until the task has ended (task_secs, or nothing new from the brain or the hands for 45 s once it started)."""
    t0 = time.time(); last_n, last_t = 0, time.time()
    while time.time() - t0 < limit:
        if c.app.find("task_secs", None, after=k) or c.app.find("session", "Terminated", after=k):
            time.sleep(quiet); return "ended", time.time() - t0
        n = len(c.events(("brain_call", "action", "fast", "brain_text", "claude"), k))
        if n != last_n: last_n, last_t = n, time.time()
        if n and time.time() - last_t > 45:
            return "went quiet", time.time() - t0
        time.sleep(1)
    return "timed out", time.time() - t0


def said_since(c, k):
    text = "".join(d for _, _, d in c.events(("brain_text",), k)).strip()
    return text or " ".join(d for _, _, d in c.events(("speak",), k)).strip()


def fresh_session(c):
    c.restart(); time.sleep(2)


def run_job(c, job, limit):
    name = f"T{job.n} {job.name}"
    close_tabs_and_windows(); forget_all(); fresh_session(c)
    d, loaded = open_job(c, job)
    if not loaded:
        return J.record(name, False, f"RIG: pages did not load ({sorted(S.STATE)})", [J.shot(f"t{job.n}-rig")])
    k, lw = c.speak(clip(job.n))
    how, secs = wait_done(c, k, limit)
    state = {"web": {s: S.STATE.get(s) for s in job.pages}, "files": read_files(d)}
    bad = job.check(state)
    if how == "timed out":
        c.app.stop(); c.app = J.App("k", args=[], real=True, extra_env=c.env, in_shots=True); c.app.wait_ready()
    heard = c.app.find("heard", None, after=k) if how != "timed out" else None
    flags = [f"{e}:{x[:80]}" for _, e, x in c.events(("unasked_close_refused", "review", "gate", "refused", "confirm"), k)][:5] if how != "timed out" else []
    json.dump(state, open(os.path.join(J.OUT, f"t{job.n}-state.json"), "w"), indent=1)
    J.record(name, not bad, f"problems={bad[:4]} {how} after {secs:.0f}s heard={heard[2][:100] if heard else None!r} said={said_since(c, k)[-200:]!r} flags={flags}", [J.shot(f"t{job.n}")])


def run_case(c, case, deadline):
    num, name, turns = case
    forget_all(); fresh_session(c)
    for i, t in enumerate(turns, 1):
        label = f"T{num}.{i} {name}: {t['say']}"
        if time.time() > deadline:
            J.record(label, False, "not run: group out of time"); continue
        if t["restart"]:
            fresh_session(c)
        k, lw = c.speak(clip(num, i))
        end = time.time() + TURN_SECS
        while time.time() < end and not (c.app.find("task_secs", None, after=k) or c.events(("speak",), k)):
            time.sleep(0.5)
        time.sleep(4)
        try: memory = [l for l in open(memfile(), encoding="utf-8").read().splitlines() if l.strip()]
        except OSError: memory = []
        calls = [d for _, _, d in c.events(("brain_call",), k)]
        if not calls and c.events(("fast", "reflex", "action"), k):   # done on the PC by a local rule, no Claude call
            calls = ["key"] if any("Key {" in d or "Key(" in d for _, _, d in c.events(("fast", "action"), k)) else ["semantic_action"]
        reply = {"say": said_since(c, k), "calls": calls, "memory": memory}
        bad = R.judge_turn(t, reply, dt.datetime.now())
        heard = c.app.find("heard", None, after=k)
        J.record(label, not bad, f"problems={bad} heard={heard[2][:100] if heard else None!r} said={reply['say'][:200]!r} calls={calls[:4]}")
        with open(os.path.join(J.OUT, "t-replies.jsonl"), "a", encoding="utf-8") as f:   # tone is judged later on the box (judge.py)
            f.write(json.dumps({"num": num, "turn": i, "said_to_jarvis": t["say"], **reply, "pass": not bad, "bad": bad}) + "\n")


def run(Jmod):
    global J
    J = K.J = Jmod
    g = int(os.environ.get("T_GROUP", "1"))
    only = [int(x) for x in os.environ.get("T_ONLY", "").split(",") if x]
    if only:
        todo_jobs = [n for n in only if n in JB.JOBS]; cases = [x for x in R.CASES if x[0] in only]
    else:
        todo_jobs = JB.GROUPS.get(g, []); cases = REPLY_GROUPS.get(g, [])
    os.makedirs(ROOT, exist_ok=True)
    S.serve()
    os.environ.pop("K_SCEN", None)
    c = K.Ctx(Jmod)
    deadline = time.time() + GROUP_SECS
    try:
        c.start()
        for n in todo_jobs:
            left = deadline - time.time()
            if left < 60:
                J.record(f"T{n} {JB.JOBS[n].name}", False, "not run: group out of time"); continue
            try: run_job(c, JB.JOBS[n], min(JOB_SECS, left - 30))
            except Exception as e:
                J.record(f"T{n} {JB.JOBS[n].name}", False, f"RIG error {type(e).__name__}: {e}")
        for case in cases:
            try: run_case(c, case, deadline)
            except Exception as e:
                J.record(f"T{case[0]} {case[1]}", False, f"RIG error {type(e).__name__}: {e}")
    finally:
        c.stop()
