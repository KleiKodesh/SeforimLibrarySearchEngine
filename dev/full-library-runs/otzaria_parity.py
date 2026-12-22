"""Result parity with Otzaria's engine (otzaria_search_engine 7.6.2, e5b040a; roadmap G8): per query, the
hit count, the per-book counts (the facet tree's numbers) and the first page (books, lines, order), ours
through the Dart simple API (otzaria_demo `parity`) beside Otzaria's engine (dev/otzaria-reference-engine,
`search --counts`), same seforim.db, same runner.

usage: python -I -X utf8 dev/full-library-runs/otzaria_parity.py --lib <seforim_search_native> --index <ours>
         --db <seforim.db> --dart <otzaria_demo exe> --otz <driver exe> --otz-index <dir> --out <dir>
         [--page 50] [--only id,id] [--diff-max 1500000] [--sample 6]

Cases (every search type):
- `type:<id>`: dev/full-library-runs/search-speed-by-type-queries.json, each query with the Otzaria args
  given there (or below for the types that file runs Dart-only: user regex, relevance, generation), ours
  with Dart args made equivalent (PARITY_DART: Otzaria's SameParagraph = `--scope paragraph`; a phrase may
  cross one line break as Otzaria's does: `--cross-line` beside its word distance).
- `<set>:<n>`: the FtsLib parity sets (dev/ftslib-parity/queries-{diff10,large,words,rules}.txt); FtsLib syntax
  translated as otzaria_search_timing.translate, except several words without a distance = SameParagraph
  (every word in the line), not distance 1000. Wildcards, `%`, `|` and quoted phrases: no Otzaria equivalent.
Footnotes: Otzaria rehydrates a line's notes into the line; ours indexes them as virtual notes books (book id
2^52 + book, user decision, issue #13). `ours_real` = ours over real books; a difference that our notes
books account for, book by book, is classified `notes` automatically.
For a case whose count differs (Otzaria total <= --diff-max), every hit of both sides is listed (ours: the
request the Dart API built, through the C ABI; Otzaria: --limit all), notes lines mapped to their line, and
sampled ours-only / Otzaria-only lines (with features) go into the result. Hand classes:
dev/full-library-runs/otzaria-parity-classes.json (case id -> [class, reason]); else `unclassified`.
Writes <out>/parity.json and <out>/parity-report.md. ASCII output only."""
import argparse, ctypes as C, json, os, sqlite3, subprocess, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
sys.path.insert(0, str(HERE))
import hitcount as H  # noqa: E402
from hitcount_diff import Lines, code, features  # noqa: E402
from search_speed_by_type import resolve  # noqa: E402
sys.path.insert(0, str(ROOT / "dev/ftslib-parity"))
from explain_pos_diffs import Texts  # noqa: E402

R = 1 << 52
SETS = ("diff10", "large", "words", "rules")

# Otzaria args for the types the speed file runs Dart-only (its driver had no regex / order then).
OTZ_EXTRA = {
    "regex": lambda d: ["--mode", "regex"] + d[2:],
    "regex-line": lambda d: ["--mode", "regex"] + d[2:],
    "relevance": lambda d: ["--mode", "exact", "--order", "relevance"] + d[4:],
    "relevance-words": lambda d: ["--mode", "advanced", "--scope", "paragraph", "--order", "relevance"] + d[5:],
    "generation": lambda d: ["--mode", "exact", "--order", "generation", "--generations", "@generations"] + d[6:],
}


def parity_dart(ty, dart, otz):
    """The speed file's Dart args, made equivalent to its Otzaria args where they were only close."""
    if ty in ("and", "relevance-words"):
        # Otzaria SameParagraph: every word in the line, any order and distance
        words = [a for a in dart if not a.startswith("--") and not a.isdigit() and a not in ("relevance",)]
        return ["--scope", "paragraph"] + (["--order", "relevance"] if ty == "relevance-words" else []) + words
    return list(dart)


def set_cases(st):
    qs = [l for l in (ROOT / f"dev/ftslib-parity/queries-{st}.txt").read_text(encoding="utf-8").splitlines()
          if l.strip() and not l.startswith("#")]
    out = []
    for n, line in enumerate(qs):
        q, _, d = line.partition("\t")
        d = d.strip(); w = q.split()
        if any(c in q for c in "*?%|") or q.startswith('"') or '" ' in q:
            continue
        if "~" in q:
            if len(w) != 1:
                continue
            word, _, k = q.partition("~")
            otz, dart = ["--mode", "fuzzy", "--distance", k or "1", word], ["--mode", "fuzzy", "--fuzzy-distance", k or "1", word]
        elif len(w) == 1 and not d:
            otz, dart = ["--mode", "exact"] + w, ["--mode", "exact"] + w
        elif d:
            otz, dart = ["--mode", "advanced", "--distance", d] + w, ["--distance", d, "--cross-line"] + w
        else:
            otz, dart = ["--mode", "advanced", "--scope", "paragraph"] + w, ["--scope", "paragraph"] + w
        out.append(dict(id=f"{st}:{n}", group=st, otz=otz, dart=dart))
    return out


def type_cases(spec):
    out = []
    for ty in spec["types"]:
        for q in ty["queries"]:
            dart = q.get("dart")
            if dart is None:
                continue
            otz = q.get("otz")
            if otz is None and ty["id"] in OTZ_EXTRA:
                otz = OTZ_EXTRA[ty["id"]](dart)
            if otz is None:
                continue
            out.append(dict(id=f"type:{q['id']}", group=ty["id"], otz=otz, dart=parity_dart(ty["id"], dart, otz)))
    return out


def run(cmd, log):
    p = subprocess.run(cmd, capture_output=True)
    so, se = p.stdout.decode("utf-8", "replace"), p.stderr.decode("utf-8", "replace")
    log.write_text(f"$ {' '.join(map(str, cmd))}\nexit {p.returncode}\n{so[-20000:]}\n--- stderr ---\n{se[-20000:]}",
                   encoding="utf-8")
    return p.returncode, so, se


def ascii_(s):
    return s.encode("ascii", "replace").decode()


class Ours:
    """Every hit line of a request the Dart API built (C ABI), notes mapped to their line."""
    def __init__(self, lib, index):
        d = H.load(lib)
        d.se_search_copy_hits.restype = C.c_uint64
        d.se_search_copy_hits.argtypes = [C.c_void_p, C.c_uint64, C.c_uint64, C.POINTER(C.c_uint64)]
        self.d = d
        self.ix = d.se_index_open(index.encode(), len(index.encode()))
        if not self.ix:
            raise SystemExit("index open failed")

    def lines(self, req_file):
        js = Path(req_file).read_bytes()
        s = self.d.se_search(self.ix, js, len(js))
        if not s:
            raise RuntimeError(ascii_((self.d.se_last_error() or b"").decode("utf-8", "replace")))
        n = self.d.se_search_hit_count(s)
        buf = (C.c_uint64 * (3 * max(n, 1)))()
        self.d.se_search_copy_hits(s, 0, n, buf)
        self.d.se_search_close(s)
        return [buf[3 * i + 1] for i in range(n)]


def parent(x):
    return ((x - R) >> 16) if x >= R else x


def classify(c, classes):
    o, z = c["ours"], c["otz"]
    if o.get("error") or z.get("error"):
        return "error", "a side failed: " + ascii_(str(o.get("error") or z.get("error")))[:200]
    page_same = c["page"]["same"] if c.get("page") else True
    books_same = not c["book_diffs"]
    if o["total"] == z["total"] and books_same and page_same:
        return "equal", "same count, books and first page"
    if c["id"] in classes:
        return tuple(classes[c["id"]])
    if c.get("notes_explains"):
        return "notes (intentional)", ("footnotes are a separate virtual notes book (user decision, issue #13); "
                                       "Otzaria rehydrates notes into their line: our notes books account for every book's difference")
    return "unclassified", "not analysed yet"


def main():
    ap = argparse.ArgumentParser()
    for a in ("--lib", "--index", "--db", "--dart", "--otz", "--otz-index", "--out"):
        ap.add_argument(a, required=True)
    ap.add_argument("--page", type=int, default=50)
    ap.add_argument("--only")
    ap.add_argument("--diff-max", type=int, default=1_500_000)
    ap.add_argument("--sample", type=int, default=6)
    o = ap.parse_args()
    out = Path(o.out); (out / "logs").mkdir(parents=True, exist_ok=True)
    spec = json.loads((HERE / "search-speed-by-type-queries.json").read_text(encoding="utf-8"))
    cases = type_cases(spec) + [c for st in SETS for c in set_cases(st)]
    if o.only:
        only = set(o.only.split(","))
        cases = [c for c in cases if c["id"] in only or c["group"] in only]
    cf = HERE / "otzaria-parity-classes.json"
    classes = json.loads(cf.read_text(encoding="utf-8")).get("cases", {}) if cf.exists() else {}
    L = Lines(o.db)
    T = Texts(o.db)
    con = sqlite3.connect(f"file:{o.db}?mode=ro", uri=True)
    real_books = {r[0] for r in con.execute("SELECT id FROM book")}
    ours_lib = Ours(o.lib, o.index)
    offset = None
    res = []
    for i, c in enumerate(cases):
        tag = c["id"].replace(":", "-")
        dart = resolve(c["dart"], o.db, out); otz = resolve(c["otz"], o.db, out)
        req = out / "logs" / f"{tag}-request.json"
        rc, so, se = run([o.dart, "parity", "--native", o.lib, "--db", o.db, "--index", o.index, "--page", str(o.page),
                          "--dump-request", str(req)] + dart, out / "logs" / f"{tag}-ours.log")
        ours = next((json.loads(l) for l in so.splitlines() if l.startswith("{")), None)
        if rc or ours is None:
            ours = {"error": f"exit {rc}: {se[-300:]}"}
        cnt = out / "logs" / f"{tag}-otz-counts.json"
        cnt.unlink(missing_ok=True)
        rc, so, se = run([o.otz, "search", o.db, o.otz_index, "--limit", str(o.page), "--counts", str(cnt)] + otz,
                         out / "logs" / f"{tag}-otz.log")
        z = {"error": f"exit {rc}: {se[-300:]}"}
        if not rc and cnt.exists():
            z = json.loads(cnt.read_text(encoding="utf-8"))
            z["page"] = [[j.get("book"), j.get("segment")] for j in map(json.loads, (l for l in so.splitlines() if l.startswith("{")))]
        c.update(ours={k: v for k, v in ours.items() if k != "by_book"}, otz={k: v for k, v in z.items() if k != "by_book"})
        c["book_diffs"], c["notes_explains"] = [], False
        if "error" not in ours and "error" not in z:
            ob = {int(k): v for k, v in ours["by_book"].items()}
            zb = {int(k): v for k, v in z["by_book"].items() if k.lstrip("-").isdigit()}
            real = {b: v for b, v in ob.items() if b < R}
            notes = {b - R: v for b, v in ob.items() if b >= R}
            c["ours"]["real_total"] = sum(real.values()); c["ours"]["notes_total"] = sum(notes.values())
            c["ours"]["books"] = len(real); c["otz"]["books"] = len(zb)
            diffs = sorted(((b, real.get(b, 0), zb.get(b, 0), notes.get(b, 0)) for b in set(real) | set(zb)
                            if real.get(b, 0) != zb.get(b, 0)), key=lambda x: -abs(x[1] - x[2]))
            c["book_diffs_count"] = len(diffs)
            c["book_diffs"] = [list(x) for x in diffs[:15]]
            c["notes_explains"] = bool(diffs) and all(0 < zv - rv <= nv for _, rv, zv, nv in diffs)
            # first page: Otzaria (book, segment) -> line id; ours notes lines -> their line
            # (a user regex: Otzaria's page is a Flutter stream, the driver gives counts only)
            if "regex" in c["otz"]:
                ours["page"] = z["page"] = []
            if offset is None and z["page"] and ours["page"]:
                mine = {parent(l) for _, l in ours["page"]}
                ov = {k: len(mine & {L.line_id(b, s + k) for b, s in z["page"]}) for k in (0, -1, 1)}
                offset = max(ov, key=ov.get) if max(ov.values()) else None
            zp = [L.line_id(b, s + (offset or 0)) for b, s in z["page"]]
            op = [parent(l) for _, l in ours["page"]]
            first = next((k for k, (a, b) in enumerate(zip(op, zp)) if a != b), None)
            if first is None and len(op) != len(zp):
                first = min(len(op), len(zp))
            c["page"] = None if "regex" in c["otz"] else dict(same=first is None, first_diff=first, ours_len=len(op), otz_len=len(zp),
                             same_set=set(op) == set(zp), common=len(set(op) & set(zp)),
                             ours_from=op[first:first + 3] if first is not None else [],
                             otz_from=zp[first:first + 3] if first is not None else [],
                             notes_on_page=sum(1 for _, l in ours["page"] if l >= R))
            # line-level diff of a differing count
            if (ours["total"] != z["total"] or diffs) and z["total"] <= o.diff_max and req.exists() and "regex" not in c["otz"]:
                try:
                    raw = ours_lib.lines(req)
                    rc, so, se = run([o.otz, "search", o.db, o.otz_index, "--limit", str(max(z["total"], 1))] + otz,
                                     out / "logs" / f"{tag}-otz-all.log")
                    zl, snip = set(), {}
                    for ln in so.splitlines():
                        if ln.startswith("{"):
                            j = json.loads(ln)
                            lid = L.line_id(j["book"], j["segment"] + (offset or 0))
                            if lid is not None:
                                zl.add(lid); snip[lid] = j.get("text") or ""
                    ol = {parent(x) for x in raw}
                    oo, zo = sorted(ol - zl), sorted(zl - ol)
                    txt = T.get
                    c["lines"] = dict(ours_raw=len(raw), ours_lines=len(ol), otz_lines=len(zl), both=len(ol & zl),
                                      ours_only=len(oo), otz_only=len(zo),
                                      ours_only_sample=[[lid, features(txt(lid)), code(txt(lid) or "")[:300]] for lid in oo[:o.sample]],
                                      otz_only_sample=[[lid, features(txt(lid)), code(snip.get(lid, ""))[:300]] for lid in zo[:o.sample]])
                except Exception as ex:  # noqa: BLE001 - recorded, the run goes on
                    c["lines"] = {"error": ascii_(str(ex))[:300]}
        c["class"], c["reason"] = classify(c, classes)
        pg = c.get("page") or {}
        print(f"[{i + 1}/{len(cases)}] {c['id']}: ours {c['ours'].get('total')} (real {c['ours'].get('real_total')}) "
              f"otz {c['otz'].get('total')} books-diff {c.get('book_diffs_count', '-')} page "
              f"{'same' if pg.get('same') else 'diff@' + str(pg.get('first_diff'))} -> {c['class']}", flush=True)
        res.append(c)
    meta = dict(otzaria="otzaria_search_engine 7.6.2 (e5b040a)", commit=os.environ.get("GITHUB_SHA", "?")[:10],
                run=os.environ.get("GITHUB_RUN_ID", "local"), index=Path(o.index).name, page=o.page,
                segment_offset=offset)
    (out / "parity.json").write_text(json.dumps(dict(meta=meta, cases=res), ensure_ascii=False, indent=1), encoding="utf-8")
    md = report(meta, res)
    (out / "parity-report.md").write_text(md, encoding="utf-8")
    print(md)
    return 1 if any(c["class"] == "error" for c in res) else 0


def report(meta, res):
    from collections import Counter
    k = Counter(c["class"] for c in res)
    md = [f"# Result parity with Otzaria {meta['otzaria']}\n",
          f"Commit {meta['commit']}, run {meta['run']}, index {meta['index']}, first page {meta['page']} rows. "
          f"Cases: {len(res)}; " + ", ".join(f"{v} {n}" for n, v in k.most_common()) + ".\n",
          "| case | Otzaria | ours | ours real books | books differing | first page | class | reason |",
          "|---|---:|---:|---:|---:|---|---|---|"]
    for c in res:
        pg = c.get("page") or {}
        page = "-" if not pg else ("same" if pg["same"] else
                                   f"row {pg['first_diff']} ({pg['common']}/{max(pg['ours_len'], pg['otz_len'])} common"
                                   + (", same set" if pg["same_set"] else "") + ")")
        md.append(f"| {c['id']} | {c['otz'].get('total', 'err')} | {c['ours'].get('total', 'err')} | "
                  f"{c['ours'].get('real_total', '-')} | {c.get('book_diffs_count', '-')} | {page} | {c['class']} | "
                  f"{c['reason'].replace('|', '/')} |")
    return "\n".join(md) + "\n"


if __name__ == "__main__":
    sys.exit(main())
