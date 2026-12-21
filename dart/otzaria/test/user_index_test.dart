import 'dart:io';

import 'package:seforim_search/seforim_db.dart' show PdfPageText, UserDocuments;
import 'package:seforim_search/seforim_search.dart';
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
  test('a user index of an older layout: needs-rebuild error, rebuilt empty on open', () async {
    SeforimNative.load(_nativePath());
    final tmp = Directory.systemTemp.createTempSync('se_user_old_');
    final dir = '${tmp.path}/user';
    // the registry wrapper before stage 7, as an old engine stored it
    var u = SeforimIndex.createUser(dir);
    var w = u.openWriter(heapBytes: 30000000, threads: 1);
    // (a raw host payload, no registry section: stored as is)
    w.commit('\u0001se-user-docs:{"host":null,"docs":{"docs":{}}}');
    w.close();
    u.close();
    expect(
        () => SeforimIndex.openUser(dir),
        throwsA(predicate((Object? e) => e != null && isIndexNeedsRebuild(e) &&
            (e as SeforimEngineException).code == SeforimErrorCode.needsRebuild &&
            e.message.startsWith(indexNeedsRebuildPrefix))));
    final (fresh, rebuilt) = SeforimIndex.openUserOrRebuild(dir, const IndexOptions());
    expect(rebuilt, isTrue);
    expect(fresh.documents(), isEmpty);
    expect(fresh.info().numLines, 0);
    // feeding again works, and the next open is a plain one
    w = fresh.openWriter(heapBytes: 30000000, threads: 1);
    w.putDocument('c:/a.txt', 'h1', const [UserDocumentLine('alpha')]);
    w.commit();
    w.close();
    fresh.close();
    final (again, rebuilt2) = SeforimIndex.openUserOrRebuild(dir, const IndexOptions());
    expect(rebuilt2, isFalse);
    expect(again.documents().length, 1);
    again.close();

    // the worker: openUserIndex reports the rebuild
    final lib = SeforimIndex.create('${tmp.path}/lib');
    lib.close();
    u = SeforimIndex.createUser(dir);
    w = u.openWriter(heapBytes: 30000000, threads: 1);
    w.commit('\u0001se-user-docs:{}');
    w.close();
    u.close();
    final worker = await SearchWorker.spawn('${tmp.path}/lib', nativePath: _nativePath());
    expect(await worker.openUserIndex(dir), isTrue);
    expect(await worker.documents(), isEmpty);
    expect(await worker.openUserIndex(dir), isFalse);
    await worker.close();
    tmp.deleteSync(recursive: true);
  });

  test('user index (issue #44): documents, attach, sources, line sources and texts', () {
    SeforimNative.load(_nativePath());
    final tmp = Directory.systemTemp.createTempSync('se_user_');
    final lib = SeforimIndex.create('${tmp.path}/lib');
    var w = lib.openWriter(heapBytes: 30000000, threads: 1);
    w.add(const LineDocument(lineId: 5, position: 0, bookId: 1, text: 'alpha beta'));
    w.commit();
    w.close();

    final user = SeforimIndex.createUser('${tmp.path}/user');
    expect(user.isUserIndex, isTrue);
    final base = SeforimIndex.userIdBase;
    w = user.openWriter(heapBytes: 30000000, threads: 1);
    final bookA =
        w.putDocument('c:/a.pdf', 'h1', const [UserDocumentLine('gamma', locator: 1), UserDocumentLine('alpha', locator: 2)]);
    final bookB = w.putDocument('c:/b.txt', 'h2', const [UserDocumentLine('alpha delta')]);
    expect(bookA, greaterThanOrEqualTo(base));
    w.commit();
    w.close();
    lib.attachUserIndex(user);

    List<int> ids(SearchSources s) {
      final r = lib.search(SearchOptions(terms: ftsTerms('alpha'), sources: s));
      final hits = [for (final h in r.hits(0, 100)) h.lineId];
      r.close();
      return hits;
    }

    final a1 = base + ((bookA - base) << 22) + 1, b0 = base + ((bookB - base) << 22);
    expect(ids(SearchSources.all), [5, a1, b0]);
    expect(ids(SearchSources.library), [5]);
    expect(ids(SearchSources.user), [a1, b0]);
    final src = lib.lineSources([a1, 5]);
    expect(src[0]!.key, 'c:/a.pdf');
    expect(src[0]!.locator, 2);
    expect(src[1], isNull);
    expect(lib.lineTexts([a1, 5]), ['alpha', null]);

    w = user.openWriter(heapBytes: 30000000, threads: 1);
    expect(w.deleteDocuments(['c:/b.txt', 'none']), 1);
    w.commit();
    w.close();
    final docs = lib.documents();
    expect(docs.single.key, 'c:/a.pdf');
    expect(docs.single.stamp, 'h1');
    expect(ids(SearchSources.all), [5, a1]);

    lib.attachUserIndex(null);
    user.close();
    lib.close();
    tmp.deleteSync(recursive: true);
  });

  test('user documents: same-section scopes by the host rule (headings, page changes)', () {
    SeforimNative.load(_nativePath());
    final tmp = Directory.systemTemp.createTempSync('se_user_scope_');
    final user = SeforimIndex.createUser('${tmp.path}/user');
    final base = SeforimIndex.userIdBase;
    final w = user.openWriter(heapBytes: 30000000, threads: 1);
    final book = w.putDocument('c:/a.txt', 's', const [
      UserDocumentLine('<h1>one</h1>'),
      UserDocumentLine('alpha'),
      UserDocumentLine('beta'),
      UserDocumentLine('<h2>two</h2>'),
      UserDocumentLine('gamma'),
    ]);
    final pdf = w.putDocument('c:/b.pdf', 's', const [
      UserDocumentLine('delta', sectionId: 1),
      UserDocumentLine('epsilon', sectionId: 1),
      UserDocumentLine('zeta', sectionId: 2),
    ]);
    w.commit();
    w.close();
    int id(int b, int i) => base + ((b - base) << 22) + i;
    expect([for (var i = 0; i < 5; i++) user.scopeOf(id(book, i))],
        [id(book, 0), id(book, 0), id(book, 0), id(book, 3), id(book, 3)]);
    expect([for (var i = 0; i < 3; i++) user.scopeOf(id(pdf, i))], [id(pdf, 0), id(pdf, 0), id(pdf, 2)]);
    List<int> ids(String q) {
      final r = user.search(SearchOptions(terms: ftsTerms(q), sameSection: true));
      final hits = [for (final h in r.hits(0, 100)) h.lineId];
      r.close();
      return hits;
    }

    expect(ids('alpha beta'), isNotEmpty);
    expect(ids('alpha gamma'), isEmpty);
    expect(ids('delta epsilon'), isNotEmpty);
    expect(ids('epsilon zeta'), isEmpty);
    user.close();
    tmp.deleteSync(recursive: true);
  });

  test('a junk PDF line blocks only the facing side of cross-line phrases (Otzaria)', () {
    SeforimNative.load(_nativePath());
    final tmp = Directory.systemTemp.createTempSync('se_user_junk_');
    final lib = SeforimIndex.create('${tmp.path}/lib');
    var w = lib.openWriter(heapBytes: 30000000, threads: 1);
    w.add(const LineDocument(lineId: 5, position: 0, bookId: 1, text: 'zeta'));
    w.commit();
    w.close();
    final user = SeforimIndex.createUser('${tmp.path}/user');
    w = user.openWriter(heapBytes: 30000000, threads: 1);
    final pdf = UserDocuments.fromPdfPages('c:/j.pdf', 'h', [
      PdfPageText(0, 'one two\nthree alpha\n${'#' * 30}\nbeta four\nfive six'),
    ]);
    w.putDocument(pdf.key, pdf.stamp, pdf.lines);
    w.commit();
    w.close();
    lib.attachUserIndex(user);
    int hits(String q) {
      final r = lib.search(SearchOptions(terms: ftsTerms('"$q"'), crossLine: true));
      final n = r.hitCount;
      r.close();
      return n;
    }

    expect(hits('two three'), 1); // the line before the junk joins its previous line
    expect(hits('four five'), 1); // the line after it joins its next line
    expect(hits('alpha beta'), 0); // nothing continues across the junk
    lib.attachUserIndex(null);
    user.close();
    lib.close();
    tmp.deleteSync(recursive: true);
  });
}
