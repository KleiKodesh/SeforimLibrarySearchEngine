/// Otzaria's `SemanticEngineBackend` contract, and its implementation on this
/// engine: a host written against Otzaria's backend switches by changing its
/// import. Every method throws [SemanticFailure] when it fails; a cancelled
/// [SemanticCancelHandle] ends it with [SemanticFailureKind.cancelled].
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:seforim_search/src/index.dart';
import 'package:seforim_search/src/native.dart';
import 'package:seforim_search/src/query_model.dart';
import 'package:seforim_search/src/semantic.dart';
import 'package:seforim_search/src/semantic_artifact.dart';
import 'package:seforim_search/src/semantic_lifecycle.dart';
import 'package:seforim_search/src/semantic_nearest.dart';
import 'package:seforim_search/src/semantic_passages.dart';
import 'package:seforim_search/src/vector_set.dart';
import 'package:otzaria/src/semantic/semantic_engine_models.dart';
import 'package:otzaria/src/semantic/semantic_failure.dart';
import 'package:otzaria/src/semantic/semantic_search_response.dart';

/// A hybrid or semantic-only search (the fields of Otzaria's
/// `SemanticSearchRequest` this engine runs).
class SemanticSearchRequest {
  const SemanticSearchRequest({
    required this.query,
    this.limit = 20,
    this.offset = 0,
    this.retrievalMode = HybridRetrieval.hybrid,
    this.lexicalMode = HybridLexicalMode.fuzzy,
    this.fuzzyMaxDistance = 0,
    this.matchNikud = false,
    this.matchTaamim = false,
    this.books,
    this.foundationalBooks,
    this.paginationSessionId,
    this.votes = const [],
    this.lexicalCount = true,
    this.facets = const [],
    this.grouping,
    this.order = HybridOrder.relevance,
  });
  final String query;
  final int limit, offset, fuzzyMaxDistance;
  final HybridRetrieval retrievalMode;
  final HybridLexicalMode lexicalMode;
  final bool matchNikud, matchTaamim;

  /// Only these books (book ids); null = all.
  final List<int>? books;

  /// The host's foundational books (Otzaria's `/base` facet).
  final List<int>? foundationalBooks;

  /// Pages of one result list share this id (closed by `endResultSession`);
  /// null = a one-off search.
  final String? paginationSessionId;

  /// Otzaria's `votes`: the user's marks on lines, with each line's plain text
  /// (the host reads it). The search runs with the query moved toward the
  /// relevant ones ([SemanticArtifactSearch.votedQuery]); when they change on
  /// a session, the results not shown yet are ranked again.
  final List<SemanticVoteText> votes;

  /// Otzaria's `lexicalCount`: false lets a semantic-only search skip its
  /// lexical count ([HybridMeta.lexicalCountSkipped]); a later page of the
  /// same list may turn it on (it then counts, once).
  final bool lexicalCount;

  /// Otzaria's `facets` (category paths such as `/base`): the search is
  /// limited to the books the host's [SemanticFacetBooks] gives for them
  /// (with [books], their intersection); with metadata ranking on
  /// (`metadata_ranking_enabled`), they also feed the era / category signals
  /// ([SemanticBookMetadata]).
  final List<String> facets;

  /// Otzaria's `grouping` (null: every line its own result).
  final HybridGrouping? grouping;

  /// Otzaria's `order`: catalogue / generation order the whole set by the
  /// book ranks the host's [SemanticBookRanks] gives.
  final HybridOrder order;
}

/// The books of Otzaria's facet filter for [facets] (the host's catalog decides
/// which books a facet path holds, as Otzaria's index facets do).
typedef SemanticFacetBooks = FutureOr<List<int>> Function(List<String> facets);

/// Each book's rank for [order] (book id -> rank: the host's catalogue or
/// generation table, Otzaria's book order mapping).
typedef SemanticBookRanks = FutureOr<Map<int, int>> Function(HybridOrder order);

/// Each book's path and facets, for Otzaria's metadata ranker
/// ([otzariaMetadataSignal]); only read when the ranking turns it on.
typedef SemanticBookMetadata = FutureOr<Map<int, (String, List<String>)>> Function();

/// A search page (Otzaria's envelope), and the failure kind when the engine fell back (lexical only).
class SemanticSearchOutcome {
  const SemanticSearchOutcome({required this.response, this.fallbackKind});
  final SemanticSearchResponse response;
  final SemanticFailureKind? fallbackKind;
}

/// Token counts of query texts, with the length at which a query is cut.
class SemanticQueryTokens {
  const SemanticQueryTokens({required this.counts, required this.queryMaxTokens, required this.overheadTokens});
  final List<int> counts;
  final int queryMaxTokens, overheadTokens;
}

/// One embedded batch.
class SemanticEmbeddingBatch {
  const SemanticEmbeddingBatch({required this.vectors, required this.dimension});
  final List<Float32List> vectors;
  final int dimension;
}

/// Otzaria's backend contract (its `semantic_engine_backend.dart`).
abstract interface class SemanticEngineBackend {
  /// Whether long-line windows resolve; without it a windowed family is neither opened nor downloaded.
  bool get supportsLongLineWindows;

  /// The session's state; never throws for "no session".
  Future<SemanticBackendStatus> status();

  /// What [vectorsDir] holds; [SemanticVectorsSummary.absent] when nothing.
  Future<SemanticVectorsSummary> vectorsInfo(String vectorsDir);

  /// Installs a release segment atomically: a failure or cancel keeps the previous set.
  /// The release must be of [SemanticInstallRequest.modelIdentityJson] (empty = not checked).
  Future<SemanticInstallSummary> installVectors(SemanticInstallRequest request, {required SemanticCancelHandle cancel});

  /// Full integrity check of the set (reads all of it).
  Future<void> verifyVectors(String vectorsDir, {required SemanticCancelHandle cancel});

  /// How many of the open index's lines the set covers.
  Future<SemanticCoverageSummary> coverage(String vectorsDir, {required SemanticCancelHandle cancel});

  /// A cheap stamp of a sound generation; null when a cached result cannot be validated.
  Future<String?> coveredBooksStamp(String vectorsDir);

  /// The open index's books that have vectors in the set.
  Future<SemanticCoveredBooksSummary> coveredBooks(String vectorsDir, {required SemanticCancelHandle cancel});

  /// Opens the set and the model; returns the state after.
  Future<SemanticBackendStatus> open(SemanticOpenRequest request);

  /// Compacts the set into one segment when the policy asks (needed only with deltas).
  Future<void> compactVectors(String vectorsDir, {int? liveLibraryVersion, required SemanticCancelHandle cancel});

  /// Drops the backup generation only when the session serves the whole live one.
  Future<bool> retirePreviousGeneration(String vectorsDir, {required SemanticCancelHandle cancel});

  /// Closes the session.
  Future<void> disable();

  /// Releases one result list, leaving the model and other lists open.
  Future<void> endResultSession(String id);

  /// A hybrid or semantic search; [ranking] null = the engine's ranking.
  Future<SemanticSearchOutcome> search(SemanticSearchRequest request,
      {required SemanticCancelHandle cancel, SemanticRankingConfig? ranking});

  /// Marks in each target's line the passage closest to [query]; one answer per target, in order.
  Future<List<PassageHighlight>> passageHighlights(String query, List<PassageTarget> targets,
      {required SemanticCancelHandle cancel});

  /// Token counts of [texts] as queries.
  Future<SemanticQueryTokens> queryTokens(List<String> texts);

  /// Embeds [texts] with the open model, as queries or passages.
  Future<SemanticEmbeddingBatch> embed(List<String> texts,
      {required bool asPassage, required SemanticCancelHandle cancel});

  /// Otzaria's `semanticNearest`: the lines nearest to [points] (texts
  /// embedded by the open model, or vectors).
  /// [facets]: Otzaria's facet filter, as the host maps it to books (with
  /// [SemanticNearestOptions.books], their intersection).
  Future<SemanticNearestResponse> nearest(List<SemanticPoint> points, SemanticNearestOptions options,
      {required SemanticCancelHandle cancel, List<String> facets = const []});
}

/// Feeds the open library's books to a coverage counter (the engine's coverage is host-fed).
typedef SemanticCoverageFeed = Future<void> Function(VectorCoverageCounter counter, SemanticCancelHandle cancel);

/// The backend on this engine over one open [SeforimIndex].
class SeforimSemanticEngineBackend implements SemanticEngineBackend {
  SeforimSemanticEngineBackend(this.index,
      {this.coverageFeed,
      this.texts,
      this.rows,
      this.liveKeys,
      this.supportsLongLineWindows = true,
      this.facetBooks,
      this.bookRanks,
      this.bookMetadata,
      this.displays});

  /// Maps Otzaria's facets to books ([SemanticSearchRequest.facets]); null =
  /// a request with facets is refused.
  final SemanticFacetBooks? facetBooks;

  /// The book ranks of the catalogue / generation order; null = those orders
  /// are refused.
  final SemanticBookRanks? bookRanks;

  /// Books' paths and facets for the metadata ranker; null = its signal is 0.
  final SemanticBookMetadata? bookMetadata;

  final SeforimIndex index;

  /// Feeds the host's books for [coverage]; null = coverage is not available.
  final SemanticCoverageFeed? coverageFeed;

  /// Row texts for indexes without positions (see [HybridSession.page]).
  final Map<int, Uint8List> Function(List<int> lineIds)? texts;

  /// Each hit's title, reference and display HTML (Otzaria reads these from its
  /// doc store; here the host reads them). Null: the escaped line from [texts],
  /// or `unavailable` without [texts].
  final SemanticResultDisplays? displays;

  /// Host rows the semantic side asks for (windows).
  final List<SemanticRow> Function(List<int> lineIds)? rows;

  /// The live library's keys for a compaction that re-anchors records ([compactVectorSet]).
  final VectorLiveKeys Function(String vectorsDir, int libraryVersion)? liveKeys;

  @override
  final bool supportsLongLineWindows;

  /// The index's open session (Otzaria's engine has one, whoever opened it); null when none.
  SemanticArtifact? get _artifact {
    final a = openSemanticArtifactOf(index);
    return a == null || a.isClosed ? null : a;
  }

  final Map<String, HybridSession> _sessions = {};

  /// Each session's votes, to tell when they change.
  final Map<String, List<SemanticVoteText>> _sessionVotes = {};

  /// Each session's request key (query and options): another key starts the list afresh.
  final Map<String, String> _sessionKeys = {};

  /// The open query model (null before [open]).
  QueryModel? get model => _artifact?.model;

  /// Vote embeddings kept for later searches (Otzaria's vote-embedding cache, at most 256).
  int get voteEmbeddingsCached => _artifact?.voteEmbeddingsCached ?? 0;

  @override
  Future<SemanticBackendStatus> status() async {
    // Otzaria's `semanticStatus` reports the engine's one session: the index's artifact, whoever
    // opened it. With none open: `notConfigured`, whatever an earlier open refused (its error
    // went to that call).
    // A session is an artifact (vectors + model) open on the index; a closed index has none.
    final info = index.isClosed || _artifact == null ? null : _call(index.vectorInfo);
    if (info == null) {
      return const SemanticBackendStatus(
          state: SemanticBackendState.notConfigured,
          rawState: 'notConfigured',
          errorKind: SemanticFailureKind.notConfigured,
          lastError: 'semantic sidecar has not been configured');
    }
    // The model family comes from the set directory's small files; a set those do not
    // describe (one the open accepted) reports no family rather than failing the status.
    VectorsDirInfo dir;
    try {
      dir = readVectorsDirInfo(info.path);
    } on SeforimEngineException {
      dir = const VectorsDirInfo({'present': false});
    }
    final s = SemanticStatus.of(info, modelLoaded: true, dirInfo: dir);
    return SemanticBackendStatus(
      state: s.state == SemanticState.ready ? SemanticBackendState.ready : SemanticBackendState.other,
      rawState: s.state.name,
      errorKind: s.errorKind == null ? null : SemanticFailureKind.fromEngineName(s.errorKind!),
      lastError: s.lastError,
      vectorsLibraryVersion: s.vectorsLibraryVersion,
      vectorSegments: s.vectorSegments,
      needsCompaction: s.needsCompaction,
    );
  }

  @override
  Future<SemanticVectorsSummary> vectorsInfo(String vectorsDir) async {
    final VectorsDirInfo d;
    try {
      d = readVectorsDirInfo(vectorsDir);
    } catch (e) {
      throw mapEngineError(e);
    }
    if (!d.present) return SemanticVectorsSummary.absent;
    return SemanticVectorsSummary(
      present: true,
      identityDigest: d.identityDigest,
      modelFamilyId: d.modelFamilyId,
      libraryVersion: d.libraryVersion,
      libraryReleaseTag: d.libraryReleaseTag,
      generation: d.generation,
      segments: [
        for (final s in d.segments)
          SemanticSegmentSummary(
              id: s.id,
              kind: s.kind,
              fromLibraryVersion: s.fromLibraryVersion,
              toLibraryVersion: s.toLibraryVersion,
              sizeBytes: s.size)
      ],
      bytesOnDisk: d.bytesOnDisk,
      needsCompaction: d.needsCompaction,
      recoveredFromPrevious: d.recoveredFromPrevious,
    );
  }

  @override
  Future<SemanticInstallSummary> installVectors(SemanticInstallRequest request,
      {required SemanticCancelHandle cancel}) async {
    return _withToken(cancel, (token) async {
      final r = await VectorSetWriter(request.vectorsDir).install(request.segmentPath, request.manifestJson,
          publishedManifestSha256: request.publishedManifestSha256,
          expectedModelJson: request.modelIdentityJson.isEmpty ? null : request.modelIdentityJson,
          cancel: token);
      return SemanticInstallSummary(
          kind: r.kind,
          libraryVersion: r.libraryVersion,
          segments: r.segments,
          bytesOnDisk: r.bytesOnDisk,
          needsCompaction: r.needsCompaction,
          alreadyApplied: r.alreadyApplied);
    });
  }

  /// Otzaria's `verifySemanticVectors` ([verifyVectorSet]): a damaged segment is condemned
  /// (`artifactCorrupt`; later opens pass its generation over until an install repairs it);
  /// `artifactMissing` with nothing installed; `vectorsBusy` when an install replaced the bytes
  /// while they were read.
  @override
  Future<void> verifyVectors(String vectorsDir, {required SemanticCancelHandle cancel}) async {
    await _withToken(cancel, (token) async => verifyVectorSet(vectorsDir, cancel: token));
  }

  @override
  Future<SemanticCoverageSummary> coverage(String vectorsDir, {required SemanticCancelHandle cancel}) async {
    final feed = coverageFeed;
    if (feed == null) {
      throw const SemanticFailure(SemanticFailureKind.featureNotInBuild, 'coverage needs the host library feed');
    }
    final counter = _call(() => VectorCoverageCounter.open(vectorsDir));
    try {
      await feed(counter, cancel);
      cancel.throwIfCancelled();
      final c = _call(counter.result);
      return SemanticCoverageSummary(
          liveKeyedLines: c.liveKeyedLines,
          coveredLines: c.coveredLines,
          booksLive: c.booksLive,
          booksCovered: c.booksCovered,
          vectorsLibraryVersion: c.vectorsLibraryVersion,
          ratio: c.ratio);
    } finally {
      counter.dispose();
    }
  }

  /// The live generation's set key from set.json alone ([VectorsDirInfo.setKey], equal to
  /// [coveredBooks]' `setKey` for the same generation); null when nothing is installed or the
  /// set's small files do not read.
  /// As Otzaria's adapter: null when nothing is installed or the set serves its fallback
  /// (`recoveredFromPrevious`: no earlier cache can be trusted); small files that do not read
  /// throw as [vectorsInfo] does.
  @override
  Future<String?> coveredBooksStamp(String vectorsDir) async {
    final d = _call(() => readVectorsDirInfo(vectorsDir));
    return d.present && !d.recoveredFromPrevious && d.setKey.isNotEmpty ? d.setKey : null;
  }

  /// Otzaria's `semanticCoveredBooks`: the host's [coverageFeed] feeds every live book (with
  /// its `filePath`, `addBook(filePath:)` / `addBookRows(rows, notes, filePath)`).
  @override
  Future<SemanticCoveredBooksSummary> coveredBooks(String vectorsDir, {required SemanticCancelHandle cancel}) async {
    final feed = coverageFeed;
    if (feed == null) {
      throw const SemanticFailure(SemanticFailureKind.featureNotInBuild, 'covered books need the host library feed');
    }
    final counter = _call(() => VectorCoverageCounter.open(vectorsDir));
    try {
      await feed(counter, cancel);
      cancel.throwIfCancelled();
      final c = _call(counter.coveredBooks);
      return SemanticCoveredBooksSummary(
          filePaths: c.filePaths, setKey: c.setKey, recoveredFromPrevious: c.recoveredFromPrevious);
    } finally {
      counter.dispose();
    }
  }

  /// Otzaria's `retirePreviousOpenedSemanticGeneration`: only when this session serves the
  /// set's live generation; `notConfigured` without a session on [vectorsDir].
  @override
  Future<bool> retirePreviousGeneration(String vectorsDir, {required SemanticCancelHandle cancel}) async {
    final open = index.vectorInfo();
    if (open == null || !sameVectorsDir(open.path, vectorsDir)) {
      throw SemanticFailure(SemanticFailureKind.notConfigured, 'no open vector set at $vectorsDir');
    }
    return _withToken(cancel, (token) async => index.retirePreviousOpenedSemanticGeneration(vectorsDir, cancel: token).retired);
  }

  /// Otzaria's `openSemanticArtifact`: the same inputs again return the status of the open
  /// session; other inputs while one is open fail `sessionConflict` (call [disable] first) and
  /// keep it open. Whatever it does, no result list computed before it is served after it.
  @override
  Future<SemanticBackendStatus> open(SemanticOpenRequest request) async {
    _endResultSessions();
    try {
      index.openSemanticArtifact(request.vectorsDir, request.modelPath, request.modelIdentityJson,
          onnxRuntimePath: request.onnxRuntimePath);
    } on SemanticSessionConflictException catch (e) {
      throw SemanticFailure(SemanticFailureKind.sessionConflict, e.message);
    } catch (e) {
      throw mapEngineError(e);
    }
    return status();
  }

  void _endResultSessions() {
    for (final s in _sessions.values) {
      s.close();
    }
    _sessions.clear();
    _sessionVotes.clear();
    _sessionKeys.clear();
  }

  @override
  Future<void> compactVectors(String vectorsDir, {int? liveLibraryVersion, required SemanticCancelHandle cancel}) async {
    final make = liveKeys;
    final live = liveLibraryVersion == null || make == null ? null : _call(() => make(vectorsDir, liveLibraryVersion));
    try {
      // The index follows the set onto the compacted generation when it serves it.
      await _withToken(cancel, (token) async => index.compactSemanticVectors(vectorsDir, cancel: token, live: live));
    } finally {
      live?.dispose();
    }
  }

  /// Otzaria's `disableSemantic`: the open session (the artifact and the vector set on the
  /// index, whoever opened it) is closed, its files untouched; its result lists end.
  @override
  Future<void> disable() async {
    _endResultSessions();
    final artifact = _artifact;
    try {
      artifact?.close();
      index.disableSemantic();
    } on StateError {
      // The index is closed already: nothing of it is open (the artifact closed its model
      // before it reached the index).
    }
  }

  @override
  Future<void> endResultSession(String id) async {
    _sessionVotes.remove(id);
    _sessionKeys.remove(id);
    _sessions.remove(id)?.close();
  }

  @override
  Future<SemanticSearchOutcome> search(SemanticSearchRequest request,
      {required SemanticCancelHandle cancel, SemanticRankingConfig? ranking}) async {
    final watch = Stopwatch()..start();
    final id = request.paginationSessionId;
    final profile = ranking?.toEngineProfile() ?? const <String, Object?>{};
    // Otzaria keys a session by its query, options and page size (not its votes or its count)
    final key = jsonEncode([
      request.query,
      request.retrievalMode.json,
      request.lexicalMode.name,
      request.fuzzyMaxDistance,
      request.matchNikud,
      request.matchTaamim,
      request.books,
      request.foundationalBooks,
      [...request.facets]..sort(),
      request.grouping?.json,
      request.order.json,
      profile,
      request.limit,
    ]);
    HybridSession? session = id == null ? null : _sessions[id];
    if (session != null && _sessionKeys[id] != key) {
      session.close();
      _sessions.remove(id);
      _sessionVotes.remove(id);
      session = null;
    }
    // Otzaria's sessionRestarted: a continuation whose session is gone starts over
    final restarted = id != null && session == null && request.offset > 0;
    final offset = restarted ? 0 : request.offset;
    final artifact = _artifact;
    final votes = _normalVotes(request.votes);
    // Otzaria's embed_ms: the query (and votes) embedded for this call, null when none was
    Duration? embedded;
    Float32List queryVector() {
      if (artifact == null || request.retrievalMode == HybridRetrieval.lexicalOnly) return Float32List(0);
      final w = Stopwatch()..start();
      final v = _call(() => artifact.votedQuery(request.query, votes));
      embedded = (embedded ?? Duration.zero) + w.elapsed;
      return v;
    }
    if (session != null && id != null && !_sameVotes(_sessionVotes[id] ?? const [], votes)) {
      // Otzaria's changed votes: the shown results stay, the rest are ranked again
      // (an ordered list restarts)
      final s = session;
      final v = queryVector();
      _call(() => s.setVector(v));
      _sessionVotes[id] = votes;
    }
    if (session == null) {
      final vector = queryVector();
      final options = await _hybridOptions(request, profile);
      // another page of this list may have opened it while the host's providers ran
      final opened = id == null ? null : _sessions[id];
      if (opened != null && _sessionKeys[id] == key) return search(request, cancel: cancel, ranking: ranking);
      session = _call<HybridSession>(() => index.hybridSession(request.query, vector, options));
      if (id != null) {
        _sessions.remove(id)?.close();
        _sessions[id] = session;
        _sessionVotes[id] = votes;
        _sessionKeys[id] = key;
      }
    }
    final s = session;
    try {
      _call(() => s.setLexicalCount(request.lexicalCount));
      final page = await _withToken(
          cancel, (token) async => s.page(offset, request.limit, texts: texts, rows: rows, cancel: token));
      final t = texts;
      final painting = Stopwatch()..start();
      final shown = displays?.call(page.hits) ??
          (t == null
              ? List.filled(page.hits.length, SemanticResultDisplay.unavailable)
              : semanticDisplaysFromTexts(page.hits, t));
      final fallback = model == null && request.retrievalMode != HybridRetrieval.lexicalOnly
          ? SemanticFailureKind.notConfigured
          : null;
      return SemanticSearchOutcome(
          response: SemanticSearchResponse.fromPage(page,
              displays: shown,
              elapsed: watch.elapsed,
              sessionRestarted: restarted,
              modelOpen: model != null,
              embedded: embedded,
              painted: painting.elapsed),
          fallbackKind: fallback);
    } finally {
      if (id == null) s.close();
    }
  }

  /// The engine options of [request]: its facets mapped to books, the order's
  /// book ranks and the metadata ranker's signal per book from the host.
  Future<HybridOptions> _hybridOptions(SemanticSearchRequest request, Map<String, Object?> profile) async {
    final books = await _booksOf(request.books, request.facets);
    Map<int, int>? ranks;
    if (request.order != HybridOrder.relevance) {
      final provider = bookRanks ??
          (throw SemanticFailure(SemanticFailureKind.invalidInput, 'the ${request.order.name} order needs the host\'s book ranks'));
      ranks = await provider(request.order);
    }
    Map<int, double>? metadata;
    final metadataOn = profile['metadata_ranking_enabled'] == true;
    final provider = bookMetadata;
    if (metadataOn && provider != null) {
      final meta = await provider();
      metadata = {
        for (final e in meta.entries)
          if (otzariaMetadataSignal(e.value.$1, e.value.$2, request.facets) case final b when b != 0) e.key: b
      };
    }
    return HybridOptions(
        books: books,
        foundationalBooks: request.foundationalBooks,
        ranking: profile,
        retrieval: request.retrievalMode,
        lexicalMode: request.lexicalMode,
        fuzzyMaxDistance: request.fuzzyMaxDistance,
        matchNikud: request.matchNikud,
        matchTeamim: request.matchTaamim,
        lexicalCount: request.lexicalCount,
        grouping: request.grouping,
        order: request.order,
        bookRanks: ranks,
        metadataBonus: metadata);
  }

  /// [books] limited to the books of [facets] (none: [books] as given).
  Future<List<int>?> _booksOf(List<int>? books, List<String> facets) async {
    if (facets.isEmpty) return books;
    final provider = facetBooks ??
        (throw const SemanticFailure(SemanticFailureKind.invalidInput, 'facets need the host\'s facet mapping'));
    final inFacets = await provider(facets);
    if (books == null) return inFacets;
    final keep = books.toSet();
    return [for (final b in inFacets) if (keep.contains(b)) b];
  }

  /// Otzaria's vote list: one mark per line (the last one given), by line.
  static List<SemanticVoteText> _normalVotes(List<SemanticVoteText> votes) {
    final byLine = <int, SemanticVoteText>{};
    for (final v in votes) {
      byLine[v.lineId] = v;
    }
    return [for (final id in byLine.keys.toList()..sort()) byLine[id]!];
  }

  @override
  Future<List<PassageHighlight>> passageHighlights(String query, List<PassageTarget> targets,
      {required SemanticCancelHandle cancel}) async {
    final m = model;
    if (m == null) throw const SemanticFailure(SemanticFailureKind.notConfigured, 'no model open');
    final chunking = _call(() => readVectorsDirInfo(_artifact!.vectors.path)).chunkingIdentity;
    final plan = planPassageHighlights(query, targets, chunkingIdentity: chunking == 0 ? null : chunking);
    if (!plan.needsQueryVector) return markPassageHighlights(query, plan, null, const []);
    cancel.throwIfCancelled();
    final q = _call(() => m.embed(plan.queryText));
    final vectors = <List<Float32List>>[];
    for (final line in plan.lines) {
      cancel.throwIfCancelled();
      vectors.add(line.clauses.isEmpty ? <Float32List>[] : _call(() => m.embedBatch(line.clauses, asPassage: true)));
    }
    return markPassageHighlights(query, plan, q, vectors);
  }

  @override
  Future<SemanticQueryTokens> queryTokens(List<String> texts) async {
    final m = model;
    if (m == null) throw const SemanticFailure(SemanticFailureKind.notConfigured, 'no model open');
    final c = _call(() => m.queryTokenCounts(texts));
    return SemanticQueryTokens(counts: c.counts, queryMaxTokens: c.queryMaxTokens, overheadTokens: c.overheadTokens);
  }

  @override
  Future<SemanticEmbeddingBatch> embed(List<String> texts,
      {required bool asPassage, required SemanticCancelHandle cancel}) async {
    final m = model;
    if (m == null) throw const SemanticFailure(SemanticFailureKind.notConfigured, 'no model open');
    cancel.throwIfCancelled();
    return SemanticEmbeddingBatch(
        vectors: _call(() => m.embedBatch(texts, asPassage: asPassage)), dimension: m.dimension);
  }

  @override
  Future<SemanticNearestResponse> nearest(List<SemanticPoint> points, SemanticNearestOptions options,
      {required SemanticCancelHandle cancel, List<String> facets = const []}) async {
    // Otzaria 7.6.1 semantic_nearest_in_set's order: the limits, then an explicitly
    // empty book list (book_paths cannot be empty), then no open set, then each point.
    _checkNearestLimits(points, options);
    if (options.books?.isEmpty == true) {
      throw const SemanticFailure(SemanticFailureKind.invalidInput, 'books cannot be empty');
    }
    final artifact = _artifact;
    if (artifact == null) throw const SemanticFailure(SemanticFailureKind.notConfigured, 'no model open');
    final books = await _booksOf(options.books, facets);
    if (facets.isNotEmpty && books != null && books.isEmpty) {
      // Otzaria passes the facets to the scan as a filter: one no book matches admits
      // nothing and gives an empty answer.
      _checkNearestPoints(points, artifact.vectors.dims);
      return SemanticNearestResponse(const [],
          options.pool == SemanticPool.perPoint ? [for (final _ in points) const <SemanticNearestHit>[]] : const [],
          artifact.vectors.generation, 0, false);
    }
    final o = facets.isEmpty ? options : options.withBooks(books);
    return _withToken(cancel, (token) async => artifact.semanticNearest(points, o, token, rows));
  }

  /// Otzaria's limits of a nearest input (points, top_k, max_candidates).
  static void _checkNearestLimits(List<SemanticPoint> points, SemanticNearestOptions o) {
    Never bad(String m) => throw SemanticFailure(SemanticFailureKind.invalidInput, m);
    if (points.isEmpty || points.length > 64) bad('semantic_nearest takes 1 to 64 points, not ${points.length}');
    if (o.topK < 1 || o.topK > 2000) bad('top_k is 1 to 2000, not ${o.topK}');
    if (o.pool == SemanticPool.best && (o.maxCandidates < 1 || o.maxCandidates > 5000)) {
      bad('max_candidates is 1 to 5000, not ${o.maxCandidates}');
    }
  }

  /// Otzaria's checks of each point (as the engine makes them), for an answer given
  /// without a scan: one text or one vector of the set's width, finite, not all zero.
  static void _checkNearestPoints(List<SemanticPoint> points, int dims) {
    Never bad(String m) => throw SemanticFailure(SemanticFailureKind.invalidInput, m);
    for (final (i, p) in points.indexed) {
      if ((p.text == null) == (p.vector == null)) bad('point $i: a point is a text or a vector, exactly one of them');
      final v = p.vector;
      if (v == null) continue;
      if (v.length != dims) bad('point $i: expected a $dims-dimensional vector, got ${v.length}');
      var sum = 0.0;
      for (final x in v) {
        sum += x * x;
      }
      if (!sum.isFinite || sum == 0) {
        bad('point $i: a vector must contain finite values with at least one nonzero value');
      }
    }
  }

  static bool _sameVotes(List<SemanticVoteText> a, List<SemanticVoteText> b) {
    if (a.length != b.length) return false;
    for (var i = 0; i < a.length; i++) {
      if (a[i].lineId != b[i].lineId || a[i].relevant != b[i].relevant || a[i].text != b[i].text) return false;
    }
    return true;
  }

  static T _call<T>(T Function() f) {
    try {
      return f();
    } catch (e) {
      throw mapEngineError(e);
    }
  }

  /// Runs [f] with an engine token cancelled by [cancel]; errors become [SemanticFailure].
  static Future<T> _withToken<T>(SemanticCancelHandle cancel, Future<T> Function(SearchCancelToken token) f) async {
    cancel.throwIfCancelled();
    final token = SearchCancelToken();
    final remove = cancel.onCancel(token.cancel);
    try {
      return await f(token);
    } catch (e) {
      throw mapEngineError(e);
    } finally {
      remove();
    }
  }
}

/// An engine error as a [SemanticFailure] (install error kinds, cancellation,
/// identity mismatches); anything else is [SemanticFailureKind.internal].
SemanticFailure mapEngineError(Object e) {
  if (e is SemanticFailure) return e;
  if (e is SearchCancelledException) return const SemanticFailure(SemanticFailureKind.cancelled);
  if (e is SeforimEngineException) {
    final m = e.message;
    final field = RegExp(r'model identity mismatch \(([^)]+)\)').firstMatch(m)?.group(1);
    if (field != null) return SemanticFailure(SemanticFailureKind.modelIdentityMismatch, m, field);
    if (m.contains('model file missing')) return SemanticFailure(SemanticFailureKind.modelMissing, m);
    final kind = switch (vectorInstallErrorKind(e)) {
      'missing' => SemanticFailureKind.artifactMissing,
      'corrupt' => SemanticFailureKind.artifactCorrupt,
      'incompatible' => SemanticFailureKind.artifactIncompatible,
      'not_published' => SemanticFailureKind.artifactNotPublished,
      'busy' => SemanticFailureKind.vectorsBusy,
      'no_space' => SemanticFailureKind.insufficientDiskSpace,
      'invalid' => SemanticFailureKind.invalidInput,
      _ => SemanticFailureKind.internal,
    };
    // An install / open of a release made with another model names the field that differs.
    // `invalid` names its field first (`[invalid]: policy.max_dead_ratio: ..`, as Otzaria's `field`).
    return SemanticFailure(
        kind,
        m,
        RegExp(r'not of the query model: ([a-z_.]+)').firstMatch(m)?.group(1) ??
            RegExp(r'vector install \[invalid\]: ([a-z_.]+):').firstMatch(m)?.group(1));
  }
  if (e is FileSystemException) return SemanticFailure(SemanticFailureKind.artifactMissing, '$e');
  return SemanticFailure(SemanticFailureKind.internal, '$e');
}
