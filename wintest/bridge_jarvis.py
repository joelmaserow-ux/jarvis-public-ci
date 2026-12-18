"""Jarvis 1.0.0 bridge. This file is app\\jarvis.py inside the signed 1.0.0 update that a 0.3.x install receives.

0.3.x can only swap .py/.txt files (its signed-update rules), so the Rust program (jarvis.exe and the speech
model, about 150 MB) cannot ride inside the update. Instead the signed update carries `rust.txt`: the name,
size and SHA-256 of Jarvis-<version>.zip. Because rust.txt is inside the zip that the signature covers, the
signature chain is: pinned Vantage key -> signed manifest -> app zip hash -> rust.txt -> Jarvis zip hash.

What this does, in order: download Jarvis-<version>.zip from the same feed, check size and SHA-256 against
rust.txt, unpack it next to the old install (Jarvis-<version>\\), start jarvis.exe, and only when the exe is still
running after a few seconds tell boot.py "healthy". If anything fails it exits non-zero BEFORE healthy, and
boot.py puts the previous 0.3.x app back by itself. Standard library only (the bundled Python has nothing else).
"""
import hashlib
import json
import os
import ssl
import subprocess
import sys
import time
import urllib.request
import zipfile

APP = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(APP)
sys.path.insert(0, APP)
import update  # noqa: E402  (0.3.x's own module: version, feed URL, test overrides, mark_healthy)


def log(msg):
    line = f"{time.strftime('%Y-%m-%d %H:%M:%S')} bridge: {msg}"
    try:
        os.makedirs(update.UP, exist_ok=True)
        with open(os.path.join(update.UP, "update.log"), "a", encoding="utf-8") as f:
            f.write(line + "\n")
    except OSError:
        pass
    print(line, flush=True)


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def installed(dest, meta):
    try:
        return (open(os.path.join(dest, ".verified"), encoding="utf-8").read().strip() == meta["sha256"]
                and os.path.isfile(os.path.join(dest, "jarvis.exe")))
    except OSError:
        return False


def download(url, dest_file, size, sha):
    req = urllib.request.Request(url, headers={"User-Agent": "Jarvis-Bridge/" + update.current_version(), "Cache-Control": "no-cache"})
    kw = {"context": ssl.create_default_context()} if url.startswith("https://") else {}
    h, got = hashlib.sha256(), 0
    with urllib.request.urlopen(req, timeout=60, **kw) as resp, open(dest_file, "wb") as out:
        while True:
            block = resp.read(1 << 20)
            if not block:
                break
            got += len(block)
            if got > size:
                raise RuntimeError("download is larger than the signed size")
            h.update(block)
            out.write(block)
    if got != size or h.hexdigest() != sha:
        raise RuntimeError("download does not match the signed size/SHA-256")


def unpack(zip_path, dest):
    tmp = dest + ".part"
    if os.path.exists(tmp):
        import shutil
        shutil.rmtree(tmp, ignore_errors=True)
    os.makedirs(tmp)
    with zipfile.ZipFile(zip_path) as z:
        for i in z.infolist():
            name = i.filename.replace("\\", "/")
            if name.startswith("/") or ".." in name.split("/") or ":" in name or (i.external_attr >> 16) & 0o170000 == 0o120000:
                raise RuntimeError(f"unsafe path in Jarvis zip: {i.filename!r}")
            # the zip holds one top-level folder (Jarvis\...): drop it
            parts = name.split("/")
            rel = "/".join(parts[1:]) if len(parts) > 1 and parts[0].lower() == "jarvis" else name
            if not rel or i.is_dir():
                continue
            target = os.path.join(tmp, *rel.split("/"))
            os.makedirs(os.path.dirname(target), exist_ok=True)
            with z.open(i) as src, open(target, "wb") as out:
                while True:
                    b = src.read(1 << 20)
                    if not b:
                        break
                    out.write(b)
    if not os.path.isfile(os.path.join(tmp, "jarvis.exe")):
        raise RuntimeError("the Jarvis zip has no jarvis.exe")
    if os.path.exists(dest):
        import shutil
        shutil.rmtree(dest, ignore_errors=True)
    os.rename(tmp, dest)


def main():
    meta = json.load(open(os.path.join(APP, "rust.txt"), encoding="utf-8"))
    version = meta["version"]
    dest = os.path.join(ROOT, "Jarvis-" + version)
    if not installed(dest, meta):
        o_url, _ = update._test_overrides()
        base = (o_url or update.DEFAULT_URL).rstrip("/")
        os.makedirs(update.UP, exist_ok=True)
        zp = os.path.join(update.UP, "jarvis-download.zip")
        log(f"downloading {meta['file']} ({meta['size'] / 1048576:.0f} MB)")
        download(base + "/" + meta["file"], zp, int(meta["size"]), meta["sha256"])
        log("download matches the signed size and SHA-256; unpacking")
        unpack(zp, dest)
        open(os.path.join(dest, ".verified"), "w", encoding="utf-8").write(meta["sha256"])
        try:
            os.remove(zp)
        except OSError:
            pass
    exe = os.path.join(dest, "jarvis.exe")
    env = dict(os.environ)
    env.pop("JARVIS_BOOT", None)
    flags = 0x00000008 | 0x00000200 | 0x08000000   # DETACHED_PROCESS | NEW_PROCESS_GROUP | NO_WINDOW
    p = subprocess.Popen([exe], cwd=dest, env=env, creationflags=flags if os.name == "nt" else 0,
                         stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    time.sleep(float(os.environ.get("JARVIS_BRIDGE_SETTLE_S", "4")))
    if p.poll() is not None:
        raise RuntimeError(f"jarvis.exe exited at once (code {p.returncode})")
    log(f"jarvis.exe {version} is running (pid {p.pid})")
    update.mark_healthy()          # only now: boot.py keeps this version instead of rolling back
    log("healthy")


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        log(f"FAILED: {type(e).__name__}: {e}")
        sys.exit(1)
