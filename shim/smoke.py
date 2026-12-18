"""One real Claude turn through shim -> relay (what Jarvis does), printing the reply and timings."""
import json, subprocess, sys, time, os, tempfile
sp = os.path.join(tempfile.gettempdir(), "sys.txt"); open(sp, "w").write("You are a terse test assistant. Reply with only the single word READY.")
here = os.path.dirname(os.path.abspath(__file__))
t0 = time.time()
p = subprocess.Popen([sys.executable, os.path.join(here, "shim.py"), "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
                      "--include-partial-messages", "--tools", "", "--model", "sonnet", "--system-prompt-file", sp], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
p.stdin.write((json.dumps({"type": "user", "message": {"role": "user", "content": "Go."}}) + "\n").encode()); p.stdin.flush()
text, first = "", None
for line in p.stdout:
    if first is None: first = time.time() - t0
    try: j = json.loads(line)
    except ValueError: continue
    if j.get("type") == "result": text = j.get("result", ""); break
total = time.time() - t0
p.stdin.close(); p.terminate()
print(f"reply={text!r} first_line_s={first} total_s={total:.2f}")
print(open(r"C:\jarvis-relay\relay-rtt.log").read() if os.path.exists(r"C:\jarvis-relay\relay-rtt.log") else "no rtt log")
sys.exit(0 if "READY" in text.upper() else 1)
