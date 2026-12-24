"""Which published seforim.db files lack a column the apps read (issue #55, maintainer's request:
does any seforim.db with db_schema_version >= 8 lack book.contentHash?).

usage: python -I -X utf8 dev/release/seforim_db_columns.py <work dir> [--min-tag-version N]

For every Otzaria/SeforimLibrary library release (tag v<N>-<stamp>, N >= --min-tag-version,
default 0), every seforim database asset (a .db.zst, or one split by a .manifest.json) is
downloaded, unpacked, read (schema_meta's db_schema_version, PRAGMA table_info(book)) and
deleted. Prints one DB line per file and a summary; GH_TOKEN, when set, is used for the API.
"""
import json
import os
import re
import shutil
import sqlite3
import sys
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "full-library-runs"))
from find_or_download_seforim_db import download, unzstd  # noqa: E402

API = "https://api.github.com/repos/Otzaria/SeforimLibrary/releases?per_page=100&page={}"


def get_json(url):
    r = urllib.request.Request(url, headers={"Accept": "application/vnd.github+json", "User-Agent": "seforim-check"})
    if os.environ.get("GH_TOKEN"):
        r.add_header("Authorization", "Bearer " + os.environ["GH_TOKEN"])
    with urllib.request.urlopen(r, timeout=60) as f:
        return json.load(f)


def releases():
    page = 1
    while True:
        batch = get_json(API.format(page))
        if not batch:
            return
        yield from batch
        page += 1


def read(db):
    c = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    try:
        try:
            v = c.execute("SELECT value FROM schema_meta WHERE key = 'db_schema_version'").fetchone()
            version = v[0] if v else None
        except sqlite3.Error as e:
            version = f"no schema_meta ({e})"
        cols = [r[1] for r in c.execute("PRAGMA table_info(book)")]
        return version, cols
    finally:
        c.close()


def main(argv):
    work = Path(argv[0])
    work.mkdir(parents=True, exist_ok=True)
    min_v = int(argv[argv.index("--min-tag-version") + 1]) if "--min-tag-version" in argv else 0
    rows, failed = [], []
    for rel in releases():
        m = re.fullmatch(r"v(\d+)-\d+", rel["tag_name"])
        if not m or int(m.group(1)) < min_v:
            continue
        assets = {a["name"]: a for a in rel["assets"]}
        dbs = sorted({n.removesuffix(".manifest.json") for n in assets
                      if re.fullmatch(r"seforim[^/]*\.db\.zst(\.manifest\.json)?", n)})
        print(f"RELEASE {rel['tag_name']}: {' '.join(dbs) or 'no database asset'}", flush=True)
        for name in dbs:
            arc, db = work / name, work / "check.db"
            parts = []
            try:
                if name in assets:
                    a = assets[name]
                    download(a["browser_download_url"], arc, a["size"], (a.get("digest") or "").removeprefix("sha256:") or None)
                else:
                    man = get_json(assets[name + ".manifest.json"]["browser_download_url"])
                    for p in man["parts"]:
                        pp = work / p["name"]
                        download(assets[p["name"]]["browser_download_url"], pp, p["size"], p.get("sha256"))
                        parts.append(pp)
                    with open(arc, "wb") as o:
                        for pp in parts:
                            with open(pp, "rb") as i:
                                shutil.copyfileobj(i, o, 1 << 22)
                            pp.unlink()
                unzstd(arc, db)
                arc.unlink()
                version, cols = read(db)
                has = "contentHash" in cols
                rows.append((rel["tag_name"], name, version, has))
                print(f"DB {rel['tag_name']} {name} db_schema_version={version} contentHash={has} book_columns={','.join(cols)}", flush=True)
            except Exception as e:  # reported, the other files still checked
                failed.append(f"{rel['tag_name']} {name}: {e}")
                print(f"::error::{rel['tag_name']} {name}: {e}", flush=True)
            finally:
                for p in [arc, db, *parts]:
                    if p.exists():
                        p.unlink()
    print("\nSUMMARY (tag, asset, db_schema_version, has book.contentHash)")
    for r in rows:
        print("  " + " | ".join(str(x) for x in r))
    lacking = [r for r in rows if not r[3]]
    print(f"LACKING contentHash: {len(lacking)} of {len(rows)}: " + "; ".join(f"{r[0]} {r[1]} (v{r[2]})" for r in lacking))
    if failed:
        print("UNREAD: " + "; ".join(failed))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
