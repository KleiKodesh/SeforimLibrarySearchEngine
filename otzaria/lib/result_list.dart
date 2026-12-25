part of 'library.dart';

/// The results of one search ([SeforimLibrary.search]), bare: which lines, in
/// the search's order, and their groups. No text is held: a row's title,
/// reference and snippet are read when it is shown ([SeforimLibrary.rows]).
///
/// A list given while the search runs is usable at once: its [length] and
/// [hitCount] stay as they were, the next list has more rows after the same
/// ones. Lists of one search (and of a repeated one) share their arrays, so
/// keeping the last list costs nothing more.
final class ResultList {
  ResultList._(this._held, this._groups, this._show, this.length, this.complete)
      : hitCount = _held.hitCount,
        groupCount = _groups?.length;

  final _Held _held;
  final _Groups? _groups;
  final _Show _show;

  /// The rows to show: the hits, or with a grouping the groups; at most the
  /// search's `maxRows`.
  final int length;

  /// The matching lines so far; the total once [complete]. When the texts
  /// decide the hits (a line regex, or text-level checks on an index without
  /// positions): the lines that passed, never the candidates.
  final int hitCount;

  /// Grouped: the groups so far; their number once [complete].
  final int? groupCount;

  /// The search ran to its end: the last list of the stream.
  final bool complete;

  /// How the rows are grouped (null: a row per hit).
  Grouping? get grouping => _groups?.grouping;

  /// The exact total and the hits per book; null before [complete]. Built
  /// from the held arrays at each call.
  HitCounts? get counts => complete ? _held.counts() : null;

  /// The word forms the search matched (what to mark in an opened book:
  /// [SeforimLibrary.findInText]); empty before [complete]. A line regex
  /// matches no index words: take a row's words from [SearchHit.highlights].
  List<String> get terms => complete ? _held.terms : const [];

  /// The word forms each word of the query expanded to and matched
  /// ([SearchSession.groupTerms]): a list per word group, in the query's
  /// order, empty for one not searched or without a match. What
  /// `generateIndexHighlightPattern` takes as `perWordTerms` to paint the
  /// opened book. Empty before [complete].
  List<List<String>> get wordTerms => complete ? _held.wordTerms : const [];

  /// The search kept fewer hits than matched ([SearchInfo.truncated]: a
  /// walk's cap, or the request's [SearchOptions.maxHits]). Set on the last
  /// list.
  bool get truncated => complete && _held.truncated;
}

/// The rows of a [ResultList] can no longer be read, or a search ended
/// without one: it was stopped before its end, or the library (or the user
/// index it read) was closed.
final class SearchEndedError extends StateError {
  SearchEndedError(super.message);
}

/// How a list's rows are shown: no part of what the search finds.
typedef _Show = ({int contextWords, SnippetMatchMode matchMode, HitReference reference});

/// Integers added in order, in chunks: a full chunk is kept in 4 bytes a
/// value when all of it fits, else 8. A [sparse] chunk holding only -1 takes
/// nothing.
final class _Ints {
  _Ints({this.sparse = false});
  final bool sparse;

  static const _bits = 12, _chunk = 1 << _bits, _mask = _chunk - 1;
  static final _none = Int32List(_chunk)..fillRange(0, _chunk, -1);

  final _full = <List<int>>[];
  Int64List? _open;
  var length = 0, bytes = 0;

  void add(int value) {
    final open = _open ??= Int64List(_chunk);
    open[length++ & _mask] = value;
    if (length & _mask == 0) _keep(open);
  }

  /// No more values are added: the open chunk is cut to its values.
  void seal() {
    if (_open case final open?) _keep(Int64List.sublistView(open, 0, length & _mask));
  }

  void _keep(Int64List chunk) {
    _open = null;
    if (sparse && chunk.every((v) => v == -1)) {
      _full.add(_none);
      return;
    }
    final small = chunk.every((v) => v == v.toSigned(32));
    _full.add(small ? Int32List.fromList(chunk) : Int64List.fromList(chunk));
    bytes += chunk.length * (small ? 4 : 8);
  }

  List<int> _chunkOf(int i) => i >> _bits < _full.length ? _full[i >> _bits] : _open!;

  int operator [](int i) => _chunkOf(i)[i & _mask];

  /// [value] in place of a value already added; it fits in 4 bytes, and the
  /// list is not [sparse] (a chunk of -1 is shared).
  void operator []=(int i, int value) => _chunkOf(i)[i & _mask] = value;
}

/// The groups of a search's hits, in the order of their first hit: each
/// group's first hit, its size and its next [mergedSiblingsCap] hits (a chain
/// through [_sibling]).
final class _Groups {
  _Groups(this.grouping);
  final Grouping grouping;

  final _first = _Ints(), _size = _Ints(), _chain = _Ints();
  final _sibling = _Ints(), _nextSibling = _Ints();

  /// The group of each key met, while the hits are grouped: many small maps by
  /// the key's low bits, as one map of a million keys holds the isolate for
  /// long each time it grows.
  var _byKey = [for (var i = 0; i < _maps; i++) <int, int>{}];
  static const _maps = 256;

  /// The hits grouped so far.
  var grouped = 0;

  int get length => _first.length;
  int get bytes => _first.bytes + _size.bytes + _chain.bytes + _sibling.bytes + _nextSibling.bytes;

  /// The next hit, with its key (null: a group of its own).
  void add(int? key) {
    final hit = grouped++;
    final groups = key == null ? null : _byKey[key & (_maps - 1)];
    final g = groups?[key];
    if (g == null) {
      if (key != null) groups?[key] = length;
      _first.add(hit);
      _size.add(1);
      _chain.add(-1);
      return;
    }
    final size = _size[g] = _size[g] + 1;
    if (size > mergedSiblingsCap + 1) return;
    final at = _sibling.length;
    _sibling.add(hit);
    _nextSibling.add(-1);
    var last = _chain[g];
    if (last < 0) {
      _chain[g] = at;
      return;
    }
    while (_nextSibling[last] >= 0) {
      last = _nextSibling[last];
    }
    _nextSibling[last] = at;
  }

  void seal() {
    _byKey = const [];
    for (final list in [_first, _size, _chain, _sibling, _nextSibling]) {
      list.seal();
    }
  }

  int first(int group) => _first[group];
  int size(int group) => _size[group];

  /// The group's hits after its first, at most [mergedSiblingsCap].
  List<int> siblings(int group) =>
      [for (var at = _chain[group]; at >= 0; at = _nextSibling[at]) _sibling[at]];
}

/// What is held of one search, for every list of it.
final class _Held {
  /// The hits' line ids, in the search's order; the next line of each
  /// cross-line hit, -1 for the others.
  final lines = _Ints(), next = _Ints(sparse: true);

  /// The finished groupings of these hits.
  final groups = <Grouping, _Groups>{};
  var hitCount = 0;

  /// The running search (its session locates the rows until [matcher] does).
  AsyncSearchSession? session;

  /// The search's saved matcher, once it ended.
  Uint8List? matcher;
  var terms = const <String>[];
  var wordTerms = const <List<String>>[];
  var truncated = false;
  var _total = 0, _validated = 0;
  var _books = Int64List(0), _bookHits = Int64List(0);

  void add(PlacedHit h) {
    lines.add(h.lineId);
    next.add(h.nextLineId ?? -1);
  }

  void setCounts(HitCounts c) {
    _total = c.total;
    _validated = c.validated;
    _books = Int64List.fromList([...c.byBook.keys]);
    _bookHits = Int64List.fromList([...c.byBook.values]);
  }

  HitCounts counts() =>
      HitCounts(_total, {for (var i = 0; i < _books.length; i++) _books[i]: _bookHits[i]}, _validated, true);

  int get bytes =>
      lines.bytes +
      next.bytes +
      groups.values.fold<int>(0, (n, g) => n + g.bytes) +
      _books.lengthInBytes +
      _bookHits.lengthInBytes +
      terms.fold<int>(0, (n, t) => n + 2 * t.length) +
      wordTerms.fold<int>(0, (n, g) => n + 8 * g.length) + // the strings are those of [terms]
      (matcher?.length ?? 0);
}

/// The last searches, the least recently used dropped first: at most
/// [maxSearches], [maxBytes] together. In memory only.
final class _RecentSearches {
  var maxSearches = 100, maxBytes = 32 << 20;

  /// By request, the least recently used first. One order stamp per request:
  /// a search of a changed index takes the place of the old one.
  final _byRequest = <String, ({String stamp, _Held held})>{};

  static int _bytesOf(String request, _Held held) => 2 * request.length + held.bytes;

  int get length => _byRequest.length;
  int get bytes => _byRequest.entries.fold(0, (n, e) => n + _bytesOf(e.key, e.value.held));

  String? stampOf(String request) => _byRequest[request]?.stamp;

  /// The search of [request] on the index of [stamp], now the most recently
  /// used; one of another stamp is dropped.
  _Held? take(String request, String stamp) {
    final e = _byRequest.remove(request);
    if (e == null || e.stamp != stamp) return null;
    _byRequest[request] = e;
    return e.held;
  }

  /// Keeps [held]. One larger than all the room is not kept, and drops no
  /// other.
  void put(String request, String stamp, _Held held) {
    _byRequest.remove(request);
    if (_bytesOf(request, held) > maxBytes) return;
    _byRequest[request] = (stamp: stamp, held: held);
    trim();
  }

  /// [held] grew by a grouping: its room is looked at again, when it is kept.
  void grown(String request, _Held held) {
    if (_byRequest[request] case final e? when identical(e.held, held)) put(request, e.stamp, held);
  }

  /// Drops the least recently used until the rest fits.
  void trim() {
    var total = bytes;
    while (_byRequest.length > maxSearches || total > maxBytes) {
      final oldest = _byRequest.keys.first;
      total -= _bytesOf(oldest, _byRequest.remove(oldest)!.held);
    }
  }

  void clear() => _byRequest.clear();
}

/// A search running in the engine for every listener that asked for it.
final class _EngineSearch {
  final token = SearchCancelToken();
  final held = _Held();
  final listeners = <_SearchRun>{};

  /// The order stamp of the index it reads; null when it failed before.
  final stamp = Completer<String?>();
  void stamped(String? value) {
    if (!stamp.isCompleted) stamp.complete(value);
  }

  /// Completes when its session is closed: with [held] whole, or its error.
  final done = Completer<void>()..future.ignore();
  Future<void> get ended => done.future.then((_) {}, onError: (_) {});

  void check() {
    if (token.isCancelled) throw SearchCancelledException('search cancelled');
  }
}

/// One listener of [SeforimLibrary.search]: its cancel token, and why it was
/// ended. The engine's search ends when its last listener leaves.
final class _SearchRun {
  _SearchRun(this._cancel) {
    _cancel?.whenCancelled.then((_) => leave());
  }

  final SearchCancelToken? _cancel;
  final _finished = Completer<void>(), _left = Completer<void>();
  _EngineSearch? _search;
  Object? _ended;

  /// What reads the texts of its grouping, closed with it.
  TextKeyReaders? readers;

  /// Groups and lists the hits held by now.
  Future<void> Function()? _show;
  var _showing = Future<void>.value();

  /// Completes when nothing of it runs (the last listener of a search: nor of
  /// the search).
  Future<void> get finished => _finished.future;

  _EngineSearch join(_EngineSearch search) {
    search.listeners.add(this);
    return _search = search;
  }

  /// Leaves its search, which ends at once inside the engine when no listener
  /// is left. Completes when its own reads ended.
  Future<void> leave() {
    final search = _search;
    _search = null;
    if (search != null && search.listeners.remove(this) && search.listeners.isEmpty && !search.done.isCompleted) {
      search.token.cancel();
    }
    if (!_left.isCompleted && (_ended != null || (_cancel?.isCancelled ?? false))) {
      _left.complete();
      readers?.close();
    }
    return _showing;
  }

  /// Ends it with [why].
  void end(String why) => _fail(SearchEndedError(why));

  void _fail(Object error) {
    if (_finished.isCompleted) return;
    _ended ??= error;
    leave();
  }

  void check() {
    if (_ended case final e?) throw e;
    if (_cancel?.isCancelled ?? false) throw SearchCancelledException('search cancelled');
  }

  /// [future], or the end of this listener if that comes first.
  Future<T> wait<T>(Future<T> future) async {
    await Future.any<void>([future, _left.future]);
    check();
    return future;
  }

  /// Shows the hits held by now, one call after the other; an error ends this
  /// listener only.
  Future<void> show() => _showing = _showing.then((_) async {
        if (_left.isCompleted) return;
        try {
          await _show?.call();
        } catch (e) {
          _fail(e);
        }
      });
}

/// The matcher of [s], saved for [_highlight] when the search ends.
Future<Uint8List> _savedMatcher(AsyncSearchSession s) => s.saveMatcher();

/// Locates lines ([next]: a cross-line hit's next line) with a [matcher] of
/// [_savedMatcher], as the search's own session did: null for a line that
/// does not match. The one place that uses the engine's [Highlighter].
Future<List<Snippet?>> _highlight(
        SearchWorker worker, Uint8List matcher, _Show show, List<String> texts, List<String?> next) =>
    worker.run(_highlighting(matcher, show.contextWords, show.matchMode, texts, next));

/// What [_highlight] runs on the worker (built here: it holds these values only).
Object? Function(WorkerObjects) _highlighting(
        Uint8List matcher, int contextWords, SnippetMatchMode mode, List<String> texts, List<String?> next) =>
    (_) {
      final h = Highlighter.open(matcher, contextWords: contextWords, matchMode: mode);
      try {
        return h.highlight(texts, next);
      } finally {
        h.close();
      }
    };
