// The scope key rule of the package's writer (same-section search): the
// shared cases `testdata/scope_keys.json` (the C#, Dart and KitveiHakodesh
// ports give the same keys) run through the real IndexWriter, and the rule
// class alone over fake lookups.
import 'dart:convert';
import 'dart:io';

import 'package:seforim_search/seforim_search.dart';
import 'package:seforim_search/src/scope_keys.dart';
import 'package:test/test.dart';

void main() {
  final file = File('../../../../testdata/scope_keys.json');
  if (!file.existsSync()) {
    throw StateError('the shared scope key cases are missing: ${file.absolute.path} '
        '(run the tests from engine/bindings/dart/seforim_search inside the repository)');
  }
  final cases = ((jsonDecode(file.readAsStringSync()) as Map)['cases'] as List).cast<Map<String, dynamic>>();

  test('the shared cases file holds the cases', () => expect(cases.length, greaterThanOrEqualTo(10)));

  // Every step goes through the package writer and the key the index STORES
  // for each added line is read back: at a commit, and (made searchable by a
  // refresh, nothing committed) before the line would be lost or replaced: a
  // rollback, a writer closed without a commit, the same id added again, the
  // end of the case.
  for (final batch in [false, true]) {
    for (final c in cases) {
      test('writer ${batch ? 'addAll' : 'add'}: ${c['name']}', () {
        final dir = Directory.systemTemp.createTempSync('se_dart_scope_');
        final index = SeforimIndex.create(dir.path, const IndexOptions(positions: false));
        var w = index.openWriter(heapBytes: 50000000, threads: 1);
        final pending = <int, (int, int)>{}; // id -> (expected key, step)
        var checked = 0;
        void check({required bool refresh}) {
          if (pending.isEmpty) return;
          if (refresh) w.refresh();
          pending.forEach((id, e) {
            expect(index.scopeOf(id), e.$1, reason: 'case ${c['name']} step ${e.$2}: the stored key of line $id');
            checked++;
          });
          pending.clear();
        }

        try {
          final steps = (c['steps'] as List).cast<Map<String, dynamic>>();
          for (var n = 0; n < steps.length; n++) {
            final s = steps[n];
            switch (s['op'] as String) {
              case 'add':
                final line = LineDocument(
                    lineId: s['id'] as int,
                    position: s['sort'] as int,
                    bookId: s['group'] as int,
                    text: s['text'] as String,
                    sectionOf: s['anchor'] as int?);
                if (pending.containsKey(line.lineId)) check(refresh: true);
                batch ? w.addAll([line]) : w.add(line);
                pending[line.lineId] = (s['expect'] as int, n);
              case 'delete_group':
                check(refresh: true);
                w.deleteBook(s['group'] as int);
              case 'commit':
                w.commit();
                check(refresh: false);
              case 'rollback':
                check(refresh: true);
                w.rollback();
              case 'reopen_writer':
                check(refresh: true);
                w.close();
                w = index.openWriter(heapBytes: 50000000, threads: 1);
              default:
                fail('case ${c['name']}: unknown op ${s['op']}');
            }
          }
          check(refresh: true);
          expect(checked, steps.where((s) => s['op'] == 'add').length);
        } finally {
          w.close();
          index.close();
          _remove(dir);
        }
      });
    }
  }

  test('one addAll batch over several books gives the keys of line by line adds', () {
    final dir = Directory.systemTemp.createTempSync('se_dart_scope_batch_');
    final index = SeforimIndex.create(dir.path);
    final w = index.openWriter(heapBytes: 50000000, threads: 1);
    try {
      w.addAll(const [
        LineDocument(lineId: 1, position: 0, bookId: 1, text: 'intro'),
        LineDocument(lineId: 2, position: 1, bookId: 1, text: '<h1>a</h1>'),
        LineDocument(lineId: 3, position: 2, bookId: 1, text: 'body'),
        LineDocument(lineId: 90, position: 3, bookId: 9, text: 'note', sectionOf: 3),
        LineDocument(lineId: 4, position: 4, bookId: 2, text: 'other book'),
        LineDocument(lineId: 5, position: 5, bookId: 2, text: 'given', scopeKey: 77),
        LineDocument(lineId: 6, position: 6, bookId: 2, text: 'after given'),
      ]);
      w.commit();
      expect([for (final id in [1, 2, 3, 90, 4, 5, 6]) index.scopeOf(id)], [1, 2, 2, 2, 4, 77, 77]);
      expect(index.scopeOf(1234), isNull);
      expect(index.scopeBefore(2, 6), 77);
      expect(index.scopeBefore(1, 0), isNull);
      // a refused line leaves the rule as it was; a batch keeps the lines before the refused one
      expect(() => w.add(const LineDocument(lineId: -1, position: 7, bookId: 2, text: '<h1>bad</h1>')),
          throwsA(isA<SeforimEngineException>()));
      expect(
          () => w.addAll(const [
                LineDocument(lineId: 7, position: 7, bookId: 2, text: 'kept'),
                LineDocument(lineId: -1, position: 8, bookId: 2, text: '<h1>bad</h1>'),
                LineDocument(lineId: 8, position: 9, bookId: 3, text: 'not reached'),
              ]),
          throwsA(isA<SeforimEngineException>()));
      w.add(const LineDocument(lineId: 9, position: 8, bookId: 2, text: 'after'));
      w.commit();
      expect([index.scopeOf(7), index.scopeOf(9), index.scopeOf(8)], [77, 77, null]);
    } finally {
      w.close();
      index.close();
      _remove(dir);
    }
  });

  group('ScopeKeyRule (no native code)', () {
    late Map<int, int> committed; // id -> key
    late Map<(int, int), int> before; // (group, sort) -> key
    late List<String> asked;
    ScopeKeyRule rule() => ScopeKeyRule(committedScopeOf: (id) {
          asked.add('of $id');
          return committed[id];
        }, committedScopeBefore: (g, s) {
          asked.add('before $g $s');
          return before[(g, s)];
        });
    setUp(() {
      committed = {};
      before = {};
      asked = [];
    });

    test('headings open scopes, plain lines continue, exact prefix only', () {
      final r = rule();
      expect(r.next(10, 1, 0, 'intro'), 10);
      expect(r.next(11, 1, 1, 'more'), 10);
      expect(r.next(12, 1, 2, '<h1>a</h1>'), 12);
      expect(r.next(13, 1, 3, 'body'), 12);
      expect(r.next(14, 1, 4, ' <h1>space</h1>'), 12);
      expect(r.next(15, 1, 5, '<H1>upper</H1>'), 12);
      expect(r.next(16, 1, 6, ''), 12);
      expect(r.next(17, 1, 7, '<h'), 17);
      expect(r.next(18, 2, 8, 'new group'), 18);
      // only the writer's first line asks the committed index
      expect(asked, ['before 1 0']);
    });

    test('an anchor: current group, the group before it, the commit, else itself', () {
      committed = {500: 400};
      final r = rule();
      expect(r.next(1, 1, 0, '<h1>a</h1>'), 1);
      expect(r.next(2, 1, 1, 'body'), 1);
      expect(r.next(100, 9, 2, 'note', anchor: 2), 1); // previous group
      expect(r.next(101, 9, 3, 'note', anchor: 100), 1); // current group
      expect(r.next(102, 9, 4, 'note', anchor: 500), 400); // committed
      expect(r.next(103, 9, 5, 'note', anchor: 600), 103); // unknown
      // the first line of the notes group is the running scope of its plain lines
      expect(r.next(104, 9, 6, 'plain'), 100);
      expect(asked, ['of 500', 'of 600']);
    });

    test('the first line of a writer resumes its group from the commit', () {
      before = {(1, 5): 3};
      var r = rule();
      expect(r.next(6, 1, 5, 'body'), 3);
      expect(r.next(7, 1, 6, 'body'), 3);
      expect(r.next(20, 2, 7, 'body'), 20); // not the first line: no lookup
      expect(asked, ['before 1 5']);
      // a deleted group does not resume
      r = rule()..groupDeleted(1);
      expect(r.next(6, 1, 5, 'body'), 6);
      // a rollback forgets the deletion and the lines
      r.reset();
      expect(r.next(6, 1, 5, 'body'), 3);
    });

    test('lines the engine refused are taken back', () {
      final r = rule();
      expect(r.next(1, 1, 0, '<h1>a</h1>'), 1);
      expect(r.next(2, 1, 1, 'body'), 1);
      // one refused line
      r.begin();
      expect(r.next(-1, 1, 2, '<h1>bad</h1>'), -1);
      r.undoFrom(0);
      expect(r.next(3, 1, 2, 'body'), 1);
      // a batch refused from its third line on: a line, a new group, the refused ones
      r.begin();
      expect(r.next(4, 1, 3, '<h1>b</h1>'), 4);
      expect(r.next(100, 9, 4, 'note', anchor: 2), 1);
      expect(r.next(101, 9, 5, 'note', anchor: 4), 4);
      expect(r.next(50, 5, 6, 'third group'), 50);
      r.undoFrom(2);
      expect(r.next(102, 9, 5, 'note', anchor: 4), 4); // the book's lines are still known
      expect(r.next(103, 9, 6, 'plain'), 100);
      // a whole batch taken back, a new group included
      r.begin();
      expect(r.next(60, 6, 7, 'x'), 60);
      r.undoFrom(0);
      expect(r.next(104, 9, 7, 'note', anchor: 3), 1);
      expect(asked, isEmpty);
    });

    test('a given key is taken as is and continues like a computed one', () {
      final r = rule();
      expect(r.next(1, 1, 0, '<h1>a</h1>', given: 42), 42);
      expect(r.next(2, 1, 1, 'body'), 42);
      expect(r.next(100, 9, 2, 'note', anchor: 2), 42);
      expect(r.next(101, 9, 3, 'note', anchor: 2, given: 7), 7);
      expect(r.next(102, 9, 4, 'note', anchor: 101), 7);
      expect(asked, isEmpty);
    });
  });
}

// The temp index: files of segments cut by `refresh` and never committed may
// still be going away when the writer has just closed, so one retry and no
// failure over a leftover temp folder.
void _remove(Directory dir) {
  for (var i = 0; i < 2; i++) {
    try {
      dir.deleteSync(recursive: true);
      return;
    } on FileSystemException {
      sleep(const Duration(milliseconds: 100));
    }
  }
}
