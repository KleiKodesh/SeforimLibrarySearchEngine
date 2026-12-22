"""Combined (hybrid) search on the full library (hybrid-full-library.yml).

1. seforim.db: per book, lineIndex runs 0..n-1 with no gap and no duplicate (the combined search reads a
   line's lineIndex as its position less its book's first position: ENGINE-REFERENCE.md "Combined (hybrid)
   search"). Prints the offending books' count and the first few.
2. The library index (built by the C# demo): se_hybrid_search per query with no vector set (the full-text
   side and SeforimSemanticSearch's coordinator; the semantic side needs a vector set CI does not have),
   first page cold and warm (median), and every hit's (book_id, line_index) checked against seforim.db by
   its line id.

Usage: python -I hybrid_full_library.py --lib <native> --index <dir> --db <seforim.db> [--runs 5] [--page 50]
Exit 1 when a hit's line index disagrees with seforim.db or a call fails.
"""
import argparse
import ctypes as C
import json
import sqlite3
import statistics
import sys
import time

# Common words (no Divine Name), each a plain one-word full-text search.
QUERIES = ["שבת", "תפילין", "אבן", "מאימתי קורין", "צדקה", "בית המקדש"]


def check_db(db):
    rows = db.execute(
        "SELECT bookId, COUNT(*), MIN(lineIndex), MAX(lineIndex), COUNT(DISTINCT lineIndex) FROM line GROUP BY bookId"
    ).fetchall()
    bad = [r for r in rows if r[2] != 0 or r[3] != r[1] - 1 or r[4] != r[1]]
    print(f"LINEINDEX-CHECK books={len(rows)} offending={len(bad)}", flush=True)
    for b in bad[:20]:
        print(f"  book {b[0]}: count {b[1]} min {b[2]} max {b[3]} distinct {b[4]}")
    return len(bad)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", required=True)
    ap.add_argument("--index", required=True)
    ap.add_argument("--db", required=True)
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--page", type=int, default=50)
    a = ap.parse_args()

    db = sqlite3.connect(f"file:{a.db}?mode=ro", uri=True)
    offending = check_db(db)

    d = C.CDLL(a.lib)
    d.se_index_open.restype = C.c_void_p
    d.se_index_open.argtypes = [C.c_char_p, C.c_size_t]
    d.se_hybrid_search.restype = C.c_void_p
    d.se_hybrid_search.argtypes = [C.c_void_p, C.c_void_p, C.c_char_p, C.c_size_t, C.c_void_p]
    d.se_string_free.argtypes = [C.c_void_p]
    d.se_last_error.restype = C.c_char_p
    path = a.index.encode()
    index = d.se_index_open(path, len(path))
    if not index:
        sys.exit(f"open: {d.se_last_error().decode()}")

    def call(query):
        words = [{"text": w} for w in query.split()]
        req = json.dumps({"full_text": {"terms": words}, "semantic": {"query": query, "k": a.page}}).encode()
        t = time.perf_counter()
        p = d.se_hybrid_search(index, None, req, len(req), None)
        ms = (time.perf_counter() - t) * 1000
        if not p:
            sys.exit(f"{query}: {d.se_last_error().decode()}")
        r = json.loads(C.string_at(p).decode())
        d.se_string_free(p)
        return ms, r

    failed = 0
    report = []
    for q in QUERIES:
        cold, r = call(q)
        warm = statistics.median(call(q)[0] for _ in range(a.runs))
        checked = virtual = 0
        for h in r["hits"]:
            row = db.execute("SELECT bookId, lineIndex FROM line WHERE id=?", (h["line_id"],)).fetchone()
            if row is None:
                virtual += 1  # a footnote line (a virtual notes book): not in the line table
                continue
            checked += 1
            if tuple(row) != (h["book_id"], h["line_index"]):
                failed += 1
                print(f"  MISMATCH {q}: line {h['line_id']} db {tuple(row)} engine {(h['book_id'], h['line_index'])}")
        line = {"query": q, "cold_ms": round(cold, 1), "warm_median_ms": round(warm, 1), "hits": len(r["hits"]),
                "fulltext_total": r["fulltext_total"], "checked": checked, "notes_lines": virtual,
                "engine_latency_ms": r["latency_ms"], "mode": r["mode"]}
        report.append(line)
        print("HYBRID " + json.dumps(line, ensure_ascii=False), flush=True)
    print(f"HYBRID-SUMMARY offending_books={offending} line_index_mismatches={failed} "
          f"warm_max_ms={max(x['warm_median_ms'] for x in report)}", flush=True)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
