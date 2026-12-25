// The ready-made host API: a few direct calls a screen makes (open, search
// -> ready results with text, snippet and highlights, counts, find in a book,
// build or update the index, user documents), with the engine on a worker
// isolate and seforim.db read by line id through the host's
// SeforimDataSource. Everything below it stays public for hosts that need the
// low-level calls.
import 'dart:async';
import 'dart:convert' show jsonEncode, utf8;
import 'dart:io' show Platform, stderr;
import 'dart:typed_data' show Int32List, Int64List, Uint8List;

import 'otzaria_search.dart';
import 'async_semantic.dart';
import 'semantic_search.dart';
import 'data_source.dart';
import 'grouping.dart';
import 'index_builder.dart';
import 'note_ids.dart' show isVirtualId;
import 'note_layout.dart' show LineNote, otzariaNoteLayout;
import 'seforim_sql_db.dart' show SeforimSqlDb;
import 'text_keys.dart';
import 'user_documents.dart';
import 'user_index.dart';

part 'result_list.dart';

/// One ready result: where it is, its text and the highlighted snippet.
final class SearchHit {
  const SearchHit({
    required this.hitIndex,
    required this.lineId,
    required this.bookId,
    required this.bookTitle,
    required this.lineIndex,
    required this.reference,
    required this.text,
    required this.snippet,
    this.before = '',
    this.after = '',
    this.nextLineId,
    this.groupSize = 1,
    this.siblings = const [],
    this.userSource,
  });

  /// The hit's index among the search's hits, in its order (ungrouped: its
  /// row in the [ResultList]).
  final int hitIndex;

  /// [bookId]: 0 when the database no longer holds the line.
  final int lineId, bookId, lineIndex;
  final String bookTitle, reference;

  /// The line's full text (HTML as stored); for a cross-line hit the line,
  /// "\n" and the next line ([Snippet.breakAt]).
  final String text;

  /// The window to show and its marks, UTF-16 offsets into [text]. Null when
  /// the line no longer matches (the DB changed since the index was built).
  final Snippet? snippet;

  /// Plain context around a short window (the same book's neighbour lines).
  final String before, after;

  /// A cross-line hit: the next line it continues onto.
  final int? nextLineId;

  /// Grouped results ([SeforimLibrary.search] `grouping`): the hits in this
  /// hit's group (it is the group's first, its representative) and up to
  /// [mergedSiblingsCap] of the others.
  final int groupSize;
  final List<GroupSibling> siblings;

  /// A user document's line ([SeforimIndex.isUserId]): its document key,
  /// locator (e.g. a PDF page) and line number; null for a library line.
  /// [bookTitle] is then the document key, [lineIndex] the line number and
  /// [reference] empty (the host names its documents).
  final UserLineSource? userSource;

  /// The highlighted words as (start, end) ranges into [text].
  List<(int, int)> get highlights => [for (final m in snippet?.marks ?? const <SnippetMark>[]) (m.start, m.start + m.length)];
}

/// Another hit of a grouped result's group.
final class GroupSibling {
  const GroupSibling(this.lineId, this.bookId, this.bookTitle, this.lineIndex, this.reference, {this.userSource});
  final int lineId, bookId, lineIndex;
  final String bookTitle, reference;

  /// A user document line's source (its document key and locator, e.g. a PDF
  /// page), as [SearchHit.userSource]; null for a library line.
  final UserLineSource? userSource;
}

/// One line found by [SeforimLibrary.findInBook] with every occurrence in it.
final class BookMatch {
  const BookMatch(this.lineId, this.lineIndex, this.text, this.matches);
  final int lineId, lineIndex;
  final String text;
  final List<TextMatch> matches;
}

/// The hits of the first read of a search (about a screen, so they are shown
/// at once); the reads after it grow.
const int _firstChunk = 50;

/// The most hits asked of the engine at once, the most taken over from it at
/// once, and the most lines whose texts or sections are read at once.
const int _maxPull = 65536, _maxHitsRead = 8192, _maxTextsRead = 1024;

/// The most lines whose texts are read at once for [Grouping.identicalText], off
/// this isolate: read in the order they are stored, the more the better.
const int _maxKeysRead = 262144;

/// The longest a grouping holds this isolate before it lets others run.
const int _holdMs = 4;

/// The time between two lists of a running search, past the first screen.
const int _listEveryMs = 100;

/// `SEFORIM_LIBRARY_TIMING=1`: [SeforimLibrary.search] writes, per read of
/// hits the texts decide, the candidates read, how many passed and its
/// milliseconds to stderr, as the engine's `SEFORIM_ENGINE_TIMING`.
final bool _timing = Platform.environment['SEFORIM_LIBRARY_TIMING'] == '1';

/// seforim.db + its index, ready to search; optionally a user index of host
/// documents beside it (issue #44).
final class SeforimLibrary {
  SeforimLibrary._(this.source, this._opener, this.worker, this.indexDir, this._ownsSource);

  /// The host's database access (titles, refs, texts by line id).
  final SeforimDataSource source;
  final bool _ownsSource;
  final SeforimDataSourceOpener _opener;

  /// The engine's worker isolate (low-level calls).
  final SearchWorker worker;
  final String indexDir;

  /// The index reads lines of parts ([IndexOptions.textParts]): a library
  /// line's text is the line with its notes laid out as Otzaria's
  /// ([withNotes]).
  bool _textParts = false;
  Map<int, String>? _titles;
  Map<int, String>? _userTitles;
  UserIndex? _user;

  /// Builds the index when missing or stale, else applies the per-book
  /// update; progress until [IndexBuildStage.done]. [open] opens the host's
  /// [SeforimDataSource] on the build isolate. Call before
  /// [SeforimLibrary.open] on a first run, and on a DB change (close the
  /// library first: a rebuild replaces the directory; then open again).
  ///
  /// [bookOrder]: the host's own book order (book ids, first first): the build,
  /// the per-book update and its repack follow it; an index in another order
  /// (built before it was given, or the catalog order changed) is repacked
  /// into it, so the host never re-sorts. [threads] / [lowPriority]: the writers' resources (an
  /// economy mode: 1 thread, low priority). The stream ends when the index is
  /// searchable: an update's background merge goes on behind it.
  static Stream<IndexBuildProgress> buildOrUpdateIndex(SeforimDataSourceOpener open, String indexDir,
          {IndexOptions options = const IndexOptions(),
          Future<void>? cancel,
          String? nativePath,
          List<int>? bookOrder,
          int threads = 0,
          bool lowPriority = false}) =>
      SeforimIndexBuilder.ensure(open, indexDir,
          options: options,
          cancel: cancel,
          nativePath: nativePath,
          bookOrder: bookOrder,
          threads: threads,
          lowPriority: lowPriority);

  /// True when [indexDir] needs [buildOrUpdateIndex] before [open].
  static bool needsBuild(String indexDir, {IndexOptions? options}) =>
      SeforimIndexBuilder.needsBuild(indexDir, options: options);

  /// Opens the index at [indexDir] on a worker isolate, reading the database
  /// through [source] (the host's own data layer), and reads the book titles
  /// once (the result pages need them). [opener] opens the same database again
  /// on another isolate (as for [buildOrUpdateIndex]): [Grouping.identicalText]
  /// reads the hits' texts there, through at most four data sources of its own,
  /// and closes them when the grouping ends. [closeSource]: [close]
  /// also closes [source]. [userIndexDir]: also opens (with
  /// [createUserIndex], creates) that user index and attaches it
  /// ([openUserIndex]). [warm]: the worker's index warms the pages a first
  /// search reads ([SearchWorker.spawn] `warm`).
  static Future<SeforimLibrary> open(String indexDir,
      {required SeforimDataSource source,
      required SeforimDataSourceOpener opener,
      bool closeSource = false,
      String? userIndexDir,
      bool createUserIndex = false,
      String? nativePath,
      bool warm = true}) async {
    final worker = await SearchWorker.spawn(indexDir, nativePath: nativePath, warm: warm);
    final lib = SeforimLibrary._(source, opener, worker, indexDir, closeSource);
    try {
      // lines of parts: every text given back is the line joined with its notes
      final info = await worker.info();
      lib._textParts = info.textParts;
      if (info.oldNoteLayout) {
        throw StateError('the index was built with the old appended footnote layout: rebuild it '
            '(needsBuild / buildOrUpdateIndex)');
      }
      if (lib._textParts && source.hasNotes && source is! LineNotesSource) {
        throw ArgumentError.value(source, 'source',
            'the index reads lines of parts (IndexOptions.textParts) and the database holds footnotes: '
                'the source must read them per line (LineNotesSource)');
      }
    } catch (_) {
      await worker.close();
      rethrow;
    }
    // the book titles every result page shows, read here once, so the first
    // search after the app starts does not wait for them (CONTRIBUTING.md
    // "Search speed": the cold first search as low as practical)
    try {
      await lib.bookTitles();
    } catch (_) {
      await worker.close();
      rethrow;
    }
    if (userIndexDir != null) {
      try {
        await lib.openUserIndex(userIndexDir, create: createUserIndex);
      } catch (_) {
        await worker.close();
        rethrow;
      }
    }
    return lib;
  }

  /// Book titles by id (virtual notes books included), cached until the index
  /// changes ([reload]).
  Future<Map<int, String>> bookTitles() async {
    if (_titles case final titles?) return titles;
    final reloads = _reloads;
    final titles = await source.bookTitles();
    if (reloads == _reloads) _titles = titles; // else read before the change, maybe
    return titles;
  }

  // -- user documents (issue #44) --

  /// Opens the user index at [directory] (with [create], a fresh one with the
  /// library's index options, WIPING the directory) and attaches it:
  /// searches read both by default ([SearchOptions.sources]). Returns true
  /// when the index had an older layout and was created fresh in its place:
  /// [documents] is then empty and the host feeds every document again
  /// ([updateUserDocuments]; a stamp-based sync re-puts them all).
  Future<bool> openUserIndex(String directory, {bool create = false}) async {
    await closeUserIndex();
    final i = await worker.info();
    final (u, rebuilt) =
        await UserIndex.open(worker, directory, create: create, library: IndexOptions(positions: i.positions, keepMarks: i.keepMarks, textParts: i.textParts));
    _user = u;
    return rebuilt;
  }

  /// Detaches and closes the user index. A running search ends with
  /// [SearchEndedError]; rows being read are read to their end first, and a
  /// search or rows asked for meanwhile wait for it.
  Future<void> closeUserIndex() async {
    while (_userClosing != null) {
      await _userClosing!.future;
    }
    final closing = _userClosing = Completer<void>();
    try {
      await _endSearches('the user index was closed');
      if (_rowsRead case final reading?) await reading.future;
      _userTitles = null;
      final u = _user;
      _user = null;
      await u?.close();
    } finally {
      _userClosing = null;
      closing.complete();
    }
  }

  /// Set while [closeUserIndex] runs: nothing starts then, since its user
  /// lines would be hits without texts. Waited for where the work starts, with
  /// no other await between the last look and the start (a close asked for in
  /// between would not see the work, nor the work the close).
  Completer<void>? _userClosing;

  /// The open user index (null without one).
  UserIndex? get userIndex => _user;

  /// The user index's documents (key, stamp, book id, line count).
  Future<List<UserDocumentInfo>> documents() async => _user?.documents() ?? const [];

  /// Where user lines come from (null for a library line).
  Future<List<UserLineSource?>> lineSources(List<int> lineIds) async =>
      _user?.lineSources(lineIds) ?? List<UserLineSource?>.filled(lineIds.length, null);

  /// The stored texts of user lines (null for a library line).
  Future<List<String?>> userLineTexts(List<int> lineIds) async =>
      await _user?.lineTexts(lineIds) ?? List<String?>.filled(lineIds.length, null);

  /// Adds or replaces the documents [put] (by key) and deletes the documents
  /// [delete] in ONE commit of the user index; with [merge] (default) then
  /// merges it to one segment and rebuilds its FM sidecar (leading `*`,
  /// fuzzy). Returns how many of [delete] were indexed. [threads] (0 = the
  /// engine's default) and [lowPriority] (indexing threads at background
  /// priority) are passed to the writer: a host's economy indexing mode.
  /// [cancel] stops the merge and the sidecar build, not the commit ([UserIndex.update]).
  Future<int> updateUserDocuments(
      {List<UserDocument> put = const [],
      List<String> delete = const [],
      bool merge = true,
      int threads = 0,
      bool lowPriority = false,
      SearchCancelToken? cancel}) async {
    _userTitles = null;
    final u = _user ?? (throw StateError('no user index is open (openUserIndex)'));
    return u.update(
        put: [for (final d in put) (d.key, d.stamp, d.lines, true)],
        delete: delete,
        merge: merge,
        threads: threads,
        lowPriority: lowPriority,
        cancel: cancel);
  }

  Future<Map<int, String>> _userBookTitles() async =>
      _userTitles ??= {for (final d in await documents()) d.bookId: d.key};

  /// The texts of [ids]: library lines from [source], user lines from the
  /// user index (it stores them).
  Future<Map<int, String>> _texts(Iterable<int> ids) async {
    final user = <int>[], lib = <int>[];
    for (final id in ids) {
      (_isUser(id) ? user : lib).add(id);
    }
    final clock = _timing && lib.length >= 100 ? (Stopwatch()..start()) : null;
    final read = lib.isEmpty ? <int, String>{} : Map<int, String>.of(await source.lineTexts(lib));
    final sql = clock?.elapsedMicroseconds;
    final out = lib.isEmpty ? read : await withNotes(read);
    if (clock != null) {
      var units = 0;
      for (final t in out.values) {
        units += t.length;
      }
      stderr.writeln('  [library] texts of ${lib.length} lines ($units UTF-16 units): read ${(sql! / 1000).toStringAsFixed(1)} ms, '
          'notes ${((clock.elapsedMicroseconds - sql) / 1000).toStringAsFixed(1)} ms');
    }
    if (user.isNotEmpty) {
      final t = await userLineTexts(user);
      for (var i = 0; i < user.length; i++) {
        if (t[i] case final x?) out[user[i]] = x;
      }
    }
    return out;
  }

  /// [texts] (library line texts by id, as [SeforimDataSource.lineTexts]
  /// reads them) as the index reads them: on an index of lines of parts
  /// ([IndexOptions.textParts]) every library line laid out as
  /// [otzariaNoteLayout] (the index builder's rule), in place; otherwise
  /// unchanged. What a host passes to the engine's checks, and shows, for a
  /// hit's text ([snippetTexts] does the same).
  Future<Map<int, String>> withNotes(Map<int, String> texts) async {
    if (!_textParts) return texts;
    // every real line: its footnote markers leave the line even without notes
    final ids = [for (final id in texts.keys) if (!isVirtualId(id) && !_isUser(id)) id];
    if (ids.isEmpty) return texts;
    final rows = source.hasNotes ? await (source as LineNotesSource).lineNoteRows(ids) : const <int, List<LineNote>>{};
    for (final id in ids) {
      texts[id] = otzariaNoteLayout(texts[id]!, rows[id]);
    }
    return texts;
  }

  /// [SeforimDataSource.snippetTexts] with each line's text as the index
  /// reads it ([withNotes]; the neighbour context stays the plain lines): the
  /// fetch for a host's [SnippetTextCache].
  Future<Map<int, SnippetText>> snippetTexts(List<int> lineIds, List<int> shortLineIds) async {
    final read = await source.snippetTexts(lineIds, shortLineIds);
    if (!_textParts) return read;
    final texts = await withNotes({for (final e in read.entries) e.key: e.value.text});
    return {
      for (final e in read.entries) e.key: SnippetText(e.value.lineId, texts[e.key]!, e.value.before, e.value.after),
    };
  }

  /// Book and line index of [ids] (a user line: its document's book id and
  /// line number), and the user lines' sources.
  Future<(Map<int, LineLocation>, Map<int, UserLineSource>)> _locations(Iterable<int> ids) async {
    final user = <int>[], lib = <int>[];
    for (final id in ids) {
      (_isUser(id) ? user : lib).add(id);
    }
    final where = lib.isEmpty ? <int, LineLocation>{} : Map<int, LineLocation>.of(await source.lineLocations(lib));
    final sources = <int, UserLineSource>{};
    if (user.isNotEmpty) {
      final s = await lineSources(user);
      for (var i = 0; i < user.length; i++) {
        if (s[i] case final x?) {
          sources[user[i]] = x;
          where[user[i]] = (bookId: _userBookOf(user[i]), lineIndex: x.line);
        }
      }
    }
    return (where, sources);
  }

  // the user id layout (user_index.dart)
  static const _userBase = userIdBase;
  static bool _isUser(int id) => isUserId(id);
  static int _userBookOf(int lineId) => userBookOf(lineId);

  /// The sameSection key of a user line: its document + locator (e.g. one
  /// PDF page). Negative, so it never meets a library TOC entry id.
  static int _userSectionKey(int lineId, int locator) =>
      -1 - (((((lineId - _userBase) >> 22) & 0x7fffff) << 32) | (locator & 0xffffffff));

  static const _neighbourRadius = 2;

  /// Snippet context of short user rows: the non-empty lines of the same
  /// document within 2 lines on each side, joined by single spaces in
  /// document order (the library's rule, [SeforimDataSource.snippetTexts]).
  Future<Map<int, SnippetText>> _userContext(List<int> ids, Map<int, String> texts) async {
    bool sameDoc(int a, int b) => a >= 0 && a >> 24 == b >> 24;
    final want = <int>{
      for (final id in ids)
        for (var d = -_neighbourRadius; d <= _neighbourRadius; d++)
          if (d != 0 && sameDoc(id + d, id) && !texts.containsKey(id + d)) id + d
    };
    final more = want.isEmpty ? const <int, String>{} : await _texts(want);
    String side(int id, int from, int to) => [
          for (var d = from; d <= to; d++)
            if (sameDoc(id + d, id))
              if ((texts[id + d] ?? more[id + d]) case final t? when t.isNotEmpty) t
        ].join(' ');
    return {
      for (final id in ids)
        if (texts[id] case final t?)
          id: SnippetText(id, t, side(id, -_neighbourRadius, -1), side(id, 1, _neighbourRadius)),
    };
  }

  // -- search: run once, its bare results held, rows read when shown --

  final _recent = _RecentSearches();
  final _runs = <_SearchRun>{};

  /// The searches running in the engine, by their request and how their
  /// session locates rows: the same one asked for again joins it.
  final _running = <(String, int, SnippetMatchMode), _EngineSearch>{};
  var _closed = false;

  /// The most searches held for a repeated one, and the most bytes they hold
  /// together ([ResultList]s; in memory only). The least recently used go
  /// first.
  int get maxHeldSearches => _recent.maxSearches;
  int get maxHeldBytes => _recent.maxBytes;
  set maxHeldSearches(int n) => _recent
    ..maxSearches = n
    ..trim();
  set maxHeldBytes(int n) => _recent
    ..maxBytes = n
    ..trim();

  /// The searches held now, and their bytes.
  int get heldSearches => _recent.length;
  int get heldBytes => _recent.bytes;

  /// How many times [search] ran a search in the engine: rows, a repeated
  /// search and another grouping of it run none, also while it runs.
  int get engineSearches => _engineSearches;
  var _engineSearches = 0;

  /// Runs [options] once, to its end, and streams its [ResultList]: the first
  /// as soon as there is a row to show, then a longer one from time to time,
  /// and the last with [ResultList.complete] (the exact total, the hits per
  /// book, the matched words). Show rows with [rows]; the search never waits
  /// for the host, and scrolling never runs a search.
  ///
  /// The bare results stay in memory ([maxHeldSearches], [maxHeldBytes]): the
  /// same request again, also with another [grouping], [maxRows], [matchMode],
  /// [SearchOptions.contextWords] or [SearchOptions.hitReference], gives its
  /// list without a search, until the index (or the user index) changes. While
  /// it still runs, the same request with another [grouping], [maxRows] or
  /// [SearchOptions.hitReference] joins it, from the hits found so far.
  ///
  /// [grouping]: rows are groups ([SearchHit.groupSize]), in the order of
  /// their first hit; while the search runs, a group's size is the one so far.
  /// [maxRows] > 0: the most rows a list shows (the totals stay the whole
  /// search's; [SearchOptions.maxHits] makes the search itself smaller).
  /// Cancelling its last subscription stops the search (complete when nothing
  /// of it runs); [cancel], cancelled on this isolate, ends this stream with
  /// [SearchCancelledException]. The lists of a search stopped before its end
  /// give no more rows.
  Stream<ResultList> search(SearchOptions options,
      {Grouping? grouping,
      int maxRows = 0,
      SearchCancelToken? cancel,
      SnippetMatchMode matchMode = SnippetMatchMode.bestWindow}) {
    final run = _SearchRun(cancel);
    late final StreamController<ResultList> out;
    out = StreamController<ResultList>(
      onListen: () => _run(run, out, options, grouping, maxRows, matchMode),
      onCancel: () {
        run.end('the search was stopped before its end');
        return run.finished;
      },
    );
    return out.stream;
  }

  Future<void> _run(_SearchRun run, StreamController<ResultList> out, SearchOptions options, Grouping? grouping,
      int maxRows, SnippetMatchMode matchMode) async {
    while (_userClosing != null) {
      await _userClosing!.future;
    }
    _runs.add(run);
    _EngineSearch? search;
    try {
      if (_closed) throw SearchEndedError('the library is closed');
      run.check();
      final show = (contextWords: options.contextWords, matchMode: matchMode, reference: options.hitReference);
      var request = _requestKey(options);
      _Held? kept;
      // the index is asked only when there is a held search
      if (_recent.stampOf(request) != null) {
        final stamp = await _orderStamp(options.sources);
        run.check();
        kept = _recent.take(request, stamp);
      }
      while (kept == null && search == null) {
        // as the request is now (the host may have changed the options since);
        // no await between the look for a running search and the join or start
        request = _requestKey(options);
        final key = (request, show.contextWords, matchMode);
        final running = _running[key];
        if (running == null || running.token.isCancelled) {
          search = _running[key] = run.join(_EngineSearch());
          unawaited(_collect(search, options, matchMode, request));
          break;
        }
        search = run.join(running);
        final stamp = await _orderStamp(options.sources);
        run.check();
        if (await run.wait(running.stamp.future) != stamp) {
          // the index changed since it started (or it failed before)
          search = null;
          if (identical(_running[key], running)) _running.remove(key);
          await run.leave();
          // when it left last: nothing of the old search runs behind this one
          if (running.listeners.isEmpty) await running.ended;
          run.check();
        }
      }
      final held = kept ?? search!.held;
      var groups = grouping == null ? null : held.groups[grouping] ?? _Groups(grouping);
      ResultList list(bool complete) {
        final rows = groups?.length ?? held.lines.length;
        return ResultList._(held, groups, show, maxRows > 0 && rows > maxRows ? maxRows : rows, complete);
      }

      final readers = grouping == Grouping.identicalText ? run.readers = TextKeyReaders(_opener) : null;
      final sinceList = Stopwatch()..start();
      var shown = 0;
      // each read until a screen of rows is shown, then from time to time
      bool due() => shown < _firstChunk || sinceList.elapsedMilliseconds >= _listEveryMs;
      Future<void> arrived() async {
        if (out.isPaused || !due()) return;
        final l = list(false);
        if (l.length == shown) return;
        shown = l.length;
        sinceList.reset();
        out.add(l);
        // one turn of the event loop: the listener takes the list and asks for
        // its rows (or cancels) before the next read
        await Future<void>.delayed(Duration.zero);
      }

      run._show = () async {
        if (groups == null) return arrived();
        // no list due while the search runs: the hits wait for the next one, so
        // the grouping does not hold the search up
        if (search != null && !search.done.isCompleted && !due()) return;
        await _group(run, held, groups, readers, arrived);
      };
      if (search != null) {
        // what is held already (a joined search), at once
        await run.show();
        await run.wait(search.done.future);
      }
      if (groups != null && !held.groups.containsKey(grouping)) {
        await run.show();
        run.check();
        // another listener may have finished the same grouping meanwhile
        if (!held.groups.containsKey(grouping)) {
          held.groups[grouping!] = groups..seal();
          _recent.grown(request, held);
        }
      }
      if (groups != null) groups = held.groups[grouping];
      run.check();
      out.add(list(true));
    } catch (e, st) {
      // dropped when the listener cancelled; ending a search cancels the engine
      out.addError(run._ended ?? e, st);
    } finally {
      await run.leave();
      await run.readers?.close();
      // the last to leave waits until nothing of the search runs
      if (search != null && search.listeners.isEmpty) await search.ended;
      _runs.remove(run);
      run._finished.complete();
      // not awaited: it completes only when the listener took the last list
      unawaited(out.close());
    }
  }

  /// What a search finds, as text: the request without what only changes how
  /// its rows are shown.
  static String _requestKey(SearchOptions options) => jsonEncode(options.toJson()..remove('context_words'));

  /// The order stamp ([SearchInfo.orderStamp]) a search of [sources] would
  /// have now, from a request that reads no words and no lines.
  Future<String> _orderStamp(SearchSources sources) async {
    final s = await worker.searchStreaming(
        SearchOptions(terms: const [], sources: sources, positionRanges: const []));
    try {
      return (await s.info()).orderStamp;
    } finally {
      await s.close();
    }
  }

  /// Runs [search] into its [_EngineSearch.held], to its end, showing each
  /// read to its listeners, and keeps it for a repeated one.
  Future<void> _collect(
      _EngineSearch search, SearchOptions options, SnippetMatchMode matchMode, String request) async {
    final held = search.held;
    _engineSearches++;
    try {
      final s = await worker.searchStreaming(options, cancel: search.token);
      try {
        // sent before the first read, so it does not wait behind one
        unawaited(s.info().then((i) => search.stamped(i.orderStamp), onError: (_) => search.stamped(null)));
        if (matchMode != SnippetMatchMode.bestWindow) await s.setMatchMode(matchMode);
        held.session = s;
        final decided = options.lineRegex != null || await s.countNeedsText;
        final most = decided ? _maxTextsRead : _maxPull;
        var at = 0, chunk = _firstChunk;
        while (true) {
          // the rows on the screen first: the worker serves one call at a time
          if (_rowsRead case final reading?) await reading.future;
          search.check();
          final clock = _timing && decided ? (Stopwatch()..start()) : null;
          if (!s.isComplete && at + chunk > s.hitCount) await s.pull(at + chunk);
          search.check();
          if (at >= s.hitCount) break;
          final hits = await s.hits(at, chunk < _maxHitsRead ? chunk : _maxHitsRead);
          if (hits.isEmpty) break;
          final passing = decided ? await _passing(s, hits, at) : hits;
          search.check();
          passing.forEach(held.add);
          if (clock != null) {
            stderr.writeln('  [library] read ${hits.length} at $at (hits in ${s.hitCount}${s.isComplete ? ', complete' : ''}): '
                '${passing.length} passed; ${(clock.elapsedMicroseconds / 1000).toStringAsFixed(1)} ms');
          }
          at += hits.length;
          held.hitCount = decided ? held.lines.length : s.hitCount;
          await Future.wait([for (final l in search.listeners) l.show()]);
          // few candidates pass a text's check, and each text read is slow: the
          // reads grow slowly there
          if (chunk < most) chunk = chunk * (decided ? 2 : 8) < most ? chunk * (decided ? 2 : 8) : most;
        }
        search.check();
        held.setCounts(await s.counts());
        final info = await s.info();
        held.truncated = info.truncated;
        final terms = <String, String>{};
        String once(String t) => terms[t] ??= t;
        held.wordTerms = [for (final g in await s.groupTerms()) List.unmodifiable(g.map(once))];
        (await s.takeNewTerms()).forEach(once);
        held.terms = terms.keys.toList();
        final matcher = await _savedMatcher(s);
        search.check();
        held.lines.seal();
        held.next.seal();
        held.matcher = matcher;
        _recent.put(request, info.orderStamp, held);
      } finally {
        held.session = null;
        await s.close();
      }
      search.done.complete();
    } catch (e, st) {
      search.stamped(null);
      search.done.completeError(e, st);
    } finally {
      _running.removeWhere((_, s) => identical(s, search));
    }
  }

  /// The hits of [hits] (the search's from [first] on, the next ones to count)
  /// whose texts pass, counted: the totals follow, and a line regex's cap ends
  /// the search where it is met (the hits past it are left out).
  Future<List<PlacedHit>> _passing(AsyncSearchSession s, List<PlacedHit> hits, int first) async {
    int kept() => (s.hitCount - first).clamp(0, hits.length);
    final pairs = hits.any((h) => h.nextLineId != null);
    // hits of one line each from seforim.db on an index without text parts (a
    // line of parts is laid out with its notes as a Dart string first): the
    // engine reads each library line's UTF-8 as the database holds it (a
    // footnote's or a user document's line is read as a string, then encoded)
    final db = source is SeforimSqlDb ? source as SeforimSqlDb : null;
    List<bool> passed;
    if (db != null && !_textParts && !pairs) {
      final asText = {for (final h in hits) if (_isUser(h.lineId) || isVirtualId(h.lineId)) h.lineId};
      // a row whose bytes are not well-formed joins the lines read as strings
      final bytes = db.lineBytes([for (final h in hits) if (!asText.contains(h.lineId)) h.lineId], asText);
      final texts = asText.isEmpty ? const <int, String>{} : await _texts(asText);
      (_, passed) = await s.countBatchPassingBytes(
          [for (final h in hits) bytes[h.lineId] ?? utf8.encode(texts[h.lineId] ?? '')]);
    } else {
      final texts = await _texts({for (final h in hits) h.lineId, for (final h in hits) ?h.nextLineId});
      final lines = [for (final h in hits) texts[h.lineId] ?? ''];
      if (pairs) {
        // a count of pairs does not say which passed: they are located
        final next = [for (final h in hits) h.nextLineId == null ? null : texts[h.nextLineId]];
        await s.countBatchPairs(lines, next);
        final located = await s.locatePairs(lines.sublist(0, kept()), next.sublist(0, kept()));
        passed = [for (final x in located) x != null];
      } else {
        (_, passed) = await s.countBatchPassing(lines);
      }
    }
    return [for (var i = 0; i < kept() && i < passed.length; i++) if (passed[i]) hits[i]];
  }

  /// Groups the hits of [held] not in [groups] yet (Otzaria's grouping, by the
  /// host: grouping.dart), reading only their sections, or with [readers] their
  /// texts' keys: a screen of hits first, then ever more at once.
  Future<void> _group(_SearchRun run, _Held held, _Groups groups, TextKeyReaders? readers,
      Future<void> Function() arrived) async {
    final sinceTurn = Stopwatch()..start();
    while (groups.grouped < held.lines.length) {
      if (_rowsRead case final reading?) await reading.future;
      run.check();
      final from = groups.grouped, left = held.lines.length - from;
      final most = readers == null ? _maxTextsRead : (from * 4).clamp(_firstChunk, _maxKeysRead);
      final ids = Int64List(left < most ? left : most);
      for (var i = 0; i < ids.length; i++) {
        ids[i] = held.lines[from + i];
      }
      final List<List<int>> keys;
      try {
        keys = readers == null ? [await _sectionsOf(ids)] : await _textKeys(readers, ids);
      } catch (_) {
        run.check(); // its end closed the readers
        rethrow;
      }
      run.check();
      sinceTurn.reset();
      for (final part in keys) {
        for (var i = 0; i < part.length; i++) {
          // as [groupKey]: without a section or a hash, a group of its own
          groups.add(part[i] == 0 ? null : part[i]);
          if (i & 1023 == 1023 && sinceTurn.elapsedMilliseconds >= _holdMs) {
            await arrived();
            await Future<void>.delayed(Duration.zero);
            run.check();
            sinceTurn.reset();
          }
        }
      }
      await arrived();
    }
  }

  /// Ends every running search with [why] and waits until none runs.
  Future<void> _endSearches(String why) async {
    final runs = _runs.toList();
    for (final r in runs) {
      r.end(why);
    }
    await Future.wait([for (final r in runs) r.finished]);
  }

  /// Set while [rows] or [marks] reads; completes when no read is left.
  Completer<void>? _rowsRead;
  var _rowReads = 0;

  /// The rows [from] .. [from] + [count] of [list] (fewer at its end), ready
  /// to show: only their texts, titles, references and places are read, and
  /// only they are located. Ask for the rows on the screen, in any order. No
  /// search runs. A hit whose line no longer matches (the database changed)
  /// has a null [SearchHit.snippet]. Throws [SearchEndedError] for a list of a
  /// search stopped before its end, and after [close].
  Future<List<SearchHit>> rows(ResultList list, int from, int count) async {
    if (from < 0 || count < 0) throw RangeError('rows from $from, count $count');
    final end = count < list.length - from ? from + count : list.length;
    return _reading(() async => from >= end ? const [] : await _readRows(list, from, end));
  }

  /// The marks of [list]'s search in [texts] the host shows itself (the lines
  /// on the screen of an opened book), as [rows] marks them: a [Snippet] per
  /// text ([Snippet.marks]: UTF-16 offsets into it), null for one that does
  /// not match. Every occurrence: a list of [search] with
  /// [SnippetMatchMode.allMatches] (the same request again runs no search).
  /// [next]: per text, its next line's, for a hit over two lines (offsets then
  /// into the line, "\n" and the next line). Library lines on an index of
  /// lines of parts: as [withNotes] gives them. Throws as [rows] does.
  Future<List<Snippet?>> marks(ResultList list, List<String> texts, {List<String?>? next}) async {
    if (next != null && next.length != texts.length) throw ArgumentError.value(next.length, 'next', 'not one per text');
    return _reading(() async => texts.isEmpty
        ? const []
        : await _locate(list._held, list._show, texts, next ?? List<String?>.filled(texts.length, null)));
  }

  /// Runs [read] so that [closeUserIndex] and [close] wait for its end.
  Future<T> _reading<T>(Future<T> Function() read) async {
    while (_userClosing != null) {
      await _userClosing!.future;
    }
    if (_closed) throw SearchEndedError('the library is closed');
    _rowReads++;
    final reading = _rowsRead ??= Completer<void>();
    try {
      return await read();
    } finally {
      if (--_rowReads == 0) {
        _rowsRead = null;
        reading.complete();
      }
    }
  }

  Future<List<SearchHit>> _readRows(ResultList list, int from, int end) async {
    final held = list._held, groups = list._groups, show = list._show;
    final hits = [for (var r = from; r < end; r++) groups?.first(r) ?? r];
    final lines = [for (final h in hits) held.lines[h]];
    final next = [for (final h in hits) held.next[h] < 0 ? null : held.next[h]];
    // each group as it is now (a running search goes on adding to it)
    final sizes = [for (var r = from; r < end; r++) groups?.size(r) ?? 1];
    final siblings = [
      for (var r = from; r < end; r++) [for (final h in groups?.siblings(r) ?? const <int>[]) held.lines[h]]
    ];

    final texts = await _texts({...lines, for (final id in next) ?id});
    final lineTexts = [for (final id in lines) texts[id] ?? ''];
    final snippets = await _locate(held, show, lineTexts, [for (final id in next) id == null ? null : texts[id]]);
    final short = [
      for (var i = 0; i < lines.length; i++)
        if (next[i] == null && (snippets[i]?.isShort(show.contextWords) ?? false)) lines[i]
    ];
    final shortLib = [for (final id in short) if (!_isUser(id)) id];
    final shortUser = [for (final id in short) if (_isUser(id)) id];
    final context = <int, SnippetText>{
      if (shortLib.isNotEmpty) ...await source.snippetTexts(shortLib, shortLib),
      if (shortUser.isNotEmpty) ...await _userContext(shortUser, texts),
    };
    final shown = {...lines, for (final s in siblings) ...s}.toList();
    final (where, userSources) = await _locations(shown);
    final refs = await _references(show.reference, shown);
    final titles = await bookTitles();
    final userTitles = userSources.isEmpty ? const <int, String>{} : await _userBookTitles();
    int bookOf(int id) => where[id]?.bookId ?? (_isUser(id) ? _userBookOf(id) : 0);
    String titleOf(int id) => titles[bookOf(id)] ?? userTitles[bookOf(id)] ?? '';
    return [
      for (var i = 0; i < lines.length; i++)
        SearchHit(
          hitIndex: hits[i],
          lineId: lines[i],
          bookId: bookOf(lines[i]),
          bookTitle: titleOf(lines[i]),
          lineIndex: where[lines[i]]?.lineIndex ?? 0,
          reference: refs[lines[i]] ?? '',
          text: next[i] == null ? lineTexts[i] : '${lineTexts[i]}\n${texts[next[i]] ?? ''}',
          snippet: snippets[i],
          before: context[lines[i]]?.before ?? '',
          after: context[lines[i]]?.after ?? '',
          nextLineId: next[i],
          groupSize: sizes[i],
          siblings: [
            for (final id in siblings[i])
              GroupSibling(id, bookOf(id), titleOf(id), where[id]?.lineIndex ?? 0, refs[id] ?? '',
                  userSource: userSources[id]),
          ],
          userSource: userSources[lines[i]],
        ),
    ];
  }

  /// Locates rows: with the saved matcher once the search ended, before that
  /// in its session.
  Future<List<Snippet?>> _locate(_Held held, _Show show, List<String> texts, List<String?> next) async {
    if (held.matcher case final matcher?) return _highlight(worker, matcher, show, texts, next);
    final s = held.session;
    if (s == null) throw SearchEndedError('the search was stopped before its end');
    try {
      return next.every((t) => t == null) ? await s.locateBatch(texts) : await s.locatePairs(texts, next);
    } on SearchCancelledException {
      throw SearchEndedError('the search was stopped before its end');
    }
  }

  /// The section of each line, 0 without one (user lines: their document and
  /// locator, e.g. one PDF page).
  Future<List<int>> _sectionsOf(List<int> ids) async {
    final sections = <int, int>{};
    final lib = [for (final id in ids) if (!_isUser(id)) id];
    if (lib.isNotEmpty) sections.addAll(await source.sectionsOf(lib));
    final user = [for (final id in ids) if (_isUser(id)) id];
    if (user.isNotEmpty) {
      final (_, src) = await _locations(user);
      for (final id in user) {
        if (src[id] case final x?) sections[id] = _userSectionKey(id, x.locator);
      }
    }
    return [for (final id in ids) sections[id] ?? 0];
  }

  /// Each line's [lineDedupHash] (identical-text grouping), in the order of
  /// [ids], in one part or more: its text as the source holds it (as Otzaria
  /// 7.6.2 hashed the line it indexed; a user line's stored text), 0 for none.
  /// Only the keys come to this isolate, and the user lines' texts on their way.
  Future<List<Int64List>> _textKeys(TextKeyReaders readers, Int64List ids) async {
    final user = [for (var i = 0; i < ids.length; i++) if (_isUser(ids[i])) i];
    if (user.isEmpty) return readers.ofLines(ids);
    final lib = [for (var i = 0; i < ids.length; i++) if (!_isUser(ids[i])) i];
    final out = Int64List(ids.length);
    if (lib.isNotEmpty) {
      var at = 0;
      for (final part in await readers.ofLines(Int64List.fromList([for (final i in lib) ids[i]]))) {
        for (final key in part) {
          out[lib[at++]] = key;
        }
      }
    }
    for (var from = 0; from < user.length; from += _maxTextsRead) {
      final part = user.sublist(from, from + _maxTextsRead < user.length ? from + _maxTextsRead : user.length);
      final keys = await readers.ofTexts(await userLineTexts([for (final i in part) ids[i]]));
      for (var i = 0; i < part.length; i++) {
        out[part[i]] = keys[i];
      }
    }
    return [out];
  }

  /// The references of [ids] in [style]: the
  /// library lines' `heRef`, or ([HitReference.tocPath]) their TOC path (a line
  /// without one keeps its `heRef`) and a user line's heading trail ([_userReferences]). Read
  /// only for these ids.
  Future<Map<int, String>> _references(HitReference style, List<int> ids) async {
    final lib = [for (final id in ids) if (!_isUser(id)) id];
    final user = [for (final id in ids) if (_isUser(id)) id];
    final out = <int, String>{};
    if (lib.isNotEmpty) {
      final src = source;
      if (style == HitReference.tocPath && src is TocPathSource) {
        final paths = await (src as TocPathSource).tocPaths(lib);
        out.addAll(paths);
        final rest = [for (final id in lib) if (!paths.containsKey(id)) id];
        if (rest.isNotEmpty) out.addAll(await src.heRefs(rest));
      } else {
        out.addAll(await src.heRefs(lib));
      }
    }
    if (user.isNotEmpty && style == HitReference.tocPath) out.addAll(await _userReferences(user));
    return out;
  }

  /// The references of user lines as Otzaria 7.6.2 gives them: the host's own
  /// ([UserDocumentLine.reference], e.g. a PDF page's `title, bookmark, עמוד
  /// N`), else, as for a text book, [headingTrailReference] (the trail of the
  /// headings before the line).
  /// The headings are found through the same-section scopes (every heading
  /// opens one): the line's scope opener, then the opener of the line before
  /// it, and so on, all hits' walks batched per step and only these lines
  /// read; a walk ends at the document's first line, or at a scope a section
  /// change opened (a PDF page: [UserDocumentLine.sectionId]), whose text is
  /// not a heading. A line with neither (no heading before it, a PDF page put
  /// without its reference, a document put without its text) gets none: the
  /// host shows its own (7.6.2: the title and `עמוד` [UserLineSource.locator] + 1).
  Future<Map<int, String>> _userReferences(List<int> all) async {
    final user = _user;
    if (user == null) return const {};
    final out = <int, String>{};
    final sources = user.lineSources(all);
    final ids = <int>[];
    for (var i = 0; i < all.length; i++) {
      final given = sources[i]?.reference;
      if (given != null) {
        out[all[i]] = given;
      } else {
        ids.add(all[i]);
      }
    }
    const lineMask = (1 << userLineBits) - 1;
    final opener = <int, int>{}; // line -> its scope's opener (0: none)
    final heading = <int, String?>{}; // opener -> its text when a heading, else null
    var step = {for (final id in ids) id};
    while (step.isNotEmpty) {
      final lines = step.toList();
      final firsts = await worker.firstValues('section_id', lines);
      final fresh = <int>{};
      for (var i = 0; i < lines.length; i++) {
        opener[lines[i]] = firsts[i];
        if (firsts[i] != 0 && !heading.containsKey(firsts[i])) fresh.add(firsts[i]);
      }
      final heads = fresh.toList();
      final texts = await user.lineTexts(heads);
      step = {};
      for (var i = 0; i < heads.length; i++) {
        final t = texts[i];
        final isHeading = t != null && t.startsWith('<h');
        heading[heads[i]] = isHeading ? t : null;
        final before = heads[i] - 1;
        if (isHeading && (heads[i] - userIdBase) & lineMask != 0 && !opener.containsKey(before)) step.add(before);
      }
    }
    for (final id in ids) {
      final trail = <String>[];
      for (var line = id;;) {
        final o = opener[line] ?? 0;
        final t = o == 0 ? null : heading[o];
        if (t == null) break;
        trail.add(t);
        if ((o - userIdBase) & lineMask == 0) break;
        line = o - 1;
      }
      if (trail.isNotEmpty) out[id] = headingTrailReference(trail.reversed);
    }
    return out;
  }

  /// Exact totals of [options]: all lines and per book id. Counted without
  /// collecting the hits ([count]) when the query alone decides them; on an
  /// index without positions whose rule the texts decide, the lines are
  /// validated on their texts (read here).
  Future<HitCounts> counts(SearchOptions options, {SearchCancelToken? cancel}) async {
    final c = await worker.count(options, cancel: cancel);
    if (c.exact && !c.declined) return HitCounts(c.total, c.byBook, c.total, true);
    final s = await worker.searchStreaming(options, cancel: cancel);
    try {
      return await _exactCounts(s);
    } finally {
      await s.close();
    }
  }

  /// The totals of [options] without its hits (Otzaria's count with the
  /// first page): [SearchCount.exact] false means the texts decide (use
  /// [counts]).
  Future<SearchCount> count(SearchOptions options, {SearchCancelToken? cancel}) =>
      worker.count(options, cancel: cancel);

  Future<HitCounts> _exactCounts(AsyncSearchSession s) async {
    if (!await s.countNeedsText) {
      while (!s.isComplete) {
        await s.pull(s.hitCount + 65536);
      }
      return s.counts();
    }
    // the texts decide: count as the hits stream in (a line regex's stream
    // waits for this; its cap ends the search here), from where the counts
    // stand
    for (var offset = (await s.counts()).validated;;) {
      if (!s.isComplete && offset + 2048 > s.hitCount) await s.pull(offset + 2048);
      if (offset >= s.hitCount) break;
      final page = await s.hits(offset, 2048);
      final texts = await _texts({for (final h in page) h.lineId, for (final h in page) ?h.nextLineId});
      final lines = [for (final h in page) texts[h.lineId] ?? ''];
      if (page.any((h) => h.nextLineId != null)) {
        await s.countBatchPairs(lines, [for (final h in page) h.nextLineId == null ? null : texts[h.nextLineId]]);
      } else {
        await s.countBatch(lines);
      }
      offset += page.length;
    }
    return s.counts();
  }

  /// Every occurrence of [words] in the book [bookId] (find in an open book),
  /// with the engine's word rules: the index picks the lines, the text gives
  /// the occurrences. [phrase]: the words in order, adjacent.
  Future<List<BookMatch>> findInBook(int bookId, List<String> words,
      {bool phrase = false, bool ignoreQuotes = false, bool matchMarks = false, SearchCancelToken? cancel}) async {
    if (words.isEmpty) return const [];
    // the words are literal words (no syntax): a phrase = one phrase id,
    // otherwise one slot of alternatives
    final plain = [for (final w in words) w.trim()].where((w) => w.isNotEmpty).toList();
    if (plain.isEmpty) return const [];
    final terms = phrase
        ? [for (final w in plain) WordSpec(w, phrase: 0)]
        : [WordSpec(plain.first, alternatives: [for (final w in plain.skip(1)) w])];
    final ids = <int>[];
    await for (final b in worker.searchStream(SearchOptions(terms: terms, books: [bookId]), cancel: cancel)) {
      ids.addAll(b.hits.map((h) => h.lineId));
    }
    final texts = await _texts(ids);
    final (where, _) = await _locations(ids);
    final out = <BookMatch>[];
    for (final id in ids) {
      final t = texts[id];
      if (t == null) continue;
      final m = findAllMatches(t, words, phrase: phrase, ignoreQuotes: ignoreQuotes, matchMarks: matchMarks);
      if (m.isNotEmpty) out.add(BookMatch(id, where[id]?.lineIndex ?? 0, t, m));
    }
    return out;
  }

  /// Every occurrence of [words] in an open [text] (no index).
  static List<TextMatch> findInText(String text, List<String> words,
          {bool phrase = false, bool ignoreQuotes = false, bool matchMarks = false}) =>
      findAllMatches(text, words, phrase: phrase, ignoreQuotes: ignoreQuotes, matchMarks: matchMarks);

  /// Picks up an index changed by [buildOrUpdateIndex] (the book titles are
  /// read again: a per-book update may add, drop or rename books).
  Future<void> reload() async {
    try {
      await worker.reload();
    } finally {
      _reloaded(); // (an error may come after the library's own reload, from the user index's)
    }
  }

  /// [reload] only when the index or the attached user index changed since it
  /// was opened or loaded (another process or window committed); true when it
  /// did. Cheap: call it before a search, throttled. Running searches and the
  /// lists held go on as they are; the next search reads the new index.
  Future<bool> reloadIfChanged() async {
    var changed = true; // on an error too: the library may be reloaded, the user index not
    try {
      return changed = await worker.reloadIfChanged();
    } finally {
      if (changed) _reloaded();
    }
  }

  var _reloads = 0;
  void _reloaded() {
    _reloads++;
    _titles = null;
  }

  /// What the library's index is now ([IndexInfo]: its lines, options and the
  /// payload of its last commit; not the user index's, see [documents]).
  Future<IndexInfo> info() => worker.info();

  // -- semantic and combined search (on the worker) --

  AsyncSemanticEngine? _semantic;

  /// Opens the semantic set installed in [vectorsDir] (the host's folder) on the library's
  /// worker, in place of one opened before; [onnxRuntime] is the host's ONNX Runtime library
  /// (null: the engine's own lookup). [semanticSearch], [hybridSearch] and [hybridSession] use
  /// it. The worker serves one call at a time: a scan waits for a full-text search sent before
  /// it.
  Future<AsyncSemanticEngine> openSemantic(String vectorsDir, {String? onnxRuntime, int? scanThreads}) async {
    await closeSemantic();
    return _semantic =
        await AsyncSemanticEngine.open(worker, vectorsDir, onnxRuntime: onnxRuntime, scanThreads: scanThreads);
  }

  /// The open semantic set (null: none).
  AsyncSemanticEngine? get semantic => _semantic;

  /// Closes the semantic set (combined searches then rank the full-text lines alone).
  Future<void> closeSemantic() async {
    final s = _semantic;
    _semantic = null;
    await s?.close();
  }

  /// Semantic search in the open set ([openSemantic]): one page of lines by meaning; the host
  /// reads each hit's text by (book id, line index).
  Future<SemanticResult> semanticSearch(String query,
          {int k = 20, int offset = 0, List<int>? books, SemanticCancelToken? cancel}) =>
      (_semantic ?? (throw StateError('no semantic set is open: call openSemantic first')))
          .search(query, k: k, offset: offset, books: books, cancel: cancel);

  /// Lines like one line ([SemanticEngine.similar]) in the open set.
  Future<SemanticResult> similarLines(int bookId, int lineIndex,
          {int k = 20, List<int>? books, SemanticCancelToken? cancel}) =>
      (_semantic ?? (throw StateError('no semantic set is open: call openSemantic first')))
          .similar(bookId, lineIndex, k: k, books: books, cancel: cancel);

  /// One page of a combined search: the full-text search on the library and the semantic
  /// search in the open set (none: the full-text lines alone, ranked the same way). The texts
  /// the ranking reads come from [source] (only the lines a window ranks). For more than one
  /// page use [hybridSession] (separate calls rank different windows).
  Future<HybridSearchResult> hybridSearch(HybridSearchRequest request, {SearchCancelToken? cancel}) =>
      worker.hybridSearch(_hostTexts(request), vectors: _semantic, cancel: cancel, texts: _lineTexts);

  /// A combined result list paged in order ([AsyncHybridSession.page]), ranked with the open
  /// semantic set, the texts read from [source]. [AsyncHybridSession.close] when the list
  /// closes.
  Future<AsyncHybridSession> hybridSession(HybridSearchRequest request) =>
      AsyncHybridSession.open(worker, _hostTexts(request), vectors: _semantic, texts: _lineTexts);

  static HybridSearchRequest _hostTexts(HybridSearchRequest r) =>
      r.hostTexts || r.textColumn != null ? r : r.withHostTexts();

  Future<List<String?>> _lineTexts(List<int> ids) async {
    final texts = await withNotes(Map<int, String>.of(await source.lineTexts(ids)));
    return [for (final id in ids) texts[id]];
  }

  /// Drops the searches held for a repeated one and frees the engine's caches
  /// ([SearchWorker.releaseMemory]). A [ResultList] the host holds still gives
  /// its rows.
  Future<void> releaseMemory() async {
    _recent.clear();
    await worker.releaseMemory();
  }

  /// Ends the running searches ([SearchEndedError]), waits for the rows being
  /// read and closes the library: no [ResultList] of it gives rows any more.
  Future<void> close() async {
    _closed = true;
    while (_userClosing != null) {
      await _userClosing!.future;
    }
    await _endSearches('the library is closed');
    if (_rowsRead case final reading?) await reading.future;
    _recent.clear();
    _semantic = null;
    await worker.close();
    if (_ownsSource) source.close();
  }
}
