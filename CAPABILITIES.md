# Capabilities

What the engine can do, one line each, grouped as `engine/src`. Who uses each: [USE-CASES.md](USE-CASES.md).
Design and details: [ENGINE-REFERENCE.md](ENGINE-REFERENCE.md).

## Rules (governing design)

- Rust holds capabilities only: no app names, schema, syntax, display rules or defaults.
- The C ABI and the C# / Dart bindings are API only: thin, no search logic. Dart binds the C ABI
  Otzaria needs (not bound today: `se_completion_*`, `se_docs_writer_add_batch`, `se_search_hit_positions`,
  `se_search_copy_scores`); C# binds what Kitvei HaKodesh uses.
- Apps hold usage: their query syntax, seforim.db reads, dictionaries, grouping, display.
- The engine takes words + flags, never a syntax string; each app parses its own syntax into flags.
- A search capability is built in Rust; a host never fakes one with several calls.

## Index (`index/`)

- Line index over a host-declared schema (roles: doc key, sort key, group key, scope key, flags, text); no text stored, the host keeps it (`lines.rs`, `schema.rs`).
- Optional word positions and a keep-marks (nikud / te'amim) flavour, fixed at creation (`lines.rs`).
- Lines built of parts, opt-in per schema (text tokenizer `hebrew_parts` / `hebrew_marked_parts`): a line and its further parts (joined by U+001F) are one document, so all / any / most words, the negative query and counts take them together; each part's words start 1024 positions after the previous part's (no phrase or distance spans two parts); cross-line edges from the first part (`lines.rs`, `tokenizer.rs` `scan_parts`, index info `text_parts`, C# `IndexOptions.TextParts` / `LineDocument.Parts`, Dart `textParts` / `parts`).
- Add / delete lines, delete a whole book, commit with a host payload stored atomically (`lines.rs`).
- Per-book update + background full merge or repack at low priority, restarted on open (`merge_updates.rs`).
- Re-sort the index into a new book order without re-indexing (`sort.rs`).
- FM-index sidecar for suffix / infix / fuzzy term lookups, auto-repaired (`fm_index.rs`).
- Shared indexes and peers: one search over several indexes (library + user documents), host columns and stored texts (`lines.rs`, `se_shared_index_*`, `se_index_attach_peers`).
- Generic documents index: host schema; term, terms, prefix, wildcard, regex, fuzzy, range, bool, const, boost queries; every match with fast fields, positions, presence / flag bits; delete by query; term listing (`documents.rs`).
- Release rebuildable caches without closing; cold-start page warming (`se_index_release_memory`).
- Several processes on one index folder (Otzaria + Kitvei HaKodesh): one updater at a time by an OS lock freed when its process dies (`se_update_lock_take`, owner shown by `se_update_owner`, busy error `busy: `), searches during another's update, `se_index_reload_if_changed` to follow it, read-only open, create over an open index replaced in place (`index/locks.rs`).

## Search types (`search/_*`)

- Fuzzy words: Levenshtein 0..3 (a larger distance searches at 3), a swap of two adjacent letters = one edit (`_fuzzy.rs`).
- Grammatical prefixes / suffixes (Hebrew and Aramaic), FtsLib's `%` forms (`_grammar.rs`).
- Wildcards `*` / `?` with no letter-count limit (`_wildcard.rs`).
- User regex per word as dictionary walks; the line kind (across spaces, `^` / `$`) in one text and over the whole library: candidates from the pattern's fixed words (FM sidecar or dictionary walk), the host's texts decide them, streamed and cancellable (`_regex.rs`, search option `line_regex`, `se_line_regex_*`, `se_term_regex_*`).
- Cross-line matches: one line break, any search type (`_cross_line.rs`).
- Same-section scope: all words under one heading, by host scope keys (`_same_section.rs`).

## Shared search parts (`search/`)

- One request: words + per-word flags, whole-search defaults, per-word overrides (`options.rs`).
- Word flags: prefixes, suffixes, part of word, grammar, ktiv male / haser, ignore quotes, typos, nikud / te'amim match, alternatives, dictionary forms, exclude, phrase, gap to next (`options.rs`).
- Word distance (slop), in order, per-pair gaps (proximity), word match all / any / most / at least N (`options.rs`).
- Exclude words with their own distance, order, proximity or same-section (`options.rs`).
- Phrase alternatives ORed with the query (acronyms) (`options.rs`).
- Filters: books, position ranges, skip positions, sources (library / peers) (`options.rs`).
- Substring find over the term dictionary (`substring`), decline over a cap (`options.rs`).
- Walk cap per word (default 2000), most relevant kept, truncated flag (`term_expansion.rs`).
- Term expansion: ktiv variants, nikud / quote folding, typo variants, divine-name placeholders (`term_expansion.rs`).
- Every hit in catalog order, streamed in batches, exact totals and per-book counts, cancellable (`searcher.rs`).
- Hits decided from index positions during the search: exact counts with no text (`searcher.rs`).
- Resume after a position with a stamp that detects a changed index (`searcher.rs`).
- Order: catalog, Otzaria relevance (tiers, base books first, tunable), generation; optional BM25 score per hit (`order.rs`).
- Matched terms per word group returned with the hits (`se_search_group_terms`).
- Snippets: window, context words, marks as UTF-16 offsets on host texts; best window or all matches (`snippets.rs`).
- Hit positions of chosen hits from the postings, no text (`se_search_hit_positions`).
- Marked terms of chosen hits (each snippet's marks as term ids, document order) from the postings, no text (`se_search_window_terms`).
- Each hit's best window with its own matched words, one read of its positions (`se_search_window_words`); of equally tight windows, the one nearest to the query as typed.
- Saved matcher: a finished search's matcher as bytes, opened with no index to locate and mark the texts of the rows shown (`_saved_matcher.rs`, `se_search_save_matcher`, `se_highlighter_*`).
- Unindexed search (find in an open text with no index): words or a phrase, quote / mark options (`se_find_all_matches`); the library search's whole request (word signs, distance, order, proximity, phrases, negative words) on given texts, each its own document, equal to the indexed search (`unindexed_search.rs`, `se_find_in_texts`).

## Other (`engine/src`)

- Autocomplete: the continuation of the typed phrase, by ranked places to look (`inline_suggest.rs`).
- Hebrew tokenizer shared by index, query and snippets (HTML, marks, quotes, maqaf) (`tokenizer.rs`).
- Build throttle: all idle cores, memory budget under pressure, OS background priority (`throttle.rs`).
- Paired-reading reduction of a query (`se_reduce_paired_readings`).

## Semantic (`engine/SeforimSemanticSearch`, `se_sss_*`)

- Open an installed vector set; info, model info, library version, reload a newer generation.
- Search by text (k, offset, books filter); lines similar to a line; nearest lines to texts or vectors.
- Embed texts (query or passage) and count query tokens.
- Highlights: the clause closest to the query in each text; ready-now highlights.
- Coverage and covered books of a set (with a cheap stamp); window span of a text; the passage a hit's window was embedded from, with its footnotes in place and its points kept (`se_sss_window_passages`).
- Update check and download of model + vectors (base or deltas) with progress and cancel; through the host's own HTTP stack (`host_http`); check only: the releases and bytes an update would download (`check_only`, outcome `plan`); install from a folder the user has (Otzaria's update mirror, `mirror_dir`).
- Set format without an error (`se_sss_vectors_format`: keyed, Otzaria's earlier oxv, unknown); a query model and ONNX Runtime checked with no set (`se_sss_model_check`).
- Typed results in C# and Dart (info, model info, vectors info, coverage, update outcome and plan, model check).
- Compact, verify, retire the previous generation; cancellation tokens.
- Combined search (`se_hybrid_search`): full-text + semantic ranked as one list by SeforimSemanticSearch's coordinator; votes (good / bad marks), grouping, relevance or books order, paging in order (`se_hybrid_session_*`), both sides at once, one cancel token.

## C ABI and bindings

- One native library `seforim_search_native` with a C ABI (`ffi.rs`), JSON or MessagePack, ABI version check.
- Dart package `otzaria_search` (`otzaria/lib`): the whole C ABI, a worker isolate, and Otzaria's usage (seforim.db source, facets, grouping, lexicons, text helpers, user documents).
- C# package `KitveiHakodesh.Search` (`kitveihakodesh/lib`): what Kitvei HaKodesh uses, async search, seforim.db reading.
- Prebuilt libraries: Windows x64 per commit (`native-<sha>`), every platform in each versioned release; Windows ships its Visual C++ runtime DLLs beside the library.
