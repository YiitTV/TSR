"""Start, save and restart a disposable loopback server. Requires cargo build first."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time


def run_once(binary, root, seed, wait_for_autosave=False):
    log = root / "console.log"
    start = time.monotonic()
    with log.open("w") as output:
        server = subprocess.Popen(
            [binary],
            cwd=root,
            stdin=subprocess.PIPE,
            stdout=output,
            stderr=subprocess.STDOUT,
            text=True,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        try:
            while "spawn area pre-generated" not in log.read_text(errors="replace"):
                if server.poll() is not None or time.monotonic() - start > 120:
                    raise RuntimeError("Startup failed or timed out\n" + log.read_text(errors="replace"))
                time.sleep(0.1)
            print(f"Startup including pre-generation took {time.monotonic() - start:.2f} s")
            if wait_for_autosave:
                files = [root / "world" / name for name in ("level.json", "animals.bin", "entities.bin")]
                deadline = time.monotonic() + 80
                while not all(path.is_file() and path.stat().st_size for path in files):
                    if server.poll() is not None or time.monotonic() > deadline:
                        raise RuntimeError("Autosave failed or timed out\n" + log.read_text(errors="replace"))
                    time.sleep(0.2)
                json.loads(files[0].read_bytes())
                print(f"Autosave verified after {time.monotonic() - start:.2f} s")
            time.sleep(5)
            server.communicate("seed\ntps\nsave-all\nstop\n", timeout=30)
        finally:
            if server.poll() is None:
                server.kill()
                server.wait()

    text = log.read_text(errors="replace")
    print(text)
    required = (f"Seed: [{seed}]", "Saved the game", "Stopping the server")
    if server.returncode or not all(message in text for message in required) or text.count("TPS") < 3:
        raise RuntimeError("Server did not complete the console checks")
    world = root / "world"
    if int((world / "worldgen" / "seed").read_text()) != seed:
        raise RuntimeError("Persisted seed mismatch")
    json.loads((world / "level.json").read_bytes())
    for filename in ("entities.bin", "animals.bin"):
        if not (world / filename).stat().st_size:
            raise RuntimeError(f"Empty save file {filename}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=int, default=-42)
    parser.add_argument("--view-distance", type=int, choices=range(2, 33), default=3)
    parser.add_argument("--release", action="store_true")
    parser.add_argument("--autosave", action="store_true", help="Wait for the first scheduled save")
    args = parser.parse_args()
    profile = "release" if args.release else "debug"
    name = "mc-server.exe" if os.name == "nt" else "mc-server"
    binary = Path(__file__).resolve().parents[1] / "target" / profile / name
    with tempfile.TemporaryDirectory(prefix="tsr-smoke-") as folder:
        root = Path(folder)
        (root / "server.toml").write_text(
            '[network]\nbind = "127.0.0.1:0"\n'
            f"[play]\nview_distance = {args.view_distance}\n"
            f"[game]\nseed = {args.seed}\n",
            encoding="utf-8",
        )
        run_once(binary, root, args.seed, args.autosave)
        run_once(binary, root, args.seed)


if __name__ == "__main__":
    main()
