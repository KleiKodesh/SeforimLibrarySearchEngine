# SeforimSearchEngine

Fast Hebrew full-text search over the books database `seforim.db`, one native library with thin
C# and Dart APIs, shared by the Otzaria and Kitvei HaKodesh programs.

Created by pcinfogmach for use with the Otzaria and Kitvei HaKodesh programs.

## How it works

1. **Index**: a modified tantivy index built beside `seforim.db`, the bare minimum on top of the
   database (the two work in tandem).
2. **Search options as FST walks**: every option (prefix, spelling variants, distance, ...) is an
   automaton walked over the term dictionary, shortest first, capped inside the walk.
3. **Matched terms with the hits**: one pass returns the hits and the words they matched, so the
   host can highlight without a second query.
4. **One native library** (`seforim_search_native`) with a C ABI, wrapped by thin C# and Dart APIs.
   Rust holds the capabilities; each host decides how to use them.

## Layout

| Folder | What goes there |
|---|---|
| `engine/` | Generic core only: the full-text engine, the C ABI, the thin C# and Dart APIs, and SeforimSemanticSearch in its own folders |
| `otzaria/` | Anything only Otzaria uses |
| `kitveihakodesh/` | Anything only Kitvei HaKodesh uses |

**Rule for every contributor and agent:** app-specific work goes only in its app's folder; nothing
app-specific in `engine/`; no semantic code mixed into the core full-text files. Unsure which
folder? Ask the maintainer first. See [CONTRIBUTING.md](CONTRIBUTING.md).

(The move into these folders is in progress; until it lands the code is still in the older
top-level folders.)

## Build

```
cargo build --release -p engine-ffi      # the native library
```

C#: reference `SeforimSearch.Engine`; Dart: depend on the `seforim_search` package. Details,
packaging and releases: [docs/DETAILS.md](docs/DETAILS.md).

## Roadmap

- Folder layout above (`engine/`, `otzaria/`, `kitveihakodesh/`).
- **SeforimSemanticSearch** (Otzaria/SeforimSemanticSearch) as a submodule, compiled into the same
  native library, with its own C ABI and C# / Dart APIs.
- **Combined search**: one call that searches both full-text and semantic and ranks by both.
- A lock so Otzaria and Kitvei HaKodesh can use the same data at the same time.
- The old semantic code leaves this repo once Kitvei HaKodesh's C# port of it is proven.

## More

Full design, specs, parity with FtsLib, and history: [docs/DETAILS.md](docs/DETAILS.md).
License: [LICENSE](LICENSE). Third-party notices: [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
