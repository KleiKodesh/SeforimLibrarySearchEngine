/// Dart binding for the seforim_search_native Hebrew full-text engine.
///
/// Mirrors the C# package `SeforimSearch.Engine`: [SeforimIndex],
/// [IndexWriter], [SearchSession] and the request/result models.
library;

export 'src/models.dart';
export 'src/index_format.dart';
export 'src/native.dart' show SeforimNative, SeforimEngineException, SeforimErrorCode, NativeAbiMismatchException, seforimAbiVersion, SearchCancelledException, StaleResumeException, indexNeedsRebuildPrefix, isIndexNeedsRebuild, isIndexFromNewerEngine;
export 'src/index.dart' hide writerResortAndCloseAt;
export 'src/session.dart';
export 'src/documents.dart';
export 'src/async_search.dart';
export 'src/semantic.dart' hide hybridStep, hybridPageFromJson, hybridWindowFromJson;
export 'src/semantic_passages.dart';
export 'src/vector_set.dart';
export 'src/query_model.dart';
export 'src/vector_knn.dart';
export 'src/semantic_artifact.dart' hide followArtifactVectors;
export 'src/semantic_nearest.dart';
export 'src/semantic_lifecycle.dart';
export 'src/meivin_embedder.dart';
export 'src/meivin_tokenizer.dart';
export 'src/otzaria_text.dart';

export 'src/lexical/lexicon_text.dart';
export 'src/lexical/translation_lexicon.dart';
