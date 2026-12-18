"""Idle 0.3.3 Python app for the memory comparison: py_idle.py <Jarvis\\app dir> <0|1: load the speech model>."""
import json, os, sys, threading
APP, LOAD = os.path.abspath(sys.argv[1]), sys.argv[2] == "1"
sys.path.insert(0, APP)
appdata = os.path.join(os.environ["APPDATA"], "VantageJarvis"); os.makedirs(appdata, exist_ok=True)
json.dump({"dry_run": True, "model": "sonnet", "max_steps": 10, "summon": False, "listen_on_launch": False, "link_on": False,
           "auto_update": False}, open(os.path.join(appdata, "settings.json"), "w"))
os.environ["JARVIS_UPDATE_FIRST_S"] = "99999"
import jarvis, voice  # noqa: E402
app = jarvis.App()
if LOAD:
    threading.Thread(target=lambda: voice.shared_transcriber().load(), daemon=True).start()
app.root.mainloop()
