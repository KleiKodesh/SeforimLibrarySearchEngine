// Otzaria's typed layer over the engine's thin API: the line index, writer,
// search session, async worker and the semantic objects.
export 'models.dart';
export 'errors.dart';
export 'index.dart' hide rawText, rawRow;
export 'async_search.dart';
export 'scope_keys.dart' show ScopeKeyRule;
export '../semantic/semantic.dart' hide hybridStep, hybridPageFromJson, hybridWindowFromJson;
export '../semantic/semantic_passages.dart';
export '../semantic/vector_set.dart';
export '../semantic/query_model.dart';
export '../semantic/semantic_artifact.dart' hide followArtifactVectors;
export '../semantic/semantic_nearest.dart';
export '../semantic/vector_lifecycle.dart';
export '../semantic/meivin_embedder.dart';
export '../semantic/meivin_tokenizer.dart';
export '../semantic/semantic_models.dart';
