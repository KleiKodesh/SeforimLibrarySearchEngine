#!/usr/bin/env bash
# One build-experiment variant (buildexp workflow, TESTING ONLY): full-DB positions build with
# one or more test-only switches, then a short search timing on the index it made.
# usage: buildexp_variant.sh <variant> <demo exe> <seforim.db> <index dir> <log dir>
# variant: base | a | b200k | b1m | bend | c | d | e8 | alloff | ab1m | a1 | dmerge | nob
#   | disjoint (a1 + b1m + dmerge) | disjoint-nob (+ nob) | disjoint-nod (a1 + b1m) | disjoint-a (+ a)
#   | parts joined with +
# Writes <log dir>/build-<variant>.log and <log dir>/search-<variant>/ (search_report.py);
# prints the build log live and the search report (non-ASCII replaced) at the end.
# Optional env (memprof workflow): BUILD_WRAP = a command prefix for the build (e.g. the memory
# sampler); BUILD_ONLY=1 = no search timing and no hit dump.
set -u +e +o pipefail
v=$1 demo=$2 db=$3 ix=$4 logs=$5
here=$(cd "$(dirname "$0")" && pwd)
case $v in
  alloff) parts="a bend c d e8" ;;
  ab1m) parts="a b1m" ;;
  disjoint) parts="a1 b1m dmerge" ;;
  disjoint-nob) parts="a1 b1m dmerge nob" ;;
  disjoint-nod) parts="a1 b1m" ;;
  disjoint-a) parts="a1 b1m dmerge a" ;;
  *) parts=${v//+/ } ;;
esac
envs=() args=()
for p in $parts; do
  case $p in
    base) ;;
    a) envs+=(SEFORIM_EXP_NORMAL_PRIORITY=1) ;;
    b200k) args+=(--lines-per-commit 200000) ;;
    b1m) args+=(--lines-per-commit 1000000) ;;
    bend) args+=(--lines-per-commit 0) ;;
    c) envs+=(SEFORIM_EXP_PAR_PREP=1) ;;
    d) envs+=(SEFORIM_EXP_NO_SORT=1) ;;
    e8) envs+=(SEFORIM_EXP_MERGE_SEGMENTS=8) ;;
    a1) envs+=(SEFORIM_EXP_ONE_THREAD=1) ;;
    dmerge) envs+=(SEFORIM_EXP_MERGE_AS_YOU_GO=1) ;;
    nob) envs+=(SEFORIM_EXP_NO_IDENTITY_SHORTCUT=1) ;;
    *) echo "unknown variant part $p"; exit 2 ;;
  esac
done
rm -rf "$ix"; mkdir -p "$(dirname "$ix")" "$logs"
log=$logs/build-$v.log
echo "== variant $v: env ${envs[*]:-} args ${args[*]:-} $(date +%T)" | tee "$log"
t0=$SECONDS
env "${envs[@]}" ${BUILD_WRAP:-} "$demo" build --db "$db" --index "$ix" "${args[@]}" 2>&1 | sed -u 's/[^ -~]/?/g' | tee -a "$log"
rc=${PIPESTATUS[0]}
echo "EXIT $rc wall $(( SECONDS - t0 )) s" | tee -a "$log"
du -sm "$ix" 2>/dev/null | tee -a "$log"
if [ "$rc" = 0 ] && [ "${BUILD_ONLY:-0}" != 1 ]; then
  # search timing: the search side reads the index only (no experiment env needed, set anyway)
  out=$logs/search-$v
  env "${envs[@]}" python -I -X utf8 "$here/../report/search_report.py" "$demo" "$ix" "$here/buildexp-queries.txt" "$out" --db "$db" --runs 3 2>&1 | sed 's/[^ -~]/?/g' | tail -n 5
  echo "== search report $v"; sed 's/[^ -~]/?/g' "$out/search-report.md" 2>/dev/null | grep '^|' | tee -a "$log"
  # hit-set parity: every hit (line, book, window, marks) of the buildexp queries and the
  # parity diff10 set (first 200k hits each), in result order; the summary compares each hash with base's
  pd=$logs/parity-$v; rm -rf "$pd"; mkdir -p "$pd"
  cat "$here/buildexp-queries.txt" "$here/../parity/queries-diff10.txt" > "$pd/queries.txt"
  "$demo" dump --db "$db" --index "$ix" --queries "$pd/queries.txt" --out "$pd/out" --max-hits 200000 2>&1     | sed 's/[^ -~]/?/g' | sed -E 's/"[^"]*"/q/' | tee -a "$log"
  for f in $(ls "$pd/out" | sort -n); do
    echo "PARITY $f $(wc -l < "$pd/out/$f") $(md5sum < "$pd/out/$f" | cut -c1-32)"
  done | tee -a "$log"
  rm -rf "$pd/out"
fi
rm -rf "$ix"
