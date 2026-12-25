// First-run index build and per-book update from seforim.db, for hosts
// (Otzaria, demos): the same steps as the demo's `build` command, with a
// progress stream and cancellation, run on a background isolate.
import 'dart:async';
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:isolate';

import 'package:ffi/ffi.dart';

import 'otzaria_search.dart';
import 'book_updates.dart';
import 'note_ids.dart';
import 'note_layout.dart';
import 'data_source.dart';
import 'composite_source.dart' show CompositeSeforimDataSource;
import 'seforim_sql_db.dart' show SeforimDbReplacedException, SeforimSqlDb;

/// Lines per commit of [buildIndexFromDb]: the disjoint full build merges 4
/// adjacent segments as it goes after each commit (buildexp run 46266702608).
const fullBuildLinesPerCommit = 1000000;

/// The stage of an index build.
enum IndexBuildStage { indexing, merging, fmSidecar, updating, done }

/// One progress report of [SeforimIndexBuilder]: [done] of [total] lines
/// while indexing (total = every line + note of the DB); 0 / 0 in the
/// stages that are one native call.
final class IndexBuildProgress {
  const IndexBuildProgress(this.stage, this.done, this.total, {this.elapsedMs = 0, this.message});
  final IndexBuildStage stage;
  final int done, total, elapsedMs;
  final String? message;
  double? get fraction => total > 0 ? done / total : null;
  @override
  String toString() => '${stage.name} $done/$total ${elapsedMs}ms${message == null ? '' : ' $message'}';
}

/// One line an index build or per-book update could not decode or lay out:
/// it is indexed empty (its id and position kept) and the build goes on. A
/// source that fails (its reads throw) is never one of these: the error ends
/// the build or update.
final class SkippedLine {
  const SkippedLine(this.bookId, this.lineId, this.error);
  final int bookId;
  final int lineId;
  final String error;
  @override
  String toString() => 'book $bookId line $lineId: $error';
}

/// [db]'s books in the order an index build feeds them (and a per-book
/// update numbers and repacks them): [bookOrder], the host's own order (book
/// ids, first first), when given - each notes book right after its book,
/// books it leaves out after the listed ones in catalog order, ids not in
/// the database ignored - else the catalog order.
List<int> indexBookOrder(SeforimDataSource db, List<int>? bookOrder) {
  final catalog = db.catalogBookOrder();
  if (bookOrder == null) return catalog;
  final rank = <int, int>{};
  for (var i = 0; i < bookOrder.length; i++) {
    rank.putIfAbsent(bookOrder[i], () => i);
  }
  final at = <int, int>{};
  for (var i = 0; i < catalog.length; i++) {
    at.putIfAbsent(catalog[i], () => i);
  }
  int key(int b) {
    final src = sourceBookOf(b) ?? b;
    return rank[b] ?? rank[src] ?? bookOrder.length + (at[src] ?? at[b]!);
  }

  final keys = {for (final b in catalog) b: key(b)};
  return [...catalog]
    ..sort((a, b) {
      final c = keys[a]!.compareTo(keys[b]!);
      return c != 0 ? c : (isVirtualId(a) ? 1 : 0).compareTo(isVirtualId(b) ? 1 : 0);
    });
}

/// Whether an index build feeds book [bookId]'s own lines: with [textParts]
/// a virtual notes book feeds none (its notes are its source lines' parts).
bool feedsBook(int bookId, bool textParts) => !(textParts && isVirtualId(bookId));

/// The bytes a fed line counts toward a batch's budget (its text and parts,
/// UTF-16, plus the row).
int lineDocumentBytes(LineDocument d) {
  var n = 2 * d.text.length + 64;
  for (final p in d.parts ?? const <String>[]) {
    n += 2 * p.length + 2;
  }
  return n;
}

/// The documents an index build feeds for book [bookId] (a full build, a
/// per-book update, the demo's build): its lines in reading order with
/// positions from [position]; a notes line takes its anchor line's section
/// (Otzaria indexes a note inside its line) and stands alone (no cross-line
/// phrase); a heading line interrupts the text.
///
/// [textParts] (an index built with [IndexOptions.textParts]): the line and
/// its footnotes are one document, every line laid out as Otzaria 7.6.2
/// indexes it ([otzariaNoteParts]: its footnote markers and bodies out of the
/// line, one part per run of adjacent ones), its notes' `line_note` rows read
/// per chunk of 1000 lines ([LineNotesSource.lineNoteRows], synchronous on the
/// build isolate); the notes are not fed as notes-book lines ([feedsBook]).
///
/// [onSkip] (a build or update passes it): a line whose layout fails is fed
/// as an empty line (its id and position kept, no words) and reported. Null:
/// that error is thrown. An error of the source itself is always thrown: a
/// book it could not finish is never taken as fed.
Iterable<LineDocument> bookLineDocuments(SeforimDataSource db, int bookId, int position,
    {bool textParts = false, void Function(SkippedLine)? onSkip}) sync* {
  if (!feedsBook(bookId, textParts)) return;
  if (textParts && !isVirtualId(bookId)) {
    LineNotesSource? notes;
    if (db.hasNotes) {
      if (db is! LineNotesSource) {
        throw StateError('lines of parts: the source holds footnotes but does not read them per line '
            '(LineNotesSource)');
      }
      notes = db as LineNotesSource;
    }
    final chunk = <DbLine>[];
    Iterable<LineDocument> flush() sync* {
      if (chunk.isEmpty) return;
      final read = notes?.lineNoteRows([for (final l in chunk) l.id]);
      if (read is Future) throw StateError('lines of parts: the build needs a synchronous lineNoteRows');
      final rows = read;
      for (final line in chunk) {
        String text;
        List<String>? parts;
        try {
          (text, parts) = otzariaNoteParts(line.text, rows?[line.id]);
        } catch (e) {
          if (onSkip == null) rethrow;
          onSkip(SkippedLine(bookId, line.id, 'line could not be laid out, indexed empty: $e'));
          (text, parts) = ('', null);
        }
        yield LineDocument(
            lineId: line.id,
            position: position++,
            bookId: line.bookId,
            text: text,
            parts: parts,
            noCross: line.text.startsWith('<h'));
      }
      chunk.clear();
    }

    for (final line in db.bookLines(bookId)) {
      chunk.add(line);
      if (chunk.length == 1000) yield* flush();
    }
    yield* flush();
    return;
  }
  for (final line in db.bookLines(bookId)) {
    yield LineDocument(
        lineId: line.id,
        position: position++,
        bookId: line.bookId,
        text: line.text,
        sectionOf: noteSourceOf(line.id)?.sourceLineId,
        noCross: line.text.startsWith('<h') || isVirtualId(line.id));
  }
}

/// An index build's reads of [db] ([SeforimSqlDb.lenientBookLines], each
/// part of a composite source): an unreadable row reads as an empty line.
void lenientBookReads(SeforimDataSource db, bool on) {
  if (db is SeforimSqlDb) db.lenientBookLines = on;
  if (db is CompositeSeforimDataSource) db.lenientBookLines = on;
}

/// While an index is built or updated from [db]: a read after its file was
/// replaced by another database throws ([SeforimSqlDb.oneDatabase], each part of
/// a composite source). [checkCancelled] throws when it was cancelled.
void oneDatabaseReads(SeforimDataSource db, bool on, [void Function()? checkCancelled]) {
  if (db is SeforimSqlDb) db.oneDatabase(on, checkCancelled);
  if (db is CompositeSeforimDataSource) db.oneDatabase(on, checkCancelled);
}

/// The rows [db] read as empty since the last call ([lenientBookReads]),
/// each reported to [onSkip] under [bookId].
void reportUnreadable(SeforimDataSource db, int bookId, void Function(SkippedLine) onSkip) {
  Set<int> ids = const {};
  if (db is SeforimSqlDb) {
    ids = {...db.unreadableLineIds};
    db.clearUnreadable();
  } else if (db is CompositeSeforimDataSource) {
    ids = db.unreadableLineIds;
    db.clearUnreadable();
  }
  for (final id in ids) {
    onSkip(SkippedLine(bookId, id, 'row could not be decoded, its text is left out'));
  }
}

/// Thrown by [buildIndexFromDb] when its `cancelled` callback returns true or its `cancel` token was cancelled.
class IndexBuildCancelled implements Exception {
  const IndexBuildCancelled();
  @override
  String toString() => 'index build cancelled';
}

/// Builds a fresh index at [dir] from [db] in catalog order (or the host's
/// [bookOrder], [indexBookOrder]): every line (and
/// every footnote as its virtual notes book, issue #13; with
/// [IndexOptions.textParts], each line with its footnotes as its parts
/// instead, [bookLineDocuments]) with its section and no-cross flag, then
/// one merged segment and the FM-index sidecar. The
/// payload records the DB fingerprint, line count, each book's content hash
/// and the book order (what [updateChangedBooks] and
/// [SeforimIndexBuilder.needsBuild] read), all as of the build's START: a
/// database changed while it ran is seen by the next update.
/// Synchronous: call it on a background isolate (or use [SeforimIndexBuilder]).
/// The whole build holds [dir]'s update lock ([takeUpdateLockWaiting]: it
/// waits while another program updates the folder).
///
/// Resume: the build commits whole books, each commit recording how far it
/// got (no `lines` yet: the index still reads as not built). A cancelled build
/// keeps those commits, and so does a killed one; the next build of the same
/// database, options and book order goes on after the last committed book. A
/// build that failed otherwise (also when the source's reads threw: seforim.db
/// is gone, or was replaced by another database, [oneDatabaseReads]) throws the
/// error and empties the folder again with the engine's create
/// (left as is while another program has the index open: it then reads as
/// not built).
///
/// [cancelled] is asked while the lines are fed; [cancel] stops the final
/// merge and the sidecar build, native calls during which no callback runs.
/// By then every line is committed and the index reads as built, so a cancel
/// there ([IndexBuildCancelled] too) keeps it: it is searchable at once, and
/// the next [SeforimIndex.open] merges it and rebuilds the sidecar in the
/// background.
///
/// [threads] / [lowPriority]: the writer's resources ([SeforimIndex.openWriter];
/// an app's economy mode: 1 thread, low priority). Default: the engine's full
/// build writer (one thread, normal priority, merging as it goes).
/// [onSkip]: each line that could not be decoded or laid out ([SkippedLine]);
/// such a line is indexed empty and the build goes on (also reported as a
/// progress message when [onProgress] is set). [linesPerCommit]: the lines
/// between the build's resumable commits (whole books).
void buildIndexFromDb(SeforimDataSource db, String dir,
    {IndexOptions options = const IndexOptions(),
    void Function(IndexBuildProgress)? onProgress,
    bool Function()? cancelled,
    SearchCancelToken? cancel,
    int maxBooks = 0,
    List<int>? bookOrder,
    int threads = 0,
    bool lowPriority = false,
    void Function(SkippedLine)? onSkip,
    int linesPerCommit = fullBuildLinesPerCommit}) {
  db.checkNoteIds();
  final sw = Stopwatch()..start();
  void report(IndexBuildStage s, int done, int total, [String? message]) =>
      onProgress?.call(IndexBuildProgress(s, done, total, elapsedMs: sw.elapsedMilliseconds, message: message));
  var skipped = 0;
  void skip(SkippedLine l) {
    skipped++;
    onSkip?.call(l);
    // the first ones as progress messages; the count in the last report
    if (skipped <= 100) {
      onProgress?.call(IndexBuildProgress(IndexBuildStage.indexing, 0, 0,
          elapsedMs: sw.elapsedMilliseconds, message: 'skipped: $l'));
    }
  }

  // Another program (Kitvei HaKodesh) may use the same folder: the whole build
  // holds the folder's update lock, waiting while the other program updates it.
  final lock = takeUpdateLockWaiting(dir, cancelled: cancelled, onWait: onProgress);
  try {
    oneDatabaseReads(db, true, () {
      if (cancelled?.call() ?? false) throw const IndexBuildCancelled();
    });
    _buildLocked(db, dir, options, report, onProgress != null, cancelled, cancel, maxBooks, bookOrder, threads, lowPriority,
        skip, () => skipped, linesPerCommit);
  } finally {
    oneDatabaseReads(db, false);
    lock.release();
  }
}

/// The resume record of an unfinished build: what it was built from and
/// how far it got (books fed, next position). Keys never hold `lines`.
Map<String, Object?> _resumeKey(String fingerprint, String orderStamp, bool notes, IndexOptions options, int books) => {
      'db': fingerprint,
      'order': orderStamp,
      'notes': notes ? 1 : 0,
      'parts': options.textParts,
      'books_total': books,
    };

/// The index an unfinished build of the same [key] left in [dir], opened
/// (no merges of its own), with the books it fed and its next position; null
/// when there is none to resume.
(SeforimIndex, int, int)? _resumePoint(String dir, IndexOptions options, Map<String, Object?> key) {
  try {
    if (!SeforimIndex.exists(dir)) return null;
  } catch (_) {
    return null;
  }
  SeforimIndex? index;
  try {
    index = SeforimIndex.open(dir, noMerge: true);
    final info = index.info();
    final p = info.payload;
    if (p != null && info.positions == options.positions && info.keepMarks == options.keepMarks &&
        info.textParts == options.textParts) {
      final j = jsonDecode(p);
      final r = j is Map ? j['resume'] : null;
      if (r is Map && key.entries.every((e) => r[e.key] == e.value)) {
        final books = (r['books'] as num).toInt(), position = (r['position'] as num).toInt();
        if (books > 0 && books <= (key['books_total'] as int)) return (index, books, position);
      }
    }
  } catch (_) {}
  index?.close();
  return null;
}

void _buildLocked(
    SeforimDataSource db,
    String dir,
    IndexOptions options,
    void Function(IndexBuildStage, int, int, [String?]) report,
    bool countTotal,
    bool Function()? cancelled,
    SearchCancelToken? cancel,
    int maxBooks,
    List<int>? bookOrder,
    int threads,
    bool lowPriority,
    void Function(SkippedLine) skip,
    int Function() skippedCount,
    int linesPerCommit) {
  // the database as of the build's start: a change made while it runs is
  // not stamped as built (the next update sees it)
  final fingerprint = db.fingerprint();
  final hashes = maxBooks > 0 ? null : db.bookContentHashes();
  // each book's lines: as fed, once it is (the numbering the index has)
  final counts = hashes == null ? null : Map.of(db.bookLineCounts());
  final ordered = indexBookOrder(db, bookOrder);
  final books = maxBooks > 0 ? ordered.take(maxBooks).toList() : ordered;
  final stamp = bookOrderStamp([for (final b in ordered) if (feedsBook(b, options.textParts)) b]);
  final key = _resumeKey(fingerprint, stamp, db.hasNotes, options, books.length);
  var total = 0;
  if (countTotal) {
    for (final b in books) {
      if (!feedsBook(b, options.textParts)) continue;
      total += db.bookLineCount(b);
    }
  }
  var firstBook = 0, position = 0;
  final SeforimIndex index;
  final resume = _resumePoint(dir, options, key);
  if (resume != null) {
    (index, firstBook, position) = resume;
  } else {
    // The engine's create empties the folder (or, while the index is open in
    // another program, replaces it in place at the first commit): never a
    // folder delete under a program that has it open.
    index = SeforimIndex.create(dir, options);
  }
  try {
    // The engine's full-build writer (auto mode): one indexing thread over this
    // catalog-ordered feed, so its segments are disjoint and merged as it goes
    // after each commit (4 adjacent at a time). Normal priority: the OS
    // background mode starved the build on Windows (buildprof run 46244427221).
    // A host's own resources (economy mode) take the fixed writer instead.
    final w = threads > 0 || lowPriority ? index.openWriter(threads: threads, lowPriority: lowPriority) : index.openWriter();
    var sinceCommit = 0;
    final batch = <LineDocument>[];
    var batchBytes = 0;
    void flush() {
      if (batch.isEmpty) return;
      w.addAll(batch);
      batch.clear();
      batchBytes = 0;
    }

    try {
      // The scan reads every line once: no big SQLite page cache or mmap for it
      // (memexp run 46315698852: lower build peak, same time).
      _leanScan(db, true);
      lenientBookReads(db, true);
      report(IndexBuildStage.indexing, position, total);
      for (var k = firstBook; k < books.length; k++) {
        final bookId = books[k];
        if (cancelled?.call() ?? false) throw const IndexBuildCancelled();
        final start = position;
        for (final doc in bookLineDocuments(db, bookId, position, textParts: options.textParts, onSkip: skip)) {
          batch.add(doc);
          position++;
          sinceCommit++;
          batchBytes += lineDocumentBytes(doc);
          if (batch.length == 1000 || batchBytes >= 16000000) {
            flush();
            report(IndexBuildStage.indexing, position, total);
          }
        }
        counts?[bookId] = position - start;
        reportUnreadable(db, bookId, skip);
        // whole books per commit, each recording how far the build got (no
        // `lines` yet: a build killed here still reads as not built, and resumes)
        if (sinceCommit >= linesPerCommit && k + 1 < books.length) {
          flush();
          w.commit(jsonEncode({
            'resume': {...key, 'books': k + 1, 'position': position}
          }));
          sinceCommit = 0;
        }
      }
      flush();
      final payload = <String, Object?>{
        'lines': position,
        'db': fingerprint,
        'notes': db.hasNotes ? 1 : 0,
        if (options.textParts) 'note_layout': 'otzaria',
        // the per-book record (issue #29) as of the build's start
        if (hashes != null && counts != null) ...{
          'books': bookRecord(hashes, counts, options.textParts),
          'order': stamp,
        },
      };
      w.commit(jsonEncode(payload));
    } catch (_) {
      w.rollback();
      w.close();
      rethrow;
    } finally {
      lenientBookReads(db, false);
      try {
        _leanScan(db, false);
      } catch (_) {
        // only the page cache settings of a connection that no longer works:
        // how the build ended (its error, a cancel) is what counts
      }
    }
    report(IndexBuildStage.indexing, position, total);
    if (cancelled?.call() ?? false) {
      w.close();
      throw const IndexBuildCancelled();
    }
    report(IndexBuildStage.merging, 0, 0);
    // the same writer: the merges it started as it went land first
    w.mergeAndClose(cancel: cancel);
    report(IndexBuildStage.fmSidecar, 0, 0);
    index.buildFmSidecar(cancel: cancel);
    final n = skippedCount();
    report(IndexBuildStage.done, position, total, n > 0 ? '$n lines skipped (indexed empty)' : null);
  } on IndexBuildCancelled {
    // the committed books stay: the next build of the same database resumes
    index.close();
    rethrow;
  } on SearchCancelledException {
    // the merge or the sidecar build was stopped: the index is complete
    index.close();
    throw const IndexBuildCancelled();
  } catch (_) {
    index.close();
    // what was built is dropped (its commits carry no `lines`, so it reads as
    // not built either way); left as is while another program has it open
    try {
      SeforimIndex.create(dir, options).close();
    } catch (_) {}
    rethrow;
  }
  index.close();
}

/// The owner text this package's builder gives an index folder's update lock
/// ([UpdateLock.take]), shown to another program that finds it held.
const indexBuilderLockOwner = 'Otzaria';

/// How long [takeUpdateLockWaiting] waits between tries.
const updateLockRetryDelay = Duration(milliseconds: 500);

/// Takes [dir]'s update lock (the folder is created if missing), waiting
/// while another process holds it: Otzaria and Kitvei HaKodesh can share one
/// index folder, and an update by one waits for the other's (never builds
/// over it). [onWait] gets one progress report when it has to wait (stage
/// indexing, 0 / 0, its message names the holder). [cancelled] is checked
/// between tries: true throws [IndexBuildCancelled]. Synchronous (it sleeps):
/// call it on a background isolate, as the builder does.
UpdateLock takeUpdateLockWaiting(String dir,
    {String owner = indexBuilderLockOwner, bool Function()? cancelled, void Function(IndexBuildProgress)? onWait}) {
  var reported = false;
  while (true) {
    try {
      return UpdateLock.take(dir, owner: owner);
    } on SeforimEngineException catch (e) {
      if (!isEngineBusy(e)) rethrow;
    }
    if (cancelled?.call() ?? false) throw const IndexBuildCancelled();
    if (!reported) {
      reported = true;
      final holder = UpdateLock.ownerOf(dir);
      final who = holder == null || holder.host.isEmpty ? 'another program' : holder.host;
      onWait?.call(IndexBuildProgress(IndexBuildStage.indexing, 0, 0, message: 'waiting: $who is updating the index'));
    }
    sleep(updateLockRetryDelay);
  }
}

/// Background-isolate index build / update from seforim.db for a host's
/// first run and later DB changes.
abstract final class SeforimIndexBuilder {
  /// True when [dir] holds no usable index: missing, not
  /// openable (an older index format, a damaged index: the engine's rebuild
  /// error, e.g. a segment without its positions file), built without a
  /// payload (an unfinished build: [ensure] resumes it), or (with [options])
  /// built with other index options. Never true for an open that failed for
  /// a passing reason (another program holds the index, a file is locked or
  /// not accessible now, out of memory): false then, and the update that
  /// follows reports the error instead of a rebuild throwing away a valid index.
  /// Opens with no merges of its own ([SeforimIndex.open] `noMerge`).
  static bool needsBuild(String dir, {IndexOptions? options}) {
    try {
      if (!SeforimIndex.exists(dir)) return true;
    } catch (e) {
      return !_passing(e);
    }
    final SeforimIndex i;
    try {
      i = SeforimIndex.open(dir, noMerge: true);
    } catch (e) {
      return !_passing(e);
    }
    try {
      final info = i.info();
      final p = info.payload;
      // built with other options (positions / keep marks / lines of parts): rebuild
      if (options != null &&
          (info.positions != options.positions ||
              info.keepMarks != options.keepMarks ||
              info.textParts != options.textParts)) {
        return true;
      }
      // lines of parts with the removed appended footnote layout: rebuild
      if (info.oldNoteLayout) return true;
      // built with the old semantic columns (payload `chunk_keys`, format tantivy22): rebuild
      return p == null || !p.contains('"lines"') || p.contains('"chunk_keys"');
    } catch (e) {
      return !_passing(e);
    } finally {
      i.close();
    }
  }

  /// An open error that passes, by the engine's error kind
  /// ([EngineErrorKind.busy]: the index is held elsewhere;
  /// [EngineErrorKind.passing]: a file locked or not accessible now, out of
  /// memory...). Any other error (the engine's rebuild error, damaged or
  /// missing files, an unreadable layout) means the folder needs a build.
  static bool _passing(Object e) =>
      e is SeforimEngineException && (e.errorKind == EngineErrorKind.busy || e.errorKind == EngineErrorKind.passing);

  /// Builds [dir] on a new isolate from the database [open] opens there
  /// (the host's own [SeforimDataSource]; closed after the build); the
  /// stream reports progress and closes after [IndexBuildStage.done] (or with
  /// the error, [IndexBuildCancelled] after [cancel] completes).
  /// [nativePath]: the native library for the isolate (default: the
  /// package's own). [bookOrder], [threads], [lowPriority] as in
  /// [buildIndexFromDb].
  static Stream<IndexBuildProgress> build(SeforimDataSourceOpener open, String dir,
          {IndexOptions options = const IndexOptions(),
          Future<void>? cancel,
          int maxBooks = 0,
          String? nativePath,
          List<int>? bookOrder,
          int threads = 0,
          bool lowPriority = false}) =>
      _run(cancel, nativePath, (send, isCancelled, token, _) {
        final db = open();
        try {
          buildIndexFromDb(db, dir,
              options: options,
              onProgress: send,
              cancelled: isCancelled,
              cancel: token,
              maxBooks: maxBooks,
              bookOrder: bookOrder,
              threads: threads,
              lowPriority: lowPriority);
        } finally {
          db.close();
        }
      });

  /// Builds when [needsBuild] (an unfinished build resumes), otherwise runs
  /// the per-book update ([updateChangedBooks]); an update that cannot serve
  /// the change (replaced DB without content hashes) rebuilds.
  ///
  /// Nothing changed ([bookUpdateNeeded] false): done at once, without the
  /// update lock, so a current index is never held up by another program
  /// holding it. Otherwise the decision and the work hold [dir]'s update
  /// lock: while another program (Kitvei HaKodesh on the same folder) builds
  /// or updates it, this waits ([takeUpdateLockWaiting]) and then decides on
  /// what that program left, so it never rebuilds over that program's build.
  ///
  /// After an update the background merge runs on (on its own thread, at
  /// background priority): the stream reports [IndexBuildStage.done] and
  /// closes when the update is committed, without waiting for the merge, so
  /// the host opens and searches at once (searches switch to the merged
  /// segment when it lands). A host writer stops the merge; the next
  /// [ensure] resumes it.
  ///
  /// [bookOrder]: the host's book order for the build, the written books and
  /// a repack ([indexBookOrder]). [threads] / [lowPriority]: the writers'
  /// resources (an app's economy mode).
  static Stream<IndexBuildProgress> ensure(SeforimDataSourceOpener open, String dir,
          {IndexOptions options = const IndexOptions(),
          Future<void>? cancel,
          String? nativePath,
          List<int>? bookOrder,
          int threads = 0,
          bool lowPriority = false}) =>
      _run(cancel, nativePath, (send, isCancelled, token, detach) {
        SeforimIndex? merging;
        final db = open();
        try {
          if (_current(db, dir, options, bookOrder)) {
            send(const IndexBuildProgress(IndexBuildStage.done, 0, 0, message: 'index is current'));
            return;
          }
          final lock = takeUpdateLockWaiting(dir, cancelled: isCancelled, onWait: send);
          try {
            merging = _ensureLocked(db, dir, options, send, isCancelled, token, bookOrder, threads, lowPriority);
          } finally {
            // the background merge holds the lock itself until it ends
            lock.release();
          }
        } finally {
          db.close();
        }
        if (merging != null) {
          // the host goes on now; this isolate keeps the index open until
          // the merge ends (closing it would stop a repack)
          detach();
          try {
            merging.waitBackgroundMerge();
          } catch (_) {
            // its record stays: the next ensure resumes it
          }
          merging.close();
        }
      });

  /// No build and no update to do: a usable index ([needsBuild] false)
  /// whose per-book record and book order match [db] and [bookOrder]
  /// ([bookUpdateNeeded] false). Any error: false (the locked path decides
  /// and reports).
  static bool _current(SeforimDataSource db, String dir, IndexOptions options, List<int>? bookOrder) {
    try {
      if (needsBuild(dir, options: options)) return false;
      final index = SeforimIndex.open(dir, noMerge: true);
      try {
        return !bookUpdateNeeded(index, db, bookOrder: bookOrder);
      } finally {
        index.close();
      }
    } catch (_) {
      return false;
    }
  }

  /// The build or update under the lock. Returns the index, still open,
  /// when an update started its background merge (the caller waits for it
  /// after reporting done); null otherwise.
  static SeforimIndex? _ensureLocked(SeforimDataSource db, String dir, IndexOptions options,
      void Function(IndexBuildProgress) send, bool Function() isCancelled, SearchCancelToken? token,
      List<int>? bookOrder, int threads, bool lowPriority) {
    void build() => buildIndexFromDb(db, dir,
        options: options,
        onProgress: send,
        cancelled: isCancelled,
        cancel: token,
        bookOrder: bookOrder,
        threads: threads,
        lowPriority: lowPriority);
    if (needsBuild(dir, options: options)) {
      build();
      return null;
    }
    // no merges of its own at the open: the update starts the one it needs
    final index = SeforimIndex.open(dir, noMerge: true);
    BookUpdateReport r;
    try {
      send(const IndexBuildProgress(IndexBuildStage.updating, 0, 0));
      r = updateChangedBooks(index, db,
          cancelled: isCancelled,
          bookOrder: bookOrder,
          threads: threads > 0 ? threads : 2,
          lowPriority: lowPriority);
    } catch (_) {
      index.close();
      rethrow;
    }
    if (!r.applicable) {
      index.close();
      build();
      return null;
    }
    for (final l in r.skipped.take(100)) {
      send(IndexBuildProgress(IndexBuildStage.updating, 0, 0, message: 'skipped: $l'));
    }
    send(IndexBuildProgress(IndexBuildStage.done, r.linesWritten, r.linesWritten, message: '$r'));
    if (r.mergeStarted) return index;
    index.close();
    return null;
  }

  static Stream<IndexBuildProgress> _run(Future<void>? cancel, String? nativePath,
      void Function(void Function(IndexBuildProgress), bool Function(), SearchCancelToken?, void Function()) body) {
    // what a native call of the build isolate reads (its callbacks do not run
    // meanwhile); this isolate keeps it alive until the work ends
    SearchCancelToken? token;
    if (cancel != null) {
      try {
        SeforimNative.load(nativePath);
        token = SearchCancelToken();
      } catch (e, st) {
        return Stream.error(Exception('$e'), st);
      }
    }
    final flag = calloc<Uint8>();
    final address = flag.address;
    final ctl = StreamController<IndexBuildProgress>();
    final port = ReceivePort();
    var freed = false;
    void free() {
      if (freed) return;
      freed = true;
      calloc.free(flag);
    }

    cancel?.then((_) {
      if (!freed) flag.value = 1;
      token?.cancel();
    });
    port.listen((m) {
      if (m is IndexBuildProgress) {
        if (!ctl.isClosed) ctl.add(m);
      } else if (m == _detached) {
        // the work the host waits for is done; the isolate goes on (a
        // background merge) and no longer reads the cancel flag or token
        free();
        ctl.close();
      } else {
        port.close();
        free();
        token = null;
        if (!ctl.isClosed) {
          if (m is List && m.length == 2) {
            final Object error = switch (m[0]) {
              'cancelled' => const IndexBuildCancelled(),
              final SeforimDbReplacedException e => e,
              final e => Exception(e),
            };
            ctl.addError(error, m[1] as StackTrace?);
          }
          ctl.close();
        }
      }
    });
    _launch(port.sendPort, address, token?.address ?? 0, nativePath, body).catchError((Object e) {
      port.sendPort.send(['$e', null]);
    });
    return ctl.stream;
  }

  static const _detached = 'detached';

  // separate so the isolate's closure captures only sendable values
  static Future<void> _launch(SendPort send, int address, int tokenAddress, String? nativePath,
          void Function(void Function(IndexBuildProgress), bool Function(), SearchCancelToken?, void Function())
              body) =>
      Isolate.run(() {
        final f = Pointer<Uint8>.fromAddress(address);
        var detached = false;
        try {
          SeforimNative.load(nativePath);
          final token = tokenAddress == 0 ? null : SearchCancelToken.at(tokenAddress);
          body(send.send, () => !detached && f.value != 0, token, () {
            detached = true;
            send.send(_detached);
          });
          send.send(null);
        } on IndexBuildCancelled {
          send.send(['cancelled', null]);
        } on BookUpdateCancelled {
          send.send(['cancelled', null]);
        } on SeforimDbReplacedException catch (e, st) {
          send.send([e, st]); // the host tells it apart: the build is to run again
        } catch (e, st) {
          send.send(['$e', st]);
        }
      });
}

/// [SeforimSqlDb.leanScan] of the source (each part of a composite one).
void _leanScan(SeforimDataSource db, bool on) {
  if (db is SeforimSqlDb) db.leanScan(on);
  if (db is CompositeSeforimDataSource) db.leanScan(on);
}
