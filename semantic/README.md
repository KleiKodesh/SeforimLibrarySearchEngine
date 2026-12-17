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
- `ffi/`: the semantic C ABI (`se_vectors_*`, `se_semantic_search`, `se_hybrid_*`, `se_oxv_*`, `se_knn_*`,
  passage marks, chunk keys), compiled into engine-ffi through `#[path]` modules: one native library.
