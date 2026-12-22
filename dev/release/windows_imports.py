"""Lists the DLLs a Windows build of seforim_search_native imports and fails (exit 1)
when one is neither a Windows system DLL nor part of the Visual C++ redistributable, the
only runtime a host has to provide (ENGINE-REFERENCE.md, "Windows runtime").

    python -I -X utf8 dev/release/windows_imports.py target/release/seforim_search_native.dll [--shipped DIR]

With --shipped DIR (the folder a host ships beside the library, filled by vc_runtime.py), every
redistributable import must also be in DIR, built for the library's machine type: the host then
needs no installed redistributable on Windows 10 and later.

Reads the PE import and delay-load import tables itself (no dumpbin), so it runs on
any OS. A new dependency (a DLL a crate or a static library starts to name) fails
here with its name, instead of as DllNotFoundException in the host.
"""
import os
import re
import struct
import sys

# Windows itself (API sets and system DLLs; Rust std and its crates import these).
SYSTEM = re.compile(
    r"^(api-ms-win-.*|kernel32|kernelbase|ntdll|user32|advapi32|bcrypt|bcryptprimitives"
    r"|ws2_32|ole32|oleaut32|shell32|shlwapi|secur32|crypt32|ncrypt|userenv|psapi|dbghelp"
    r"|iphlpapi|synchronization|powrprof|winmm|version)\.dll$",
    re.IGNORECASE,
)
# The Visual C++ 2015-2022 redistributable: the C runtime Rust links (/MD), the C++
# runtime and the OpenMP runtime the static FAISS names (/openmp: VCOMP140.DLL).
REDIST = re.compile(r"^(vcruntime140|vcruntime140_1|msvcp140|msvcp140_1|msvcp140_2|vcomp140)\.dll$", re.IGNORECASE)


def imports(path):
    with open(path, "rb") as f:
        data = f.read()
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe:pe + 4] != b"PE\0\0":
        raise SystemExit(f"{path}: not a PE file")
    n_sections, = struct.unpack_from("<H", data, pe + 6)
    opt_size, = struct.unpack_from("<H", data, pe + 20)
    opt = pe + 24
    magic, = struct.unpack_from("<H", data, opt)
    dirs = opt + (112 if magic == 0x20B else 96)  # PE32+ / PE32
    sections = []
    for i in range(n_sections):
        s = opt + opt_size + 40 * i
        vsize, va, raw_size, raw = struct.unpack_from("<IIII", data, s + 8)
        sections.append((va, max(vsize, raw_size), raw))

    def off(rva):
        for va, size, raw in sections:
            if va <= rva < va + size:
                return rva - va + raw
        raise SystemExit(f"{path}: RVA {rva:#x} in no section")

    def name_at(rva):
        o = off(rva)
        return data[o:data.index(b"\0", o)].decode("ascii")

    names = []
    # 1 = import table (20-byte descriptors, name RVA at +12); 13 = delay-load (32-byte, name at +4)
    for index, size, name_field in ((1, 20, 12), (13, 32, 4)):
        rva, _ = struct.unpack_from("<II", data, dirs + 8 * index)
        if not rva:
            continue
        o = off(rva)
        while any(data[o:o + size]):
            names.append(name_at(struct.unpack_from("<I", data, o + name_field)[0]))
            o += size
    return names


def machine(path):
    with open(path, "rb") as f:
        data = f.read(4096)
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    return struct.unpack_from("<H", data, pe + 4)[0]


def main():
    args = sys.argv[1:]
    shipped = None
    if len(args) == 3 and args[1] == "--shipped":
        shipped = {f.lower(): os.path.join(args[2], f) for f in os.listdir(args[2])}
        args = args[:1]
    if len(args) != 1:
        raise SystemExit(__doc__)
    names = sorted(set(imports(args[0])), key=str.lower)
    bad = []
    unshipped = []
    for n in names:
        kind = "Windows" if SYSTEM.match(n) else "VC++ redistributable" if REDIST.match(n) else None
        print(f"{n:45} {kind or 'not listed'}")
        if kind is None:
            bad.append(n)
        elif shipped is not None and REDIST.match(n):
            path = shipped.get(n.lower())
            if path is None or machine(path) != machine(args[0]):
                unshipped.append(n)
    if unshipped:
        print(f"{args[0]} imports redistributable DLLs not shipped (same machine type) in {sys.argv[3]}: "
              f"{', '.join(unshipped)}. Add them to dev/release/vc_runtime.py.")
    if bad:
        print(f"{args[0]} imports DLLs outside the lists above: {', '.join(bad)}. A DLL every Windows "
              "has: add it to SYSTEM. Anything else: link it statically, or ship it beside the library and "
              "document it (ENGINE-REFERENCE.md).")
    if bad or unshipped:
        sys.exit(1)


if __name__ == "__main__":
    main()
