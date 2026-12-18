"""Claude Code stand-in for the public CI runner (Jarvis public-CI, 19 Dec 2026).
Jarvis starts this where it would start `claude` (JARVIS_CLAUDE=shim\\claude-shim.cmd) with the same arguments. This
reads --model and --system-prompt-file, gets a GitHub OIDC token (no secret exists in this repo), opens a websocket to
the relay on our server, which runs a real Claude Code on our plan, and pipes stdin/stdout lines both ways.
Round trip to the relay is logged to relay-rtt.log (time from sending a line to the first reply line)."""
import asyncio, json, os, sys, time, urllib.request
import websockets

RELAY = os.environ.get("JARVIS_RELAY_URL", "wss://vantageaiadvisory.com/jarvis-relay/")
LOG = os.environ.get("JARVIS_RELAY_LOG", r"C:\jarvis-relay\relay-rtt.log")


def log(msg):
    try:
        os.makedirs(os.path.dirname(LOG), exist_ok=True)
        with open(LOG, "a", encoding="utf-8") as f:
            f.write(f"{time.time():.3f} {msg}\n")
    except OSError:
        pass


def oidc():
    url, tok = os.environ.get("ACTIONS_ID_TOKEN_REQUEST_URL"), os.environ.get("ACTIONS_ID_TOKEN_REQUEST_TOKEN")
    if not (url and tok):
        try:
            d = json.load(open(r"C:\jarvis-relay\req.json"))
            url, tok = d["url"], d["token"]
        except Exception:
            sys.stderr.write("shim: no OIDC request url/token in env or C:\\jarvis-relay\\req.json\n"); sys.exit(3)
    r = urllib.request.Request(url + ("&" if "?" in url else "?") + "audience=jarvis-relay", headers={"Authorization": "bearer " + tok})
    return json.load(urllib.request.urlopen(r, timeout=20))["value"]


async def main():
    a = sys.argv[1:]
    if "--version" in a or "-v" in a:
        print("2.0.0 (Claude Code via Jarvis public-CI relay)"); return 0
    model = a[a.index("--model") + 1] if "--model" in a else "sonnet"
    sysp = ""
    if "--system-prompt-file" in a:
        sysp = open(a[a.index("--system-prompt-file") + 1], encoding="utf-8", errors="replace").read()
    t0 = time.time(); token = oidc(); log(f"oidc {time.time()-t0:.2f}s")
    t0 = time.time()
    async with websockets.connect(RELAY, max_size=32 * 1024 * 1024, ping_interval=20) as ws:
        await ws.send(json.dumps({"oidc": token, "model": model, "system": sysp}))
        first = json.loads(await ws.recv())
        log(f"connect+ready {time.time()-t0:.2f}s {first}")
        if not first.get("relay_ready"):
            sys.stderr.write(f"shim: relay refused: {first}\n"); return 4
        loop = asyncio.get_running_loop()
        pending = []   # send times of lines not yet answered

        def read_stdin():
            return sys.stdin.buffer.readline()

        async def up():
            while True:
                line = await loop.run_in_executor(None, read_stdin)
                if not line:
                    return
                pending.append(time.time())
                await ws.send(line.decode("utf-8", "replace").rstrip("\n"))

        async def down():
            async for m in ws:
                try:
                    j = json.loads(m)
                except ValueError:
                    j = None
                if isinstance(j, dict) and "relay_stderr" in j:
                    sys.stderr.write(j["relay_stderr"]); sys.stderr.flush(); continue
                if isinstance(j, dict) and "relay_error" in j:
                    sys.stderr.write("shim: relay error " + j["relay_error"] + "\n"); sys.stderr.flush(); continue
                if pending:
                    log(f"rtt_first_reply_line {time.time()-pending.pop(0):.3f}s")
                sys.stdout.buffer.write((m if isinstance(m, str) else m.decode()).encode("utf-8") + b"\n"); sys.stdout.buffer.flush()

        u, d = asyncio.ensure_future(up()), asyncio.ensure_future(down())
        done, _ = await asyncio.wait({u, d}, return_when=asyncio.FIRST_COMPLETED)
        if d not in done:
            await asyncio.sleep(0.1)
        return 0

if __name__ == "__main__":
    try:
        sys.exit(asyncio.run(main()) or 0)
    except Exception as e:
        sys.stderr.write(f"shim: {e!r}\n"); sys.exit(1)
