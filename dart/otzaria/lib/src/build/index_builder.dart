// First-run index build and per-book update from seforim.db, for hosts
// (Otzaria, demos): the same steps as the demo's `build` command, with a
// progress stream and cancellation, run on a background isolate.
import 'dart:async';
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:isolate';

import 'package:ffi/ffi.dart';

import 'package:seforim_search/legacy.dart';
import 'index_format.dart';
import 'package:otzaria/src/update/book_updates.dart';
import 'package:otzaria/src/db/note_ids.dart';
import 'package:otzaria/src/db/data_source.dart';
import 'package:otzaria/src/db/seforim_sql_db.dart' show SeforimSqlDb;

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

/// Thrown by [buildIndexFromDb] when its `cancelled` callback returns true.
class IndexBuildCancelled implements Exception {
  const IndexBuildCancelled();
  @override
  String toString() => 'index build cancelled';
}

/// Builds the index at [dir] from [db] in catalog order: every line (and
/// every footnote as its virtual notes book, issue #13) with its section and
/// no-cross flag, then one merged segment and the FM-index sidecar.
///
/// Safe lifecycle:
/// - Intermediate commits (every [linesPerCommit] lines, at a book
///   boundary) carry a building payload ([IndexState.building]): the books
///   and lines done, the DB fingerprint, the options and the skipped books.
///   The committed lines are searchable while the build runs.
/// - An error, a crash or a cancel never deletes the directory: what was
///   committed stays (a cancel commits the books finished so far).
/// - Resume: a build on a [IndexState.building] index of the same DB
///   fingerprint, index options and [maxBooks] continues after the last
///   committed book. Any other existing index is deleted and built afresh
///   (the only delete; the caller asked for a build).
/// - A book whose lines cannot be read is skipped (its positions stay
///   reserved, so the catalog order holds) and recorded: the progress reports
///   it, the final payload lists it as `skipped` (with the error) and as
///   `pending`, so the next per-book update ([updateChangedBooks]) writes it.
///
/// The final payload records the DB fingerprint and line count (what
/// [updateChangedBooks] and [SeforimIndexBuilder.status] read).
/// Synchronous: call it on a background isolate (or use [SeforimIndexBuilder]).
void buildIndexFromDb(SeforimDataSource db, String dir,
    {IndexOptions options = const IndexOptions(),
    void Function(IndexBuildProgress)? onProgress,
    bool Function()? cancelled,
    int maxBooks = 0,
    int linesPerCommit = fullBuildLinesPerCommit}) {
  db.checkNoteIds();
  final sw = Stopwatch()..start();
  void report(IndexBuildStage s, int done, int total, [String? message]) =>
      onProgress?.call(IndexBuildProgress(s, done, total, elapsedMs: sw.elapsedMilliseconds, message: message));
  final books = maxBooks > 0 ? db.catalogBookOrder().take(maxBooks).toList() : db.catalogBookOrder();
  var total = 0;
  if (onProgress != null) {
    for (final b in books) {
      total += db.bookLineCount(b);
    }
  }
  final fingerprint = db.fingerprint();
  // resume a building index of the same DB, options and book limit
  final resume = _resumePoint(dir, fingerprint, options, maxBooks);
  final SeforimIndex index;
  if (resume != null) {
    index = SeforimIndex.open(dir);
  } else {
    final d = Directory(dir);
    if (d.existsSync()) d.deleteSync(recursive: true);
    index = SeforimIndex.create(dir, options);
  }
  try {
    // The engine's full-build writer (auto mode): one indexing thread over this
    // catalog-ordered feed, so its segments are disjoint and merged as it goes
    // after each commit (4 adjacent at a time). Normal priority: the OS
    // background mode starved the build on Windows (buildprof run 46244427221).
    final w = index.openWriter();
    var position = resume?.lines ?? 0;
    var booksDone = resume?.books ?? 0;
    final skipped = <Map<String, Object?>>[...?resume?.skipped];
    var sinceCommit = 0;
    final batch = <LineDocument>[];
    var batchBytes = 0;
    void flush() {
      w.addAll(batch);
      sinceCommit += batch.length;
      batch.clear();
      batchBytes = 0;
    }

    void commitBuilding() => w.commit(jsonEncode({
          'building': true,
          'format': indexSchemaVersion,
          'lines': position,
          'books': booksDone,
          'db': fingerprint,
          'positions': options.positions,
          'keep_marks': options.keepMarks,
          'max_books': maxBooks,
          'skipped': skipped,
        }));
    // The scan reads every line once: no big SQLite page cache or mmap for it
    // (memexp run 46315698852: lower build peak, same time).
    if (db is SeforimSqlDb) db.leanScan(true);
    try {
      report(IndexBuildStage.indexing, position, total, resume == null ? null : 'resumed at book $booksDone');
      for (final bookId in books.skip(booksDone)) {
        if (cancelled?.call() ?? false) {
          // keep the finished books: a later build resumes after them
          flush();
          commitBuilding();
          throw const IndexBuildCancelled();
        }
        // read the whole book first: a read error skips the book, not the build
        final start = position;
        final List<LineDocument> lines;
        try {
          lines = [
            for (final line in db.bookLines(bookId))
              LineDocument(
                  lineId: line.id,
                  position: position++,
                  bookId: line.bookId,
                  text: line.text,
                  sectionOf: noteSourceOf(line.id)?.sourceLineId,
                  noCross: line.text.startsWith('<h') || isVirtualId(line.id))
          ];
        } catch (e) {
          // reserve its positions (the per-book update writes it there later);
          // without its line count the catalog order cannot hold: fail
          position = start + db.bookLineCount(bookId);
          skipped.add({'book': bookId, 'error': '$e'});
          booksDone++;
          report(IndexBuildStage.indexing, position, total, 'skipped book $bookId: $e');
          continue;
        }
        // the book's chunk keys only once its lines were read (a skipped book
        // leaves none behind)
        setChunkKeys(w, db, bookId);
        for (final doc in lines) {
          batch.add(doc);
          batchBytes += 2 * doc.text.length + 64;
          if (batch.length == 1000 || batchBytes >= 16000000) {
            flush();
            report(IndexBuildStage.indexing, position, total);
          }
        }
        booksDone++;
        // an intermediate commit at a book boundary: searchable after a
        // reload, read as building, and the resume point of a later build
        if (sinceCommit + batch.length >= linesPerCommit) {
          flush();
          commitBuilding();
          sinceCommit = 0;
        }
      }
      flush();
      final pending = {for (final s in skipped) sourceBookOf(s['book'] as int) ?? s['book'] as int}.toList();
      w.commit('{"lines":$position,"db":"$fingerprint","notes":${db.hasNotes ? 1 : 0},"chunk_keys":4,"format":"$indexSchemaVersion"'
          '${skipped.isEmpty ? '' : ',"pending":${jsonEncode(pending)},"skipped":${jsonEncode(skipped)}'}}');
    } catch (_) {
      // uncommitted lines are dropped; the committed ones stay (building)
      w.rollback();
      w.close();
      rethrow;
    } finally {
      if (db is SeforimSqlDb) db.leanScan(false);
    }
    report(IndexBuildStage.indexing, position, total);
    report(IndexBuildStage.merging, 0, 0);
    // the same writer: the merges it started as it went land first
    w.mergeAndClose();
    report(IndexBuildStage.fmSidecar, 0, 0);
    index.buildFmSidecar();
    report(IndexBuildStage.done, position, total,
        skipped.isEmpty ? null : 'skipped books ${[for (final s in skipped) s['book']]}');
  } finally {
    index.close();
  }
}

typedef _Resume = ({int lines, int books, List<Map<String, Object?>> skipped});

/// Where a [IndexState.building] index at [dir] left off, when it was built
/// from the same DB with the same options and book limit; else null.
_Resume? _resumePoint(String dir, String fingerprint, IndexOptions options, int maxBooks) {
  final st = SeforimIndexBuilder.status(dir);
  final j = st.building;
  if (st.state != IndexState.building || j == null) return null;
  if (j['db'] != fingerprint ||
      j['positions'] != options.positions ||
      j['keep_marks'] != options.keepMarks ||
      j['max_books'] != maxBooks ||
      j['books'] is! num) {
    return null;
  }
  return (
    lines: (j['lines'] as num).toInt(),
    books: (j['books'] as num).toInt(),
    skipped: [for (final s in (j['skipped'] as List? ?? const [])) Map<String, Object?>.from(s as Map)],
  );
}

/// A real book's semantic chunk keys ([IndexWriter.setBookChunkKeys]) before
/// its lines; a notes book has none (its lines are keyed with their book's).
void setChunkKeys(IndexWriter w, SeforimDataSource db, int bookId) {
  if (isVirtualId(bookId)) return;
  final b = db.bookChunkRows(bookId);
  if (b.ids.isNotEmpty) w.setBookChunkKeys(b.ids, b.rows, b.notes);
}

/// What [SeforimIndexBuilder.status] found at an index directory.
enum IndexState {
  /// No index there.
  missing,

  /// A full build committed some books but not its final payload: a build is
  /// running (another isolate / process) or stopped (error, cancel, crash).
  /// The committed lines are searchable (open, or reload an open index); a
  /// new build of the same DB and options resumes after them.
  building,

  /// Fully built with the current format and options: search, or run the
  /// per-book update on a DB change. [IndexStatus.skippedBooks] lists books
  /// the build could not read (the next per-book update writes them).
  ready,

  /// Stale: built with other index options, by an older builder (payload
  /// without the current columns, or none), or in an index format this
  /// engine refuses or no longer writes (`format`: a format bump). Needs a
  /// rebuild.
  outdated,

  /// Present but could not be opened for another reason than its format: an
  /// IO error, a lock, a permission, a damaged file. Never a reason to rebuild by
  /// itself: the package never deletes it on this state; the host decides
  /// (retry later, report [IndexStatus.error], or rebuild on purpose).
  /// Reason `newer_engine`: written by a newer engine (its version stamp,
  /// [isIndexFromNewerEngine]); update the app or use another directory.
  unreadable,
}

/// The state of an index directory ([SeforimIndexBuilder.status]).
final class IndexStatus {
  const IndexStatus(this.state, {this.lines, this.reason, this.error, this.skippedBooks = const {}, this.building});

  final IndexState state;

  /// Lines in the index (committed so far) when it could be opened.
  final int? lines;

  /// Why it is [IndexState.outdated]: `format`, `options`, `no payload` or
  /// `payload`.
  final String? reason;

  /// The open error of an [IndexState.unreadable] index (or of one
  /// [IndexState.outdated] for its format).
  final Object? error;

  /// Books a build skipped (could not read them): book id -> error text.
  final Map<int, String> skippedBooks;

  /// The building payload of an [IndexState.building] index (books / lines
  /// done, DB fingerprint, options), else null.
  final Map<String, dynamic>? building;

  /// The index can be opened and searched ([IndexState.ready], or the
  /// committed part of an [IndexState.building] one).
  bool get searchable => state == IndexState.ready || state == IndexState.building;

  @override
  String toString() => [
        state.name,
        if (lines != null) 'lines=$lines',
        if (reason != null) 'reason=$reason',
        if (skippedBooks.isNotEmpty) 'skipped=${skippedBooks.keys.toList()}',
        if (error != null) 'error=$error',
      ].join(' ');
}

/// Thrown by [SeforimIndexBuilder.ensure] when the index exists but cannot be
/// opened ([IndexState.unreadable]): it is not rebuilt (nor deleted) for that.
class IndexUnreadable implements Exception {
  const IndexUnreadable(this.status);
  final IndexStatus status;
  @override
  String toString() => 'index unreadable: ${status.error}';
}

/// Background-isolate index build / update from seforim.db for a host's
/// first run and later DB changes.
abstract final class SeforimIndexBuilder {
  /// The typed state of [dir] ([IndexState]); with [options], an index built
  /// with other positions / keep-marks options is [IndexState.outdated].
  /// Opens the index and closes it again; safe while a build runs.
  static IndexStatus status(String dir, {IndexOptions? options}) {
    if (!SeforimIndex.exists(dir)) return const IndexStatus(IndexState.missing);
    final SeforimIndex i;
    try {
      i = SeforimIndex.open(dir);
    } catch (e) {
      // an index this engine refuses by its format / schema (the engine's
      // typed error code): rebuild it; an IO error, a lock, a permission or a
      // damaged file: unreadable (never rebuilt for it)
      if (isIndexNeedsRebuild(e)) return IndexStatus(IndexState.outdated, reason: 'format', error: e);
      // written by a newer engine (its version stamp): never rebuilt over
      if (isIndexFromNewerEngine(e)) {
        return IndexStatus(IndexState.unreadable, reason: 'newer_engine', error: e);
      }
      return IndexStatus(IndexState.unreadable, error: e);
    }
    try {
      final info = i.info();
      final p = info.payload;
      final lines = info.numLines;
      Map<String, dynamic>? j;
      try {
        final d = p == null ? null : jsonDecode(p);
        if (d is Map<String, dynamic>) j = d;
      } catch (_) {}
      final skipped = {
        for (final s in (j?['skipped'] as List? ?? const []))
          if (s is Map && s['book'] is num) (s['book'] as num).toInt(): '${s['error']}'
      };
      // stamped by a builder of another indexing output (index format bump)
      final format = j?['format'];
      if (format != null && format != indexSchemaVersion) {
        return IndexStatus(IndexState.outdated, lines: lines, reason: 'format');
      }
      if (j?['building'] == true) {
        return IndexStatus(IndexState.building, lines: lines, building: j, skippedBooks: skipped);
      }
      // built with other options (positions / keep marks): rebuild
      if (options != null && (info.positions != options.positions || info.keepMarks != options.keepMarks)) {
        return IndexStatus(IndexState.outdated, lines: lines, reason: 'options');
      }
      // no payload: an older builder's interrupted build; else one from before
      // the semantic columns (chunk key, line hash, line check, window keys)
      if (p == null || !p.contains('"lines"') || !p.contains('"chunk_keys":4')) {
        return IndexStatus(IndexState.outdated, lines: lines, reason: p == null ? 'no payload' : 'payload');
      }
      // a skipped book the per-book update has written is no longer pending
      final pending = {for (final x in (j?['pending'] as List? ?? const [])) if (x is num) x.toInt()};
      skipped.removeWhere((b, _) => !pending.contains(sourceBookOf(b) ?? b));
      return IndexStatus(IndexState.ready, lines: lines, skippedBooks: skipped);
    } catch (e) {
      return IndexStatus(IndexState.unreadable, error: e);
    } finally {
      i.close();
    }
  }

  /// True when [dir] needs [build] (or [ensure]) before it can be fully
  /// searched: [status] is [IndexState.missing], [IndexState.building] (a
  /// stopped build, resumed by the next build; do not call while a build of
  /// yours runs) or [IndexState.outdated]. False for [IndexState.ready] and
  /// for [IndexState.unreadable] (an IO error or a lock is never a reason to
  /// rebuild: opening it reports the error). Use [status] to tell them apart.
  static bool needsBuild(String dir, {IndexOptions? options}) => _needsBuild(status(dir, options: options).state);

  static bool _needsBuild(IndexState s) =>
      s == IndexState.missing || s == IndexState.building || s == IndexState.outdated;

  /// Builds [dir] on a new isolate from the database [open] opens there
  /// (the host's own [SeforimDataSource]; closed after the build); the
  /// stream reports progress and closes after [IndexBuildStage.done] (or with
  /// the error, [IndexBuildCancelled] after [cancel] completes).
  /// [nativePath]: the native library for the isolate (default: the
  /// package's own).
  static Stream<IndexBuildProgress> build(SeforimDataSourceOpener open, String dir,
          {IndexOptions options = const IndexOptions(), Future<void>? cancel, int maxBooks = 0, String? nativePath}) =>
      _run(cancel, nativePath, (send, isCancelled) {
        final db = open();
        try {
          buildIndexFromDb(db, dir,
              options: options, onProgress: send, cancelled: isCancelled, maxBooks: maxBooks);
        } finally {
          db.close();
        }
      });

  /// Builds when [needsBuild] (missing, stopped build: resumed, outdated),
  /// otherwise runs the per-book update ([updateChangedBooks], which also
  /// writes the books a build skipped); an update that cannot serve the
  /// change (replaced DB without content hashes) rebuilds. An
  /// [IndexState.unreadable] index is left alone: the stream fails with
  /// [IndexUnreadable].
  static Stream<IndexBuildProgress> ensure(SeforimDataSourceOpener open, String dir,
      {IndexOptions options = const IndexOptions(), Future<void>? cancel, String? nativePath}) {
    final st = status(dir, options: options);
    if (st.state == IndexState.unreadable) return Stream.error(IndexUnreadable(st));
    if (_needsBuild(st.state)) return build(open, dir, options: options, cancel: cancel, nativePath: nativePath);
    return _run(cancel, nativePath, (send, isCancelled) {
      final db = open();
      try {
        final index = SeforimIndex.open(dir);
        BookUpdateReport r;
        try {
          send(const IndexBuildProgress(IndexBuildStage.updating, 0, 0));
          r = updateChangedBooks(index, db, cancelled: isCancelled);
          if (r.applicable && r.mergeStarted) index.waitBackgroundMerge();
        } finally {
          index.close();
        }
        if (!r.applicable) {
          buildIndexFromDb(db, dir, options: options, onProgress: send, cancelled: isCancelled);
        } else {
          send(IndexBuildProgress(IndexBuildStage.done, r.linesWritten, r.linesWritten, message: '$r'));
        }
      } finally {
        db.close();
      }
    });
  }

  static Stream<IndexBuildProgress> _run(
      Future<void>? cancel, String? nativePath, void Function(void Function(IndexBuildProgress), bool Function()) body) {
    final flag = calloc<Uint8>();
    final address = flag.address;
    final ctl = StreamController<IndexBuildProgress>();
    final port = ReceivePort();
    var freed = false;
    cancel?.then((_) {
      if (!freed) flag.value = 1;
    });
    port.listen((m) {
      if (m is IndexBuildProgress) {
        ctl.add(m);
      } else {
        port.close();
        freed = true;
        calloc.free(flag);
        if (m is List && m.length == 2) {
          ctl.addError(m[0] == 'cancelled' ? const IndexBuildCancelled() : Exception(m[0]), m[1] as StackTrace?);
        }
        ctl.close();
      }
    });
    _launch(port.sendPort, address, nativePath, body).catchError((Object e) {
      port.sendPort.send(['$e', null]);
    });
    return ctl.stream;
  }

  // separate so the isolate's closure captures only sendable values
  static Future<void> _launch(SendPort send, int address, String? nativePath,
          void Function(void Function(IndexBuildProgress), bool Function()) body) =>
      Isolate.run(() {
        final f = Pointer<Uint8>.fromAddress(address);
        try {
          SeforimNative.load(nativePath);
          body(send.send, () => f.value != 0);
          send.send(null);
        } on IndexBuildCancelled {
          send.send(['cancelled', null]);
        } on BookUpdateCancelled {
          send.send(['cancelled', null]);
        } catch (e, st) {
          send.send(['$e', st]);
        }
      });
}
