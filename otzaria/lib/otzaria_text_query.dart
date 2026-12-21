// Otzaria's query text rules (otzaria_search_engine 7.2.0 `hebrew_query.rs` and
// `hebrew_tokenizer.rs`, MIT, Copyright (c) 2026 otzaria; see THIRD-PARTY-NOTICES.md),
// in Dart, step for step, so the results equal the old engine's byte for byte: the query
// sanitizing and word split, the index tokenizer's word boundaries and token text, the
// mark and presentation-form folding, the tag rule of the display text, and the per-word
// spelling / affix expansions the display highlight paints.
//
// Strings are worked on as lists of code points (the old engine worked on UTF-8 chars);
// offsets handed out are UTF-16 units, as Dart strings count them.
import 'otzaria_text_alnum.dart';

// ── Code point helpers ──────────────────────────────────────────────────────

/// The code points of [s].
List<int> codePoints(String s) => s.runes.toList(growable: false);

/// The string of `cps[start..end)`.
String fromCodePoints(List<int> cps, [int start = 0, int? end]) => String.fromCharCodes(cps, start, end);

/// UTF-16 units of `cps[start..end)`.
int utf16Length(List<int> cps, int start, int end) {
  var n = 0;
  for (var i = start; i < end; i++) {
    n += cps[i] > 0xFFFF ? 2 : 1;
  }
  return n;
}

/// Rust's `char::is_whitespace` (the Unicode White_Space property).
bool isWhitespace(int c) =>
    (c >= 0x09 && c <= 0x0D) ||
    c == 0x20 ||
    c == 0x85 ||
    c == 0xA0 ||
    c == 0x1680 ||
    (c >= 0x2000 && c <= 0x200A) ||
    c == 0x2028 ||
    c == 0x2029 ||
    c == 0x202F ||
    c == 0x205F ||
    c == 0x3000;

/// Rust's `str::trim` (White_Space; Dart's own trim also drops U+FEFF).
String rustTrim(String s) {
  final c = codePoints(s);
  var a = 0, b = c.length;
  while (a < b && isWhitespace(c[a])) {
    a++;
  }
  while (b > a && isWhitespace(c[b - 1])) {
    b--;
  }
  return fromCodePoints(c, a, b);
}

/// Rust's `str::split_whitespace`.
List<String> splitWhitespace(String s) {
  final c = codePoints(s);
  final out = <String>[];
  var i = 0;
  while (i < c.length) {
    while (i < c.length && isWhitespace(c[i])) {
      i++;
    }
    final start = i;
    while (i < c.length && !isWhitespace(c[i])) {
      i++;
    }
    if (i > start) out.add(fromCodePoints(c, start, i));
  }
  return out;
}

/// Orders strings by code point, as Rust compares `str` (Dart's `compareTo` orders by UTF-16 unit).
int compareCodePoints(String a, String b) {
  final x = a.runes.iterator, y = b.runes.iterator;
  while (true) {
    final hx = x.moveNext(), hy = y.moveNext();
    if (!hx) return hy ? -1 : 0;
    if (!hy) return 1;
    if (x.current != y.current) return x.current < y.current ? -1 : 1;
  }
}

bool _isAsciiAlnum(int c) => (c >= 0x30 && c <= 0x39) || (c >= 0x41 && c <= 0x5A) || (c >= 0x61 && c <= 0x7A);

final _cased = RegExp(r'\p{Cased}', unicode: true);
final _caseIgnorable = RegExp(r'\p{Case_Ignorable}', unicode: true);

String _lowerChar(int c) {
  if (c < 0x80) return String.fromCharCode(c >= 0x41 && c <= 0x5A ? c + 32 : c);
  return String.fromCharCode(c).toLowerCase();
}

/// Rust's `str::to_lowercase`: each char's lowercase mapping, and a capital sigma at a
/// word's end as the final form.
String rustLowercase(String s) {
  final c = codePoints(s);
  final out = StringBuffer();
  bool cased(int i) => _cased.hasMatch(String.fromCharCode(c[i]));
  bool ignorable(int i) => _caseIgnorable.hasMatch(String.fromCharCode(c[i]));
  for (var i = 0; i < c.length; i++) {
    if (c[i] == 0x03A3) {
      var j = i - 1;
      while (j >= 0 && ignorable(j)) {
        j--;
      }
      final before = j >= 0 && cased(j);
      var k = i + 1;
      while (k < c.length && ignorable(k)) {
        k++;
      }
      final after = k < c.length && cased(k);
      out.write(before && !after ? '\u03C2' : '\u03C3');
    } else {
      out.write(_lowerChar(c[i]));
    }
  }
  return out.toString();
}

/// tantivy's `LowerCaser`: each char's own lowercase mapping.
String charwiseLowercase(String s) {
  final out = StringBuffer();
  for (final c in s.runes) {
    out.write(_lowerChar(c));
  }
  return out.toString();
}

// ── Option keys (Otzaria's per-word search options) ────────────────────────

const optTypo = 'שגיאות כתיב';
const optMatchNikud = 'ניקוד';
const optMatchTaamim = 'טעמים';
const _optPrefix = 'קידומות';
const _optSuffix = 'סיומות';
const _optGramPrefix = 'קידומות דקדוקיות';
const _optGramSuffix = 'סיומות דקדוקיות';
const _optSpelling = 'כתיב מלא/חסר';
const _optPartial = 'חלק ממילה';
const _optAramaicPrefix = 'קידומות ארמיות';
const _optAramaicSuffix = 'סיומות ארמיות';
const _optIgnoreQuotes = 'התעלם מגרשיים';

const _gramPrefixAltsA = ['ו', 'מ', 'דא', 'כש', 'כ', 'ב', 'ש', 'ל', 'ה', 'ד'];
const _minGramPrefixRootLetters = 3;
const _minGramSuffixRootLetters = 3;
const _gramPrefixAltsB = ['כש', 'כ', 'ב', 'ש', 'ל', 'ה', 'ד'];
const _heAlts = ['ה'];
const _aramaicPrefixAltsA = ['ו', 'מ', 'דא', 'א', 'כש', 'כ', 'ב', 'ש', 'ל', 'ה', 'ד'];
const _gramSuffixAlts = [
  'ותי', 'ותיך', 'ותיו', 'ותיה', 'ותינו', 'ותיכם', 'ותיכן', 'ותיהם', 'ותיהן', 'יות', 'יי', 'יך', 'יו', //
  'יה', 'יא', 'תא', 'ינו', 'יכם', 'יכן', 'יהם', 'יהן', 'י', 'ך', 'ו', 'ה', 'נו', 'כם', 'כן', 'ם', 'ן', //
  'ים', 'ות',
];
const _verbSuffixAlts = ['תי', 'ת', 'תם', 'תן'];
const _heStemAlts = ['ות', 'ת'];

/// Cap on spelling branches (shared by search and display).
const maxSpellingBranches = 32;

/// otzaria_search_engine `MAX_TOKEN_BYTES`.
const maxTokenBytes = 128;

/// Otzaria's per-word options.
final class WordFlags {
  const WordFlags({
    this.typo = false,
    this.prefix = false,
    this.suffix = false,
    this.gramPrefix = false,
    this.gramSuffix = false,
    this.spelling = false,
    this.partial = false,
    this.aramaicPrefix = false,
    this.aramaicSuffix = false,
    this.ignoreQuotes = false,
  });

  factory WordFlags.fromMap(Map<String, bool> map) {
    bool get(String key) => map[key] ?? false;
    return WordFlags(
      typo: get(optTypo),
      prefix: get(_optPrefix),
      suffix: get(_optSuffix),
      gramPrefix: get(_optGramPrefix),
      gramSuffix: get(_optGramSuffix),
      spelling: get(_optSpelling),
      partial: get(_optPartial),
      aramaicPrefix: get(_optAramaicPrefix),
      aramaicSuffix: get(_optAramaicSuffix),
      ignoreQuotes: get(_optIgnoreQuotes),
    );
  }

  final bool typo, prefix, suffix, gramPrefix, gramSuffix, spelling, partial, aramaicPrefix, aramaicSuffix;
  final bool ignoreQuotes;

  /// A morphological expansion that waives the word's token boundaries.
  bool get hasExpansion => prefix || suffix || gramPrefix || gramSuffix || partial || aramaicPrefix;
}

/// The options of word [index], keyed `"{word}_{index}"`.
WordFlags wordFlagsAt(List<String> words, int index, Map<String, Map<String, bool>> searchOptions) {
  final map = searchOptions['${words[index]}_$index'];
  return map == null ? const WordFlags() : WordFlags.fromMap(map);
}

// ── Marks, invisible chars, presentation forms ─────────────────────────────

bool isAttachedMark(int c) => c >= 0x0591 && c <= 0x05C7 && c != 0x05BE && c != 0x05C0 && c != 0x05C3 && c != 0x05C6;

bool isGeneralCombiningMark(int c) => c >= 0x0300 && c <= 0x036F;

bool isWordMark(int c) => isAttachedMark(c) || isGeneralCombiningMark(c) || c == 0xFB1E;

bool isInvisibleChar(int c) =>
    (c >= 0x200B && c <= 0x200F) || (c >= 0x202A && c <= 0x202E) || (c >= 0x2066 && c <= 0x2069) || c == 0xFEFF;

/// Combining grapheme joiner.
const cgj = 0x034F;

/// Unicode canonical combining class of a word mark; 0 for every other char.
int markCombiningClass(int c) {
  if (c >= 0x05B0 && c <= 0x05B7) return 10 + (c - 0x05B0);
  if (c == 0x05B8 || c == 0x05C7) return 18;
  if (c == 0x05B9 || c == 0x05BA) return 19;
  if (c == 0x05BB) return 20;
  if (c == 0x05BC) return 21;
  if (c == 0x05BD) return 22;
  if (c == 0x05BF) return 23;
  if (c == 0x05C1) return 24;
  if (c == 0x05C2) return 25;
  if (c == 0x0591 || c == 0x0596 || c == 0x059B || (c >= 0x05A2 && c <= 0x05A7) || c == 0x05AA || c == 0x05C5) {
    return 220;
  }
  if (c == 0x059A || c == 0x05AD) return 222;
  if (c == 0x05AE) return 228;
  if ((c >= 0x0592 && c <= 0x05AF) || c == 0x05C4) return 230;
  if (c >= 0x0334 && c <= 0x0338) return 1;
  if (c == 0x0321 || c == 0x0322 || c == 0x0327 || c == 0x0328) return 202;
  if (c == 0x031B) return 216;
  if ((c >= 0x0316 && c <= 0x0319) ||
      (c >= 0x031C && c <= 0x0320) ||
      (c >= 0x0323 && c <= 0x0326) ||
      (c >= 0x0329 && c <= 0x0333) ||
      (c >= 0x0339 && c <= 0x033C) ||
      (c >= 0x0347 && c <= 0x0349) ||
      c == 0x034D ||
      c == 0x034E ||
      (c >= 0x0353 && c <= 0x0356) ||
      c == 0x0359 ||
      c == 0x035A) {
    return 220;
  }
  if (c == 0x0315 || c == 0x031A || c == 0x0358) return 232;
  if (c == 0x035C || c == 0x035F || c == 0x0362) return 233;
  if (c == 0x035D || c == 0x035E || c == 0x0360 || c == 0x0361) return 234;
  if (c == 0x0345) return 240;
  if ((c >= 0x0300 && c <= 0x034E) || (c >= 0x0350 && c <= 0x036F)) return 230;
  return 0;
}

/// [s] with every run of marks stably sorted by [markCombiningClass], CGJ dropped.
List<int> canonicalMarkOrder(List<int> s) {
  var prev = 0;
  var inOrder = true;
  for (final c in s) {
    final cls = markCombiningClass(c);
    if (c == cgj || !(cls == 0 || prev <= cls)) {
      inOrder = false;
      break;
    }
    prev = cls;
  }
  if (inOrder) return s;
  final out = <int>[];
  final run = <int>[];
  void flush() {
    // a stable sort by class
    final sorted = [for (var i = 0; i < run.length; i++) i]
      ..sort((a, b) {
        final d = markCombiningClass(run[a]) - markCombiningClass(run[b]);
        return d != 0 ? d : a - b;
      });
    out.addAll(sorted.map((i) => run[i]));
    run.clear();
  }

  for (final c in s) {
    if (c == cgj) continue;
    if (markCombiningClass(c) == 0) {
      flush();
      out.add(c);
    } else {
      run.add(c);
    }
  }
  flush();
  return out;
}

const _presentationForms = <int, String>{
  0xFB1D: '\u05D9\u05B4',
  0xFB1E: '',
  0xFB1F: '\u05F2\u05B7',
  0xFB20: '\u05E2',
  0xFB21: '\u05D0',
  0xFB22: '\u05D3',
  0xFB23: '\u05D4',
  0xFB24: '\u05DB',
  0xFB25: '\u05DC',
  0xFB26: '\u05DD',
  0xFB27: '\u05E8',
  0xFB28: '\u05EA',
  0xFB2A: '\u05E9\u05C1',
  0xFB2B: '\u05E9\u05C2',
  0xFB2C: '\u05E9\u05BC\u05C1',
  0xFB2D: '\u05E9\u05BC\u05C2',
  0xFB2E: '\u05D0\u05B7',
  0xFB2F: '\u05D0\u05B8',
  0xFB30: '\u05D0\u05BC',
  0xFB31: '\u05D1\u05BC',
  0xFB32: '\u05D2\u05BC',
  0xFB33: '\u05D3\u05BC',
  0xFB34: '\u05D4\u05BC',
  0xFB35: '\u05D5\u05BC',
  0xFB36: '\u05D6\u05BC',
  0xFB38: '\u05D8\u05BC',
  0xFB39: '\u05D9\u05BC',
  0xFB3A: '\u05DA\u05BC',
  0xFB3B: '\u05DB\u05BC',
  0xFB3C: '\u05DC\u05BC',
  0xFB3E: '\u05DE\u05BC',
  0xFB40: '\u05E0\u05BC',
  0xFB41: '\u05E1\u05BC',
  0xFB43: '\u05E3\u05BC',
  0xFB44: '\u05E4\u05BC',
  0xFB46: '\u05E6\u05BC',
  0xFB47: '\u05E7\u05BC',
  0xFB48: '\u05E8\u05BC',
  0xFB49: '\u05E9\u05BC',
  0xFB4A: '\u05EA\u05BC',
  0xFB4B: '\u05D5\u05B9',
  0xFB4C: '\u05D1\u05BF',
  0xFB4D: '\u05DB\u05BF',
  0xFB4E: '\u05E4\u05BF',
  0xFB4F: '\u05D0\u05DC',
};

/// The canonical decomposition of a Hebrew presentation form, null for any other char.
String? foldPresentationForm(int c) => (c >= 0xFB1D && c <= 0xFB4F) ? _presentationForms[c] : null;

String foldPresentationForms(String text) {
  final out = StringBuffer();
  for (final c in text.runes) {
    out.write(foldPresentationForm(c) ?? String.fromCharCode(c));
  }
  return out.toString();
}

/// The text in the index term dictionary's shape: presentation forms folded, word marks
/// dropped, lowercased.
String normalizeForIndex(String text) {
  final out = StringBuffer();
  for (final c in foldPresentationForms(text).runes) {
    if (!isWordMark(c)) out.writeCharCode(c);
  }
  return rustLowercase(out.toString());
}

/// Geresh and gershayim (ASCII and Hebrew) removed.
String stripQuoteChars(String s) =>
    String.fromCharCodes(s.runes.where((c) => c != 0x27 && c != 0x22 && c != 0x05F3 && c != 0x05F4));

// ── Tokenizer ──────────────────────────────────────────────────────────────

bool isTransparent(int c) =>
    c == 0x2A || c == 0x5B || c == 0x5D || c == 0x5E || c == 0x24 || c == 0x5C || c == 0x2B || c == 0x2E ||
    c == 0x7E || c == 0x60 || isInvisibleChar(c);

bool isGeresh(int c) => c == 0x27 || c == 0x05F3 || c == 0x2018 || c == 0x2019;

bool isGershayim(int c) => c == 0x22 || c == 0x05F4 || c == 0x201C || c == 0x201D;

bool _isHebrewLetter(int c) => c >= 0x05D0 && c <= 0x05EA;

bool isWordChar(int c) {
  if (_isHebrewLetter(c) || _isAsciiAlnum(c)) return true;
  return c >= 0x80 && (isAlphanumeric(c) || isWordMark(c));
}

bool startsToken(int c) {
  if (_isHebrewLetter(c) || _isAsciiAlnum(c)) return true;
  return c >= 0x80 && isAlphanumeric(c) && !isWordMark(c);
}

bool continuesToken(int c) => isWordChar(c) || isTransparent(c) || isGeresh(c) || isGershayim(c);

/// The next token's `[start, end)` from [from], as code point indices.
(int, int)? nextTokenBoundaries(List<int> t, int from) {
  var start = from;
  while (start < t.length && !startsToken(t[start])) {
    start++;
  }
  if (start >= t.length) return null;
  var pos = start;
  while (true) {
    while (pos < t.length && isWordChar(t[pos])) {
      pos++;
    }
    var gereshN = 0, gershayimN = 0, firstQuoteEnd = 0;
    var firstIsGeresh = false;
    var nextAt = -1;
    for (var i = pos; i < t.length; i++) {
      final c = t[i];
      if (isGeresh(c) || isGershayim(c)) {
        if (gereshN + gershayimN == 0) {
          firstQuoteEnd = i + 1;
          firstIsGeresh = isGeresh(c);
        }
        if (isGeresh(c)) {
          gereshN++;
        } else {
          gershayimN++;
        }
      } else if (!isTransparent(c)) {
        nextAt = i;
        break;
      }
    }
    if (nextAt >= 0 && isWordChar(t[nextAt])) {
      final inner = (gershayimN == 0 && gereshN <= 2) || (gereshN == 0 && gershayimN == 1);
      if (inner) {
        pos = nextAt;
        continue;
      }
      return (start, pos);
    }
    return (start, firstIsGeresh ? firstQuoteEnd : pos);
  }
}

/// A paired reading `(X) [Y]`: Y's bounds and the index after the closing `]`.
typedef PairedReading = ({int secondStart, int secondEnd, int afterPair});

bool _isReadingSuffix(int c) =>
    !isWordChar(c) && c != 0x28 && c != 0x29 && c != 0x5B && c != 0x5D && c != 0x3C && c != 0x3E;

PairedReading? pairedReadingAfter(List<int> t, int tokStart, int tokEnd) {
  if (tokStart == 0 || t[tokStart - 1] != 0x28) return null;
  var i = tokEnd;
  while (i < t.length && _isReadingSuffix(t[i])) {
    i++;
  }
  if (i >= t.length || t[i] != 0x29) return null;
  i++;
  while (i < t.length && isWhitespace(t[i])) {
    i++;
  }
  if (i >= t.length || t[i] != 0x5B) return null;
  final yStart = i + 1;
  final b = nextTokenBoundaries(t, yStart);
  if (b == null || b.$1 != yStart) return null;
  var j = b.$2;
  while (j < t.length && _isReadingSuffix(t[j])) {
    j++;
  }
  if (j >= t.length || t[j] != 0x5D) return null;
  return (secondStart: b.$1, secondEnd: b.$2, afterPair: j + 1);
}

/// One token of [hebrewTokens]: its text, code point bounds in the scanned text and position.
final class HebrewToken {
  HebrewToken(this.text, this.from, this.to, this.position);
  final String text;
  final int from;
  final int to;
  final int position;
}

bool _needsNormalising(int c) =>
    isWordMark(c) || isTransparent(c) || isGeresh(c) || (isGershayim(c) && c != 0x22) || foldPresentationForm(c) != null;

void _pushGershayimDeduped(List<int> text) {
  if (text.isEmpty || text.last != 0x22) text.add(0x22);
}

/// Otzaria's `HebrewTokenizer` over [t]: [emitQuoteFree] adds a quote-free twin after a
/// token with a quote (same position and bounds); [keepMarks] keeps the marks in order.
List<HebrewToken> hebrewTokens(List<int> t, {bool emitQuoteFree = false, bool keepMarks = false}) {
  final out = <HebrewToken>[];
  var pos = 0, count = 0;
  var shareNext = false;
  while (true) {
    final b = nextTokenBoundaries(t, pos);
    if (b == null) break;
    final (s, e) = b;
    var text = <int>[];
    var normalise = false;
    for (var i = s; i < e; i++) {
      if (_needsNormalising(t[i])) {
        normalise = true;
        break;
      }
    }
    if (normalise) {
      for (var i = s; i < e; i++) {
        final c = t[i];
        if (isWordMark(c) && c != 0xFB1E) {
          if (keepMarks && c != cgj) text.add(c);
          continue;
        }
        if (isTransparent(c)) continue;
        if (isGeresh(c)) {
          if (text.isNotEmpty && text.last == 0x27) {
            text.removeLast();
            _pushGershayimDeduped(text);
          } else {
            text.add(0x27);
          }
        } else if (isGershayim(c)) {
          _pushGershayimDeduped(text);
        } else if (foldPresentationForm(c) case final folded?) {
          for (final f in folded.runes) {
            if (keepMarks || !isAttachedMark(f)) text.add(f);
          }
        } else {
          text.add(c);
        }
      }
      if (keepMarks) text = canonicalMarkOrder(text);
    } else {
      text = t.sublist(s, e);
    }
    final int position;
    if (shareNext) {
      shareNext = false;
      position = count - 1;
    } else {
      position = count;
      count++;
    }
    shareNext = pairedReadingAfter(t, s, e) != null;
    pos = e;
    out.add(HebrewToken(String.fromCharCodes(text), s, e, position));
    if (emitQuoteFree && (text.contains(0x27) || text.contains(0x22))) {
      var stripped = text.where((c) => c != 0x27 && c != 0x22).toList();
      if (keepMarks) stripped = canonicalMarkOrder(stripped);
      final s2 = String.fromCharCodes(stripped);
      if (stripped.isNotEmpty && s2 != out.last.text) out.add(HebrewToken(s2, s, e, position));
    }
  }
  return out;
}

// ── Query sanitizing and word split ────────────────────────────────────────

/// Otzaria's `sanitize_query`.
String sanitizeQuery(String query) {
  final buf = StringBuffer();
  for (final c in _keepSecondOfPairedReadings(codePoints(query))) {
    if (c == 0x05F4 || c == 0x201C || c == 0x201D) {
      buf.write('"');
    } else if (c == 0x05F3 || c == 0x2018 || c == 0x2019) {
      buf.write("'");
    } else if (c == 0x05BE || '-|,;:!?(){}'.codeUnits.contains(c)) {
      buf.write(' ');
    } else if ('*[]^\$\\+.~`'.codeUnits.contains(c) || isInvisibleChar(c)) {
      // stripped
    } else {
      buf.writeCharCode(c);
    }
  }
  return _collapseWhitespace(buf.toString());
}

List<int> _keepSecondOfPairedReadings(List<int> q) {
  final out = <int>[];
  var copied = 0, pos = 0;
  while (true) {
    final b = nextTokenBoundaries(q, pos);
    if (b == null) break;
    final (start, end) = b;
    pos = end;
    final pair = pairedReadingAfter(q, start, end);
    if (pair != null) {
      out
        ..addAll(q.sublist(copied, start - 1))
        ..add(0x20)
        ..addAll(q.sublist(pair.secondStart, pair.secondEnd))
        ..add(0x20);
      copied = pair.afterPair;
      pos = copied;
    }
  }
  if (copied == 0) return q;
  return out..addAll(q.sublist(copied));
}

String _collapseWhitespace(String s) {
  final out = StringBuffer();
  var prev = false;
  for (final c in s.runes) {
    if (isWhitespace(c)) {
      if (!prev) {
        out.write(' ');
        prev = true;
      }
    } else {
      out.writeCharCode(c);
      prev = false;
    }
  }
  return rustTrim(out.toString());
}

/// Otzaria's `split_query_words`.
List<String> splitQueryWords(String query) {
  final cleaned = codePoints(sanitizeQuery(query));
  final words = <String>[];
  var pos = 0;
  while (true) {
    final b = nextTokenBoundaries(cleaned, pos);
    if (b == null) break;
    final word = <int>[];
    for (var i = b.$1; i < b.$2; i++) {
      final c = cleaned[i];
      if (c == 0x27 && word.isNotEmpty && word.last == 0x27) {
        word
          ..removeLast()
          ..add(0x22);
      } else {
        word.add(c);
      }
    }
    words.add(String.fromCharCodes(word));
    pos = b.$2;
  }
  return words;
}

/// Otzaria's `query_word_spans`: each word with its source range in UTF-16 units.
List<(String, int, int)> queryWordSpans(String query) {
  final q = codePoints(query);
  final spans = <(String, int, int)>[];
  var pos = 0, sourceCp = 0, sourceUtf16 = 0;
  while (true) {
    final b = nextTokenBoundaries(q, pos);
    if (b == null) break;
    var (start, end) = b;
    pos = end;
    final pair = pairedReadingAfter(q, start, end);
    if (pair != null) {
      start = pair.secondStart;
      end = pair.secondEnd;
      pos = pair.afterPair;
    }
    sourceUtf16 += utf16Length(q, sourceCp, start);
    final startUtf16 = sourceUtf16;
    sourceUtf16 += utf16Length(q, start, end);
    sourceCp = end;
    for (final w in splitQueryWords(fromCodePoints(q, start, end))) {
      spans.add((w, startUtf16, sourceUtf16));
    }
  }
  return spans;
}

// ── Tags of the display text ───────────────────────────────────────────────

const breakingTagNames = [
  'address', 'article', 'aside', 'blockquote', 'br', 'caption', 'center', 'dd', 'div', 'dl', 'dt', //
  'figcaption', 'figure', 'footer', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'header', 'hr', 'li', 'main', //
  'nav', 'ol', 'p', 'pre', 'section', 'table', 'tbody', 'td', 'tfoot', 'th', 'thead', 'tr', 'ul',
];

const scriptTagNames = ['sub', 'sup'];

/// The name of the tag whose body is `s[a..b)` and whether it closes.
(bool, String)? _tagName(List<int> s, int a, int b) {
  var closing = false;
  if (a < b && s[a] == 0x2F) {
    closing = true;
    a++;
  }
  var n = 0;
  while (a + n < b && _isAsciiAlnum(s[a + n])) {
    n++;
  }
  return (n >= 1 && n <= 10) ? (closing, fromCodePoints(s, a, a + n)) : null;
}

bool _isListed(List<String> names, String name) => names.any((n) => n.toLowerCase() == _asciiLower(name));

String _asciiLower(String s) =>
    String.fromCharCodes(s.codeUnits.map((c) => (c >= 0x41 && c <= 0x5A) ? c + 32 : c));

bool _isScriptLetter(int c) {
  final folded = foldPresentationForm(c);
  if (folded == null) return _isHebrewLetter(c);
  final f = codePoints(folded);
  return f.isNotEmpty && _isHebrewLetter(f.first) && f.skip(1).every(isAttachedMark);
}

/// Whether the tag `source[lt..=gt]` (code point indices) separates words.
bool tagBreaksWord(List<int> s, int lt, int gt) {
  final tag = _tagName(s, lt + 1, gt);
  if (tag == null) return false;
  final (closing, name) = tag;
  if (_isListed(breakingTagNames, name)) return true;
  if (!_isListed(scriptTagNames, name)) return false;
  final open = closing ? _scriptOpenBefore(s, lt) : (lt, gt);
  return !(open != null && _isWordInternalScript(s, open.$1, open.$2));
}

(int, int)? _scriptOpenBefore(List<int> s, int lt) {
  final e = _trimScriptContextEnd(s, 0, lt);
  if (e == 0 || !_isScriptLetter(s[e - 1])) return null;
  final f = _trimScriptFormattingEnd(s, 0, e - 1);
  if (f == 0) return null;
  final gt = f - 1;
  if (s[gt] != 0x3E) return null;
  var lt2 = -1;
  for (var i = gt - 1; i >= 0; i--) {
    if (s[i] == 0x3C) {
      lt2 = i;
      break;
    }
  }
  if (lt2 < 0) return null;
  for (var i = lt2 + 1; i < gt; i++) {
    if (s[i] == 0x3E) return null;
  }
  return (lt2, gt);
}

bool _isInlineTag(List<int> s, int a, int b) {
  final t = _tagName(s, a, b);
  return !(t != null && (_isListed(breakingTagNames, t.$2) || _isListed(scriptTagNames, t.$2)));
}

bool _isScriptInvisible(int c) => isInvisibleChar(c) || c == cgj || c == 0xFB1E;

int _trimScriptFormattingStart(List<int> s, int start, int end) {
  while (true) {
    while (start < end && _isScriptInvisible(s[start])) {
      start++;
    }
    if (start >= end || s[start] != 0x3C) break;
    var gt = -1;
    for (var i = start + 1; i < end; i++) {
      if (s[i] == 0x3E) {
        gt = i;
        break;
      }
    }
    if (gt < 0) break;
    if (!_isInlineTag(s, start + 1, gt)) break;
    start = gt + 1;
  }
  return start;
}

int _trimScriptFormattingEnd(List<int> s, int start, int end) {
  while (true) {
    while (end > start && _isScriptInvisible(s[end - 1])) {
      end--;
    }
    if (end <= start || s[end - 1] != 0x3E) break;
    final bodyEnd = end - 1;
    var lt = -1;
    for (var i = bodyEnd - 1; i >= start; i--) {
      if (s[i] == 0x3C) {
        lt = i;
        break;
      }
    }
    if (lt < 0) break;
    var hasGt = false;
    for (var i = lt + 1; i < bodyEnd; i++) {
      if (s[i] == 0x3E) {
        hasGt = true;
        break;
      }
    }
    if (hasGt || !_isInlineTag(s, lt + 1, bodyEnd)) break;
    end = lt;
  }
  return end;
}

int _trimScriptContextEnd(List<int> s, int start, int end) {
  while (true) {
    var t = _trimScriptFormattingEnd(s, start, end);
    while (t > start && isWordMark(s[t - 1])) {
      t--;
    }
    if (t == end) return end;
    end = t;
  }
}

int _trimScriptContextStart(List<int> s, int start, int end) {
  while (true) {
    var t = _trimScriptFormattingStart(s, start, end);
    while (t < end && isWordMark(s[t])) {
      t++;
    }
    if (t == start) return start;
    start = t;
  }
}

bool _marksFootnote(List<int> s, int a, int b) {
  final lower = [for (var i = a; i < b; i++) (s[i] >= 0x41 && s[i] <= 0x5A) ? s[i] + 32 : s[i]];
  const word = 'footnote-marker';
  bool isWord(int c) => _isAsciiAlnum(c) || c == 0x5F;
  var i = 0;
  while (i + word.length <= lower.length) {
    var hit = true;
    for (var k = 0; k < word.length; k++) {
      if (lower[i + k] != word.codeUnitAt(k)) {
        hit = false;
        break;
      }
    }
    if (hit) {
      final before = i > 0 && isWord(lower[i - 1]);
      final after = i + word.length < lower.length && isWord(lower[i + word.length]);
      if (!before && !after) return true;
      i += word.length;
    } else {
      i++;
    }
  }
  return false;
}

bool _isWordInternalScript(List<int> s, int lt, int gt) {
  final t = _tagName(s, lt + 1, gt);
  if (t == null || t.$1) return false;
  final name = t.$2;
  if (_marksFootnote(s, lt + 1, gt)) return false;
  final e = _trimScriptContextEnd(s, 0, lt);
  if (e == 0 || !_isScriptLetter(s[e - 1])) return false;
  final c = _trimScriptFormattingStart(s, gt + 1, s.length);
  if (c >= s.length || !_isScriptLetter(s[c])) return false;
  final rest = _trimScriptContextStart(s, c + 1, s.length);
  if (rest >= s.length || s[rest] != 0x3C) return false;
  var closeGt = -1;
  for (var i = rest + 1; i < s.length; i++) {
    if (s[i] == 0x3E) {
      closeGt = i;
      break;
    }
  }
  if (closeGt < 0) return false;
  final close = _tagName(s, rest + 1, closeGt);
  if (close == null || !close.$1 || _asciiLower(close.$2) != _asciiLower(name)) return false;
  final after = _trimScriptContextStart(s, closeGt + 1, s.length);
  return after < s.length && _isScriptLetter(s[after]);
}

// ── Spelling variants (full / defective spelling) ──────────────────────────

/// Otzaria's `generate_spelling_variations`: up to [limit] variants by rule-based ו / י
/// edits (and quote dropping), nearest first.
List<String> generateSpellingVariations(String word, int limit) {
  const minSpellingLetters = 3, minSpellingInsertionLetters = 4, maxEditsPerLetter = 3, maxEditCandidates = 24;
  const yod = 0x05D9, vav = 0x05D5, he = 0x05D4;
  if (word.isEmpty) return [''];
  if (limit == 0) return [];
  final chars = codePoints(word);
  final n = chars.length;
  bool isQuote(int c) => c == 0x27 || c == 0x22;
  final letters = chars.where((c) => !isQuote(c)).length;
  // an edit: (pos, -1) deletes pos; (gap, letter) inserts letter before gap
  final edits = <(int, int)>[];
  for (var i = 0; i < n; i++) {
    final c = chars[i];
    if (c == yod || c == vav) {
      final runStart = i == 0 || chars[i - 1] != c;
      if (runStart) {
        for (var j = i; j < n && chars[j] == c; j++) {
          if (j > 0 && j + 1 < n) {
            if (!(j + 2 == n && chars[n - 1] == he)) edits.add((j, -1));
            break;
          }
        }
      }
    } else if (isQuote(c)) {
      edits.add((i, -1));
    }
  }
  if (letters >= minSpellingInsertionLetters) {
    for (var gap = 1; gap < n; gap++) {
      edits
        ..add((gap, vav))
        ..add((gap, yod));
    }
  } else if (letters == minSpellingLetters && n == letters) {
    edits.add((1, vav));
  }
  if (edits.length > maxEditCandidates) edits.removeRange(maxEditCandidates, edits.length);
  final m = edits.length;

  bool valid(List<int> idx) {
    var y = 0, v = 0, deletedLetters = 0;
    final deleted = List<bool>.filled(64, false);
    final gaps = <int>[], removed = <int>[], added = <int>[];
    for (final i in idx) {
      final (p, letter) = edits[i];
      if (letter < 0) {
        deleted[p] = true;
        removed.add(chars[p]);
        if (chars[p] == yod) y++;
        if (chars[p] == vav) v++;
        if (!isQuote(chars[p])) deletedLetters++;
      } else {
        gaps.add(p);
        added.add(letter);
        if (letter == yod) {
          y++;
        } else {
          v++;
        }
      }
    }
    if (y > maxEditsPerLetter || v > maxEditsPerLetter) return false;
    if (removed.any(added.contains)) return false;
    if (letters - deletedLetters < minSpellingLetters) return false;
    for (var k = 0; k + 1 < gaps.length; k++) {
      final g1 = gaps[k], g2 = gaps[k + 1];
      if (g1 == g2) return false;
      var all = true;
      for (var p = g1; p < g2; p++) {
        if (!deleted[p]) {
          all = false;
          break;
        }
      }
      if (all) return false;
    }
    return true;
  }

  String apply(List<int> idx) {
    final deleted = List<bool>.filled(64, false);
    final inserts = <(int, int)>[];
    for (final i in idx) {
      final (p, letter) = edits[i];
      if (letter < 0) {
        deleted[p] = true;
      } else {
        inserts.add((p, letter));
      }
    }
    final out = StringBuffer();
    for (var i = 0; i <= n; i++) {
      for (final (gap, letter) in inserts) {
        if (gap == i) out.writeCharCode(letter);
      }
      if (i < n && !deleted[i]) out.writeCharCode(chars[i]);
    }
    return out.toString();
  }

  if (n >= 64) return [word];
  final out = <String>[word];
  final seen = <String>{word};
  final maxK = m < 2 * maxEditsPerLetter + 2 ? m : 2 * maxEditsPerLetter + 2;
  sizes:
  for (var k = 1; k <= maxK; k++) {
    if (out.length >= limit) break;
    final idx = [for (var i = 0; i < k; i++) i];
    while (true) {
      if (valid(idx)) {
        final v = apply(idx);
        if (seen.add(v)) out.add(v);
        if (out.length >= limit) break sizes;
      }
      var i = k;
      while (true) {
        if (i == 0) continue sizes;
        i--;
        if (idx[i] < m - k + i) {
          idx[i]++;
          for (var j = i + 1; j < k; j++) {
            idx[j] = idx[j - 1] + 1;
          }
          break;
        }
      }
    }
  }
  return out;
}

// ── Affix arms ─────────────────────────────────────────────────────────────

/// One way a root form may be surrounded: [lead] and [trail] are regexes.
final class AffixArm {
  const AffixArm(this.lead, this.core, this.trail);
  final String lead, core, trail;

  @override
  bool operator ==(Object other) => other is AffixArm && other.lead == lead && other.core == core && other.trail == trail;

  @override
  int get hashCode => Object.hash(lead, core, trail);
}

int _userPrefixWindow(int n) => switch (n) { 0 => 0, 1 => 5, 2 => 4, _ => 3 };

int _userSuffixWindow(int n) => switch (n) { 0 => 0, 1 => 7, 2 => 6, _ => 5 };

int _partialWordWindow(int n) => n <= 3 ? 3 : 2;

const _affixLetter = '[א-תװ-ײ"\']';
const _noteDigits = '[0-9]*';

String _affixWindow(int n) => _affixWindowBetween(0, n);

String _affixWindowBetween(int min, int max) => '$_affixLetter{$min,$max}';

String _altsGroup(List<String> alts) => '(?:${alts.join('|')})';

String _optionalAltsGroup(List<String> alts) => '${_altsGroup(alts)}?';

String _prefixGroup(List<String> first) =>
    '${_optionalAltsGroup(first)}${_optionalAltsGroup(_gramPrefixAltsB)}${_optionalAltsGroup(_heAlts)}';

String _alternation(List<String> parts) => switch (parts.length) {
      0 => '',
      1 => parts.first,
      _ => '(?:${parts.join('|')})',
    };

int _baseLen(List<int> root) => root.where((c) => !isAttachedMark(c)).length;

/// Otzaria's `affix_arms` of one root form (the plain dictionary's form).
List<AffixArm> affixArms(String root, WordFlags flags) {
  final r = codePoints(root);
  final letters = _baseLen(r);
  if (letters == 0) return [];
  final abbreviation = r.contains(0x27) || r.contains(0x22);
  final gramSuffix = flags.gramSuffix && (abbreviation || letters >= _minGramSuffixRootLetters);
  final arms = <AffixArm>[];
  final bothWindows = flags.partial || (flags.prefix && flags.suffix);
  final leads = <String>[];
  int? trailWindow;
  if (bothWindows) {
    leads.add('$_noteDigits${_affixWindow(_partialWordWindow(letters))}');
    trailWindow = _partialWordWindow(letters);
  } else {
    if (flags.prefix) leads.add('$_noteDigits${_affixWindow(_userPrefixWindow(letters))}');
    if (flags.suffix) trailWindow = _userSuffixWindow(letters);
  }
  if (flags.aramaicPrefix) {
    leads.add(_prefixGroup(_aramaicPrefixAltsA));
  } else if (flags.gramPrefix && (abbreviation || letters >= _minGramPrefixRootLetters)) {
    leads.add(_prefixGroup(_gramPrefixAltsA));
  }
  final lead = _alternation(leads);
  for (final (core, trail) in _suffixSides(r, letters, trailWindow, gramSuffix)) {
    final arm = AffixArm(lead, core, trail);
    if (!arms.contains(arm)) arms.add(arm);
  }
  return arms;
}

int? _baseFormOfFinal(int c) => switch (c) {
      0x05DA => 0x05DB,
      0x05DD => 0x05DE,
      0x05DF => 0x05E0,
      0x05E3 => 0x05E4,
      0x05E5 => 0x05E6,
      _ => null,
    };

int _lastLetterIndex(List<int> r) {
  for (var i = r.length - 1; i >= 0; i--) {
    if (!isAttachedMark(r[i])) return i;
  }
  return -1;
}

bool _takesVerbSuffixes(List<int> r, int letters) {
  if (letters < 3 || letters > 4 || r.contains(0x27) || r.contains(0x22)) return false;
  final at = _lastLetterIndex(r);
  return at >= 0 && r[at] != 0x05D4 && r[at] != 0x05EA;
}

List<(String, String)> _suffixSides(List<int> r, int letters, int? window, bool gram) {
  final root = fromCodePoints(r);
  if (window == null && !gram) return [(root, '')];
  final suffixes = [..._gramSuffixAlts, if (_takesVerbSuffixes(r, letters)) ..._verbSuffixAlts];
  final at = _lastLetterIndex(r);
  final last = r[at];
  final base = _baseFormOfFinal(last);
  if (base != null) {
    final stem = fromCodePoints([...r.sublist(0, at), base, ...r.sublist(at + 1)]);
    final required = <String>[
      if (window != null) _affixWindowBetween(1, window),
      if (gram) _altsGroup(suffixes),
    ];
    return [(root, ''), (stem, _alternation(required))];
  }
  final w = window == null ? null : _affixWindow(window);
  if (last == 0x05D4 && gram) {
    return [
      (root, w ?? ''),
      (fromCodePoints(r, 0, at), '${_altsGroup(_heStemAlts)}${_optionalAltsGroup(suffixes)}'),
    ];
  }
  return [
    (root, _alternation([if (w != null) w, if (gram) _optionalAltsGroup(suffixes)]))
  ];
}

/// The root and its Aramaic final-letter variant (ה↔א, ם↔ן), in that order.
List<String> aramaicRootVariants(String word) {
  final c = codePoints(word);
  if (c.isEmpty) return [word];
  final swapped = switch (c.last) { 0x05D4 => 0x05D0, 0x05D0 => 0x05D4, 0x05DD => 0x05DF, 0x05DF => 0x05DD, _ => null };
  if (swapped == null) return [word];
  return [word, fromCodePoints([...c.sublist(0, c.length - 1), swapped])];
}

// ── Gaps between words ─────────────────────────────────────────────────────

final _intText = RegExp(r'^[+-]?[0-9]+$');

int? _parseGap(String s) {
  final t = rustTrim(s);
  if (!_intText.hasMatch(t)) return null;
  final v = BigInt.parse(t.startsWith('+') ? t.substring(1) : t);
  if (v.bitLength > 63) return null; // not an i64
  final n = v.toInt();
  return n < 0 ? 0 : (n > 0xFFFFFFFF ? 0xFFFFFFFF : n);
}

/// Otzaria's `resolve_gaps`: the allowed words between each adjacent pair.
List<int> resolveGaps(Map<String, String> customSpacing, int distance, int wordCount) {
  final gaps = wordCount > 0 ? wordCount - 1 : 0;
  if (customSpacing.isEmpty) return List.filled(gaps, distance);
  var maxCustom = 0;
  var any = false;
  for (final v in customSpacing.values) {
    final p = _parseGap(v);
    if (p != null && (!any || p > maxCustom)) {
      maxCustom = p;
      any = true;
    }
  }
  return [
    for (var i = 0; i < gaps; i++)
      switch (customSpacing['$i-${i + 1}']) { final String v => _parseGap(v) ?? maxCustom, null => maxCustom }
  ];
}
