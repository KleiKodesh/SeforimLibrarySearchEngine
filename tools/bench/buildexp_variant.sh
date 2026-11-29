#!/usr/bin/env bash
# One build-experiment variant (buildexp workflow, TESTING ONLY): full-DB positions build with
# one or more test-only switches, then a short search timing on the index it made.
# usage: buildexp_variant.sh <variant> <demo exe> <seforim.db> <index dir> <log dir>
# variant: base | a | b200k | b1m | bend | c | d | e8 | alloff | ab1m | parts joined with +
# Writes <log dir>/build-<variant>.log and <log dir>/search-<variant>/ (search_report.py);
# prints the build log live and the search report (non-ASCII replaced) at the end.
set -u +e +o pipefail
v=$1 demo=$2 db=$3 ix=$4 logs=$5
here=$(cd "$(dirname "$0")" && pwd)
case $v in
  alloff) parts="a bend c d e8" ;;
  ab1m) parts="a b1m" ;;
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
    *) echo "unknown variant part $p"; exit 2 ;;
  esac
done
rm -rf "$ix"; mkdir -p "$(dirname "$ix")" "$logs"
log=$logs/build-$v.log
echo "== variant $v: env ${envs[*]:-} args ${args[*]:-} $(date +%T)" | tee "$log"
t0=$SECONDS
env "${envs[@]}" "$demo" build --db "$db" --index "$ix" "${args[@]}" 2>&1 | sed -u 's/[^ -~]/?/g' | tee -a "$log"
rc=${PIPESTATUS[0]}
echo "EXIT $rc wall $(( SECONDS - t0 )) s" | tee -a "$log"
du -sm "$ix" 2>/dev/null | tee -a "$log"
if [ "$rc" = 0 ]; then
  # search timing: the search side reads the index only (no experiment env needed, set anyway)
  out=$logs/search-$v
  env "${envs[@]}" python -I -X utf8 "$here/../report/search_report.py" "$demo" "$ix" "$here/buildexp-queries.txt" "$out" --db "$db" --runs 3 2>&1 | sed 's/[^ -~]/?/g' | tail -n 5
  echo "== search report $v"; sed 's/[^ -~]/?/g' "$out/search-report.md" 2>/dev/null | grep '^|' | tee -a "$log"
fi
rm -rf "$ix"
