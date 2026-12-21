/// Dart binding for the seforim_search_native Hebrew full-text engine.
///
/// Mirrors the C# package `KitveiHakodesh.Search`: [SeforimIndex],
/// [IndexWriter], [SearchSession] and the request/result models.
library;

export 'models.dart';
export 'index_format.dart';
export 'native.dart' show SeforimNative, SeforimEngineException, NativeAbiMismatchException, seforimAbiVersion, SearchCancelledException, StaleResumeException, indexNeedsRebuildPrefix, isIndexNeedsRebuild;
export 'index.dart' hide writerResortAndCloseAt;
export 'session.dart';
export 'documents.dart';
export 'async_search.dart';
export 'regex_text.dart';

export 'lexicon_text.dart';
export 'translation_lexicon.dart';
