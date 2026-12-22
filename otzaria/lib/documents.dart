import 'dart:convert';
import 'dart:ffi';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

import 'index.dart' show SearchCancelToken;
import 'native.dart';

/// What [DocumentsIndex.info] returns.
final class DocumentsInfo {
  const DocumentsInfo(this.spec, this.numDocs, this.payload);

  /// The schema spec the index was created with.
  final Map<String, Object?> spec;

  /// How many documents the latest view holds.
  final int numDocs;

  /// The latest commit's payload (null = none).
  final String? payload;
}

/// A column or a term's positions over every match: [counts]`[i]` values
/// belong to match `i`, laid one after another in [values].
final class MatchValues<T extends List<int>> {
  const MatchValues(this.counts, this.values);
  final Uint32List counts;
  final T values;
}

/// A generic documents index over a schema the host declares: the engine
/// knows no field names; queries, columns and positions name the fields.
///
/// Native memory is released by [close], or by a finalizer if the object is
/// garbage-collected first.
final class DocumentsIndex implements Finalizable {
  DocumentsIndex._(this._handle) {
    _n.docsCloseFinalizer.attach(this, _handle, detach: this);
  }

  static SeforimNative get _n => SeforimNative.instance;
  Pointer<Void> _handle;

  Pointer<Void> get _h {
    if (_handle == nullptr) throw StateError('the documents index is closed');
    return _handle;
  }

  /// Creates a fresh index in [directory], WIPING it. [schemaSpec] =
  /// `{"fields": [{"name", "type", "indexed", "fast", "stored", "positions",
  /// "tokenizer"}], "roles": {role: field}}`; types `u64`, `i64`, `f64`,
  /// `text`, `facet`, `bytes`; roles `key`, `sort` (the index sort key),
  /// `group`, `scope`, `flags`, `text`.
  static DocumentsIndex create(String directory, Map<String, Object?> schemaSpec) {
    return using((a) {
      final (d, dl) = utf8Native(directory, a);
      final (s, sl) = utf8Native(jsonEncode(schemaSpec), a);
      return DocumentsIndex._(_n.checkPtr(_n.docsCreate(d, dl, s, sl)));
    });
  }

  /// Opens an existing index with the schema it was created with.
  static DocumentsIndex open(String directory) {
    return using((a) {
      final (d, dl) = utf8Native(directory, a);
      return DocumentsIndex._(_n.checkPtr(_n.docsOpen(d, dl)));
    });
  }

  /// Opens an index READ-ONLY (C ABI 70), for a directory that belongs to
  /// another program: no writer (it throws), nothing written.
  static DocumentsIndex openReadOnly(String directory) {
    return using((a) {
      final (d, dl) = utf8Native(directory, a);
      return DocumentsIndex._(_n.checkPtr(_n.docsOpenEx(d, dl, 1)));
    });
  }

  /// The schema spec, the document count and the latest commit's payload.
  DocumentsInfo info() {
    final j = jsonDecode(_n.takeString(_n.docsInfo(_h))) as Map<String, dynamic>;
    return DocumentsInfo(
        (j['spec'] as Map).cast<String, Object?>(), (j['num_docs'] as num).toInt(), j['payload'] as String?);
  }

  /// Shows the latest commit (another process's too) to the searches that
  /// start after it.
  void reload() => _n.checkStatus(_n.docsReload(_h));

  /// True when the last commit on disk is not this index's snapshot (cheap;
  /// reloads nothing).
  bool get changed {
    final r = _n.docsChanged(_h);
    if (r < 0) throw _n.error();
    return r == 1;
  }

  /// Reloads only when [changed]; true when it did.
  bool reloadIfChanged() {
    final r = _n.docsReloadIfChanged(_h);
    if (r < 0) throw _n.error();
    return r == 1;
  }

  /// Opens the index's one writer. [heapBytes] = the indexing memory budget
  /// (at least 15 MB per thread); [threads] 0 = the engine's choice.
  DocumentsWriter writer({int heapBytes = 50000000, int threads = 1}) =>
      DocumentsWriter._(_n.checkPtr(_n.docsWriterOpen(_h, heapBytes, threads)));

  /// Runs the query tree [query] and returns EVERY match (no cap), in index
  /// order (segment, then document: the sort key's order inside a segment).
  ///
  /// Nodes, by `"type"`: `all`; `term {field, value}`; `terms {field,
  /// values}`; `prefix {field, value}`; `wildcard {field, pattern}`; `regex
  /// {field, pattern}`; `fuzzy {field, value, distance, transposition,
  /// prefix, max_expansions, expansion_rank}` (the last two optional: one cap
  /// over the whole index, kept by `edits` or by Lucene's
  /// `relative_similarity`, which also drops terms of similarity <= 0); `range {field, min, max}`; `bool {must, should, must_not}`;
  /// `const {query, score}`; `boost {query, boost}`.
  ///
  /// [fast] = the fast fields read per match (columns, by their index here);
  /// [positions] = the terms whose positions are read per match (by their
  /// index here); [presence] = the terms whose presence is read per match as
  /// a bit set (see [DocumentMatches.presence]); [flags] = sub-queries whose
  /// match is read per match as a bit set (see [DocumentMatches.flags]);
  /// [scores] = compute scores. Cancelling [cancel] stops the search (checked
  /// per segment and every 4096 docs) with a [SearchCancelledException].
  /// Free the result with
  /// [DocumentMatches.free].
  DocumentMatches search(
    Map<String, Object?> query, {
    List<String> fast = const [],
    List<({String field, Object value})> positions = const [],
    List<({String field, Object value})> presence = const [],
    List<Map<String, Object?>> flags = const [],
    bool scores = false,
    SearchCancelToken? cancel,
  }) {
    final request = jsonEncode({
      'fast': fast,
      'positions': [
        for (final p in positions) {'field': p.field, 'value': p.value}
      ],
      'presence': [
        for (final p in presence) {'field': p.field, 'value': p.value}
      ],
      'flags': flags,
      'scores': scores,
    });
    return using((a) {
      final (q, ql) = utf8Native(jsonEncode(query), a);
      final (r, rl) = utf8Native(request, a);
      final m = _n.checkPtr(_n.docsSearch(_h, q, ql, r, rl, cancel?.handle ?? nullptr));
      return DocumentMatches._(this, m, List.unmodifiable(fast), positions.length);
    });
  }

  /// A text field's terms starting with [prefix], in dictionary order, each
  /// with its document count (summed over segments; a deleted document
  /// counts until a merge). [limit] 0 = all.
  List<(String, int)> terms(String field, String prefix, {int limit = 0}) {
    return using((a) {
      final (f, fl) = utf8Native(field, a);
      final (p, pl) = utf8Native(prefix, a);
      final json = _n.takeString(_n.docsTerms(_h, f, fl, p, pl, limit));
      return [
        for (final t in jsonDecode(json) as List) ((t as List)[0] as String, (t[1] as num).toInt())
      ];
    });
  }

  /// Frees the index handle. Its writers and matches stay usable, except
  /// [DocumentMatches.document].
  void close() {
    if (_handle == nullptr) return;
    _n.docsCloseFinalizer.detach(this);
    _n.docsClose(_handle);
    _handle = nullptr;
  }
}

/// Adds, deletes and commits documents. Not thread-safe; one per index.
final class DocumentsWriter implements Finalizable {
  DocumentsWriter._(this._handle) {
    _n.docsWriterCloseFinalizer.attach(this, _handle, detach: this);
  }

  static SeforimNative get _n => SeforimNative.instance;
  Pointer<Void> _handle;

  Pointer<Void> get _h {
    if (_handle == nullptr) throw StateError('the documents writer is closed');
    return _handle;
  }

  /// Adds documents, each `{field: value | [values]}`. Text: a string (the
  /// field's tokenizer splits it) or `{"text", "tokens": [{"text",
  /// "position"}]}` (tokenized by the host). Bytes: base64. Facet: `/a/b`.
  /// Returns how many were added; on an error the documents before the
  /// failing one stay added until a [rollback].
  int add(List<Map<String, Object?>> docs) {
    return using((a) {
      final (j, jl) = utf8Native(jsonEncode(docs), a);
      final n = _n.docsWriterAdd(_h, j, jl);
      if (n < 0) throw _n.error();
      return n;
    });
  }

  /// Deletes every document matching the query tree [query] (see
  /// [DocumentsIndex.search]); `{"type": "all"}` deletes everything.
  void delete(Map<String, Object?> query) {
    using((a) {
      final (j, jl) = utf8Native(jsonEncode(query), a);
      _n.checkStatus(_n.docsWriterDelete(_h, j, jl));
    });
  }

  /// Commits, with an optional [payload] stored atomically with the commit,
  /// and shows the commit to new searches.
  void commit({String? payload}) {
    if (payload == null) {
      _n.checkStatus(_n.docsWriterCommit(_h, nullptr, 0));
      return;
    }
    using((a) {
      final (p, pl) = utf8Native(payload, a);
      _n.checkStatus(_n.docsWriterCommit(_h, p, pl));
    });
  }

  /// Drops everything added or deleted since the last commit.
  void rollback() => _n.checkStatus(_n.docsWriterRollback(_h));

  /// Merges the committed segments into one, purging deleted documents.
  void merge() => _n.checkStatus(_n.docsWriterMerge(_h));

  /// Closes the writer (uncommitted changes are dropped).
  void close() {
    if (_handle == nullptr) return;
    _n.docsWriterCloseFinalizer.detach(this);
    _n.docsWriterClose(_handle);
    _handle = nullptr;
  }
}

/// Every match of one [DocumentsIndex.search], with the columns, term
/// positions and scores it asked for. Free with [free].
final class DocumentMatches implements Finalizable {
  DocumentMatches._(this._index, this._handle, this.fast, this.positionTerms) : count = _n.docsMatchesCount(_handle) {
    _n.docsMatchesFreeFinalizer.attach(this, _handle, detach: this);
  }

  static SeforimNative get _n => SeforimNative.instance;
  final DocumentsIndex _index;
  Pointer<Void> _handle;

  /// How many matches.
  final int count;

  /// The requested fast fields: a column's number is its index here.
  final List<String> fast;

  /// How many terms' positions were requested.
  final int positionTerms;

  Pointer<Void> get _h {
    if (_handle == nullptr) throw StateError('the matches are freed');
    return _handle;
  }

  /// The column number of the requested fast field [field].
  int column(String field) {
    final i = fast.indexOf(field);
    if (i < 0) throw ArgumentError.value(field, 'field', 'not a requested fast field');
    return i;
  }

  /// Every match's address (for [document]), in match order.
  Uint64List get addresses {
    final h = _h;
    if (count == 0) return Uint64List(0);
    return using((a) {
      final p = a<Uint64>(count);
      final n = _n.docsMatchesAddresses(h, p);
      if (n != count) throw _n.error('se_docs_matches_addresses failed');
      return Uint64List.fromList(p.asTypedList(n));
    });
  }

  /// Every match's score; empty when the search ran without `scores`.
  Float32List get scores {
    final h = _h;
    if (count == 0) return Float32List(0);
    return using((a) {
      final p = a<Float>(count);
      final n = _n.docsMatchesScores(h, p);
      return Float32List.fromList(p.asTypedList(n));
    });
  }

  /// Value count and total byte count of column [column].
  (int, int) _columnSize(Pointer<Void> h, int column, Arena a) {
    final values = a<Uint64>();
    final bytes = a<Uint64>();
    _n.checkStatus(_n.docsMatchesColumnSize(h, column, values, bytes));
    return (values.value, bytes.value);
  }

  /// A numeric column (its index in the request's `fast`): u64 as is, i64 as
  /// its two's complement bits (so Dart reads it as the signed value), f64
  /// as its IEEE bits (`values.buffer.asFloat64List()`).
  MatchValues<Uint64List> numbers(int column) {
    final h = _h;
    return using((a) {
      final (values, _) = _columnSize(h, column, a);
      final c = a<Uint32>(count == 0 ? 1 : count);
      final v = a<Uint64>(values == 0 ? 1 : values);
      _n.checkStatus(_n.docsMatchesNumbers(h, column, c, v));
      return MatchValues(Uint32List.fromList(c.asTypedList(count)), Uint64List.fromList(v.asTypedList(values)));
    });
  }

  /// A text or bytes column as raw values per match.
  List<List<Uint8List>> bytes(int column) => _blobs(column, (b) => b);

  /// A text column: every match's values (empty list = none).
  List<List<String>> strings(int column) => _blobs(column, _text);

  /// UTF-8 as a String with a leading BOM kept (utf8.decode drops it).
  static String _text(Uint8List bytes) {
    final bom = bytes.length >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF;
    return bom ? '\uFEFF${utf8.decode(bytes.sublist(3))}' : utf8.decode(bytes);
  }

  List<List<T>> _blobs<T>(int column, T Function(Uint8List) convert) {
    final h = _h;
    return using((a) {
      final (values, bytes) = _columnSize(h, column, a);
      final c = a<Uint32>(count == 0 ? 1 : count);
      final l = a<Uint32>(values == 0 ? 1 : values);
      final b = a<Uint8>(bytes == 0 ? 1 : bytes);
      _n.checkStatus(_n.docsMatchesBlobs(h, column, c, l, b));
      final counts = c.asTypedList(count);
      final lengths = l.asTypedList(values);
      final data = b.asTypedList(bytes);
      final out = <List<T>>[];
      var value = 0, offset = 0;
      for (var i = 0; i < count; i++) {
        final row = <T>[];
        for (var k = 0; k < counts[i]; k++) {
          final len = lengths[value++];
          row.add(convert(Uint8List.fromList(Uint8List.sublistView(data, offset, offset + len))));
          offset += len;
        }
        out.add(row);
      }
      return out;
    });
  }

  /// The positions of requested term number [term] (its index in the
  /// request's `positions`): counts per match (0 = the match does not hold
  /// it), positions ascending per match. On a field without positions a
  /// match holding the term has the one position 0.
  MatchValues<Uint32List> positions(int term) {
    final h = _h;
    if (term < 0 || term >= positionTerms) throw RangeError.index(term, this, 'term', null, positionTerms);
    return using((a) {
      final values = _n.docsMatchesPositionsSize(h, term);
      final c = a<Uint32>(count == 0 ? 1 : count);
      final v = a<Uint32>(values == 0 ? 1 : values);
      _n.checkStatus(_n.docsMatchesPositions(h, term, c, v));
      return MatchValues(Uint32List.fromList(c.asTypedList(count)), Uint32List.fromList(v.asTypedList(values)));
    });
  }

  /// The requested presence terms per match as bit sets: [PresenceBits.words]
  /// u64 per match, in match order; presence term `i` (its index in the
  /// request's `presence`) is bit `i % 64` of the match's word `i ~/ 64`.
  PresenceBits presence() {
    final h = _h;
    final words = _n.docsMatchesPresenceWords(h);
    return using((a) {
      final n = count * words;
      final b = a<Uint64>(n == 0 ? 1 : n);
      _n.checkStatus(_n.docsMatchesPresence(h, b));
      return PresenceBits(words, Uint64List.fromList(b.asTypedList(n)));
    });
  }

  /// The requested flag sub-queries per match as bit sets, laid out like
  /// [presence]: query `i` (its index in the request's `flags`) is bit `i % 64`
  /// of the match's word `i ~/ 64`, set when the match also matches it.
  PresenceBits flags() {
    final h = _h;
    final words = _n.docsMatchesFlagWords(h);
    return using((a) {
      final n = count * words;
      final b = a<Uint64>(n == 0 ? 1 : n);
      _n.checkStatus(_n.docsMatchesFlags(h, b));
      return PresenceBits(words, Uint64List.fromList(b.asTypedList(n)));
    });
  }

  /// The stored fields of the match at [address] (one of [addresses]), as
  /// `{field: [values]}`, read from the view of the index the search ran on.
  /// The index must still be open.
  Map<String, Object?> document(int address) {
    final json = _n.takeString(_n.docsMatchesDocument(_index._h, _h, address));
    return (jsonDecode(json) as Map).cast<String, Object?>();
  }

  /// Frees the matches.
  void free() {
    if (_handle == nullptr) return;
    _n.docsMatchesFreeFinalizer.detach(this);
    _n.docsMatchesFree(_handle);
    _handle = nullptr;
  }
}

/// Presence bit sets of a search: [words] u64 per match, in match order.
class PresenceBits {
  PresenceBits(this.words, this.bits);

  /// u64 words per match: ceil(presence terms / 64); 0 when none were asked for.
  final int words;
  final Uint64List bits;

  /// Whether match [match] holds presence term [term].
  bool holds(int match, int term) => (bits[match * words + (term >> 6)] >> (term & 63)) & 1 == 1;
}
