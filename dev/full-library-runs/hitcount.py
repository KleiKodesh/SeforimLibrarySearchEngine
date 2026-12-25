"""Hit-count comparison ours vs Otzaria (search_engine 5babbce) (same queries, equivalent options).

usage: python3 -I -X utf8 dev/full-library-runs/hitcount.py <native lib> <ours pos index> <results dir> [seforim.db]
With seforim.db, each row also counts ours over the real books only (`books` = every book id of
the DB): the schema-7 footnotes are indexed as virtual notes books (issue #13), which Otzaria does
not index. A row whose difference is only those notes is classified "notes" automatically.
Reads <results dir>/sb-<set>-otz/search-report.json (otzaria_search_timing.py), runs ours through the
native library (C ABI, Otzaria-mode options: one word plain; several words ordered
proximity with gaps = the distance (1000 when none) and cross_line; `w~k` fuzzy with
ignore_quotes), writes <results dir>/hc/ours-<set>.json and <results dir>/otz-hitcount.json
(read by dev/full-library-runs/benchmark_results_report.py). Rows with a difference take the hand
classification from hitcount-classes.json when present, else "unclassified".
Exit 1 on an engine error, on a query with no hits of ours where Otzaria has some (class "failed",
whatever its hand classification says), and when nothing was compared.
ASCII output only.
"""
import ctypes as C, json, sqlite3, sys, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
sys.path.insert(0, str(ROOT / "dev/ftslib-parity"))
from ftslib_query import terms  # noqa: E402
SETS = ("large", "words", "rules")


def load(lib):
    d = C.CDLL(lib)
    d.se_index_open.restype = C.c_void_p; d.se_index_open.argtypes = [C.c_char_p, C.c_size_t]
    d.se_search.restype = C.c_void_p; d.se_search.argtypes = [C.c_void_p, C.c_char_p, C.c_size_t]
    d.se_search_hit_count.restype = C.c_uint64; d.se_search_hit_count.argtypes = [C.c_void_p]
    d.se_last_error.restype = C.c_char_p
    d.se_search_close.argtypes = [C.c_void_p]
    d.se_reduce_paired_readings.restype = C.POINTER(C.c_uint8)
    d.se_reduce_paired_readings.argtypes = [C.c_char_p, C.c_size_t, C.POINTER(C.c_size_t)]
    d.se_bytes_free.argtypes = [C.POINTER(C.c_uint8), C.c_size_t]
    return d


def reduce_paired(d, q):
    """The engine numbers typed words after a paired reading `(X) [Y]` keeps only Y
    (as Otzaria): per-pair gaps are given for the reduced query."""
    b = q.encode(); n = C.c_size_t()
    p = d.se_reduce_paired_readings(b, len(b), C.byref(n))
    if not p:
        return q
    out = C.string_at(p, n.value).decode("utf-8"); d.se_bytes_free(p, n.value)
    return out


def translate(q, d):  # mirrors otzaria_search_timing.translate
    w = q.split()
    if any(c in q for c in "*?%|") or q.startswith('"') or '" ' in q:
        return None
    if "~" in q:
        return {"terms": terms(q), "ignore_quotes": True} if len(w) == 1 else None
    if len(w) == 1 and not d:
        return {"terms": terms(q)}
    gap = int(d) if d else 1000
    return {"terms": terms(q), "proximity": {"mode": "ordered", "gaps": [gap] * (len(w) - 1)}, "cross_line": True}


def hit_count(d, ix, req):
    """Every hit of `req`; an engine error raises."""
    js = json.dumps(req, ensure_ascii=False).encode()
    s = d.se_search(ix, js, len(js))
    if not s:
        raise RuntimeError((d.se_last_error() or b"").decode("utf-8", "replace").encode("ascii", "replace").decode())
    n = d.se_search_hit_count(s)
    d.se_search_close(s)
    return n


def main(lib, index, out, db=None):
    out = Path(out); (out / "hc").mkdir(parents=True, exist_ok=True)
    dll = load(lib)
    ix = dll.se_index_open(index.encode(), len(index.encode()))
    if not ix:
        raise SystemExit("index open failed: " + dll.se_last_error().decode("utf-8", "replace").encode("ascii", "replace").decode())
    books = None
    if db:
        con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
        books = [r[0] for r in con.execute("SELECT id FROM book")]
    cls = json.loads((HERE / "hitcount-classes.json").read_text(encoding="utf-8"))
    res = {"method": cls["method"], "notes": cls["notes"], "sets": {}}
    bad = []
    for st in SETS:
        rep = out / f"sb-{st}-otz" / "search-report.json"
        if not rep.exists():
            print(f"{st}: no Otzaria run ({rep}), skipped", flush=True)
            continue
        otz = json.loads(rep.read_text(encoding="utf-8"))["rows"]
        qs = [l for l in (ROOT / f"dev/ftslib-parity/queries-{st}.txt").read_text(encoding="utf-8").splitlines()
              if l.strip() and not l.startswith("#")]
        ours, rows = {}, []
        for r in otz:
            if r.get("hits") is None:
                continue
            n = r["n"]; q, _, d = qs[n].partition("\t")
            req = translate(reduce_paired(dll, q), d.strip())
            if req is None:
                continue
            t0 = time.perf_counter()
            try:
                h = hit_count(dll, ix, req)
                hb = hit_count(dll, ix, dict(req, books=books)) if books is not None else None
            except RuntimeError as e:
                print(f"{st} q{n}: error: {e}", flush=True)
                bad.append(f"{st}:{n} engine error")
                continue
            ours[n] = h
            diff = h - r["hits"]
            if h == 0 and r["hits"]:
                c, why = "failed", "no hits of ours where Otzaria has some"
                bad.append(f"{st}:{n} no hits, Otzaria {r['hits']}")
            elif diff == 0:
                c, why = "equal", "same count"
            elif hb == r["hits"]:
                c, why = "notes", "only footnote lines (virtual notes books, issue #13; Otzaria does not index them)"
            elif f"{st}:{n}" in cls["classes"]:
                c, why = tuple(cls["classes"][f"{st}:{n}"])
            else:
                c, why = "unclassified", "not analysed yet"
            rows.append(dict(n=n, query=q, dist=(f"(distance {r['dist']})" if r["dist"] != "-" else ""), mode=r.get("mode", ""),
                             otz=r["hits"], ours=h, ours_books=hb, **{"class": c}, reason=why))
            bo = "" if hb is None else " books-only %d diff %+d" % (hb, hb - r["hits"])
            print(f"{st} q{n}: otz {r['hits']} ours {h} diff {diff:+}{bo} ({(time.perf_counter() - t0) * 1000:.0f} ms)", flush=True)
        (out / "hc" / f"ours-{st}.json").write_text(json.dumps(ours), encoding="utf-8")
        res["sets"][st] = rows
    (out / "otz-hitcount.json").write_text(json.dumps(res, ensure_ascii=False, indent=1), encoding="utf-8")
    print("wrote", out / "otz-hitcount.json")
    if not any(r["ours"] for rows in res["sets"].values() for r in rows):
        bad.append("nothing compared")
    print("failures: " + (", ".join(bad) or "none"))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:5]))
