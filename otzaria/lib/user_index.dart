// The user index (issue #44): host documents that are not in the library
// (text files, PDFs), kept in a separate line index searched with the library
// as one index through the engine's peers. This is the host's usage on the
// engine binding's generic API (shareable index, peers, write rules, own
// columns): the schema (the library's + a stored text column and a path
// facet), the id layout, the documents registry (the index's commit payload)
// and path rules. It moves with the rest of `db/` to Otzaria's own code.
//
// Ids: book 2^62 + n, line id = position = 2^62 + (n << 22) + line, n = 40
// bits of a hash of the document's path and stamp. The library's ids stay below 2^62.
import 'dart:convert';
import 'dart:io';

import 'otzaria_search.dart';
import 'scope_keys.dart';

/// The first id of user lines and documents (2^62); library ids stay below.
const int userIdBase = 1 << 62;

/// Bits of the line number inside a document's ids (4M lines per document).
const int userLineBits = 22;

/// Bits of the document number (a hash of its path).
const int userDocBits = 40;

/// The user index's stored line text column.
const String userTextField = 'doc_text';

/// The user index's path facet column.
const String userPathField = 'path';

/// True for an id of the user range.
bool isUserId(int id) => id >= userIdBase;

/// The book id of a user line id.
int userBookOf(int lineId) => userIdBase + ((lineId - userIdBase) >> userLineBits);

/// The path in its stored form: `\` becomes `/`, empty segments are dropped,
/// case is kept, and a POSIX absolute path keeps its root (`/home/a.pdf`).
/// Keys stored before the root was kept (`home/a.pdf`) are still found under
/// either form ([UserIndex.documents] and [UserLineSource.key] give them
/// with their root on a POSIX system), with no rebuild.
String normalizeUserPath(String path) {
  final joined = path.split(RegExp(r'[/\\]')).where((s) => s.isNotEmpty).join('/');
  return path.startsWith('/') && joined.isNotEmpty ? '/$joined' : joined;
}

/// A Windows drive path (`C:/...`) as stored.
final _drivePath = RegExp(r'^[A-Za-z]:(/|$)');

/// A key as the host sees it: a key stored without its POSIX root (before
/// [normalizeUserPath] kept it) gets it back when [posix] (not Windows, where
/// every stored path starts with its drive or a UNC host).
String userKeyView(String stored, {bool? posix}) =>
    (posix ?? !Platform.isWindows) && !stored.startsWith('/') && !_drivePath.hasMatch(stored) ? '/$stored' : stored;

/// One line of a user document.
class UserDocumentLine {
  const UserDocumentLine(this.text, {this.locator = 0, this.sectionId, this.noCross = false, this.reference});
  final String text;

  /// The host's reference of the line, e.g. a PDF page's as Otzaria 7.6.2
  /// built it (`title, bookmark, עמוד N`): kept in the documents registry
  /// (one entry per run of lines with the same locator and reference), given
  /// back as [UserLineSource.reference] and, under [HitReference.tocPath], as
  /// the hit's reference. Null: none (a text document's line then gets its
  /// heading trail).
  final String? reference;

  /// The host's locator of the line, e.g. a PDF page.
  final int locator;

  /// The host's section (a PDF page): a new same-section scope starts
  /// wherever it changes, besides the heading rule ([ScopeKeyRule]).
  final int? sectionId;
  final bool noCross;
}

/// A user document of the user index.
class UserDocumentInfo {
  const UserDocumentInfo({required this.key, required this.stamp, required this.bookId, required this.lines, this.stored = true});

  /// The document's (normalized) path.
  final String key;

  /// False: the index holds no line text, the host reads it by locator.
  final bool stored;
  final String stamp;
  final int bookId;
  final int lines;
}

/// Where a user line comes from.
class UserLineSource {
  const UserLineSource({required this.key, required this.locator, required this.line, this.stored = true, this.reference});

  /// The reference the host gave the line ([UserDocumentLine.reference]);
  /// null when none (or the document was put before references were kept).
  final String? reference;

  /// The document's (normalized) path.
  final String key;
  final bool stored;
  final int locator;

  /// The line's number in its document (0-based).
  final int line;
}

/// A user document's scope keys, fed in batches: the [ScopeKeyRule] within
/// the one document (line indexes as ids, the document as one group, nothing
/// committed before it), and a new scope wherever the line's
/// [UserDocumentLine.sectionId] changes (a PDF page). Each key is the index
/// of the line opening the scope.
class DocumentScopeKeys {
  final _rule = ScopeKeyRule(committedScopeOf: (_) => null, committedScopeBefore: (_, __) => null);
  int _next = 0;
  int? _lastSection;

  /// The next batch's scope keys (line indexes within the document).
  List<int> add(List<UserDocumentLine> lines) {
    final out = <int>[];
    for (final l in lines) {
      final i = _next++;
      final pageChange = i > 0 && l.sectionId != _lastSection;
      _lastSection = l.sectionId;
      out.add(_rule.next(i, 0, i, l.text, given: pageChange ? i : null));
    }
    return out;
  }
}

/// The document number of a (normalized) path in the version the host's [stamp]
/// names: 40 bits of a fixed 64-bit hash (FNV-1a over the path, a zero byte and
/// the stamp, + a finalizer); [salt] re-hashes when it is taken. The same as
/// Kitvei HaKodesh's C# user index.
int userDocNumber(String path, String stamp, int salt) {
  var h = 0xcbf29ce484222325 ^ (salt * 0x9e3779b97f4a7c15);
  for (final b in utf8.encode('$path\u0000$stamp')) {
    h = (h ^ b) * 0x100000001b3; // wraps mod 2^64 on the VM
  }
  h ^= h >>> 33;
  h *= 0xff51afd7ed558ccd;
  h ^= h >>> 33;
  return h & ((1 << userDocBits) - 1);
}

class _Entry {
  _Entry(this.no, this.stamp, this.stored);
  final int no;
  final String stamp;
  final bool stored;
  int lines = 0;

  /// Locator runs (first line, locator, the host's reference or null), ascending.
  final loc = <(int, int, String?)>[];

  /// The locator of the run holding [line] (0 before the first run): a
  /// binary search, since a document can have a run per paragraph and every
  /// hit asks.
  int locatorOf(int line) => _runOf(line)?.$2 ?? 0;

  /// The reference of the run holding [line] (null before the first run).
  String? referenceOf(int line) => _runOf(line)?.$3;

  (int, int, String?)? _runOf(int line) {
    var lo = 0, hi = loc.length;
    while (lo < hi) {
      final mid = lo + ((hi - lo) >> 1);
      if (loc[mid].$1 <= line) {
        lo = mid + 1;
      } else {
        hi = mid;
      }
    }
    return lo == 0 ? null : loc[lo - 1];
  }

  _Entry copy() => _Entry(no, stamp, stored)
    ..lines = lines
    ..loc.addAll(loc);
}

/// The documents registry of a user index (its commit payload, JSON).
class _Registry {
  final docs = <String, _Entry>{};
  final byNo = <int, String>{};

  static _Registry parse(String? payload) {
    final r = _Registry();
    if (payload == null || payload.isEmpty) return r;
    try {
      final docs = (jsonDecode(payload) as Map)['docs'] as Map;
      for (final MapEntry(:key, :value) in docs.entries) {
        final v = value as Map;
        final e = _Entry((v['no'] as num).toInt(), v['stamp'] as String, (v['stored'] as bool?) ?? true)
          ..lines = (v['lines'] as num).toInt();
        for (final run in v['loc'] as List) {
          // a run's reference is its optional third entry (registries before it have two)
          final r = run as List;
          e.loc.add(((r[0] as num).toInt(), (r[1] as num).toInt(), r.length > 2 ? r[2] as String? : null));
        }
        r.docs[key as String] = e;
        r.byNo[e.no] = key;
      }
    } catch (_) {
      throw SeforimEngineException('${indexNeedsRebuildPrefix}the user index\'s documents registry is of an older layout',
          errorKind: EngineErrorKind.needsRebuild);
    }
    return r;
  }

  String toJson() {
    final keys = docs.keys.toList()..sort();
    return jsonEncode({
      'docs': {
        for (final k in keys)
          k: {
            'stored': docs[k]!.stored,
            'no': docs[k]!.no,
            'stamp': docs[k]!.stamp,
            'lines': docs[k]!.lines,
            'loc': [
              for (final (a, b, ref) in docs[k]!.loc) [a, b, if (ref != null) ref]
            ],
          }
      }
    });
  }

  _Registry copy() {
    final r = _Registry();
    for (final MapEntry(:key, :value) in docs.entries) {
      r.docs[key] = value.copy();
      r.byNo[value.no] = key;
    }
    return r;
  }

  /// Records [path] with no lines; returns its number and the one it had. The
  /// number comes from the path AND the stamp (issue #55 item 208), so a new
  /// version of a file has another number than the old one, also when the old
  /// one was deleted and committed first: a hit of a search opened before
  /// resolves to nothing (stale), never to the new version's line. A replaced
  /// document never keeps its number, whatever the stamp.
  (int, int?) put(String path, String stamp, bool stored) {
    final old = docs[path]?.no;
    late int no;
    for (var salt = 0;; salt++) {
      no = userDocNumber(path, stamp, salt);
      if (no != old && !byNo.containsKey(no)) break;
      if (salt > 100000) throw SeforimEngineException('no free document number for this path');
    }
    if (old != null) byNo.remove(old);
    docs[path] = _Entry(no, stamp, stored);
    byNo[no] = path;
    return (no, old);
  }

  /// The stored key of [path] (normalized): itself, or the same path stored
  /// without its POSIX root (an older key).
  String? find(String path) {
    if (docs.containsKey(path)) return path;
    if (path.startsWith('/') && docs.containsKey(path.substring(1))) return path.substring(1);
    return null;
  }

  int? remove(String path) {
    final e = docs.remove(find(path) ?? path);
    if (e == null) return null;
    byNo.remove(e.no);
    return e.no;
  }

  UserLineSource? resolve(int lineId) {
    if (!isUserId(lineId)) return null;
    final rel = lineId - userIdBase;
    final key = byNo[rel >> userLineBits];
    if (key == null) return null;
    final e = docs[key]!;
    final line = rel & ((1 << userLineBits) - 1);
    if (line >= e.lines) return null;
    return UserLineSource(
        key: userKeyView(key), locator: e.locatorOf(line), line: line, stored: e.stored, reference: e.referenceOf(line));
  }
}

/// One user index on a [SearchWorker], attached to the worker's library
/// index as its peer: searches read both ([SearchOptions.sources]).
final class UserIndex {
  UserIndex._(this._worker, this._id, this._reg);

  final SearchWorker _worker;
  final int _id;
  _Registry _reg;
  var _closed = false;

  static const _rules = IndexRules(fullBuild: false, resort: false, peer: true);

  /// A user index's options: the library's plus the stored text and the path facet.
  static IndexOptions optionsOver(IndexOptions library) => library.withExtraFields(const [
        IndexField(userTextField, IndexFieldKind.text, stored: true),
        IndexField(userPathField, IndexFieldKind.facet, indexed: true),
      ]);

  /// Opens (with [create], creates, WIPING it) the user index at [directory]
  /// on [worker] and attaches it to the worker's index. [library] = the
  /// library's index options. An index of an older layout, or whose stored
  /// fields do not start with the fields declared now, is created fresh in
  /// its place: `rebuilt` true, the host feeds every document again.
  static Future<(UserIndex, bool rebuilt)> open(SearchWorker worker, String directory,
      {bool create = false, required IndexOptions library}) async {
    final options = optionsOver(library);
    var rebuilt = false;
    int id;
    _Registry reg;
    Future<int> fresh() => worker.openShared(directory, create: true, options: options, rules: _rules);
    if (create) {
      id = await fresh();
      reg = _Registry();
    } else if (!_hasFieldsOf(directory, options)) {
      id = await fresh();
      reg = _Registry();
      rebuilt = true;
    } else {
      try {
        id = await worker.openShared(directory, rules: _rules);
        try {
          final info = await worker.sharedInfo(id);
          reg = _Registry.parse(info.payload);
          // lines but no documents: the registry is not in the host payload (an index written by the
          // engine's own user documents, before 3ff5dd2, kept it in a payload section this code cannot
          // read); re-putting into it would leave every old line in place
          if (reg.docs.isEmpty && info.numLines > 0) {
            throw SeforimEngineException('${indexNeedsRebuildPrefix}$directory holds lines but no documents registry (an older layout)',
                errorKind: EngineErrorKind.needsRebuild);
          }
        } catch (_) {
          await worker.closeShared(id);
          rethrow;
        }
      } catch (e) {
        if (!isIndexNeedsRebuild(e)) rethrow;
        id = await fresh();
        reg = _Registry();
        rebuilt = true;
      }
    }
    try {
      await worker.attachPeers([id]);
    } catch (_) {
      await worker.closeShared(id);
      rethrow;
    }
    return (UserIndex._(worker, id, reg), rebuilt);
  }

  /// The stored schema starts with the fields [options] declares, in order;
  /// an index without the file is left to the open to judge.
  static bool _hasFieldsOf(String directory, IndexOptions options) {
    final file = File('$directory${Platform.pathSeparator}schema_spec.json');
    if (!file.existsSync()) return true;
    final stored = [
      for (final f in ((jsonDecode(file.readAsStringSync()) as Map)['fields'] as List)) (f as Map)['name'] as String,
    ];
    final wanted = options.fieldNames();
    if (stored.length < wanted.length) return false;
    for (var i = 0; i < wanted.length; i++) {
      if (stored[i] != wanted[i]) return false;
    }
    return true;
  }

  /// The user index's documents, by book id.
  List<UserDocumentInfo> documents() {
    final out = [
      for (final MapEntry(:key, :value) in _reg.docs.entries)
        UserDocumentInfo(key: userKeyView(key), stamp: value.stamp, bookId: userIdBase + value.no, lines: value.lines, stored: value.stored)
    ]..sort((a, b) => a.bookId.compareTo(b.bookId));
    return out;
  }

  /// Where each line comes from: null for a library line, an unknown id, or a
  /// STALE hit, a line of a document replaced or deleted since the search ran
  /// (a replaced document gets a new number; see [isStale]: the file changed,
  /// search again).
  List<UserLineSource?> lineSources(List<int> lineIds) => [for (final id in lineIds) _reg.resolve(id)];

  /// True for a hit of the user range whose [lineSources] entry is null: its
  /// document was replaced or deleted after the search ran (the app shows "the
  /// file changed, search again"), not an error.
  static bool isStale(int lineId, UserLineSource? source) => source == null && lineId >= userIdBase;

  /// The stored text of each line (null for a library line, an unknown id, or
  /// a document put with `storeText: false`).
  Future<List<String?>> lineTexts(List<int> lineIds) async {
    final want = [for (final id in lineIds) if (_reg.resolve(id)?.stored ?? false) id];
    if (want.isEmpty) return List.filled(lineIds.length, null);
    final texts = await _worker.sharedStoredTexts(_id, userTextField, want);
    final byId = {for (var i = 0; i < want.length; i++) want[i]: texts[i]};
    return [for (final id in lineIds) byId[id]];
  }

  /// The book ids of the documents under these paths (folders or files, whole
  /// segments; an empty path = every document): [SearchOptions.books] of a path filter.
  List<int> booksUnder(List<String> prefixes) {
    final out = <int>{};
    for (final raw in prefixes) {
      final p = normalizeUserPath(raw);
      for (final MapEntry(:key, :value) in _reg.docs.entries) {
        // an older key without its root matches the path with it, and the path as typed
        bool under(String k) => p.isEmpty || k == p || (k.startsWith(p) && k.length > p.length && k[p.length] == '/');
        if (under(key) || under(userKeyView(key, posix: true))) {
          out.add(userIdBase + value.no);
        }
      }
    }
    return out.toList()..sort();
  }

  /// Puts the documents [put] (by path; `(path, stamp, lines, storeText)`) and
  /// deletes the paths [delete] in ONE commit; with [merge], then merges the
  /// index to one segment and rebuilds its FM sidecar. Returns how many of
  /// [delete] were indexed. [cancel] stops the merge and the sidecar build:
  /// the commit is kept and the call returns as usual, the documents are
  /// searchable, and the next update with [merge] merges them.
  Future<int> update(
      {List<(String, String, List<UserDocumentLine>, bool)> put = const [],
      List<String> delete = const [],
      bool merge = true,
      int threads = 0,
      bool lowPriority = false,
      SearchCancelToken? cancel}) async {
    if (_closed) throw StateError('UserIndex is closed');
    final reg = _reg.copy();
    final w = await _worker.openSharedWriter(_id, threads: threads, lowPriority: lowPriority);
    var deleted = 0;
    try {
      for (final p in delete) {
        final no = reg.remove(normalizeUserPath(p));
        if (no == null) continue;
        deleted++;
        await w.deleteBook(userIdBase + no);
      }
      for (final (path, stamp, lines, store) in put) {
        final key = normalizeUserPath(path);
        if (key.isEmpty) throw SeforimEngineException('a document needs a path');
        // the same document under its older key (no POSIX root): replaced by this key
        final older = reg.find(key);
        if (older != null && older != key) {
          final no = reg.remove(older);
          if (no != null) await w.deleteBook(userIdBase + no);
        }
        if (lines.length >= 1 << userLineBits) {
          throw SeforimEngineException('a document has at most ${(1 << userLineBits) - 1} lines');
        }
        final (no, old) = reg.put(key, stamp, store);
        if (old != null) await w.deleteBook(userIdBase + old);
        final e = reg.docs[key]!;
        final keys = DocumentScopeKeys().add(lines);
        // one root in the facet path, with or without the POSIX root in the key
        final facet = key.startsWith('/') ? key : '/$key';
        int lineId(int line) => userIdBase + (no << userLineBits) + line;
        final docs = [
          for (var i = 0; i < lines.length; i++)
            LineDocument(
              lineId: lineId(i),
              position: lineId(i),
              bookId: userIdBase + no,
              text: lines[i].text,
              scopeKey: lineId(keys[i]),
              noCross: lines[i].noCross,
              values: {userPathField: facet, if (store) userTextField: lines[i].text},
            )
        ];
        if (docs.isNotEmpty) await w.addLinesWithValues(docs);
        for (var i = 0; i < lines.length; i++) {
          final l = lines[i];
          if (e.loc.isEmpty || e.loc.last.$2 != l.locator || e.loc.last.$3 != l.reference) {
            e.loc.add((i, l.locator, l.reference));
          }
        }
        e.lines = lines.length;
      }
      await w.commit(reg.toJson());
    } catch (_) {
      await w.close();
      rethrow;
    }
    _reg = reg;
    if (merge) {
      try {
        await w.mergeAndClose(cancel: cancel);
        await _worker.reloadShared(_id);
        await _worker.buildSharedFmSidecar(_id, cancel: cancel);
      } on SearchCancelledException {
        // committed and searchable as it is
        await _worker.reloadShared(_id);
      }
    } else {
      await w.close();
    }
    return deleted;
  }

  /// Detaches and closes the user index.
  Future<void> close() async {
    if (_closed) return;
    _closed = true;
    await _worker.attachPeers(const []);
    await _worker.closeShared(_id);
  }
}
