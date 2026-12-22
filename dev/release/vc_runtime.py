"""Copies the Visual C++ runtime DLLs the Windows library imports (ENGINE-REFERENCE.md,
"Windows runtime") from the build machine's Visual Studio into a folder, for a host to ship
beside seforim_search_native.dll (Microsoft's app-local deployment), so the app needs no
installed redistributable on Windows 10 and later (Windows 7 / 8.1 also need the Universal CRT,
a Windows update the DLLs depend on).

    python -I -X utf8 dev/release/vc_runtime.py --arch x64 --out DIR

Source: the Visual Studio that built the library (vswhere -latest), its default redist
folder VC/Redist/MSVC/<Microsoft.VCRedistVersion.default.txt>/<arch>/ (Microsoft.VC14x.CRT
and Microsoft.VC14x.OpenMP): the runtime of the toolset that compiled the library, never older.
Fails when a file is missing or built for another machine type. Writes DIR/vc-runtime.sha256
("<sha256>  <file>" per DLL), which hosts check before they ship the DLLs.
"""
import argparse
import glob
import hashlib
import os
import shutil
import struct
import subprocess
import sys

# The four the library imports since semantic search (windows_imports.py REDIST); always all
# four, so a host's shipped set does not change with each engine commit.
CRT = ("vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll")
OPENMP = ("vcomp140.dll",)
MACHINE = {"x64": 0x8664, "arm64": 0xAA64}


def machine(path):
    with open(path, "rb") as f:
        data = f.read(4096)
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe:pe + 4] != b"PE\0\0":
        raise SystemExit(f"{path}: not a PE file")
    return struct.unpack_from("<H", data, pe + 4)[0]


def visual_studio():
    vswhere = os.path.join(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)"),
                           r"Microsoft Visual Studio\Installer\vswhere.exe")
    out = subprocess.run([vswhere, "-latest", "-products", "*", "-requires",
                          "Microsoft.VisualStudio.Component.VC.Tools.x86.x64", "-property", "installationPath"],
                         capture_output=True, text=True, check=True).stdout.strip().splitlines()
    if not out:
        raise SystemExit("vswhere found no Visual Studio with the C++ tools")
    return out[0]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--arch", required=True, choices=sorted(MACHINE))
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    vs = visual_studio()
    with open(os.path.join(vs, r"VC\Auxiliary\Build\Microsoft.VCRedistVersion.default.txt")) as f:
        version = f.read().strip()
    base = os.path.join(vs, r"VC\Redist\MSVC", version, args.arch)
    os.makedirs(args.out, exist_ok=True)
    sums = []
    for folder, names in (("CRT", CRT), ("OpenMP", OPENMP)):
        dirs = [d for d in glob.glob(os.path.join(base, f"Microsoft.VC*.{folder}")) if os.path.isdir(d)]
        if len(dirs) != 1:
            raise SystemExit(f"{base}: expected one Microsoft.VC*.{folder} folder, found {dirs}")
        for name in names:
            src = os.path.join(dirs[0], name)
            if not os.path.isfile(src):
                raise SystemExit(f"{src}: missing")
            if machine(src) != MACHINE[args.arch]:
                raise SystemExit(f"{src}: machine {machine(src):#x}, expected {args.arch}")
            dst = os.path.join(args.out, name)
            shutil.copyfile(src, dst)
            with open(dst, "rb") as f:
                sums.append(f"{hashlib.sha256(f.read()).hexdigest()}  {name}\n")
            print(f"{name:22} {os.path.getsize(dst):>9} bytes  from {dirs[0]}")
    with open(os.path.join(args.out, "vc-runtime.sha256"), "w", newline="\n") as f:
        f.writelines(sums)
    print("".join(sums), end="")
    print(f"Visual C++ redistributable {version} ({args.arch})")


if __name__ == "__main__":
    sys.exit(main())
