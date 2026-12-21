# Contributing

Binding for every contributor, person or agent (user, 2026-12-21). This file is the one source of
these rules; `CLAUDE.md` (the agents' working knowledge) and `AGENTS.md` point here.

### Folder layout

- `engine/` is the Rust engine and holds only capabilities: generic search functions with no app's
  names, schema, syntax, display rules or defaults.
- The C ABI (FFI) is part of the engine: one file in `engine/`, built into the one engine library.
- Each app's binding is one thin file over the C ABI, with no usage in it, kept in that app's `lib`:
  the Dart binding in `otzaria/lib`, the C# binding in `kitveihakodesh/lib`. There is no bindings folder.
- `otzaria/` (`lib`, `demo`) holds Otzaria's usage, written in Dart. It is the Dart package `otzaria_search`
  (`otzaria/pubspec.yaml`; `otzaria/hook/` is the folder Dart's native-assets build requires).
- `kitveihakodesh/` (`lib`, `demo`) holds Kitvei HaKodesh's usage, written in C#.
- `dev/` is the one folder for all development material: tools, scripts, benchmarks and their
  results, debug data and test data.
- No other folders, and never scatter new ones around. A new top-level folder needs the maintainer's OK.
- Folder names are plain and language-neutral (`lib`, `demo`), never `src`, `code`, `library` or
  project names.
- The demos are the test projects, so a `lib` holds no tests: Dart tests in `otzaria/demo/test`,
  C# checks in `kitveihakodesh/demo` (`SelfTest*.cs`); the engine's Rust tests in `dev/engine-tests`.
- Needed docs live at the root (`ENGINE-REFERENCE.md`), with no `docs/` folder.

### Capabilities vs usage

- Capabilities are Rust. Usage is C# or Dart.
- Code that mixes the two gets split into a generic Rust capability and the app's own code. It never
  just moves to another folder.
- Nothing is allowed to break these rules.

Never edit the SeforimSemanticSearch submodule from here; changes go to its own repository.

### README

README.md stays short and in the style of Otzaria/SeforimSemanticSearch's README: title + one-paragraph description,
"Created by ..." line, "How the engine works" as numbered bold-label points, "Roadmap" as a checklist (done / open
marks), then the closing links. Keep it current: the commit that finishes a roadmap item flips its mark, and a new
planned item gets an open line. Details go in ENGINE-REFERENCE.md, never in the README.

### Working in this repo

- Never add an AI co-author or any AI attribution line to a commit or PR, here or in `engine/tantivy/`.
- Commit only your own work: stage explicit paths (never `git add -A` / `.`), never reset the shared index.
- Fix every in-scope gap you or your review find before committing; report only real decisions.

### Parallel agents: commit procedure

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
