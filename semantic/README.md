# semantic/

All of the engine's semantic (meaning-based) search lives here, apart from the full-text engine, so it can
move to its own repo later. Sources: Otzaria (`.oxv` vector sets, its query models), Pardes (Lucene vector
pack) and Zayit (planned: its vectors are not published yet; a Zayit library uses the Pardes pack, see
OTZARIA-DROP-IN.md).

- `seforim-vectors/`: vector sets (`.oxv`, Lucene/HNSW), the exact scan, install, compaction, retiring the
  fallback generation, coverage and covered books (with Otzaria's set key), chunker, fusion.
- `supported-models.json`: the models, recipes and formats the engine runs. The daily
  [model watch](../.github/workflows/model-watch.yml) opens an issue (label `unsupported-model`) when a source
  publishes something outside it.

- `otzaria-semantic/`: semantic search over the engine's line index (chunk-recipe columns, the lazy resolver,
  semantic-only search, Otzaria's hybrid session with its votes, `lexical_count` (per page), `grouping`, `order` (catalogue / generation) and metadata bonus, Otzaria's `semanticNearest`
  (`nearest.rs`), passage highlights).
- `semantic-query/`: the query model (Otzaria's model.json recipes, Pardes's pardes-model.json incl. joint
  models): tokenizer + ONNX Runtime (loaded from the host's library) -> query vector. C ABI `se_query_*`
  (ABI 59: queries, Otzaria's passage role, batches, query token counts; `se_semantic_artifact_check`, Otzaria's open-time identity check), C# `QueryModel` (queries), Dart `QueryModel` (all) and `openSemanticArtifact(vectorsDir, modelPath, modelIdentityJson, onnxRuntimePath:)` (vector set + model in one call, Otzaria's signature and identity check: every model.json identity field equal to the set's, the graph's `otzaria-onnx-package-v1` checksum among `query_packages` (`seforim-vectors` `model_package`), tokenizer and dims). Sessions as Otzaria's: `session.x64quantprecision` = 1 on x86-64 for Otzaria models (exact int8 products; without it AVX2 CPUs moved Meivin int8 vectors to cosine 0.987), KleidiAI off for text recipe 3. Parity: `semantic-query-parity.yml`, including Otzaria's own golden passage and query vectors (`semantic-query/tests/otzaria_golden.rs`, Meivin Round 2 int8).
- Dart `package:seforim_search/otzaria_semantic.dart` (`engine/bindings/dart/seforim_search/lib/src/otzaria/`): Otzaria's app layer on this
  engine: its `SemanticEngineBackend` contract (`SeforimSemanticEngineBackend`) and the model / vector lifecycle (catalog,
  release locator, downloads with SHA-256 and the zipped-file fallback, int8 / fp32, model switching, deltas, update
  frequency, staged import, disk-space and consent checks, legacy model folders); `search` returns Otzaria's
  `SemanticSearchResponse` shape.
  Tests: `otzaria-lifecycle.yml` (local fixtures, then live GitHub); catalog parity: `engine/bindings/dart/seforim_search/test/catalog_parity_test.dart` writes `semantic/fixtures/catalog-parity/cases.json` (regenerate with `SEFORIM_REGEN_CATALOG_PARITY=1`), which the app's C# check reads. See [OTZARIA-DROP-IN.md](OTZARIA-DROP-IN.md) rows 5-6.
- `ffi/`: the semantic C ABI (`se_vectors_*`, `se_semantic_search`, `se_hybrid_*`, `se_oxv_*`, `se_knn_*`, `se_query_*`,
  passage marks, chunk keys), compiled into engine-ffi through `#[path]` modules: one native library.
- Live end to end: [`semantic-live.yml`](../.github/workflows/semantic-live.yml) (weekly, on changes, dispatch) on
  Windows x64, Linux x64, macOS arm64, all real downloads: Otzaria's library, the catalog's recommended model and
  its newest vector release, installed and opened as Otzaria does (`openSemanticArtifact`), library lines must find
  themselves in semantic / hybrid search (Dart demo `semantic-live`), then the same searches from Rust straight
  through the C ABI from the Dart leg's replay (`engine/bindings/ffi/engine-ffi/tests/live_otzaria.rs`: same query vectors, same
  hits); Pardes's pack 8 against KitveiHakodesh's reference hits through the C ABI from Rust
  (`engine/bindings/ffi/engine-ffi/tests/live_pardes.rs`) and from Dart (`engine/bindings/dart/seforim_search/test/live_pardes_test.dart`).
  Zayit ships no vectors of its own (its library uses the Pardes pack).
