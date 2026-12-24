// Issue #29: the per-book index update, Otzaria's rule (book.contentHash).
import 'dart:convert';

import 'otzaria_search.dart';

import 'note_ids.dart';
import 'data_source.dart';
import 'index_builder.dart' show SkippedLine, bookLineDocuments, feedsBook, indexBookOrder, lenientBookReads, oneDatabaseReads, reportUnreadable;

/// [updateChangedBooks] stopped by its `cancelled` callback (the books not
/// committed yet are redone by the next call).
class BookUpdateCancelled implements Exception {
  const BookUpdateCancelled();
  @override
  String toString() => 'per-book update cancelled';
}

/// What [updateChangedBooks] did.
class BookUpdateReport {
  /// False: a per-book update cannot serve this change (no built index, the
  /// DB has no `book.contentHash`, or an index without the per-book record):
  /// rebuild.
  bool applicable = true;
  String reason = '';
  int changed = 0, added = 0, removed = 0, linesWritten = 0;

  /// A line count changed or a book was added / removed: the background
  /// merge is a repack in the catalog order (positions renumbered).
  bool repack = false;
  bool mergeStarted = false;

  /// Lines that could not be decoded or laid out: written empty.
  final skipped = <SkippedLine>[];

  @override
  String toString() => !applicable
      ? 'per-book update not applicable: $reason'
      : '$changed changed, $added added, $removed removed books; $linesWritten lines written; '
          'background ${repack ? 'repack' : 'merge'} ${mergeStarted ? 'started' : 'not needed'}'
          '${skipped.isEmpty ? '' : '; ${skipped.length} lines skipped'}';
}

/// The index payload of the demo: `{"lines":N,"db":fingerprint,"notes":0|1}`
/// and, when the DB has content hashes, `"books":{"id":[hash,lines,notes]}` and
/// `"order"` from the build, plus `"pending":[ids]` while a per-book update runs
/// (issue #29).
class _Payload {
  _Payload(this.json);
  final Map<String, dynamic> json;

  static _Payload? parse(String? s) {
    if (s == null || s.isEmpty) return null;
    try {
      final j = jsonDecode(s);
      return j is Map<String, dynamic> && j.containsKey('lines') ? _Payload(j) : null;
    } catch (_) {
      return null;
    }
  }

  Map<int, List<int>>? get books => (json['books'] as Map<String, dynamic>?)
      ?.map((k, v) => MapEntry(int.parse(k), [for (final x in v as List) (x as num).toInt()]));
  set books(Map<int, List<int>>? b) => json['books'] = b?.map((k, v) => MapEntry('$k', v));
  List<int> get pending => [for (final x in (json['pending'] as List?) ?? const []) (x as num).toInt()];
  set pending(List<int> p) => p.isEmpty ? json.remove('pending') : json['pending'] = p;

  @override
  String toString() => jsonEncode(json);
}

/// The per-book record of an index payload (`"books"`): each book's content
/// hash, line count and notes-book line count (0 with lines of parts).
Map<String, List<int>> bookRecord(Map<int, int> hashes, Map<int, int> counts, bool textParts) => {
      for (final e in hashes.entries)
        '${e.key}': [e.value, counts[e.key] ?? 0, textParts ? 0 : counts[notesBookId(e.key)] ?? 0]
    };

/// A stamp of the book order the positions follow (FNV-1a, 32 bit), as the
/// payload's `"order"` records it.
String bookOrderStamp(List<int> order) => _orderStamp(order);

/// Whether [updateChangedBooks] would have anything to do on [index]: a book
/// whose content hash changed, was added or removed, an unfinished update or
/// background merge, no per-book record yet, or positions in another book
/// order than the host's ([bookOrder], [indexBookOrder]: an index built
/// before it was given, or a catalog order changed with no content change).
/// False also when the database has no content hashes and is the one the
/// index was built from. Reads only the payload, `book.contentHash` and the
/// catalog order: no writer, no update lock (so a current index is never
/// held up by another program's lock).
bool bookUpdateNeeded(SeforimIndex index, SeforimDataSource db, {List<int>? bookOrder}) {
  final payload = _Payload.parse(index.info().payload);
  if (payload == null) return true;
  if (index.backgroundMergePending) return true;
  final hashes = db.bookContentHashes();
  if (hashes == null) return payload.json['db'] != db.fingerprint();
  final recorded = payload.books;
  if (recorded == null || payload.pending.isNotEmpty || recorded.length != hashes.length) return true;
  for (final e in hashes.entries) {
    if (recorded[e.key]?[0] != e.value) return true;
  }
  return payload.json['order'] != _orderStamp(_fedOrder(db, bookOrder, index.info().textParts));
}

/// The books that feed lines, in the host's order ([indexBookOrder]): the
/// order the positions follow and the payload's `"order"` stamps.
List<int> _fedOrder(SeforimDataSource db, List<int>? bookOrder, bool textParts) =>
    [for (final b in indexBookOrder(db, bookOrder)) if (feedsBook(b, textParts)) b];

/// A stamp of the catalog book order the positions follow (FNV-1a, 32 bit).
String _orderStamp(List<int> order) {
  var h = 0x811c9dc5;
  for (final id in order) {
    h = ((h ^ (id & 0xffffffff) ^ (id >> 32)) * 0x01000193) & 0xffffffff;
  }
  return h.toRadixString(16);
}

/// The per-book update (issue #29, Otzaria's rule): compares each book's
/// `book.contentHash` with the hashes the index recorded in its payload, then
/// for every changed, new or removed book deletes all its lines (and its
/// virtual notes book's, issue #13) and adds its current lines; then starts
/// the engine's background full merge. Run it on app start and whenever the
/// DB file changes.
///
/// Positions: a written book's lines get their positions in the CURRENT
/// catalog numbering. When no line count changed and no book was added or
/// removed, that equals the index's numbering: a plain merge keeps every
/// position. Otherwise the books after the change moved: the merge is a
/// REPACK in the current catalog order (the engine renumbers every line
/// densely, = a fresh build), recorded with the engine BEFORE the first write
/// so a crash mid-update still repacks.
///
/// Crash safety: the books to write are recorded in the payload (`pending`)
/// first; each commit holds whole books only, with their new hashes; the
/// next call redoes what is left. Counts stay "exact" meanwhile (Otzaria's
/// behaviour, no stale flag).
///
/// [bookOrder]: the host's own book order ([indexBookOrder]): the written
/// books' positions and a repack follow it, so the host needs no re-sort
/// after an update. Null: seforim.db's catalog order. [threads] /
/// [lowPriority]: the update writer's resources (2 threads, normal priority
/// by default; an app's economy mode: 1, true). A line that cannot be
/// decoded or laid out is written empty and listed in
/// [BookUpdateReport.skipped]. An error of [db] itself (its reads throw: the
/// file is gone, or was replaced by another database, [oneDatabaseReads]) is
/// passed on: the books not committed yet, the failed one included, stay
/// pending and the next call redoes them.
BookUpdateReport updateChangedBooks(SeforimIndex index, SeforimDataSource db,
    {void Function(String)? log,
    int linesPerCommit = 20000,
    bool Function()? cancelled,
    List<int>? bookOrder,
    int threads = 2,
    bool lowPriority = false}) {
  try {
    oneDatabaseReads(db, true, () {
      if (cancelled?.call() ?? false) throw const BookUpdateCancelled();
    });
    return _updateBooks(index, db, log, linesPerCommit, cancelled, bookOrder, threads, lowPriority);
  } finally {
    oneDatabaseReads(db, false);
  }
}

BookUpdateReport _updateBooks(SeforimIndex index, SeforimDataSource db, void Function(String)? log, int linesPerCommit,
    bool Function()? cancelled, List<int>? bookOrder, int threads, bool lowPriority) {
  final report = BookUpdateReport();
  BookUpdateReport notApplicable(String why) => report
    ..applicable = false
    ..reason = why;

  final payload = _Payload.parse(index.info().payload);
  if (payload == null) return notApplicable('no built index');
  final hashes = db.bookContentHashes();
  if (hashes == null) return notApplicable('the database has no book.contentHash');
  final fingerprint = db.fingerprint();
  final dbChanged = payload.json['db'] != fingerprint;
  // lines of parts (IndexOptions.textParts): a line's notes are its parts,
  // so notes books feed no lines and take no positions
  final info = index.info();
  final textParts = info.textParts;
  // built with the removed appended footnote layout: only a rebuild fits it
  if (info.oldNoteLayout) return notApplicable('index built with the old appended footnote layout: rebuild it');
  final order = _fedOrder(db, bookOrder, textParts);
  final counts = db.bookLineCounts();
  final first = <int, int>{}; // engine positions, from 0
  var next = 0;
  for (final b in order) {
    first[b] = next;
    next += counts[b] ?? 0;
  }
  final current = {
    for (final e in hashes.entries)
      e.key: [e.value, counts[e.key] ?? 0, textParts ? 0 : counts[notesBookId(e.key)] ?? 0]
  };

  final recorded = payload.books;
  if (recorded == null) {
    // a full build records its books when the DB has book.contentHash
    // (index_builder); without the record nothing tells which books changed
    return notApplicable('the index has no per-book record: rebuild it');
  }

  final todo = {...payload.pending};
  for (final e in current.entries) {
    final was = recorded[e.key];
    if (was == null || was[0] != e.value[0]) todo.add(e.key);
  }
  for (final b in recorded.keys) {
    if (!current.containsKey(b)) todo.add(b);
  }
  final orderStamp = _orderStamp(order);
  if (todo.isEmpty) {
    // the positions follow another book order (built before the host gave
    // one, or the catalog order changed with no content change): a repack
    // into the host's order, recorded with the engine first (a crash resumes
    // it), the payload stamped with the order it brings
    final reorder = payload.json['order'] != orderStamp;
    if (reorder) {
      report.repack = true;
      index.recordBackgroundMerge(order);
      payload.json['order'] = orderStamp;
      log?.call('per-book update: the book order changed: repack');
    }
    if (dbChanged || reorder) {
      payload.json['db'] = fingerprint;
      final w = index.openWriter(heapBytes: 30000000, threads: 1);
      try {
        w.commit('$payload');
      } finally {
        w.close();
      }
    }
    // the repack, or a recorded one the engine has not finished, resumes
    report.mergeStarted = index.startBackgroundMerge(reorder ? order : null);
    return report;
  }
  for (final b in todo) {
    final now = current[b], was = recorded[b];
    if (now != null && was != null) {
      report.changed++;
    } else if (now != null) {
      report.added++;
    } else {
      report.removed++;
    }
    if (now == null || was == null || now[1] != was[1] || now[2] != was[2]) report.repack = true;
  }
  // the books' order changed since the index's numbering: the written
  // books' new positions would overlap the others' old ones, so repack
  if (payload.json['order'] != orderStamp) report.repack = true;
  final rank = {for (var i = 0; i < order.length; i++) order[i]: i};
  final books = todo.toList()..sort((a, b) => (rank[a] ?? -1).compareTo(rank[b] ?? -1));
  log?.call('per-book update: ${report.changed} changed, ${report.added} added, ${report.removed} removed'
      '${report.repack ? ' (line counts changed: repack after)' : ''}');

  final repackOrder = report.repack ? order : null;
  final w = index.openWriter(heapBytes: 32000000 * (threads < 1 ? 1 : threads), threads: threads < 1 ? 1 : threads, lowPriority: lowPriority);
  lenientBookReads(db, true);
  try {
    if (repackOrder != null) index.recordBackgroundMerge(repackOrder);
    payload.pending = books;
    w.commit('$payload');
    final remaining = [...books];
    var sinceCommit = 0, done = 0;
    for (final book in books) {
      if (cancelled?.call() ?? false) throw const BookUpdateCancelled();
      w.deleteBook(book);
      w.deleteBook(notesBookId(book));
      final stamp = current[book];
      if (stamp != null) {
        for (final id in [book, notesBookId(book)]) {
          final start = first[id];
          if (start == null) continue;
          final batch = <LineDocument>[];
          for (final doc in bookLineDocuments(db, id, start, textParts: textParts, onSkip: report.skipped.add)) {
            batch.add(doc);
            if (batch.length == 1000) {
              w.addAll(batch);
              batch.clear();
            }
            sinceCommit++;
            report.linesWritten++;
          }
          if (batch.isNotEmpty) w.addAll(batch);
          reportUnreadable(db, id, report.skipped.add);
        }
        recorded[book] = stamp;
      } else {
        recorded.remove(book);
      }
      remaining.remove(book);
      done++;
      // whole books only per commit, with their new hashes
      if (sinceCommit >= linesPerCommit || remaining.isEmpty) {
        payload.books = recorded;
        payload.pending = remaining;
        if (remaining.isEmpty) {
          payload.json['db'] = fingerprint;
          payload.json['lines'] = next;
          if (report.repack) payload.json['order'] = orderStamp;
        }
        w.commit('$payload');
        sinceCommit = 0;
        log?.call('  $done / ${books.length} books, ${report.linesWritten} lines');
      }
    }
  } finally {
    lenientBookReads(db, false);
    w.close(); // discards an uncommitted book (the next call redoes it)
  }
  // the engine picks up a recorded repack's order
  report.mergeStarted = index.startBackgroundMerge(repackOrder);
  return report;
}
