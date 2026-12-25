import 'dart:convert';
import 'dart:ffi';
import 'dart:io' show Platform, stderr;
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

import 'index.dart';
import 'models.dart';
import 'native.dart';

/// `SEFORIM_LIBRARY_TIMING=1`: the count's stages on stderr.
final bool _timing = Platform.environment['SEFORIM_LIBRARY_TIMING'] == '1';

/// One search: every matching line (catalog order unless [SearchOptions.order]) and the snippet state
/// (prepared groups, distance/order filters, term table). Not thread-safe.
final class SearchSession implements Finalizable {
  /// [streaming]: a session from `se_search_stream` (see [pull]).
  SearchSession.internal(this._index, this._handle, this.contextWords, [this._cancel, bool streaming = false]) {
    _n.searchCloseFinalizer.attach(this, _handle, detach: this);
    hitCount = _n.searchHitCount(_handle);
    if (streaming) {
      isComplete = false;
      pull(0, timeoutMs: 0);
    }
  }

  static SeforimNative get _n => SeforimNative.instance;

  // ignore: unused_field
  final SeforimIndex _index;
  // Keeps the cancel token alive as long as the session.
  // ignore: unused_field
  final SearchCancelToken? _cancel;
  Pointer<Void> _handle;

  /// Words of context per side this search locates with.
  final int contextWords;

  /// Number of matching lines taken in so far (all of them unless the search
  /// streams, see [pull]). On an index without positions some may still fail
  /// the snippet filters; on an index with positions every hit passes
  /// (issue #21).
  late int hitCount;

  /// True once every hit is in: [hitCount] is final and [counts] exact.
  /// Always true unless the search streams ([SeforimIndex.searchStreaming]).
  bool isComplete = true;

  /// A streamed search (issue #21): takes in the hits decided so far, waiting
  /// until at least [minHits] are in, the search is complete, or [timeoutMs]
  /// passes (negative: no limit; 0: only what has arrived). Returns
  /// [isComplete]. A cancelled search throws [SearchCancelledException].
  bool pull(int minHits, {int timeoutMs = -1}) {
    if (isComplete) return true;
    final r = _n.searchStreamPull(_h, minHits < 0 ? 0 : minHits, timeoutMs);
    if (r < 0) throw _n.error();
    hitCount = _n.searchHitCount(_h);
    isComplete = r == 1;
    return isComplete;
  }

  Pointer<Void> get _h {
    if (_handle == nullptr) throw StateError('SearchSession is closed');
    return _handle;
  }

  /// Hits [offset, offset+count), in the search's order ([SearchOptions.order]; catalog by default).
  /// A negative [offset] or [count] throws [ArgumentError].
  List<PlacedHit> hits(int offset, int count) {
    if (offset < 0) throw RangeError.range(offset, 0, null, 'offset');
    if (count < 0) throw RangeError.range(count, 0, null, 'count');
    if (count == 0 || offset >= hitCount) return const [];
    if (count > hitCount - offset) count = hitCount - offset;
    final raw = calloc<Uint64>(count * 3);
    final next = calloc<Uint64>(count);
    try {
      final copied = _n.searchCopyHits(_h, offset, count, raw);
      _n.searchCopyNextLines(_h, offset, count, next);
      final v = raw.asTypedList(copied * 3);
      // u64::MAX (no next line) reads as -1 in a Dart int
      final nx = next.asTypedList(copied);
      return [
        for (var i = 0; i < copied; i++)
          PlacedHit(v[i * 3], v[i * 3 + 1], v[i * 3 + 2], nx[i] == -1 ? null : nx[i]),
      ];
    } finally {
      calloc.free(raw);
      calloc.free(next);
    }
  }

  /// Every hit, in the search's order, paged. [pageSize] must be positive:
  /// anything else throws [ArgumentError] at the call, before iteration.
  Iterable<PlacedHit> allHits({int pageSize = 4096}) {
    if (pageSize <= 0) throw RangeError.range(pageSize, 1, null, 'pageSize');
    return _allHits(pageSize);
  }

  Iterable<PlacedHit> _allHits(int pageSize) sync* {
    for (var o = 0;; o += pageSize) {
      // a streamed search: wait until the page is in
      if (o + pageSize > hitCount) pull(o + pageSize);
      if (o >= hitCount) return;
      yield* hits(o, pageSize);
    }
  }

  SnippetMatchMode _matchMode = SnippetMatchMode.bestWindow;

  /// What [locateBatch], [locateLines] and [locatePairs] return for a passing
  /// hit (issues #14 / #23): the best window (default) or every match in the
  /// whole text. Which hits pass does not change.
  SnippetMatchMode get matchMode => _matchMode;
  set matchMode(SnippetMatchMode mode) {
    if (_n.searchSetMatchMode(_h, mode.index) != 0) throw _n.error();
    _matchMode = mode;
  }

  /// Locates the snippets of a batch of matched lines' texts. Null entries are
  /// lines that do not pass the filters. Offsets index each text.
  List<Snippet?> locateBatch(List<String> texts) {
    final n = texts.length;
    final out = List<Snippet?>.filled(n, null);
    if (n == 0) return out;
    final data = _withTexts(texts, (ptrs, lens) => _n.takeBuffer(_n.locateBatch(_h, ptrs, lens, n)));
    var at = 0;
    for (var i = 0; i < n; i++) {
      if (data[at++] == 0) continue;
      final (s, next) = Snippet.read(data, at);
      out[i] = s;
      at = next;
    }
    return out;
  }

  /// Locates a batch of hits given as their LINES: each hit is its matched
  /// line and, for a short window, its neighbour lines (document order),
  /// located over the non-empty texts joined by single spaces (offsets into
  /// that joined text). [HitLines.hitIndex] is the hit's index in this
  /// search's hits (-1 when unknown). On an index with positions the engine
  /// reads the matched words from the postings instead of searching every
  /// word of the text (faster, same snippets); otherwise it is [locateBatch]
  /// on the joined texts. Cross-line pairs go through [locatePairs].
  List<Snippet?> locateLines(List<HitLines> hits) {
    final n = hits.length;
    final out = List<Snippet?>.filled(n, null);
    if (n == 0) return out;
    final texts = <String>[for (final h in hits) for (final l in h.lines) l.$2];
    final data = using((a) {
      final idx = a<Int64>(n);
      final counts = a<Size>(n);
      final ids = a<Uint64>(texts.isEmpty ? 1 : texts.length);
      var k = 0;
      for (var h = 0; h < n; h++) {
        idx[h] = hits[h].hitIndex;
        counts[h] = hits[h].lines.length;
        for (final l in hits[h].lines) {
          ids[k++] = l.$1;
        }
      }
      return _withTexts(texts, (p, l) => _n.takeBuffer(_n.locateLines(_h, idx, counts, n, ids, p, l)));
    });
    var at = 0;
    for (var i = 0; i < n; i++) {
      if (data[at++] == 0) continue;
      final (s, next) = Snippet.read(data, at);
      out[i] = s;
      at = next;
    }
    return out;
  }

  /// [locateBatch] for hits given with their next line's text (cross-line
  /// matching; null for a hit without [PlacedHit.nextLineId]). The line
  /// alone is tried first; a cross-line snippet has [Snippet.breakAt] and
  /// offsets into `text + "\n" + next`.
  List<Snippet?> locatePairs(List<String> texts, List<String?> nextTexts) {
    final n = texts.length;
    if (n == 0) return [];
    return _readPairs(
        _withPairs(texts, nextTexts, (p, l, np, nl) => _n.takeBuffer(_n.locatePairs(_h, p, l, np, nl, n))), n);
  }

  /// The snippets of [n] rows as the calls that take next lines pack them:
  /// 0, 1 + a snippet, or 2 + the break + a snippet.
  static List<Snippet?> _readPairs(Uint32List data, int n) {
    final out = List<Snippet?>.filled(n, null);
    var at = 0;
    for (var i = 0; i < n; i++) {
      final kind = data[at++];
      if (kind == 0) continue;
      final brk = kind == 2 ? data[at++] : null;
      final (s, next) = Snippet.read(data, at, brk);
      out[i] = s;
      at = next;
    }
    return out;
  }

  /// The word-level descriptors of hits `[offset, offset + count)`, in hit
  /// order ([SearchOptions.wordWindows]): the best window decided from the
  /// index positions, no text read (during the search when a rule of it needs
  /// the positions, else read now for these hits only). Empty when the search
  /// did not keep them.
  List<WordWindow> wordWindows(int offset, int count) {
    if (count <= 0 || offset < 0 || offset >= hitCount) return const [];
    if (count > hitCount - offset) count = hitCount - offset;
    final raw = calloc<Uint32>(count * 3);
    try {
      final copied = _n.searchCopyWindows(_h, offset, count, raw);
      final v = raw.asTypedList(copied * 3);
      return [for (var i = 0; i < copied; i++) WordWindow(v[i * 3], v[i * 3 + 1], v[i * 3 + 2])];
    } finally {
      calloc.free(raw);
    }
  }

  /// [wordWindows], each with its window's own matched words: term ids of this
  /// session's table ([takeNewTerms]) in word order, no context word whatever
  /// [contextWords] is ([Snippet.windowTerms]); both come from one read of the
  /// hit's positions. A [WordWindow.none] hit (a cross-line pair) has none.
  List<(WordWindow, List<int>)> windowWords(int offset, int count) {
    if (count <= 0 || offset < 0 || offset >= hitCount) return const [];
    final data = _n.takeBuffer(_n.searchWindowWords(_h, offset, count));
    final out = <(WordWindow, List<int>)>[];
    for (var at = 0; at < data.length;) {
      final end = at + 4 + data[at + 3];
      out.add((WordWindow(data[at], data[at + 1], data[at + 2]), data.sublist(at + 4, end)));
      at = end;
    }
    return out;
  }

  /// This search's matcher as bytes: all that [Highlighter.open] needs to
  /// locate and mark the texts of its hits later, with no index and no new
  /// search. Whole as soon as the search returned (a streamed one too). They
  /// hold a format version of their own: keep them as long as the hits, and
  /// search again when a newer engine refuses them.
  Uint8List saveMatcher() => using((a) {
        final len = a<Size>();
        final p = _n.searchSaveMatcher(_h, len);
        if (p == nullptr) throw _n.error();
        try {
          return Uint8List.fromList(p.asTypedList(len.value));
        } finally {
          _n.bytesFree(p, len.value);
        }
      });

  /// The term ids of each line's snippet marks, in document order, read from
  /// the index positions with no text (lazy: only the lines asked; an index
  /// with positions, else throws): the marks [locateLines] gives the same
  /// line, numbered in this session's term table ([takeNewTerms]). Null entry:
  /// the line is not in the index or has no in-line match.
  List<List<int>?> windowTerms(List<int> lineIds) {
    final n = lineIds.length;
    final out = List<List<int>?>.filled(n, null);
    if (n == 0) return out;
    final ids = calloc<Uint64>(n);
    try {
      for (var i = 0; i < n; i++) {
        ids[i] = lineIds[i];
      }
      final data = _n.takeBuffer(_n.searchWindowTerms(_h, ids, n));
      var at = 0;
      for (var i = 0; i < n; i++) {
        final count = data[at++];
        if (count == 0xFFFFFFFF) continue;
        out[i] = data.sublist(at, at + count);
        at += count;
      }
      return out;
    } finally {
      calloc.free(ids);
    }
  }

  /// Turns word-level descriptors plus the hits' texts into final snippets
  /// WITHOUT searching for the window again: only the context, the marks and
  /// the UTF-16 offsets are computed (the snippet [locatePairs] gives). A
  /// [WordWindow.none] hit (a cross-line pair) is located as [locatePairs]
  /// does. Null: the text disagrees with the positions.
  List<Snippet?> finishWindows(List<WordWindow> windows, List<String> texts, [List<String?>? nextTexts]) {
    final n = texts.length;
    if (windows.length != n) throw ArgumentError('one window per text');
    if (n == 0) return [];
    final w = calloc<Uint32>(3 * n);
    try {
      for (var i = 0; i < n; i++) {
        w[3 * i] = windows[i].matcher;
        w[3 * i + 1] = windows[i].left;
        w[3 * i + 2] = windows[i].right;
      }
      return _readPairs(
          _withPairs(texts, nextTexts ?? List<String?>.filled(n, null),
              (p, l, np, nl) => _n.takeBuffer(_n.finishWindows(_h, w, p, l, np, nl, n))),
          n);
    } finally {
      calloc.free(w);
    }
  }

  /// [countBatch] for hits given with their next line's text.
  int countBatchPairs(List<String> texts, List<String?> nextTexts) {
    final passed =
        _withPairs(texts, nextTexts, (p, l, np, nl) => _n.countBatchPairs(_h, p, l, np, nl, texts.length));
    if (passed < 0) throw _n.error();
    _afterCount();
    return passed;
  }

  static T _withPairs<T>(List<String> texts, List<String?> nextTexts,
      T Function(Pointer<Pointer<Uint8>>, Pointer<Size>, Pointer<Pointer<Uint8>>, Pointer<Size>) call) {
    if (nextTexts.length != texts.length) throw ArgumentError('one next text (or null) per text');
    return using((a) {
      final n = nextTexts.length;
      final ptrs = a<Pointer<Uint8>>(n == 0 ? 1 : n);
      final lens = a<Size>(n == 0 ? 1 : n);
      for (var i = 0; i < n; i++) {
        final t = nextTexts[i];
        if (t == null) {
          ptrs[i] = nullptr;
          lens[i] = 0;
        } else {
          final (p, l) = utf8Native(t, a);
          ptrs[i] = p;
          lens[i] = l;
        }
      }
      return _withTexts(texts, (p, l) => call(p, l, ptrs, lens));
    });
  }

  /// Passes [texts] as UTF-8 pointer + length arrays.
  static T _withTexts<T>(List<String> texts, T Function(Pointer<Pointer<Uint8>>, Pointer<Size>) call) =>
      using((a) {
        final n = texts.length;
        final ptrs = a<Pointer<Uint8>>(n == 0 ? 1 : n);
        final lens = a<Size>(n == 0 ? 1 : n);
        for (var i = 0; i < n; i++) {
          final (p, l) = utf8Native(texts[i], a);
          ptrs[i] = p;
          lens[i] = l;
        }
        return call(ptrs, lens);
      });

  /// True when the exact count needs the hits' texts (FtsLib's distance /
  /// order, proximity on an index without positions, the text-level
  /// negative): feed them with [countBatch]. False: every hit passes and
  /// [counts] is exact at once, no text read.
  bool get countNeedsText {
    final r = _n.countNeedsText(_h);
    if (r < 0) throw _n.error();
    return r != 0;
  }

  /// Counts the next `texts.length` hits (hit order, continuing from the
  /// previous call) from their texts, across all cores: the lines that pass
  /// every filter are added to the exact totals. Returns how many passed.
  int countBatch(List<String> texts) {
    final passed = _withTexts(texts, (ptrs, lens) => _n.countBatch(_h, ptrs, lens, texts.length));
    if (passed < 0) throw _n.error();
    _afterCount();
    return passed;
  }

  /// [countBatch], also returning which texts passed and were counted
  /// (false past a line regex's cap): only those need [locateBatch] (the
  /// same test; the others locate to null).
  (int, List<bool>) countBatchPassing(List<String> texts) {
    final n = texts.length;
    final flags = calloc<Uint8>(n == 0 ? 1 : n);
    try {
      final clock = _timing && n >= 100 ? (Stopwatch()..start()) : null;
      var native = 0;
      final passed = _withTexts(texts, (ptrs, lens) {
        final at = clock?.elapsedMicroseconds ?? 0;
        final r = _n.countBatchPassing(_h, ptrs, lens, n, flags);
        native = (clock?.elapsedMicroseconds ?? 0) - at;
        return r;
      });
      if (clock != null) {
        stderr.writeln('  [session] count of $n texts: ${(clock.elapsedMicroseconds / 1000).toStringAsFixed(1)} ms, '
            'engine ${(native / 1000).toStringAsFixed(1)} ms');
      }
      if (passed < 0) throw _n.error();
      _afterCount();
      return (passed, [for (var i = 0; i < n; i++) flags[i] != 0]);
    } finally {
      calloc.free(flags);
    }
  }

  /// [countBatchPassing] for texts given as well-formed UTF-8 bytes (no
  /// Dart string made of a line that does not pass): one native buffer.
  (int, List<bool>) countBatchPassingBytes(List<Uint8List> texts) {
    final n = texts.length;
    var total = 0;
    for (final t in texts) {
      total += t.length;
    }
    return using((a) {
      final flags = a<Uint8>(n == 0 ? 1 : n);
      final ptrs = a<Pointer<Uint8>>(n == 0 ? 1 : n);
      final lens = a<Size>(n == 0 ? 1 : n);
      final buf = a<Uint8>(total == 0 ? 1 : total);
      final view = buf.asTypedList(total == 0 ? 1 : total);
      var at = 0;
      for (var i = 0; i < n; i++) {
        final t = texts[i];
        view.setRange(at, at + t.length, t);
        ptrs[i] = buf + at;
        lens[i] = t.length;
        at += t.length;
      }
      final passed = _n.countBatchPassing(_h, ptrs, lens, n, flags);
      if (passed < 0) throw _n.error();
      _afterCount();
      return (passed, [for (var i = 0; i < n; i++) flags[i] != 0]);
    });
  }

  /// A count can end the search: a line regex keeps at most 100,000
  /// matching lines (Otzaria's cap); the hits past the last one go and the
  /// search is complete and truncated ([info]).
  void _afterCount() {
    if (!isComplete) {
      // take in what arrived (the count may have ended the stream), then the count
      final r = _n.searchStreamPull(_h, 0, 0);
      if (r < 0) throw _n.error();
      isComplete = r == 1;
    }
    hitCount = _n.searchHitCount(_h);
  }

  /// The exact totals so far: all lines and per book id (Otzaria's count /
  /// countByBook). [HitCounts.exact] once every hit is counted.
  HitCounts counts() =>
      HitCounts.fromJson(jsonDecode(_n.takeString(_n.searchCounts(_h))) as Map<String, dynamic>);

  /// How the search was served: its [SearchInfo.notices] (not errors; e.g.
  /// [SearchInfo.relevanceNeedsPositions]) and [SearchInfo.truncated].
  SearchInfo info() =>
      SearchInfo.fromJson(jsonDecode(_n.takeString(_n.searchInfo(_h))) as Map<String, dynamic>);

  /// One line's snippet.
  Snippet? locate(String text) => locateBatch([text])[0];

  /// Terms added to the term table since the previous call, in id order.
  /// A mark's termId indexes the concatenation of every call's result.
  List<String> takeNewTerms() =>
      (jsonDecode(_n.takeString(_n.takeNewTerms(_h))) as List).cast<String>();

  /// The index terms each word group of the query matched (the walks' matched
  /// terms), one list per group in query order; a group that was not searched or
  /// matched nothing has an empty list.
  List<List<String>> groupTerms() => [
        for (final g in jsonDecode(_n.takeString(_n.groupTerms(_h))) as List) (g as List).cast<String>()
      ];

  void close() {
    if (_handle == nullptr) return;
    _n.searchCloseFinalizer.detach(this);
    _n.searchClose(_handle);
    _handle = nullptr;
  }
}

/// The snippets of a finished search opened from its saved matcher
/// ([SearchSession.saveMatcher]): the texts of the rows to show in, their
/// marks out. Needs no index and no search, so a host that keeps its hits
/// scrolls through them reading only the shown rows' texts, also after the
/// index was updated or closed. Holds the matched terms only. Used on the
/// isolate that opened it (on a worker: `SearchWorker.run` keeps it there).
final class Highlighter implements Finalizable {
  Highlighter._(this._handle, this.contextWords) {
    _n.highlighterCloseFinalizer.attach(this, _handle, detach: this);
  }

  /// Opens saved bytes: [contextWords] words of context a side, [matchMode]
  /// as [SearchSession.matchMode]. Bytes that are damaged or of another
  /// version throw a [SeforimEngineException] of kind
  /// [EngineErrorKind.savedMatcher].
  factory Highlighter.open(Uint8List savedMatcher,
          {required int contextWords, SnippetMatchMode matchMode = SnippetMatchMode.bestWindow}) =>
      using((a) {
        if (contextWords < 0) throw RangeError.value(contextWords, 'contextWords');
        final p = a<Uint8>(savedMatcher.isEmpty ? 1 : savedMatcher.length);
        p.asTypedList(savedMatcher.length).setAll(0, savedMatcher);
        return Highlighter._(
            _n.checkPtr(_n.highlighterOpen(p, savedMatcher.length, contextWords, matchMode.index)), contextWords);
      });

  static SeforimNative get _n => SeforimNative.instance;

  Pointer<Void> _handle;

  /// Words of context per side.
  final int contextWords;

  Pointer<Void> get _h => _handle == nullptr ? throw StateError('Highlighter is closed') : _handle;

  /// Each row's snippet, as [SearchSession.locatePairs] gives it (the same
  /// engine code): a row is a hit's text and, for a hit with
  /// [PlacedHit.nextLineId], its next line's ([nextTexts] left out: none has
  /// one). Null: the text does not match. Term ids are this highlighter's own
  /// ([takeNewTerms]).
  List<Snippet?> highlight(List<String> texts, [List<String?>? nextTexts]) {
    final n = texts.length;
    if (n == 0) return [];
    return SearchSession._readPairs(
        SearchSession._withPairs(texts, nextTexts ?? List<String?>.filled(n, null),
            (p, l, np, nl) => _n.takeBuffer(_n.highlighterHighlight(_h, p, l, np, nl, n))),
        n);
  }

  /// Terms added to the term table since the previous call, in id order: a
  /// mark's termId indexes the concatenation of every call's result.
  List<String> takeNewTerms() =>
      (jsonDecode(_n.takeString(_n.highlighterTakeNewTerms(_h))) as List).cast<String>();

  /// Frees it. Idempotent.
  void close() {
    if (_handle == nullptr) return;
    _n.highlighterCloseFinalizer.detach(this);
    _n.highlighterClose(_handle);
    _handle = nullptr;
  }
}

/// How a search was served ([SearchSession.info]).
class SearchInfo {
  const SearchInfo(this.notices, {this.truncated = false, this.declined = false, this.orderStamp = ''});

  /// Notice: relevance order was asked for a phrase / proximity / multi-word
  /// fuzzy query on an index without positions; the hits are in catalog order.
  static const relevanceNeedsPositions = 'relevance_needs_positions';

  /// Notice: the index's FM sidecar file is corrupt, truncated or built over
  /// another dictionary; leading-`*` and fuzzy words ran as walks (same hits,
  /// slower). Rebuild it with `SeforimIndex.buildFmSidecar`.
  static const fmSidecarUnusable = 'fm_sidecar_unusable';

  /// Notices about the search (not errors), e.g. [relevanceNeedsPositions].
  final List<String> notices;

  /// A walk (any word, alternative or negative word) hit its expansion cap
  /// (2000 per segment): terms beyond it were not searched.
  final bool truncated;

  /// The index could not answer exactly and gave no hit (issue G-K1):
  /// [SearchOptions.declineOverCap] with a word over its cap, or a
  /// [SearchOptions.substring] word with no indexable term / no FM sidecar.
  /// The host reads the lines itself.
  final bool declined;

  /// The identity of the catalog order the hits' positions belong to (the
  /// index snapshot searched). Pass it as [SearchOptions.resumeStamp] with
  /// [SearchOptions.afterPosition] to resume safely (issue #12).
  final String orderStamp;

  static SearchInfo fromJson(Map<String, dynamic> j) => SearchInfo((j['notices'] as List).cast<String>(),
      truncated: j['truncated'] as bool, declined: (j['declined'] as bool?) ?? false, orderStamp: (j['order_stamp'] as String?) ?? '');
}

/// What a session's locate calls return for a passing hit (issues #14 / #23;
/// FtsLib `SnippetMatchMode`). The index is the engine's code.
enum SnippetMatchMode {
  /// The best window and its occurrences' marks (the default).
  bestWindow,

  /// The whole text (start 0, end its length) and the marks of EVERY full
  /// occurrence in it (the best window's occurrence rule).
  allMatches,
}

/// One occurrence found by [findAllMatches]: UTF-16 [start] and [length] in
/// the text, and the [term] ordinal (first-seen distinct query word).
final class TextMatch {
  const TextMatch(this.start, this.length, this.term);
  final int start;
  final int length;
  final int term;

  @override
  bool operator ==(Object other) =>
      other is TextMatch && other.start == start && other.length == length && other.term == term;

  @override
  int get hashCode => Object.hash(start, length, term);

  @override
  String toString() => '[$start+$length] #$term';
}

/// Find in an open text, no index or session (issues #14 / #23): every
/// occurrence of [words] (each normalized by the line scanner, its words in
/// order) in [text], with the engine's own word rules (HTML, entities, marks,
/// quotes). [phrase]: only runs of the words in order at consecutive
/// positions; [ignoreQuotes]: geresh / gershayim ignored; [matchMarks]: nikud
/// / te'amim must match as typed (by default both sides drop them).
List<TextMatch> findAllMatches(String text, List<String> words,
    {bool phrase = false, bool ignoreQuotes = false, bool matchMarks = false}) {
  if (text.isEmpty || words.isEmpty) return const [];
  final n = SeforimNative.instance;
  final flags = (phrase ? 1 : 0) | (ignoreQuotes ? 2 : 0) | (matchMarks ? 4 : 0);
  final data = using((a) {
    final (tp, tl) = utf8Native(text, a);
    final ptrs = a<Pointer<Uint8>>(words.length);
    final lens = a<Size>(words.length);
    for (var i = 0; i < words.length; i++) {
      final (p, l) = utf8Native(words[i], a);
      ptrs[i] = p;
      lens[i] = l;
    }
    return n.takeBuffer(n.findAllMatches(tp, tl, ptrs, lens, words.length, flags));
  });
  return [for (var i = 0; i + 2 < data.length; i += 3) TextMatch(data[i], data[i + 1], data[i + 2])];
}

/// The matches of one text found by [findInTexts].
final class TextMatches {
  const TextMatches(this.text, this.matches);

  /// The text's index in the call.
  final int text;

  /// Every occurrence, UTF-16 offsets into the text; [TextMatch.term]
  /// indexes [TextFindResult.terms].
  final List<TextMatch> matches;
}

/// What [findInTexts] found.
final class TextFindResult {
  const TextFindResult(this.texts, this.terms, this.truncated, this.declined);

  /// The matching texts, in the given order.
  final List<TextMatches> texts;

  /// The terms the matches name (term id = index).
  final List<String> terms;

  /// A word's expansion hit its cap ([SearchInfo.truncated]).
  final bool truncated;

  /// The request cannot be answered without an index (a substring search).
  final bool declined;
}

/// Find in texts with no index (a book view, a PDF page, a folder's files):
/// the library search's [options] (words with their flags: wildcards,
/// grammar, fuzzy, spelling variants, alternatives, phrases, distance, order,
/// proximity, word match, negative words) run on [texts] by the same engine
/// code as the library search, so the matches equal the indexed search's on
/// these texts. Each text is its own document (a match never runs from one
/// text into the next; cross-line and same-section matching, books, catalog
/// places, resume and the order option do not apply); the matches come in the given order,
/// every occurrence in a matching text marked. [cancel] stops it (a
/// [SeforimEngineException]).
TextFindResult findInTexts(SearchOptions options, List<String> texts, {SearchCancelToken? cancel}) {
  final n = SeforimNative.instance;
  final json = using((a) {
    final (j, jl) = utf8Native(jsonEncode(options.toJson()), a);
    final ptrs = a<Pointer<Uint8>>(texts.isEmpty ? 1 : texts.length);
    final lens = a<Size>(texts.isEmpty ? 1 : texts.length);
    for (var i = 0; i < texts.length; i++) {
      final (p, l) = utf8Native(texts[i], a);
      ptrs[i] = p;
      lens[i] = l;
    }
    return n.takeString(n.findInTexts(j, jl, ptrs, lens, texts.length, cancel?.handle ?? nullptr));
  });
  final o = jsonDecode(json) as Map<String, dynamic>;
  return TextFindResult(
    [
      for (final m in o['matches'] as List)
        TextMatches(
          (m as Map<String, dynamic>)['text'] as int,
          _triples((m['marks'] as List).cast<int>()),
        ),
    ],
    (o['terms'] as List).cast<String>(),
    o['truncated'] as bool,
    o['declined'] as bool,
  );
}

List<TextMatch> _triples(List<int> marks) =>
    [for (var i = 0; i + 2 < marks.length; i += 3) TextMatch(marks[i], marks[i + 1], marks[i + 2])];
