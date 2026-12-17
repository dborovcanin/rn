#!/usr/bin/env python3
"""Fills memory for a while, so that idle programs, rn-daemon among them, are
swapped out as after a long break; then reports how much of rn-daemon has to
be read back when its window opens.

    scripts/memory-load.py [seconds]           60 by default; Ctrl+C ends it early
    scripts/memory-load.py --open [seconds]    opens the window itself and times it

It stops growing with 500 MB of memory still available, ends early when memory
gets lower than that or the system stalls, and offers itself first to the OOM
killer. Needs rn-daemon running and /proc/pressure/memory.
"""

import mmap
import os
import socket
import stat
import struct
import subprocess
import sys
import time

MB = 1 << 20
STEP = 128 * MB
KEEP_AVAILABLE = 500 * MB
GIVE_UP_AVAILABLE = 250 * MB
# Percent of the last 10 s in which every program waited for memory.
GIVE_UP_STALL = 40
WATCH = 30
PRESSURE = "/proc/pressure/memory"


def meminfo():
    with open("/proc/meminfo") as f:
        fields = (line.split() for line in f)
        info = {name.rstrip(":"): int(kb) * 1024 for name, kb, *_ in fields}
    return info["MemAvailable"], info["SwapFree"]


def stall():
    with open(PRESSURE) as f:
        full = next(l for l in f if l.startswith("full"))
    return float(full.split("avg10=")[1].split()[0])


def socket_path():
    # Match rn::dirs::runtime, without creating any directories.
    runtime = os.getenv("XDG_RUNTIME_DIR", "")
    if not os.path.isabs(runtime):
        runtime = os.path.join(os.getenv("TMPDIR", "/tmp"), f"rn-{os.getuid()}")
        try:
            info = os.lstat(runtime)
        except FileNotFoundError:
            return os.path.join(runtime, "rn.sock")
        if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
            cache = os.getenv("XDG_CACHE_HOME", "")
            if not os.path.isabs(cache):
                cache = os.path.join(os.getenv("HOME", "/"), ".cache")
            runtime = os.path.join(cache, "rn")
    return os.path.join(runtime, "rn.sock")


def daemon():
    # Measure the server that rn toggle will reach, even with other sessions.
    path = socket_path()
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(1)
        try:
            client.connect(path)
        except OSError as error:
            sys.exit(f"cannot reach rn-daemon at {path}: {error}")
        creds = client.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize("iII"))
        pid, uid, _ = struct.unpack("iII", creds)
    if uid != os.getuid() or pid <= 0:
        sys.exit(f"cannot identify this user's rn-daemon at {path}")
    return pid


def memory(pid):
    with open(f"/proc/{pid}/status") as f:
        kb = {l.split(":")[0]: int(l.split()[1]) for l in f if l.startswith(("VmRSS", "VmSwap"))}
    return f"rn-daemon resident {kb['VmRSS'] / 1024:.1f} MB, swapped {kb['VmSwap'] / 1024:.1f} MB"


def major_faults(pid):
    with open(f"/proc/{pid}/stat") as f:
        return int(f.read().rsplit(")", 1)[1].split()[9])


def load(seconds, pid):
    blocks = []
    pages = STEP // mmap.PAGESIZE
    start = time.monotonic()
    reported = -5.0
    while (passed := time.monotonic() - start) < seconds:
        available, swap_free = meminfo()
        if available < GIVE_UP_AVAILABLE or stall() > GIVE_UP_STALL:
            print(f"ending early: available {available // MB} MB, stalled {stall():.0f}%")
            break
        if available > KEEP_AVAILABLE + STEP:
            blocks.append(mmap.mmap(-1, STEP, mmap.MAP_PRIVATE | mmap.MAP_ANONYMOUS))
            blocks[-1][:: mmap.PAGESIZE] = b"x" * pages
        else:
            # Used again and again, so others' idle pages go out and not these.
            for block in blocks:
                block[:: mmap.PAGESIZE] = b"y" * pages
            time.sleep(0.2)
        if passed - reported >= 5:
            reported = passed
            line = f"{passed:3.0f} s  load {len(blocks) * STEP // MB} MB"
            line += f"  available {available // MB} MB"
            line += f"  swap free {swap_free // MB} MB"
            line += f"  {memory(pid)}"
            print(line, flush=True)
    for block in blocks:
        block.close()


def time_opens(pid):
    """Times `rn toggle`, which returns shortly before the window is painted."""
    for name in ("cold", "warm", "warm", "warm"):
        before = major_faults(pid)
        start = time.perf_counter()
        subprocess.run(["rn", "toggle"], check=True)
        took = (time.perf_counter() - start) * 1000
        time.sleep(1)
        print(f"{name} open: replied in {took:.1f} ms, {major_faults(pid) - before} faults; {memory(pid)}")
        subprocess.run(["rn", "toggle"], check=True)
        time.sleep(1)


def preflight():
    pid = daemon()
    # Check the actual readings before changing OOM priority or allocating.
    try:
        stall()
        meminfo()
        memory(pid)
        with open(f"/proc/{pid}/comm") as name:
            if name.read().strip() != "rn-daemon":
                sys.exit(f"unexpected process on rn socket (PID {pid})")
        major_faults(pid)
    except (OSError, KeyError, IndexError, ValueError, StopIteration) as error:
        sys.exit(f"cannot measure rn-daemon {pid} or system memory pressure: {error}")
    return pid


def main():
    args = sys.argv[1:]
    opens = "--open" in args
    args = [arg for arg in args if arg != "--open"]
    seconds = float(args[0]) if args else 60
    pid = preflight()
    with open("/proc/self/oom_score_adj", "w") as f:
        f.write("1000")
    if opens:
        # Start hidden regardless of the current view. Do this before pressure
        # so setup doesn't bring the daemon back into memory before timing.
        subprocess.run(["rn", "open", "root"], check=True)
        subprocess.run(["rn", "toggle"], check=True)
    try:
        load(seconds, pid)
    except KeyboardInterrupt:
        print()
    before = major_faults(pid)
    print(f"load released; {memory(pid)}")
    if opens:
        time_opens(pid)
        return
    print(f"open rn now; watching for {WATCH} s", flush=True)
    time.sleep(WATCH)
    print(f"read back from disk: {major_faults(pid) - before} faults; {memory(pid)}")


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        sys.exit(130)
    except (FileNotFoundError, ProcessLookupError, KeyError):
        sys.exit("rn-daemon ended or was restarted meanwhile; run this again")
