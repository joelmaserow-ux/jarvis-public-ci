"""Binary size and idle memory of jarvis.exe (whisper model loaded and not) versus the 0.3.3 Python build."""
import json, os, shutil, subprocess, sys, time

import psutil

MB = 1024 * 1024


def tree_ws(pid):
    p = psutil.Process(pid)
    procs = [p] + p.children(recursive=True)
    total, per = 0, []
    for q in procs:
        try:
            ws = q.memory_info().wset
        except Exception:
            continue
        total += ws
        per.append((q.name(), round(ws / MB, 1)))
    return total / MB, per


def run(exe_dir, out, record):
    import jdrive as J
    numbers = {}
    exe = os.path.join(exe_dir, "jarvis.exe")
    numbers["jarvis_exe_mb"] = round(os.path.getsize(exe) / MB, 2)
    model = [f for f in os.listdir(exe_dir) if f.endswith(".bin")]
    numbers["model_file"] = model[0] if model else None
    numbers["model_mb"] = round(os.path.getsize(os.path.join(exe_dir, model[0])) / MB, 1) if model else None
    z = os.environ.get("JARVIS_ZIP")
    if z and os.path.exists(z):
        numbers["jarvis_1_0_0_zip_mb"] = round(os.path.getsize(z) / MB, 1)
    pz = os.environ.get("PY_ZIP")
    if pz and os.path.exists(pz):
        numbers["python_0_3_3_zip_mb"] = round(os.path.getsize(pz) / MB, 1)
    pd = os.environ.get("PY_DIR")
    if pd and os.path.isdir(pd):
        numbers["python_0_3_3_unpacked_mb"] = round(sum(os.path.getsize(os.path.join(r, f)) for r, _, fs in os.walk(pd) for f in fs) / MB, 1)
    unp = round(sum(os.path.getsize(os.path.join(r, f)) for r, _, fs in os.walk(exe_dir) for f in fs) / MB, 1)
    numbers["jarvis_1_0_0_unpacked_mb"] = unp

    # jarvis.exe, model present: loaded at start
    app = J.App("mem-model")
    try:
        app.wait_ready(model=True)
        time.sleep(30)
        ws, per = tree_ws(app.p.pid)
        numbers["jarvis_idle_ws_mb_model_loaded"] = round(ws, 1)
        numbers["jarvis_idle_detail_model_loaded"] = per
    finally:
        app.stop()
    # no model next to the exe: the engine reports unavailable and never loads whisper
    nm = os.path.join(J.WORK, "nomodel"); shutil.rmtree(nm, ignore_errors=True); os.makedirs(nm)
    shutil.copy(exe, nm)
    app = J.App("mem-nomodel", exe=os.path.join(nm, "jarvis.exe"), extra_env={"JARVIS_MODEL": os.path.join(nm, "absent.bin")})
    try:
        app.wait_ready(model=False)
        time.sleep(30)
        ws, per = tree_ws(app.p.pid)
        numbers["jarvis_idle_ws_mb_model_not_loaded"] = round(ws, 1)
        numbers["jarvis_idle_detail_model_not_loaded"] = per
    finally:
        app.stop()
    # the 0.3.3 Python build: same 30 s idle, speech model not loaded / loaded (faster-whisper base.en)
    if pd and os.path.isdir(pd):
        here = os.path.dirname(os.path.abspath(__file__))
        for load, key in ((0, "python_0_3_3_idle_ws_mb_model_not_loaded"), (1, "python_0_3_3_idle_ws_mb_model_loaded")):
            env = dict(os.environ)
            env.pop("JARVIS_BOOT", None)
            p = subprocess.Popen([os.path.join(pd, "python", "python.exe"), os.path.join(here, "py_idle.py"), os.path.join(pd, "app"), str(load)],
                                 cwd=pd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            try:
                time.sleep(45 if load else 30)
                ws, per = tree_ws(p.pid)
                numbers[key] = round(ws, 1)
                numbers[key.replace("_ws_mb_", "_detail_")] = per
            finally:
                subprocess.run(["taskkill", "/F", "/T", "/PID", str(p.pid)], capture_output=True)
    json.dump(numbers, open(os.path.join(out, "measure.json"), "w"), indent=1)
    print("MEASURED:", json.dumps(numbers, indent=1))
    record("M1 sizes and idle memory measured on the runner", "jarvis_idle_ws_mb_model_loaded" in numbers and "jarvis_idle_ws_mb_model_not_loaded" in numbers, json.dumps({k: v for k, v in numbers.items() if "detail" not in k}))
