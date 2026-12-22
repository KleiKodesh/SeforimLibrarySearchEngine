"""Fails (exit 1) when a built seforim_search_native library lacks the semantic
search: the se_sss_* C ABI (engine/src/ffi.rs) or the statically linked FAISS
(a FAISS class name, IndexIVFAdditiveQuantizer, from its RTTI / symbols). Prints the size.

    python -I -X utf8 dev/release/semantic_included.py out/seforim_search_native-<target>.<ext>

Reads the file's bytes (export tables and RTTI names are plain strings in ELF,
Mach-O and PE), so it runs on any OS and for any target.
"""
import os
import sys

NEEDED = {
    "semantic C ABI (se_sss_search)": b"se_sss_search",
    "FAISS (its IndexIVFAdditiveQuantizer class)": b"IndexIVFAdditiveQuantizer",
}


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    path = sys.argv[1]
    with open(path, "rb") as f:
        data = f.read()
    missing = [what for what, needle in NEEDED.items() if needle not in data]
    print(f"{os.path.basename(path)}: {len(data) / 1048576:.1f} MiB")
    if missing:
        sys.exit(f"{path}: semantic search not compiled in, missing " + ", ".join(missing))
    print("semantic search included: " + ", ".join(NEEDED))


if __name__ == "__main__":
    main()
