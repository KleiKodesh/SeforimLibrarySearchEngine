"""dump whole books (lines + line_note rows) for local tokenizer comparison."""
import json, sqlite3, sys
from pathlib import Path
sys.path.insert(0, str(Path(sys.argv[3]) / "dev/ftslib-parity"))
from explain_pos_diffs import Texts  # noqa: E402
BOOKS = [7535, 8042, 253, 3780, 7619, 7647, 8356, 2459, 2372, 889, 2442, 6724, 6794, 6811, 6824, 7679, 3083, 6748,
         7923, 8445, 3226, 2880, 5770, 6110]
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
        return "UNDECODED"
    return v
res = {}
for b in BOOKS:
    notes = {}
    for lid, n, c, m, bd in con.execute("SELECT n.lineId, n.noteIndex, n.charPos, n.hasMarker, n.body FROM line_note n "
                                        "JOIN line l ON l.id = n.lineId WHERE l.bookId=? ORDER BY n.lineId, n.noteIndex", (b,)):
        notes.setdefault(lid, []).append([n, c, m, body(bd)])
    res[b] = [[lid, idx, T.get(lid), notes.get(lid, [])] for lid, idx in
              con.execute("SELECT id, lineIndex FROM line WHERE bookId=? ORDER BY lineIndex", (b,))]
Path(out).write_text(json.dumps(res, ensure_ascii=False), encoding="utf-8")
print({b: len(v) for b, v in res.items()})
