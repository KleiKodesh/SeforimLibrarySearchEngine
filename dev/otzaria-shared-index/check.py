#!/usr/bin/env python3
"""Kitvei HaKodesh on Otzaria's index: one index folder, two programs.

Checks, Kitvei HaKodesh's C# builder (kitveihakodesh/demo `otzaria-*`) against Otzaria's Dart one
(otzaria/demo `bin/otzaria_feed.dart`, `bin/otzaria_index_check.dart`, `test/support/index_build_child.dart`):

1. feed parity: the documents a full build of Otzaria's format feeds (ids, positions, books, scope keys,
   no-cross flags, the laid-out texts with their footnote parts) are identical, on a generated database
   full of footnote cases (markers, inline bodies, line_note rows at every kind of charPos, entities,
   surrogate pairs, headings) and, with --db, on a real seforim.db;
2. acceptance: an index the C# builder built is accepted by Otzaria as is (needsBuild false, its start-up
   buildOrUpdateIndex indexes no line) and searches exactly as Otzaria's own build (hits, snippet windows and
   marks, with and without a word distance);
3. two processes: while C# builds (holding the folder's update lock) Otzaria's buildOrUpdateIndex waits, then
   keeps the C# build; while a Dart process builds, the C# BuildIfNeeded waits, then keeps the Dart build.

Usage (from the repository root, after `cargo build --release -p seforim-engine` and
`dotnet build kitveihakodesh/demo -c Release -f net10.0`):
    python -I dev/otzaria-shared-index/check.py [--db seforim.db --max-books N] [--work dir]
SEFORIM_SEARCH_NATIVE may name the native library (the Dart side; the C# demo uses the one copied beside it).
"""
import argparse
import base64
import os
import random
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
DART_DIR = os.path.join(ROOT, "otzaria", "demo")
CS = ["dotnet", "run", "--no-build", "--project", os.path.join(ROOT, "kitveihakodesh", "demo"), "-c", "Release",
      "-f", "net10.0", "--"]
DART = ["dart", "run"]

M = '<sup class="footnote-marker">'
I = '<i class="footnote">'
WORDS = ["אלפא", "בית", "גימל", "דלת", "שלום", "תורה", "ברכה", "מים", "אור", "דבר", "חסד", "אמת"]


def fail(why):
    print("FAILED: " + why, flush=True)
    sys.exit(1)


def run(cmd, cwd=ROOT, **kw):
    r = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, encoding="utf-8", **kw)
    if r.returncode != 0:
        fail(" ".join(cmd) + " exited " + str(r.returncode) + "\n" + r.stdout[-4000:] + r.stderr[-4000:])
    return r.stdout


def make_db(path, seed):
    """A seforim.db (schema 7 with line_note) whose lines and notes cover note_layout.dart's cases."""
    rnd = random.Random(seed)
    db = sqlite3.connect(path)
    db.executescript("""
        CREATE TABLE category (id INTEGER PRIMARY KEY, parentId INTEGER, title TEXT, level INTEGER, orderIndex INTEGER);
        CREATE TABLE book (id INTEGER PRIMARY KEY, categoryId INTEGER, title TEXT, orderIndex INTEGER,
            isBaseBook INTEGER, contentHash INTEGER);
        CREATE TABLE line (id INTEGER PRIMARY KEY, bookId INTEGER, lineIndex INTEGER, content, heRef TEXT,
            tocEntryId INTEGER);
        CREATE TABLE line_note (lineId INTEGER NOT NULL, noteIndex INTEGER NOT NULL, charPos INTEGER,
            hasMarker INTEGER, body, PRIMARY KEY (lineId, noteIndex)) WITHOUT ROWID;
    """)
    db.executemany("INSERT INTO category VALUES (?,?,?,?,?)",
                   [(1, None, "a", 0, 2), (2, None, "b", 0, -1), (3, 1, "a1", 1, 1), (4, 99, "orphan parent", 1, 0)])
    books = [(1, 1, "one", 3, 0), (2, 1, "two", 1, 1), (3, 3, "three", 2, 0), (4, 2, "four", 1, 0),
             (5, None, "outside", 0, 0), (6, 4, "six", 5, 1), (7, 3, "seven", 1, 1)]
    db.executemany("INSERT INTO book VALUES (?,?,?,?,?,?)", [b + (b[0] * 7,) for b in books])

    def words(n):
        return " ".join(rnd.choice(WORDS) for _ in range(n))

    def piece():
        k = rnd.randrange(14)
        if k == 0:
            return M + str(rnd.randrange(1, 30)) + "</sup>"
        if k == 1:
            return I + words(rnd.randrange(1, 4)) + "</i>"
        if k == 2:
            return "<b>" + words(2) + "</b>"
        if k == 3:
            return "&amp;" if rnd.random() < .5 else "&quot;" + words(1)
        if k == 4:
            return "\U0001D538" + words(1)  # a surrogate pair
        if k == 5:
            return '<sup class="other">' + str(rnd.randrange(9)) + "</sup>"
        if k == 6:
            return "<sup>" + I + words(1) + "</i></sup>"
        if k == 7:
            return ", "
        if k == 8:
            return '<span class="x footnote y">' + words(1) + "</span>"
        if k == 9:
            return "<br/>" + words(1)
        return words(rnd.randrange(1, 5))

    line_id = 1000
    for book in [b[0] for b in books]:
        for index in range(rnd.randrange(20, 60)):
            line_id += rnd.randrange(1, 3)
            if rnd.random() < .1:
                text = "<h2>" + words(2) + "</h2>"
            else:
                text = "".join(piece() for _ in range(rnd.randrange(1, 8)))
                if rnd.random() < .05:
                    text = "\ufeff" + text
            db.execute("INSERT INTO line VALUES (?,?,?,?,?,NULL)", (line_id, book, index, text, "r"))
            if rnd.random() < .45:
                for n in range(rnd.randrange(1, 4)):
                    char_pos = rnd.choice([-1, None, 0, 1, rnd.randrange(0, len(text) + 3), len(text) + 50])
                    has_marker = rnd.choice([0, 1, 1, None])
                    body = None if rnd.random() < .05 else words(rnd.randrange(1, 4)) + rnd.choice(["", " <b>x</b>"])
                    db.execute("INSERT INTO line_note VALUES (?,?,?,?,?)", (line_id, n, char_pos, has_marker, body))
    db.commit()
    db.close()


def feeds_equal(db, work, max_books):
    cs_out, dart_out = os.path.join(work, "feed.cs.txt"), os.path.join(work, "feed.dart.txt")
    run(CS + ["otzaria-feed", "--db", db, "--out", cs_out] + (["--max-books", str(max_books)] if max_books else []))
    run(DART + ["bin/otzaria_feed.dart", db, dart_out] + ([str(max_books)] if max_books else []), cwd=DART_DIR)
    with open(cs_out, encoding="utf-8") as f:
        a = f.read().splitlines()
    with open(dart_out, encoding="utf-8") as f:
        b = f.read().splitlines()
    if a == b:
        print("feed parity: %d documents identical (%s)" % (len(a) - 2, a[0].replace("\t", " ")), flush=True)
        return
    shown = 0
    for i in range(max(len(a), len(b))):
        x = a[i] if i < len(a) else "<none>"
        y = b[i] if i < len(b) else "<none>"
        if x == y:
            continue
        def show(s):
            parts = s.split("\t")
            if len(parts) == 6:
                parts[5] = repr(base64.b64decode(parts[5]).decode("utf-8", "replace"))
            return " | ".join(parts)
        print("line %d\n  C#:   %s\n  Dart: %s" % (i, show(x), show(y)))
        shown += 1
        if shown == 8:
            break
    fail("the feeds differ (%d vs %d lines)" % (len(a), len(b)))


def wait_file(path, proc, what, timeout=180):
    start = time.time()
    while not os.path.exists(path):
        if proc.poll() is not None:
            fail(what + ": the process ended first\n" + (proc.stdout.read() if proc.stdout else ""))
        if time.time() - start > timeout:
            fail(what + ": timed out")
        time.sleep(0.05)


def main():
    # Hebrew queries and results in the log, whatever the console's code page (python -I ignores PYTHONUTF8)
    sys.stdout.reconfigure(encoding="utf-8")
    ap = argparse.ArgumentParser()
    ap.add_argument("--db", help="a real seforim.db for the feed parity (with --max-books)")
    ap.add_argument("--max-books", type=int, default=0)
    ap.add_argument("--work")
    ap.add_argument("--seeds", type=int, default=3)
    args = ap.parse_args()
    work = args.work or tempfile.mkdtemp(prefix="otz_shared_")
    os.makedirs(work, exist_ok=True)
    run(DART[:1] + ["pub", "get"], cwd=DART_DIR)

    # 1. feed parity
    dbs = []
    for seed in range(1, args.seeds + 1):
        path = os.path.join(work, "gen%d.db" % seed)
        if os.path.exists(path):
            os.remove(path)
        make_db(path, seed)
        dbs.append(path)
        feeds_equal(path, work, 0)
    if args.db:
        feeds_equal(args.db, work, args.max_books)

    # 2. acceptance and search equality on the generated database
    db = dbs[0]
    cs_index, dart_index = os.path.join(work, "cs-index", "library"), os.path.join(work, "dart-index", "library")
    for d in (cs_index, dart_index):
        shutil.rmtree(os.path.dirname(d), ignore_errors=True)
    print(run(CS + ["otzaria-build", "--db", db, "--index", cs_index]).strip(), flush=True)
    if run(CS + ["otzaria-needs-build", "--index", cs_index]).strip() != "false":
        fail("the C# build needs a build by its own check")
    print(run(DART + ["bin/otzaria_index_check.dart", "accept", db, cs_index], cwd=DART_DIR).strip().splitlines()[-1], flush=True)
    run(DART + ["bin/otzaria_index_check.dart", "ensure", db, dart_index], cwd=DART_DIR)
    if run(CS + ["otzaria-needs-build", "--index", dart_index]).strip() != "false":
        fail("C# does not accept Otzaria's build")
    if run(CS + ["otzaria-build", "--db", db, "--index", dart_index]).strip() != "kept":
        fail("C# rebuilt Otzaria's build")
    queries = ["אלפא", "בית גימל", "שלום תורה", "אור אמת", '"מים דבר"', "חסד ברכה דלת"]
    print(run(DART + ["bin/otzaria_index_check.dart", "compare", db, cs_index, dart_index] + queries, cwd=DART_DIR).strip(),
          flush=True)
    if args.db:
        rc_index = os.path.join(work, "real-cs", "library")
        rd_index = os.path.join(work, "real-dart", "library")
        for d in (rc_index, rd_index):
            shutil.rmtree(os.path.dirname(d), ignore_errors=True)
        run(CS + ["otzaria-build", "--db", args.db, "--index", rc_index, "--max-books", str(args.max_books)])
        run(DART + ["bin/otzaria_index_check.dart", "build", args.db, rd_index, str(args.max_books)], cwd=DART_DIR)
        print(run(DART + ["bin/otzaria_index_check.dart", "compare", args.db, rc_index, rd_index,
                          "שבת", "משה רבינו", "אמר רבי", '"בראשית ברא"', "תורה מצוה"], cwd=DART_DIR).strip(), flush=True)

    # 3a. C# builds holding the lock; Otzaria's buildOrUpdateIndex waits, then keeps it
    index = os.path.join(work, "two-a", "library")
    shutil.rmtree(os.path.dirname(index), ignore_errors=True)
    signals = os.path.join(work, "signals-a")
    shutil.rmtree(signals, ignore_errors=True)
    os.makedirs(signals)
    cs = subprocess.Popen(CS + ["otzaria-build", "--db", db, "--index", index, "--signals", signals], cwd=ROOT,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8")
    wait_file(os.path.join(signals, "locked"), cs, "C# taking the lock")
    dart = subprocess.Popen(DART + ["bin/otzaria_index_check.dart", "ensure", db, index], cwd=DART_DIR,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8")
    lines = []
    start = time.time()
    while True:
        line = dart.stdout.readline()
        if not line:
            fail("Otzaria ended without waiting:\n" + "".join(lines))
        lines.append(line)
        if "waiting: Kitvei HaKodesh is updating the index" in line:
            break
        if time.time() - start > 180:
            fail("Otzaria never reported waiting")
    time.sleep(1)
    if dart.poll() is not None:
        fail("Otzaria finished while C# held the folder")
    open(os.path.join(signals, "go"), "w").close()
    cs_out = cs.communicate(timeout=600)[0]
    if cs.returncode != 0 or "built" not in cs_out.split():
        fail("C# build: " + cs_out)
    rest = dart.communicate(timeout=600)[0]
    lines.append(rest)
    out = "".join(lines)
    if dart.returncode != 0 or "ensured" not in out:
        fail("Otzaria: " + out)
    if any(l.startswith("progress: indexing") and "/0 " not in l and " 0/0" not in l for l in out.splitlines()):
        fail("Otzaria rebuilt the C# build:\n" + out)
    print("two processes: Otzaria waited for Kitvei HaKodesh's build and kept it", flush=True)

    # 3b. a Dart process builds holding the lock; C#'s BuildIfNeeded waits, then keeps it
    index = os.path.join(work, "two-b", "library")
    shutil.rmtree(os.path.dirname(index), ignore_errors=True)
    signals = os.path.join(work, "signals-b")
    shutil.rmtree(signals, ignore_errors=True)
    os.makedirs(signals)
    native = os.environ.get("SEFORIM_SEARCH_NATIVE", "")
    child = subprocess.Popen(DART + ["test/support/index_build_child.dart", native, db, index, signals], cwd=DART_DIR,
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8")
    wait_file(os.path.join(signals, "locked"), child, "Dart taking the lock")
    cs = subprocess.Popen(CS + ["otzaria-build", "--db", db, "--index", index], cwd=ROOT,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8")
    start = time.time()
    seen = ""
    while "progress: waiting" not in seen:
        line = cs.stdout.readline()
        if not line:
            fail("C# ended without waiting:\n" + seen)
        seen += line
        if time.time() - start > 180:
            fail("C# never reported waiting")
    time.sleep(1)
    if cs.poll() is not None:
        fail("C# finished while Otzaria held the folder")
    open(os.path.join(signals, "go"), "w").close()
    if child.wait(timeout=600) != 0:
        fail("the Dart build child failed: " + child.stdout.read())
    seen += cs.communicate(timeout=600)[0]
    if cs.returncode != 0 or "kept" not in seen.split():
        fail("C# did not keep Otzaria's build:\n" + seen)
    print("two processes: Kitvei HaKodesh waited for Otzaria's build and kept it", flush=True)
    print("ALL PASSED", flush=True)


if __name__ == "__main__":
    main()
