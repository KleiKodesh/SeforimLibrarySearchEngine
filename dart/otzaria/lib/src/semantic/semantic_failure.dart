/// Failures of the Otzaria-shaped semantic layer: the same kinds, in the same
/// order, as Otzaria's app `SemanticFailureKind`, so a host switching its
/// import keeps its `switch` statements.
library;

enum SemanticFailureKind {
  // Kinds the engine reports (Otzaria's `SemanticErrorKind` names).
  notConfigured,
  featureNotInBuild,
  artifactMissing,
  artifactCorrupt,
  artifactIncompatible,
  artifactNotPublished,
  insufficientDiskSpace,
  modelMissing,
  tokenizerMissing,
  modelInvalid,
  modelIdentityMismatch,
  onnxRuntimeMissing,
  onnxRuntimeUnusable,
  backendNotInBuild,
  sessionConflict,
  readOnlySession,
  reindexRequired,
  queryFailed,
  cancelled,
  invalidInput,
  internal,
  vectorsBusy,
  // Kinds of the lifecycle layer (downloads, releases, catalog).
  consentRequired,
  offline,
  network,
  rateLimited,
  checksumMismatch,
  releaseMalformed,
  modelSourceNotConfigured,
  libraryVersionUnknown,
  notReady,
  unsupportedRelease,
  releaseUnverified,
  libraryMoving;

  /// True for the kinds the engine itself reports.
  bool get isEngineKind => index <= vectorsBusy.index;

  /// The kind an engine error name stands for; unknown names are [internal].
  static SemanticFailureKind fromEngineName(String name) {
    for (final kind in values) {
      if (kind.isEngineKind && kind.name == name) return kind;
    }
    return internal;
  }
}

/// A failed semantic operation. [cancelled] is not a failure the user sees.
class SemanticFailure implements Exception {
  const SemanticFailure(this.kind, [this.message = '', this.field]);
  final SemanticFailureKind kind;
  final String message;

  /// The identity / manifest field that disagreed, when one did.
  final String? field;

  @override
  String toString() => 'SemanticFailure(${kind.name}${field == null ? '' : ', $field'}): $message';
}

/// Cancels a running operation; listeners run once, on [cancel].
class SemanticCancelHandle {
  bool _cancelled = false;
  final List<void Function()> _listeners = [];

  bool get isCancelled => _cancelled;

  void cancel() {
    if (_cancelled) return;
    _cancelled = true;
    final listeners = List.of(_listeners);
    _listeners.clear();
    for (final l in listeners) {
      l();
    }
  }

  /// Runs [listener] on cancel (now, when already cancelled); returns its remover.
  void Function() onCancel(void Function() listener) {
    if (_cancelled) {
      listener();
      return () {};
    }
    _listeners.add(listener);
    return () => _listeners.remove(listener);
  }

  /// Throws a [SemanticFailureKind.cancelled] failure when cancelled.
  void throwIfCancelled() {
    if (_cancelled) throw const SemanticFailure(SemanticFailureKind.cancelled);
  }
}

/// A background job that a foreground one may preempt (a preempted call is cancelled).
class SemanticBackgroundCall extends SemanticCancelHandle {
  bool _preempted = false;
  bool get preempted => _preempted;

  void preempt() {
    if (isCancelled) return;
    _preempted = true;
    cancel();
  }
}
