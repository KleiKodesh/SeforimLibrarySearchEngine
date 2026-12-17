# semantic/

All of the engine's semantic (meaning-based) search lives here, apart from the full-text engine, so it can
move to its own repo later. Sources: Otzaria (`.oxv` vector sets, its query models), Pardes (Lucene vector
pack) and Zayit (Lucene vectors in its library bundle).

- `seforim-vectors/`: vector sets (`.oxv`, Lucene/HNSW), the exact scan, install, chunker, fusion.
- `supported-models.json`: the models, recipes and formats the engine runs. The daily
  [model watch](../.github/workflows/model-watch.yml) opens an issue (label `unsupported-model`) when a source
  publishes something outside it.

- `otzaria-semantic/`: semantic search over the engine's line index (chunk-recipe columns, the lazy resolver,
  semantic-only search, Otzaria's hybrid session, passage highlights).
- `semantic-query/`: the query model (Otzaria's model.json recipes, Pardes's pardes-model.json incl. joint
  models): tokenizer + ONNX Runtime (loaded from the host's library) -> query vector. C ABI `se_query_*`
  (ABI 58: queries, Otzaria's passage role, batches, query token counts), C# `QueryModel` (queries), Dart `QueryModel` (all) and `openSemanticArtifact` (vector set + model in one call, as Otzaria's). Parity: `semantic-query-parity.yml`.
- `ffi/`: the semantic C ABI (`se_vectors_*`, `se_semantic_search`, `se_hybrid_*`, `se_oxv_*`, `se_knn_*`, `se_query_*`,
  passage marks, chunk keys), compiled into engine-ffi through `#[path]` modules: one native library.
