#!/usr/bin/env python3
"""Build memory sampler (MEASUREMENT ONLY, memprof workflow): runs a command, passes its merged
output through unchanged and samples the child's memory every 200 ms, split by kind.

  Linux:   RssAnon (anonymous / heap), RssFile (file-backed mapped pages), RssShmem from
           /proc/<pid>/status; at each new window peak (+64 MB) /proc/<pid>/smaps is grouped by
           mapping (index file type, [heap], anon, .so, .NET, other) to name the parts.
  Windows: commit (PrivateUsage = private bytes), private working set and shareable working set
           (working set - private working set: file-backed / mapped pages, mostly) from
           GetProcessMemoryInfo(PROCESS_MEMORY_COUNTERS_EX2).

Windows (time spans of the run) start at every output line matching --mark (default: the build's
stage and event lines of ours and the Otzaria driver); each is named after the line that opened it.
At the end it prints, per window, the duration, the peak of each kind and the total at the total's
peak, plus the smaps groups at that peak (Linux). Every 1 s one MEM timeline line is printed.
All sampler lines start with "MEM" and are ASCII. Exit code = the child's.

usage: memory_sampler.py [--mark REGEX] [--interval-ms 200] -- cmd args...
"""
import ctypes
import os
import re
import subprocess
import sys
import threading
import time

DEFAULT_MARK = (r"writer open|merge as you go|stage: |segments into the final merge|"
                r"final merge|read queue|^build:")
MB = 1024 * 1024
IS_WIN = os.name == "nt"


def kinds_linux(pid):
    """(anon, file, shmem) bytes resident, from /proc/<pid>/status."""
    vals = {}
    with open(f"/proc/{pid}/status") as f:
        for line in f:
            k, _, v = line.partition(":")
            if k in ("RssAnon", "RssFile", "RssShmem"):
                vals[k] = int(v.split()[0]) * 1024
    return vals.get("RssAnon", 0), vals.get("RssFile", 0), vals.get("RssShmem", 0)


def smaps_groups(pid):
    """Resident bytes per mapping group, from /proc/<pid>/smaps."""
    groups = {}
    name = None
    try:
        with open(f"/proc/{pid}/smaps") as f:
            for line in f:
                head = line.split(None, 5)
                if len(head) >= 5 and "-" in head[0] and not head[0].endswith(":"):
                    path = head[5].strip() if len(head) > 5 else ""
                    if not path:
                        name = "anon (no name)"
                    elif path == "[heap]":
                        name = "[heap] (brk malloc)"
                    elif path.startswith("["):
                        name = path
                    else:
                        base = os.path.basename(path)
                        ext = os.path.splitext(base)[1]
                        if ext in (".idx", ".pos", ".term", ".fast", ".fieldnorm", ".store", ".fmi", ".json"):
                            name = "index file " + ext
                        elif ".so" in base:
                            name = "shared lib " + (base if "seforim" in base or "otzaria" in base else "(other)")
                        elif ext == ".dll" or "dotnet" in path:
                            name = ".NET assemblies"
                        elif base.startswith("seforim") and ".db" in base:
                            name = "seforim.db"
                        elif "memfd:" in path or "doublemapper" in path:
                            name = "memfd / .NET double map"
                        else:
                            name = "other file " + ext
                elif line.startswith("Rss:") and name:
                    groups[name] = groups.get(name, 0) + int(line.split()[1]) * 1024
    except OSError:
        pass
    return groups


class PMC_EX2(ctypes.Structure):
    _fields_ = [("cb", ctypes.c_uint32), ("PageFaultCount", ctypes.c_uint32)] + [
        (n, ctypes.c_size_t) for n in (
            "PeakWorkingSetSize", "WorkingSetSize", "QuotaPeakPagedPoolUsage", "QuotaPagedPoolUsage",
            "QuotaPeakNonPagedPoolUsage", "QuotaNonPagedPoolUsage", "PagefileUsage",
            "PeakPagefileUsage", "PrivateUsage", "PrivateWorkingSetSize", "SharedCommitUsage")]


def kinds_windows(handle):
    """(private working set, shareable working set, commit) bytes."""
    c = PMC_EX2()
    c.cb = ctypes.sizeof(c)
    if not ctypes.windll.psapi.GetProcessMemoryInfo(ctypes.c_void_p(handle), ctypes.byref(c), c.cb):
        raise OSError("GetProcessMemoryInfo")
    return c.PrivateWorkingSetSize, c.WorkingSetSize - c.PrivateWorkingSetSize, c.PrivateUsage


class Window:
    def __init__(self, name, t):
        self.name, self.t0, self.t1 = name, t, t
        self.peak = [0, 0, 0]       # peak of each kind
        self.total_peak = 0         # peak of kind0 + kind1 (resident)
        self.at_total = (0, 0, 0)   # the kinds at that peak
        self.groups = None          # Linux smaps groups at that peak
        self.groups_total = 0


def main():
    argv = sys.argv[1:]
    mark, interval = DEFAULT_MARK, 0.2
    while argv and argv[0] != "--":
        if argv[0] == "--mark":
            mark = argv[1]; argv = argv[2:]
        elif argv[0] == "--interval-ms":
            interval = int(argv[1]) / 1000; argv = argv[2:]
        else:
            sys.exit(f"unknown option {argv[0]}")
    cmd = argv[1:]
    mark_re = re.compile(mark)
    names = ("priv WS", "shared WS", "commit") if IS_WIN else ("anon", "file", "shmem")
    print(f"MEM sampler: every {interval * 1000:.0f} ms, kinds {', '.join(names)} (MB)", flush=True)
    start = time.monotonic()
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, bufsize=0)
    lock = threading.Lock()
    windows = [Window("start (open DB, setup)", 0.0)]
    done = threading.Event()

    k_err = [0]

    def sample():
        last_line = -1.0
        while not done.is_set():
            t = time.monotonic() - start
            try:
                k = kinds_windows(int(proc._handle)) if IS_WIN else kinds_linux(proc.pid)
            except (OSError, ValueError) as e:
                if k_err[0] == 0 and proc.poll() is None:
                    print(f"MEM sample failed: {e}", flush=True)
                k_err[0] += 1
                k = None
            if k:
                with lock:
                    w = windows[-1]
                    w.t1 = t
                    for i in range(3):
                        w.peak[i] = max(w.peak[i], k[i])
                    tot = k[0] + k[1]
                    if tot > w.total_peak:
                        w.total_peak, w.at_total = tot, k
                        if not IS_WIN and tot >= w.groups_total + 64 * MB:
                            w.groups, w.groups_total = smaps_groups(proc.pid), tot
                if t - last_line >= 1.0:
                    last_line = t
                    print(f"MEM t={t:7.1f}s {names[0]} {k[0] / MB:7.0f} {names[1]} {k[1] / MB:7.0f} "
                          f"{names[2]} {k[2] / MB:7.0f}", flush=True)
            done.wait(interval)

    th = threading.Thread(target=sample, daemon=True)
    th.start()
    out = sys.stdout.buffer
    for raw in iter(proc.stdout.readline, b""):
        out.write(raw)
        out.flush()
        line = raw.decode("utf-8", "replace").strip()
        if mark_re.search(line):
            t = time.monotonic() - start
            label = re.sub(r"[^ -~]", "?", line)[:90]
            with lock:
                windows[-1].t1 = t
                windows.append(Window(label, t))
    rc = proc.wait()
    done.set()
    th.join()
    print(f"MEM summary ({'Windows' if IS_WIN else 'Linux'}), MB; window = from the line that opened it "
          f"to the next mark; 'at peak' = the kinds when {names[0]} + {names[1]} peaked", flush=True)
    print(f"MEM | window | start s | ms | peak {names[0]} | peak {names[1]} | peak {names[2]} | "
          f"at peak {names[0]} + {names[1]} | total at peak |")
    for w in windows:
        a = w.at_total
        print(f"MEM | {w.name} | {w.t0:.1f} | {(w.t1 - w.t0) * 1000:.0f} | {w.peak[0] / MB:.0f} | "
              f"{w.peak[1] / MB:.0f} | {w.peak[2] / MB:.0f} | {a[0] / MB:.0f} + {a[1] / MB:.0f} | "
              f"{w.total_peak / MB:.0f} |")
    if not IS_WIN:
        for w in windows:
            if w.groups:
                top = sorted(w.groups.items(), key=lambda kv: -kv[1])[:10]
                print(f"MEM smaps at peak of [{w.name}] ({w.groups_total / MB:.0f} MB): " +
                      ", ".join(f"{n} {v / MB:.0f}" for n, v in top if v >= MB))
    print(f"MEM child exit {rc}", flush=True)
    sys.exit(rc)


if __name__ == "__main__":
    main()
