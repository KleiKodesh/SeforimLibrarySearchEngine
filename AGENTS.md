# AGENTS.md

Instructions for every coding agent working in this repo (Codex, Gemini, Cursor, Claude, ...).

**Read `CLAUDE.md` first and follow all of it.** It holds the full project rules, how the
parts fit, and the lessons learned. This file repeats only the rules that are broken most
often.

## Most important rules

- **This is a reusable search library, not Otzaria.** It provides the search features
  Otzaria (and KitveiHakodesh) need, but nothing in it is Otzaria-specific. Otzaria's app
  code (its other sources such as user books / attached libraries, downloaders, UI trees,
  its own DBs and settings) is NOT our work and NOT an engine gap: never port it, never
  open issues or plan work for it. When auditing "what Otzaria has", ask only: is this a
  SEARCH capability a host needs? If yes, build it generically; if it is Otzaria app
  plumbing, skip it and say so.
- **The index is the bare minimum.** No seforim.db / SQLite code in Rust or tantivy; the
  host reads the DB and feeds lines.
- **No hacks, ever, even if a hack looks faster or simpler.** We own all the source code:
  the engine, our tantivy copy (`engine/tantivy/`), FtsLib / KitveiHakodesh Core and the hosts. So
  any feature that is needed is built in properly, at the right layer, even when that means
  changing tantivy or FtsLib. Never approximate a feature by composing existing calls,
  post-filtering, host-side workarounds or shortcuts that drop correctness.
- **Design deep, not beside.** When a feature is missing, first ask which EXISTING engine
  component already does most of it, and extend that component with a mode or option
  (default behaviour unchanged) instead of adding a separate side call, a host-side copy or
  a parallel code path. Example (user, issue #14): "find all matches in a page" is the
  snippet locator's own ALL-MATCHES mode (best window stays the default), not a new matcher
  API and not app regex. Every analysis must propose this built-in design as option 1;
  "leave it to the app" is only for app plumbing that is not search.
  The limit: build in only SEARCH capabilities. Anything that USES the engine (UI,
  readers, viewers, highlighting widgets, downloaders, seforim.db / SQLite reading, app
  dictionaries, grouping and display of results) stays in the host and never moves into
  the engine.
- **Never add an AI co-author or any AI attribution line** to a commit or PR, in this repo
  or in `engine/tantivy/`.
- **Quick tests only** (unit tests, small fixtures, builds). Full-DB rebuilds, parity sets
  and benchmarks only when the user explicitly asks.
- **Commit only your own work:** stage explicit paths (never `git add -A` / `.`), and never
  reset the shared git index; other sessions may be editing the tree.
- **Fix every in-scope gap** you or your review find before committing; report only real
  decisions.
- **Keep README.md / DETAILS.md current** in the same commit as any feature change.
- **Specs are generated:** run `python -I -X utf8 dev/full-library-runs/specs_report.py`; never
  hand-edit between the `SPECS:BEGIN` / `SPECS:END` markers.
- **Hebrew text can trigger a network filter (HTTP 418):** keep Hebrew out of prompts and
  output; refer to it by unicode escapes or file:line.

## Parallel agents: commit procedure

Several agents work at once; committing from the shared tree or a stale index has silently
reverted other agents' work. So:

1. Work in your own worktree off the latest master: `git fetch origin && git worktree add <scratch>/wt-<topic> origin/master`
   (then `git submodule update --init`). Never commit from the shared tree or the shared index;
   no `GIT_INDEX_FILE` tricks.
2. Stage explicit paths only. Before committing, check `git diff --cached --stat` (every file belongs
   to your topic) and the removed lines (`git diff --cached | grep '^-'`): any removal of another
   commit's lines must be part of your topic.
3. Publish with `git fetch && git rebase origin/master`, rerun the quick tests, then
   `git push origin HEAD:master`. Never force-push; on rejection fetch, rebase, retest.
4. After pushing, check your range for reverts (blame the removed lines); restore anything outside
   your topic.
5. Remove your worktree when done. The shared tree is for viewing; only the main session syncs it.
6. Merge conflicts: keep both sides' content; never take one side wholesale.

## Folder rule (user, 2026-12-21) - binding for every contributor and agent

### Folder layout

- `engine/` is the Rust engine and holds only capabilities: generic search functions with no app's
  names, schema, syntax, display rules or defaults.
- The C ABI (FFI) is part of the engine: one file in `engine/`, built into the one engine library.
- Each app's binding is one thin file over the C ABI, with no usage in it, kept in that app's `lib`:
  the Dart binding in `otzaria/lib`, the C# binding in `kitveihakodesh/lib`. There is no bindings folder.
- `otzaria/` (`lib`, `demo`) holds Otzaria's usage, written in Dart.
- `kitveihakodesh/` (`lib`, `demo`) holds Kitvei HaKodesh's usage, written in C#.
- `dev/` is the one folder for all development material: tools, scripts, benchmarks and their
  results, debug data and test data.
- The demos double as each side's test project.
- No other folders, and never scatter new ones around. A new top-level folder needs the maintainer's OK.
- Folder names are plain and language-neutral (`lib`, `demo`), never `src`, `code`, `library` or
  project names.
- Unit tests stay where the build tools expect them (cargo `tests/`, Dart `test/`) (not yet
  confirmed by the maintainer).
- Needed docs live at the root (`DETAILS.md`), with no `docs/` folder.

### Capabilities vs usage

- Capabilities are Rust. Usage is C# or Dart.
- Code that mixes the two gets split into a generic Rust capability and the app's own code. It never
  just moves to another folder.
- Nothing is allowed to break these rules.

Never edit the SeforimSemanticSearch submodule here. README stays short; details go in DETAILS.md.

## SeforimSemanticSearch (part of the engine)

Submodule `engine/SeforimSemanticSearch` (Otzaria's, like this engine; never edit it here) is compiled into
the engine crate (engine/src), the one native library `seforim_search_native`, in every build and release: its C ABI se_sss_* is
in `engine/src/ffi.rs` (mod sss); bindings C# `kitveihakodesh/lib/SeforimSearch.cs` (SssNative) + `SemanticEngine.cs`, Dart `engine/bindings/dart/seforim_search/lib/src/sss`.
Every main-workspace build needs the submodule checked out (cargo loads its manifests) and its prebuilt static
FAISS: `git submodule update --init engine/tantivy engine/SeforimSemanticSearch`, then
`OTZARIA_FAISS_DIR=$(dev/faiss/fetch_prebuilt.sh [<triple>])` (hashes pinned in `dev/faiss/SHA256SUMS`; CI: action
`.github/actions/checkout-engine-sources-and-faiss`; the Dart hook's cargo source fetches it itself). Queries embed with ONNX Runtime,
loaded at run time (feature `onnx`, default). Tests: CI job `sss-bindings` (the engine with
`--no-default-features --features semantic-test`: the hash stand-in embeds; fixture `dev/semantic-test-library`).

## README rule (user, 2026-12-21) - binding for every contributor and agent

README.md stays short and in the style of Otzaria/SeforimSemanticSearch's README: title + one-paragraph description,
"Created by ..." line, "How the engine works" as numbered bold-label points, "Roadmap" as a checklist (done / open
marks), then the closing links. Keep it current: the commit that finishes a roadmap item flips its mark, and a new
planned item gets an open line. Details go in DETAILS.md, never in the README.
