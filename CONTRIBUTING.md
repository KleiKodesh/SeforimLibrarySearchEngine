# Contributing

Binding for every contributor, person or agent (user, 2026-12-21):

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

Never edit the SeforimSemanticSearch submodule from here; changes go to its own repository.

README.md stays short, in the style of the SeforimSemanticSearch README (how it works + roadmap checklist). The commit
that finishes a roadmap item updates its mark; details go in DETAILS.md.
