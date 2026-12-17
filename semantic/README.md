# semantic/

All of the engine's semantic (meaning-based) search lives here, apart from the full-text engine, so it can
move to its own repo later. Sources: Otzaria (`.oxv` vector sets, its query models), Pardes (Lucene vector
pack) and Zayit (Lucene vectors in its library bundle).

- `seforim-vectors/`: vector sets (`.oxv`, Lucene/HNSW), the exact scan, install, chunker, fusion.
- `supported-models.json`: the models, recipes and formats the engine runs. The daily
  [model watch](../.github/workflows/model-watch.yml) opens an issue (label `unsupported-model`) when a source
  publishes something outside it.

Still elsewhere, to be moved here: the semantic parts of `otzaria-compat` (resolver, chunk columns, hybrid
fusion, passage highlights) and the semantic FFI glue in `engine-ffi`.
