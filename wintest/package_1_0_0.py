"""Builds the 1.0.0 update for 0.3.x installs, in the same signed format 0.3.x already verifies.

    python package_1_0_0.py <0.3.x app dir> <Jarvis-1.0.0.zip> <out dir> [--version 1.0.0]

Writes <out>/app-1.0.0-unsigned.zip (0.3.x app files + the bridge as jarvis.py + rust.txt, VERSION=1.0.0).
Then sign it exactly like every earlier update (never done here: this script never touches the live feed):

    node sign-update.cjs 1.0.0 <out>/app-1.0.0-unsigned.zip --out <feed dir> --key <key file>
    cp Jarvis-1.0.0.zip <feed dir>/

0.3.x accepts only .py/.txt names <= 60 chars, <= 8 MB unpacked, <= 20 MB zip, and requires jarvis.py, VERSION,
link_pub.txt, update.py, agent.py and brain.py, so the old app files stay and only jarvis.py is replaced.
"""
import hashlib, json, os, sys, zipfile

import re
argv = sys.argv[1:]
version = None
if "--version" in argv:
    i = argv.index("--version"); version = argv[i + 1]; del argv[i:i + 2]
args = [a for a in argv if not a.startswith("--")]
# FIX-CLASS package-version-arg-ignored (7wzey 18 Dec 2026): a plain x.y.z after the three paths is the version too (it used to be ignored silently, so a 1.1.0 run wrote 1.0.0).
if len(args) == 4 and re.fullmatch(r"\d+\.\d+\.\d+", args[3]):
    version = version or args.pop()
if len(args) != 3 or not version or not re.fullmatch(r"\d+\.\d+\.\d+", version):
    sys.exit("usage: package_1_0_0.py <0.3.x app dir> <Jarvis zip> <out dir> <x.y.z> | --version x.y.z")
app, jzip, out = args[0], args[1], args[2]
os.makedirs(out, exist_ok=True)
here = os.path.dirname(os.path.abspath(__file__))
data = open(jzip, "rb").read()
meta = {"version": version, "file": f"Jarvis-{version}.zip", "size": len(data), "sha256": hashlib.sha256(data).hexdigest()}
dst = os.path.join(out, f"app-{version}-unsigned.zip")
with zipfile.ZipFile(dst, "w", zipfile.ZIP_DEFLATED) as z:
    for n in sorted(os.listdir(app)):
        if n in ("jarvis.py", "VERSION", "rust.txt") or not n.endswith((".py", ".txt")):
            continue
        z.write(os.path.join(app, n), n)
    z.write(os.path.join(here, "bridge_jarvis.py"), "jarvis.py")
    z.writestr("VERSION", version)
    z.writestr("rust.txt", json.dumps(meta))
print("wrote", dst, os.path.getsize(dst), "bytes;", json.dumps(meta))
