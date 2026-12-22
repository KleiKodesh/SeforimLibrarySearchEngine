"""rustfmt in CI as a ratchet: fails (exit 1) when a Rust file of this repository's own crates
(engine/src, dev/) changed since the base commit and is not rustfmt-clean now, but was clean (or
did not exist) at the base.
Files already unformatted at the base are listed, not failed: formatting them all at once would
rewrite most of the engine under everyone's open work, so each file is held clean from the
commit that formats it. The submodules (engine/tantivy, engine/SeforimSemanticSearch) are left out.

    python -I -X utf8 dev/release/fmt_ratchet.py <base commit>

Runs rustfmt (edition 2021, the crates' edition, default config) on the files themselves; the
base's files come from `git archive` (its `#[path]` modules in the submodules: the checkout's).
"""
import os
import re
import subprocess
import sys
import tarfile
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
DIRS = ["engine/src", "dev"]


def git(*args, **kw):
    return subprocess.run(["git", *args], cwd=ROOT, check=True, capture_output=True, **kw).stdout


def rs_files(rev):
    out = git("ls-tree", "-r", "--name-only", rev, "--", *DIRS, text=True)
    return sorted(p for p in out.splitlines() if p.endswith(".rs"))


def unformatted(base_dir, files):
    """The files rustfmt would change (paths relative to base_dir)."""
    if not files:
        return set()
    bad = set()
    for i in range(0, len(files), 200):
        chunk = files[i:i + 200]
        r = subprocess.run(["rustfmt", "--check", "--edition", "2021", *chunk], cwd=base_dir,
                           capture_output=True, text=True, encoding="utf-8")
        if r.returncode not in (0, 1):
            sys.exit(f"rustfmt failed ({r.returncode}):\n{r.stderr}")
        for m in re.finditer(r"^Diff in (.+?)(?::\d+)?:$", r.stdout, re.M):
            p = os.path.relpath(m.group(1), base_dir).replace("\\", "/")
            bad.add(p)
    return bad


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    base = sys.argv[1]
    head_files = rs_files("HEAD")
    now = unformatted(ROOT, head_files)
    changed = sorted(set(git("diff", "--name-only", "--diff-filter=AMR", base, "HEAD", "--", *DIRS,
                             text=True).splitlines()) & set(head_files))
    base_files = set(rs_files(base))
    with tempfile.TemporaryDirectory() as tmp:
        archive = os.path.join(tmp, "base.tar")
        with open(archive, "wb") as f:
            f.write(git("archive", base, "--", *DIRS))
        tree = os.path.join(tmp, "base")
        with tarfile.open(archive) as t:
            t.extractall(tree, filter="data")
        # `#[path]` modules that live in the submodules (test support files): the checkout's copy
        for sub in ("engine/tantivy", "engine/SeforimSemanticSearch"):
            if os.path.isdir(os.path.join(ROOT, sub)):
                os.makedirs(os.path.dirname(os.path.join(tree, sub)), exist_ok=True)
                os.symlink(os.path.join(ROOT, sub), os.path.join(tree, sub), target_is_directory=True)
        before = unformatted(tree, [p for p in changed if p in base_files])
    worse = [p for p in changed if p in now and (p not in base_files or p not in before)]
    print(f"rustfmt: {len(head_files)} files, {len(head_files) - len(now)} clean, {len(now)} not yet "
          f"formatted; {len(changed)} changed since {base[:12]}")
    if worse:
        print("Not rustfmt-clean, but clean (or new) at the base: run rustfmt --edition 2021 on")
        for p in worse:
            print("  " + p)
        sys.exit(1)
    print("rustfmt ratchet: ok")


if __name__ == "__main__":
    main()
