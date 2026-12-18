"""Fake `claude -p` for CI: speaks Claude Code's stream-json and replays scripted turns, so the brain, the
Confirm gate and Stop are tested without a Claude account or any tokens.
STUB_SCRIPT = JSON list of replies ({"say": "...", "calls": [{"name": "...", "args": {...}}]}); the last one repeats.
A reply may carry "delay" (seconds before answering). STUB_LOG = file noting what arrived."""
import json, os, sys, time

turns = json.load(open(os.environ["STUB_SCRIPT"], encoding="utf-8"))
log = open(os.environ.get("STUB_LOG", "stub.log"), "a", encoding="utf-8")
env_key = os.environ.get("ANTHROPIC_API_KEY")
log.write(f"START argv={' '.join(sys.argv[1:])[:300]} api_key_in_env={bool(env_key)}\n"); log.flush()
if "--system-prompt-file" in sys.argv:
    try:
        sp = open(sys.argv[sys.argv.index("--system-prompt-file") + 1], encoding="utf-8").read()
        log.write(f"SYSPROMPT tail={sp[-200:]!r}\n"); log.flush()
    except Exception as e:
        log.write(f"SYSPROMPT unreadable {e}\n"); log.flush()
i = 0
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    parts = msg["message"]["content"]
    imgs = [p for p in parts if p.get("type") == "image"]
    note = " ".join(p.get("text", "") for p in parts if p.get("type") == "text")
    log.write(f"TURN {i} images={len(imgs)} note={note[:1500]!r}\n"); log.flush()
    t = dict(turns[min(i, len(turns) - 1)]); i += 1
    time.sleep(float(t.pop("delay", 0)))
    if "error" in t:      # a Claude Code failure line, e.g. a plan usage limit
        out = {"type": "result", "subtype": "error_during_execution", "is_error": True, "result": t["error"]}
    else:
        out = {"type": "result", "subtype": "success", "is_error": False, "result": json.dumps(t),
               "usage": {"input_tokens": 10, "output_tokens": 5}}
    sys.stdout.write(json.dumps({"type": "system", "subtype": "init"}) + "\n")
    if "--include-partial-messages" in sys.argv and not out["is_error"]:
        # Jarvis 1.4.0 streams: send the reply as Claude Code does, in small text pieces, before the result.
        sys.stdout.write(json.dumps({"type": "stream_event", "event": {"type": "message_start"}}) + "\n")
        text = out["result"]
        for a in range(0, len(text), 12):
            sys.stdout.write(json.dumps({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0,
                                         "delta": {"type": "text_delta", "text": text[a:a + 12]}}}) + "\n")
            sys.stdout.flush()
    sys.stdout.write(json.dumps(out) + "\n"); sys.stdout.flush()
log.write("EOF\n")
