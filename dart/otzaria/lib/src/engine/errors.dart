// Otzaria's typed errors over the engine's EngineError, and loading.
import 'dart:io';

import 'package:seforim_search/seforim_search.dart';

/// The kind of an engine error.
enum SeforimErrorCode {
  none,
  other,
  cancelled,
  staleResume,

  /// The index on disk is of a format / schema this engine does not read: rebuild it.
  needsRebuild,

  /// The index was written by a newer engine: never rebuild or delete it.
  newerEngine;

  static SeforimErrorCode fromNative(int code) => code >= 0 && code < values.length ? values[code] : other;
}

/// An engine failure.
class SeforimEngineException implements Exception {
  SeforimEngineException(this.message, [this.code = SeforimErrorCode.other]);
  final String message;
  final SeforimErrorCode code;
  @override
  String toString() => 'SeforimEngineException: $message';
}

/// A cancelled search or call.
class SearchCancelledException extends SeforimEngineException {
  SearchCancelledException(String message) : super(message, SeforimErrorCode.cancelled);
  @override
  String toString() => 'SearchCancelledException: $message';
}

/// A resume found the index changed since the first page: restart.
class StaleResumeException extends SeforimEngineException {
  StaleResumeException(String message) : super(message, SeforimErrorCode.staleResume);
  @override
  String toString() => 'StaleResumeException: $message';
}

const String indexNeedsRebuildPrefix = 'index needs rebuild: ';

bool isIndexFromNewerEngine(Object error) =>
    error is SeforimEngineException && error.code == SeforimErrorCode.newerEngine;

bool isIndexNeedsRebuild(Object error) =>
    error is SeforimEngineException && error.code == SeforimErrorCode.needsRebuild;

/// [e] as the typed exception.
SeforimEngineException typed(EngineError e) => switch (e.code) {
      EngineError.cancelled => SearchCancelledException(e.message),
      EngineError.staleResume => StaleResumeException(e.message),
      _ => SeforimEngineException(e.message, SeforimErrorCode.fromNative(e.code)),
    };

/// Runs [body], turning an [EngineError] into the typed exception.
T guard<T>(T Function() body) {
  try {
    return body();
  } on EngineError catch (e) {
    throw typed(e);
  }
}

/// Loading the engine (the path is passed to worker isolates so they load
/// the same library and share its handles).
abstract final class SeforimNative {
  static String? _path;

  /// The path given to the last [load] (null = the engine's default lookup).
  static String? get path => _path;

  static void load([String? path]) {
    _path = path ?? _path;
    guard(() => Engine.load(_path));
  }

  /// The platform's file name of the native library.
  static String get defaultFileName => Platform.isWindows
      ? 'seforim_search_native.dll'
      : Platform.isMacOS
          ? 'libseforim_search_native.dylib'
          : 'libseforim_search_native.so';
}
