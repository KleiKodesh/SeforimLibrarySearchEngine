# AGENTS.md

Instructions for every coding agent working in this repo (Codex, Gemini, Cursor, Claude, ...).

**Read `CLAUDE.md` first and follow all of it.** It holds the full project rules, how the
parts fit, and the lessons learned. This file repeats only the rules that are broken most
often.

## Most important rules

**Decisions log: [`docs/decisions.md`](docs/decisions.md).** Read it first; keep it current: add new
decisions, edit or remove changed ones (no stale entry), in the same commit.

- **This is a reusable search library, not Otzaria.** It provides the search features
  Otzaria (and KitveiHakodesh) need, but nothing in it is Otzaria-specific. Otzaria's app
  code (its other sources such as user books / attached libraries, downloaders, UI trees,
  its own DBs and settings) is NOT our work and NOT an engine gap: never port it, never
  open issues or plan work for it. When auditing "what Otzaria has", ask only: is this a
  SEARCH capability a host needs? If yes, build it generically; if it is Otzaria app
  plumbing, skip it and say so.
- **No syntax in the engine, flags only.** `/.../`, quotes, `~`, `*` are frontend syntax: the app
  passes the bare pattern + a per-word flag. The engine never strips or detects syntax.
- **The app uses the engine, the engine never uses the app.** One direction: no app text,
  syntax, DB or rules inside the engine.
- **A regex word is a flag + an FST walk.** Several are AND-ed; any proximity / order is the
  app's option (none hardcoded in the engine).
- **The engine finds candidates, the host checks text.** A line regex gives only candidate lines
  (its required words from the index); the full regex on the text runs in the host, never in Rust.
- **The index is the bare minimum.** No seforim.db / SQLite code in Rust or tantivy; the
  host reads the DB and feeds lines.
- **No hacks, ever, even if a hack looks faster or simpler.** We own all the source code:
  the engine, our tantivy copy (`tantivy/`), FtsLib / KitveiHakodesh Core and the hosts. So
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
- **Four thin layers, source folders, no packages.** (1) Rust engine with a small usage-level C ABI
  (JSON or MessagePack by flag, nothing parsed twice, hits binary); (2) one thin engine-wrapper file per
  language; (3) app logic folders (`dart/otzaria`, `csharp/KitveiHakodesh`), split by concern, each with a
  thin app API; (4) demo + test projects (`dart/otzaria_demo`, `csharp/KitveiHakodesh.Demo`) that only call
  the app API. Apps import the folders as source.
- **Every search is cancellable**; a new search cancels the previous one; cancel never waits on a lock.
- **Never add an AI co-author or any AI attribution line** to a commit or PR, in this repo
  or in `tantivy/`.
- **Quick tests only** (unit tests, small fixtures, builds). Full-DB rebuilds, parity sets
  and benchmarks only when the user explicitly asks.
- **Commit only your own work:** stage explicit paths (never `git add -A` / `.`), and never
  reset the shared git index; other sessions may be editing the tree.
- **Fix every in-scope gap** you or your review find before committing; report only real
  decisions.
- **Keep README.md current** in the same commit as any feature change.
- **Specs are generated:** run `python -I -X utf8 tools/report/specs_report.py`; never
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
