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
| 1 | `openSemanticArtifact(vectorsDir, modelPath, identityJson, onnxRuntimePath)`: vectors + query model in one call; `semanticEmbed(texts, asPassage)` (batch, passage role); `semanticQueryTokens(texts)` | `se_vectors_open`; query model = `semantic/semantic-query`, C ABI `se_query_*` (ABI 58): `se_query_embed` / `se_query_embed_batch` (query or passage role, Otzaria's recipes for text versions 1-4 and normalizations 1 / 2 / 4, passages capped at `max_tokens`, a role-capped model's passages on `document.fp32.onnx` as Otzaria's passage package), `se_query_tokens_batch`, `se_query_token_counts` (`semanticQueryTokens`); Dart `QueryModel.embedBatch(asPassage:)` / `tokensBatch` / `queryTokenCounts`; C# binds queries only (the app embeds no passages). Checked against Otzaria's recipe.rs / official_index.rs; passage vectors vs each model's published contract in `semantic-query-parity.yml` (Otzaria publishes no passage encoder, so this reference, `tools/passage_reference.py`, is ours: built from `INFERENCE_CONTRACT.json` / the published cleaner, not independent of Otzaria's code); the C ABI and Dart `QueryModel` tests run there on real Meivin and Daas on Windows, Linux x64 and macOS arm64 ; Dart `SeforimIndex.openSemanticArtifact(vectorsPath, modelDirectory, graph:, onnxRuntimePath:)` opens both in one call (`SemanticArtifact`: set + model, one `close`; the model's dims must equal the set's, nothing left open on any failure; composed from the two C calls, so no C ABI change) | done. Pardes model folders embed queries only: Pardes publishes no passage role and Otzaria never opens a Pardes model, so this is outside the drop-in |
| 2 | `searchSemanticWithLexicalCount(query, facets, limit, offset, lexicalMode, fuzzyMaxDistance, retrievalMode, grouping, matchNikud, matchTaamim, ranking, votes, paginationSessionId, order)`; `endSemanticSession(id)` | `se_hybrid_open/page/window`, Dart `HybridSession` | partial: `votes`, `order`, `lexicalCount`, general `facets`, engine-side `grouping`, string session ids |
| 3 | `semanticNearest(input)` | none (only `se_knn_search`, Pardes Lucene) | missing |
| 4 | `semanticCoveredBooks` + `coveredBooksStamp`; `retirePreviousOpenedSemanticGeneration`; `semanticStatus` / `disableSemantic` state model; `compactSemanticVectors` in Dart | coverage is host-fed per book; `se_vectors_info` / `se_vectors_close`; `se_vectors_compact` (C#) | missing / partial |
| 5 | Model and vector lifecycle (app repository layer): catalog reader, release locator, download + sha256, int8/fp32 choice, model switching, delta chain, update frequency, staged import, `.oxv.zst` expand | `se_oxv_expand`, `se_vectors_install`, `supported-models.json` (model watch) | missing: a Dart layer here (semantic/), shared with the C# app's flows |
| 6 | Dart API shaped like `SemanticEngineBackend` | Dart package `dart/seforim_search` | missing: an adapter-compatible surface |
| 7 | Same vectors on every platform; Daas query vectors identical | parity workflow `semantic-query-parity.yml`: Windows (queries vs C# and Otzaria's Daas encoder, passages, Pardes), Linux x64 / arm64, macOS arm64, Windows arm64 (Daas queries vs Otzaria's encoder, Pardes queries vs its reference + C ABI, passages, C ABI, Dart; onnxruntime 1.28.0) | Pardes's int8 graph on ARM64 rounds differently: cosine floor 0.98 there (worst 0.9835), ids equal |

Already the same (fields not yet diffed one by one): `semanticVectorsInfo`, `installSemanticVectors` (base +
delta, cancel), `verifySemanticVectors`, semantic-only search (with `otzariaCompat`), ranking options
(`seforim_vectors::fusion`), `semanticPassageHighlights`, cancellation.
Not ours to build (app plumbing): plugin API, search history, BLoCs / UI.
