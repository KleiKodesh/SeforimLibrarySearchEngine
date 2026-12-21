# Contributing

Folders (binding for every contributor, person or agent; user, 2026-12-21):

- `engine/`: the Rust engine = CAPABILITIES only: generic search functions any app could use, with
  no app's names, schema, syntax, display rules or defaults in them.
- `bindings/` (`c`, `csharp`, `dart`): a thin API over the Rust capabilities. No usage.
- `otzaria/` (`lib`, `demo`): Otzaria's USAGE, in Dart.
- `kitveihakodesh/` (`lib`, `demo`): Kitvei HaKodesh's USAGE, in C#.
- `dev/`: EVERYTHING for development: tools, scripts, benchmarks and their results, debug and test
  data, parity checks. Never another folder for these, anywhere in the repo (only the unit tests a
  build tool wants beside its code stay there: cargo `tests/`, Dart `test/`).
- `semantic/`: the old semantic code, temporary; deleted once the app's C# port replaces it.

No other folders: never strew new folders about; a new top-level folder needs the maintainer's OK.
Capabilities are Rust; usage is C# or Dart. Code that mixes the two is SPLIT into a capability
(engine) and usage (the app's folder), never just moved to another folder. Unsure? Ask the
maintainer before writing.

Never edit the SeforimSemanticSearch submodule from here; changes go to its own repository.

README.md stays short, in the style of the SeforimSemanticSearch README (how it works + roadmap checklist). The commit
that finishes a roadmap item updates its mark; details go in DETAILS.md.
