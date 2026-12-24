"""Loads a published native library on its own OS and CPU and runs one small search through
its C ABI (issue #55 item 177, the maintainer's decision: each published library is loaded
once before a release, on GitHub-hosted runners of its platform).

usage: python -I dev/release/load_check.py <library file>

Checks: the library loads, its ABI version is this commit's SE_ABI_VERSION, and a fresh index
(two lines) answers a word with the line that holds it. Exit 0 when all pass.
"""
import ctypes as C
import json
import re
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def expected_abi():
    text = (ROOT / "engine" / "src" / "ffi.rs").read_text(encoding="utf-8")
    return int(re.search(r"pub const SE_ABI_VERSION: u32 = (\d+);", text).group(1))


def main(path):
    lib = C.CDLL(str(Path(path).resolve()))
    lib.se_version.restype = C.c_char_p
    lib.se_abi_version.restype = C.c_uint32
    lib.se_last_error.restype = C.c_char_p
    lib.se_index_create.restype = C.c_void_p
    lib.se_index_create.argtypes = [C.c_char_p, C.c_size_t, C.c_char_p, C.c_size_t]
    lib.se_index_close.argtypes = [C.c_void_p]
    lib.se_writer_open.restype = C.c_void_p
    lib.se_writer_open.argtypes = [C.c_void_p, C.c_size_t, C.c_size_t]
    lib.se_writer_add.restype = C.c_int32
    lib.se_writer_add.argtypes = [C.c_void_p, C.c_uint64, C.c_uint64, C.c_uint64, C.c_char_p, C.c_size_t]
    lib.se_writer_commit.restype = C.c_int32
    lib.se_writer_commit.argtypes = [C.c_void_p, C.c_char_p, C.c_size_t]
    lib.se_writer_close.argtypes = [C.c_void_p]
    lib.se_search.restype = C.c_void_p
    lib.se_search.argtypes = [C.c_void_p, C.c_char_p, C.c_size_t]
    lib.se_search_hit_count.restype = C.c_uint64
    lib.se_search_hit_count.argtypes = [C.c_void_p]
    lib.se_search_copy_hits.restype = C.c_uint64
    lib.se_search_copy_hits.argtypes = [C.c_void_p, C.c_uint64, C.c_uint64, C.POINTER(C.c_uint64)]
    lib.se_search_close.argtypes = [C.c_void_p]

    def fail(what):
        sys.exit(f"{path}: {what}: {lib.se_last_error().decode('utf-8', 'replace')}")

    version, abi, want = lib.se_version().decode(), lib.se_abi_version(), expected_abi()
    print(f"{path}: version {version}, ABI {abi}")
    if abi != want:
        sys.exit(f"{path}: ABI {abi}, this commit's is {want}")
    spec = {"schema": {
        "fields": [
            {"name": "line_id", "type": "u64", "indexed": True, "fast": True},
            {"name": "position", "type": "u64", "fast": True},
            {"name": "book_id", "type": "u64", "fast": True},
            {"name": "text", "type": "text", "indexed": True, "positions": True, "tokenizer": "hebrew"},
        ],
        "roles": {"key": "line_id", "sort": "position", "group": "book_id", "text": "text"},
    }}
    with tempfile.TemporaryDirectory() as tmp:
        d = str(Path(tmp) / "index").encode()
        o = json.dumps(spec).encode()
        index = lib.se_index_create(d, len(d), o, len(o))
        if not index:
            fail("se_index_create")
        try:
            writer = lib.se_writer_open(index, 30_000_000, 1)
            if not writer:
                fail("se_writer_open")
            for line_id, text in [(1, "בראשית ברא"), (2, "והארץ היתה תהו")]:
                t = text.encode()
                if lib.se_writer_add(writer, line_id, line_id, 1, t, len(t)) != 0:
                    fail("se_writer_add")
            if lib.se_writer_commit(writer, None, 0) != 0:
                fail("se_writer_commit")
            lib.se_writer_close(writer)
            q = json.dumps({"terms": [{"text": "והארץ"}]}, ensure_ascii=False).encode()
            search = lib.se_search(index, q, len(q))
            if not search:
                fail("se_search")
            try:
                n = lib.se_search_hit_count(search)
                hits = (C.c_uint64 * (3 * max(n, 1)))()
                lib.se_search_copy_hits(search, 0, n, hits)
                ids = [hits[3 * i + 1] for i in range(n)]  # (position, line_id, book_id) per hit
            finally:
                lib.se_search_close(search)
        finally:
            lib.se_index_close(index)
    print(f"{path}: search answered lines {ids}")
    if ids != [2]:
        sys.exit(f"{path}: expected line [2], got {ids}")
    print(f"{path}: OK")


if __name__ == "__main__":
    main(sys.argv[1])
