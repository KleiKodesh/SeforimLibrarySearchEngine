// Otzaria's `textHash` of a library book (otzaria_search_engine 7.2.0
// `library_indexing::library_book_fingerprint` and `inline_notes.rs`, MIT, Copyright (c)
// 2026 otzaria; see THIRD-PARTY-NOTICES.md), in Dart, byte for byte, so an index stamped by
// the old engine stays valid: the stored rows with their footnote bodies put back (schema 7
// `line_note`), data URIs dropped, FNV-1a over the UTF-8 text.
import 'dart:convert';
import 'dart:typed_data';

import 'package:otzaria_search/seforim_db.dart' show SeforimSqlDb;

/// One `line_note` row of a book: rows with a NULL body or a non-integer `lineIndex` /
/// `noteIndex` are left out by the reader, [charPos] is -1 when not an integer.
typedef BookNoteRow = ({int lineIndex, int charPos, bool hasMarker, String body});

// ── Inline notes (the app's `rehydrateInlineNotes`) ────────────────────────

const _jsSpace = r'[\t\n\x0B\x0C\r \u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000\uFEFF]';

/// [word] matched with ASCII case folding (Rust's `(?i-u:word)`).
String _ci(String word) => [
      for (final c in word.split(''))
        c.toLowerCase() == c.toUpperCase() ? RegExp.escape(c) : '[${c.toLowerCase()}${c.toUpperCase()}]'
    ].join();

RegExp _re(String p) => RegExp(p, dotAll: true);

final _footnoteBody = _re('<${_ci('i')}\\b[^>]*\\b${_ci('class')}$_jsSpace*=$_jsSpace*"[^"]*\\b${_ci('footnote')}\\b'
    '[^"]*"[^>]*>(.*?)</${_ci('i')}>');
final _sup = _re('<${_ci('sup')}\\b[^>]*>.*?</${_ci('sup')}>');
final _footnoteMarker = _re('<${_ci('sup')}\\b[^>]*\\b${_ci('footnote-marker')}\\b[^>]*>.*?</${_ci('sup')}>');
final _footnoteBodyStart =
    _re('^$_jsSpace*<${_ci('i')}\\b[^>]*\\b${_ci('class')}$_jsSpace*=$_jsSpace*"[^"]*\\b${_ci('footnote')}\\b');

const _inlineTagNames = [
  'b', 'i', 'em', 'strong', 'u', 's', 'strike', 'span', 'sup', 'sub', 'small', 'big', 'font', 'del', 'ins', //
  'a', 'abbr', 'acronym', 'cite', 'code', 'dfn', 'kbd', 'q', 'samp', 'tt', 'var', 'mark', 'bdi', 'bdo', 'ruby', //
  'rt', 'rp',
];

typedef _Span = ({int start, int end});

bool _hasRehydratedBody(String html, List<_Span> sups) {
  var s = 0;
  for (final body in _footnoteBody.allMatches(html)) {
    while (s < sups.length && sups[s].end <= body.start) {
      s++;
    }
    if (!(s < sups.length && sups[s].start <= body.start)) return true;
  }
  return false;
}

List<_Span> _strippedMarkers(String html) => [
      for (final m in _footnoteMarker.allMatches(html))
        if (!_footnoteBodyStart.hasMatch(html.substring(m.end))) (start: m.start, end: m.end)
    ];

/// Where a body goes (a UTF-16 index) and whether the app's offset splits a surrogate pair there.
typedef _Insertion = ({int at, bool splitsChar});

int _cmpInsertion(_Insertion a, _Insertion b) =>
    a.at != b.at ? a.at - b.at : (a.splitsChar == b.splitsChar ? 0 : (a.splitsChar ? 1 : -1));

bool _isHighSurrogate(int u) => u >= 0xD800 && u <= 0xDBFF;

_Insertion _rawInsertionPoint(String html, int visible) {
  final len = html.length;
  final endOfLine = (at: len, splitsChar: false);
  var seen = 0, i = 0;
  while (i < len && seen < visible) {
    final u = html.codeUnitAt(i);
    if (u == 0x3C) {
      final close = html.indexOf('>', i);
      if (close < 0) return endOfLine;
      i = close + 1;
      continue;
    } else if (u == 0x26) {
      final end = html.indexOf(';', i + 1);
      i = (end >= 0 && end - i < 10) ? end + 1 : i + 1;
    } else {
      final pair = _isHighSurrogate(u) && i + 1 < len;
      if (pair) {
        if (seen + 1 == visible) return (at: i, splitsChar: true);
        seen++;
        i += 2;
      } else {
        i++;
      }
    }
    seen++;
  }
  if (seen < visible) return endOfLine;
  return (at: _afterInlineClosings(html, i), splitsChar: false);
}

String _trimEnd(String s) {
  var e = s.length;
  while (e > 0) {
    final c = s.codeUnitAt(e - 1);
    if (!(c == 0x20 || (c >= 0x09 && c <= 0x0D) || c == 0x85 || c == 0xA0 || c == 0x1680 ||
        (c >= 0x2000 && c <= 0x200A) || c == 0x2028 || c == 0x2029 || c == 0x202F || c == 0x205F || c == 0x3000)) {
      break;
    }
    e--;
  }
  return s.substring(0, e);
}

String _asciiLower(String s) => String.fromCharCodes(s.codeUnits.map((c) => (c >= 0x41 && c <= 0x5A) ? c + 32 : c));

int _afterInlineClosings(String html, int at) {
  while (html.startsWith('</', at)) {
    final close = html.indexOf('>', at);
    if (close < 0) break;
    final name = _asciiLower(_trimEnd(html.substring(at + 2, close)));
    if (!_inlineTagNames.contains(name)) break;
    at = close + 1;
  }
  return at;
}

bool _onlyTagsBetween(String html, int at, int end) {
  while (at < end) {
    if (html.codeUnitAt(at) != 0x3C) return false;
    final close = html.substring(at, end).indexOf('>');
    if (close < 0) return false;
    at += close + 1;
  }
  return at == end;
}

/// The app's `rehydrateInlineNotes`: each body put back at its `charPos` (else after its
/// marker, else at the end); null when unchanged. [notes] in `noteIndex` order.
String? rehydrateInlineNotes(String line, List<BookNoteRow> notes) {
  if (notes.isEmpty) return null;
  final sups = [for (final m in _sup.allMatches(line)) (start: m.start, end: m.end)];
  if (_hasRehydratedBody(line, sups)) return null;
  final markers = _strippedMarkers(line);
  var anchoredSeen = 0;
  (int, _Insertion)? previousPosition;
  final inserts = <(_Insertion, int)>[];
  for (var order = 0; order < notes.length; order++) {
    final note = notes[order];
    final marker = note.hasMarker && anchoredSeen < markers.length ? markers[anchoredSeen] : null;
    _Insertion at;
    if (note.charPos >= 0) {
      at = _rawInsertionPoint(line, note.charPos);
      var p = 0;
      while (p < sups.length && sups[p].end <= at.at) {
        p++;
      }
      _Span? inside = p < sups.length && sups[p].start < at.at ? sups[p] : null;
      final emptyMarker =
          marker != null && at.at <= marker.start && _onlyTagsBetween(line, at.at, marker.start) ? marker : null;
      final sup = inside ?? emptyMarker;
      if (sup != null) at = (at: _afterInlineClosings(line, sup.end), splitsChar: false);
    } else if (marker != null) {
      at = (at: marker.end, splitsChar: false);
    } else {
      at = (at: line.length, splitsChar: false);
    }
    if (note.charPos >= 0) {
      final prev = previousPosition;
      if (prev != null && prev.$1 == note.charPos && _cmpInsertion(prev.$2, at) > 0) at = prev.$2;
      previousPosition = (note.charPos, at);
    } else {
      previousPosition = null;
    }
    if (note.hasMarker) anchoredSeen++;
    inserts.add((at, order));
  }
  inserts.sort((a, b) {
    final c = _cmpInsertion(a.$1, b.$1);
    return c != 0 ? c : a.$2 - b.$2;
  });
  final out = StringBuffer();
  var last = 0;
  for (var n = 0; n < inserts.length; n++) {
    final (insert, order) = inserts[n];
    out.write(line.substring(last, insert.at));
    last = insert.at;
    final opensSplit = insert.splitsChar && (n == 0 || _cmpInsertion(inserts[n - 1].$1, insert) != 0);
    if (opensSplit) out.write('\uFFFD');
    out.write('<i class="footnote">${notes[order].body}</i>');
    final closesSplit = insert.splitsChar && !(n + 1 < inserts.length && _cmpInsertion(inserts[n + 1].$1, insert) == 0);
    if (closesSplit) {
      out.write('\uFFFD');
      if (insert.at < line.length) last += _isHighSurrogate(line.codeUnitAt(insert.at)) ? 2 : 1;
    }
  }
  out.write(line.substring(last));
  return out.toString();
}

String? _rehydrateRow(String row, int firstLine, Map<int, List<BookNoteRow>> notes) {
  if (!row.contains('\n')) {
    final n = notes[firstLine];
    return n == null ? null : rehydrateInlineNotes(row, n);
  }
  var changed = false;
  final lines = row.split('\n');
  for (var k = 0; k < lines.length; k++) {
    final n = notes[firstLine + k];
    final r = n == null ? null : rehydrateInlineNotes(lines[k], n);
    if (r != null) {
      changed = true;
      lines[k] = r;
    }
  }
  return changed ? lines.join('\n') : null;
}

// ── The fingerprint ────────────────────────────────────────────────────────

const _fnvOffset = 0xcbf29ce484222325;
const _fnvPrime = 0x00000100000001b3;
const _minDataUriPayload = 64;

bool _isDataUriUnit(int c) =>
    (c >= 0x30 && c <= 0x39) || (c >= 0x41 && c <= 0x5A) || (c >= 0x61 && c <= 0x7A) || '+/;,=.-'.codeUnits.contains(c);

/// The app's `IndexingRepository.stripDataUrisForIndex`.
String _stripDataUris(String text) {
  const scheme = 'data:';
  var matchStart = text.indexOf(scheme);
  if (matchStart < 0) return text;
  final out = StringBuffer();
  var copiedUpTo = 0;
  while (true) {
    var end = matchStart + scheme.length;
    while (end < text.length && _isDataUriUnit(text.codeUnitAt(end))) {
      end++;
    }
    if (end - matchStart - scheme.length >= _minDataUriPayload) {
      out.write(text.substring(copiedUpTo, matchStart));
      copiedUpTo = end;
    }
    final next = text.indexOf(scheme, end);
    if (next < 0) break;
    matchStart = next;
  }
  if (copiedUpTo == 0) return text;
  out.write(text.substring(copiedUpTo));
  return out.toString();
}

bool _containsDataScheme(List<int> b) {
  for (var i = 0; i + 5 <= b.length; i++) {
    if (b[i] == 0x64 && b[i + 1] == 0x61 && b[i + 2] == 0x74 && b[i + 3] == 0x61 && b[i + 4] == 0x3A) return true;
  }
  return false;
}

/// Rust's `String::from_utf8_lossy`: Dart's decoder drops leading BOMs, so they are
/// kept by hand.
String _lossy(List<int> bytes) {
  var at = 0;
  while (at + 2 < bytes.length && bytes[at] == 0xEF && bytes[at + 1] == 0xBB && bytes[at + 2] == 0xBF) {
    at += 3;
  }
  final rest = utf8.decode(at == 0 ? bytes : bytes.sublist(at), allowMalformed: true);
  return at == 0 ? rest : '\uFEFF' * (at ~/ 3) + rest;
}

/// Otzaria's `textHash` of a library book whose stored rows (`lineIndex, id` order; zstd
/// frames decoded, a TEXT value's own bytes, NULL empty) are [rows] and whose `line_note`
/// rows (`lineIndex, noteIndex` order; library DB only) are [notes]. Null when the book has
/// no rows or its text is empty. The 64-bit value as a Dart int (two's complement).
int? libraryBookTextFingerprint(List<Uint8List> rows, List<BookNoteRow> notes) {
  var h0 = _fnvOffset, h1 = _fnvOffset;
  var len = 0;
  void push(List<int> bytes) {
    for (var k = 0; k < bytes.length; k++) {
      final b = bytes[k];
      h0 = (h0 ^ b) * _fnvPrime;
      if (len + k >= 3) h1 = (h1 ^ b) * _fnvPrime;
    }
    len += bytes.length;
  }

  var noteAt = 0;
  final hasNotes = notes.isNotEmpty;
  var bookRows = 0;
  var firstRowBom = false, hasDataUri = false;
  var textLine = 0;
  for (final row in rows) {
    List<int> bytes = row;
    if (bookRows > 0) push(const [0x0A]);
    if (hasNotes) {
      final raw = _lossy(bytes);
      final rowText = bookRows == 0 && raw.startsWith('\uFEFF') ? raw.substring(1) : raw;
      final nextLine = textLine + 1 + '\n'.allMatches(rowText).length;
      final rowNotes = <int, List<BookNoteRow>>{};
      while (noteAt < notes.length && notes[noteAt].lineIndex < nextLine) {
        final note = notes[noteAt];
        if (note.lineIndex >= textLine) (rowNotes[note.lineIndex] ??= []).add(note);
        noteAt++;
      }
      final rehydrated = _rehydrateRow(rowText, textLine, rowNotes);
      textLine = nextLine;
      if (rehydrated != null) {
        bytes = utf8.encode(rehydrated);
      } else if (rowText.length != raw.length) {
        bytes = utf8.encode(rowText);
      }
    }
    if (_containsDataScheme(bytes)) hasDataUri = true;
    if (bookRows == 0 && bytes.length >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF) {
      firstRowBom = true;
    }
    push(utf8.encode(_stripDataUris(_lossy(bytes))));
    bookRows++;
  }
  if (bookRows == 0) return null;
  final skip = firstRowBom && hasDataUri ? (len < 3 ? len : 3) : 0;
  if (len - skip == 0) return null;
  final hash = skip == 0 ? h0 : h1;
  return hash == 0 ? 1 : hash;
}

/// Otzaria's `libraryBookContentFingerprint` (otzaria_search_engine 7.2.0) over a
/// seforim.db: the `textHash` the old engine stamps on a book, byte-identical, so an
/// index stamped by it stays valid.
extension OtzariaBookFingerprint on SeforimSqlDb {
  /// Book [bookId]'s textHash: null when [dbTitle] is given and is not the book's
  /// title, or the book has no text. With [withNotes] (the old engine's library source)
  /// the notes' bodies are put back in their lines.
  int? bookContentFingerprint(int bookId, {String? dbTitle, bool withNotes = true}) {
    final book = bookContentRows(bookId, dbTitle: dbTitle, withNotes: withNotes);
    return book == null ? null : libraryBookTextFingerprint(book.rows, book.notes);
  }
}
