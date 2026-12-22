/// Footnotes laid out as Otzaria 7.6.2 indexes them (roadmap G13, the opt-in
/// `NoteLayout.otzaria` of an index of lines of parts).
///
/// Otzaria 7.6.2 (otzaria_search_engine e5b040a) indexes a line in two steps,
/// read in its source:
/// 1. `inline_notes::rehydrate_inline_notes` puts each `line_note` body back
///    into the line as `<i class="footnote">body</i>`: at its `charPos` (UTF-16
///    units of the stored line, an entity one unit), else after its marker,
///    else at the end; a line already holding a body outside a sup is left
///    alone.
/// 2. `note_spans` + `note_positions::note_tokens` cut the line's footnote
///    markers (`<sup class="footnote-marker">` content) and footnote bodies
///    (an element of class `footnote` outside a sup) out of the line: the
///    rest (the body) keeps consecutive word positions across them, and each
///    run of adjacent markers / bodies (no word between them) is a domain of
///    its own after the body, apart from the next.
///
/// [otzariaNoteParts] gives the same layout as a text of parts
/// ([joinLineParts]): the line with each marker's and body's content
/// replaced by a space (no word joins across a cut, as Otzaria analyzes each
/// piece apart), then one part per domain (its markers and bodies in order).
/// The rules are this package's own code, written to match those functions.
library;

import 'models.dart' show NoteLayout, joinLineParts;
import 'note_ids.dart' show lineHoldsFootnoteBody, lineNoteParts;

/// One `line_note` row of a line (schema 7).
class LineNote {
  const LineNote(this.charPos, this.hasMarker, this.body);

  /// `line_note.charPos`: UTF-16 offset in the stored line, an HTML entity
  /// counted as one unit; negative when absent.
  final int charPos;

  /// `line_note.hasMarker`: the note had a marker sup in the line.
  final bool hasMarker;

  /// The footnote body (HTML).
  final String body;
}

const _space = r'[\t\n\x0B\x0C\r \u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000\uFEFF]';
final _sup = RegExp(r'<sup\b[^>]*>.*?</sup>', caseSensitive: false, dotAll: true);
final _marker = RegExp(r'<sup\b[^>]*\bfootnote-marker\b[^>]*>.*?</sup>', caseSensitive: false, dotAll: true);
final _bodyStart =
    RegExp('^$_space*<i\\b[^>]*\\bclass$_space*=$_space*"[^"]*\\bfootnote\\b', caseSensitive: false);

/// Closing tags a body may be put after (inline formatting); a closing block
/// tag stays after the body, so the body stays in its paragraph.
const _inlineTags = {
  'b', 'i', 'em', 'strong', 'u', 's', 'strike', 'span', 'sup', 'sub', 'small', 'big', 'font', //
  'del', 'ins', 'a', 'abbr', 'acronym', 'cite', 'code', 'dfn', 'kbd', 'q', 'samp', 'tt', 'var',
  'mark', 'bdi', 'bdo', 'ruby', 'rt', 'rp',
};

bool _isHigh(int u) => u >= 0xD800 && u <= 0xDBFF;

/// Where a body goes: an offset in the line, and whether it falls between
/// the two halves of a surrogate pair.
class _At implements Comparable<_At> {
  const _At(this.at, [this.splits = false]);
  final int at;
  final bool splits;
  @override
  int compareTo(_At o) => at != o.at ? at.compareTo(o.at) : (splits ? 1 : 0) - (o.splits ? 1 : 0);
  @override
  bool operator ==(Object o) => o is _At && o.at == at && o.splits == splits;
  @override
  int get hashCode => Object.hash(at, splits);
}

/// After [visible] visible UTF-16 units of [html] (tags take none, an entity
/// of under 10 units takes one), past the inline closing tags right after.
_At _insertionPoint(String html, int visible) {
  final len = html.length;
  var seen = 0, i = 0;
  while (i < len && seen < visible) {
    final c = html.codeUnitAt(i);
    if (c == 0x3C /* < */) {
      final close = html.indexOf('>', i);
      if (close < 0) return _At(len);
      i = close + 1;
      continue;
    }
    if (c == 0x26 /* & */) {
      final end = html.indexOf(';', i + 1);
      i = end >= 0 && end - i < 10 ? end + 1 : i + 1;
    } else if (_isHigh(c) && i + 1 < len) {
      if (seen + 1 == visible) return _At(i, true);
      seen++;
      i += 2;
    } else {
      i++;
    }
    seen++;
  }
  if (seen < visible) return _At(len);
  return _At(_afterInlineClosings(html, i));
}

int _afterInlineClosings(String html, int at) {
  while (html.startsWith('</', at)) {
    final close = html.indexOf('>', at);
    if (close < 0) break;
    if (!_inlineTags.contains(html.substring(at + 2, close).trimRight().toLowerCase())) break;
    at = close + 1;
  }
  return at;
}

bool _onlyTagsBetween(String html, int at, int end) {
  while (at < end) {
    if (html.codeUnitAt(at) != 0x3C) return false;
    final close = html.indexOf('>', at);
    if (close < 0 || close >= end) return false;
    at = close + 1;
  }
  return at == end;
}

/// [line] with its `line_note` bodies [notes] (in `noteIndex` order) put back
/// as `<i class="footnote">body</i>`, by Otzaria 7.6.2's rule (see the
/// library doc); null when unchanged (no notes, or the line already holds a
/// body outside a sup).
String? rehydrateLineNotes(String line, List<LineNote> notes) {
  if (notes.isEmpty || lineHoldsFootnoteBody(line)) return null;
  final sups = _sup.allMatches(line).toList();
  final markers = [
    for (final m in _marker.allMatches(line))
      if (!_bodyStart.hasMatch(line.substring(m.end))) m
  ];
  var anchored = 0;
  (int, _At)? previous;
  final inserts = <(_At, int)>[];
  for (var order = 0; order < notes.length; order++) {
    final note = notes[order];
    final marker = note.hasMarker && anchored < markers.length ? markers[anchored] : null;
    _At at;
    if (note.charPos >= 0) {
      at = _insertionPoint(line, note.charPos);
      // a body never goes inside a sup: past the sup the scan stopped in, or
      // (only across complete empty tags) past this note's own empty marker
      final inside = sups.where((s) => s.end > at.at).firstOrNull;
      RegExpMatch? sup = inside != null && inside.start < at.at ? inside : null;
      if (sup == null && marker != null && at.at <= marker.start && _onlyTagsBetween(line, at.at, marker.start)) {
        sup = marker;
      }
      if (sup != null) at = _At(_afterInlineClosings(line, sup.end));
      // bodies sharing a charPos keep their order
      if (previous != null && previous.$1 == note.charPos && previous.$2.compareTo(at) > 0) at = previous.$2;
      previous = (note.charPos, at);
    } else {
      at = marker != null ? _At(marker.end) : _At(line.length);
      previous = null;
    }
    if (note.hasMarker) anchored++;
    inserts.add((at, order));
  }
  inserts.sort((a, b) {
    final c = a.$1.compareTo(b.$1);
    return c != 0 ? c : a.$2.compareTo(b.$2);
  });
  final out = StringBuffer();
  var last = 0;
  for (var n = 0; n < inserts.length; n++) {
    final (at, order) = inserts[n];
    out.write(line.substring(last, at.at));
    last = at.at;
    // a cut inside a surrogate pair: each lone half reads as U+FFFD
    if (at.splits && (n == 0 || inserts[n - 1].$1 != at)) out.write('\uFFFD');
    out.write('<i class="footnote">${notes[order].body}</i>');
    if (at.splits && (n + 1 == inserts.length || inserts[n + 1].$1 != at)) {
      out.write('\uFFFD');
      last += 2;
    }
  }
  out.write(line.substring(last));
  return out.toString();
}

const _voidTags = {'br', 'hr', 'img', 'input', 'meta', 'link', 'wbr', 'area', 'base', 'embed', 'param', 'source', 'track', 'col'};
final _tagName = RegExp(r'^[A-Za-z0-9]+');

/// Whether the attributes text [attrs] has [cls] among its `class` values
/// (ASCII case-insensitive).
bool _hasClass(String attrs, String cls) {
  var a = attrs;
  while (a.isNotEmpty) {
    a = a.trimLeft();
    var end = a.indexOf(RegExp(r'[\s=]'));
    if (end < 0) end = a.length;
    final name = a.substring(0, end);
    a = a.substring(end).trimLeft();
    if (!a.startsWith('=')) {
      if (end == 0) return false;
      continue;
    }
    a = a.substring(1).trimLeft();
    String value;
    if (a.startsWith('"') || a.startsWith("'")) {
      final close = a.indexOf(a[0], 1);
      if (close < 0) return false;
      value = a.substring(1, close);
      a = a.substring(close + 1);
    } else {
      var e = a.indexOf(RegExp(r'\s'));
      if (e < 0) e = a.length;
      value = a.substring(0, e);
      a = a.substring(e);
    }
    if (name.toLowerCase() == 'class') {
      return value.split(RegExp(r'[ \t\n\f\r]+')).any((w) => w.toLowerCase() == cls);
    }
  }
  return false;
}

/// The content ranges of [html]'s footnote markers (`<sup>` of class
/// `footnote-marker`) and bodies (an element of class `footnote` outside a
/// sup), outermost only, in order: Otzaria's `raw_note_ranges`.
List<(int, int)> footnoteRanges(String html) {
  if (!html.toLowerCase().contains('footnote')) return const [];
  final out = <(int, int)>[];
  final stack = <(String, int, bool)>[]; // (name, content start, is a marker or body)
  var at = 0;
  while (true) {
    final lt = html.indexOf('<', at);
    if (lt < 0) break;
    final gt = html.indexOf('>', lt);
    if (gt < 0) break;
    at = gt + 1;
    var body = html.substring(lt + 1, gt);
    final closing = body.startsWith('/');
    if (closing) body = body.substring(1);
    final name = _tagName.firstMatch(body)?.group(0)?.toLowerCase();
    if (name == null) continue;
    if (closing) {
      final i = stack.lastIndexWhere((o) => o.$1 == name);
      if (i < 0) {
        stack.clear();
        continue;
      }
      final open = stack[i];
      if (open.$3 && open.$2 < lt) out.add((open.$2, lt));
      stack.removeRange(i, stack.length);
      continue;
    }
    if (body.trimRight().endsWith('/') || _voidTags.contains(name)) continue;
    final attrs = body.substring(name.length);
    final inside = stack.any((o) => o.$3);
    final inSup = stack.any((o) => o.$1 == 'sup');
    final kind = !inside &&
        ((name == 'sup' && _hasClass(attrs, 'footnote-marker')) ||
            (!inSup && name != 'sup' && _hasClass(attrs, 'footnote')));
    if (!kind && stack.isEmpty && name != 'sup') continue;
    stack.add((name, gt + 1, kind));
  }
  return out;
}

final _tagOrEntity = RegExp(r'<[^>]*>|&[^;]+;');
final _wordChar = RegExp(r'[\p{L}\p{N}]', unicode: true);

/// [line] (stored HTML) with its `line_note` bodies [notes] as Otzaria 7.6.2
/// indexes them (see the library doc), as a line and its parts: the line
/// with every footnote marker's and body's content cut out (a space in its
/// place), and one part per run of adjacent markers / bodies (no word
/// between them), each run's contents joined by spaces. A line with no
/// marker, body or note: ([line], null).
(String, List<String>?) otzariaNoteParts(String line, List<LineNote>? notes) {
  final html = notes == null || notes.isEmpty ? line : rehydrateLineNotes(line, notes) ?? line;
  final ranges = footnoteRanges(html);
  if (ranges.isEmpty) return (html, null);
  final body = StringBuffer();
  final domains = <String>[];
  StringBuffer? domain;
  var last = 0;
  for (final (start, end) in ranges) {
    final between = html.substring(last, start);
    body
      ..write(between)
      ..write(' ');
    final content = html.substring(start, end);
    if (domain != null && !_wordChar.hasMatch(between.replaceAll(_tagOrEntity, ' '))) {
      domain
        ..write(' ')
        ..write(content);
    } else {
      if (domain != null) domains.add(domain.toString());
      domain = StringBuffer(content);
    }
    last = end;
  }
  domains.add(domain.toString());
  body.write(html.substring(last));
  return (body.toString(), domains);
}

/// [otzariaNoteParts] as the one text an index of lines of parts reads and
/// a host gives back for the line ([joinLineParts]).
String otzariaNoteLayout(String line, List<LineNote>? notes) {
  final (text, parts) = otzariaNoteParts(line, notes);
  return joinLineParts(text, parts);
}

/// The text an index of [layout] reads for [line] with its `line_note` rows
/// [notes] (the builder's rule; every reader gives back the same):
/// [NoteLayout.appended]: the line with the bodies as parts ([lineNoteParts]),
/// [NoteLayout.otzaria]: [otzariaNoteLayout].
String lineTextForLayout(NoteLayout layout, String line, List<LineNote>? notes) => switch (layout) {
      NoteLayout.appended => joinLineParts(line, lineNoteParts(line, notes?.map((n) => n.body).toList())),
      NoteLayout.otzaria => otzariaNoteLayout(line, notes),
    };
