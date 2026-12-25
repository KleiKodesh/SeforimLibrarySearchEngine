#!/usr/bin/env bash
# One-command benchmark: ours (positions / no positions / keep marks) vs FtsLib vs
# Otzaria (otzaria_search_engine 7.6.2, e5b040a) on the full seforim.db. macOS, Linux, Windows (Git Bash).
# See dev/full-library-runs/README.md (section 5: agent runbook).
#
#   dev/full-library-runs/run-all.sh [--steps a,b,...] [--db PATH] [--out DIR] [--force] [--dry-run]
#
# Steps (in this order; default = STEPS in full-library.env):
#   detect         inventory: OS/arch, tools, submodules, DB, binaries, indexes, results; prints the plan
#   bootstrap      install missing prerequisites (brew on macOS, apt/dnf on Linux, winget on Windows)
#   db             find seforim.db or download it (find_or_download_seforim_db.py)
#   build-tools    FtsLibDump, native engine (cargo), C# demo, Otzaria driver; the first that does
#                  not build ends the run (the later steps all need them)
#   build-indexes  ours pos, nopos, keep_marks; FtsLib; Otzaria (sequential; INDEXES picks)
#   parity         FtsLib parity sets (FtsLibDump dump vs demo dump, compare.py)
#   speed          every engine on every speed set, median of RUNS after a warm-up, sequential
#   load           load mode (issue #31): LOAD_SEARCHERS concurrent searches on a COPY of the
#                  positions index while a writer commits small updates (search_report.py --load)
#   hitcount       Otzaria hit-count comparison (needs the Otzaria speed runs)
#   verify-xl      full-DB check of cross-line + sameSection against an independent recount
#                  (verify_cross_line_same_section.py; not in the default STEPS)
#   report         BENCHMARK-RESULTS.md + README/CLAUDE.md Specs blocks
# Resume-safe: a finished unit leaves $OUT_DIR/.done/<unit>; it is skipped next time
# unless --force (an index is also rebuilt when its recorded format changed).
set -u
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
cd "$ROOT"

source "$HERE/full-library.env"
[ -f "$HERE/full-library.local.env" ] && source "$HERE/full-library.local.env"

FORCE=0; DRY=0; ARG_STEPS=""; ARG_DB=""; ARG_OUT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --steps) ARG_STEPS="$2"; shift 2;;
    --db) ARG_DB="$2"; shift 2;;
    --out) ARG_OUT="$2"; shift 2;;
    --force) FORCE=1; shift;;
    --dry-run) DRY=1; shift;;
    -h|--help) sed -n '2,24p' "$0"; exit 0;;
    *) echo "unknown argument: $1"; exit 2;;
  esac
done
[ -n "$ARG_STEPS" ] && STEPS="$ARG_STEPS"
[ -n "$ARG_DB" ] && DB_PATH="$ARG_DB"
[ -n "$ARG_OUT" ] && OUT_DIR="$ARG_OUT"

# ---- platform ----
case "$(uname -s)" in
  Darwin) PLAT=mac; LIB=libseforim_search_native.dylib; EXE_SUF="";;
  Linux) PLAT=linux; LIB=libseforim_search_native.so; EXE_SUF="";;
  MINGW*|MSYS*|CYGWIN*) PLAT=windows; LIB=seforim_search_native.dll; EXE_SUF=".exe";;
  *) PLAT=unknown; LIB=libseforim_search_native.so; EXE_SUF="";;
esac
ARCH="$(uname -m)"
export PATH="$HOME/.cargo/bin:$HOME/.dotnet:$PATH"
[ "$PLAT" = windows ] && export MSYS_NO_PATHCONV=1
PY=python3
for c in python3 python; do "$c" -c "import sys" >/dev/null 2>&1 && { PY="$c"; break; }; done
# Windows python wants Windows paths; cygpath when present.
wp() { if [ "$PLAT" = windows ] && command -v cygpath >/dev/null; then cygpath -m "$1"; else echo "$1"; fi; }

OUT_DIR="${OUT_DIR/#\~/$HOME}"
RESULTS_DIR="${RESULTS_DIR:-$ROOT/dev/full-library-runs/results}"; RESULTS_DIR="${RESULTS_DIR/#\~/$HOME}"
LOGS="$OUT_DIR/logs"; DONE="$OUT_DIR/.done"
IDX_POS="${IDX_POS:-$OUT_DIR/indexes/ours-pos}"
IDX_NOPOS="${IDX_NOPOS:-$OUT_DIR/indexes/ours-nopos}"
IDX_MARKS="${IDX_MARKS:-$OUT_DIR/indexes/ours-marks}"
IDX_FTSLIB="${IDX_FTSLIB:-$OUT_DIR/indexes/ftslib}"
IDX_OTZARIA="${IDX_OTZARIA:-$OUT_DIR/indexes/otzaria}"
KITVEI_DIR="${KITVEI_DIR:-$ROOT/../KleiKodeshProject/KitveiHakodesh}"
# FtsLib baseline = KITVEI_REF (full-library.env: the last KitveiHakodesh commit on SQLite FTS5) with our
# named differences applied (the patch says which), so compare.py needs no rule for them. Always a
# worktree of our own under OUT_DIR: the KitveiHakodesh checkout itself is never changed.
FTS_PATCH="$ROOT/dev/ftslib-parity/ftslib-named-differences.patch"
if [ -n "${KITVEI_REF:-}" ] && [ -d "$KITVEI_DIR" ]; then
  kfail() { echo "KITVEI_REF: $1 failed (KitveiHakodesh at $KITVEI_REF)" >&2; exit 1; }
  # git gets native paths: MSYS path conversion is off on Windows (above)
  KHS_REPO="$(git -C "$(wp "$KITVEI_DIR")" rev-parse --show-toplevel 2>&1)" || kfail "finding the KitveiHakodesh git repo ($KITVEI_DIR: $KHS_REPO)"
  git -C "$KHS_REPO" cat-file -e "$KITVEI_REF^{commit}" 2>/dev/null || git -C "$KHS_REPO" fetch -q origin "$KITVEI_REF" || kfail "fetch"
  KITVEI_REF="$(git -C "$KHS_REPO" rev-parse "$KITVEI_REF^{commit}")" || kfail "resolving the commit"
  KHS_WT="$OUT_DIR/kitvei-fts5"
  if [ "$(git -C "$(wp "$KHS_WT")" rev-parse HEAD 2>/dev/null)" != "$KITVEI_REF" ]; then
    rm -rf "$KHS_WT" || kfail "removing the old worktree"; git -C "$KHS_REPO" worktree prune
    git -C "$KHS_REPO" worktree add -q --detach "$(wp "$KHS_WT")" "$KITVEI_REF" || kfail "worktree add"
  fi
  if ! git -C "$(wp "$KHS_WT")" apply -R --check "$(wp "$FTS_PATCH")" 2>/dev/null; then # not applied yet
    git -C "$(wp "$KHS_WT")" checkout -q -- . && git -C "$(wp "$KHS_WT")" apply "$(wp "$FTS_PATCH")" || kfail "applying $FTS_PATCH"
  fi
  KITVEI_DIR="$KHS_WT/KitveiHakodesh"
fi

NATIVE="$ROOT/target/release/$LIB"
DEMO="$ROOT/kitveihakodesh/demo/bin/Release/net10.0/SeforimSearch.Demo$EXE_SUF"
FTS="$ROOT/dev/ftslib-parity/FtsLibDump/bin/Release/net10.0/FtsLibDump$EXE_SUF"
OTZ="$HERE/../otzaria-reference-engine/target/release/otzaria-reference-engine$EXE_SUF"

FMT_OURS="$(grep -o 'IndexFormatVersion = "[a-z0-9]*"' kitveihakodesh/lib/SeforimDbReading/FullTextSearch/LineIndexAdapter.cs | cut -d'"' -f2)"
FMT_FTS="$(grep -o 'IndexFormatVersion = "[a-z0-9]*"' "$KITVEI_DIR/CSharpBackend/KitveiHakodesh.Core/SeforimDbFullTextSearch/SeforimDbFtsIndexer.cs" 2>/dev/null | cut -d'"' -f2)"
FMT_OTZ="otzaria-e5b040a"

has() { case ",$STEPS," in *",$1,"*) return 0;; esac; return 1; }
done_ok() { [ $FORCE = 0 ] && [ -f "$DONE/$1" ] && [ "$(cat "$DONE/$1")" = "${2:-ok}" ]; }
mark() { mkdir -p "$DONE"; echo "${2:-ok}" > "$DONE/$1"; }
FAILED=()
# run <unit> <log name> <cmd...>: full output teed to the log, exit code recorded.
run() {
  local unit="$1" log="$LOGS/$2.log"; shift 2
  if [ $DRY = 1 ]; then echo "  [plan] $unit: $* > $log"; return 0; fi
  mkdir -p "$LOGS"
  echo "== $unit $(date +%T) (log: $log)"
  local t0=$SECONDS
  "$@" 2>&1 | tee "$log"
  local rc=${PIPESTATUS[0]}
  echo "EXIT $rc ($(( (SECONDS - t0) / 60 )) min)" | tee -a "$log"
  [ $rc != 0 ] && { FAILED+=("$unit (exit $rc, $log)"); return $rc; }
  return 0
}

# ---------------- detect ----------------
ver() { command -v "$1" >/dev/null 2>&1 && { "$@" 2>&1 | head -n1; } || echo "MISSING"; }
detect() {
  echo "== inventory ($(date))"
  echo "OS: $PLAT ($(uname -sr)), arch: $ARCH"
  if [ $PLAT = mac ]; then echo "CPU: $(sysctl -n machdep.cpu.brand_string 2>/dev/null), cores $(sysctl -n hw.ncpu), RAM $(( $(sysctl -n hw.memsize) / 1073741824 )) GB"
  elif [ $PLAT = linux ]; then echo "CPU: $(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2), cores $(nproc), RAM $(free -g | awk '/Mem/{print $2}') GB"
  else
    local cpu ram
    cpu="$(powershell -NoProfile -Command "(Get-CimInstance Win32_Processor | Select-Object -First 1).Name" 2>/dev/null | tr -d '\r')"
    ram="$(powershell -NoProfile -Command "[math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory/1GB)" 2>/dev/null | tr -d '\r')"
    echo "CPU: ${cpu:-${PROCESSOR_IDENTIFIER:-?}}, cores ${NUMBER_OF_PROCESSORS:-?}, RAM ${ram:-?} GB"; fi
  echo "disk free at out dir: $(mkdir -p "$OUT_DIR" && df -h "$OUT_DIR" | awk 'NR==2{print $4}')"
  echo "git: $(ver git --version)"
  echo "cargo: $(ver cargo --version)"
  echo "dotnet SDKs: $(command -v dotnet >/dev/null && dotnet --list-sdks | awk '{print $1}' | tr '\n' ' ' || echo MISSING)"
  echo "python: $(ver "$PY" --version)"
  echo "zstd: $(ver zstd --version) (only needed to unpack a downloaded DB on Python < 3.14 without the zstandard module)"
  echo "submodule tantivy: $([ -f engine/tantivy/Cargo.toml ] && echo ok || echo 'NOT INITIALISED (git submodule update --init --recursive)')"
  echo "KitveiHakodesh: $([ -d "$KITVEI_DIR/CSharpBackend" ] && echo "ok ($KITVEI_DIR)" || echo "MISSING ($KITVEI_DIR)")"
  local db; db="$("$PY" -I "$(wp "$HERE/find_or_download_seforim_db.py")" "$(wp "$OUT_DIR/data")" --db "$DB_PATH" --find-only | tail -n1)"
  echo "seforim.db: $db"
  for b in "$NATIVE" "$DEMO" "$FTS" "$OTZ"; do echo "binary: $([ -f "$b" ] && echo "built  " || echo "missing") $b"; done
  for i in pos:$IDX_POS:$FMT_OURS nopos:$IDX_NOPOS:$FMT_OURS marks:$IDX_MARKS:$FMT_OURS ftslib:$IDX_FTSLIB:$FMT_FTS otzaria:$IDX_OTZARIA:$FMT_OTZ; do
    IFS=: read -r n p f <<<"$i"
    # (Windows paths contain ':' only after the drive letter when OUT_DIR is a C:/ path; use /c/... in Git Bash)
    local st="missing"; [ -f "$DONE/index-$n" ] && st="built (format $(cat "$DONE/index-$n"), current $f)"
    echo "index $n: $st"
  done
  echo "results: $(ls "$DONE" 2>/dev/null | grep -v '^index-' | tr '\n' ' ')"
  echo "== plan (steps: $STEPS; --force redoes finished units)"
}

# ---------------- bootstrap ----------------
bootstrap() {
  case $PLAT in
    mac)
      command -v brew >/dev/null || { echo "Install Homebrew first: https://brew.sh"; return 1; }
      brew install git python zstd
      command -v cargo >/dev/null || { curl https://sh.rustup.rs -sSf | sh -s -- -y; }
      dotnet --list-sdks 2>/dev/null | grep -q '^10\.' || brew install --cask dotnet-sdk;;
    linux)
      if command -v apt-get >/dev/null; then sudo apt-get update && sudo apt-get install -y git python3 zstd build-essential curl
      elif command -v dnf >/dev/null; then sudo dnf install -y git python3 zstd gcc curl; fi
      command -v cargo >/dev/null || { curl https://sh.rustup.rs -sSf | sh -s -- -y; }
      dotnet --list-sdks 2>/dev/null | grep -q '^10\.' || { curl -sSL https://dot.net/v1/dotnet-install.sh | bash -s -- --channel 10.0; };;
    windows)
      echo "Windows: install with winget (if missing): Git.Git, Rustlang.Rustup, Microsoft.DotNet.SDK.10, Python.Python.3.14,"
      echo "  Microsoft.VisualStudio.2022.BuildTools (C++ build tools for Rust; .NET Framework 4.8 targeting pack for the net48 demo)."
      for p in Git.Git Rustlang.Rustup Microsoft.DotNet.SDK.10 Python.Python.3.14; do winget install -e --id $p --accept-package-agreements --accept-source-agreements || true; done;;
  esac
  git submodule update --init --recursive
}

# ---------------- steps ----------------
DB=""
resolve_db() {
  [ -n "$DB" ] && return 0
  if [ $DRY = 1 ]; then DB="${DB_PATH:-<seforim.db: found or downloaded by step db>}"; return 0; fi
  DB="$("$PY" -I "$(wp "$HERE/find_or_download_seforim_db.py")" "$(wp "$OUT_DIR/data")" --db "$DB_PATH" --find-only | tail -n1)"
  [ -f "$DB" ] || { echo "seforim.db not found: run step db (or pass --db)"; exit 1; }
}

step_db() {
  if [ $DRY = 1 ]; then echo "  [plan] db: find seforim.db (--db, Otzaria/Zayit defaults, $OUT_DIR/data) or download it"; return; fi
  mkdir -p "$LOGS"
  "$PY" -I "$(wp "$HERE/find_or_download_seforim_db.py")" "$(wp "$OUT_DIR/data")" --db "$DB_PATH" --tag "${DB_TAG:-}" 2>&1 | tee "$LOGS/db.log"
  [ ${PIPESTATUS[0]} = 0 ] || { echo "seforim.db: not available (see $LOGS/db.log)"; exit 1; }
}

inlist() { case " $2 " in *" $1 "*) return 0;; esac; return 1; }
step_build_tools() { # fails at the first tool that does not build; quickest first
  if inlist ftslibdump "$TOOLS"; then
    run dotnet-ftslibdump build-dotnet-ftslibdump dotnet build dev/ftslib-parity/FtsLibDump -c Release "-p:KitveiHakodeshDir=$(wp "$KITVEI_DIR")" || return 1
  fi
  if inlist engine "$TOOLS"; then
    run cargo-engine build-cargo-engine cargo build --release -p seforim-engine || return 1
  fi
  if inlist demo "$TOOLS"; then
    if [ $PLAT = windows ]; then run dotnet-demo build-dotnet-demo dotnet build kitveihakodesh/demo -c Release || return 1
    else run dotnet-demo build-dotnet-demo dotnet build kitveihakodesh/demo -c Release -f net10.0 -p:PlatformTarget=AnyCPU || return 1; fi
  fi
  if inlist otzaria "$TOOLS"; then
    run cargo-otzaria build-cargo-otzaria cargo build --release --manifest-path "$(wp "$HERE/../otzaria-reference-engine/Cargo.toml")" || return 1
  fi
  return 0
}

build_index() { # name dir format cmd...
  local n="$1" dir="$2" fmt="$3"; shift 3
  if done_ok "index-$n" "$fmt" && [ -d "$dir" ]; then echo "index $n: current ($fmt), reused: $dir"; return; fi
  [ $DRY = 0 ] && rm -rf "$dir" && mkdir -p "$(dirname "$dir")"
  run "index-$n" "build-$n" "$@" && [ $DRY = 0 ] && mark "index-$n" "$fmt"
}

step_build_indexes() {
  resolve_db
  inlist pos "$INDEXES" && build_index pos "$IDX_POS" "$FMT_OURS" "$DEMO" build --db "$DB" --index "$(wp "$IDX_POS")"
  inlist nopos "$INDEXES" && build_index nopos "$IDX_NOPOS" "$FMT_OURS" "$DEMO" build --db "$DB" --index "$(wp "$IDX_NOPOS")" --no-positions
  inlist marks "$INDEXES" && build_index marks "$IDX_MARKS" "$FMT_OURS" "$DEMO" build --db "$DB" --index "$(wp "$IDX_MARKS")" --keep-marks
  inlist ftslib "$INDEXES" && build_index ftslib "$IDX_FTSLIB" "$FMT_FTS" "$FTS" build "$DB" "$(wp "$IDX_FTSLIB")"
  inlist otzaria "$INDEXES" && build_index otzaria "$IDX_OTZARIA" "$FMT_OTZ" "$OTZ" build "$DB" "$(wp "$IDX_OTZARIA")"
  return 0
}

qfile() { echo "dev/ftslib-parity/queries-$1.txt"; }

step_parity() {
  resolve_db
  for s in $PARITY_SETS; do
    local K=""; [ "$s" = ketiv ] && K=--ketiv
    local Q; Q="$(qfile "$s")"
    local ref="$OUT_DIR/parity/$s-fts"
    if ! done_ok "parity-$s"; then
      [ $DRY = 0 ] && rm -rf "$ref" && mkdir -p "$ref"
      run "parity-$s-ref" "parity-$s-fts" "$FTS" "$DB" "$(wp "$IDX_FTSLIB")" "$Q" "$(wp "$ref")" "$PARITY_MAX_HITS" $K || continue
      local ok=1
      for f in pos:$IDX_POS nopos:$IDX_NOPOS; do
        local fl="${f%%:*}" ix="${f#*:}" o="$OUT_DIR/parity/$s-${f%%:*}"
        [ $DRY = 0 ] && rm -rf "$o" && mkdir -p "$o"
        run "parity-$s-$fl" "parity-$s-$fl-dump" "$DEMO" dump --db "$DB" --index "$(wp "$ix")" --queries "$Q" --out "$(wp "$o")" --max-hits "$PARITY_MAX_HITS" $K || { ok=0; continue; }
        # PARITY_STRICT=1 fails the unit on a regression: no positions = FtsLib's path, so any
        # difference; positions = compare.py's positions rule (word-tightest window, issue #21).
        local st=""; [ "${PARITY_STRICT:-0}" = 1 ] && { [ $fl = pos ] && st="--strict positions --max-hits $PARITY_MAX_HITS" || st="--strict all"; }
        run "parity-$s-$fl-compare" "parity-$s-$fl-compare" "$PY" -I -X utf8 dev/ftslib-parity/compare.py "$(wp "$ref")" "$(wp "$o")" --diff-out "$(wp "$OUT_DIR/parity/$s-$fl-diffs.json")" $st || ok=0
      done
      [ $DRY = 0 ] && [ $ok = 1 ] && mark "parity-$s"
    else echo "parity $s: done (skipped)"; fi
  done
}

step_speed() {
  resolve_db
  for s in $SPEED_SETS; do
    local Q; Q="$(qfile "$s")"
    inlist otz "$SPEED_ENGINES" && { done_ok "speed-$s-otz" || { run "speed-$s-otz" "sb-$s-otz" "$PY" -I "$(wp "$HERE/otzaria_search_timing.py")" "$(wp "$OTZ")" "$DB" "$(wp "$IDX_OTZARIA")" "$Q" "$(wp "$OUT_DIR/sb-$s-otz")" "$RUNS" && [ $DRY = 0 ] && mark "speed-$s-otz"; }; }
    inlist pos "$SPEED_ENGINES" && { done_ok "speed-$s-pos" || { run "speed-$s-pos" "sb-$s-pos" "$PY" -I -X utf8 dev/full-library-runs/search_report.py "$(wp "$DEMO")" "$(wp "$IDX_POS")" "$Q" "$(wp "$OUT_DIR/sb-$s-pos")" --db "$DB" --runs "$RUNS" && [ $DRY = 0 ] && mark "speed-$s-pos"; }; }
    inlist nopos "$SPEED_ENGINES" && { done_ok "speed-$s-nopos" || { run "speed-$s-nopos" "sb-$s-nopos" "$PY" -I -X utf8 dev/full-library-runs/search_report.py "$(wp "$DEMO")" "$(wp "$IDX_NOPOS")" "$Q" "$(wp "$OUT_DIR/sb-$s-nopos")" --db "$DB" --runs "$RUNS" && [ $DRY = 0 ] && mark "speed-$s-nopos"; }; }
    inlist fts "$SPEED_ENGINES" && { done_ok "speed-$s-fts" || { run "speed-$s-fts" "sb-$s-fts" "$PY" -I -X utf8 dev/full-library-runs/search_report.py "$(wp "$FTS")" "$(wp "$IDX_FTSLIB")" "$Q" "$(wp "$OUT_DIR/sb-$s-fts")" --ftslib "$DB" --runs "$RUNS" && [ $DRY = 0 ] && mark "speed-$s-fts"; }; }
  done
}

step_load() {
  resolve_db
  local Q; Q="$(qfile "$LOAD_SET")"
  done_ok load || { run load sb-load-pos "$PY" -I -X utf8 dev/full-library-runs/search_report.py "$(wp "$DEMO")" "$(wp "$IDX_POS")" "$Q" "$(wp "$OUT_DIR/sb-load-pos")" --db "$DB" --load "$LOAD_SEARCHERS" --rounds "$LOAD_ROUNDS" --commit-every "$LOAD_COMMIT_MS" --update-lines "$LOAD_UPDATE_LINES" && [ $DRY = 0 ] && mark load; }
}

step_hitcount() {
  resolve_db
  done_ok hitcount && { echo "hitcount: done (skipped)"; return; }
  run hitcount hitcount "$PY" -I -X utf8 "$(wp "$HERE/hitcount.py")" "$(wp "$NATIVE")" "$(wp "$IDX_POS")" "$(wp "$OUT_DIR")" "$(wp "$DB")" && [ $DRY = 0 ] && mark hitcount
}

step_verify_xl() {
  resolve_db
  done_ok verify-xl && { echo "verify-xl: done (skipped)"; return; }
  run verify-xl verify-xl "$PY" -I -X utf8 "$(wp "$HERE/verify_cross_line_same_section.py")" "$(wp "$NATIVE")" "$(wp "$IDX_POS")" "$(wp "$DB")" "$(wp "$OUT_DIR/verify-xl.json")" && [ $DRY = 0 ] && mark verify-xl
}

publish_results() {
  # Copy this run's small result files from OUT_DIR into RESULTS_DIR (dev/full-library-runs/results/, committed),
  # so any machine or session regenerates the docs. Only files this run produced are replaced;
  # build and compare logs keep just the lines benchmark_results_report.py reads (full logs stay in OUT_DIR).
  mkdir -p "$RESULTS_DIR/logs"
  local f b
  for f in "$OUT_DIR"/logs/build-{pos,nopos,marks,ftslib,otzaria}.log; do
    [ -f "$f" ] || continue
    grep -E '^[[:space:]]*(stage: |stage memory: |read queue |process peak |index size: |build: |EXIT )|^[[:space:]]+\.[[:alnum:]_]+[[:space:]]+[0-9.]+ MB' "$f" > "$RESULTS_DIR/logs/$(basename "$f")"
  done
  for f in "$OUT_DIR"/logs/parity-*-compare.log; do
    [ -f "$f" ] || continue
    grep -E 'queries identical|identical hits|positions rule|^EXIT ' "$f" > "$RESULTS_DIR/logs/$(basename "$f")"
  done
  for f in "$OUT_DIR"/sb-*/search-report.json; do
    [ -f "$f" ] || continue
    b="$(basename "$(dirname "$f")")"; mkdir -p "$RESULTS_DIR/$b"
    cp "$f" "$RESULTS_DIR/$b/"; [ -f "$OUT_DIR/$b/search-report.md" ] && cp "$OUT_DIR/$b/search-report.md" "$RESULTS_DIR/$b/"
  done
  for f in "$OUT_DIR"/sb-*/load-report.json; do
    [ -f "$f" ] || continue
    b="$(basename "$(dirname "$f")")"; mkdir -p "$RESULTS_DIR/$b"
    cp "$f" "$RESULTS_DIR/$b/"; [ -f "$OUT_DIR/$b/load-report.md" ] && cp "$OUT_DIR/$b/load-report.md" "$RESULTS_DIR/$b/"
  done
  for f in otz-hitcount.json machine.txt; do [ -f "$OUT_DIR/$f" ] && cp "$OUT_DIR/$f" "$RESULTS_DIR/"; done
  echo "results published to $RESULTS_DIR"
}

step_report() {
  [ $DRY = 0 ] && detect > "$OUT_DIR/machine.txt" 2>&1
  [ $DRY = 0 ] && publish_results
  run report report "$PY" -I -X utf8 dev/full-library-runs/benchmark_results_report.py "$(wp "$RESULTS_DIR")"
}

# ---------------- main ----------------
stop_if_failed() {
  [ ${#FAILED[@]} -gt 0 ] || return 0
  echo "== FAILED:"; printf '  %s\n' "${FAILED[@]}"; exit 1
}
[ $DRY = 1 ] && echo "DRY RUN: nothing is executed"
{ has detect || has check; } && detect
has bootstrap && { [ $DRY = 1 ] && echo "  [plan] bootstrap: install prerequisites ($PLAT)" || bootstrap; }
has db && step_db
has build-tools && { step_build_tools || stop_if_failed; }
has build-indexes && step_build_indexes
has parity && step_parity
has speed && step_speed
has load && step_load
has hitcount && step_hitcount
has verify-xl && step_verify_xl
has report && step_report
stop_if_failed
echo "== all requested steps done ($STEPS)"
