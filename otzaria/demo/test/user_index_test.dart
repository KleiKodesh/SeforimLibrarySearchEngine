import 'dart:io';

import 'package:otzaria_search/seforim_db.dart'
    show PdfPageText, UserDocumentLine, UserDocuments, UserIndex, userIdBase;
import 'package:otzaria_search/otzaria_search.dart';
import 'package:test/test.dart';

import 'support/fts_terms.dart';

String? _nativePath() {
  final env = Platform.environment['SEFORIM_SEARCH_NATIVE'];
  if (env != null) return env;
  var dir = Directory.current;
  for (var i = 0; i < 5; i++) {
    final f = File('${dir.path}/target/release/${SeforimNative.defaultFileName}');
    if (f.existsSync()) return f.path;
    dir = dir.parent;
  }
  return null;
}

void main() {
  test('shareable indexes as peers: rules, own columns, stored texts, sources', () {
    SeforimNative.load(_nativePath());
    final tmp = Directory.systemTemp.createTempSync('se_peers_');
    final lib = SeforimIndex.create('${tmp.path}/lib');
    var w = lib.openWriter(heapBytes: 30000000, threads: 1);
    w.add(const LineDocument(lineId: 5, position: 0, bookId: 1, text: 'alpha beta'));
    w.commit();
    w.close();

    final opts = const IndexOptions().withExtraFields(const [
      IndexField('note', IndexFieldKind.text, stored: true),
      IndexField('tag', IndexFieldKind.facet, indexed: true),
    ]);
    final peer = SeforimIndex.createShared('${tmp.path}/peer', opts);
    expect(peer.isShared, isTrue);
    peer.setRules(const IndexRules(peer: true));
    w = peer.openWriter(heapBytes: 30000000, threads: 1);
    const big = 1 << 62;
    expect(
        w.addLinesWithValues(const [
          LineDocument(lineId: big + 1, position: big + 1, bookId: big, text: 'alpha gamma', values: {'note': 'gamma', 'tag': '/x/y'}),
          LineDocument(lineId: big + 2, position: big + 2, bookId: big, text: 'alpha delta', scopeKey: big + 1),
        ]),
        2);
    // an unknown column adds none
    expect(
        () => w.addLinesWithValues(const [
              LineDocument(lineId: big + 3, position: big + 3, bookId: big, text: 'x', values: {'nope': 'v'}),
            ]),
        throwsA(isA<SeforimEngineException>()));
    w.commit('host payload');
    w.close();
    expect(peer.info().payload, 'host payload');
    expect(peer.storedTexts('note', [big + 1, big + 2, 5]), ['gamma', null, null]);
    expect(peer.scopeOf(big + 2), big + 1);

    lib.attachPeers([peer]);
    List<int> ids(SearchSources s, {List<int>? books}) {
      final r = lib.search(SearchOptions(terms: ftsTerms('alpha'), sources: s, books: books));
      final hits = [for (final h in r.hits(0, 100)) h.lineId];
      r.close();
      return hits;
    }

    expect(ids(SearchSources.all), [5, big + 1, big + 2]);
    expect(ids(SearchSources.own), [5]);
    expect(ids(SearchSources.peers), [big + 1, big + 2]);
    expect(ids(SearchSources.all, books: [big]), [big + 1, big + 2]);
    expect(() => lib.attachPeers([lib]), throwsArgumentError);
    lib.attachPeers(const []);
    expect(ids(SearchSources.all), [5]);
    peer.close();
    lib.close();
    tmp.deleteSync(recursive: true);
  });

  test('user index (host layer): documents, sources, texts, path filter, older layout', () async {
    SeforimNative.load(_nativePath());
    final tmp = Directory.systemTemp.createTempSync('se_user_');
    final lib = SeforimIndex.create('${tmp.path}/lib');
    final w = lib.openWriter(heapBytes: 30000000, threads: 1);
    w.add(const LineDocument(lineId: 5, position: 0, bookId: 1, text: 'alpha beta'));
    w.commit();
    w.close();
    lib.close();
    final worker = await SearchWorker.spawn('${tmp.path}/lib', nativePath: _nativePath());
    final dir = '${tmp.path}/user';
    var (user, rebuilt) = await UserIndex.open(worker, dir, create: true, library: const IndexOptions());
    expect(rebuilt, isFalse);
    await user.update(put: [
      ('c:\\docs\\a.pdf', 'h1', const [UserDocumentLine('gamma', locator: 1), UserDocumentLine('alpha', locator: 2)], true),
      ('c:/docs/b.txt', 'h2', const [UserDocumentLine('alpha delta')], false),
    ]);
    final docs = user.documents();
    expect([for (final d in docs) d.key]..sort(), ['c:/docs/a.pdf', 'c:/docs/b.txt']);
    final a = docs.firstWhere((d) => d.key == 'c:/docs/a.pdf'), b = docs.firstWhere((d) => d.key == 'c:/docs/b.txt');
    expect(a.bookId, greaterThanOrEqualTo(userIdBase));
    final a1 = userIdBase + ((a.bookId - userIdBase) << 22) + 1, b0 = userIdBase + ((b.bookId - userIdBase) << 22);

    Future<List<int>> ids(SearchSources s, {List<int>? books, String q = 'alpha'}) async {
      final r = await worker.search(SearchOptions(terms: ftsTerms(q), sources: s, books: books));
      final hits = [for (final h in await r.hits(0, 100)) h.lineId];
      await r.close();
      return hits;
    }

    expect((await ids(SearchSources.all)).toSet(), {5, a1, b0});
    expect(await ids(SearchSources.own), [5]);
    expect((await ids(SearchSources.peers)).toSet(), {a1, b0});
    expect(await ids(SearchSources.all, books: user.booksUnder(['c:\\docs\\a.pdf'])), [a1]);
    expect((await ids(SearchSources.all, books: user.booksUnder(['c:/docs']))).toSet(), {a1, b0});
    expect(await ids(SearchSources.all, books: user.booksUnder(['c:/do'])), isEmpty);
    final src = user.lineSources([a1, 5, b0]);
    expect(src[0]!.key, 'c:/docs/a.pdf');
    expect(src[0]!.locator, 2);
    expect(src[1], isNull);
    expect(src[2]!.stored, isFalse);
    expect(await user.lineTexts([a1, 5, b0]), ['alpha', null, null]);

    // locator runs (a run per paragraph, some shared): each line resolves to its own
    const runs = [10, 10, 20, 30, 30, 40, 50];
    await user.update(put: [
      ('c:/docs/runs.txt', 'h3', [for (final l in runs) UserDocumentLine('omega', locator: l)], false),
    ]);
    final r = user.documents().firstWhere((d) => d.key == 'c:/docs/runs.txt');
    final rBase = userIdBase + ((r.bookId - userIdBase) << 22);
    final rSrc = user.lineSources([for (var i = 0; i < runs.length; i++) rBase + i]);
    expect([for (final s in rSrc) s!.locator], runs);
    expect([for (final s in rSrc) s!.line], [for (var i = 0; i < runs.length; i++) i]);
    // a cancelled merge keeps the commit; the next update merges
    final token = SearchCancelToken()..cancel();
    expect(await user.update(delete: ['c:/docs/runs.txt'], cancel: token), 1);
    expect([for (final d in user.documents()) d.key]..sort(), ['c:/docs/a.pdf', 'c:/docs/b.txt']);
    expect((await ids(SearchSources.peers)).toSet(), {a1, b0});
    expect(await ids(SearchSources.all, q: 'omega'), isEmpty);

    expect(await user.update(delete: ['c:/docs/b.txt', 'none']), 1);
    expect(user.documents().single.key, 'c:/docs/a.pdf');
    expect((await ids(SearchSources.all)).toSet(), {5, a1});
    await user.close();
    expect(await ids(SearchSources.all), [5]);

    // reopened: the registry comes back from the commit payload
    (user, rebuilt) = await UserIndex.open(worker, dir, library: const IndexOptions());
    expect(rebuilt, isFalse);
    expect(user.documents().single.stamp, 'h1');
    await user.close();

    // an older layout (a payload this registry does not read): created fresh
    final old = SeforimIndex.createShared('${tmp.path}/old', UserIndex.optionsOver(const IndexOptions()));
    final ow = old.openWriter(heapBytes: 30000000, threads: 1);
    ow.commit('\u0001se-user-docs:{}');
    ow.close();
    old.close();
    (user, rebuilt) = await UserIndex.open(worker, '${tmp.path}/old', library: const IndexOptions());
    expect(rebuilt, isTrue);
    expect(user.documents(), isEmpty);
    await user.close();

    // lines with no registry in the host payload (the engine's own user documents before 3ff5dd2 kept it
    // in a payload section): created fresh too, never an empty registry over the old lines
    final bare = SeforimIndex.createShared('${tmp.path}/bare', UserIndex.optionsOver(const IndexOptions()));
    final bw = bare.openWriter(heapBytes: 30000000, threads: 1);
    bw.add(const LineDocument(lineId: userIdBase + 5, position: userIdBase + 5, bookId: userIdBase, text: 'alpha'));
    bw.commit();
    bw.close();
    bare.close();
    (user, rebuilt) = await UserIndex.open(worker, '${tmp.path}/bare', library: const IndexOptions());
    expect(rebuilt, isTrue);
    expect(user.documents(), isEmpty);
    await user.close();
    (user, rebuilt) = await UserIndex.open(worker, '${tmp.path}/bare', library: const IndexOptions());
    expect(rebuilt, isFalse);
    await user.close();
    await worker.close();
    tmp.deleteSync(recursive: true);
  });

  test('a replaced document gets a new number: earlier hits are stale (issue #55 item 208)', () async {
    SeforimNative.load(_nativePath());
    final tmp = Directory.systemTemp.createTempSync('se_user_replace_');
    final lib = SeforimIndex.create('${tmp.path}/lib');
    final w = lib.openWriter(heapBytes: 30000000, threads: 1);
    w.add(const LineDocument(lineId: 5, position: 0, bookId: 1, text: 'alpha'));
    w.commit();
    w.close();
    lib.close();
    final worker = await SearchWorker.spawn('${tmp.path}/lib', nativePath: _nativePath());
    final (user, _) = await UserIndex.open(worker, '${tmp.path}/user', create: true, library: const IndexOptions());
    Future<List<int>> omega() async {
      final r = await worker.search(SearchOptions(terms: ftsTerms('omega'), sources: SearchSources.peers));
      final hits = [for (final h in await r.hits(0, 100)) h.lineId];
      await r.close();
      return hits;
    }

    await user.update(put: [
      ('c:/changing.txt', 's1', const [UserDocumentLine('omega one'), UserDocumentLine('omega two')], true),
    ]);
    var before = await omega();
    expect(before, hasLength(2));
    expect(user.lineSources(before).every((s) => s != null), isTrue);
    final seen = {user.documents().single.bookId};
    // the number of this path and stamp, the same in C# (SelfTest.UserIndexes.cs)
    expect(seen.single, userIdBase + 572756305057);
    for (var round = 2; round <= 4; round++) {
      await user.update(put: [
        ('c:/changing.txt', 's$round',
            const [UserDocumentLine('psi one'), UserDocumentLine('omega new'), UserDocumentLine('omega newer')], true),
      ]);
      final stale = user.lineSources(before);
      expect(stale.every((s) => s == null), isTrue, reason: 'round $round: earlier hits are stale');
      expect([for (var i = 0; i < before.length; i++) UserIndex.isStale(before[i], stale[i])].every((x) => x), isTrue);
      expect(await user.lineTexts(before), [null, null]);
      expect(seen.add(user.documents().single.bookId), isTrue, reason: 'round $round: a number never used before');
      final fresh = await omega();
      expect(await user.lineTexts(fresh), ['omega new', 'omega newer']);
      before = fresh;
    }
    // deleted and committed first, put again later: no less stale
    for (var round = 5; round <= 6; round++) {
      await user.update(delete: ['c:/changing.txt']);
      expect(user.documents(), isEmpty);
      await user.update(put: [
        ('c:/changing.txt', 's$round',
            const [UserDocumentLine('psi one'), UserDocumentLine('omega new'), UserDocumentLine('omega newer')], true),
      ]);
      expect(user.lineSources(before), [null, null], reason: 'round $round: hits from before the delete are stale');
      expect(await user.lineTexts(before), [null, null]);
      expect(seen.add(user.documents().single.bookId), isTrue, reason: 'round $round: a number never used before');
      before = await omega();
      expect(before, hasLength(2));
    }
    await user.close();
    await worker.close();
    tmp.deleteSync(recursive: true);
  });

  test('user documents: same-section scopes by the host rule (headings, page changes)', () async {
    SeforimNative.load(_nativePath());
    final tmp = Directory.systemTemp.createTempSync('se_user_scope_');
    SeforimIndex.create('${tmp.path}/lib').close();
    final worker = await SearchWorker.spawn('${tmp.path}/lib', nativePath: _nativePath());
    final (user, _) = await UserIndex.open(worker, '${tmp.path}/user', create: true, library: const IndexOptions());
    await user.update(put: [
      ('c:/a.txt', 's', const [
        UserDocumentLine('<h1>one</h1>'),
        UserDocumentLine('alpha'),
        UserDocumentLine('beta'),
        UserDocumentLine('<h2>two</h2>'),
        UserDocumentLine('gamma'),
      ], true),
      ('c:/b.pdf', 's', const [
        UserDocumentLine('delta', sectionId: 1),
        UserDocumentLine('epsilon', sectionId: 1),
        UserDocumentLine('zeta', sectionId: 2),
      ], true),
    ]);
    Future<int> n(String q) async {
      final r = await worker.search(SearchOptions(terms: ftsTerms(q), sameSection: true));
      final c = r.hitCount;
      await r.close();
      return c;
    }

    expect(await n('alpha beta'), greaterThan(0));
    expect(await n('alpha gamma'), 0);
    expect(await n('delta epsilon'), greaterThan(0));
    expect(await n('epsilon zeta'), 0);
    await user.close();
    await worker.close();
    tmp.deleteSync(recursive: true);
  });

  test('a junk PDF line blocks only the facing side of cross-line phrases (Otzaria)', () async {
    SeforimNative.load(_nativePath());
    final tmp = Directory.systemTemp.createTempSync('se_user_junk_');
    final lib = SeforimIndex.create('${tmp.path}/lib');
    final w = lib.openWriter(heapBytes: 30000000, threads: 1);
    w.add(const LineDocument(lineId: 5, position: 0, bookId: 1, text: 'zeta'));
    w.commit();
    w.close();
    lib.close();
    final worker = await SearchWorker.spawn('${tmp.path}/lib', nativePath: _nativePath());
    final (user, _) = await UserIndex.open(worker, '${tmp.path}/user', create: true, library: const IndexOptions());
    final pdf = UserDocuments.fromPdfPages('c:/j.pdf', 'h', [
      PdfPageText(0, 'one two\nthree alpha\n${'#' * 30}\nbeta four\nfive six'),
    ]);
    await user.update(put: [(pdf.key, pdf.stamp, pdf.lines, true)]);
    Future<int> hits(String q) async {
      final r = await worker.search(SearchOptions(terms: ftsTerms('"$q"'), crossLine: true));
      final c = r.hitCount;
      await r.close();
      return c;
    }

    expect(await hits('two three'), 1); // the line before the junk joins its previous line
    expect(await hits('four five'), 1); // the line after it joins its next line
    expect(await hits('alpha beta'), 0); // nothing continues across the junk
    await user.close();
    await worker.close();
    tmp.deleteSync(recursive: true);
  });
}
