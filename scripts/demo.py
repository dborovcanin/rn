"""Record the README demo in an isolated headless Sway session."""

import os
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def record(tmp):
    env = dict(PATH=os.environ["PATH"], LANG="C.UTF-8", HOME=str(tmp / "home"),
               GDK_BACKEND="wayland", GSK_RENDERER="cairo", XDG_CURRENT_DESKTOP="sway",
               WLR_BACKENDS="headless", WLR_RENDERER="pixman", WLR_LIBINPUT_NO_DEVICES="1")
    for key in ("RUNTIME_DIR", "CONFIG_HOME", "CACHE_HOME", "DATA_HOME", "STATE_HOME"):
        directory = tmp / key
        directory.mkdir(mode=0o700)
        env["XDG_" + key] = str(directory)
    for name in ("Documents/report.pdf", "Documents/release-notes.md",
                 "Projects/rn/README.md", "Pictures/render.png"):
        path = tmp / "home" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.touch()

    def run(*args):
        subprocess.run(args, env=env, cwd=tmp, check=True, timeout=20)

    rn = ROOT / os.environ.get("CARGO_TARGET_DIR", "target") / "release/rn"
    run(rn, "index")
    config = tmp / "sway.conf"
    config.write_text("output * mode 1280x720 bg #10121b solid_color\n")
    frames = []

    def snap(delay):
        time.sleep(0.45)
        path = tmp / f"{len(frames)}.png"
        run("grim", path)
        frames.extend(["-delay", str(delay), path])

    def search(view, *queries):
        for query in queries:
            run(rn, "open", view, query)
            snap(145 if query == queries[-1] else 24)

    sway = subprocess.Popen(["sway", "-c", config], env=env)
    try:
        for _ in range(100):
            for socket in (tmp / "RUNTIME_DIR").glob("wayland-*"):
                if socket.is_socket():
                    env["WAYLAND_DISPLAY"] = socket.name
                    break
            if "WAYLAND_DISPLAY" in env or sway.poll() is not None:
                break
            time.sleep(0.05)
        if "WAYLAND_DISPLAY" not in env:
            raise RuntimeError("Headless Sway failed to start")
        run(rn, "open", "root", "re")
        time.sleep(0.6)
        snap(100)
        search("root", "f", "fi", "fir", "fire")
        search("files", "r", "re")
        run(rn, "press", "Down")
        snap(80)
        search("calc", "5 ft", "5 ft to cm")
        search("emoji", "r", "ro", "roc", "rocket")
    finally:
        if "WAYLAND_DISPLAY" in env:
            subprocess.run([rn, "quit"], env=env, timeout=5)
        sway.terminate()
        sway.wait(timeout=5)

    # Keep the same canvas even when a query has only one result.
    run("magick", *frames, "-gravity", "center", "-crop", "980x660+0+0",
        "+repage", "-resize", "640x", "+dither", "-colors", "128",
        "-layers", "Optimize", "-loop", "0", tmp / "demo.gif")
    (ROOT / "assets/demo.gif").write_bytes((tmp / "demo.gif").read_bytes())


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as directory:
        record(Path(directory))
