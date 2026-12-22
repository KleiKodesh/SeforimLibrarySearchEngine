"""G13 parity diagnosis: dump differing lines with their line_note rows, and per-book window counts.
usage: python -I -X utf8 g13_diag.py <seforim.db> <out.json>"""
import json, re, sqlite3, sys
from pathlib import Path
ROOT = Path(sys.argv[3]).resolve() if len(sys.argv) > 3 else Path.cwd()
sys.path.insert(0, str(ROOT / "dev/ftslib-parity"))
from explain_pos_diffs import Texts  # noqa: E402

IDS = [1345214, 1746294, 2032208, 2059441, 2066624, 3260031, 3493889, 3494239, 6583486, 6584524, 7963186, 7963490,
       7963787, 7963799, 9071263, 9223471, 9319846, 9323398, 9323553, 9323876, 9534528, 9658211, 9660140, 9916136,
       9944735, 9959711, 9959852, 9960009, 9960455, 10559473, 10561438, 10562455, 10571514, 10572919, 10579115, 10581125]
PRE_BOOKS = [3901, 6631, 7577, 3779, 6749, 3797]   # suffix-common (option prefixes): ours more
POST_BOOKS = [3226, 253, 2880, 3780, 5770, 6110]  # prefix-common (option suffixes): ours more
db, out = sys.argv[1], sys.argv[2]
T = Texts(db)
con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)

def body(v):
    if isinstance(v, bytes):
        for zd in [None] + list(T.dicts.values()):
            try:
                return (T.z.decompress(v, zstd_dict=zd) if zd else T.z.decompress(v)).decode("utf-8")
            except Exception:
                continue
        return "UNDECODED:" + v.hex()
    return v

def notes(lid):
    return [[n, c, m, body(b)] for n, c, m, b in
            con.execute("SELECT noteIndex, charPos, hasMarker, body FROM line_note WHERE lineId=? ORDER BY noteIndex", (lid,))]

res = {"lines": {}, "windows": {}}
for lid in IDS:
    r = con.execute("SELECT bookId, lineIndex FROM line WHERE id=?", (lid,)).fetchone()
    res["lines"][lid] = {"book": r and r[0], "index": r and r[1], "text": T.get(lid), "notes": notes(lid)}
    # neighbours (cross-line phrases)
    if r:
        for d in (-1, 1):
            n = con.execute("SELECT id FROM line WHERE bookId=? AND lineIndex=?", (r[0], r[1] + d)).fetchone()
            if n:
                res["lines"][lid]["next" if d > 0 else "prev"] = T.get(n[0])

MARKS = re.compile("[\u0591-\u05c7]")
TAG = re.compile(r"<[^>]*>")
TOK = re.compile(r"[0-9\u05d0-\u05ea\"']+")
def toks(t):
    t = MARKS.sub("", TAG.sub(" ", t or "")).replace("\u05f4", '"').replace("\u05f3", "'")
    return TOK.findall(t)
W = "[\u05d0-\u05ea\"']"
R = "\u05d0\u05de\u05e8"
pats = {"pre3": re.compile(f"^[0-9]*{W}{{0,3}}{R}$"), "pre5": re.compile(f"^[0-9]*{W}{{0,5}}{R}$"),
        "post5": re.compile(f"^{R}{W}{{0,5}}$"), "post7": re.compile(f"^{R}{W}{{0,7}}$")}
for kind, books in (("pre", PRE_BOOKS), ("post", POST_BOOKS)):
    for b in books:
        cnt = {k: 0 for k in pats if k.startswith(kind)}
        only = []
        for lid, in con.execute("SELECT id FROM line WHERE bookId=?", (b,)):
            ts = toks(T.get(lid)) + [x for n in notes(lid) for x in toks(n[3])]
            hit = {k: any(pats[k].match(x) for x in ts) for k in cnt}
            for k, v in hit.items():
                cnt[k] += v
            ks = sorted(cnt)
            if hit[ks[1]] and not hit[ks[0]] and len(only) < 8:
                only.append([lid, [x for x in ts if pats[ks[1]].match(x)]])
        res["windows"][b] = {"counts": cnt, "only_wide": only}
Path(out).write_text(json.dumps(res, ensure_ascii=False), encoding="utf-8")
print("lines", len(res["lines"]), "windows", {b: v["counts"] for b, v in res["windows"].items()})
