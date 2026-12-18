# Otzaria drop-in: what Otzaria uses today vs this engine

Requirement (user, 2026-12-17): this engine's semantic search must be a drop-in replacement for what the Otzaria
app uses today: exact same functionality and usage. Audit of Otzaria `dev` (2026-12-17), mapped from the app's
Dart adapter calls. Otzaria's engine-side Rust (otzaria_search_engine 7.6.1, otzaria-semantic-search) was not
read yet: re-check each row against it before closing it.

## How Otzaria reaches semantic search

The Flutter app calls only the pub package `otzaria_search_engine` (7.6.1, Rust over flutter_rust_bridge), which
has the semantic code built in. App layer: `lib/semantic_search/`: `engine/semantic_engine_backend.dart`
(interface `SemanticEngineBackend`), `engine/onnx_semantic_engine_adapter.dart` (the implementation), the
repository (`repository/semantic_search_repository.dart`: model releases, downloads, staged import, compaction,
retirement, update frequency), catalog / download / release / settings stores, BLoCs, `onnx_runtime_locator.dart`,
plugin bridge (`lib/plugins/bridge/plugin_semantic_*.dart`). Catalog: `assets/semantic/catalog.json` (schema 1,
recommended `daas-p256-e4l8-v2`, int8 and fp32 query packages). Platforms: Windows x64/arm64, Linux x64/arm64,
macOS arm64 14+; not Android / iOS. ONNX Runtime runs inside the engine: the app passes `modelPath`,
`modelIdentityJson`, `onnxRuntimePath` to `openSemanticArtifact`.

## Gaps (priority order)

| # | Otzaria call today | Ours | Status |
|---|---|---|---|
| 1 | `openSemanticArtifact(vectorsDir, modelPath, identityJson, onnxRuntimePath)`: vectors + query model in one call; `semanticEmbed(texts, asPassage)` (batch, passage role); `semanticQueryTokens(texts)` | `se_vectors_open`; query model = `semantic/semantic-query`, C ABI `se_query_*`: `se_query_embed` / `se_query_embed_batch` (query or passage role, Otzaria's recipes for text versions 1-4 and normalizations 1 / 2 / 4, passages capped at `max_tokens`, a role-capped model's passages on `document.fp32.onnx` as Otzaria's passage package), `se_query_tokens_batch`, `se_query_token_counts` (`semanticQueryTokens`); sessions as Otzaria's `onnx_backend.rs` (`session.x64quantprecision` on x86-64, KleidiAI off for recipe 3). Dart `SeforimIndex.openSemanticArtifact(vectorsDir, modelPath, modelIdentityJson, onnxRuntimePath:)` = Otzaria's signature, with its identity check in `se_semantic_artifact_check` (ABI 59; read against Otzaria's API_DOCUMENTATION.md and README: every model.json identity field equal to the set's, the loaded graph's `otzaria-onnx-package-v1` checksum among both `query_packages` lists, tokenizer.json = `tokenizer_checksum`, dims = `embedding_dim` = the set's; nothing left open on failure). C# binds queries only (the app embeds no passages, opens no artifact). Tests: Rust unit (package checksum incl. external data, every mismatch), real-model C ABI test (our checksum is one Otzaria published in model.json; a set of the model's identity opens, tampered ones fail), Dart success and failure paths on real Meivin and Daas; passages and queries vs Otzaria's own golden vectors (its Python onnxruntime reference, Meivin Round 2 int8: token ids exact, cosine >= 0.995, Otzaria's own cross-machine int8 bound) and vs each model's published contract, in `semantic-query-parity.yml` on Windows, Linux x64 / arm64, macOS arm64, Windows arm64 | done. Not mirrored: Otzaria's `scanThreads` at open (ours is per search, `threads`); its `pooling` check against the graph (pooling is compared with the set's identity only); a single `.oxv` (no identity) is refused, as Otzaria opens set directories only. Pardes model folders embed queries only (outside the drop-in) |
| 2 | `searchSemanticWithLexicalCount(query, facets, limit, offset, lexicalMode, fuzzyMaxDistance, retrievalMode, grouping, matchNikud, matchTaamim, ranking, votes, paginationSessionId, order)`; `endSemanticSession(id)` | `se_hybrid_open/page/window`, Dart `HybridSession` | partial: `votes`, `order`, `lexicalCount`, general `facets`, engine-side `grouping`, string session ids |
| 3 | `semanticNearest(input)` | none (only `se_knn_search`, Pardes Lucene) | missing |
| 4 | `semanticCoveredBooks` + `coveredBooksStamp`; `retirePreviousOpenedSemanticGeneration`; `semanticStatus` / `disableSemantic` state model; `compactSemanticVectors` in Dart | coverage is host-fed per book; `se_vectors_info` / `se_vectors_close`; `se_vectors_compact` (C#) | missing / partial |
| 5 | Model and vector lifecycle (app repository layer): catalog reader, release locator, download + sha256, int8/fp32 choice, model switching, delta chain, update frequency, staged import, `.oxv.zst` expand | `se_oxv_expand`, `se_vectors_install`, `supported-models.json` (model watch) | missing: a Dart layer here (semantic/), shared with the C# app's flows |
| 6 | Dart API shaped like `SemanticEngineBackend` | Dart package `dart/seforim_search` | missing: an adapter-compatible surface |
| 7 | Same vectors on every platform; Daas query vectors identical | parity workflow `semantic-query-parity.yml`: Windows (queries vs C# and Otzaria's Daas encoder, passages, Pardes), Linux x64 / arm64, macOS arm64, Windows arm64 (Daas queries vs Otzaria's encoder, Pardes queries vs its reference + C ABI, passages, C ABI, Dart; onnxruntime 1.28.0); every leg also runs the full Rust tests of semantic-query, seforim-vectors and otzaria-semantic | Pardes's int8 graph on ARM64 rounds differently: cosine floor 0.98 there (worst 0.9835), ids equal; Otzaria models now run with Otzaria's session entries (exact x86 int8), so Meivin int8 matches Otzaria's golden on x86 (was cosine 0.987) |

Already the same (fields not yet diffed one by one): `semanticVectorsInfo`, `installSemanticVectors` (base +
delta, cancel), `verifySemanticVectors`, semantic-only search (with `otzariaCompat`), ranking options
(`seforim_vectors::fusion`), `semanticPassageHighlights`, cancellation.
Not ours to build (app plumbing): plugin API, search history, BLoCs / UI.

## Zayit (tandem only, open)

Zayit's own dense search (its `HybridSearchEngine` add-on) is not supported, because nothing of it is public to
read or test against (checked 2026-12-18): the newest SeforimLibrary release (v3-20261012193827, bundle manifest
`formatVersion` 1) and Zayit v0.6.14 ship no vectors and no model; Zayit's model is in a private package
(`io.github.kdroidfilter:seforim-semantic`, the int8 model inside its jar), and the "v5" bundle with vectors is
built from private releases and not published. Until then a Zayit library is searched with the Pardes pack (same
SeforimLibrary line ids). The model watch (`check_zayit`) opens an issue when a Zayit release ships a model or
vectors; support goes in here then. Not to be confused with `ArieLLL123/judaic-semantic-round2-onnx-zayit`, a model
family in Otzaria's catalog: that one is an Otzaria model, switched to like any catalog model.
