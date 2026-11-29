"""Build-experiment summary (buildexp workflow, TESTING ONLY): one row per variant from
<log dir>/build-<variant>.log and <log dir>/search-<variant>/search-report.json.
Times: ms below one second, minutes otherwise. Prints ASCII only (query text left out:
q0 = common word, q1 = leading-* (FM), q2 = fuzzy (FM); see buildexp-queries.txt).
usage: python -I buildexp_summary.py <log dir>
"""
import json
import re
import sys
from pathlib import Path


def t(sec):
    if sec is None:
        return "-"
    return f"{sec * 1000:.0f} ms" if sec < 1 else f"{sec / 60:.2f} min"


def ms(v):
    if v is None:
        return "-"
    return f"{v:.0f} ms" if v < 1000 else f"{v / 60000:.2f} min"


def main(d):
    d = Path(d)
    rows = []
    for log in sorted((p for p in d.glob("build-*.log") if not p.stem.startswith(("build-cargo", "build-dotnet"))), key=lambda p: p.stat().st_mtime):
        v = log.stem[len("build-"):]
        s = log.read_text(encoding="utf-8", errors="replace")

        def stage(prefix):
            m = re.search(r"stage: " + re.escape(prefix) + r"[^:]*: ([\d.]+)s", s)
            return float(m.group(1)) if m else None

        def num(pat):
            m = re.search(pat, s)
            return m.group(1) if m else None

        wall = num(r"EXIT -?\d+ wall (\d+) s")
        rc = num(r"EXIT (-?\d+) wall")
        # merge as you go reports the segments left after its own merges ("into the final merge")
        segs = num(r"segments into the final merge: (\d+) segments") or num(r"segments before the final merge: (\d+) segments")
        overlaps = (num(r"segments into the final merge: [^\n]*overlapping ranges (\d+)")
                    or num(r"segments before the final merge: [^\n]*overlapping ranges (\d+)"))
        peak_private = num(r"process peak private bytes: ([\d.]+) MB")
        early_merges = len(re.findall(r"merge as you go: 4 segments", s))
        parity = re.findall(r"^PARITY (\S+) (\d+) (\w+)$", s, re.M)
        after = num(r"segments after the final merge: (\d+) segments")
        commits = num(r"; (\d+) commits ")
        prep = num(r"feeding thread prep \(line edges \+ hashes \+ marks\) (\d+) ms")
        merge_wait = num(r"final merge \(wait included\) (\d+) ms")
        search = {}
        j = d / f"search-{v}" / "search-report.json"
        if j.exists():
            for r in json.loads(j.read_text(encoding="utf-8"))["rows"]:
                search[r["n"]] = (r["total_ms"], r["first_ms"], r["walks_collect_ms"], r["hits"], r["exit"])
        rows.append(dict(
            v=v, rc=rc, wall=float(wall) if wall else None, idx=stage("indexing"), merge=stage("merge"),
            fm=stage("FM-index sidecar"), segs=segs, after=after, commits=commits,
            prep=float(prep) / 1000 if prep else None, mergew=float(merge_wait) / 1000 if merge_wait else None,
            peak=num(r"process peak working set: ([\d.]+) MB"), size=num(r"index size: ([\d.]+) MB"),
            private=peak_private, overlaps=overlaps, early=early_merges, parity=parity,
            fmbuilt="no" if "sidecar not built" in s else ("yes" if "FM sidecar:" in s and "FM sidecar: none" not in s else "?"),
            search=search))
    base = next((r["wall"] for r in rows if r["v"] == "base"), None)
    base_parity = next((dict((f, (n, h)) for f, n, h in r["parity"]) for r in rows if r["v"] == "base"), None)
    print("BUILDEXP SUMMARY (q0 common word, q1 leading-* FM, q2 fuzzy FM: median of 3: total, first batch, walks+collect, hits, exit)")
    print("variant | exit | total | vs base | indexing | merge | FM sidecar | segs into merge | overlapping ranges | early merges | segs after | commits | feed prep | peak MB | peak private MB | index MB | FM built | parity vs base | q0 | q1 | q2")
    for r in sorted(rows, key=lambda r: r["wall"] or 1e18):
        delta = (("-" if base >= r["wall"] else "+") + t(abs(base - r["wall"])) + f" ({(r['wall'] - base) / base * 100:+.1f}%)") if base and r["wall"] else "-"
        q = []
        for n in range(3):
            x = r["search"].get(n)
            q.append("-" if not x else f"total {ms(x[0])} first {ms(x[1])} collect {ms(x[2])} hits {x[3]} exit {x[4]}")
        if not r["parity"]:
            par = "-"
        elif base_parity is None:
            par = f"{len(r['parity'])} files, no base"
        else:
            mine = dict((f, (n, h)) for f, n, h in r["parity"])
            diff = sorted(f for f in set(mine) | set(base_parity) if mine.get(f) != base_parity.get(f))
            par = f"identical ({len(mine)} queries)" if not diff else f"DIFFERS in {', '.join(diff)}"
        print(" | ".join(str(c) for c in [r["v"], r["rc"], t(r["wall"]), delta, t(r["idx"]), t(r["merge"]), t(r["fm"]),
                                          r["segs"] or "-", r["overlaps"] or "-", r["early"], r["after"] or "-",
                                          r["commits"] or "-", t(r["prep"]), r["peak"] or "-", r["private"] or "-",
                                          r["size"] or "-", r["fmbuilt"], par, *q]))


if __name__ == "__main__":
    main(sys.argv[1])
