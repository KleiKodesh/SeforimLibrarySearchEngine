/// Otzaria's semantic search layer on this engine: the `SemanticEngineBackend`
/// contract and its implementation, and the model / vector lifecycle (catalog,
/// release locator, downloads with SHA-256, int8 / fp32, model switching,
/// deltas, update frequency, staged import). A host written against Otzaria's
/// app layer switches by importing this library.
library;

export 'src/otzaria/semantic_failure.dart';
export 'src/otzaria/semantic_models.dart';
export 'src/otzaria/semantic_catalog.dart';
export 'src/otzaria/semantic_release_locator.dart';
export 'src/otzaria/semantic_download.dart';
export 'src/otzaria/semantic_engine_models.dart';
export 'src/otzaria/semantic_lifecycle.dart';
export 'src/otzaria/semantic_engine_backend.dart';
export 'src/otzaria/semantic_search_response.dart';
export 'src/otzaria/semantic_zip.dart';
export 'src/otzaria/semantic_disk.dart';
