/// The seforim_search engine: a thin Dart API over the simple C ABI
/// (engine-ffi/src/api.rs; spec: USAGE-CAPABILITIES-API.md "Simple C ABI").
///
/// Words + flags only: the app parses its own query syntax and sends the
/// engine's request maps (`{"op": ...}`, the search's `terms`). Control data is
/// JSON, encoded once and decoded once; hit batches are binary and read as
/// typed views. Every search is cancellable: [SearchSession.cancel], a
/// [Cancel] token, and a new search on an [Index] cancels the previous one.
library;

import 'dart:ffi';
import 'dart:isolate';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

import 'src/ffi.dart';

/// The C ABI version this package speaks (engine-ffi `SE_ABI_VERSION`;
/// tools/release/check_sync.py keeps them in sync).
const int seforimAbiVersion = 75;

/// Hit fields of a search ([SearchSession] batches), the `SE_HIT_*` mask.
abstract final class HitFields {
  static const int position = 1, line = 2, book = 4, nextLine = 8, score = 16, window = 32;

  /// position | line | book (the engine's default).
  static const int standard = 7;
}

/// An engine error (`se_error`): [code] 1 other, 2 cancelled, 3 stale resume,
/// 4 needs rebuild, 5 index from a newer engine.
class EngineError implements Exception {
  EngineError(this.code, this.message);
  static const int other = 1, cancelled = 2, staleResume = 3, needsRebuild = 4, newerEngine = 5;
  final int code;
  final String message;
  bool get isCancelled => code == cancelled;
  @override
  String toString() => 'EngineError($code): $message';
}

EngineError _error(Ffi f) {
  final e = lastError(f);
  final code = e['cancelled'] == true ? EngineError.cancelled : (e['code'] as int? ?? 0);
  return EngineError(code == 0 ? EngineError.other : code, e['message'] as String? ?? 'native call failed');
}

Never _fail(Ffi f) => throw _error(f);

void _ok(Ffi f, int status) {
  if (status != 0) _fail(f);
}

/// Runs a call that fills an [SeBytes] with a JSON reply.
Object? _json(int Function(Pointer<SeBytes>) call) {
  final f = Ffi.I;
  return using((a) {
    final out = a<SeBytes>();
    _ok(f, call(out));
    return takeJson(f, out.ref);
  });
}

/// Runs a call that fills an [SeBytes] with a binary reply.
Uint8List _bin(int Function(Pointer<SeBytes>) call) {
  final f = Ffi.I;
  return using((a) {
    final out = a<SeBytes>();
    _ok(f, call(out));
    return take(f, out.ref);
  });
}

/// A request in native memory: (pointer, length).
(Pointer<Uint8>, int) _req(Allocator a, Object? v) {
  final b = encode(v);
  return (native(a, b), b.length);
}

final _closer = Finalizer<int>((h) => Ffi.I.close(h));

/// Process-wide engine calls.
abstract final class Engine {
  /// Loads the native library (optional; else loaded on first use from
  /// `SEFORIM_SEARCH_NATIVE`, the bundled asset or the loader path) and checks
  /// its ABI.
  static Map<String, Object?> load([String? path]) {
    Ffi.load(path);
    return checkAbi(about(), Ffi.I.path);
  }

  /// [about] when its ABI is this package's, else an [EngineError] naming both.
  static Map<String, Object?> checkAbi(Map<String, Object?> about, String libraryPath) {
    if (about['abi'] != seforimAbiVersion) {
      throw EngineError(EngineError.other,
          'native library ABI ${about['abi']} at $libraryPath; this package needs ABI $seforimAbiVersion');
    }
    return about;
  }

  /// `{abi, engine, wire}`.
  static Map<String, Object?> about() => (_json(Ffi.I.about) as Map).cast();

  /// A stateless op (`exists`, `reduce_paired_readings`, `sanitize_query`, ...).
  static Object? call(Map<String, Object?> op) => _callOn(0, op);

  /// A stateless op with a binary reply (`find_all_matches`).
  static Uint8List callBinary(Map<String, Object?> op) => _callBinOn(0, op);

  /// An op on any handle by its number (e.g. from another isolate).
  static Object? callOn(int handle, Map<String, Object?> op) => _callOn(handle, op);

  /// Closes any handle by its number (one whose owner [Handle.detach]ed it).
  static void closeHandle(int h) => Ffi.I.close(h);

  /// Cancels the token of handle [c] (any isolate).
  static void cancelHandle(int c) => _ok(Ffi.I, Ffi.I.cancel(c));
}

Object? _callOn(int h, Map<String, Object?> op) => using((a) {
      final (p, n) = _req(a, op);
      return _json((out) => Ffi.I.call(h, p, n, out));
    });

Uint8List _callBinOn(int h, Map<String, Object?> op) => using((a) {
      final (p, n) = _req(a, op);
      return _bin((out) => Ffi.I.call(h, p, n, out));
    });

/// A native handle, closed by [close] (idempotent) or by the GC.
abstract class Handle {
  Handle(this.handle, {bool owned = true}) : _owned = owned {
    if (owned) _closer.attach(this, handle, detach: this);
  }

  final bool _owned;

  /// The process-wide handle (usable from any isolate).
  final int handle;
  bool _closed = false;
  bool get isClosed => _closed;

  /// Hands the handle to the caller: this object no longer closes it (the
  /// caller closes it with [Engine.closeHandle]).
  int detach() {
    if (!_closed && _owned) _closer.detach(this);
    _closed = true;
    return handle;
  }

  void close() {
    if (_closed) return;
    _closed = true;
    if (!_owned) return;
    _closer.detach(this);
    Ffi.I.close(handle);
  }
}

/// Any engine object reached by `se_call` ops (completion, matches, matcher,
/// progress, ...): the handle from a `{"handle"}` reply.
class EngineObject extends Handle {
  EngineObject(super.handle, {super.owned});
  Object? call(Map<String, Object?> op) => _callOn(handle, op);
  Uint8List callBinary(Map<String, Object?> op) => _callBinOn(handle, op);
}

/// A cancel token (any thread): pass it to searches and long calls.
class Cancel extends Handle {
  Cancel._(super.handle, {super.owned});

  /// A token another owner (isolate) holds: cancels, never closes it.
  factory Cancel.borrow(int handle) => Cancel._(handle, owned: false);
  factory Cancel() => Cancel._(using((a) {
        final out = a<Uint64>();
        _ok(Ffi.I, Ffi.I.cancelNew(out));
        return out.value;
      }));
  bool _cancelled = false;
  bool get isCancelled => _cancelled;
  void cancel() {
    if (_cancelled || isClosed) return;
    _cancelled = true;
    Ffi.I.cancel(handle);
  }
}

/// An index: `lines` (a line index), `user` (user documents) or `documents`.
class Index extends Handle {
  Index._(super.handle);

  /// Opens (or with [create], creates over the host's [schema]) an index.
  factory Index.open(String path,
          {String kind = 'lines', bool create = false, Map<String, Object?>? schema, bool? fmAutoRepair}) =>
      Index._(using((a) {
        final pathBytes = encodeString(path);
        final pb = native(a, pathBytes);
        final (o, n) = _req(a, {
          'kind': kind,
          'create': create,
          if (schema != null) 'schema': schema,
          if (fmAutoRepair != null) 'fm_auto_repair': fmAutoRepair,
        });
        final out = a<Uint64>();
        _ok(Ffi.I, Ffi.I.open(pb, pathBytes.length, o, n, out));
        return out.value;
      }));

  SearchSession? _current;

  /// An index op (`info`, `reload`, `order_stamp`, `fm_build`, `line_texts`, ...).
  Object? call(Map<String, Object?> op) => _callOn(handle, op);

  /// An index op with a binary reply (`line_hashes`).
  Uint8List callBinary(Map<String, Object?> op) => _callBinOn(handle, op);

  /// Starts a search ([search] = the engine's SearchOptions map: `terms` with
  /// their flags, and the options). One pass: returns once [firstPage] hits
  /// are decided; counts and first page come from it. A new search cancels
  /// the previous one of this index unless [cancelPrevious] is false.
  SearchSession search(Map<String, Object?> search,
      {int fields = HitFields.standard, int firstPage = 100, Cancel? cancel, bool cancelPrevious = true}) {
    if (cancelPrevious) _current?.cancel();
    final own = cancel == null ? Cancel() : null;
    final token = cancel ?? own!;
    final h = using((a) {
      final (p, n) = _req(a, {'search': search, 'fields': fields, 'first_page': firstPage});
      final out = a<Uint64>();
      final st = Ffi.I.searchOpen(handle, p, n, token.handle, out);
      if (st != 0) {
        final e = _error(Ffi.I); // read before the cancel is freed (a call clears it)
        own?.close();
        throw e;
      }
      return out.value;
    });
    return _current = SearchSession._(h, token, own);
  }

  /// A writer (`{auto, heap_bytes, threads, low_priority}`).
  Writer writer([Map<String, Object?>? options]) => Writer._(using((a) {
        final (p, n) = _req(a, options);
        final out = a<Uint64>();
        _ok(Ffi.I, Ffi.I.writerNew(handle, p, n, out));
        return out.value;
      }));

  @override
  void close() {
    _current?.cancel();
    super.close();
  }
}

/// One search: counts + first page at once, the rest streamed in batches.
class SearchSession extends Handle {
  SearchSession._(super.handle, this._token, this._own);
  final Cancel _token;
  final Cancel? _own;

  /// The next hits (blocks until [maxHits] more or the search completes; 0 =
  /// whatever is taken in, no wait).
  HitBatch next([int maxHits = 100]) => HitBatch(_bin((out) => Ffi.I.next(handle, maxHits, out)));

  /// [next] on a helper isolate (the caller's isolate is not blocked).
  Future<HitBatch> nextAsync([int maxHits = 100]) {
    final h = handle;
    final lib = Ffi.I.path; // the same library (one handle registry)
    return Isolate.run(() {
      Ffi.load(lib);
      final b = _bin((out) => Ffi.I.next(h, maxHits, out));
      return TransferableTypedData.fromList([b]);
    }).then((t) => HitBatch(t.materialize().asUint8List()));
  }

  /// `{counts, info, group_terms, hits_in, complete, cursor, count_needs_text}`.
  Map<String, Object?> info() => (_json((out) => Ffi.I.sessionInfo(handle, out)) as Map).cast();

  /// A session op with a JSON reply (`counts`, `count_batch`, `take_new_terms`, ...).
  Object? call(Map<String, Object?> op) => using((a) {
        final (p, n) = _req(a, op);
        return _json((out) => Ffi.I.sessionCall(handle, p, n, out));
      });

  /// A session op with a binary reply (`page`, `windows`, `scores`, `locate`,
  /// `locate_lines`, `locate_pairs`, `finish_windows`, `hit_positions`).
  Uint8List callBinary(Map<String, Object?> op) => using((a) {
        final (p, n) = _req(a, op);
        return _bin((out) => Ffi.I.sessionCall(handle, p, n, out));
      });

  /// Hits already taken in, cursor unmoved.
  HitBatch page(int offset, int count, {int? fields}) =>
      HitBatch(callBinary({'op': 'page', 'offset': offset, 'count': count, if (fields != null) 'fields': fields}));

  /// Cancels this search (its later calls fail with [EngineError.cancelled]).
  void cancel() => _token.cancel();

  @override
  void close() {
    if (isClosed) return;
    super.close();
    _own?.close();
  }
}

/// A binary hit batch (`se_next` / `page`), read in place as typed views.
class HitBatch {
  HitBatch(this.bytes) {
    final d = ByteData.sublistView(bytes);
    if (bytes.length < 48 || d.getUint32(0, Endian.little) != 0x31424553) {
      throw EngineError(EngineError.other, 'not a hit batch');
    }
    final hs = d.getUint16(4, Endian.little);
    flags = d.getUint16(6, Endian.little);
    length = d.getUint32(8, Endian.little);
    fields = d.getUint32(12, Endian.little);
    first = d.getUint64(16, Endian.little);
    hitsIn = d.getUint64(24, Endian.little);
    total = d.getUint64(32, Endian.little);
    final j = d.getUint32(40, Endian.little);
    var o = hs;
    Uint8List arr(int bit, int size) {
      if (fields & bit == 0) return Uint8List(0);
      final n = length * size;
      final v = Uint8List.sublistView(bytes, o, o + n);
      o += (n + 7) & ~7;
      return v;
    }

    _pos = arr(HitFields.position, 8);
    _line = arr(HitFields.line, 8);
    _book = arr(HitFields.book, 8);
    _next = arr(HitFields.nextLine, 8);
    _score = arr(HitFields.score, 4);
    _window = arr(HitFields.window, 12);
    _countsBytes = j == 0 ? null : Uint8List.sublistView(bytes, o, o + j);
  }

  static const int done = 1, countsChanged = 2, termsChanged = 4, countsExact = 8, complete = 16;
  final Uint8List bytes;
  late final int flags, length, fields, first, hitsIn, total;
  late final Uint8List _pos, _line, _book, _next, _score, _window;
  late final Uint8List? _countsBytes;

  bool get isDone => flags & done != 0;
  bool get isComplete => flags & complete != 0;
  bool get countsAreExact => flags & countsExact != 0;
  bool get hasNewTerms => flags & termsChanged != 0;

  Uint64List _u64(Uint8List b) => b.isEmpty ? Uint64List(0) : b.buffer.asUint64List(b.offsetInBytes, length);
  Uint64List get positions => _u64(_pos);
  Uint64List get lineIds => _u64(_line);
  Uint64List get bookIds => _u64(_book);

  /// Next line id of a cross-line hit (`2^64 - 1`, read as -1: none).
  Uint64List get nextLineIds => _u64(_next);
  Float32List get scores => _score.isEmpty ? Float32List(0) : _score.buffer.asFloat32List(_score.offsetInBytes, length);

  /// 3 x u32 per hit: matcher, left, right (`0xFFFFFFFF` x3 none).
  Uint32List get windows =>
      _window.isEmpty ? Uint32List(0) : _window.buffer.asUint32List(_window.offsetInBytes, length * 3);

  /// `{total, books: [[book, lines]], validated, exact}` when it changed (else null).
  Map<String, Object?>? get counts {
    final c = _countsBytes;
    return c == null ? null : (decodeJson(c) as Map).cast();
  }
}

/// A writer on an index (lines, user documents or documents).
class Writer extends Handle {
  Writer._(super.handle);
  static const int feedLines = 1, feedPackedLines = 2, feedDocuments = 3, feedDocumentsBatch = 4;

  /// Bulk input: [kind] 1 lines (`[{line_id, position, book_id, text, scope_key?, no_cross?}]`),
  /// 3 documents (wire format), or [bytes] for 2 / 4 (binary).
  void feed(int kind, {Object? value, Uint8List? bytes}) => using((a) {
        final b = bytes ?? encode(value);
        _ok(Ffi.I, Ffi.I.writerFeed(handle, kind, native(a, b), b.length));
      });

  /// Lines as maps (kind 1).
  void addLines(List<Map<String, Object?>> lines) => feed(feedLines, value: lines);

  /// A writer op (`delete`, `delete_book`, `refresh`, `rollback`, `merge`, `put_document`, ...).
  Object? op(Map<String, Object?> op) => using((a) {
        final (p, n) = _req(a, op);
        return _json((out) => Ffi.I.writerOp(handle, p, n, out));
      });

  Object? _save(int mode, Map<String, Object?>? opts, Cancel? cancel) => using((a) {
        final (p, n) = _req(a, opts);
        return _json((out) => Ffi.I.writerSave(handle, mode, p, n, cancel?.handle ?? 0, out));
      });

  /// Commits (the [payload] is stored with the commit).
  void commit([String? payload]) => _save(0, {if (payload != null) 'payload': payload}, null);

  /// Merges to one segment and closes the writer.
  void mergeAndClose() {
    _save(1, null, null);
    close();
  }

  /// Re-sorts into [books] order (one merge) and closes; returns the lines.
  int resortAndClose(List<int> books, {Cancel? cancel, EngineObject? progress}) {
    final r = _save(2, {'books': books, if (progress != null) 'progress': progress.handle}, cancel) as Map?;
    close();
    return (r?['lines'] as int?) ?? 0;
  }
}
