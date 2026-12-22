"""Fails (exit 1) when a built seforim_search_native library lacks the semantic
search: the se_sss_* C ABI (engine/src/ffi.rs) or the statically linked FAISS
(a FAISS class name, IndexIVFAdditiveQuantizer, from its RTTI / symbols). Prints the size.

    python -I -X utf8 dev/release/semantic_included.py out/seforim_search_native-<target>.<ext> [--no-faiss]

--no-faiss: a build without the engine's `faiss` feature (release.yml mobile_faiss=false): the
semantic C ABI must be there and FAISS must not.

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
    args = sys.argv[1:]
    no_faiss = "--no-faiss" in args
    args = [a for a in args if a != "--no-faiss"]
    if len(args) != 1:
        sys.exit(__doc__)
    path = args[0]
    with open(path, "rb") as f:
        data = f.read()
    needed = {k: v for k, v in NEEDED.items() if not (no_faiss and k.startswith("FAISS"))}
    missing = [what for what, needle in needed.items() if needle not in data]
    print(f"{os.path.basename(path)}: {len(data) / 1048576:.1f} MiB")
    if missing:
        sys.exit(f"{path}: semantic search not compiled in, missing " + ", ".join(missing))
    if no_faiss:
        faiss = next(v for k, v in NEEDED.items() if k.startswith("FAISS"))
        if faiss in data:
            sys.exit(f"{path}: built without FAISS, but FAISS is linked")
        print("semantic search included without FAISS (exact scan): " + ", ".join(needed))
        return
    print("semantic search included: " + ", ".join(needed))


if __name__ == "__main__":
    main()
