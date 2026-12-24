#!/usr/bin/env bash
# One build A/B variant (buildexp / memexp / memprof workflows, TESTING ONLY): full-DB positions
# build with the engine defaults or another commit interval, then a short search timing on the index it made.
# usage: index_build_variant.sh <variant> <demo exe> <seforim.db> <index dir> <log dir>
# variant: base (the engine's defaults: the disjoint full build) | lpcN (--lines-per-commit N,
#   0 = one commit at the end) | parts joined with + (e.g. base+lpc1000000)
# Writes <log dir>/build-<variant>.log and <log dir>/search-<variant>/ (search_report.py);
# prints the build log live and the search report (non-ASCII replaced) at the end.
# Optional env (memprof workflow): BUILD_WRAP = a command prefix for the build (e.g. the memory
# sampler); BUILD_ONLY=1 = no search timing and no hit dump.
set -u +e +o pipefail
v=$1 demo=$2 db=$3 ix=$4 logs=$5
here=$(cd "$(dirname "$0")" && pwd)
expand() {
  case $1 in
    *) echo "$1" ;;
  esac
}
parts=$(for p in ${v//+/ }; do expand "$p"; done)
# envs: build and search; benvs: build only (RAM experiments: the search reads the index as usual)
envs=() benvs=() args=()
for p in $parts; do
  case $p in
    base) ;;
    lpc*) n=${p#lpc}; args+=(--lines-per-commit "$n") ;;
    *) echo "unknown variant part $p"; exit 2 ;;
  esac
done
rm -rf "$ix"; mkdir -p "$(dirname "$ix")" "$logs"
log=$logs/build-$v.log
echo "== variant $v: env ${envs[*]:-} build env ${benvs[*]:-} args ${args[*]:-} $(date +%T)" | tee "$log"
t0=$SECONDS
env "${envs[@]}" "${benvs[@]}" ${BUILD_WRAP:-} "$demo" build --db "$db" --index "$ix" "${args[@]}" 2>&1 | sed -u 's/[^ -~]/?/g' | tee -a "$log"
rc=${PIPESTATUS[0]}
echo "EXIT $rc wall $(( SECONDS - t0 )) s" | tee -a "$log"
du -sm "$ix" 2>/dev/null | tee -a "$log"
if [ "$rc" = 0 ] && [ "${BUILD_ONLY:-0}" != 1 ]; then
  # search timing: the search side reads the index only (no experiment env needed, set anyway)
  out=$logs/search-$v
  env "${envs[@]}" python -I -X utf8 "$here/search_report.py" "$demo" "$ix" "$here/index-build-variant-queries.txt" "$out" --db "$db" --runs 3 2>&1 | sed 's/[^ -~]/?/g' | tail -n 5
  echo "== search report $v"; sed 's/[^ -~]/?/g' "$out/search-report.md" 2>/dev/null | grep '^|' | tee -a "$log"
  # hit-set parity: every hit (line, book, window, marks) of the buildexp queries and the
  # parity diff10 set (first 200k hits each), in result order; the summary compares each hash with base's
  pd=$logs/parity-$v; rm -rf "$pd"; mkdir -p "$pd"
  cat "$here/index-build-variant-queries.txt" "$here/../ftslib-parity/queries-diff10.txt" > "$pd/queries.txt"
  "$demo" dump --db "$db" --index "$ix" --queries "$pd/queries.txt" --out "$pd/out" --max-hits 200000 2>&1     | sed 's/[^ -~]/?/g' | sed -E 's/"[^"]*"/q/' | tee -a "$log"
  for f in $(ls "$pd/out" | sort -n); do
    echo "PARITY $f $(wc -l < "$pd/out/$f") $(md5sum < "$pd/out/$f" | cut -c1-32)"
  done | tee -a "$log"
  rm -rf "$pd/out"
fi
rm -rf "$ix"
# the build's own exit code: a crashed build fails the caller (issue #55 item 183)
exit "$rc"
