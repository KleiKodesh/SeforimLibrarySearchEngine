// The ready-made host API: a few direct calls a screen makes (open, search
// -> ready results with text, snippet and highlights, counts, find in a book,
// build or update the index, user documents), with the engine on a worker
// isolate and seforim.db read by line id through the host's
// SeforimDataSource. Everything below it stays public for hosts that need the
// low-level calls.
import 'dart:async';
import 'dart:convert' show utf8;
import 'dart:typed_data' show Uint8List;
import 'dart:io' show Platform, stderr;

import 'otzaria_search.dart';
import 'async_semantic.dart';
import 'semantic_search.dart';
import 'data_source.dart';
import 'grouping.dart';
import 'index_builder.dart';
import 'note_ids.dart' show isVirtualId;
import 'note_layout.dart' show LineNote, otzariaNoteLayout;
import 'seforim_sql_db.dart' show SeforimSqlDb;
import 'user_documents.dart';
import 'user_index.dart';

/// One ready result: where it is, its text and the highlighted snippet.
final class SearchHit {
  const SearchHit({
    required this.position,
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

  /// The hit's place in the search's order (catalog order by default).
  final int position;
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

/// One page of [SeforimLibrary.search]: the next ready results and the
/// search's progress. [hitCount] is the total once [complete]; [counts]
/// (exact total + per book) comes on the last page when asked for.
final class ResultPage {
  const ResultPage(this.results, this.hitCount, this.complete,
      {this.counts, this.terms = const [], this.groupCount, this.truncated = false});
  final List<SearchHit> results;

  /// The hits so far (all of them once [complete]). When the texts decide
  /// the hits (a line regex, or text-level checks on an index without
  /// positions): the passing hits found so far, never the candidates.
  final int hitCount;
  final bool complete;
  final HitCounts? counts;

  /// Index terms the search matched that no earlier page reported (the
  /// words to highlight in an opened book: [SeforimLibrary.findInText]).
  final List<String> terms;

  /// Grouped search: the number of groups. Known up front (every page)
  /// when every hit is grouped first; a line regex's groups are built as
  /// its candidates are decided, so there it comes with [complete] only
  /// (null before).
  final int? groupCount;

  /// The search kept fewer hits than matched ([SearchInfo.truncated]: a
  /// walk's cap, or the request's [SearchOptions.maxHits]: a line regex's
  /// 100,000 matching lines in Otzaria's profile).
  /// Set on the last page.
  final bool truncated;
}

/// One line found by [SeforimLibrary.findInBook] with every occurrence in it.
final class BookMatch {
  const BookMatch(this.lineId, this.lineIndex, this.text, this.matches);
  final int lineId, lineIndex;
  final String text;
  final List<TextMatch> matches;
}

/// The largest chunk of candidates read at once when the texts decide the
/// hits (a line regex): the chunk doubles from the page size up to it, cut
/// by the pass rate so far ([_decidedRead]).
const int _maxDecidedChunk = 4096;

/// The candidates to read for [needed] passing hits after [read]
/// candidates of which [passed] passed: the growing [chunk], cut to a quarter
/// more than the pass rate so far says give them; at least [needed].
int _decidedRead(int needed, int chunk, int read, int passed) {
  var want = chunk;
  if (passed > 0) {
    final byRate = (needed * read * 5 + passed * 4 - 1) ~/ (passed * 4);
    if (byRate < want) want = byRate;
  }
  return want < needed ? needed : want;
}

/// `SEFORIM_LIBRARY_TIMING=1`: [SeforimLibrary.search] writes, per read of
/// hits the texts decide, the candidates read, how many passed and each
/// stage's milliseconds to stderr (the speed harness's per-query logs), as
/// the engine's `SEFORIM_ENGINE_TIMING`.
final bool _timing = Platform.environment['SEFORIM_LIBRARY_TIMING'] == '1';

/// After a page goes out, before the next read: one turn of the event loop,
/// so the listener takes the page (the stream delivers it in a microtask)
/// and can pause or cancel first. Without it the next page's read (a line
/// regex: thousands of candidate texts read and counted) starts at once and
/// runs on after a listener that wanted one page cancelled, holding the
/// worker and the database reads the next search waits for.
Future<void> _pageTaken() => Future<void>.delayed(Duration.zero);

/// A line regex's group while it is built ([SeforimLibrary._groupedLines]):
/// its first members (the representative and the siblings shown) and its
/// size.
final class _LineGroup {
  _LineGroup(PlacedHit first) : members = [first];
  final List<PlacedHit> members;
  int size = 1;
  void add(PlacedHit h) {
    size++;
    if (members.length <= mergedSiblingsCap) members.add(h);
  }
}

/// [rep] as a group's card: its size and siblings.
SearchHit _groupedHit(SearchHit rep, int size, List<GroupSibling> siblings) => SearchHit(
      position: rep.position,
      lineId: rep.lineId,
      bookId: rep.bookId,
      bookTitle: rep.bookTitle,
      lineIndex: rep.lineIndex,
      reference: rep.reference,
      text: rep.text,
      snippet: rep.snippet,
      before: rep.before,
      after: rep.after,
      nextLineId: rep.nextLineId,
      groupSize: size,
      siblings: siblings,
      userSource: rep.userSource,
    );

/// seforim.db + its index, ready to search; optionally a user index of host
/// documents beside it (issue #44).
final class SeforimLibrary {
  SeforimLibrary._(this.source, this.worker, this.indexDir, this._ownsSource);

  /// The host's database access (titles, refs, texts by line id).
  final SeforimDataSource source;
  final bool _ownsSource;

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
  /// the per-book update and its repack follow it, so no [resort] is needed
  /// after an update. [threads] / [lowPriority]: the writers' resources (an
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
  /// once (the result pages need them). [closeSource]: [close]
  /// also closes [source]. [userIndexDir]: also opens (with
  /// [createUserIndex], creates) that user index and attaches it
  /// ([openUserIndex]). [warm]: the worker's index warms the pages a first
  /// search reads ([SearchWorker.spawn] `warm`).
  static Future<SeforimLibrary> open(String indexDir,
      {required SeforimDataSource source,
      bool closeSource = false,
      String? userIndexDir,
      bool createUserIndex = false,
      String? nativePath,
      bool warm = true}) async {
    final worker = await SearchWorker.spawn(indexDir, nativePath: nativePath, warm: warm);
    final lib = SeforimLibrary._(source, worker, indexDir, closeSource);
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
  /// changes ([reload], [resort]).
  Future<Map<int, String>> bookTitles() async => _titles ??= await source.bookTitles();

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

  /// Detaches and closes the user index.
  Future<void> closeUserIndex() async {
    _userTitles = null;
    final u = _user;
    _user = null;
    await u?.close();
  }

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
  Future<int> updateUserDocuments(
      {List<UserDocument> put = const [],
      List<String> delete = const [],
      bool merge = true,
      int threads = 0,
      bool lowPriority = false}) async {
    _userTitles = null;
    final u = _user ?? (throw StateError('no user index is open (openUserIndex)'));
    return u.update(
        put: [for (final d in put) (d.key, d.stamp, d.lines, true)],
        delete: delete,
        merge: merge,
        threads: threads,
        lowPriority: lowPriority);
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

  /// Runs [options] and streams ready pages of [pageSize] results in the
  /// search's order: the first page as soon as it is decided, then on
  /// demand (a paused listener pauses the search's paging). [offset] skips
  /// the first hits (load more); when the texts decide the hits (a line
  /// regex: [SearchOptions.lineRegex], or text-level checks on an index
  /// without positions) a candidate that does not pass is left out and
  /// [offset] counts passing hits; [limit] > 0 stops the results after that
  /// many. [withCounts]: the last page carries the exact [HitCounts] (the
  /// same search, run to its end; no texts read past [limit]). Cancelling
  /// the subscription (or [cancel]) stops the search.
  Stream<ResultPage> search(SearchOptions options,
      {SearchCancelToken? cancel,
      int pageSize = 50,
      int offset = 0,
      int limit = 0,
      bool withCounts = false,
      SnippetMatchMode matchMode = SnippetMatchMode.bestWindow,
      Grouping? grouping}) {
    final token = cancel ?? SearchCancelToken();
    AsyncSearchSession? session;
    var stopped = false;
    Completer<void>? resumed;
    late final StreamController<ResultPage> out;
    Future<void> run() async {
      try {
        final s = session = await worker.searchStreaming(options, cancel: token);
        _referenceStyle[s] = options.hitReference;
        if (matchMode != SnippetMatchMode.bestWindow) await s.setMatchMode(matchMode);
        if (grouping != null) {
          // identical text spans books: a book's groups are never final before the end
          if (options.lineRegex != null && grouping == Grouping.sameSection) {
            await _groupedLines(
                s, out, grouping, options.contextWords, offset, limit, pageSize, withCounts, () => stopped, token,
                () async {
              if (out.isPaused) await (resumed = Completer<void>()).future;
            });
          } else {
            await _grouped(s, out, grouping, options.contextWords, offset, limit, pageSize, withCounts, () => stopped);
          }
          return;
        }
        // hits the texts decide (a line regex, or text-level checks on an
        // index without positions): a candidate whose text does not pass is
        // left out, and [offset] counts passing hits
        final decided = options.lineRegex != null || await s.countNeedsText;
        var at = decided ? 0 : offset, sent = 0, skip = decided ? offset : 0;
        // passing hits read past a page (decided hits are read in growing
        // chunks: few pass, and each read is a round trip), kept for the next
        final carry = <SearchHit>[];
        var chunk = pageSize;
        // decided hits: the passing ones found so far (the session's hit
        // count is its candidates)
        var passed = 0;
        var done = false;
        while (!stopped && (limit <= 0 || sent < limit)) {
          if (out.isPaused) await (resumed = Completer<void>()).future;
          if (stopped) break;
          final n = limit > 0 && limit - sent < pageSize ? limit - sent : pageSize;
          var ready = <SearchHit>[];
          var placed = const <PlacedHit>[];
          if (carry.isNotEmpty) {
            final take = carry.length < n ? carry.length : n;
            ready = carry.sublist(0, take);
            carry.removeRange(0, take);
          }
          while (!stopped && ready.length < n) {
            // decided hits: the hits still wanted are this page's rest and
            // the offset's rest; with a limit never more candidates than that
            // (each may pass: no text is read past the limit), else growing
            // chunks (few pass; each read is a round trip), cut to what the
            // pass rate so far says is needed (each text read past the page
            // is wasted)
            final needed = n - ready.length + skip;
            var want = !decided
                ? n - ready.length
                : limit > 0
                    ? needed
                    : _decidedRead(needed, chunk, at, passed);
            // a large offset is read over rounds (each a bounded read, the
            // cancel token seen between them), never in one read
            if (decided && want > _maxDecidedChunk && want > n - ready.length) {
              want = n - ready.length > _maxDecidedChunk ? n - ready.length : _maxDecidedChunk;
            }
            if (token.isCancelled) throw SearchCancelledException('search cancelled');
            final clock = _timing ? (Stopwatch()..start()) : null;
            if (at + want > s.hitCount && !s.isComplete) await s.pull(at + want);
            final pulled = clock?.elapsedMicroseconds;
            final first = at;
            placed = at < s.hitCount ? await s.hits(at, want) : const <PlacedHit>[];
            at += placed.length;
            if (placed.isEmpty || stopped) break;
            final stages = clock == null ? null : <String, int>{};
            var got = await _ready(s, placed, options.contextWords,
                passingOnly: decided, countFrom: decided ? first : null, stages: stages);
            if (clock != null) {
              String ms(int us) => (us / 1000).toStringAsFixed(1);
              stderr.writeln('  [library] read ${placed.length} at $first (asked $want, hits in ${s.hitCount}'
                  '${s.isComplete ? ', complete' : ''}): ${got.length} passed; pull ${ms(pulled!)} ms, '
                  '${[for (final e in stages!.entries) '${e.key} ${ms(e.value)} ms'].join(', ')}, '
                  'total ${ms(clock.elapsedMicroseconds)} ms');
            }
            // a count can end the search (a line regex's cap): the hits past it went
            if (at > s.hitCount) at = s.hitCount;
            if (decided) {
              passed += got.length;
              if (chunk < _maxDecidedChunk) chunk *= 2;
            }
            if (skip > 0) {
              final drop = skip < got.length ? skip : got.length;
              got = got.sublist(drop);
              skip -= drop;
            }
            final room = n - ready.length;
            if (got.length > room) {
              carry.addAll(got.sublist(room));
              got = got.sublist(0, room);
            }
            ready = [...ready, ...got];
            if (!decided) break;
          }
          sent += ready.length;
          if (stopped) break;
          done = s.isComplete && at >= s.hitCount && carry.isEmpty;
          final counts = done && withCounts ? await _exactCounts(s) : null;
          out.add(ResultPage(ready, decided ? passed : s.hitCount, done,
              counts: counts, terms: await s.takeNewTerms(), truncated: done && (await s.info()).truncated));
          if (done || (placed.isEmpty && ready.isEmpty && carry.isEmpty)) break;
          await _pageTaken();
        }
        if (withCounts && !done && !stopped) {
          final c = await _exactCounts(s);
          if (!stopped) {
            out.add(ResultPage(const [], decided ? c.total : s.hitCount, true,
                counts: c, terms: await s.takeNewTerms(), truncated: (await s.info()).truncated));
          }
        }
      } catch (e, st) {
        if (!stopped) out.addError(e, st);
      } finally {
        final s = session;
        session = null;
        // a listener that took its pages and closed the library: the worker is
        // gone with the session (nothing to close, no error for anyone)
        try {
          await s?.close();
        } catch (e, st) {
          if (!stopped) out.addError(e, st);
        }
        if (!stopped) await out.close();
      }
    }

    out = StreamController<ResultPage>(
      onListen: run,
      onResume: () {
        final r = resumed;
        resumed = null;
        if (r != null && !r.isCompleted) r.complete();
      },
      onCancel: () {
        stopped = true;
        final r = resumed;
        if (r != null && !r.isCompleted) r.complete();
        if (cancel == null) token.cancel();
      },
    );
    return out.stream;
  }

  /// [_grouped] for a line regex, windowed: the candidates are read in
  /// chunks in catalog order, each counted as it is read (the request's
  /// [SearchOptions.maxHits] ends the search where its last passing line is, as in the
  /// ungrouped pages) and the passing ones grouped; a section never spans
  /// books, so a book's groups are final when the next book starts and go
  /// out as pages (a page as soon as it has [pageSize] final groups). The
  /// book is the earliest point: [SeforimDataSource.sectionsOf] does not
  /// promise a section's lines are contiguous, so a section is final only
  /// when its book is. Held at once: one chunk, the open book's groups (each
  /// its first [mergedSiblingsCap] + 1 members and its size) and the groups
  /// not yet sent. [token] cancelled: ends with [SearchCancelledException],
  /// like the ungrouped pages; [whilePaused]: waits while the listener is
  /// paused (no reading ahead of the pages taken).
  Future<void> _groupedLines(
      AsyncSearchSession s,
      StreamController<ResultPage> out,
      Grouping grouping,
      int contextWords,
      int offset,
      int limit,
      int pageSize,
      bool withCounts,
      bool Function() stopped,
      SearchCancelToken token,
      Future<void> Function() whilePaused) async {
    void checkCancel() {
      if (token.isCancelled) throw SearchCancelledException('search cancelled');
    }

    final open = <(int, int), _LineGroup>{};
    var openBook = -1;
    final ready = <_LineGroup>[];
    // groups seen (skipped by the offset, sent, or waiting), passing lines
    var groupCount = 0, passed = 0, sent = 0, skip = offset;
    var at = 0, chunk = pageSize < 256 ? 256 : pageSize;
    var exhausted = false;
    void close() {
      for (final g in open.values) {
        if (skip > 0) {
          skip--;
        } else {
          ready.add(g);
        }
      }
      open.clear();
    }

    final titles = await bookTitles();
    final userTitles = await _userBookTitles();
    final wanted = limit > 0 ? limit : -1;
    // after the limit: with counts the rest is still read (the exact counts
    // and the group count), nothing more is shown
    var showing = true;
    while (!stopped()) {
      if (showing) await whilePaused();
      while (!exhausted && !stopped() && (!showing || ready.length < pageSize)) {
        checkCancel();
        if (!s.isComplete && at + chunk > s.hitCount) await s.pull(at + chunk);
        final first = at;
        var placed = at < s.hitCount ? await s.hits(at, chunk) : const <PlacedHit>[];
        if (placed.isEmpty) {
          exhausted = true;
          break;
        }
        at += placed.length;
        if (chunk < _maxDecidedChunk) chunk *= 2;
        final texts = await _texts({for (final h in placed) h.lineId, for (final h in placed) ?h.nextLineId});
        var lines = [for (final h in placed) texts[h.lineId] ?? ''];
        final pairs = placed.any((h) => h.nextLineId != null);
        final next = [for (final h in placed) h.nextLineId == null ? null : texts[h.nextLineId]];
        List<bool>? passing;
        if (pairs) {
          await s.countBatchPairs(lines, next);
        } else {
          (_, passing) = await s.countBatchPassing(lines);
        }
        // the cap: the hits past it went
        final kept = s.hitCount - first;
        if (kept < placed.length) {
          placed = placed.sublist(0, kept < 0 ? 0 : kept);
          lines = lines.sublist(0, placed.length);
        }
        if (at > s.hitCount) at = s.hitCount;
        if (placed.isEmpty) continue;
        final snippets = pairs
            ? await s.locatePairs(lines, next.sublist(0, placed.length))
            : await _locatePassing(s, lines, passing);
        final pass = [for (var i = 0; i < placed.length; i++) if (snippets[i] != null) placed[i]];
        passed += pass.length;
        final sections = await _sectionsOf(grouping, [for (final h in pass) h.lineId]);
        for (final h in pass) {
          if (h.bookId != openBook) {
            close();
            openBook = h.bookId;
          }
          final key = groupKey(grouping, tocEntryId: sections[h.lineId] ?? 0, lineId: h.lineId);
          final g = open[key];
          if (g == null) {
            groupCount++;
            open[key] = _LineGroup(h);
          } else {
            g.add(h);
          }
        }
      }
      if (exhausted) close();
      if (!showing) {
        ready.clear();
        if (exhausted || stopped()) break;
        continue;
      }
      var take = ready.length < pageSize ? ready.length : pageSize;
      if (wanted >= 0 && sent + take > wanted) take = wanted - sent;
      final page = ready.sublist(0, take);
      ready.removeRange(0, take);
      sent += take;
      final last = wanted >= 0 && sent >= wanted;
      final done = exhausted && ready.isEmpty;
      final reps = page.isEmpty ? const <SearchHit>[] : await _ready(s, [for (final g in page) g.members.first], contextWords);
      final sib = [for (final g in page) g.members.skip(1).toList()];
      final sibIds = [for (final l in sib) for (final h in l) h.lineId];
      final (where, sources) = await _locations(sibIds);
      final refs = await _references(s, sibIds);
      final counts = done && withCounts ? await _exactCounts(s) : null;
      if (stopped()) break;
      checkCancel();
      out.add(ResultPage([
        for (var i = 0; i < reps.length; i++)
          _groupedHit(reps[i], page[i].size, [
            for (final h in sib[i])
              GroupSibling(h.lineId, h.bookId, titles[h.bookId] ?? userTitles[h.bookId] ?? '',
                  where[h.lineId]?.lineIndex ?? 0, refs[h.lineId] ?? '',
                  userSource: sources[h.lineId]),
          ]),
      ], passed, done,
          counts: counts,
          terms: await s.takeNewTerms(),
          groupCount: done ? groupCount : null,
          truncated: done && (await s.info()).truncated));
      if (done) return;
      await _pageTaken();
      if (last) {
        if (!withCounts) return;
        showing = false;
      }
    }
    if (!stopped() && !showing) {
      checkCancel();
      final c = await _exactCounts(s);
      checkCancel();
      if (!stopped()) {
        out.add(ResultPage(const [], c.total, true,
            counts: c, terms: await s.takeNewTerms(), groupCount: groupCount, truncated: (await s.info()).truncated));
      }
    }
  }

  /// [lines] located, only those [passing] marks (the rest are null: the
  /// count's test is the locate's); every line when [passing] is null.
  Future<List<Snippet?>> _locatePassing(AsyncSearchSession s, List<String> lines, List<bool>? passing) async {
    if (passing == null) return s.locateBatch(lines);
    final at = [for (var i = 0; i < lines.length; i++) if (i < passing.length && passing[i]) i];
    final out = List<Snippet?>.filled(lines.length, null);
    if (at.isEmpty) return out;
    final found = await s.locateBatch([for (final i in at) lines[i]]);
    for (var k = 0; k < at.length; k++) {
      out[at[k]] = found[k];
    }
    return out;
  }

  /// The section of each line, for [grouping] (user lines: their document
  /// and locator).
  Future<Map<int, int>> _sectionsOf(Grouping grouping, List<int> ids) async {
    final sections = <int, int>{};
    if (grouping != Grouping.sameSection || ids.isEmpty) return sections;
    final lib = [for (final id in ids) if (!_isUser(id)) id];
    if (lib.isNotEmpty) sections.addAll(await source.sectionsOf(lib));
    final user = [for (final id in ids) if (_isUser(id)) id];
    if (user.isNotEmpty) {
      final (_, src) = await _locations(user);
      for (final id in user) {
        if (src[id] case final x?) sections[id] = _userSectionKey(id, x.locator);
      }
    }
    return sections;
  }

  /// Each line's [lineDedupHash] (identical-text grouping): its text as the
  /// source holds it (as Otzaria 7.6.2 hashed the line it indexed; a user
  /// line's stored text; none: 0), read in chunks of 2048 for these lines
  /// only; only the keys are kept.
  Future<Map<int, int>> _textKeys(List<int> ids) async {
    final out = <int, int>{};
    for (var at = 0; at < ids.length; at += 2048) {
      final chunk = ids.sublist(at, at + 2048 < ids.length ? at + 2048 : ids.length);
      final user = [for (final id in chunk) if (_isUser(id)) id];
      final lib = [for (final id in chunk) if (!_isUser(id)) id];
      if (lib.isNotEmpty) {
        for (final MapEntry(:key, :value) in (await source.lineTexts(lib)).entries) {
          out[key] = lineDedupHash(value);
        }
      }
      if (user.isNotEmpty) {
        final t = await userLineTexts(user);
        for (var i = 0; i < user.length; i++) {
          if (t[i] case final x?) out[user[i]] = lineDedupHash(x);
        }
      }
    }
    return out;
  }

  /// Otzaria's grouping, by the host over every hit (grouping.dart): groups
  /// in the order of their first hit; [offset] / [limit] count groups; each
  /// representative is a ready hit with its group size and siblings.
  Future<void> _grouped(AsyncSearchSession s, StreamController<ResultPage> out, Grouping grouping, int contextWords,
      int offset, int limit, int pageSize, bool withCounts, bool Function() stopped) async {
    while (!s.isComplete) {
      await s.pull(s.hitCount + 65536);
    }
    final all = <PlacedHit>[];
    for (var at = 0; at < s.hitCount; at += 65536) {
      all.addAll(await s.hits(at, 65536));
    }
    if (await s.countNeedsText) {
      // the texts decide the hits (a line regex): group only the passing ones
      final kept = <PlacedHit>[];
      for (var at = 0; at < all.length; at += 2048) {
        final page = all.sublist(at, at + 2048 < all.length ? at + 2048 : all.length);
        final texts = await _texts({for (final h in page) h.lineId, for (final h in page) ?h.nextLineId});
        final lines = [for (final h in page) texts[h.lineId] ?? ''];
        final snippets = page.any((h) => h.nextLineId != null)
            ? await s.locatePairs(lines, [for (final h in page) h.nextLineId == null ? null : texts[h.nextLineId]])
            : await s.locateBatch(lines);
        for (var i = 0; i < page.length; i++) {
          if (snippets[i] != null) kept.add(page[i]);
        }
      }
      all
        ..clear()
        ..addAll(kept);
    }
    final ids = [for (final h in all) h.lineId];
    final sections = <int, int>{};
    if (grouping == Grouping.sameSection) {
      final lib = [for (final id in ids) if (!_isUser(id)) id];
      if (lib.isNotEmpty) sections.addAll(await source.sectionsOf(lib));
      // a user line's section is its document + locator (e.g. one PDF page);
      // negative keys never meet a library TOC entry id
      final user = [for (final id in ids) if (_isUser(id)) id];
      if (user.isNotEmpty) {
        final (_, src) = await _locations(user);
        for (final id in user) {
          if (src[id] case final x?) sections[id] = _userSectionKey(id, x.locator);
        }
      }
    }
    final textKeys = grouping == Grouping.identicalText ? await _textKeys(ids) : const <int, int>{};
    final groups = groupInOrder<PlacedHit>(
        all,
        (h) => groupKey(grouping,
            tocEntryId: sections[h.lineId] ?? 0, lineId: h.lineId, textKey: textKeys[h.lineId] ?? 0));
    final counts = withCounts ? await _exactCounts(s) : null;
    final end = limit > 0 && offset + limit < groups.length ? offset + limit : groups.length;
    final titles = await bookTitles();
    final userTitles = await _userBookTitles();
    var at = offset;
    if (at >= end) {
      out.add(ResultPage(const [], s.hitCount, true, counts: counts, groupCount: groups.length));
      return;
    }
    while (at < end && !stopped()) {
      final page = groups.sublist(at, at + pageSize < end ? at + pageSize : end);
      at += page.length;
      final reps = await _ready(s, [for (final g in page) g.members.first], contextWords);
      final sib = [for (final g in page) g.members.skip(1).take(mergedSiblingsCap).toList()];
      final sibIds = [for (final l in sib) for (final h in l) h.lineId];
      final (where, sources) = await _locations(sibIds);
      final refs = await _references(s, sibIds);
      final done = at >= end;
      out.add(ResultPage([
        for (var i = 0; i < reps.length; i++)
          SearchHit(
            position: reps[i].position,
            lineId: reps[i].lineId,
            bookId: reps[i].bookId,
            bookTitle: reps[i].bookTitle,
            lineIndex: reps[i].lineIndex,
            reference: reps[i].reference,
            text: reps[i].text,
            snippet: reps[i].snippet,
            before: reps[i].before,
            after: reps[i].after,
            nextLineId: reps[i].nextLineId,
            groupSize: page[i].members.length,
            siblings: [
              for (final h in sib[i])
                GroupSibling(h.lineId, h.bookId, titles[h.bookId] ?? userTitles[h.bookId] ?? '',
                    where[h.lineId]?.lineIndex ?? 0, refs[h.lineId] ?? '',
                    userSource: sources[h.lineId]),
            ],
            userSource: reps[i].userSource,
          ),
      ], s.hitCount, done, counts: done ? counts : null, terms: await s.takeNewTerms(), groupCount: groups.length));
      if (!done) await _pageTaken();
    }
  }

  /// [countFrom]: [placed] are the hits from that index on, the next ones to
  /// count (the caller reads them in order from the first): counted here
  /// (the texts decide them), so the totals follow what is shown and a line
  /// regex's cap ends the search where it is met (the hits past it are not
  /// shown).
  Future<List<SearchHit>> _ready(AsyncSearchSession s, List<PlacedHit> placed, int contextWords,
      {bool passingOnly = false, int? countFrom, Map<String, int>? stages}) async {
    if (placed.isEmpty) return const [];
    // [stages]: each stage's microseconds (`SEFORIM_LIBRARY_TIMING`)
    final clock = stages == null ? null : (Stopwatch()..start());
    void stage(String name) {
      if (clock == null) return;
      stages![name] = clock.elapsedMicroseconds;
      clock.reset();
    }

    final ids = <int>{for (final h in placed) h.lineId, for (final h in placed) ?h.nextLineId};
    final pairs = placed.any((h) => h.nextLineId != null);
    // counted from bytes: library lines of one line each from seforim.db on an
    // index without text parts (a line of parts is laid out with its notes as a
    // Dart string first): the engine reads each line's UTF-8 as the database
    // holds it, and only the lines that pass become Dart strings
    final db = source is SeforimSqlDb ? source as SeforimSqlDb : null;
    final viaBytes = countFrom != null &&
        db != null &&
        !_textParts &&
        placed.every((h) => h.nextLineId == null && !_isUser(h.lineId) && !isVirtualId(h.lineId));
    var texts = const <int, String>{};
    var lineTexts = const <String>[];
    // counted here: which lines passed (only those are located)
    List<bool>? passing;
    if (viaBytes) {
      final fallback = <int>{};
      final bytes = db.lineBytes(ids.toList(), fallback);
      final strings = fallback.isEmpty ? const <int, String>{} : db.lineTexts(fallback);
      final batch = [
        for (final h in placed)
          bytes[h.lineId] ?? (strings[h.lineId] != null ? utf8.encode(strings[h.lineId]!) : Uint8List(0))
      ];
      stage('texts');
      final (_, flags) = await s.countBatchPassingBytes(batch);
      passing = flags;
      lineTexts = [
        for (var i = 0; i < placed.length; i++)
          if (i < flags.length && flags[i])
            strings[placed[i].lineId] ?? utf8.decode(batch[i])
          else
            ''
      ];
      final kept = s.hitCount - countFrom;
      if (kept < placed.length) {
        placed = placed.sublist(0, kept < 0 ? 0 : kept);
        lineTexts = lineTexts.sublist(0, placed.length);
        if (placed.isEmpty) return const [];
      }
      stage('count');
    } else {
      texts = await _texts(ids);
      stage('texts');
      lineTexts = [for (final h in placed) texts[h.lineId] ?? ''];
    }
    if (countFrom != null && !viaBytes) {
      if (pairs) {
        await s.countBatchPairs(lineTexts, [for (final h in placed) h.nextLineId == null ? null : texts[h.nextLineId]]);
      } else {
        (_, passing) = await s.countBatchPassing(lineTexts);
      }
      final kept = s.hitCount - countFrom;
      if (kept < placed.length) {
        placed = placed.sublist(0, kept < 0 ? 0 : kept);
        lineTexts = lineTexts.sublist(0, placed.length);
        if (placed.isEmpty) return const [];
      }
      stage('count');
    }
    var snippets = pairs
        ? await s.locatePairs(lineTexts, [for (final h in placed) h.nextLineId == null ? null : texts[h.nextLineId]])
        : await _locatePassing(s, lineTexts, passing);
    stage('locate');
    if (passingOnly) {
      // the texts decide the hits: the rest (references, places, titles,
      // context) only for the lines that pass
      final keep = [for (var i = 0; i < placed.length; i++) if (snippets[i] != null) i];
      if (keep.isEmpty) return const [];
      placed = [for (final i in keep) placed[i]];
      lineTexts = [for (final i in keep) lineTexts[i]];
      snippets = [for (final i in keep) snippets[i]];
    }
    final short = [
      for (var i = 0; i < placed.length; i++)
        if (placed[i].nextLineId == null && (snippets[i]?.isShort(contextWords) ?? false)) placed[i].lineId
    ];
    final shortLib = [for (final id in short) if (!_isUser(id)) id];
    final shortUser = [for (final id in short) if (_isUser(id)) id];
    final context = <int, SnippetText>{
      if (shortLib.isNotEmpty) ...await source.snippetTexts(shortLib, shortLib),
      if (shortUser.isNotEmpty) ...await _userContext(shortUser, texts),
    };
    final (where, userSources) = await _locations(placed.map((h) => h.lineId));
    final refs = await _references(s, [for (final h in placed) h.lineId]);
    final titles = await bookTitles();
    final userTitles = userSources.isEmpty ? const <int, String>{} : await _userBookTitles();
    stage('rows');
    return [
      for (var i = 0; i < placed.length; i++)
        SearchHit(
          position: placed[i].position,
          lineId: placed[i].lineId,
          bookId: placed[i].bookId,
          bookTitle: titles[placed[i].bookId] ?? userTitles[placed[i].bookId] ?? '',
          lineIndex: where[placed[i].lineId]?.lineIndex ?? 0,
          reference: refs[placed[i].lineId] ?? '',
          text: placed[i].nextLineId == null
              ? lineTexts[i]
              : '${lineTexts[i]}\n${texts[placed[i].nextLineId] ?? ''}',
          snippet: snippets[i],
          before: context[placed[i].lineId]?.before ?? '',
          after: context[placed[i].lineId]?.after ?? '',
          nextLineId: placed[i].nextLineId,
          userSource: userSources[placed[i].lineId],
        ),
    ];
  }

  /// Each search session's [SearchOptions.hitReference].
  final _referenceStyle = Expando<HitReference>();

  /// The references of [ids] (results of session [s]) in its style: the
  /// library lines' `heRef`, or ([HitReference.tocPath]) their TOC path (a line
  /// without one keeps its `heRef`) and a user line's heading trail ([_userReferences]). Read
  /// only for these ids.
  Future<Map<int, String>> _references(AsyncSearchSession s, List<int> ids) async {
    final style = _referenceStyle[s] ?? HitReference.heRef;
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

  /// Re-sorts the index into the host's own catalog order (book ids, first
  /// first; a book left out goes after the listed ones): one merge on the
  /// worker, then searches come back in that order. A later per-book update
  /// repacks in seforim.db's catalog order again, unless [buildOrUpdateIndex]
  /// gets the same `bookOrder`.
  Future<void> resort(List<int> bookOrder, {SearchCancelToken? cancel}) async {
    final w = await worker.openWriter();
    await w.resortAndClose(bookOrder, cancel: cancel);
    await worker.reload();
    _titles = null;
  }

  /// Picks up an index changed by [buildOrUpdateIndex] (the book titles are
  /// read again: a per-book update may add, drop or rename books).
  Future<void> reload() async {
    await worker.reload();
    _titles = null;
  }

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

  Future<void> close() async {
    _semantic = null;
    await worker.close();
    if (_ownsSource) source.close();
  }
}
