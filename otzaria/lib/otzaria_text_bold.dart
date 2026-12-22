// Source-bold text of a book line: which parts of a line's original HTML are bold
// (otzaria_search_engine 7.6.2's "find in bold" display helpers, behaviour checked
// against its output in dev/otzaria-text/golden-762.json).
//
// Parts:
// - [sourceBoldRanges]: the bold ranges of a raw HTML line, in UTF-16 units, as the
//   reader sees them (whitespace and markup between bold characters stay inside one
//   range; any ordinary visible character that is not bold ends it).
// - [checkedSourceBoldRanges]: a caller's own ranges, refused (empty) when malformed.
// - [boldRangesContain]: whether a span lies inside one range.
//
// Bold means the source markup only: <b>, <strong>, <h1>-<h6>, or an inline
// `font-weight` of 600 or more. Reader font preferences and stylesheets are not source
// markup. Text inside <script>, <style> and <template> is never bold.
import 'otzaria_text_query.dart' show codePoints, isAttachedMark, isWhitespace;

/// Whether `[from, to)` lies inside one of [ranges] (sorted, disjoint).
bool boldRangesContain(List<(int, int)> ranges, int from, int to) {
  var lo = 0, hi = ranges.length;
  while (lo < hi) {
    final mid = (lo + hi) >> 1;
    if (ranges[mid].$2 <= from) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }
  return lo < ranges.length && ranges[lo].$1 <= from && to <= ranges[lo].$2;
}

/// A caller's bold ranges over [data] (UTF-16): kept only when they are in order, each
/// non-empty, none splits a surrogate pair and the last ends inside [data]; otherwise
/// empty (nothing counts as bold).
List<(int, int)> checkedSourceBoldRanges(String data, List<(int, int)> supplied) {
  var end = 0;
  final boundaries = <int>{};
  for (final (start, next) in supplied) {
    if (start < end || start >= next) return const [];
    boundaries.add(start);
    boundaries.add(next);
    end = next;
  }
  if (end > data.length) return const [];
  for (var i = 1; i < data.length; i++) {
    if (_isLowSurrogate(data.codeUnitAt(i)) && _isHighSurrogate(data.codeUnitAt(i - 1)) && boundaries.contains(i)) {
      return const [];
    }
  }
  return List.of(supplied);
}

bool _isHighSurrogate(int u) => u >= 0xD800 && u <= 0xDBFF;
bool _isLowSurrogate(int u) => u >= 0xDC00 && u <= 0xDFFF;

/// The bold ranges of the raw HTML line [raw], in UTF-16 units.
List<(int, int)> sourceBoldRanges(String raw) {
  final source = _BoldMarkup().line(raw);
  if (source.isEmpty) return const [];
  final ranges = <(int, int)>[];
  var previousBold = false;
  // Visible characters as the indexer's tag / entity stripping leaves them; a tag that
  // separates words becomes a space, which (as all whitespace) neither starts nor ends
  // a range.
  void visit(int start, int end, int c) {
    if (isWhitespace(c)) return;
    if (isAttachedMark(c)) {
      if (previousBold) ranges[ranges.length - 1] = (ranges.last.$1, end);
      return;
    }
    final bold = boldRangesContain(source, start, end);
    if (bold) {
      if (previousBold) {
        ranges[ranges.length - 1] = (ranges.last.$1, end);
      } else {
        ranges.add((start, end));
      }
    }
    previousBold = bold;
  }

  final cps = codePoints(raw);
  final at = List<int>.filled(cps.length + 1, 0);
  for (var i = 0; i < cps.length; i++) {
    at[i + 1] = at[i] + (cps[i] > 0xFFFF ? 2 : 1);
  }
  var tagEndPossible = true, entityEndPossible = true;
  var i = 0;
  while (i < cps.length) {
    final c = cps[i];
    if (c == 0x3C && tagEndPossible) {
      final close = cps.indexOf(0x3E, i + 1);
      if (close >= 0) {
        // a tag is dropped, or becomes a space when it separates words: nothing to visit
        i = close + 1;
        continue;
      }
      tagEndPossible = false;
    } else if (c == 0x26) {
      final space = _spaceEntityLength(cps, i);
      if (space > 0) {
        i += space;
        continue;
      }
      int? semi;
      var j = i + 1;
      while (entityEndPossible && j < cps.length) {
        if (cps[j] == 0x3B) {
          semi = j;
          break;
        }
        if (cps[j] == 0x26) {
          final s = _spaceEntityLength(cps, j);
          j += s > 0 ? s : 1;
        } else {
          j++;
        }
      }
      if (semi == null) entityEndPossible = false;
      if (semi != null && semi > i + 1) {
        i = semi + 1;
        continue;
      }
    }
    visit(at[i], at[i + 1], c);
    i++;
  }
  return ranges;
}

const _spaceEntities = ['&nbsp;', '&thinsp;', '&ensp;', '&emsp;'];

int _spaceEntityLength(List<int> cps, int at) {
  outer:
  for (final e in _spaceEntities) {
    if (at + e.length > cps.length) continue;
    for (var k = 0; k < e.length; k++) {
      if (cps[at + k] != e.codeUnitAt(k)) continue outer;
    }
    return e.length;
  }
  return 0;
}

final class _Element {
  _Element(this.name, this.weight, this.hidden);
  final String name;
  final int weight;
  final bool hidden;
}

const _voidTags = {
  'br', 'hr', 'img', 'input', 'meta', 'link', 'wbr', 'area', 'base', 'embed', 'param', 'source', 'track', 'col', //
};

// HTML closes an open <p> before these, even without </p>.
const _closesParagraph = {
  'address', 'article', 'aside', 'blockquote', 'details', 'dialog', 'dir', 'div', 'dd', 'dl', 'dt', 'fieldset', //
  'figcaption', 'figure', 'footer', 'form', 'header', 'hgroup', 'hr', 'li', 'main', 'menu', 'nav', 'ol', 'p', //
  'pre', 'search', 'section', 'table', 'ul', //
};

bool _isHeading(String name) => name.length == 2 && name[0] == 'h' && name.codeUnitAt(1) >= 0x31 && name.codeUnitAt(1) <= 0x36;

/// The open-element stack of one HTML line, with each element's font weight.
final class _BoldMarkup {
  static const _maxDepth = 256;
  static const _maxTagBytes = 64 << 10;

  final _stack = <_Element>[];
  bool _disabled = false;

  /// The bold text ranges of [raw] (UTF-16 units); empty when the markup is too deep or
  /// a tag too long to follow.
  List<(int, int)> line(String raw) {
    final ranges = <(int, int)>[];
    var at = 0;
    while (at < raw.length && !_disabled) {
      final lt = raw.indexOf('<', at);
      final next = lt < 0 ? raw.length : lt;
      if (at < next && _stack.isNotEmpty && _stack.last.weight >= 600 && !_stack.last.hidden) {
        ranges.add((at, next));
      }
      if (next == raw.length) break;
      if (raw.startsWith('<!--', next)) {
        final end = raw.indexOf('-->', next + 4);
        if (end < 0) break;
        at = end + 3;
        continue;
      }
      final gt = raw.indexOf('>', next + 1);
      if (gt < 0) {
        if (_utf8Length(raw, next + 1, raw.length) > _maxTagBytes) _disabled = true;
        break;
      }
      _tag(raw.substring(next + 1, gt));
      at = gt + 1;
    }
    return _disabled ? const [] : ranges;
  }

  void _truncateTo(int index) => _stack.removeRange(index, _stack.length);

  /// Truncates at the nearest open element named in [close], stopping at one in [boundary].
  void _closeNearest(Set<String> close, Set<String> boundary) {
    for (var i = _stack.length - 1; i >= 0; i--) {
      final open = _stack[i].name;
      if (close.contains(open)) {
        _truncateTo(i);
        return;
      }
      if (boundary.contains(open)) return;
    }
  }

  void _tag(String body) {
    final closing = body.startsWith('/');
    if (closing) body = body.substring(1);
    var nameLength = 0;
    while (nameLength < body.length && _isAsciiAlnum(body.codeUnitAt(nameLength))) {
      nameLength++;
    }
    if (nameLength == 0) return;
    final name = body.substring(0, nameLength).toLowerCase();
    final isVoid = _voidTags.contains(name);
    final selfClosing = body.trimRight().endsWith('/');
    if ((isVoid || selfClosing) && name != 'hr') return;
    if (!isVoid && (nameLength > 128 || _utf8Length(body, 0, body.length) > _maxTagBytes)) {
      _disabled = true;
      _stack.clear();
      return;
    }
    if (closing) {
      for (var i = _stack.length - 1; i >= 0; i--) {
        if (_stack[i].name == name) {
          _truncateTo(i);
          break;
        }
      }
      return;
    }
    if (_closesParagraph.contains(name) || _isHeading(name)) {
      _closeNearest(const {'p'}, const {'button', 'table', 'td', 'th', 'html', 'template'});
    }
    // optional end tags of list items and description entries, up to their list
    if (name == 'li') _closeNearest(const {'li'}, const {'ul', 'ol'});
    if (name == 'dt' || name == 'dd') _closeNearest(const {'dt', 'dd'}, const {'dl'});
    // row groups close an earlier row group (or a row of an implied tbody) of their table
    if (name == 'tbody' || name == 'thead' || name == 'tfoot') {
      var table = -1;
      for (var i = _stack.length - 1; i >= 0; i--) {
        if (_stack[i].name == 'table') {
          table = i;
          break;
        }
      }
      if (table >= 0) {
        var prior = -1;
        for (var i = table + 1; i < _stack.length && prior < 0; i++) {
          final n = _stack[i].name;
          if (n == 'tbody' || n == 'thead' || n == 'tfoot') prior = i;
        }
        for (var i = table + 1; i < _stack.length && prior < 0; i++) {
          if (_stack[i].name == 'tr') prior = i;
        }
        if (prior >= 0) _truncateTo(prior);
      }
    }
    if (name == 'optgroup') _closeNearest(const {'option'}, const {'select', 'optgroup'});
    switch (name) {
      case 'td' || 'th':
        _closeNearest(const {'td', 'th'}, const {'tr', 'table'});
      case 'tr':
        _closeNearest(const {'tr'}, const {'table'});
      case 'option':
        _closeNearest(const {'option'}, const {'select', 'datalist'});
      case 'optgroup':
        _closeNearest(const {'optgroup'}, const {'select'});
      case 'rt' || 'rp':
        _closeNearest(const {'rt', 'rp'}, const {'ruby'});
      default:
        if (_isHeading(name)) _closeNearest(const {'h1', 'h2', 'h3', 'h4', 'h5', 'h6'}, const {'html', 'table', 'td', 'th'});
    }
    if (isVoid || selfClosing) return;
    if (_stack.length == _maxDepth) {
      _disabled = true;
      _stack.clear();
      return;
    }
    final parent = _stack.isEmpty ? null : _stack.last;
    final defaultWeight = _isHeading(name) || name == 'b' || name == 'strong' ? 700 : (parent?.weight ?? 400);
    _stack.add(_Element(
      name,
      _attributeWeight(body.substring(nameLength)) ?? defaultWeight,
      (parent?.hidden ?? false) || name == 'script' || name == 'style' || name == 'template',
    ));
  }
}

bool _isAsciiAlnum(int c) => (c >= 0x30 && c <= 0x39) || (c >= 0x41 && c <= 0x5A) || (c >= 0x61 && c <= 0x7A);

int _utf8Length(String s, int start, int end) {
  // ASCII-only lengths need no count: a code unit is at most 3 UTF-8 bytes
  if ((end - start) * 3 <= _BoldMarkup._maxTagBytes) return end - start;
  var n = 0;
  for (var i = start; i < end; i++) {
    final u = s.codeUnitAt(i);
    if (u < 0x80) {
      n += 1;
    } else if (u < 0x800) {
      n += 2;
    } else if (_isHighSurrogate(u) && i + 1 < end && _isLowSurrogate(s.codeUnitAt(i + 1))) {
      n += 4;
      i++;
    } else {
      n += 3;
    }
  }
  return n;
}

String _trimStart(String s) {
  var i = 0;
  while (i < s.length && isWhitespace(s.codeUnitAt(i))) {
    i++;
  }
  return s.substring(i);
}

String _trim(String s) {
  var e = s.length;
  while (e > 0 && isWhitespace(s.codeUnitAt(e - 1))) {
    e--;
  }
  return _trimStart(s.substring(0, e));
}

/// The font weight of a tag's inline `style` attribute, if it sets one.
int? _attributeWeight(String attributes) {
  while (attributes.isNotEmpty) {
    attributes = _trimStart(attributes);
    var end = 0;
    while (end < attributes.length && !isWhitespace(attributes.codeUnitAt(end)) && attributes[end] != '=') {
      end++;
    }
    final name = attributes.substring(0, end);
    attributes = _trimStart(attributes.substring(end));
    if (!attributes.startsWith('=')) {
      if (end == 0) return null;
      continue;
    }
    attributes = _trimStart(attributes.substring(1));
    final String value;
    if (attributes.startsWith('"') || attributes.startsWith("'")) {
      final close = attributes.indexOf(attributes[0], 1);
      if (close < 0) return null;
      value = attributes.substring(1, close);
      attributes = attributes.substring(close + 1);
    } else {
      var e = 0;
      while (e < attributes.length && !isWhitespace(attributes.codeUnitAt(e))) {
        e++;
      }
      value = attributes.substring(0, e);
      attributes = attributes.substring(e);
    }
    if (name.toLowerCase() == 'style') return _styleWeight(value);
  }
  return null;
}

/// The last valid `font-weight` declaration (an `!important` one wins over later plain ones).
int? _styleWeight(String style) {
  int? result;
  var resultImportant = false;
  for (final declaration in style.split(';')) {
    final colon = declaration.indexOf(':');
    if (colon < 0) continue;
    if (_trim(declaration.substring(0, colon)).toLowerCase() != 'font-weight') continue;
    var value = _trim(declaration.substring(colon + 1));
    var important = false;
    final bang = value.indexOf('!');
    if (bang >= 0) {
      if (_trim(value.substring(bang + 1)).toLowerCase() != 'important') continue;
      value = _trim(value.substring(0, bang));
      important = true;
    }
    final lower = value.toLowerCase();
    final int? weight;
    if (lower == 'bold') {
      weight = 700;
    } else if (lower == 'normal') {
      weight = 400;
    } else {
      final n = _parseU16(value);
      weight = n != null && n >= 100 && n <= 900 && n % 100 == 0 ? n : null;
    }
    if (weight != null && (important || !resultImportant)) {
      result = weight;
      resultImportant = important;
    }
  }
  return result;
}

/// An unsigned 16-bit decimal: an optional `+`, then ASCII digits only.
int? _parseU16(String s) {
  var i = s.startsWith('+') ? 1 : 0;
  if (i == s.length) return null;
  var n = 0;
  for (; i < s.length; i++) {
    final d = s.codeUnitAt(i) - 0x30;
    if (d < 0 || d > 9) return null;
    n = n * 10 + d;
    if (n > 0xFFFF) return null;
  }
  return n;
}
