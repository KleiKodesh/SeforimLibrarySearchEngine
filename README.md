# SeforimSearchEngine

Fast Hebrew full-text search over the books database `seforim.db`: one native library with thin
C# and Dart APIs, shared by any program that ships `seforim.db`.

Created by pcinfogmach for use with the Otzaria and Kitvei HaKodesh programs.

## How the engine works

1. **Index** (a modified tantivy): built beside `seforim.db` and holding only what search needs; the
   text itself stays in the database, so the two work in tandem.
2. **Search options as FST walks**: every option (prefix, spelling variants, distance, ...) is an
   automaton walked over the term dictionary, shortest first, capped inside the walk.
3. **Matched terms with the hits**: one pass returns the hits and the words they matched, so the app
   can highlight without a second query.
4. **Snippets and hits from positions**: snippets, find-in-text and the final hit list are decided
   from the stored positions, giving exactly the results of Kitvei HaKodesh's FtsLib.
5. **One native library** (`seforim_search_native`) with a C ABI: Rust holds the capabilities, and
   each app decides how to use them through the thin C# and Dart APIs.
6. **Folders**: `engine/` is the generic core, `otzaria/` holds what only Otzaria uses, and
   `kitveihakodesh/` what only Kitvei HaKodesh uses. Every contributor, person or agent, works in
   the folder of the app it serves ([CONTRIBUTING.md](CONTRIBUTING.md)).

## Roadmap

- ✅ Full-text engine on a modified tantivy, with FST walks and matched terms in one pass
- ✅ The same results as FtsLib (measured parity), and Otzaria's search options
- ✅ Snippets, find-in-text and hit lists from positions
- ✅ Autocomplete (Rust and C#; Dart API still to come)
- ✅ Shared indexes and peer indexes (each app keeps its own user documents)
- ✅ C ABI with thin C# and Dart APIs; prebuilt native libraries published per commit
- ✅ CI on Linux and Windows; live tests on macOS too
- ✅ Folder layout: `engine/`, `otzaria/`, `kitveihakodesh/`
- ✅ SeforimSemanticSearch as a submodule, compiled into the engine's native library, with its C ABI and C# / Dart APIs
- ✅ Combined search: one call that searches full-text and semantic and ranks by both (with votes, grouping, books order, paging)
- ✅ A lock so Otzaria and Kitvei HaKodesh can use the same data at the same time
- ✅ The old semantic code left this repository
- ⬜ Otzaria runs on this engine: call map, gaps and phases in [ROADMAP-OTZARIA.md](ROADMAP-OTZARIA.md)

- Capabilities: [CAPABILITIES.md](CAPABILITIES.md); the apps' use cases and the gaps: [USE-CASES.md](USE-CASES.md)
- Design, specs, parity and history: [ENGINE-REFERENCE.md](ENGINE-REFERENCE.md)
- License: [LICENSE](LICENSE); contributions: [CONTRIBUTING.md](CONTRIBUTING.md)
- Third-party notices: [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
