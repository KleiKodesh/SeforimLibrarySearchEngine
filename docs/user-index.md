# User index: documents outside the library

[Back to README](../README.md)

A host can index documents that are not in seforim.db (a user's folders of
Word files and PDFs, attached libraries) in SEPARATE user indexes, each with
its own directory (one per picked folder). The library index stays prebuilt
and keeps its own updates; user documents never write it. Nothing about PDFs
or file formats is in the engine: the host extracts the text and feeds lines.

- **A document is its PATH.** `put_document(path, stamp, lines, store_text)`
  adds or replaces the document at a file path (normalized: `\` becomes `/`,
  empty segments dropped, case kept), with a host stamp (size + mtime, a USN)
  and per-line locators (a PDF page, a FastDocView paragraph number).
  `delete_documents(paths)`, `LineIndex::documents()` (path, stamp, lines,
  stored). The registry (path -> number, stamp, locators, stored flag) is in
  the user index's commit payload (section `user_docs`), so it lands atomically
  with the lines. All of it is the `user-docs` crate (stage 7).
- **Streamed put** (ABI 55): `begin_document(path, stamp, store_text)` ->
  book id, `add_document_lines(batch)` (indexes and `scope_key` continue over
  the whole document), `end_document()`; the same result as one
  `put_document`, which now runs as begin + lines + end. One open document per
  writer: a begin, put, delete or commit while one is open is an error, lines
  or end without one too; a rollback drops it. C ABI `se_writer_doc_begin` /
  `se_writer_doc_lines` / `se_writer_doc_end`; C# `BeginDocument` /
  `AddDocumentLines` / `EndDocument`, Dart `beginDocument` / `addDocumentLines`
  / `endDocument` (the `ScopeKeys` state carries over between batches).
- **Path field:** every line carries its path as an indexed `path` FACET
  (each ancestor folder is a term of the line, so a folder is one term query;
  schema = the library's + `doc_text` + `path`, in that order). The folder
  filter `path_prefixes` (search option / request) matches WHOLE path segments
  (`D:/Torah` is not `D:/Tor`; a file path matches the file), CASE-SENSITIVELY against the stored path (the host passes paths as stored; the engine folds nothing), works inside ONE
  index as well as across indexes, takes `\` or `/`, and several prefixes are
  OR-ed. It is resolved from the set's registries to book ids, then runs as the
  existing book filter on every path (search, counts, stream, cross-line,
  regex), intersected with `books`; library lines never match it. (The facet
  is verified equal to the registry in a test; the filter does not scan it:
  a prefix costs one pass over the documents, not over the lines.)
- **Internal ids (automatic, not in the API).** The engine still needs one
  unique `u64` per line across every user index (the `position` order of the
  union, cross-line `position + 1`, per-line bitmaps, per-book counts, dedup
  of a hit). It is derived from the path, so no host or central authority
  chooses it: book `2^62 + n`, line id and position
  `2^62 + (n << 22) + line` (4M lines per document), `n` = 40 bits of a fixed
  hash of the normalized path. A put picks a number free in its own index AND
  in every user index open in the process (a process-wide pool of document
  numbers; it re-hashes with a salt until free), and a re-put of a replaced
  document whose number another path has taken since gets a fresh one, so
  indexes searched together never collide as long as they are open when
  written (the host opens its set before writing). The same path in two
  attached indexes (overlapping folders) is refused at attach. The one
  remaining case, two indexes written while the other was closed, is found at
  attach (the error names both paths) and healed by a re-put of either
  document (the engine picks a free number; it cannot renumber on its own, a
  not-stored document has no text to re-index). Collision odds without the
  pool would be ~n^2/2^41. `line_sources(ids)` maps a
  hit's id back to path, locator, line number and whether its text is stored;
  library ids must stay below `2^62` (`USER_ID_BASE`).
- **Text per document:** `store_text` true keeps the line texts in the index
  (`doc_text`, read by `line_texts`: PDF pages); false indexes them without
  keeping them (Word-type files: the locator is the FastDocView paragraph
  number and the host reads the text from the file). The engine never reads
  `doc_text` itself: every check that needs a line's text (snippet locator,
  regex / cross-line checks without positions, hybrid lexical texts) takes
  it from the HOST per line id, as for a library line. `line_texts` gives
  `None` for a not-stored line, and `line_sources(...).stored` says which
  lines the host must supply, so a check is never skipped for a missing text.
- **Sets:** `LineIndex::attach_user_indexes(vec)` attaches any number of user
  indexes (`attach_user_index` = a set of one; C ABI `se_index_attach_users`;
  C# `UserSpaceIndexSet`). The search option `sources` picks them: `all`
  (default) = the index plus every attached one, `library` = the index alone,
  `user` = the user indexes of the set. "all" is ONE search over the union of
  every index's segments (tantivy `Searcher::union`): every option, cap,
  filter, count and BM25 statistic is global, exactly as on one combined index
  (a test compares hits, order, scores and counts with one combined index).
  **No library is needed:** a user index leads the set (it is a
  `LineIndex`) and the others are attached to it. Leading-`*`, fuzzy and
  substring expand through each index's own FM sidecar over its own
  dictionary, and ONE cap ranks the candidates of all as the walk does (FM
  rank, zero-width length, doc count summed over all, pinned typed word);
  hybrid BM25 scores over the union too. A user index is never re-sorted (its
  positions are its ids). Semantic search: the vector scan reads the library's
  set only (Otzaria embeds no user document), the hybrid session's lexical
  side reads the union. Cross-line matching covers user documents (a line
  continues only onto the next line of its own document); its per-line bits
  switch to sparse words for a range reaching the user ids, dense for the
  library. Every index of a set needs the library's options and a schema that
  extends its fields. Everything the engine writes stays in the index
  directories the host gives it.
- **Per-hit score (opt-in):** the search option `with_scores` (default off, free when off) gives
  every hit its BM25 score over the statistics of the WHOLE union searched (`Searcher`'s summed
  document counts, document frequencies and token counts, so a set of user indexes scores as one
  combined index: tested hit by hit), `SearchResult::scores()` / `se_search_copy_scores` /
  C# `PlacedHit.Score`. The order stays the requested one (catalog / generation); the hits are all
  collected first (no scan fast path), so the first hit arrives after the collection. Per query
  word: tantivy's BM25 (idf from the union, the line's field norm, the term frequency from the
  postings; 1 on an index without positions), summed over the words. A word that expands
  (wildcard, fuzzy, grammar, forms) scores as ONE synonym term (`SharedStatistics`: the matched
  terms' document frequencies summed, at most every document, and their frequencies in the line
  added), because tantivy gives expansions no BM25 of their own and per-term scores would let a
  word with many expansions outweigh one with few. A cross-line hit is scored on its first line;
  phrase alternatives (acronyms) are not scored. Not combined with `order: relevance` (Otzaria's
  own scores, which sort). `relevance::bm25_scores`.
- **C ABI** (version 38; 37 was): `se_user_index_create` / `_open` / `_handle` /
  `_close`, `se_index_attach_users`, `se_writer_put_document` (JSON `path`,
  `stamp`, `store_text`, `lines`; `key` is still read as `path`; a line is
  `text`, `locator`, `scope_key`, `no_cross`, unknown fields refused, ABI 49),
  `se_writer_delete_documents`, `se_index_documents`, `se_index_line_sources`,
  `se_index_line_texts`; search options `sources`, `path_prefixes`. Dart:
  `createUser` / `openUser` / `attachUserIndex` as before (JSON keys follow).
- **C#** (`SeforimSearch.Engine`, netstandard2.0; plain P/Invoke, own JSON,
  no reflection): `UserSpaceIndex.Create/Open` (+ `.Index` for writers, FM
  sidecar, search alone), `SeforimIndexWriter.PutDocument(path, stamp, lines,
  storeText)` / `DeleteDocuments(paths)`, `UserSpaceIndexSet(indexes)` with
  `Index` (search with `SearchOptions.PathPrefixes` / `Sources`),
  `Documents()`, `LineSources(ids)`, `LineTexts(ids)`; self-test
  `user index set` in the demo.
