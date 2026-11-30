"""THROWAWAY PROBE (fuzzy-probe branch): fuzzy distance 2, ours vs Otzaria: terms, stages, hit diff.
usage: python -I -X utf8 fuzzy_probe.py <native lib> <ours index> <otz driver> <otz index> <seforim.db> <queries.json> <query id> <out dir>
       (internal) fuzzy_probe.py ours <lib> <index> <request.json> <runs> <terms out> <ids out>
ASCII output only: terms are printed as \\u escapes.
"""
import ctypes as C
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path

PAGE = 256


def esc(s):
    return s.encode("ascii", "backslashreplace").decode()


def ours(lib, index, req_file, runs, terms_out, ids_out):
    d = C.CDLL(lib)
    d.se_index_open.restype = C.c_void_p; d.se_index_open.argtypes = [C.c_char_p, C.c_size_t]
    d.se_search_stream.restype = C.c_void_p
    d.se_search_stream.argtypes = [C.c_void_p, C.c_char_p, C.c_size_t, C.c_void_p]
    d.se_search_stream_pull.restype = C.c_int32
    d.se_search_stream_pull.argtypes = [C.c_void_p, C.c_uint64, C.c_int64]
    d.se_search_hit_count.restype = C.c_uint64; d.se_search_hit_count.argtypes = [C.c_void_p]
    d.se_search_copy_hits.restype = C.c_uint64
    d.se_search_copy_hits.argtypes = [C.c_void_p, C.c_uint64, C.c_uint64, C.POINTER(C.c_uint64)]
    d.se_search_group_terms.restype = C.c_void_p; d.se_search_group_terms.argtypes = [C.c_void_p]
    d.se_string_free.argtypes = [C.c_void_p]
    d.se_last_error.restype = C.c_char_p
    d.se_search_close.argtypes = [C.c_void_p]
    ix = d.se_index_open(index.encode(), len(index.encode()))
    if not ix:
        print("open failed", esc((d.se_last_error() or b"").decode("utf-8", "replace"))); return 1
    js = Path(req_file).read_bytes()
    for r in range(runs + 1):
        print(f"RUN {r}", file=sys.stderr, flush=True)
        a = time.perf_counter()
        s = d.se_search_stream(ix, js, len(js), None)
        if not s:
            print("search failed", esc((d.se_last_error() or b"").decode("utf-8", "replace"))); return 1
        rc = d.se_search_stream_pull(s, PAGE, -1)
        b = time.perf_counter()
        while rc == 0:
            rc = d.se_search_stream_pull(s, 1 << 62, -1)
        f = time.perf_counter()
        hits = d.se_search_hit_count(s)
        print(json.dumps({"run": r, "hits": hits, "engine_first_ms": (b - a) * 1000, "total_ms": (f - a) * 1000}), flush=True)
        if r == runs:
            p = d.se_search_group_terms(s)
            terms = json.loads(C.string_at(p).decode("utf-8")); d.se_string_free(p)
            Path(terms_out).write_text(json.dumps(terms, ensure_ascii=False), encoding="utf-8")
            arr = (C.c_uint64 * (3 * max(hits, 1)))()
            k = d.se_search_copy_hits(s, 0, hits, arr)
            Path(ids_out).write_text("\n".join(str(arr[3 * i + 1]) for i in range(k)), encoding="utf-8")
        d.se_search_close(s)
    return 0


# --- distances (chars) --------------------------------------------------------
MARKS = set(range(0x0591, 0x05BE)) | {0x05BF, 0x05C1, 0x05C2, 0x05C4, 0x05C5, 0x05C7}


def strip_marks(t):
    return "".join(c for c in t if ord(c) not in MARKS)


def qfree(t):
    return t.replace('"', "").replace("'", "")


def lev(a, b, swap):
    prev2 = None
    prev = list(range(len(b) + 1))
    for i, ca in enumerate(a):
        cur = [i + 1] + [0] * len(b)
        for j, cb in enumerate(b):
            v = min(prev[j] + (ca != cb), prev[j + 1] + 1, cur[j] + 1)
            if swap and i > 0 and j > 0 and ca == b[j - 1] and a[i - 1] == cb:
                v = min(v, prev2[j - 1] + 1)
            cur[j + 1] = v
        prev2, prev = prev, cur
    return prev[-1]


def feats(t, w):
    return {
        "len": len(t), "quote": ('"' in t or "'" in t), "marks": t != strip_marks(t),
        "osa_written": lev(t, w, True), "osa_qfree": lev(qfree(t), w, True),
        "lev_written": lev(t, w, False),
    }


def run(cmd, env=None, log=None):
    p = subprocess.run(cmd, capture_output=True, env=env)
    out = p.stdout.decode("utf-8", "replace"); err = p.stderr.decode("utf-8", "replace")
    if log:
        Path(log).write_text(f"exit {p.returncode}\n{out}\n--- stderr ---\n{err}", encoding="utf-8")
    print(f"exit {p.returncode}: {esc(' '.join(cmd[:3]))} ...", flush=True)
    for l in (out + err).splitlines():
        if l.startswith(("{", "PROBE", "search:", "  [", "RUN", "error", "open", "note")):
            print("  ", esc(l)[:3000])
    return p.returncode, out, err


def main(lib, index, drv, oix, db, qfile, qid, out):
    out = Path(out); out.mkdir(parents=True, exist_ok=True)
    q = next(x for t in json.load(open(qfile, encoding="utf-8"))["types"] for x in t["queries"] if x["id"] == qid)
    word = q["otz"][-1]
    me = str(Path(__file__).resolve())
    res = {}
    for label, extra, env_extra in (("fm-capped", {}, {}), ("fm-uncapped", {"max_expanded_terms": 0}, {}),
                                     ("walk-capped", {}, {"SEFORIM_FUZZY_PATH": "walk"})):
        req = dict(q["ours"], **extra)
        rf = out / f"req-{label}.json"; rf.write_text(json.dumps(req, ensure_ascii=False), encoding="utf-8")
        env = dict(os.environ, SEFORIM_ENGINE_TIMING="1", **env_extra)
        print(f"== ours {label}", flush=True)
        rc, o, e = run([sys.executable, "-I", "-X", "utf8", me, "ours", lib, index, str(rf), "5",
                        str(out / f"ours-{label}-terms.json"), str(out / f"ours-{label}.ids")], env, out / f"ours-{label}.log")
        res[label] = rc
    print("== otzaria engine call (search_and_count_fuzzy, cache cleared each run)", flush=True)
    run([drv, "search", db, oix] + q["otz"][:-1] + ["--repeat", "6", "--clear-cache", word], log=out / "otz-search.log")
    print("== otzaria probe (walk, count, union; 2 single-thread + 2 multithread runs)", flush=True)
    run([drv, "fuzzyterms", oix, word, "2", str(out / "otz-terms.json")], log=out / "otz-probe.log")

    # ---- term diff
    O = json.load(open(out / "otz-terms.json", encoding="utf-8"))  # term -> df
    def load(label):
        g = json.load(open(out / f"ours-{label}-terms.json", encoding="utf-8"))
        return [t for grp in g for t in grp]
    U = load("fm-uncapped"); Cp = load("fm-capped")
    Us = {}
    for t in U:
        Us.setdefault(strip_marks(t), []).append(t)
    Cs = {strip_marks(t) for t in Cp}
    print(f"\nTERMS: otz {len(O)}; ours uncapped raw {len(U)} -> {len(Us)} mark-free forms; ours capped raw {len(Cp)} -> {len(Cs)} forms")
    print(f"ours raw terms carrying marks: uncapped {sum(1 for t in U if t != strip_marks(t))}, capped {sum(1 for t in Cp if t != strip_marks(t))}")
    o_set = set(O)
    print(f"otz & ours-uncapped forms: {len(o_set & set(Us))}; otz only: {len(o_set - set(Us))}; ours-uncapped only: {len(set(Us) - o_set)}")
    print(f"otz & ours-capped forms: {len(o_set & Cs)}; otz only vs capped: {len(o_set - Cs)} (df sum {sum(O[t] for t in o_set - Cs):,}); capped only: {len(Cs - o_set)}")
    def bucket(terms, w, title, dfmap=None):
        b = {}
        for t in terms:
            f = feats(t, w)
            k = f"len{f['len']} quote={f['quote']} osa_written={f['osa_written']} osa_qfree={f['osa_qfree']} lev={f['lev_written']}"
            b.setdefault(k, []).append(t)
        print(f"\n{title}: {len(terms)} terms")
        for k, v in sorted(b.items(), key=lambda kv: -len(kv[1])):
            dfs = sum(dfmap.get(t, 0) for t in v) if dfmap else 0
            print(f"  {len(v):6d}  df {dfs:>10,}  {k}  e.g. {esc(' '.join(sorted(v)[:4]))}")
    bucket(sorted(o_set - set(Us)), word, "OTZ-ONLY vs ours uncapped", O)
    bucket(sorted(set(Us) - o_set), word, "OURS-UNCAPPED-ONLY vs otz")
    bucket(sorted(o_set - Cs), word, "OTZ-ONLY vs ours capped (dominant classes)", O)
    # ---- line diff
    def ids(p):
        try:
            return {int(x) for x in Path(p).read_text().split()}
        except FileNotFoundError:
            return set()
    zo = ids(out / "otz-terms.json.ids")
    R = 1 << 52
    for label in ("fm-capped", "fm-uncapped"):
        us = ids(out / f"ours-{label}.ids")
        notes = {x for x in us if x >= R}
        real = us - notes
        print(f"\nLINES {label}: ours {len(us):,} (notes {len(notes):,}, real {len(real):,}); otz ids {len(zo):,}; "
              f"both {len(real & zo):,}; ours-only real {len(real - zo):,}; otz-only {len(zo - real):,}")
    print("\nWORD", esc(word), "results", res)


if __name__ == "__main__":
    if sys.argv[1] == "ours":
        sys.exit(ours(*sys.argv[2:5], int(sys.argv[5]), sys.argv[6], sys.argv[7]))
    sys.exit(main(*sys.argv[1:9]))
