"""Autocomplete on the full library: speed per letter and how good the suggestions are.

  inline_suggest_quality.py <inline_suggest exe> <index dir> <seforim.db> <out.json> [limits] [quotes per group]

Quotes are pieces of real lines (random, fixed seed), typed letter by letter up to 6 words, from the base
books of each rank and from all other books; then a list of very common openings. Per letter: the engine's
time, the time to read the asked lines' texts (Python sqlite + zstd: slower than the app's reader), the lines
read. Per quote: after how many words the first suggestion came, and whether its next word was the quote's own.
Output is ASCII only (no text of the library is printed)."""
import json
import random
import sqlite3
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "ftslib-parity"))
from explain_pos_diffs import Texts

# rank -> root categories (the quote marks of the names vary: compared without them)
RANKS = [("tanach", "תנך"), ("mishna", "משנה"), ("tosefta", "תוספתא"), ("bavli", "תלמוד בבלי"),
         ("yerushalmi", "תלמוד ירושלמי"), ("midrash", "מדרש"), ("halacha", "הלכה")]
COMMON = ["אמר רבי יוחנן", "תנו רבנן שלשה", "אמר רב יהודה אמר", "כמו שכתב הרמב\"ם", "על כל פנים", "אף על פי כן",
          "לא היה ולא", "כל מי שיש", "אמר ליה רבי", "הרי זה כאילו", "מאי טעמא דרבי", "כי כל אשר"]


def clean(s):
    return "".join(c for c in s if c not in "\"'״׳")


def pct(v, p):
    v = sorted(v)
    return v[min(len(v) - 1, int(len(v) * p))] if v else 0.0


class Engine:
    def __init__(self, exe, index):
        self.p = subprocess.Popen([exe, index], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8")

    def ask(self, **request):
        self.p.stdin.write(json.dumps(request) + "\n")
        self.p.stdin.flush()
        line = self.p.stdout.readline()
        if not line:
            raise SystemExit("the engine process ended")
        return json.loads(line)


NOTES = 1 << 52  # a footnote's line id: NOTES + (line id << 16) + note index (SeforimDbNoteIds.cs)


def read_texts(texts, ids):
    """(id, text) of the asked lines, footnotes too; None: no such line."""
    rows = [[i, x] for k in range(0, len(ids), 500) for i, x in zip(ids[k:k + 500], texts.get_many(ids[k:k + 500]))]
    for row in rows:
        if row[0] >= NOTES:
            note = texts.db.execute("select body from line_note where lineId = ? and noteIndex = ?",
                                    ((row[0] - NOTES) >> 16, row[0] & 0xFFFF)).fetchone()
            row[1] = note and texts.decode(note[0])  # compressed as the lines are
    return rows


def type_text(engine, texts, text):
    """One letter's work: (engine ms, db ms, lines read, the final step). A pause ends it, as while typing on."""
    a = engine.ask(text=text)
    ms, db, lines = a["ms"], 0.0, 0
    while a["step"]["kind"] == "need_texts":
        ids = a["step"]["line_ids"]
        t = time.perf_counter()
        rows = read_texts(texts, ids)
        db += (time.perf_counter() - t) * 1000
        lines += len(ids)
        a = engine.ask(texts=rows)
        ms += a["ms"]
    return ms, db, lines, a["step"]


def main(exe, index, db, out, limits="50,200,1000", quotes="150"):
    con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    roots = {clean(t): i for i, t in con.execute("select id, title from category where parentId is null")}
    books = {}
    for name, title in RANKS:
        root = roots.get(title)
        books[name] = [r[0] for r in con.execute(
            "with recursive c(id) as (select ? union select k.id from category k join c on k.parentId = c.id)"
            " select b.id from book b join c on c.id = b.categoryId where b.isBaseBook = 1", (root,))]
        print(f"rank {name}: {len(books[name])} base books")
        if not books[name]:
            raise SystemExit(f"no base books for {name}")
    ranks = [{"books": b} for b in books.values()] + [{}]
    based = {b for v in books.values() for b in v}
    others = [r[0] for r in con.execute("select id from book where totalLines > 50") if r[0] not in based]
    engine, texts, rng = Engine(exe, index), Texts(db), random.Random(5787)

    groups = {}
    for name, ids in [*books.items(), ("other", others)]:
        groups[name] = []
        tries = 0
        while len(groups[name]) < int(quotes) and tries < 50 * int(quotes):
            tries += 1
            book = rng.choice(ids)
            rows = con.execute("select id from line where bookId = ?", (book,)).fetchall()
            line = rng.choice(rows)[0] if rows else None
            words = engine.ask(tokens=texts.get(line) or "") if rows else []
            if len(words) >= 8:
                at = rng.randrange(len(words) - 7)
                groups[name].append((f"{line}@{at}", words[at:at + 14], book))
    groups["common"] = [(f"common{i}", c.split(), None) for i, c in enumerate(COMMON)]

    def notebook_rank(book):
        # typed in a notebook on the quote's own book: that book and its commentaries come first
        if book is None:
            return []
        commentaries = [r[0] for r in con.execute(
            "select distinct targetBookId from link where sourceBookId = ? and connectionTypeId in (1, 2)", (book,))]
        return [{"books": [book, *commentaries]}]
    # every wrong suggestion and the slowest letters, by line id and word (the log holds no library text)
    cases = open(Path(out).with_suffix(".cases.txt"), "w", encoding="utf-8")

    result = []
    for limit, notebook in [(int(x), m) for x in limits.split(",") for m in (True, False)]:
        print(f"\n=== line limit {limit}, " + ("notebook on the quote's own book" if notebook else "no notebook (quoting another book)"))
        print("group        quotes letters | engine ms mean    p50    p95    p99    max | texts ms p95   max | lines p95  max | suggested  right  wrong | words typed p50 p90 | too many % paused %")
        for name, phrases in groups.items():
            ms, dbms, lines, first, right, killed, paused, slowest = [], [], [], [], 0, 0, 0, (0, "")
            for quote, words, book in phrases:
                engine.ask(open={"ranks": (notebook_rank(book) if notebook else [{"books": []}]) + ranks, "line_limit": limit})
                done = False
                typed = words if name == "common" else words[:6]
                for k, word in enumerate(typed):
                    for cut in range(1, len(word) + 2):
                        half = cut <= len(word)
                        text = " ".join(words[:k] + [word[:cut] if half else word]) + ("" if half else " ")
                        e, d, n, step = type_text(engine, texts, text)
                        if k < 1 or (k == 1 and half):
                            continue  # fewer than two finished words: nothing is looked up
                        ms.append(e); dbms.append(d); lines.append(n)
                        killed += step["kind"] == "too_many"
                        paused += step["kind"] == "paused"
                        if e > slowest[0]:
                            slowest = (e, f"word {k + 1} letter {cut} {step['kind']}")
                        if e > 5:
                            print(f"SLOW limit={limit} notebook={int(notebook)} {name} quote={quote} word={k + 1} letter={cut} ms={e:.1f} lines={n} step={step['kind']}", file=cases)
                        if step["kind"] == "found" and not done:
                            done = True
                            first.append(k + cut / (len(word) + 1))
                            offered = step["completion"]["words"]
                            real = words[k if half else k + 1:]
                            # a one-word offer ends the half-typed word; a longer one is judged by its first two words
                            ok = all(clean(a) == clean(b) for a, b in zip(offered[:2], real))
                            right += ok
                            if not ok and name != "common":
                                c = step["completion"]
                                # rank 0 is the notebook's book; the base ranks follow from 1
                                print(f"WRONG limit={limit} notebook={int(notebook)} {name} quote={quote} word={k + 1} letter={cut} offered_line={c['line_id']}"
                                      f" rank={c['rank']} places={c['places']} offered_words={len(offered)}", file=cases)
            # the common openings have no known continuation: right / wrong says nothing there
            row = dict(limit=limit, notebook=notebook, group=name, quotes=len(phrases), letters=len(ms), mean=sum(ms) / len(ms), paused=100 * paused / len(ms), p50=pct(ms, .5), p95=pct(ms, .95), p99=pct(ms, .99),
                       max=max(ms), db95=pct(dbms, .95), dbmax=max(dbms), lines95=pct(lines, .95), linesmax=max(lines),
                       suggested=len(first), right=right, words50=pct(first, .5), words90=pct(first, .9), killed=100 * killed / len(ms), slowest=slowest[1])
            result.append(row)
            print("{group:<12} {quotes:>6} {letters:>7} | {mean:>14.2f} {p50:>6.2f} {p95:>6.2f} {p99:>6.2f} {max:>6.1f} | {db95:>12.2f} {dbmax:>5.1f} | {lines95:>9} {linesmax:>4} |"
                  " {suggested:>9} {right:>6} {0:>6} | {words50:>15.1f} {words90:>3.1f} | {killed:>9.1f} {paused:>7.1f}  slowest: {slowest}".format(
                "n/a" if name == "common" else row["suggested"] - row["right"], **{**row, "right": "n/a" if name == "common" else right}), flush=True)
            Path(out).write_text(json.dumps(result, indent=1), encoding="utf-8")
            cases.flush()
    cases.close()
    print(Path(out).with_suffix(".cases.txt").read_text(encoding="utf-8"))


if __name__ == "__main__":
    main(*sys.argv[1:])
