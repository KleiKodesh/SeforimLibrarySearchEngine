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
- ✅ Scrolling finished results without searching again: a search's matcher saved as bytes marks the texts of the shown rows with no index
- ✅ Autocomplete (Rust and C#; Dart API still to come)
- ✅ Shared indexes and peer indexes (each app keeps its own user documents)
- ✅ C ABI with thin C# and Dart APIs; prebuilt native libraries published per commit
- ✅ CI on Linux and Windows; live tests on macOS too
- ✅ Folder layout: `engine/`, `otzaria/`, `kitveihakodesh/`
- ✅ SeforimSemanticSearch as a submodule, compiled into the engine's native library, with its C ABI and C# / Dart APIs
- ✅ Combined search: one call that searches full-text and semantic and ranks by both (with votes, grouping, books order, paging)
- ✅ Combined search options Otzaria asked for, off by default: foundational books (the `/base` bonus on both sides), and moving the vector set's lines to the library's current lines for a library updated without its set (a wrong update: the two are one atomic update; the engine never turns semantic search off on a version mismatch, the host decides)
- ✅ A lock so Otzaria and Kitvei HaKodesh can use the same data at the same time
- ✅ Kitvei HaKodesh builds Otzaria's index format (identical documents), and each program's builder waits for the other's on a shared index folder; it updates changed books as Otzaria does (per-book update)
- ✅ The old semantic code left this repository
- ✅ Index lifecycle options Otzaria asked for (issue #50): open without automatic merges, a writer close that waits for its merges, a search thread limit, an exported index format number
- ✅ A versioned release with every target (Windows, Linux, macOS, Android, iOS) and the Windows PDBs (v0.3.0)
- ✅ Lines built of parts (opt-in per schema): a line and its notes as one document for all / most words, exclusion and counts
- ⬜ Otzaria runs on this engine: call map, gaps and phases in [ROADMAP-OTZARIA.md](ROADMAP-OTZARIA.md)

## Releasing

- Dry run: run `.github/workflows/release.yml` by hand (Actions, "Run workflow"; `publish` off). It builds every
  target in `dev/release/targets.py` (Windows, Linux, macOS x64 + arm64, Android x3, iOS x3; any failure fails
  the run, unless `allow_mobile_failure` is set for a dry run), checks that each library has the semantic search
  and FAISS compiled in (`dev/release/semantic_included.py`; `mobile_faiss` off builds Android / iOS without
  FAISS), writes SHA256SUMS, the pinned hashes file for `v<version>`, the Windows PDBs and the NuGet package
  (artifact `release-dry-run`), and has the Dart build hook download the libraries by version from a local
  mirror on Windows, Linux and macOS. It publishes nothing.
- Release: one version in `engine/src/Cargo.toml`, `otzaria/pubspec.yaml` and the C# csproj
  (`dev/release/check_sync.py`), then run the workflow on master with `publish` on (refused when the tag or
  release exists). It builds, commits the pinned hashes on master (fast-forward; a master that moved meanwhile
  fails the run before anything is published), puts the tag `v<version>` on that commit and publishes the
  GitHub release (libraries, Windows PDBs, SHA256SUMS, NuGet package), so `ref: v<version>` holds its own
  hashes. A pushed tag can't hold them: then the workflow opens a pull request that pins them. The
  Dart hook (default `source: prebuilt`) downloads `seforim_search_native-<target>` of `v<version>`, SHA-256
  checked, instead of building with cargo. A later native change needs a new version and release: the hook
  takes the pinned library of the package's version.

- Capabilities: [CAPABILITIES.md](CAPABILITIES.md); the apps' use cases and the gaps: [USE-CASES.md](USE-CASES.md)
- Design, specs, parity and history: [ENGINE-REFERENCE.md](ENGINE-REFERENCE.md)
- License: [LICENSE](LICENSE); contributions: [CONTRIBUTING.md](CONTRIBUTING.md)
- Third-party notices: [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
