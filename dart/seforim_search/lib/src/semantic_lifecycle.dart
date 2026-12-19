// The semantic session's lifecycle as Otzaria's engine exposes it (otzaria_search_engine
// 7.6.1 `semanticStatus`, `disableSemantic`, `retirePreviousSemanticGeneration`,
// `retirePreviousOpenedSemanticGeneration`, `compactSemanticVectors`): the open session is the
// index's open vector set and the artifact `openSemanticArtifact` opened on it.
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';

import 'package:ffi/ffi.dart';

import 'index.dart';
import 'native.dart';
import 'semantic.dart';
import 'semantic_artifact.dart';
import 'semantic_passages.dart';
import 'vector_set.dart';

/// Otzaria's `SemanticGenerationRetireReport`.
final class SemanticGenerationRetireReport {
  const SemanticGenerationRetireReport(this.generation, this.retired, this.retiredGeneration, this.bytesFreed);

  /// The live generation, which opened and stays.
  final int generation;

  /// Whether the fallback was given up; false when there was none (nothing changed).
  final bool retired;

  /// The generation given up; null when there was none, or its pointer did not read.
  final int? retiredGeneration;

  /// Bytes removed (a file a reader still maps on Windows stays and is not counted).
  final int bytesFreed;

  factory SemanticGenerationRetireReport.fromJson(Map<String, dynamic> j) => SemanticGenerationRetireReport(
      j['generation'] as int, j['retired'] as bool, j['retired_generation'] as int?, j['bytes_freed'] as int);
}

/// No session serves the vector set the call names (Otzaria's `notConfigured`).
class SemanticNotConfiguredException implements Exception {
  const SemanticNotConfiguredException(this.message);
  final String message;
  @override
  String toString() => 'SemanticNotConfiguredException: $message';
}

/// Otzaria's `retirePreviousSemanticGeneration(vectorsDir)` without an index: under the
/// set's lock (waited for up to a second) `CURRENT` is opened and every block verified, then
/// `PREVIOUS` and the files only it named are removed. Throws [SeforimEngineException]
/// ([vectorInstallErrorKind]: `missing` nothing installed, `corrupt` the live generation does
/// not open and the fallback is kept, `busy` an install or compaction runs) and
/// [SearchCancelledException]; nothing is changed by any of them. With [openedGeneration]
/// only when `CURRENT` is that generation (else `retired` false).
SemanticGenerationRetireReport retirePreviousVectorGeneration(String vectorsDir,
    {int? openedGeneration, SearchCancelToken? cancel}) {
  final n = SeforimNative.instance;
  return SemanticGenerationRetireReport.fromJson(jsonDecode(using((al) {
    final (d, dl) = utf8Native(vectorsDir, al);
    return n.takeString(n.vectorsRetirePrevious(d, dl, openedGeneration ?? -1, cancel?.handle ?? nullptr));
  })) as Map<String, dynamic>);
}

/// The semantic session lifecycle on an index, as Otzaria's `SearchEngine` has it.
extension SemanticLifecycle on SeforimIndex {
  /// Otzaria's `semanticStatus()` ([SemanticStatus.of]): `notConfigured` with no vector
  /// set open, else the open set's counts, library version, segments and compaction flag;
  /// `ready` once the query model of `openSemanticArtifact` is loaded too.
  SemanticStatus semanticStatus() {
    final info = vectorInfo();
    final artifact = openSemanticArtifactOf(this);
    final modelLoaded = artifact != null && !artifact.isClosed;
    if (info == null || Directory(info.path).existsSync()) return SemanticStatus.of(info, modelLoaded: modelLoaded);
    // A single `.oxv` opened alone has no set directory to read a model family from.
    return SemanticStatus.of(info, modelLoaded: modelLoaded, dirInfo: VectorsDirInfo(const {'present': false}));
  }

  /// Otzaria's `disableSemantic()`: closes the open session (the artifact's query model and
  /// the vector set); its files are untouched. Nothing open: nothing happens.
  void disableSemantic() {
    final artifact = openSemanticArtifactOf(this);
    if (artifact != null) {
      artifact.close();
    } else {
      closeVectors();
    }
  }

  /// Opens the set again when this index serves [vectorsDir] and not [generation].
  void _follow(String vectorsDir, int generation) {
    final info = vectorInfo();
    if (info != null && sameVectorsDir(info.path, vectorsDir) && info.generation != generation) {
      followArtifactVectors(this, openVectors(info.path));
    }
  }

  /// Otzaria's `retirePreviousSemanticGeneration(vectorsDir)` ([retirePreviousVectorGeneration]);
  /// this index, when it served the fallback, opens the live generation.
  SemanticGenerationRetireReport retirePreviousSemanticGeneration(String vectorsDir, {SearchCancelToken? cancel}) {
    final r = retirePreviousVectorGeneration(vectorsDir, cancel: cancel);
    if (r.retired) _follow(vectorsDir, r.generation);
    return r;
  }

  /// Otzaria's `retirePreviousOpenedSemanticGeneration(vectorsDir)`: the fallback is given up
  /// only when this index serves `CURRENT` of [vectorsDir] (the comparison, the verification
  /// and the removal under the set's lock); another `CURRENT` reports `retired` false.
  /// Throws [SemanticNotConfiguredException] when this index serves no set at [vectorsDir].
  SemanticGenerationRetireReport retirePreviousOpenedSemanticGeneration(String vectorsDir,
      {SearchCancelToken? cancel}) {
    final info = vectorInfo();
    if (info == null || !sameVectorsDir(info.path, vectorsDir)) {
      throw SemanticNotConfiguredException('no open vector set at $vectorsDir');
    }
    return retirePreviousVectorGeneration(vectorsDir, openedGeneration: info.generation, cancel: cancel);
  }

  /// Otzaria's `compactSemanticVectors(vectorsDir, liveLibraryVersion, policy, cancellation)`
  /// ([compactVectorSet]: [live] = the host's live library for `liveLibraryVersion`); this
  /// index, when it serves [vectorsDir], follows the set onto the new generation. A policy out
  /// of range throws `invalid` naming `policy.<option>`.
  VectorCompactionReport compactSemanticVectors(String vectorsDir,
      {VectorCompactionPolicy? policy, VectorLiveKeys? live, SearchCancelToken? cancel}) {
    final r = compactVectorSet(vectorsDir, policy: policy, live: live, cancel: cancel);
    if (r.compacted) _follow(vectorsDir, r.generation);
    return r;
  }
}
