# Decisions

The project owner's decisions, newest first. Each entry: date, the decision, and why in one line.
**Always current (rule for every agent / Claude session):** this file holds the decisions as they stand
NOW. When a decision is made, add it; when one changes, EDIT or REMOVE the old entry (never leave a
superseded decision standing), in the same commit as the work. History lives in git.
Review-issue answers are in [review-issue-2-decisions.md](review-issue-2-decisions.md).

## 2026-12-21

- **License: GPL-3.0 (same as Otzaria)**, with an explicit no-warranty / no-responsibility statement;
  the copyright holder pcinfogmach reserves full rights to use the code in KitveiHakodesh and any other
  app of his. See NOTICE. Every contributor grants him the same right as a condition of
  contributing (CONTRIBUTING.md).
- **Four thin layers, source folders, no packages.** (1) Rust engine with a small usage-level C ABI;
  (2) one thin engine-wrapper file per language (`dart/seforim_search`, `csharp/SeforimSearch.Engine`);
  (3) app logic (`dart/otzaria`, `csharp/KitveiHakodesh`), split by concern, each with a thin app API;
  (4) demo + test projects (`dart/otzaria_demo`, `csharp/KitveiHakodesh.Demo`) that only call the app API.
  Why: Otzaria and KitveiHakodesh import the code as source (submodule) and compile it with the app.
  No packages are published (no pub.dev, no NuGet); the code is imported and used as is.
- **Simple C ABI** (about 20 calls: `se_open`, `se_close`, `se_call`, `se_search_open`, `se_next`,
  `se_session_info`, `se_session_call`, `se_cancel_*`, `se_writer_*`, `se_error`, `se_free`; semantic
  `se_sem_*`). The old exports are deleted once the hosts are ported. Why: thin wrappers.
- **Wire format JSON or MessagePack by flag** (Otzaria JSON, KitveiHakodesh MessagePack); nothing is
  parsed twice: decode straight into Rust structs, encode straight from them. Hit batches are binary.
- **Handles are safe across threads:** close waits for a running call; one lock per handle; cancel never
  waits on any lock.
- **The search takes the host's own line ids as a filter** (`doc_keys`): mapping host ids to engine
  positions is engine logic.
- **The engine returns data, never app work:** PDF word highlighting is the app's (PDFium, as
  KitveiHakodesh); grouping, result caches and text-staleness checks during an update are the app's.
- **Snippets carry no tags except the highlight marks;** marks and window ends stop at the word's own text.

## 2026-12-20

- **No syntax in the engine, flags only.** Slashes, quotes, `~`, `*` are the app's syntax.
- **The app uses the engine, never the reverse.**
- **A regex word is a flag + an FST walk;** no hardcoded proximity. Library-wide line regex is not built.
- **Otzaria highlights from the engine's marks** (the KitveiHakodesh way); Otzaria's highlight-pattern
  helpers and query splitters left the engine.
- **Every search is cancellable;** a new search cancels the previous one; any search can be cancelled
  on demand.
- **Fast enough = unnoticeable** (~100 ms), from one pass: no second index query, no count that later
  shrinks.
- **Index version stamp** checked on open: older -> rebuild, newer -> refused (never rebuilt over).
- **The README reads like a README;** details live in docs/ and code comments, history in git.
- **The orchestrator acts on decisions** without asking again.
