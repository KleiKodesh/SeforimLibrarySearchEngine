// Otzaria's semantic helpers around the vector set (otzaria_search_engine 7.2.0):
// passage highlights (`semanticPassageHighlights`: the engine cuts and marks, the
// host's MeivinEmbedder embeds), the set directory's info (`semanticVectorsInfo`),
// its coverage of the library (`semanticCoverage`, fed book by book from SQLite by
// the host) and the session status (`semanticStatus`).

import 'dart:typed_data';


import '../engine/index.dart' show SearchCancelToken;
import 'package:seforim_search/seforim_search.dart' as se;
import 'sem_native.dart';
import 'meivin_embedder.dart';
import 'semantic.dart' show VectorBookNote, VectorSetInfo;

/// A semantic hit whose passage is to be marked (Otzaria `SemanticHighlightTarget`): the
/// line's text, the window the hit matched ([SemanticHit.chunk]; 255 = an alias record)
/// and, for a short line, its book's lines around it ([contextLines], [contextSections];
/// [contextIndex] = the line's place in them; Otzaria's recipe reads up to 2 on each side
/// in the same section). Without a context, or when a section it needs is missing from
/// [contextSections] (as Otzaria's `context_window` on a line without a section id), a short
/// line is marked on its own text.
final class PassageTarget {
  const PassageTarget(this.text, {this.window = 0, this.contextLines, this.contextSections, this.contextIndex = 0});
  final String text;
  final int window;
  final List<String>? contextLines;
  final List<int>? contextSections;
  final int contextIndex;

  Map<String, Object?> toJson() => {
    'text': text,
    'window': window,
    if (contextLines != null)
      'context': {'lines': contextLines, 'sections': contextSections ?? const <int>[], 'index': contextIndex},
  };
}

/// One line of a [PassagePlan]: the text marked and the clauses the host embeds.
final class PassagePlanLine {
  const PassagePlanLine(this.text, this.chosen, this.clauses, this.outOfBudget);

  /// The text the highlight is computed on (the line, or its embedded window).
  final String text;
  final List<int> chosen;

  /// The clauses to embed as passages, in order; empty when nothing is to be marked.
  final List<String> clauses;

  /// The line had clauses but the call's 48 ran out before it (no highlight, as Otzaria).
  final bool outOfBudget;
}

/// Step 1 of a passage highlight call ([planPassageHighlights]).
final class PassagePlan {
  const PassagePlan(this.queryText, this.needsQueryVector, this.lines);

  /// The query as it is embedded (Otzaria's `smart_query::canonical`).
  final String queryText;
  final bool needsQueryVector;
  final List<PassagePlanLine> lines;
}

/// A marked line (Otzaria `SemanticPassageHighlight`): the snippet html (escaped, the clause
/// in `<mark>`, an ellipsis where cut; empty when nothing is marked) and the clause's cosine.
final class PassageHighlight {
  const PassageHighlight(this.snippetHtml, this.isHighlighted, this.spanScore);
  final String snippetHtml;
  final bool isHighlighted;
  final double? spanScore;
}

/// The embedded window text of each semantic hit (Otzaria's `embedded_window_texts`), shown
/// in place of the line: a short line's capped context (give its [PassageTarget.contextLines]
/// with their sections), a long line's matched window past its first ([PassageTarget.window]
/// = the hit's matched window). Null where the line's own text is shown. [chunkingIdentity]:
/// the open set's recipe (null = production).
List<String?> passageWindowTexts(List<PassageTarget> targets, {int? chunkingIdentity}) =>
    (semOp(0, 'passage_window_texts', {
      'targets': [for (final t in targets) t.toJson()],
      if (chunkingIdentity != null) 'chunking_identity': chunkingIdentity,
    }) as List)
        .cast<String?>();

/// Cuts each target's text into clauses and picks those to embed (at most 6 per line, 48
/// per call). [forms]: the host dictionary's highlight forms of the query words, which
/// choose among a line's clauses with the query's own words. [chunkingIdentity]: the open
/// set's recipe (null = production).
PassagePlan planPassageHighlights(
  String query,
  List<PassageTarget> targets, {
  List<String> forms = const [],
  int? chunkingIdentity,
}) {
  final req = {
    'query': query,
    'targets': [for (final t in targets) t.toJson()],
    'forms': forms,
    if (chunkingIdentity != null) 'chunking_identity': chunkingIdentity,
  };
  final j = (semOp(0, 'passage_plan', req) as Map).cast<String, dynamic>();
  return PassagePlan(j['query_text'] as String, j['needs_query_vector'] as bool, [
    for (final l in (j['lines'] as List).cast<Map<String, dynamic>>())
      PassagePlanLine(
        l['text'] as String,
        (l['chosen'] as List).cast<int>(),
        (l['clauses'] as List).cast<String>(),
        l['out_of_budget'] as bool,
      ),
  ]);
}

/// Marks each planned line's clause nearest [queryVector]: [vectors] holds one list per plan
/// line, the passage vectors of its clauses in order. [maxChars]: the snippet's byte budget.
List<PassageHighlight> markPassageHighlights(
  String query,
  PassagePlan plan,
  Float32List? queryVector,
  List<List<Float32List>> vectors, {
  int maxChars = 800,
}) {
  final req = {
    'query': query,
    'query_vector': queryVector ?? const <double>[],
    'max_chars': maxChars,
    'lines': [
      for (var i = 0; i < plan.lines.length; i++)
        {
          'text': plan.lines[i].text,
          'chosen': plan.lines[i].chosen,
          'vectors': i < vectors.length ? vectors[i] : const [],
        },
    ],
  };
  final j = semOp(0, 'passage_mark', req) as List;
  return [
    for (final h in j.cast<Map<String, dynamic>>())
      PassageHighlight(h['snippet_html'] as String, h['is_highlighted'] as bool, (h['span_score'] as num?)?.toDouble()),
  ];
}

/// Otzaria's `semanticPassageHighlights` end to end, the model in the host: plan, embed the
/// query (once, only when some line needs it) with [embedder] and the chosen clauses with
/// [passageEmbedder] (Otzaria's `embed_passages`: the set's FP32 passage model when the family
/// ships one, else [embedder]), mark.
List<PassageHighlight> semanticPassageHighlights(
  String query,
  List<PassageTarget> targets,
  MeivinEmbedder embedder, {
  MeivinEmbedder? passageEmbedder,
  List<String> forms = const [],
  int? chunkingIdentity,
  int maxChars = 800,
}) {
  final plan = planPassageHighlights(query, targets, forms: forms, chunkingIdentity: chunkingIdentity);
  if (!plan.needsQueryVector) return markPassageHighlights(query, plan, null, const [], maxChars: maxChars);
  final queryVector = embedder.embedQuery(plan.queryText);
  final vectors = [for (final l in plan.lines) l.clauses.isEmpty ? <Float32List>[] : (passageEmbedder ?? embedder).embedPassages(l.clauses)];
  return markPassageHighlights(query, plan, queryVector, vectors, maxChars: maxChars);
}

/// One segment of [VectorsDirInfo] (Otzaria `SemanticSegmentInfo`).
final class VectorsDirSegment {
  const VectorsDirSegment(
    this.id,
    this.kind,
    this.fromLibraryVersion,
    this.toLibraryVersion,
    this.slots,
    this.slotsDead,
    this.foreignUnresolved,
    this.size,
  );
  final String id, kind;
  final int fromLibraryVersion, toLibraryVersion, slots, slotsDead, foreignUnresolved, size;
}

/// What a vector set's directory holds, from its small files alone (Otzaria
/// `SemanticVectorsInfo`); [present] false when nothing is installed.
final class VectorsDirInfo {
  const VectorsDirInfo(this.json);
  final Map<String, dynamic> json;
  bool get present => json['present'] as bool;
  String get identityDigest => json['identity_digest'] as String;
  String get modelFamilyId => json['model_family_id'] as String;
  int get libraryVersion => json['library_version'] as int;
  String get libraryReleaseTag => json['library_release_tag'] as String;
  int get generation => json['generation'] as int;
  List<VectorsDirSegment> get segments => [
    for (final s in (json['segments'] as List).cast<Map<String, dynamic>>())
      VectorsDirSegment(
        s['id'] as String,
        s['kind'] as String,
        s['from_library_version'] as int,
        s['to_library_version'] as int,
        s['slots'] as int,
        s['slots_dead'] as int,
        s['foreign_unresolved'] as int,
        s['size'] as int,
      ),
  ];
  int get slotsLive => json['slots_live'] as int;
  int get slotsDead => json['slots_dead'] as int;
  int get bytesOnDisk => json['bytes_on_disk'] as int;
  bool get needsCompaction => json['needs_compaction'] as bool;

  /// The live generation's [SemanticCoveredBooks.setKey], from set.json alone: a cheap stamp
  /// that validates a cached covered-books answer (Otzaria's `coveredBooksStamp`).
  String get setKey => json['set_key'] as String? ?? '';
  bool get recoveredFromPrevious => json['recovered_from_previous'] as bool;

  /// The set's recipe (`identity.model.chunking_identity`), 0 when absent.
  int get chunkingIdentity => json['chunking_identity'] as int;
}

/// Reads [vectorsDir]'s set info (Otzaria `semanticVectorsInfo`). Throws
/// [SeforimEngineException] (`vector install [corrupt|incompatible]`) when what is there
/// does not read.
VectorsDirInfo readVectorsDirInfo(String vectorsDir) =>
    VectorsDirInfo((semOp(0, 'vectors_dir_info', {'dir': vectorsDir}) as Map).cast<String, dynamic>());

/// Otzaria's `SemanticCoverage`.
final class VectorCoverage {
  const VectorCoverage(
    this.liveKeyedLines,
    this.coveredLines,
    this.booksLive,
    this.booksCovered,
    this.vectorsLibraryVersion,
    this.ratio,
  );
  final int liveKeyedLines, coveredLines, booksLive, booksCovered, vectorsLibraryVersion;
  final double ratio;
}

/// Otzaria's `SemanticCoveredBooks` ([VectorCoverageCounter.coveredBooks],
/// [semanticCoveredBooks]).
final class SemanticCoveredBooks {
  const SemanticCoveredBooks(
      this.filePaths, this.setKey, this.generation, this.vectorsLibraryVersion, this.recoveredFromPrevious);

  /// Every book (its `filePath`) with a live line whose text the set holds a vector for,
  /// sorted and distinct. A copy of a covered book's text is covered too: vectors are keyed
  /// by text, not by book.
  final List<String> filePaths;

  /// Opaque, compare for equality only: changes exactly when the vectors the set serves
  /// change (an install, a compaction, a fallback to `PREVIOUS`; not retiring `PREVIOUS`).
  /// It says nothing of the library: recompute after the library changes too.
  final String setKey;

  /// The live generation (no cache key: a fallback goes back to an older one).
  final int generation;
  final int vectorsLibraryVersion;

  /// `CURRENT` did not open and the answer is for `PREVIOUS`.
  final bool recoveredFromPrevious;

  factory SemanticCoveredBooks.fromJson(Map<String, dynamic> j) => SemanticCoveredBooks(
      [for (final p in j['file_paths'] as List) p as String],
      j['set_key'] as String,
      j['generation'] as int,
      j['vectors_library_version'] as int,
      j['recovered_from_previous'] as bool);
}

/// Otzaria's `semanticCoveredBooks(vectorsDir)`, fed by the host: [books] calls `add` once
/// per live book of the library (a [VectorCoverageCounter] opened on [vectorsDir]; feed each
/// with its `filePath`), then the answer is read. Same cost as Otzaria's (every key of the
/// set read, one pass over the library): run it off the UI thread and cache the answer by
/// [SemanticCoveredBooks.setKey] and the library's state. Throws as
/// [VectorCoverageCounter.open].
SemanticCoveredBooks semanticCoveredBooks(String vectorsDir, void Function(VectorCoverageCounter counter) books,
    {SearchCancelToken? cancel}) {
  final counter = VectorCoverageCounter.open(vectorsDir, cancel: cancel);
  try {
    books(counter);
    return counter.coveredBooks();
  } finally {
    counter.dispose();
  }
}

/// Otzaria's `semanticCoverage`, fed by the host: [open] reads every key of the set, then
/// [addBook] takes each live book's lines in order (with their section ids, one per line:
/// Otzaria's heading-count sections; no PDF), [result]
/// the counts. [dispose] when done.
final class VectorCoverageCounter {
  VectorCoverageCounter._(this._handle, {bool owned = true}) : _owned = owned;
  int _handle;
  final bool _owned;

  /// The handle, to feed books from another isolate ([borrow]).
  int get address {
    if (_handle == 0) throw StateError('VectorCoverageCounter is disposed');
    return _handle;
  }

  /// The counter at [address], borrowed: [dispose] on it does nothing.
  static VectorCoverageCounter borrow(int address) => VectorCoverageCounter._(address, owned: false);

  /// Throws [SeforimEngineException] (`vector install [missing]` when nothing is installed)
  /// or [SearchCancelledException] when [cancel] fires.
  static VectorCoverageCounter open(String vectorsDir, {SearchCancelToken? cancel}) =>
      VectorCoverageCounter._(semOpenHandle('coverage', vectorsDir, {'cancel': cancel?.address ?? 0}));

  /// [filePath] (optional): the book's name, listed by [coveredBooks] when one of its lines is covered.
  void addBook(List<String> lines, List<int> sections, {String? filePath}) =>
      semOp(address, 'add_book', {'lines': lines, 'sections': sections, if (filePath != null) 'name': filePath});

  /// One book from its raw rows and its `line_note` rows.
  void addBookRows(List<Uint8List> rows, [List<VectorBookNote> notes = const [], String? filePath]) =>
      semOp(address, 'add_book_rows', rowsArgs(const [], rows, [for (final t in notes) t.toJson()], name: filePath));

  VectorCoverage result() {
    final j = (semOp(address, 'result') as Map).cast<String, dynamic>();
    return VectorCoverage(
      j['live_keyed_lines'] as int,
      j['covered_lines'] as int,
      j['books_live'] as int,
      j['books_covered'] as int,
      j['vectors_library_version'] as int,
      (j['ratio'] as num).toDouble(),
    );
  }

  /// Otzaria's `semanticCoveredBooks`.
  SemanticCoveredBooks coveredBooks() =>
      SemanticCoveredBooks.fromJson((semOp(address, 'covered_books') as Map).cast<String, dynamic>());

  void dispose() {
    if (_handle != 0 && _owned) se.Engine.closeHandle(_handle);
    _handle = 0;
  }
}

/// One line of a book as Otzaria indexes it ([vectorBookLines]).
final class VectorBookLine {
  const VectorBookLine(this.row, this.sub, this.text, this.section);

  /// The row it comes from (index into the rows given) and its newline-separated piece.
  final int row, sub;
  final String text;

  /// Otzaria's heading-count section (the `<h` lines up to and including this one).
  final int section;
}

/// A book's lines as Otzaria indexes them, from its raw rows and notes (as
/// [VectorCoverageCounter.addBookRows] takes them): a row holding a newline gives several
/// lines, notes put back, heading-count sections. A short semantic hit's context
/// ([PassageTarget.contextLines] / [PassageTarget.contextSections]) comes from these.
List<VectorBookLine> vectorBookLines(List<Uint8List> rows, [List<VectorBookNote> notes = const []]) {
  final j = semOp(0, 'vectors_book_lines', rowsArgs(const [], rows, [for (final t in notes) t.toJson()])) as List;
  return [
    for (final l in j.cast<Map<String, dynamic>>())
      VectorBookLine(l['row'] as int, l['sub'] as int, l['text'] as String, l['section'] as int),
  ];
}

/// The host's live library for a vector set compaction (Otzaria's `live_library_version`,
/// its index's chunk keys): [open] for the set and the library version the host holds, then
/// [addBookRows] for every live book (`id:<bookId>`, raw rows + notes as
/// [VectorCoverageCounter.addBookRows]), then pass it to `compactVectorSet(live:)`.
/// [dispose] when the compaction is done.
final class VectorLiveKeys {
  VectorLiveKeys._(this._handle, {bool owned = true}) : _owned = owned;
  int _handle;
  final bool _owned;

  /// The keys at [address] (another isolate's [handle]), borrowed: [dispose] does nothing.
  static VectorLiveKeys borrow(int address) => VectorLiveKeys._(address, owned: false);

  /// The engine handle (for a compaction on another isolate).
  int get handle {
    if (_handle == 0) throw StateError('VectorLiveKeys is disposed');
    return _handle;
  }

  /// Throws [SeforimEngineException] (`vector install [missing]` / `[incompatible]`).
  static VectorLiveKeys open(String vectorsDir, int libraryVersion) =>
      VectorLiveKeys._(semOpenHandle('live_keys', vectorsDir, {'library_version': libraryVersion}));

  void addBookRows(String name, List<Uint8List> rows, [List<VectorBookNote> notes = const []]) =>
      semOp(handle, 'add_book_rows', rowsArgs(const [], rows, [for (final t in notes) t.toJson()], name: name));

  void dispose() {
    if (_handle != 0 && _owned) se.Engine.closeHandle(_handle);
    _handle = 0;
  }
}

/// Otzaria's `SemanticState`.
enum SemanticState { notInBuild, notConfigured, empty, ready, needsReindex, failed }

/// Otzaria's `SemanticStatus` for a session over an installed vector set (its `OfficialIndex`
/// status): built from the open set ([vectors], null = no session) and the host's model.
final class SemanticStatus {
  const SemanticStatus({
    required this.state,
    required this.enabled,
    required this.available,
    required this.modelLoaded,
    required this.indexedBookCount,
    required this.vectorCount,
    required this.modelId,
    required this.embeddingDim,
    required this.embeddingBackend,
    required this.vectorBackend,
    required this.vectorsPersisted,
    required this.lastError,
    required this.errorKind,
    required this.vectorsLibraryVersion,
    required this.vectorSegments,
    required this.needsCompaction,
  });
  final SemanticState state;
  final bool enabled, available, modelLoaded, vectorsPersisted;
  final int indexedBookCount, vectorCount, embeddingDim, vectorSegments;
  final String modelId, vectorBackend;
  final String? embeddingBackend, lastError;

  /// Otzaria's `SemanticErrorKind` name (`notConfigured`), set exactly when [lastError] is.
  final String? errorKind;
  final int? vectorsLibraryVersion;
  final bool needsCompaction;

  /// [vectors]: the open set's info ([SemanticIndex.vectorInfo]: library version, segments,
  /// counts and the compaction flag come from the open generation, as Otzaria's
  /// `vector_set_info`); [dirInfo]: its directory's ([readVectorsDirInfo], for the model
  /// family; read here from `vectors.path` when not given); [modelLoaded]: whether the host's
  /// query model is loaded.
  static SemanticStatus of(VectorSetInfo? vectors, {required bool modelLoaded, VectorsDirInfo? dirInfo}) {
    if (vectors == null) {
      return const SemanticStatus(
        state: SemanticState.notConfigured,
        enabled: false,
        available: false,
        modelLoaded: false,
        indexedBookCount: 0,
        vectorCount: 0,
        modelId: '',
        embeddingDim: 0,
        embeddingBackend: null,
        vectorBackend: '',
        vectorsPersisted: false,
        lastError: 'semantic sidecar has not been configured',
        errorKind: 'notConfigured',
        vectorsLibraryVersion: null,
        vectorSegments: 0,
        needsCompaction: false,
      );
    }
    final dir = dirInfo ?? readVectorsDirInfo(vectors.path);
    final vectorCount = vectors.slotsLive > 0xFFFFFFFF ? 0xFFFFFFFF : vectors.slotsLive;
    final available = vectorCount > 0 && modelLoaded;
    return SemanticStatus(
      state: available ? SemanticState.ready : SemanticState.empty,
      enabled: true,
      available: available,
      modelLoaded: modelLoaded,
      indexedBookCount: vectors.books > 0xFFFFFFFF ? 0xFFFFFFFF : vectors.books,
      vectorCount: vectorCount,
      modelId: dir.present ? dir.modelFamilyId : '',
      embeddingDim: vectors.dims,
      embeddingBackend: modelLoaded ? 'onnxruntime-sentence-v1' : null,
      vectorBackend: 'otzaria-oxv',
      vectorsPersisted: true,
      lastError: null,
      errorKind: null,
      vectorsLibraryVersion: vectors.libraryVersion,
      vectorSegments: vectors.segments.length,
      needsCompaction: _compactionWanted(vectors),
    );
  }
}

/// The sidecar's default `CompactionPolicy::wants` on the open generation's info: more than 4
/// segments, deltas over 20 % of the base's bytes, or over 5 % of the slots dead.
bool _compactionWanted(VectorSetInfo v) {
  if (v.segments.length > 4) return true;
  final base = v.segments.isEmpty ? 0 : v.segments.first.size;
  final deltas = v.segments.skip(1).fold<int>(0, (a, s) => a + s.size);
  if (base > 0 && deltas > 0.20 * base) return true;
  final slots = v.slotsLive + v.slotsDead;
  return slots > 0 && v.slotsDead > 0.05 * slots;
}
