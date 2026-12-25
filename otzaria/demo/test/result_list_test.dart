// SeforimLibrary.search / rows: a search runs once, its bare results are held,
// and showing them (scrolling, another grouping, the same search again) reads
// only the rows shown. Each test names the mistake it catches.
import 'dart:async';
import 'dart:io';
import 'dart:isolate';
import 'dart:math';

import 'package:otzaria_search/otzaria_search.dart';
import 'package:otzaria_search/seforim_db_sqlite.dart';
import 'package:sqlite3/sqlite3.dart';
import 'package:test/test.dart';

import 'support/fts_terms.dart';
import 'support/recording_source.dart';
import 'support/search_rows.dart';

const _books = 8, _lines = 30;
const _said = 'אמר רבי יוחנן משום רבי שמעון';

/// The tables of a seforim.db, filled by [fill].
void _createDb(String path, void Function(Database w) fill) {
  final w = sqlite3.open(path);
  w.execute('CREATE TABLE category (id INTEGER PRIMARY KEY, parentId INTEGER, title TEXT, level INTEGER, '
      'orderIndex INTEGER)');
  w.execute('CREATE TABLE book (id INTEGER PRIMARY KEY, categoryId INTEGER, title TEXT, orderIndex INTEGER, '
      'contentHash INTEGER)');
  w.execute('CREATE TABLE line (id INTEGER PRIMARY KEY, bookId INTEGER, lineIndex INTEGER, content, '
      'heRef TEXT, tocEntryId INTEGER)');
  w.execute('CREATE TABLE line_note (lineId INTEGER NOT NULL, noteIndex INTEGER NOT NULL, charPos INTEGER, '
      'hasMarker INTEGER, body, PRIMARY KEY (lineId, noteIndex)) WITHOUT ROWID');
  w.execute("INSERT INTO category VALUES (1, NULL, 'c', 0, 1)");
  w.execute('BEGIN');
  fill(w);
  w.execute('COMMIT');
  w.close();
}

/// 240 lines, all with `alpha`; every line ends with `delta`, each fifth
/// starts with `omega` (a phrase over two lines). Sections per book: 14 lines
/// (more than a card shows), 8 lines, 8 lines without one. A note on each
/// seventh line.
void _fillSmall(Database w) {
  var id = 1;
  for (var b = 1; b <= _books; b++) {
    w.execute('INSERT INTO book VALUES (?, 1, ?, ?, ?)', [b, 'b$b', b, b]);
    for (var k = 0; k < _lines; k++) {
      final section = k < 14 ? b * 100 : (k < 22 ? b * 100 + 1 : null);
      final text = '${k % 5 == 0 ? 'omega' : 'w${k % 5}'} alpha $_said ${k % 3} delta';
      w.execute('INSERT INTO line VALUES (?, ?, ?, ?, ?, ?)', [id, b, k, text, 'ref $b:$k', section]);
      if (k % 7 == 0) w.execute('INSERT INTO line_note VALUES (?, 0, 1, 1, ?)', [id, 'w1 alpha note $_said']);
      id++;
    }
  }
}

const _many = 9000;

/// 9,000 lines of one book, two lines a section: more hits and more groups
/// than one chunk of the held arrays (4,096).
void _fillMany(Database w) {
  w.execute("INSERT INTO book VALUES (1, 1, 'one', 1, 1)");
  final insert = w.prepare('INSERT INTO line VALUES (?, 1, ?, ?, NULL, ?)');
  for (var k = 0; k < _many; k++) {
    insert.execute([k + 1, k, 'w1 alpha', k ~/ 2 + 1]);
  }
  insert.close();
}

/// [texts], a line each, in books of 1,000.
void _fillLines(Database w, List<String> texts) {
  final insert = w.prepare('INSERT INTO line VALUES (?, ?, ?, ?, NULL, NULL)');
  for (var i = 0; i < texts.length; i++) {
    final book = i ~/ 1000 + 1;
    if (i % 1000 == 0) w.execute('INSERT INTO book VALUES (?, 1, ?, ?, ?)', [book, 'b$book', book, book]);
    insert.execute([i + 1, book, i % 1000, texts[i]]);
  }
  insert.close();
}

String _snippet(Snippet? s) =>
    s == null ? 'none' : '${s.start}-${s.end} ${[for (final m in s.marks) '${m.start}+${m.length}']}';

String _card(SearchHit h) => '${h.lineId}>${h.nextLineId} book ${h.bookId} "${h.text}" ${_snippet(h.snippet)} '
    '${h.groupSize} ${[for (final s in h.siblings) '${s.lineId} in ${s.bookId}']}';

/// The rows a search has, computed apart from the library's own search: every
/// hit of one plain engine search, its text located in that session (a hit the
/// text decides against dropped), grouped by [groupInOrder] over the whole list.
Future<List<String>> _expected(SeforimLibrary lib, SearchOptions options, Grouping? grouping) async {
  final s = await lib.worker.search(options);
  try {
    final hits = await s.hits(0, s.hitCount);
    final ids = {for (final h in hits) h.lineId, for (final h in hits) ?h.nextLineId};
    final user = [for (final id in ids) if (isUserId(id)) id];
    final userTexts = await lib.userLineTexts(user);
    final sources = await lib.lineSources(user);
    final library = [for (final id in ids) if (!isUserId(id)) id];
    final texts = <int, String>{
      ...await lib.source.lineTexts(library),
      for (var i = 0; i < user.length; i++) user[i]: userTexts[i]!,
    };
    final sections = await lib.source.sectionsOf(library);
    final locators = {for (var i = 0; i < user.length; i++) user[i]: sources[i]!.locator};
    final snippets = await s.locatePairs(
        [for (final h in hits) texts[h.lineId]!], [for (final h in hits) h.nextLineId == null ? null : texts[h.nextLineId]]);
    final decided = await s.countNeedsText;
    final rows = [
      for (var i = 0; i < hits.length; i++)
        if (!decided || snippets[i] != null) (hits[i], snippets[i])
    ];
    (int, int) keyOf((PlacedHit, Snippet?) r) {
      final id = r.$1.lineId;
      if (grouping == Grouping.identicalText) return groupKey(grouping!, tocEntryId: 0, lineId: id, textKey: lineDedupHash(texts[id]!));
      if (grouping == null) return (2, id);
      return isUserId(id) ? (r.$1.bookId, locators[id]!) : groupKey(grouping, tocEntryId: sections[id] ?? 0, lineId: id);
    }

    return [
      for (final g in groupInOrder(rows, keyOf))
        _card(SearchHit(
          hitIndex: 0,
          lineId: g.members.first.$1.lineId,
          bookId: g.members.first.$1.bookId,
          bookTitle: '',
          lineIndex: 0,
          reference: '',
          text: [texts[g.members.first.$1.lineId], if (g.members.first.$1.nextLineId case final n?) texts[n]].join('\n'),
          snippet: g.members.first.$2,
          nextLineId: g.members.first.$1.nextLineId,
          groupSize: g.members.length,
          siblings: [
            for (final (h, _) in g.members.skip(1).take(mergedSiblingsCap)) GroupSibling(h.lineId, h.bookId, '', 0, '')
          ],
        ))
    ];
  } finally {
    await s.close();
  }
}

void main() {
  late Directory tmp;
  late String small, smallIdx, many, manyIdx;
  final native = Platform.environment['SEFORIM_SEARCH_NATIVE'];
  var opened = 0;

  setUpAll(() async {
    SeforimNative.load(native);
    tmp = Directory.systemTemp.createTempSync('se_dart_results_');
    small = '${tmp.path}/small.db';
    smallIdx = '${tmp.path}/small-idx';
    many = '${tmp.path}/many.db';
    manyIdx = '${tmp.path}/many-idx';
    _createDb(small, _fillSmall);
    _createDb(many, _fillMany);
    await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(small), smallIdx, nativePath: native).toList();
    await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(many), manyIdx, nativePath: native).toList();
  });

  tearDownAll(() {
    try {
      tmp.deleteSync(recursive: true);
    } catch (_) {}
  });

  Future<(SeforimLibrary, RecordingSource)> open({bool large = false}) async {
    final source = RecordingSource(SeforimDb.open(large ? many : small));
    return (
      await SeforimLibrary.open(large ? manyIdx : smallIdx, source: source, opener: SeforimDb.opener(large ? many : small), closeSource: true, nativePath: native),
      source
    );
  }

  /// The small library with a user index of two documents.
  Future<(SeforimLibrary, RecordingSource)> openWithUser() async {
    final (lib, source) = await open();
    await lib.openUserIndex('${tmp.path}/user-${opened++}', create: true);
    await lib.updateUserDocuments(put: [
      UserDocuments.fromText('c:/a.txt', 'w1 alpha user $_said 0 delta\nomega alpha next\nw2 alpha user'),
      UserDocuments.fromPdfPages('c:/b.pdf', 's', const [
        PdfPageText(0, 'w1 alpha page\nw2 alpha page'),
        PdfPageText(1, 'w1 alpha second page'),
      ]),
    ]);
    return (lib, source);
  }

  SearchOptions words([String q = 'alpha']) => SearchOptions(terms: ftsTerms(q));

  // Catches: a hit lost, repeated or out of order between chunks; a group's
  // size, first hit or siblings wrong; a row located otherwise by the saved
  // matcher than by the search's own session; a wrong book id.
  final generations = {for (var b = 1; b <= _books; b++) b: b.isEven ? 1 : 2};
  final requests = <String, SearchOptions Function()>{
    'catalog order': words,
    'relevance order': () => words()..order = ResultsOrder.relevance,
    'generation order': () => SearchOptions(
        terms: ftsTerms('alpha'), order: ResultsOrder.generation, bookGenerations: generations),
    'a phrase over two lines': () => words('"delta omega"'),
    'a line regex': () => SearchOptions(lineRegex: r'/^w[12] /'),
  };
  for (final MapEntry(key: name, value: options) in requests.entries) {
    for (final grouping in [null, ...Grouping.values]) {
      test('$name, grouping ${grouping?.name}: the rows of the whole list computed apart', () async {
        final (lib, _) = await openWithUser();
        try {
          final want = await _expected(lib, options(), grouping);
          expect(want, isNotEmpty);
          final (list, rows) = await searchRows(lib, options(), grouping: grouping, window: 7);
          expect([for (final h in rows) _card(h)], want);
          expect((list.length, list.complete), (want.length, true));
          expect(list.groupCount, grouping == null ? null : want.length);
          final counts = await lib.counts(options());
          expect((list.hitCount, list.counts!.total), (counts.total, counts.total));
          expect(list.counts!.byBook, counts.byBook);
          expect(rows.any((h) => h.userSource != null), isTrue);
          if (name == 'a phrase over two lines') {
            expect(rows.any((h) => h.nextLineId != null && h.snippet != null), isTrue);
          } else if (grouping == null) {
            expect(rows.any((h) => isVirtualId(h.lineId) && !isUserId(h.lineId)), isTrue, reason: 'notes are among the hits');
          }
        } finally {
          await lib.close();
        }
      });
    }
  }

  // Catches: a page, a scroll back or a regrouping that searches again, or
  // reads lines it does not show.
  test('a second page, scrolling back and another grouping start no search', () async {
    final (lib, source) = await open();
    try {
      final list = await lib.search(words()).last;
      expect(lib.engineSearches, 1);
      expect(source.reads, 0, reason: 'the words decide the hits: nothing is read until rows are shown');
      final first = await lib.rows(list, 0, 50);
      expect(source.texts, {for (final h in first) h.lineId});
      final second = await lib.rows(list, 50, 50);
      expect(second.map((h) => h.hitIndex), [for (var i = 50; i < 100; i++) i]);
      final texts = source.texts.length;
      expect((await lib.rows(list, 0, 50)).map(_card), first.map(_card));
      expect(source.texts.length, texts);
      expect(await lib.rows(list, list.length, 50), isEmpty);
      expect((await lib.rows(list, list.length - 3, 50)).length, 3);

      final grouped = await lib.search(words(), grouping: Grouping.sameSection).last;
      expect(grouped.groupCount, lessThan(list.length));
      expect((await lib.rows(grouped, 0, 1)).single.groupSize, greaterThan(1));
      final reads = source.reads;
      await lib.search(words(), grouping: Grouping.identicalText).last;
      expect(source.reads, reads, reason: 'the texts are read off this isolate');
      await lib.search(words(), grouping: Grouping.identicalText).last;
      await lib.search(words(), grouping: Grouping.sameSection).last;
      expect(source.reads, reads);
      expect(lib.engineSearches, 1);
    } finally {
      await lib.close();
    }
  });

  // Catches: a key that leaves out a part of the request (another search's
  // results served), or holds what only changes the display (searched again).
  test('the same request again starts no search, however it is shown; another request does', () async {
    final (lib, _) = await open();
    try {
      final (_, rows) = await searchRows(lib, words('w1'));
      expect((await searchRows(lib, words('w1'))).$2.map(_card), rows.map(_card));
      final narrow = words('w1')..contextWords = 1;
      expect([for (final h in (await searchRows(lib, narrow)).$2) _card(h)], await _expected(lib, narrow, null));
      final (_, all) = await searchRows(lib, words('w1'), matchMode: SnippetMatchMode.allMatches);
      expect(all.first.snippet!.start, 0);
      expect(all.first.snippet!.end, all.first.text.length);
      expect((await lib.search(words('w1'), maxRows: 5).last).length, 5);
      expect(lib.engineSearches, 1);

      expect((await lib.search(words('w2')).last).hitCount, isNot(rows.length));
      final inBook = SearchOptions(terms: ftsTerms('w1'), books: [1]);
      expect((await lib.search(inBook).last).hitCount, lessThan(rows.length));
      expect(lib.engineSearches, 3);
    } finally {
      await lib.close();
    }
  });

  // Catches: old results served after the user index (a peer of the library's)
  // changed, was attached or was closed.
  test('an index change searches again', () async {
    final (lib, _) = await open();
    try {
      final alone = (await lib.search(words()).last).hitCount;
      await lib.openUserIndex('${tmp.path}/user-${opened++}', create: true);
      await lib.updateUserDocuments(put: [UserDocuments.fromText('c:/n.txt', 'alpha one')]);
      expect((await lib.search(words()).last).hitCount, alone + 1);
      expect(lib.engineSearches, 2);
      await lib.updateUserDocuments(put: [UserDocuments.fromText('c:/n.txt', 'alpha one\nalpha two')]);
      expect((await lib.search(words()).last).hitCount, alone + 2);
      expect((await lib.search(words()).last).hitCount, alone + 2);
      expect(lib.engineSearches, 3);
      await lib.closeUserIndex();
      expect((await lib.search(words()).last).hitCount, alone);
      expect(lib.engineSearches, 4);
      expect(lib.heldSearches, 1, reason: 'the results of the old index are dropped');
    } finally {
      await lib.close();
    }
  });

  // Catches: a cache without a bound, one that drops the newest, and one that
  // counts searches but not bytes.
  test('the least recently used searches go first, by count and by bytes', () async {
    final (lib, _) = await open();
    try {
      expect((lib.maxHeldSearches, lib.maxHeldBytes), (100, 32 * 1024 * 1024));
      Future<int> searched(String q) async {
        final before = lib.engineSearches;
        await lib.search(words(q)).last;
        return lib.engineSearches - before;
      }

      lib.maxHeldSearches = 3;
      for (final q in ['w1', 'w2', 'w3']) {
        await searched(q);
      }
      expect(await searched('w1'), 0); // used again: w2 is now the oldest
      expect(await searched('w4'), 1);
      expect(lib.heldSearches, 3);
      expect([await searched('w1'), await searched('w3'), await searched('w4')], [0, 0, 0]);
      expect(await searched('w2'), 1);

      await lib.releaseMemory();
      expect((lib.heldSearches, lib.heldBytes), (0, 0));
      lib.maxHeldSearches = 100;
      // three searches of 48 lines each
      await searched('w2');
      expect(lib.heldBytes, greaterThanOrEqualTo(48 * 4));
      lib.maxHeldBytes = lib.heldBytes * 5 ~/ 2;
      await searched('w3');
      await searched('w4');
      expect(lib.heldSearches, 2);
      expect(lib.heldBytes, lessThanOrEqualTo(lib.maxHeldBytes));
      expect(await searched('w2'), 1);

      // too large to hold at all: the host's own list still gives its rows
      lib.maxHeldBytes = 10;
      expect(lib.heldSearches, 0);
      final (list, rows) = await searchRows(lib, words());
      expect((rows.length, lib.heldSearches), (list.length, 0));
    } finally {
      await lib.close();
    }
  });

  // Catches: values lost or cut at the edge of a chunk of the held arrays,
  // eight bytes a hit where four do, a first list that has to wait for the
  // whole search, and rows of a running search that differ from the final ones.
  test('9,000 hits: rows while it runs, and across the chunks held', () async {
    final (lib, source) = await open(large: true);
    try {
      final lengths = <int>[];
      List<String>? early;
      late ResultList list;
      await for (list in lib.search(SearchOptions(lineRegex: r'/^w1 alpha$/'))) {
        lengths.add(list.length);
        early ??= [for (final h in await lib.rows(list, 0, 50)) _card(h)];
      }
      expect(lengths.length, greaterThan(1));
      expect(lengths.first, lessThan(_many));
      expect(lengths, [...lengths]..sort());
      expect((list.length, list.complete), (_many, true));
      expect(source.largestRead, lessThanOrEqualTo(4096));
      expect([for (final h in await lib.rows(list, 0, 50)) _card(h)], early);
      expect((await lib.rows(list, 4090, 12)).map((h) => h.lineId), [for (var i = 4091; i <= 4102; i++) i]);
      expect((await lib.rows(list, _many - 1, 1)).single.lineId, _many);
      expect(lib.heldBytes, inInclusiveRange(_many * 4, _many * 8 - 1));

      final groups = await lib.search(SearchOptions(lineRegex: r'/^w1 alpha$/'), grouping: Grouping.sameSection).last;
      expect(groups.length, _many ~/ 2);
      final rows = await lib.rows(groups, 4090, 12);
      expect(rows.map((h) => (h.lineId, h.groupSize, h.siblings.single.lineId)),
          [for (var g = 4090; g < 4102; g++) (2 * g + 1, 2, 2 * g + 2)]);
      expect(lib.engineSearches, 1);
    } finally {
      await lib.close();
    }
  });

  // Catches: a search going on after its listener left, a stopped search held
  // as if it were whole, and rows of one that hang or come back empty.
  test('a cancel midway leaves nothing running', () async {
    final (lib, source) = await open(large: true);
    try {
      final options = SearchOptions(lineRegex: r'/^w1 alpha$/');
      final lists = StreamIterator(lib.search(options));
      expect(await lists.moveNext(), isTrue);
      final list = lists.current;
      expect(list.complete, isFalse);
      await lists.cancel();
      final reads = source.reads;
      await Future<void>.delayed(const Duration(milliseconds: 200));
      expect(source.reads, reads);
      expect(source.texts.length, lessThan(_many));
      expect(lib.heldSearches, 0);
      await expectLater(lib.rows(list, 0, 10), throwsA(isA<SearchEndedError>()));

      // the caller's token: the stream ends with the error
      final token = SearchCancelToken();
      Object? error;
      try {
        await for (final _ in lib.search(options, cancel: token)) {
          token.cancel();
        }
      } catch (e) {
        error = e;
      }
      expect(error, isA<SearchCancelledException>());
      expect(lib.heldSearches, 0);
      expect((await lib.search(options).last).length, _many, reason: 'the next search runs whole');
    } finally {
      await lib.close();
    }
  });

  // Catches: a close that leaves the search reading a closed database, or a
  // stream that never ends.
  test('a close midway ends the search; its lists give no more rows', () async {
    for (var round = 0; round < 10; round++) {
      final (lib, source) = await open(large: true);
      final lists = StreamIterator(lib.search(SearchOptions(lineRegex: r'/^w1 alpha$/')));
      expect(await lists.moveNext(), isTrue);
      final list = lists.current;
      final reading = lib.rows(list, 0, 10);
      // read before the close, or ended by it: never a hang or another error
      final asked = reading.then<Object>((rows) => rows, onError: (Object e) => e);
      await lib.close();
      expect(await asked, anyOf(hasLength(10), isA<SearchEndedError>()));
      final reads = source.reads;
      await expectLater(() async {
        while (await lists.moveNext()) {}
      }(), throwsA(isA<SearchEndedError>()));
      expect(source.reads, reads);
      await expectLater(lib.rows(list, 0, 10), throwsA(isA<SearchEndedError>()));
      await expectLater(lib.search(words()).last, throwsA(isA<SearchEndedError>()));
    }
  });

  /// Holds the reads of line texts of [source] until the returned `release`;
  /// `reached` completes when one waits.
  ({Future<void> reached, void Function() release}) holdTexts(RecordingSource source) {
    final reached = Completer<void>(), hold = Completer<void>();
    source
      ..hold = hold.future
      ..onTexts = (_) {
        if (!reached.isCompleted) reached.complete();
      };
    return (
      reached: reached.future,
      release: () {
        source
          ..hold = null
          ..onTexts = null;
        hold.complete();
      }
    );
  }

  // Catches: a search started while the user index closes, which finds user
  // lines and no texts for them, and is then held as the whole result of the
  // unchanged user index when it is opened again.
  test('a search asked for while the user index closes runs after it', () async {
    final (lib, source) = await openWithUser();
    final userDir = '${tmp.path}/user-${opened - 1}';
    try {
      SearchOptions options() => SearchOptions(lineRegex: r'/^w1 /');
      final whole = await lib.search(options()).last;
      final ofUser = (await lib.rows(whole, 0, whole.length)).where((h) => h.userSource != null).length;
      expect(ofUser, greaterThan(0));
      await lib.releaseMemory();

      final held = holdTexts(source);
      final ended = expectLater(lib.search(options()), emitsThrough(emitsError(isA<SearchEndedError>())));
      await held.reached;
      final closing = lib.closeUserIndex();
      final during = lib.search(options()).last;
      await Future<void>.delayed(const Duration(milliseconds: 50));
      held.release();
      await closing;
      await ended;
      expect((await during).hitCount, whole.hitCount - ofUser);

      await lib.openUserIndex(userDir);
      expect((await lib.search(options()).last).hitCount, whole.hitCount);
    } finally {
      await lib.close();
    }
  });

  // Catches: the engine's own cancel error for a search the library ended.
  test('a search ended inside the engine says it was ended, not cancelled', () async {
    final (lib, _) = await open(large: true);
    try {
      var ended = 0;
      for (var round = 0; round < 40; round++) {
        await lib.releaseMemory();
        final result = lib.search(words()).last.then<Object>((l) => l, onError: (Object e) => e);
        // the first rounds before the engine starts, the others further on
        if (round >= 10) await Future<void>.delayed(Duration(microseconds: (round - 10) * 100));
        await lib.closeUserIndex();
        final got = await result;
        expect(got, anyOf(isA<ResultList>(), isA<SearchEndedError>()));
        if (got is SearchEndedError) ended++;
      }
      expect(ended, greaterThan(0));
    } finally {
      await lib.close();
    }
  });

  // Catches: user rows read as empty lines, or from a closed index.
  test('closing the user index waits for the rows being read', () async {
    final (lib, source) = await openWithUser();
    try {
      final list = await lib.search(words()).last;
      final held = holdTexts(source);
      final reading = lib.rows(list, 0, list.length);
      await held.reached;
      final closing = lib.closeUserIndex();
      await Future<void>.delayed(const Duration(milliseconds: 50));
      held.release();
      final user = (await reading).where((h) => h.userSource != null).toList();
      expect(user, isNotEmpty);
      expect(user.map((h) => h.text), everyElement(contains('alpha')));
      await closing;
    } finally {
      await lib.close();
    }
  });

  /// A running search of the many lines whose next text read waits (until
  /// `release`), and a second listener of it, grouped, with its first list.
  Future<({StreamIterator<ResultList> first, StreamIterator<ResultList> joined, void Function() release})> joinHeld(
      SeforimLibrary lib, RecordingSource source) async {
    SearchOptions options() => SearchOptions(lineRegex: r'/^w1 alpha$/');
    final searches = lib.engineSearches;
    final first = StreamIterator(lib.search(options()));
    expect(await first.moveNext(), isTrue);
    final held = holdTexts(source);
    await held.reached;
    try {
      final joined = StreamIterator(lib.search(options(), grouping: Grouping.sameSection));
      // the engine's run stands still: the list is of what was found before
      expect(await joined.moveNext(), isTrue);
      expect(joined.current.complete, isFalse);
      expect(joined.current.length, greaterThan(0));
      expect(lib.engineSearches, searches + 1);
      return (first: first, joined: joined, release: held.release);
    } catch (_) {
      held.release(); // a close waits for the read
      rethrow;
    }
  }

  // Catches: another grouping asked for mid-run that searches again, misses or
  // repeats the hits found before it, waits for the next read to show them, or
  // is held up by a listener that takes no lists.
  test('another grouping of a running search joins it, with the rows of a fresh one', () async {
    final (lib, source) = await open(large: true);
    final (fresh, _) = await open(large: true);
    try {
      final (first: first, joined: joined, release: release) = await joinHeld(lib, source);
      release();
      while (!joined.current.complete) {
        expect(await joined.moveNext(), isTrue);
      }
      final list = joined.current;
      final want = await fresh.search(SearchOptions(lineRegex: r'/^w1 alpha$/'), grouping: Grouping.sameSection).last;
      expect((list.length, list.hitCount, list.groupCount), (want.length, want.hitCount, want.groupCount));
      for (final from in [0, 4090, list.length - 20]) {
        expect((await lib.rows(list, from, 20)).map(_card), (await fresh.rows(want, from, 20)).map(_card));
      }
      // the first listener took nothing meanwhile: its last list is whole too
      while (!first.current.complete) {
        expect(await first.moveNext(), isTrue);
      }
      expect(first.current.length, _many);
      expect(await joined.moveNext(), isFalse);
      expect(lib.engineSearches, 1);
    } finally {
      await lib.close();
      await fresh.close();
    }
  });

  // Catches: a listener that leaves (its subscription or its token) and takes
  // the engine's run, or the other listeners, with it.
  test('the first listener leaves; the others run to the end', () async {
    final (lib, source) = await open(large: true);
    try {
      final (first: first, joined: joined, release: release) = await joinHeld(lib, source);
      final token = SearchCancelToken();
      final third = StreamIterator(lib.search(SearchOptions(lineRegex: r'/^w1 alpha$/'), cancel: token));
      expect(await third.moveNext(), isTrue);
      // while the run stands still: neither waits for it
      await first.cancel();
      token.cancel();
      await expectLater(third.moveNext(), throwsA(isA<SearchCancelledException>()));
      release();
      while (!joined.current.complete) {
        expect(await joined.moveNext(), isTrue);
      }
      expect((joined.current.hitCount, joined.current.length), (_many, _many ~/ 2));
      expect((lib.engineSearches, lib.heldSearches), (1, 1));
    } finally {
      await lib.close();
    }
  });

  // Catches: a run that goes on with no listener, and a new search that joins
  // a run already stopped.
  test('the last listener leaves: the engine stops', () async {
    final (lib, source) = await open(large: true);
    try {
      final (first: first, joined: joined, release: release) = await joinHeld(lib, source);
      final list = joined.current;
      await first.cancel();
      final gone = joined.cancel();
      final again = lib.search(SearchOptions(lineRegex: r'/^w1 alpha$/')).last;
      release();
      await gone;
      await expectLater(lib.rows(list, 0, 10), throwsA(isA<SearchEndedError>()));
      expect((await again).length, _many);
      expect(lib.engineSearches, 2);

      await lib.releaseMemory();
      final (first: a, joined: b, release: go) = await joinHeld(lib, source);
      final stopped = Future.wait([a.cancel(), b.cancel()]);
      go();
      await stopped;
      final reads = source.reads;
      await Future<void>.delayed(const Duration(milliseconds: 200));
      expect(source.reads, reads);
      expect(lib.heldSearches, 0);
    } finally {
      await lib.close();
    }
  });

  // Catches: a joined listener that outlives the user index, or hangs.
  test('closing the user index ends every listener of a search', () async {
    final (lib, source) = await openWithUser();
    try {
      SearchOptions options() => SearchOptions(lineRegex: r'/^w1 /');
      final held = holdTexts(source);
      final ended = emitsThrough(emitsError(isA<SearchEndedError>()));
      final first = expectLater(lib.search(options()), ended);
      await held.reached;
      final joined = expectLater(lib.search(options(), grouping: Grouping.sameSection), ended);
      await Future<void>.delayed(const Duration(milliseconds: 50));
      expect(lib.engineSearches, 1);
      final closing = lib.closeUserIndex();
      held.release();
      await Future.wait([closing, first, joined]);
      expect(lib.heldSearches, 0);
      final (_, rows) = await searchRows(lib, options());
      expect(rows.where((h) => h.userSource != null), isEmpty);
      expect(lib.engineSearches, 2);
    } finally {
      await lib.close();
    }
  });

  // Catches: a search that joins a run of the index as it was before a change.
  test('a changed index: the same request starts its own search', () async {
    final (lib, source) = await openWithUser();
    try {
      SearchOptions options() => SearchOptions(lineRegex: r'/^w1 /');
      final before = (await lib.search(options()).last).hitCount;
      await lib.releaseMemory();
      final held = holdTexts(source);
      final first = lib.search(options()).last;
      await held.reached;
      await lib.updateUserDocuments(put: [UserDocuments.fromText('c:/new.txt', 'w1 alpha new')]);
      final second = lib.search(options()).last;
      await Future<void>.delayed(const Duration(milliseconds: 50));
      held.release();
      expect((await first).hitCount, before);
      expect((await second).hitCount, before + 1);
      expect(lib.engineSearches, 3);
    } finally {
      await lib.close();
    }
  });

  // Catches: single lines that find their neighbours, or a user document's
  // lines left out.
  test('a search in single lines of a book, a user document included', () async {
    final (lib, _) = await openWithUser();
    try {
      final (_, all) = await searchRows(lib, words());
      final user = (await lib.documents()).firstWhere((d) => d.key.endsWith('a.txt')).bookId;
      final wanted = {(2, 3), (2, 9), (5, 0), (user, 1)};
      final (list, rows) =
          await searchRows(lib, words()..lineRanges = [for (final (book, line) in wanted) (book, line, line)]);
      expect({for (final h in rows) (h.bookId, h.lineIndex)}, wanted);
      expect(rows.map((h) => h.lineId), [for (final h in all) if (wanted.contains((h.bookId, h.lineIndex))) h.lineId]);
      expect(list.hitCount, wanted.length);
    } finally {
      await lib.close();
    }
  });

  // Catches: the forms of one word given to another, a word without a match
  // left out (the lists then no longer follow the words), forms of a list that
  // are not those of its hits.
  test('the forms each word matched, in the words\' order', () async {
    final (lib, _) = await open();
    try {
      SearchOptions options() => SearchOptions(terms: ftsTerms('w* al*'));
      final lists = await lib.search(options()).toList();
      expect([for (final l in lists) if (!l.complete) ...l.wordTerms], isEmpty);
      final list = lists.last;
      expect([for (final g in list.wordTerms) g.toSet()], [
        {'w1', 'w2', 'w3', 'w4'},
        {'alpha'}
      ]);
      expect({for (final g in list.wordTerms) ...g}, list.terms.toSet());
      // the held list of a repeated search has them too
      expect((await lib.search(options()).last).wordTerms, list.wordTerms);
      expect(lib.engineSearches, 1);
      expect((await lib.search(SearchOptions(terms: ftsTerms('alpha | nowhere'))).last).wordTerms, [
        ['alpha']
      ]);
    } finally {
      await lib.close();
    }
  });

  // Catches: marks other than the row's own, a text that does not match
  // marked, a search run for them, and marks read from a closed library.
  test('the marks of a search in given texts are those of its rows', () async {
    final (lib, source) = await open();
    try {
      final (list, rows) = await searchRows(lib, words('"delta omega"'));
      final reads = source.reads;
      final lines = [for (final h in rows) h.text.split('\n')];
      expect(lines.map((l) => l.length), everyElement(2));
      final marks = await lib.marks(list, [for (final l in lines) l.first], next: [for (final l in lines) l.last]);
      expect(marks.map(_snippet), rows.map((h) => _snippet(h.snippet)));

      const text = 'alpha beta alpha', none = 'beta';
      Future<List<Object?>> starts(SnippetMatchMode mode) async => [
            for (final s in await lib.marks(await lib.search(words(), matchMode: mode).last, const [none, text]))
              s?.marks.map((m) => (m.start, m.length)).toList()
          ];
      expect((await starts(SnippetMatchMode.bestWindow)).first, isNull);
      expect(await starts(SnippetMatchMode.allMatches), [
        null,
        [(0, 5), (11, 5)]
      ]);
      expect(lib.engineSearches, 2);
      expect(source.reads, reads, reason: 'the host gave the texts');
      expect(await lib.marks(list, const []), isEmpty);
      await expectLater(lib.marks(list, const [text], next: const []), throwsArgumentError);

      // asked for before the close: answered; after it: refused
      final asked = lib.marks(list, [lines.first.first], next: [lines.first.last]);
      final closing = lib.close();
      expect(_snippet((await asked).single), _snippet(rows.first.snippet));
      await closing;
      await expectLater(lib.marks(list, const [text]), throwsA(isA<SearchEndedError>()));
    } finally {
      await lib.close();
    }
  });

  // Catches: marks of a list that still runs, which wait for its end.
  test('marks while the search runs', () async {
    final (lib, source) = await open(large: true);
    try {
      final (first: first, joined: joined, release: release) = await joinHeld(lib, source);
      expect((await lib.marks(joined.current, const ['w1 alpha', 'w2 alpha'])).map((s) => s != null), [true, false]);
      release();
      await Future.wait([first.cancel(), joined.cancel()]);
    } finally {
      await lib.close();
    }
  });

  // Catches: another program's commit not seen, a reload without one, titles
  // of before the change, and a held list given for the changed index.
  test('info, and a reload only when another program changed the index', () async {
    final idx = '${tmp.path}/changed-idx';
    await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(small), idx, nativePath: native).toList();
    final source = _Titles(SeforimDb.open(small));
    final lib = await SeforimLibrary.open(idx,
        source: source, opener: SeforimDb.opener(small), closeSource: true, nativePath: native);
    try {
      final before = await lib.search(words()).last;
      final info = await lib.info();
      expect((info.numLines, info.textParts), (before.hitCount, false));
      expect(info.payload, isNotNull);
      expect(await lib.reloadIfChanged(), isFalse);
      expect(source.titleReads, 1);

      final other = SeforimIndex.open(idx);
      final writer = other.openWriter()..deleteBook(3);
      writer
        ..commit(info.payload)
        ..close();
      other.close();
      expect(await lib.reloadIfChanged(), isTrue);
      expect(await lib.reloadIfChanged(), isFalse);
      final after = await lib.search(words()).last;
      expect(after.hitCount, before.hitCount - before.counts!.byBook[3]!);
      expect((await lib.info()).numLines, after.hitCount);
      await lib.bookTitles();
      expect(source.titleReads, 2);
      // the list of before still gives its rows
      expect((await lib.rows(before, 0, 5)).map((h) => h.snippet), everyElement(isNotNull));

      // a change while the titles are read: they are read again
      await lib.reload();
      source.onTitles = lib.reload;
      await lib.bookTitles();
      source.onTitles = null;
      await lib.bookTitles();
      expect(source.titleReads, 4);
    } finally {
      await lib.close();
    }
  });

  group('identical text', () {
    late String db, idx;
    late List<String> texts;
    const lines = 12000;

    setUpAll(() async {
      db = '${tmp.path}/same.db';
      idx = '${tmp.path}/same-idx';
      final random = Random(11);
      final long = [for (var i = 0; i < 700; i++) 'alpha $_said ${'אבגדהוזחטיכלמנסעפצ'[i % 17]}$i'];
      texts = [
        for (var i = 0; i < lines; i++)
          switch (random.nextInt(4)) {
            0 => 'alpha אמר רבי', // too short: never grouped
            1 => '<b>${long[random.nextInt(700)].replaceAll(' ', ', ')}</b>.',
            _ => long[random.nextInt(700)],
          }
      ];
      _createDb(db, (d) => _fillLines(d, texts));
      await SeforimLibrary.buildOrUpdateIndex(SeforimDb.opener(db), idx, nativePath: native).toList();
    });

    /// The groups of [ids], made one line after the other from the whole texts:
    /// first line, size, siblings.
    List<String> simple(List<int> ids, String Function(int) textOf) {
      final groups = <Object, List<int>>{};
      for (final id in ids) {
        final hash = lineDedupHash(textOf(id));
        (groups[hash == 0 ? (id,) : hash] ??= []).add(id);
      }
      return [for (final g in groups.values) '${g.first} x${g.length} ${g.skip(1).take(mergedSiblingsCap)}'];
    }

    Future<List<String>> grouped(SeforimLibrary lib, ResultList list) async => [
          for (final h in await lib.rows(list, 0, list.length)) '${h.lineId} x${h.groupSize} ${h.siblings.map((s) => s.lineId)}'
        ];

    // Catches: a key given to another hit (the readers read in the order of the
    // ids, in parts), a user line without its own text, a group cut between
    // two reads or two readers.
    test('the groups equal those of the whole texts, in both orders, also regrouped and while it runs', () async {
      final lib = await SeforimLibrary.open(idx,
          source: SeforimDb.open(db), opener: SeforimDb.opener(db), closeSource: true, nativePath: native);
      try {
        await lib.openUserIndex('${tmp.path}/same-user', create: true);
        final user = [for (var i = 0; i < 3000; i++) texts[i * 3]];
        await lib.updateUserDocuments(put: [UserDocuments.fromText('c:/same.txt', user.join('\n'))]);
        for (final order in [ResultsOrder.catalog, ResultsOrder.relevance]) {
          SearchOptions options() => words()..order = order;
          final plain = await lib.search(options()).last;
          expect(plain.length, lines + user.length);
          final hits = await lib.rows(plain, 0, plain.length);
          final textOf = {for (final h in hits) h.lineId: h.text};
          final want = simple([for (final h in hits) h.lineId], (id) => textOf[id] ?? '');
          expect(want.length, inInclusiveRange(700, lines));

          final regrouped = await lib.search(options(), grouping: Grouping.identicalText).last;
          expect(regrouped.groupCount, want.length);
          expect(await grouped(lib, regrouped), want);

          await lib.releaseMemory();
          final searches = lib.engineSearches;
          final (whole, joined) = await (
            lib.search(options(), grouping: Grouping.identicalText).last,
            lib.search(options(), grouping: Grouping.identicalText).last,
          ).wait;
          expect(lib.engineSearches, searches + 1);
          expect(await grouped(lib, whole), want);
          expect(await grouped(lib, joined), want);
        }
      } finally {
        await lib.close();
      }
    });

    // Catches: a data source of the grouping left open (Windows then refuses to
    // replace the database), or opened again for a grouping held already.
    test('its data sources are closed with it: at its end, when it is cancelled, when the library closes', () async {
      final events = ReceivePort();
      final opened = <Object?>[];
      events.listen(opened.add);
      Future<void> settled() => Future<void>.delayed(const Duration(milliseconds: 50));
      int open() => opened.where((e) => e == 'open').length - opened.where((e) => e == 'close').length;
      final lib = await SeforimLibrary.open(idx,
          source: SeforimDb.open(db), opener: _noted(db, events.sendPort), closeSource: true, nativePath: native);
      try {
        await lib.search(words(), grouping: Grouping.identicalText).last;
        await settled();
        final first = opened.length;
        expect(first, greaterThan(1));
        expect(open(), 0);
        await lib.search(words(), grouping: Grouping.identicalText).last;
        await settled();
        expect(opened.length, first, reason: 'a grouping made once is held');

        await lib.releaseMemory();
        final token = SearchCancelToken();
        final cancelled = StreamIterator(lib.search(words(), grouping: Grouping.identicalText, cancel: token));
        expect(await cancelled.moveNext(), isTrue);
        token.cancel();
        await expectLater(() async {
          while (await cancelled.moveNext()) {}
        }(), throwsA(isA<SearchCancelledException>()));
        await settled();
        expect(open(), 0);

        await lib.releaseMemory();
        final ended = StreamIterator(lib.search(words(), grouping: Grouping.identicalText));
        expect(await ended.moveNext(), isTrue);
        final closing = lib.close();
        await expectLater(() async {
          while (await ended.moveNext()) {}
        }(), throwsA(isA<SearchEndedError>()));
        await closing;
        await settled();
        expect(open(), 0);
      } finally {
        await lib.close();
        events.close();
      }
    });

    // Catches: a search that hangs, or gives rows, when the texts cannot be read.
    test('an error of its data source ends the search with it', () async {
      final lib = await SeforimLibrary.open(idx,
          source: SeforimDb.open(db), opener: SeforimDb.opener('${tmp.path}/none.db'), closeSource: true, nativePath: native);
      try {
        await expectLater(lib.search(words(), grouping: Grouping.identicalText).last, throwsA(isA<SqliteException>()));
        expect((await lib.search(words()).last).length, lines);
      } finally {
        await lib.close();
      }
    });
  });
}

/// Opens [path] and tells [events] of each open and close.
SeforimDataSourceOpener _noted(String path, SendPort events) => () => _NotedSource(SeforimDb.open(path), events);

/// Counts the reads of the book titles; [onTitles] runs during one.
class _Titles extends RecordingSource {
  _Titles(super.inner);
  var titleReads = 0;
  Future<void> Function()? onTitles;
  @override
  Future<Map<int, String>> bookTitles() async {
    titleReads++;
    final titles = await inner.bookTitles();
    await onTitles?.call();
    return titles;
  }
}

class _NotedSource extends RecordingSource {
  _NotedSource(super.inner, this.events) {
    events.send('open');
  }
  final SendPort events;
  @override
  void close() {
    super.close();
    events.send('close');
  }
}
