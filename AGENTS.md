# AGENTS.md

> **Who may edit what (binding; see CONTRIBUTING.md):** only `pcinfogmach` and `KleiKodesh` (or an agent
> working for them) may change `engine/` or `kitveihakodesh/`; the Otzaria team works in `otzaria/` only.
> Anyone else who needs a change there opens a GitHub issue assigned to `KleiKodesh` and does not make it.
> Only `KleiKodesh` in person can bypass this.

> **Folders:** `engine/` = the Rust engine (capabilities, C ABI; crate in `engine/src`) · `otzaria/` = Otzaria's
> usage (Dart) · `kitveihakodesh/` = Kitvei HaKodesh's usage (C#) · `dev/` = ALL development material and
> nothing that ships: tests (`dev/engine-tests`), benchmarks, tools, scripts, release helpers, test data and
> run results. New dev material goes in `dev/`, never a new folder elsewhere. Details: CONTRIBUTING.md.

> **Storage:** the engine never picks where files go on the user's computer (semantic files, indexes,
> downloads, temp files): every path comes from the host app through the API. Details: CONTRIBUTING.md.

> **Index format:** never propose or make an index format / schema change (it forces every user to rebuild). Details: CONTRIBUTING.md.

Instructions for every coding agent working in this repo (Codex, Gemini, Cursor, Claude, ...):

1. `CONTRIBUTING.md`: the rules for everyone (who may edit which folder, folder layout, capabilities vs usage, README, commit procedure).
2. `CLAUDE.md`: the project's working knowledge (the user's rules, how the parts fit, lessons learned). Read it all.
3. `CAPABILITIES.md`: what the engine can do, and the governing rules; `USE-CASES.md`: what each app needs and the gaps.
