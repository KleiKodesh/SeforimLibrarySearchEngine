#!/usr/bin/env bash
# Downloads SeforimSemanticSearch's prebuilt static FAISS for a Rust target into
# .faiss/faiss-<target>/ (gitignored); the engine's semantic search (SeforimSemanticSearch) links it:
#   OTZARIA_FAISS_DIR=$(dev/faiss-prebuilt/fetch_prebuilt.sh [<target>]) cargo build ...
# The release is the one for the submodule's own build_faiss.sh as committed (tag
# faiss-<FAISS tag>-<first 12 hex of the script's SHA-256>); the archive is checked against
# the hash pinned in dev/faiss-prebuilt/SHA256SUMS (a new release tag: update that file from the
# release's SHA256SUMS). Default target: the host's. Needs git, curl, tar, and zstd (else
# Python's zstandard). Prints the prefix.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
target="${1:-$(rustc -vV | sed -n 's/^host: //p')}"
sub="$root/engine/SeforimSemanticSearch"
[ -e "$sub/.git" ] || { echo "submodule engine/SeforimSemanticSearch not checked out" >&2; exit 1; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
# The committed blob, not the checkout: a CRLF checkout (Windows autocrlf) would change the hash.
script="$work/build_faiss.sh"
git -C "$sub" show HEAD:crates/engine/tools/faiss/build_faiss.sh > "$script"
sha() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }
faiss_tag="$(sed -n 's/^FAISS_TAG="\{0,1\}\([^"]*\)"\{0,1\}$/\1/p' "$script" | head -1)"
[ -n "$faiss_tag" ] || { echo "no FAISS_TAG in $script" >&2; exit 1; }
tag="faiss-$faiss_tag-$(sha "$script" | cut -c1-12)"
dest="$root/.faiss"
prefix="$dest/faiss-$target"
if [ -f "$prefix/TARGET" ] && [ "$(cat "$prefix/.release" 2>/dev/null)" = "$tag" ]; then
  echo "$prefix"; exit 0
fi
mkdir -p "$dest"
base="https://github.com/Otzaria/SeforimSemanticSearch/releases/download/$tag"
curl -fsSL --retry 3 -o "$work/faiss-$target.tar.zst" "$base/faiss-$target.tar.zst"
want="$(grep " $tag/faiss-$target.tar.zst\$" "$root/dev/faiss-prebuilt/SHA256SUMS" | cut -d' ' -f1)"
[ -n "$want" ] || { echo "no pinned hash for $tag/faiss-$target.tar.zst in dev/faiss-prebuilt/SHA256SUMS" >&2; exit 1; }
got="$(sha "$work/faiss-$target.tar.zst" | cut -d' ' -f1)"
[ "$got" = "$want" ] || { echo "faiss-$target.tar.zst: SHA-256 $got, pinned $want" >&2; exit 1; }
rm -rf "$prefix"
if command -v zstd >/dev/null; then
  zstd -dc "$work/faiss-$target.tar.zst" | tar -xf - -C "$dest"
else  # no zstd tool (some runner images): Python's zstandard package
  py="$(command -v python3 || command -v python)"
  "$py" -m pip install --quiet zstandard >&2
  "$py" -I -c 'import sys, tarfile, zstandard
with open(sys.argv[1], "rb") as f:
    tarfile.open(fileobj=zstandard.ZstdDecompressor().stream_reader(f), mode="r|").extractall(sys.argv[2])' "$work/faiss-$target.tar.zst" "$dest"
fi
echo "$tag" > "$prefix/.release"
echo "$prefix"
