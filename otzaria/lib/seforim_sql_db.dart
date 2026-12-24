// seforim.db's reads over the HOST's own SQLite connection: schema probe,
// catalog order, the line feed, notes books, snippet texts. The host plugs in
// its database layer as a [SeforimSqlConnection] (its sqlite library, its
// line-content decoder); package:otzaria_search/seforim_db_sqlite.dart is the ready-made one.
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'data_source.dart';
import 'note_ids.dart';
import 'note_layout.dart';

/// A read-only SQL connection the host owns (its own sqlite library).
abstract interface class SqlReadConnection {
  /// The rows of a read statement, each its column values in select order.
  List<List<Object?>> select(String sql, [List<Object?> params = const []]);

  /// Runs a statement without results (`BEGIN`, `COMMIT`, pragmas).
  void execute(String sql);

  /// Releases the connection (a connection the host shares: a no-op).
  void close();
}

/// A connection to seforim.db plus the host's line-content decoder.
abstract interface class SeforimSqlConnection implements SqlReadConnection {
  /// One zstd frame of line content decompressed with the database's
  /// `zstd_dict` dictionaries (the frame names its dictionary id). Throws a
  /// [FormatException] when it cannot be decoded.
  Uint8List decodeFrame(Uint8List frame);
}

/// Opens a [SeforimSqlConnection] to the database at a path.
typedef SeforimSqlOpener = SeforimSqlConnection Function(String path);

/// Thrown by a read while an index is built or updated from the database
/// ([SeforimSqlDb.oneDatabase]): its file was replaced by another database.
class SeforimDbReplacedException implements Exception {
  const SeforimDbReplacedException(this.path);
  final String path;
  @override
  String toString() => 'the database $path was replaced by another one while an index was built or updated from it: '
      'build or update again';
}

/// The dictionary id in a zstd frame header; throws a [FormatException] when
/// [f] is not a zstd frame with a dictionary id.
int zstdFrameDictionaryId(Uint8List f) {
  if (f.length < 5 || ByteData.sublistView(f).getUint32(0, Endian.little) != 0xFD2FB528) {
    throw const FormatException('not a zstd frame');
  }
  final fhd = f[4];
  var width = fhd & 3;
  if (width == 3) width = 4;
  if (width == 0) throw const FormatException('zstd frame carries no dictionary id');
  final offset = (fhd & 0x20) != 0 ? 5 : 6;
  if (f.length < offset + width) throw const FormatException('truncated zstd frame header');
  var id = 0;
  for (var i = 0; i < width; i++) {
    id |= f[offset + i] << (8 * i);
  }
  return id;
}

/// How reading one line's text went (issue #13): found, no text row, or a row
/// that cannot be decoded ([error] names the line id, issue #8).
enum LineStatus { found, missing, unreadable }

class LineRead {
  const LineRead.found(String this.text)
      : status = LineStatus.found,
        error = null;
  const LineRead.missing()
      : status = LineStatus.missing,
        text = null,
        error = null;
  const LineRead.unreadable(Object this.error)
      : status = LineStatus.unreadable,
        text = null;
  final LineStatus status;
  final String? text;
  final Object? error;
}

/// Read-only access to seforim.db over a host connection: schema probe,
/// content decoding, catalog order and the line feed.
///
/// Kept OPEN for the life of the object: one connection and its schema probe
/// serve every search and batch, the snippet-text reads included. When the
/// database changes (size or write time of the main file, or `PRAGMA
/// data_version`: a commit through the WAL, e.g. a new zstd dictionary) the
/// next query opens a fresh connection and probe FIRST (through the host's
/// [SeforimSqlOpener]) and only then closes the old one (a failed reopen
/// leaves the old one working). No cursor stays open between calls
/// ([bookLines] reads in chunks), so a reopen never closes the DB under a
/// live cursor. [close] is idempotent. Single-isolate use.
class SeforimSqlDb implements SeforimDataSource, LineNotesSource, TocPathSource {
  SeforimSqlDb(String path, SeforimSqlOpener opener) : this._(path, opener, _open(path, opener));

  SeforimSqlDb._(this.path, this._opener, _Open o)
      : _db = o.db,
        splitContent = o.split,
        compressed = o.compressed,
        _stamp = o.stamp,
        _dataVersion = o.dataVersion,
        hasNotes = o.notes;

  final String path;
  final SeforimSqlOpener _opener;
  SeforimSqlConnection _db;

  /// `line_content` exists and `line` has no `content` column (schema 6+).
  bool splitContent;

  /// `zstd_dict` exists.
  bool compressed;
  String _stamp;
  int _dataVersion;
  bool _closed = false;

  /// Schema 7: the DB has `line_note`; its notes are indexed as virtual notes
  /// books (issue #13, ids in note_ids.dart).
  @override
  bool hasNotes;

  /// Line ids whose row could not be decoded on a lenient (search-path) read:
  /// read as empty, recorded here so 0 hits is never silently wrong (issue #13).
  /// Accumulates until [clearUnreadable].
  final Set<int> unreadableLineIds = {};

  /// Empties [unreadableLineIds] (call before a search to count only its rows).
  void clearUnreadable() => unreadableLineIds.clear();

  /// An index build's reads ([bookLines]): a row that cannot be decoded (its
  /// text, or a number column holding something else) is read as an empty line
  /// (its id and position kept) and recorded in [unreadableLineIds], instead of
  /// failing the whole build. Off (default): [bookLines] throws a
  /// [FormatException] naming the line on such a row.
  bool lenientBookLines = false;

  // A row's columns are read so that no value can fail in the connection's own
  // decoding, where one bad row fails the whole statement (package:sqlite3
  // decodes TEXT strictly): a number column is null when it holds anything
  // else, a text column is its type and its stored bytes, decoded here per row.
  static String _intCol(String e) => "CASE WHEN typeof($e) = 'integer' THEN $e END";
  static String _numCol(String e) => "CASE WHEN typeof($e) IN ('integer', 'real') THEN $e END";
  static String _textCols(String e) => 'typeof($e), CAST($e AS BLOB)';

  /// A title or a reference: its stored bytes for [_textOf], null when it is no text.
  static String _bytesCol(String e) => "CASE WHEN typeof($e) = 'text' THEN CAST($e AS BLOB) END";

  /// The text [_bytesCol] read; one that cannot be decoded is empty.
  static String _textOf(Object? bytes) {
    try {
      return bytes == null ? '' : utf8.decode(bytes as Uint8List);
    } on FormatException {
      return '';
    }
  }

  /// The value [_textCols] read ([type], [bytes]) as [lineText] takes it.
  static Object? _stored(int lineId, Object? type, Object? bytes) {
    if (type == 'null') return null;
    final b = bytes as Uint8List? ?? Uint8List(0);
    if (type == 'blob') return b;
    try {
      return utf8.decode(b);
    } on FormatException catch (e) {
      throw FormatException('line $lineId: content is not valid UTF-8: ${e.message}');
    }
  }

  /// One fed line ([lenientBookLines]); [index] / [section] not an integer: a
  /// row that cannot be decoded.
  DbLine _fedLine(int id, int bookId, Object? index, Object? section, Object? type, Object? bytes) {
    final ok = index is int && section is int;
    final String text;
    if (lenientBookLines) {
      if (!ok) unreadableLineIds.add(id);
      text = ok ? _lenientText(id, type, bytes) ?? '' : '';
    } else {
      if (!ok) throw FormatException('line $id: its ${index is int ? 'section' : 'lineIndex'} is not an integer');
      text = lineText(id, _stored(id, type, bytes));
    }
    return DbLine(id, bookId, index is int ? index : 0, section is int ? section : 0, text);
  }

  static String _fileStamp(String path) {
    final s = File(path).statSync();
    // not the -wal: a reader alone can create or touch it
    return s.type == FileSystemEntityType.notFound ? '-' : '${s.size}@${s.modified.microsecondsSinceEpoch}';
  }

  static int _readDataVersion(SqlReadConnection db) => db.select('PRAGMA data_version').first[0] as int;

  static _Open _open(String path, SeforimSqlOpener opener) {
    final stamp = _fileStamp(path);
    final db = opener(path);
    try {
      bool table(String t) =>
          db.select("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?", [t]).isNotEmpty;
      final lineHasContent = _hasColumn(db, 'line', 'content');
      final split = table('line_content') && !lineHasContent;
      final compressed = table('zstd_dict');
      final dataVersion = _readDataVersion(db);
      if (compressed && db.select('SELECT 1 FROM zstd_dict WHERE dict IS NOT NULL LIMIT 1').isEmpty) {
        throw StateError('zstd_dict table is empty: compressed content cannot be decoded');
      }
      return _Open(db, split, compressed, stamp, dataVersion, table('line_note'));
    } catch (_) {
      db.close();
      rethrow;
    }
  }

  /// [table] has a column [column] (`PRAGMA table_info`: name is column 1).
  static bool _hasColumn(SqlReadConnection db, String table, String column) =>
      db.select('PRAGMA table_info($table)').any((r) => r[1] == column);

  /// Reopens when the database changed since it was opened: the main file's
  /// stamp, or `PRAGMA data_version` (another connection committed, a WAL
  /// write included). The new connection and probe are opened FIRST; the old
  /// one is closed only once that succeeded.
  void _ensureCurrent() {
    if (_closed) throw StateError('SeforimSqlDb is closed');
    if (_fileStamp(path) == _stamp && _readDataVersion(_db) == _dataVersion) return;
    final o = _open(path, _opener); // throws: the old connection stays open and usable
    final old = _db;
    if (_oneDatabase) {
      final bool same;
      try {
        same = _sameDatabase(old, o.db);
      } catch (_) {
        if (!identical(old, o.db)) o.db.close();
        rethrow;
      }
      if (!same) {
        if (!identical(old, o.db)) o.db.close();
        throw SeforimDbReplacedException(path);
      }
    }
    _db = o.db;
    if (!identical(old, o.db)) old.close();
    splitContent = o.split;
    compressed = o.compressed;
    _stamp = o.stamp;
    _dataVersion = o.dataVersion;
    hasNotes = o.notes;
  }

  bool _oneDatabase = false;

  /// While an index is built or updated: a read after the file was REPLACED by
  /// another database throws [SeforimDbReplacedException] instead of reading on
  /// in the new one, so one index never mixes two databases. A change made in
  /// the same database (a commit, a checkpoint, a new write time) is read on.
  /// Not told apart from a commit: a file overwritten in place, through the
  /// file this connection has open; and, without `book.contentHash`, another
  /// database of the same schema, size, book ids and last line. That one is
  /// read on, and the next build or update rebuilds the whole index: without
  /// the hashes it goes by the file's size and write time ([fingerprint]) as
  /// they were at the build's start.
  ///
  /// [checkCancelled] throws when the build or update was cancelled: called
  /// before the two connections are compared again.
  void oneDatabase(bool on, [void Function()? checkCancelled]) {
    _checkCancelled = null;
    if (on) _ensureCurrent(); // from the database that is there now
    _oneDatabase = on;
    _checkCancelled = checkCancelled;
  }

  void Function()? _checkCancelled;

  /// Whether [old], opened at [path] before, still reads the database that is
  /// there now ([now]): the same sizes, ids and book hashes. They differ in one
  /// database too when a commit falls between the two reads, so a difference
  /// counts only when nothing was committed to [old]'s file around both
  /// (`PRAGMA data_version`); otherwise both are read again. An error of a read
  /// (busy) is no answer: it is passed on.
  bool _sameDatabase(SqlReadConnection old, SqlReadConnection now) {
    if (identical(old, now)) return true;
    while (true) {
      final version = _readDataVersion(old);
      if (_identity(old) == _identity(now)) return true;
      if (_readDataVersion(old) == version) return false;
      _checkCancelled?.call();
    }
  }

  static String _identity(SqlReadConnection db) {
    db.execute('BEGIN');
    try {
      final hash = _hasColumn(db, 'book', 'contentHash') ? _intCol('contentHash') : '0';
      return [
        for (final pragma in ['schema_version', 'page_count', 'freelist_count']) db.select('PRAGMA $pragma').first[0],
        db.select('SELECT max(id) FROM line').first[0],
        for (final r in db.select('SELECT id, $hash FROM book ORDER BY id')) ...r,
      ].join(',');
    } finally {
      db.execute('COMMIT');
    }
  }

  /// A full index build's scan ([buildIndexFromDb]) reads every line once,
  /// in order: [on] drops the connection to a 2 MB page cache and no mmap for
  /// its duration (memexp run 46315698852: a lower build peak at no time
  /// cost); off restores the ready-made connection's settings
  /// ([SqliteSeforimConnection]: 64 MB cache, 256 MB mmap) on the connection
  /// as it is, without looking at the file.
  void leanScan(bool on) => (on ? connection : _db).execute(on
      ? 'PRAGMA cache_size=-2048; PRAGMA mmap_size=0;'
      : 'PRAGMA cache_size=-65536; PRAGMA mmap_size=268435456;');

  /// The current connection (reopened first if the database changed).
  SeforimSqlConnection get connection {
    _ensureCurrent();
    return _db;
  }

  bool _inReadTx = false;

  /// Runs [body] inside ONE read transaction, so every chunked query in it
  /// sees the same snapshot (a writer committing between chunks is not seen).
  T _readSnapshot<T>(T Function() body) {
    _ensureCurrent();
    _db.execute('BEGIN');
    _inReadTx = true;
    try {
      return body();
    } finally {
      _inReadTx = false;
      _db.execute('COMMIT');
    }
  }

  /// [ids] in chunks of at most 900 (under SQLite's bound-parameter limit).
  static Iterable<List<int>> _chunks(List<int> ids) sync* {
    for (var i = 0; i < ids.length; i += 900) {
      yield ids.sublist(i, i + 900 > ids.length ? ids.length : i + 900);
    }
  }

  /// Runs [sql] on the current connection (reopened first if the DB changed).
  List<List<Object?>> _select(String sql, [List<Object?> params = const []]) {
    if (!_inReadTx) _ensureCurrent();
    return _db.select(sql, params);
  }

  String get _contentCol => splitContent ? 'lc.content' : 'l.content';
  String get _contentJoin => splitContent ? ' LEFT JOIN line_content lc ON lc.id = l.id' : '';

  /// Decide by runtime value type, never via SQL (SQLite coerces blobs).
  ///
  /// A string starting "KLUv" is decoded only when it is valid base64 AND
  /// carries a valid zstd frame header; otherwise it is the text it claims to
  /// be. A frame that fails (missing dictionary, bad data) and malformed UTF-8
  /// raise a [FormatException] naming [lineId] (issue #8).
  String decode(Object? v, [int? lineId]) {
    final s = _decodeRaw(v, lineId);
    return s.startsWith('\uFEFF') ? s.substring(1) : s; // one leading BOM (issue #13)
  }

  String _decodeRaw(Object? v, int? lineId) {
    if (v == null) return '';
    if (v is String) {
      if (!compressed || v.length < 8 || !v.startsWith('KLUv')) return v;
      final Uint8List frame;
      try {
        frame = base64.decode(v);
        zstdFrameDictionaryId(frame);
      } on FormatException {
        return v; // not base64, or no frame header: genuinely text
      }
      return _decodeFrame(frame, lineId);
    }
    if (v is Uint8List) {
      if (!compressed) throw StateError('line ${lineId ?? '?'}: blob content but no zstd_dict');
      return _decodeFrame(v, lineId);
    }
    return v.toString();
  }

  String _decodeFrame(Uint8List frame, int? lineId) {
    final Uint8List bytes;
    try {
      bytes = _db.decodeFrame(frame);
    } on FormatException catch (e) {
      throw FormatException('line ${lineId ?? '?'}: compressed content cannot be decoded: ${e.message}');
    }
    try {
      return utf8.decode(bytes);
    } on FormatException catch (e) {
      throw FormatException('line ${lineId ?? '?'}: content is not valid UTF-8: ${e.message}');
    }
  }

  /// [raw] (a row of line [lineId], or the note body of virtual line
  /// [lineId]) decoded. Throws like [decode], naming the line id.
  String lineText(int lineId, Object? raw) => decode(raw, lineId);

  /// The body of virtual line [id] ([_textCols]); null when there is no such note.
  List<Object?>? _noteBody(int id) {
    final src = noteSourceOf(id)!;
    final rs = !hasNotes
        ? null
        : _select('SELECT ${_textCols('n.body')} FROM line_note n JOIN line l ON l.id = n.lineId WHERE n.lineId = ? AND n.noteIndex = ?', [src.sourceLineId, src.noteIndex]);
    return rs == null || rs.isEmpty ? null : rs.first;
  }

  /// The note text of virtual line ids (search path: unreadable recorded, or
  /// thrown with [strict]); absent when missing.
  /// One statement per chunk of distinct source lines (IN-list, as C#
  /// `FetchNotes`), never one query per note.
  Map<int, String> _noteTexts(Iterable<int> ids, bool strict) {
    final out = <int, String>{};
    if (!hasNotes) return out;
    final wanted = <int>{};
    final sourceLines = <int>{};
    for (final id in ids) {
      final src = noteSourceOf(id);
      if (src == null || !wanted.add(id)) continue;
      sourceLines.add(src.sourceLineId);
    }
    for (final chunk in _chunks(sourceLines.toList())) {
      final rs = _select(
          'SELECT n.lineId, ${_intCol('n.noteIndex')}, ${_textCols('n.body')} FROM line_note n JOIN line l ON l.id = n.lineId'
          ' WHERE n.lineId IN (${List.filled(chunk.length, '?').join(',')})',
          chunk);
      for (final r in rs) {
        final lineId = r[0] as int, noteIndex = r[1] as int? ?? -1;
        if (lineId < 0 || lineId > maxNoteSourceLineId || noteIndex < 0 || noteIndex > maxNoteIndex) continue;
        final id = noteLineId(lineId, noteIndex);
        if (!wanted.contains(id)) continue;
        final t = strict ? lineText(id, _stored(id, r[2], r[3])) : _lenientText(id, r[2], r[3]);
        if (t != null) out[id] = t;
      }
    }
    return out;
  }

  /// The `line_note` rows of real lines (an index of lines of parts):
  /// one statement per chunk of line ids, each line's rows in `noteIndex`
  /// order. A row that cannot be decoded is left out and recorded in
  /// [unreadableLineIds] (under its virtual line id; without a readable
  /// `noteIndex` there is none: under its source line's).
  @override
  Map<int, List<LineNote>> lineNoteRows(Iterable<int> lineIds) {
    final out = <int, List<LineNote>>{};
    if (!hasNotes) return out;
    final ids = {for (final id in lineIds) if (!isVirtualId(id) && id >= 0 && id <= maxNoteSourceLineId) id}.toList();
    for (final chunk in _chunks(ids)) {
      final rs = _select(
          'SELECT n.lineId, ${_intCol('n.noteIndex')}, ${_intCol('n.charPos')}, ${_intCol('n.hasMarker')},'
          " typeof(n.charPos) IN ('integer', 'null') AND typeof(n.hasMarker) IN ('integer', 'null'),"
          ' ${_textCols('n.body')} FROM line_note n JOIN line l ON l.id = n.lineId'
          ' WHERE n.lineId IN (${List.filled(chunk.length, '?').join(',')}) ORDER BY n.lineId, n.noteIndex',
          chunk);
      for (final r in rs) {
        final lineId = r[0] as int, noteIndex = r[1] as int?;
        if (noteIndex == null) {
          unreadableLineIds.add(lineId);
          continue;
        }
        if (noteIndex < 0 || noteIndex > maxNoteIndex) continue;
        final id = noteLineId(lineId, noteIndex);
        if (r[4] != 1) {
          unreadableLineIds.add(id);
          continue;
        }
        final t = _lenientText(id, r[5], r[6]);
        if (t != null) (out[lineId] ??= []).add(LineNote((r[2] as int?) ?? -1, ((r[3] as int?) ?? 0) != 0, t));
      }
    }
    return out;
  }

  /// [lineTexts] as an index of lines of parts (`IndexOptions.textParts`)
  /// reads them: each real line with its notes laid out as Otzaria's
  /// ([otzariaNoteLayout], the index builder's rule). The texts a synchronous
  /// host passes to such an index's checks (counts, snippets).
  Map<int, String> lineTextsWithNotes(Iterable<int> ids) => _withNotes(lineTexts(ids));

  /// [snippetTexts] with each line's text as [lineTextsWithNotes] reads it
  /// (the neighbour context stays the plain lines).
  Map<int, SnippetText> snippetTextsWithNotes(Iterable<int> lineIds, Iterable<int> shortLineIds) {
    final read = snippetTexts(lineIds, shortLineIds);
    final texts = _withNotes({for (final e in read.entries) e.key: e.value.text});
    return {
      for (final e in read.entries) e.key: SnippetText(e.value.lineId, texts[e.key]!, e.value.before, e.value.after),
    };
  }

  Map<int, String> _withNotes(Map<int, String> texts) {
    // every real line: its markers leave the line even without notes
    final real = [for (final id in texts.keys) if (!isVirtualId(id)) id];
    final rows = hasNotes ? lineNoteRows(real) : const <int, List<LineNote>>{};
    for (final id in real) {
      texts[id] = otzariaNoteLayout(texts[id]!, rows[id]);
    }
    return texts;
  }

  /// [lineText] of a value [_textCols] read, that records an unreadable row in [unreadableLineIds] and
  /// returns null instead of throwing (search path).
  String? _lenientText(int lineId, Object? type, Object? bytes) {
    try {
      return lineText(lineId, _stored(lineId, type, bytes));
    } catch (_) {
      // any decode failure (base64, zstd, UTF-8, missing dictionary) is an unreadable row
      unreadableLineIds.add(lineId);
    }
    return null;
  }

  /// One line's text (a virtual id: its note body), tri-state: found,
  /// missing (no text row) or unreadable (the error names the line id).
  LineRead readLine(int lineId) {
    final List<Object?> row;
    if (isVirtualId(lineId)) {
      final body = _noteBody(lineId);
      if (body == null) return const LineRead.missing();
      row = body;
    } else {
      final rs = _select(
          'SELECT ${_textCols('content')} FROM ${splitContent ? 'line_content' : 'line'} WHERE id = ?', [lineId]);
      if (rs.isEmpty) return const LineRead.missing();
      row = rs.first;
    }
    try {
      return LineRead.found(lineText(lineId, _stored(lineId, row[0], row[1])));
    } on FormatException catch (e) {
      return LineRead.unreadable(e);
    } on StateError catch (e) {
      return LineRead.unreadable(e);
    }
  }

  /// The ids of the books flagged `book.isBaseBook` (the relevance order
  /// puts them first within a tier, issue #6). Empty without the column.
  Set<int> baseBooks() {
    if (!_hasColumn(connection, 'book', 'isBaseBook')) return {};
    return {for (final r in _select('SELECT id FROM book WHERE isBaseBook = 1')) r[0] as int};
  }

  /// Book ids in catalog order: categories by (orderIndex<0, orderIndex),
  /// in each folder its base books first, then subfolders, then the rest
  /// (books by orderIndex). Books outside the tree go last.
  @override
  List<int> catalogBookOrder() {
    final hasCatOrder = _hasColumn(connection, 'category', 'orderIndex');
    final hasBase = _hasColumn(connection, 'book', 'isBaseBook');
    final cats = _select('SELECT id, parentId FROM category ORDER BY level'
        '${hasCatOrder ? ', CASE WHEN orderIndex < 0 THEN 1 ELSE 0 END, orderIndex' : ''}');
    final known = {for (final r in cats) r[0] as int};
    final children = <int, List<int>>{};
    final roots = <int>[];
    for (final r in cats) {
      final p = r[1] as int?;
      if (p != null && known.contains(p)) {
        (children[p] ??= []).add(r[0] as int);
      } else {
        roots.add(r[0] as int);
      }
    }
    final books = <int, List<(int, bool)>>{};
    final orphans = <int>[];
    for (final r in _select('SELECT id, categoryId, ${hasBase ? 'isBaseBook' : '0'} AS b FROM book ORDER BY orderIndex, id')) {
      final c = r[1] as int?;
      final e = (r[0] as int, (r[2] as int? ?? 0) != 0);
      if (c != null && known.contains(c)) {
        (books[c] ??= []).add(e);
      } else {
        orphans.add(e.$1);
      }
    }
    final order = <int>[];
    void walk(int c) {
      final own = books[c] ?? const [];
      order.addAll([for (final b in own) if (b.$2) b.$1]);
      for (final ch in children[c] ?? const <int>[]) {
        walk(ch);
      }
      order.addAll([for (final b in own) if (!b.$2) b.$1]);
    }

    roots.forEach(walk);
    order.addAll(orphans);
    if (!hasNotes) return order;
    // issue #13: each book's notes book right after it
    final withNotes = booksWithNotes();
    return [
      for (final b in order) ...[b, if (withNotes.contains(b)) notesBookId(b)]
    ];
  }

  /// Real book ids that have `line_note` rows (empty without the table).
  Set<int> booksWithNotes() => !hasNotes
      ? {}
      : {
          for (final r in _select('SELECT DISTINCT ${_intCol('l.bookId')} FROM line_note n JOIN line l ON l.id = n.lineId'))
            if (r[0] case final int book) book
        };

  /// The index build's loud guard (issue #13): throws, naming the id, when a
  /// real line / book id or a note does not fit the virtual id scheme.
  @override
  void checkNoteIds() {
    if (!hasNotes) return;
    final l = _select('SELECT max(id) FROM line').first[0] as int?;
    final b = _select('SELECT max(id) FROM book').first[0] as int?;
    // a value that is no integer is a row that cannot be decoded, not an id out of range
    final index = _intCol('noteIndex');
    final n = _select('SELECT max(${_intCol('lineId')}), min($index), max($index) FROM line_note').first;
    checkNoteIdLimits(
        maxLineId: l,
        maxBookId: b,
        maxNoteLineId: n[0] as int?,
        minNoteIndex: n[1] as int?,
        maxNoteIdx: n[2] as int?);
  }

  /// How many lines [bookId] feeds (a notes book: its notes).
  @override
  int bookLineCount(int bookId) {
    final src = sourceBookOf(bookId);
    if (src == null) return _select('SELECT COUNT(*) FROM line WHERE bookId = ?', [bookId]).first[0] as int;
    if (!hasNotes) return 0;
    return _select("SELECT COUNT(*) FROM line_note n JOIN line l ON l.id = n.lineId WHERE l.bookId = ? AND typeof(n.noteIndex) = 'integer'", [src])
        .first
        [0] as int;
  }

  /// The source of a hit on a notes line (line id >= 2^52): its source line,
  /// note index and source book; null for a real line.
  ({int sourceLineId, int noteIndex, int sourceBookId})? noteSource(int lineId, int bookId) {
    final s = noteSourceOf(lineId);
    if (s == null) return null;
    return (sourceLineId: s.sourceLineId, noteIndex: s.noteIndex, sourceBookId: sourceBookOf(bookId) ?? -1);
  }

  /// Lines per [bookLines] chunk.
  static const bookLinesChunk = 2000;

  /// Text bytes (UTF-16, 2 per char) per [bookLines] chunk (issue #20): a
  /// chunk stops at this many decoded bytes even before [bookLinesChunk]
  /// lines (at least one line), so a book of huge lines cannot balloon the
  /// feed; the next query's LIMIT shrinks to what fit.
  static const bookLinesChunkBytes = 32000000;

  /// Book [bookId]'s stored text as Otzaria's `libraryBookContentFingerprint`
  /// (otzaria_search_engine 7.2.0) reads it, for the host's textHash (Otzaria's:
  /// seforim_db_sqlite.dart's `bookContentFingerprint`). Null when [dbTitle] is
  /// given and is not the book's title. `rows` in `lineIndex, id` order (a TEXT value's
  /// own bytes, a BLOB frame decoded, NULL empty); with [withNotes] and a `line_note`
  /// table with its five columns, `notes` = its rows in `lineIndex, noteIndex` order.
  ({List<Uint8List> rows, List<({int lineIndex, int charPos, bool hasMarker, String body})> notes})? bookContentRows(
          int bookId,
          {String? dbTitle, bool withNotes = true}) =>
      _readSnapshot(() {
        if (dbTitle != null && _select('SELECT 1 FROM book WHERE id = ? AND title = ?', [bookId, dbTitle]).isEmpty) {
          return null;
        }
        Uint8List value(String type, Uint8List? raw, String where) {
          if (raw == null || type == 'null') return Uint8List(0);
          if (type == 'text') return raw;
          if (type == 'blob') {
            if (!compressed) throw FormatException('$where: a BLOB row in a database without zstd_dict');
            try {
              return _db.decodeFrame(raw);
            } on FormatException catch (e) {
              throw FormatException('$where cannot be decoded: ${e.message}');
            }
          }
          throw FormatException('$where: a row that is neither TEXT nor BLOB');
        }

        final notes = <({int lineIndex, int charPos, bool hasMarker, String body})>[];
        final noteColumns = withNotes
            ? _select("SELECT count(*) FROM pragma_table_info('line_note')"
                " WHERE name IN ('lineId', 'noteIndex', 'charPos', 'hasMarker', 'body')").first[0] as int
            : 0;
        if (noteColumns == 5) {
          for (final r in _select(
              'SELECT l.lineIndex, n.noteIndex, n.charPos, n.hasMarker, typeof(n.body), CAST(n.body AS BLOB)'
              ' FROM line l JOIN line_note n ON n.lineId = l.id WHERE l.bookId = ? ORDER BY l.lineIndex, n.noteIndex',
              [bookId])) {
            final lineIndex = r[0], noteIndex = r[1];
            if (lineIndex is! int || noteIndex is! int || r[4] == 'null') continue;
            final where = 'book $bookId line $lineIndex note $noteIndex';
            final hasMarker = r[3];
            if (hasMarker is! int || (hasMarker != 0 && hasMarker != 1)) throw FormatException('$where has hasMarker $hasMarker, not 0 or 1');
            final bytes = value(r[4] as String, r[5] as Uint8List?, where);
            final String body;
            try {
              // Dart's decoder drops leading BOMs; the old engine kept them
              var at = 0;
              while (at + 2 < bytes.length && bytes[at] == 0xEF && bytes[at + 1] == 0xBB && bytes[at + 2] == 0xBF) {
                at += 3;
              }
              body = '\uFEFF' * (at ~/ 3) + utf8.decode(at == 0 ? bytes : bytes.sublist(at));
            } on FormatException {
              throw FormatException('$where is not valid UTF-8');
            }
            final charPos = r[2];
            notes.add((lineIndex: lineIndex, charPos: charPos is int ? charPos : -1, hasMarker: hasMarker == 1, body: body));
          }
        }
        final rows = [
          for (final (i, r) in _select(
              'SELECT typeof($_contentCol), CAST($_contentCol AS BLOB) FROM line l$_contentJoin'
              ' WHERE l.bookId = ? ORDER BY l.lineIndex, l.id',
              [bookId]).indexed)
            value(r[0] as String, r[1] as Uint8List?, 'book $bookId row $i')
        ];
        return (rows: rows, notes: notes);
      });

  /// One book's lines in reading order; a line whose `lineIndex` is no number
  /// (it cannot be decoded, [lenientBookLines]) has no place in it: after them.
  ///
  /// Read in chunks (keyset on `lineIndex, id`), each one fully read before
  /// it is yielded: no statement or cursor stays open between items, so an
  /// early stop (`take`, `break`, an exception in the consumer) leaks nothing
  /// and a reopen between chunks never closes the DB under a live cursor.
  @override
  Iterable<DbLine> bookLines(int bookId) sync* {
    final src = sourceBookOf(bookId);
    if (src != null) {
      yield* _noteLines(bookId, src);
      return;
    }
    yield* _chunked((after, limit) {
      // the section: `line_toc` (the authoritative map) when the DB has it
      final hasLineToc =
          _select("SELECT 1 FROM sqlite_master WHERE type='table' AND name='line_toc'").isNotEmpty;
      final toc = hasLineToc ? 'COALESCE(lt.tocEntryId, 0)' : 'COALESCE(l.tocEntryId, 0)';
      final tocJoin = hasLineToc ? ' LEFT JOIN line_toc lt ON lt.lineId = l.id' : '';
      final index = after.unplaced ? 'NULL' : _numCol('l.lineIndex');
      return _select(
          'SELECT $index, l.id, 0, l.id, ${_intCol(toc)}, ${_textCols(_contentCol)} FROM line l$_contentJoin$tocJoin'
          ' WHERE l.bookId = ? AND ${after.unplaced ? '$_unplaced AND l.id > ? ORDER BY +l.id' : "l.lineIndex < ''"
              ' AND (l.lineIndex > ? OR (l.lineIndex = ? AND l.id > ?)) ORDER BY l.lineIndex, l.id'} LIMIT $limit',
          after.unplaced ? [bookId, after.id] : [bookId, after.index, after.index, after.id]);
    }, (r) => _fedLine(r[3] as int, bookId, r[0], r[4], r[5], r[6]));
  }

  /// A `lineIndex` that is no number (SQLite orders NULL before every number,
  /// TEXT and BLOB after them).
  static const _unplaced = "(l.lineIndex IS NULL OR l.lineIndex >= '')";

  /// A notes book's lines: every note of [src]'s lines in source order
  /// (lineIndex, line id, noteIndex), as virtual lines (no section). A note
  /// whose `noteIndex` is no integer has no line id: it is not fed, recorded in
  /// [unreadableLineIds] under its source line's ([lenientBookLines]; else thrown).
  Iterable<DbLine> _noteLines(int bookId, int src) sync* {
    if (!hasNotes) return;
    const from = "FROM line_note n JOIN line l ON l.id = n.lineId WHERE l.bookId = ? AND typeof(n.noteIndex)";
    yield* _chunked((after, limit) => _select(
        'SELECT ${after.unplaced ? 'NULL' : _numCol('l.lineIndex')}, l.id, n.noteIndex, ${_textCols('n.body')}'
        " $from = 'integer' AND ${after.unplaced ? '$_unplaced AND (l.id, n.noteIndex) > (?, ?) ORDER BY +l.id' : "l.lineIndex < ''"
            ' AND (l.lineIndex, l.id, n.noteIndex) > (?, ?, ?) ORDER BY l.lineIndex, l.id'}, n.noteIndex LIMIT $limit",
        [src, if (!after.unplaced) after.index, after.id, after.note]),
        (r) => _fedLine(noteLineId(r[1] as int, r[2] as int), bookId, r[0], 0, r[3], r[4]));
    for (final r in _select("SELECT DISTINCT l.id $from <> 'integer'", [src])) {
      if (!lenientBookLines) throw FormatException('line ${r[0]}: the noteIndex of a note is not an integer');
      unreadableLineIds.add(r[0] as int);
    }
  }

  /// The lines of a feed, read in chunks: [read] gives the rows after a place
  /// (columns 0..2 of a row: its lineIndex, line id and note index), first the
  /// rows with a place in reading order, then the `unplaced` ones by id. A chunk
  /// stops at [bookLinesChunkBytes] (issue #20); the rest is read again.
  Iterable<DbLine> _chunked(
      List<List<Object?>> Function(({bool unplaced, num index, int id, int note}) after, int limit) read,
      DbLine Function(List<Object?> row) line) sync* {
    const none = -(1 << 62);
    for (final unplaced in const [false, true]) {
      num index = none;
      var id = none, note = none;
      var limit = bookLinesChunk;
      while (true) {
        final rows = read((unplaced: unplaced, index: index, id: id, note: note), limit);
        final chunk = <DbLine>[];
        var bytes = 0;
        for (final r in rows) {
          index = r[0] as num? ?? none;
          id = r[1] as int;
          note = r[2] as int;
          chunk.add(line(r));
          bytes += 2 * chunk.last.text.length + 64;
          if (bytes >= bookLinesChunkBytes) break;
        }
        final full = chunk.length < rows.length; // stopped by the byte budget
        yield* chunk;
        if (!full && rows.length < limit) break;
        limit = full ? chunk.length : bookLinesChunk;
      }
    }
  }

  /// Texts of the given line ids: id + content only, by primary key from the table that
  /// holds the text (`line_content` on a split database, no join), what verification reads.
  /// A line with no text row is absent (callers read it as empty). A virtual
  /// notes line reads its note body. An unreadable row is absent too and recorded in
  /// [unreadableLineIds]; with [strict] it throws instead (naming the line id).
  @override
  Map<int, String> lineTexts(Iterable<int> ids, {bool strict = false}) {
    final all = ids.toList();
    final out = _noteTexts(all.where(isVirtualId), strict);
    final list = [for (final id in all) if (!isVirtualId(id)) id];
    final table = splitContent ? 'line_content' : 'line';
    for (var i = 0; i < list.length; i += 500) {
      final chunk = list.sublist(i, i + 500 > list.length ? list.length : i + 500);
      final rs = _select(
          'SELECT id, ${_textCols('content')} FROM $table WHERE id IN (${List.filled(chunk.length, '?').join(',')})',
          chunk);
      for (final r in rs) {
        final id = r[0] as int;
        final text = strict ? lineText(id, _stored(id, r[1], r[2])) : _lenientText(id, r[1], r[2]);
        if (text != null) out[id] = text;
      }
    }
    return out;
  }

  /// [lineTexts] of real (not virtual) line ids as UTF-8 bytes, for a check
  /// that reads bytes (a line regex's count): a compressed row is its
  /// decoded frame as it is (no Dart string made), one leading BOM dropped;
  /// a text row is its [lineText] encoded. A frame whose bytes are not
  /// well-formed UTF-8 is left out of the map and its id put in [fallback]
  /// (read it with [lineTexts], which decides it as before). A line with no
  /// text row, or an unreadable one, is absent (recorded as by [lineTexts]).
  Map<int, Uint8List> lineBytes(List<int> ids, Set<int> fallback) {
    final out = <int, Uint8List>{};
    final table = splitContent ? 'line_content' : 'line';
    for (var i = 0; i < ids.length; i += 500) {
      final chunk = ids.sublist(i, i + 500 > ids.length ? ids.length : i + 500);
      final rs = _select(
          'SELECT id, ${_textCols('content')} FROM $table WHERE id IN (${List.filled(chunk.length, '?').join(',')})', chunk);
      for (final r in rs) {
        final id = r[0] as int;
        if (r[1] == 'blob' && compressed) {
          final Uint8List bytes;
          try {
            bytes = _db.decodeFrame(r[2] as Uint8List? ?? Uint8List(0));
          } on FormatException {
            unreadableLineIds.add(id);
            continue;
          }
          if (!isWellFormedUtf8(bytes)) {
            fallback.add(id);
            continue;
          }
          final bom = bytes.length >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF;
          out[id] = bom ? Uint8List.sublistView(bytes, 3) : bytes;
          continue;
        }
        final text = _lenientText(id, r[1], r[2]);
        if (text != null) out[id] = utf8.encode(text);
      }
    }
    return out;
  }

  /// How many lines per side a SHORT snippet's context reaches (same book
  /// only); KitveiHakodesh Core's `SnippetNeighbourLineRadius`.
  static const snippetNeighbourLineRadius = 2;

  /// Core's `FetchSnippetTexts`: the snippet texts of the given lines in ONE
  /// statement per chunk. Plain ids ([lineIds]) are read by primary key from
  /// the table that holds the text; [shortLineIds] also get their non-empty
  /// same-book neighbours within [snippetNeighbourLineRadius], each side
  /// joined by single spaces in document order (plain context, never located).
  /// A line with no text row is absent. A virtual notes line is its note
  /// alone. An unreadable row (each neighbour checked by its OWN line id) is
  /// read as empty and recorded in [unreadableLineIds].
  @override
  Map<int, SnippetText> snippetTexts(Iterable<int> lineIds, Iterable<int> shortLineIds) {
    // a notes line is its note alone: no neighbour context
    final notes = _noteTexts({...lineIds, ...shortLineIds}.where(isVirtualId), false);
    final shortSet = shortLineIds.where((id) => !isVirtualId(id)).toSet();
    final plain = [for (final id in lineIds) if (!shortSet.contains(id) && !isVirtualId(id)) id];
    final shorts = shortSet.toList();
    final texts = <int, String>{};
    final before = <int, Map<int, String>>{};
    final after = <int, Map<int, String>>{};
    const perStatement = 997; // under SQLite's 999 variables: the radius is bound twice
    var p = 0, q = 0;
    while (p < plain.length || q < shorts.length) {
      final plainCount = perStatement < plain.length - p ? perStatement : plain.length - p;
      final rest = perStatement - plainCount;
      final shortCount = rest < shorts.length - q ? rest : shorts.length - q;
      final parts = <String>[];
      final params = <Object?>[];
      if (plainCount > 0) {
        parts.add('SELECT id, 0, id, ${_textCols('content')} FROM ${splitContent ? 'line_content' : 'line'}'
            ' WHERE id IN (${List.filled(plainCount, '?').join(',')})');
        params.addAll(plain.sublist(p, p + plainCount));
      }
      if (shortCount > 0) {
        // the content join must come AFTER this JOIN's own ON clause
        // (a `lineIndex` that is no integer has no place: no neighbour of it)
        parts.add('SELECT m.id, CASE WHEN n.id = m.id THEN 0 ELSE n.lineIndex - m.lineIndex END, n.id, ${_textCols(splitContent ? 'lc.content' : 'n.content')}'
            ' FROM line m JOIN line n ON n.bookId = m.bookId'
            ' AND n.lineIndex BETWEEN m.lineIndex - ? AND m.lineIndex + ?'
            ' AND (n.id = m.id OR (n.lineIndex <> m.lineIndex'
            " AND typeof(n.lineIndex) = 'integer' AND typeof(m.lineIndex) = 'integer'))"
            '${splitContent ? ' LEFT JOIN line_content lc ON lc.id = n.id' : ''}'
            ' WHERE m.id IN (${List.filled(shortCount, '?').join(',')})');
        params
          ..add(snippetNeighbourLineRadius)
          ..add(snippetNeighbourLineRadius)
          ..addAll(shorts.sublist(q, q + shortCount));
      }
      p += plainCount;
      q += shortCount;
      for (final r in _select(parts.join(' UNION ALL '), params)) {
        final id = r[0] as int;
        final delta = r[1] as int;
        final text = _lenientText(r[2] as int, r[3], r[4]) ?? '';
        if (delta == 0) {
          texts[id] = text;
          continue;
        }
        if (text.isEmpty) continue; // empty neighbours are skipped, not joined
        (delta < 0 ? before : after).putIfAbsent(id, () => {})[delta] = text;
      }
    }
    // a short line without a number for its `lineIndex` matched no range above
    final rest = [for (final id in shorts) if (!texts.containsKey(id)) id];
    if (rest.isNotEmpty) texts.addAll(lineTexts(rest));
    String side(Map<int, String>? m) {
      if (m == null) return '';
      final keys = m.keys.toList()..sort();
      return [for (final k in keys) m[k]!].join(' ');
    }

    return {
      for (final e in texts.entries) e.key: SnippetText(e.key, e.value, side(before[e.key]), side(after[e.key])),
      for (final e in notes.entries) e.key: SnippetText(e.key, e.value, '', ''),
    };
  }

  /// Each line's section (TOC entry) for grouping, straight from the DB: the
  /// engine only returns line ids. `line_toc` is the authoritative map
  /// (`line.tocEntryId` is NULL for most lines). Lines without one are absent.
  @override
  Map<int, int> sectionsOf(Iterable<int> ids) => _readSnapshot(() {
        final hasLineToc =
            _select("SELECT 1 FROM sqlite_master WHERE type='table' AND name='line_toc'").isNotEmpty;
        final out = <int, int>{};
        for (final chunk in _chunks(ids.toList())) {
          final marks = List.filled(chunk.length, '?').join(',');
          final rs = _select(
              hasLineToc
                  ? 'SELECT lineId, ${_intCol('tocEntryId')} FROM line_toc WHERE lineId IN ($marks)'
                  : 'SELECT id, ${_intCol('tocEntryId')} FROM line WHERE tocEntryId IS NOT NULL AND id IN ($marks)',
              chunk);
          for (final r in rs) {
            if (r[1] case final int section) out[r[0] as int] = section;
          }
        }
        return out;
      });

  /// Where each line sits: its book and its `lineIndex` (the host opens the
  /// book at that line). A notes line (issue #13) sits in its virtual notes
  /// book at its note index. Unknown ids are absent, and a line whose book id
  /// is no integer; a `lineIndex` that is no integer reads as 0, as it is fed.
  @override
  Map<int, LineLocation> lineLocations(Iterable<int> ids) {
    final list = ids.toList();
    if (list.isEmpty) return {};
    final real = <int>{for (final id in list) isVirtualId(id) ? noteSourceOf(id)!.sourceLineId : id}.toList();
    final rows = _readSnapshot(() => {
          for (final chunk in _chunks(real))
            for (final r in _select(
                'SELECT id, ${_intCol('bookId')}, ${_intCol('lineIndex')} FROM line WHERE id IN (${List.filled(chunk.length, '?').join(',')})',
                chunk))
              if (r[1] case final int book) r[0] as int: (bookId: book, lineIndex: r[2] as int? ?? 0),
        });
    final out = <int, LineLocation>{};
    for (final id in list) {
      if (isVirtualId(id)) {
        final src = noteSourceOf(id)!;
        final r = rows[src.sourceLineId];
        if (r != null) out[id] = (bookId: notesBookId(r.bookId), lineIndex: src.noteIndex);
      } else if (rows[id] case final r?) {
        out[id] = r;
      }
    }
    return out;
  }

  /// heRef of line ids, read in chunks of at most 900 ids inside one read
  /// transaction (one snapshot for every chunk). One that cannot be decoded is empty.
  @override
  Map<int, String> heRefs(Iterable<int> ids) {
    final list = ids.toList();
    if (list.isEmpty) return {};
    // a notes line shows its source line's ref
    final src = {for (final id in list) if (isVirtualId(id)) id: noteSourceOf(id)!.sourceLineId};
    final real = {for (final id in list) isVirtualId(id) ? src[id]! : id}.toList();
    final refs = _readSnapshot(() => {
          for (final chunk in _chunks(real))
            for (final r in _select(
                'SELECT id, ${_bytesCol('heRef')} FROM line WHERE id IN (${List.filled(chunk.length, '?').join(',')})', chunk))
              r[0] as int: _textOf(r[1]),
        });
    return {
      for (final id in list)
        if (refs[src[id] ?? id] case final r?) id: r,
    };
  }

  /// Each line's TOC path ([TocPathSource]): its entry (`line_toc`, the
  /// authoritative map, else `line.tocEntryId`) and the entry's parents
  /// (`tocEntry.parentId`), each one's text (`tocText` by `textId`), root
  /// first, joined with ", ". Windowed: the lines asked, in chunks, and their
  /// entries' parents level by level, inside one read transaction. An entry's
  /// text that cannot be decoded is left out of the path, as an empty one is.
  @override
  Map<int, String> tocPaths(Iterable<int> ids) {
    final list = ids.toList();
    if (list.isEmpty) return {};
    final src = {for (final id in list) if (isVirtualId(id)) id: noteSourceOf(id)!.sourceLineId};
    final real = {for (final id in list) src[id] ?? id}.toList();
    final paths = _readSnapshot(() {
      final c = _db;
      final hasLineToc = _select("SELECT 1 FROM sqlite_master WHERE type='table' AND name='line_toc'").isNotEmpty;
      if (!_hasColumn(c, 'tocEntry', 'parentId')) return const <int, String>{};
      final textCol = _hasColumn(c, 'tocEntry', 'textId') && _select("SELECT 1 FROM sqlite_master WHERE type='table' AND name='tocText'").isNotEmpty
          ? 't.text'
          : _hasColumn(c, 'tocEntry', 'text')
              ? 'e.text'
              : null;
      if (textCol == null) return const <int, String>{};
      final join = textCol == 't.text' ? ' LEFT JOIN tocText t ON t.id = e.textId' : '';
      final entryOf = <int, int>{};
      for (final chunk in _chunks(real)) {
        final marks = List.filled(chunk.length, '?').join(',');
        for (final r in _select(
            hasLineToc
                ? 'SELECT lineId, ${_intCol('tocEntryId')} FROM line_toc WHERE lineId IN ($marks)'
                : 'SELECT id, ${_intCol('tocEntryId')} FROM line WHERE tocEntryId IS NOT NULL AND id IN ($marks)',
            chunk)) {
          if (r[1] case final int entry) entryOf[r[0] as int] = entry;
        }
      }
      // the entries and their parents, level by level
      final entries = <int, (int?, String)>{};
      var want = entryOf.values.toSet();
      while (want.isNotEmpty) {
        final next = <int>{};
        for (final chunk in _chunks(want.toList())) {
          for (final r in _select(
              'SELECT e.id, ${_intCol('e.parentId')}, ${_bytesCol(textCol)} FROM tocEntry e$join WHERE e.id IN (${List.filled(chunk.length, '?').join(',')})',
              chunk)) {
            final parent = r[1] as int?;
            entries[r[0] as int] = (parent, _textOf(r[2]).trim());
            if (parent != null && !entries.containsKey(parent)) next.add(parent);
          }
        }
        want = next.difference(entries.keys.toSet());
      }
      final memo = <int, String>{};
      String path(int entry) => memo[entry] ??= () {
            final parts = <String>[];
            final seen = <int>{};
            int? at = entry;
            while (at != null && seen.add(at)) {
              final e = entries[at];
              if (e == null) break;
              if (e.$2.isNotEmpty) parts.add(e.$2);
              at = e.$1;
            }
            return parts.reversed.join(', ');
          }();
      return {
        for (final e in entryOf.entries)
          if (path(e.value) case final p when p.isNotEmpty) e.key: p
      };
    });
    return {
      for (final id in list)
        if (paths[src[id] ?? id] case final p?) id: p,
    };
  }

  /// Book titles; a notes book is titled with the Hebrew word for notes + its
  /// book's title (issue #13). A title that cannot be decoded is empty.
  @override
  Map<int, String> bookTitles() {
    final out = {for (final r in _select('SELECT id, ${_bytesCol('title')} FROM book')) r[0] as int: _textOf(r[1])};
    for (final b in booksWithNotes()) {
      out[notesBookId(b)] = '$notesTitlePrefix ${out[b] ?? b}';
    }
    return out;
  }

  /// The notes book title prefix (the Hebrew word for notes).
  static const notesTitlePrefix = '\u05D4\u05E2\u05E8\u05D5\u05EA';

  /// Book ids whose title, or an ancestor category's title, contains [needle].
  Set<int> booksMatching(String needle) {
    final rs = _select('''
      SELECT b.id FROM book b WHERE b.title LIKE ?1
      UNION SELECT b.id FROM book b
        JOIN category_closure cc ON cc.descendantId = b.categoryId
        JOIN category c ON c.id = cc.ancestorId WHERE c.title LIKE ?1''', ['%$needle%']);
    return {for (final r in rs) r[0] as int};
  }

  /// Each book's `contentHash`; one that is no integer reads as 0, like none.
  @override
  Map<int, int>? bookContentHashes() => _readSnapshot(() {
        final has = _hasColumn(_db, 'book', 'contentHash');
        if (!has) return null;
        return {
          for (final r in _select('SELECT id, ${_intCol('contentHash')} FROM book')) r[0] as int: (r[1] as int?) ?? 0
        };
      });

  @override
  Map<int, int> bookLineCounts() => _readSnapshot(() {
        final counts = {
          for (final r in _select('SELECT bookId, COUNT(*) AS n FROM line GROUP BY bookId'))
            r[0] as int: r[1] as int
        };
        if (hasNotes) {
          for (final r in _select(
              "SELECT l.bookId AS b, COUNT(*) AS n FROM line_note n JOIN line l ON l.id = n.lineId WHERE typeof(n.noteIndex) = 'integer' GROUP BY l.bookId")) {
            counts[notesBookId(r[0] as int)] = r[1] as int;
          }
        }
        return counts;
      });

  int countLines() => _select('SELECT COUNT(*) FROM line').first[0] as int;

  /// File identity, stored as the index payload to detect a replaced DB.
  @override
  String fingerprint() {
    final s = File(path).statSync();
    return '${s.size}|${s.modified.toUtc().toIso8601String()}';
  }

  /// Closes the connection, statements and codec; idempotent.
  @override
  void close() {
    if (_closed) return;
    _closed = true;
    _closeHandles();
  }

  void _closeHandles() => _db.close();
}

/// One opening of the database: connection, schema probe, decoder, file stamp.
class _Open {
  _Open(this.db, this.split, this.compressed, this.stamp, this.dataVersion, this.notes);
  final SeforimSqlConnection db;
  final bool split, compressed;
  final String stamp;
  final int dataVersion;
  final bool notes;
}

/// True when [b] is well-formed UTF-8 (no overlong forms, surrogates or
/// code points past U+10FFFF): decoding it and encoding the text again
/// gives the same bytes.
bool isWellFormedUtf8(Uint8List b) {
  final n = b.length;
  var i = 0;
  while (i < n) {
    final c = b[i];
    if (c < 0x80) {
      i++;
      continue;
    }
    bool cont(int j) => j < n && (b[j] & 0xC0) == 0x80;
    if (c >= 0xC2 && c <= 0xDF) {
      if (!cont(i + 1)) return false;
      i += 2;
    } else if (c >= 0xE0 && c <= 0xEF) {
      if (!cont(i + 1) || !cont(i + 2)) return false;
      final d = b[i + 1];
      if ((c == 0xE0 && d < 0xA0) || (c == 0xED && d > 0x9F)) return false;
      i += 3;
    } else if (c >= 0xF0 && c <= 0xF4) {
      if (!cont(i + 1) || !cont(i + 2) || !cont(i + 3)) return false;
      final d = b[i + 1];
      if ((c == 0xF0 && d < 0x90) || (c == 0xF4 && d > 0x8F)) return false;
      i += 4;
    } else {
      return false;
    }
  }
  return true;
}
