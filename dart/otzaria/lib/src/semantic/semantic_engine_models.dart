/// The request / result types of [SemanticEngineBackend], with Otzaria's
/// names and fields (its app's `semantic_engine_models.dart`).
library;

import 'package:otzaria/src/semantic/semantic_failure.dart';

enum SemanticBackendState { notInBuild, notConfigured, ready, other }

/// The session's state; [rawState] is the engine's state name.
class SemanticBackendStatus {
  const SemanticBackendStatus({
    required this.state,
    required this.rawState,
    this.errorKind,
    this.lastError,
    this.vectorsLibraryVersion,
    this.vectorSegments = 0,
    this.needsCompaction = false,
  });

  final SemanticBackendState state;
  final String rawState;
  final SemanticFailureKind? errorKind;
  final String? lastError;
  final int? vectorsLibraryVersion;
  final int vectorSegments;
  final bool needsCompaction;

  static const notInBuild = SemanticBackendStatus(
      state: SemanticBackendState.notInBuild,
      rawState: 'notInBuild',
      errorKind: SemanticFailureKind.featureNotInBuild);
}

class SemanticSegmentSummary {
  const SemanticSegmentSummary(
      {required this.id,
      required this.kind,
      required this.fromLibraryVersion,
      required this.toLibraryVersion,
      required this.sizeBytes});
  final String id, kind;
  final int fromLibraryVersion, toLibraryVersion, sizeBytes;
}

/// What a vectors directory holds (its small files only).
class SemanticVectorsSummary {
  const SemanticVectorsSummary({
    required this.present,
    this.identityDigest = '',
    this.modelFamilyId = '',
    this.libraryVersion = 0,
    this.libraryReleaseTag = '',
    this.generation = 0,
    this.segments = const [],
    this.bytesOnDisk = 0,
    this.needsCompaction = false,
    this.recoveredFromPrevious = false,
  });
  final bool present;
  final String identityDigest, modelFamilyId, libraryReleaseTag;
  final int libraryVersion, generation, bytesOnDisk;
  final List<SemanticSegmentSummary> segments;
  final bool needsCompaction;

  /// CURRENT did not read; the PREVIOUS generation was used.
  final bool recoveredFromPrevious;

  static const absent = SemanticVectorsSummary(present: false);
}

/// One release segment to install into [vectorsDir].
class SemanticInstallRequest {
  const SemanticInstallRequest({
    required this.vectorsDir,
    required this.segmentPath,
    required this.manifestJson,
    required this.publishedManifestSha256,
    required this.modelIdentityJson,
  });
  final String vectorsDir, segmentPath, manifestJson, modelIdentityJson;
  final String? publishedManifestSha256;
}

class SemanticInstallSummary {
  const SemanticInstallSummary({
    required this.kind,
    required this.libraryVersion,
    required this.segments,
    required this.bytesOnDisk,
    required this.needsCompaction,
    required this.alreadyApplied,
  });
  final String kind;
  final int libraryVersion, segments, bytesOnDisk;
  final bool needsCompaction, alreadyApplied;
}

class SemanticCoverageSummary {
  const SemanticCoverageSummary({
    required this.liveKeyedLines,
    required this.coveredLines,
    required this.booksLive,
    required this.booksCovered,
    required this.vectorsLibraryVersion,
    required this.ratio,
  });
  final int liveKeyedLines, coveredLines, booksLive, booksCovered, vectorsLibraryVersion;
  final double ratio;
}

class SemanticCoveredBooksSummary {
  const SemanticCoveredBooksSummary({required this.filePaths, required this.setKey, this.recoveredFromPrevious = false});
  final List<String> filePaths;
  final String setKey;
  final bool recoveredFromPrevious;
}

/// Opens [vectorsDir] with the model whose graph is [modelPath].
class SemanticOpenRequest {
  const SemanticOpenRequest(
      {required this.vectorsDir, required this.modelPath, required this.modelIdentityJson, this.onnxRuntimePath});
  final String vectorsDir, modelPath, modelIdentityJson;
  final String? onnxRuntimePath;
}

enum SemanticFusion { weighted, rrf, adaptive }

/// Otzaria's ranking settings; [toEngineProfile] is the engine's `RankingProfile`.
class SemanticRankingConfig {
  const SemanticRankingConfig({
    this.fusion = SemanticFusion.rrf,
    this.rrfK = 60,
    this.alphaOverride,
    this.alphaQuotedPhrase = 1.0,
    this.alphaExactReference = 0.85,
    this.alphaShort = 0.7,
    this.alphaMixed = 0.5,
    this.alphaConceptual = 0.3,
    this.alphaUnknown = 0.5,
    this.bm25SaturationK = 10.0,
    this.semanticThreshold = 0.55,
    this.agreementBonus = 0.1,
    this.phraseMatchBonus = 0.0,
    this.rareTermBonus = 0.0,
    this.sectionCoverageBonus = 0.0,
    this.duplicatePenalty = 0.0,
    this.metadataRankingEnabled = false,
    this.candidateWindowMultiplier = 2.0,
    this.foundationalBonus = 0.002,
    this.foundationalCandidateShare = 0.5,
    this.windowPenalty = 0.04,
  });

  final SemanticFusion fusion;
  final int rrfK;
  final double? alphaOverride;
  final double alphaQuotedPhrase, alphaExactReference, alphaShort, alphaMixed, alphaConceptual, alphaUnknown;
  final double bm25SaturationK, semanticThreshold, agreementBonus, phraseMatchBonus, rareTermBonus;
  final double sectionCoverageBonus, duplicatePenalty, candidateWindowMultiplier;
  final bool metadataRankingEnabled;
  final double foundationalBonus, foundationalCandidateShare, windowPenalty;

  /// Otzaria's snapshot map (camelCase), for its feedback snapshots.
  Map<String, Object?> toSnapshotMap() => {
        'fusionStrategy': fusion.name,
        'rrfK': rrfK,
        'alphaOverride': alphaOverride,
        'alphaByQueryType': {
          'quotedPhrase': alphaQuotedPhrase,
          'exactReference': alphaExactReference,
          'short': alphaShort,
          'mixed': alphaMixed,
          'conceptual': alphaConceptual,
          'unknown': alphaUnknown,
        },
        'bm25SaturationK': bm25SaturationK,
        'semanticThreshold': semanticThreshold,
        'agreementBonus': agreementBonus,
        'phraseMatchBonus': phraseMatchBonus,
        'rareTermBonus': rareTermBonus,
        'sectionCoverageBonus': sectionCoverageBonus,
        'duplicatePenalty': duplicatePenalty,
        'metadataRankingEnabled': metadataRankingEnabled,
        'candidateWindowMultiplier': candidateWindowMultiplier,
        'foundationalBonus': foundationalBonus,
        'foundationalCandidateShare': foundationalCandidateShare,
        'windowPenalty': windowPenalty,
      };

  /// The engine's ranking profile fields (snake_case, as the C ABI documents).
  Map<String, Object?> toEngineProfile() => {
        'fusion_strategy': switch (fusion) {
          SemanticFusion.rrf => {'strategy': 'rrf', 'k': rrfK},
          SemanticFusion.weighted => {'strategy': 'weighted'},
          SemanticFusion.adaptive => {'strategy': 'adaptive'},
        },
        'alpha_override': alphaOverride,
        'alpha_by_query_type': {
          'quoted_phrase': alphaQuotedPhrase,
          'exact_reference': alphaExactReference,
          'short': alphaShort,
          'mixed': alphaMixed,
          'conceptual': alphaConceptual,
          'unknown': alphaUnknown,
        },
        'bm25_saturation_k': bm25SaturationK,
        'semantic_threshold': semanticThreshold,
        'agreement_bonus': agreementBonus,
        'phrase_match_bonus': phraseMatchBonus,
        'rare_term_bonus': rareTermBonus,
        'section_coverage_bonus': sectionCoverageBonus,
        'duplicate_penalty': duplicatePenalty,
        'metadata_ranking_enabled': metadataRankingEnabled,
        'candidate_window_multiplier': candidateWindowMultiplier,
        'foundational_bonus': foundationalBonus,
        'foundational_candidate_share': foundationalCandidateShare,
        'window_penalty': windowPenalty,
      };
}
