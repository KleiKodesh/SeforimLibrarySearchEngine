// Otzaria's display highlight patterns (otzaria_search_engine 7.2.0 `display_highlight.rs`
// and `smart_query.rs`, MIT, Copyright (c) 2026 otzaria; see THIRD-PARTY-NOTICES.md), in
// Dart, step for step: the per-word display regexes (Dart RegExp dialect), the prepared
// matcher's branches, the literal in-book pattern and the smart (semantic) query's pattern.
import 'otzaria_text_alnum.dart';
import 'otzaria_text_matcher.dart';
import 'otzaria_text_query.dart';

/// Everything a display needs to highlight matches.
final class DisplayHighlight {
  DisplayHighlight(this.combinedPattern, this.wordPatterns, this.wordBoundaryEligible, this.matcher);

  /// The single word's pattern, or the never-match `(?!)` for several words.
  final String combinedPattern;
  final List<String> wordPatterns;
  final List<bool> wordBoundaryEligible;
  final PreparedHighlightMatcher matcher;
}

// ── Pattern fragments ───────────────────────────────────────────────────────

const attachedMarksClass = '[\u0300-\u036F\u0591-\u05BD\u05BF\u05C1\u05C2\u05C4\u05C5\u05C7]*';
const _attachedMarksSet = '[\u0300-\u036F\u0591-\u05BD\u05BF\u05C1\u05C2\u05C4\u05C5\u05C7]';

const _separatorDomain = [
  (0x0009, 0x00FF),
  (0x0300, 0x06FF),
  (0x2000, 0x2E7F),
  (0xFB00, 0xFB4F),
  (0xFF00, 0xFFEF),
];

String _classBodyExcluding(bool Function(int) keep) {
  final runs = <List<int>>[];
  for (final (start, end) in _separatorDomain) {
    for (var code = start; code <= end; code++) {
      if (keep(code)) continue;
      if (runs.isNotEmpty && runs.last[1] + 1 == code) {
        runs.last[1] = code;
      } else {
        runs.add([code, code]);
      }
    }
  }
  String esc(int c) => '\\u${c.toRadixString(16).toUpperCase().padLeft(4, '0')}';
  final body = StringBuffer();
  for (final run in runs) {
    final start = run[0], end = run[1];
    body.write(esc(start));
    if (end > start + 1) {
      body
        ..write('-')
        ..write(esc(end));
    } else if (end == start + 1) {
      body.write(esc(end));
    }
  }
  return body.toString();
}

bool _isAlnumChar(int c) => isAlphanumeric(c) && !isWordMark(c);

bool _isMarkupChar(int c) => c == 0x3C || c == 0x3E;

final _softCharClass = '[${_classBodyExcluding((c) => !(continuesToken(c) && !_isAlnumChar(c)))}]';

final _breakCharClass = '[${_classBodyExcluding((c) => continuesToken(c) || _isMarkupChar(c))}]';

final _breakingTagBody = () {
  final names = [...breakingTagNames, ...scriptTagNames]
    ..sort((a, b) => a.length != b.length ? b.length - a.length : a.compareTo(b));
  return '/?(?:${names.join('|')})(?:[^>a-zA-Z0-9][^>]*)?>';
}();

final _inlineTag = '<(?!$_breakingTagBody)[^>]*>';

final _breakingTag = '<$_breakingTagBody';

final _wordSeparator =
    '(?:$_softCharClass|$_inlineTag)*(?:$_breakCharClass|$_breakingTag)(?:$_softCharClass|$_breakCharClass|$_inlineTag|$_breakingTag)*';

const _maxDisplayPatternChars = 12000;

const optionalQuotes = r'''["'\u05F3\u05F4\u2018\u2019\u201C\u201D]{0,2}''';
const _gereshDisplayClass = r"['\u05F3\u2018\u2019]";
const _gershayimDisplayClass = r'''(?:["\u05F4\u201C\u201D]|['\u05F3\u2018\u2019]{2})''';

bool _isBaseLetter(int c) => c >= 0x05D0 && c <= 0x05EA;

const _escaped = r'\.+*?()|[]{}^$';

void _pushEscapedChar(StringBuffer out, int c) {
  if (c < 0x80 && _escaped.codeUnits.contains(c)) out.write('\\');
  out.writeCharCode(c);
}

/// The display pattern of one literal term: marks allowed after every letter, quotes in
/// every printed form.
String _charwiseDisplayPattern(String term) {
  final out = StringBuffer();
  var prevWasLetter = false;
  for (final c in term.runes) {
    if (prevWasLetter && _isBaseLetter(c)) out.write(optionalQuotes);
    prevWasLetter = _isBaseLetter(c);
    if (_isBaseLetter(c)) {
      out
        ..writeCharCode(c)
        ..write(attachedMarksClass);
    } else if (c == 0x22) {
      out.write(_gershayimDisplayClass);
    } else if (c == 0x27) {
      out.write(_gereshDisplayClass);
    } else {
      _pushEscapedChar(out, c);
    }
  }
  return out.toString();
}

List<String> _displayTerms(String word, WordFlags flags, List<String> alternatives) {
  final terms = <String>[];
  final seen = <String>{};
  void pushTerm(String raw) {
    var stripped = normalizeForIndex(raw);
    if (flags.ignoreQuotes) stripped = stripQuoteChars(stripped);
    if (rustTrim(stripped).isEmpty) return;
    final bases = flags.aramaicSuffix ? aramaicRootVariants(stripped) : [stripped];
    for (final base in bases) {
      if (flags.spelling) {
        for (final v in generateSpellingVariations(base, maxSpellingBranches)) {
          if (seen.add(v)) terms.add(v);
        }
      } else if (seen.add(base)) {
        terms.add(base);
      }
    }
  }

  pushTerm(word);
  alternatives.forEach(pushTerm);
  return terms;
}

String? _boundedCharwiseDisplayPattern(String term) {
  final marks = attachedMarksClass.runes.length;
  var previousHebrew = false;
  var length = 0;
  for (final c in term.runes) {
    final hebrew = _isBaseLetter(c);
    if (previousHebrew && hebrew) length += optionalQuotes.length;
    previousHebrew = hebrew;
    if (hebrew) {
      length += 1 + marks;
    } else if (c == 0x22) {
      length += _gershayimDisplayClass.length;
    } else if (c == 0x27) {
      length += _gereshDisplayClass.length;
    } else if (c < 0x80 && _escaped.codeUnits.contains(c)) {
      length += 2;
    } else {
      length += 1;
    }
    if (length > _maxDisplayPatternChars) return null;
  }
  return _charwiseDisplayPattern(term);
}

String? _buildWordDisplayPattern(String word, WordFlags flags, List<String> alternatives) {
  final branches = <String>[];
  var total = 0;
  for (final term in _displayTerms(word, flags, alternatives)) {
    final branch = _boundedCharwiseDisplayPattern(term);
    if (branch == null) {
      if (branches.isEmpty) return null;
      break;
    }
    final len = branch.runes.length;
    if (branches.isNotEmpty && total + len > _maxDisplayPatternChars) break;
    total += len;
    branches.add(branch);
  }
  return switch (branches.length) { 0 => '', 1 => branches.first, _ => '(?:${branches.join('|')})' };
}

List<(String, String, String)> _matcherBranches(String word, WordFlags flags, List<String> alternatives) {
  final branches = <(String, String, String)>[];
  var total = 0;
  for (final root in _displayTerms(word, flags, alternatives)) {
    final pattern = _charwiseDisplayPattern(root);
    final len = pattern.runes.length;
    if (branches.isNotEmpty && total + len > _maxDisplayPatternChars) break;
    total += len;
    for (final arm in affixArms(root, flags)) {
      branches.add((arm.lead, arm.core == root ? pattern : _charwiseDisplayPattern(arm.core), arm.trail));
    }
  }
  return branches;
}

/// Otzaria's `build_display_highlight` (`generateHighlightPattern`).
DisplayHighlight? buildDisplayHighlight(String query, int distance, Map<String, String> customSpacing,
    Map<int, List<String>> alternativeWords, Map<String, Map<String, bool>> searchOptions, bool anyOrder) {
  final words = splitQueryWords(query);
  if (words.isEmpty) return null;
  final wordPatterns = <String>[];
  final eligible = <bool>[];
  final plans = <List<(String, String, String)>>[];
  final wordKeys = <String>[];
  for (var i = 0; i < words.length; i++) {
    final flags = wordFlagsAt(words, i, searchOptions);
    final alts = alternativeWords[i] ?? const <String>[];
    final pattern = _buildWordDisplayPattern(words[i], flags, alts);
    if (pattern == null) return null;
    if (pattern.isEmpty) continue;
    wordPatterns.add(pattern);
    eligible.add(!flags.hasExpansion);
    plans.add(_matcherBranches(words[i], flags, alts));
    wordKeys.add(normalizeForIndex(words[i]));
  }
  return _assemble(wordPatterns, eligible, plans, wordKeys, distance, customSpacing, anyOrder);
}

/// [wordKeys]: each kept word as the index reads it (equal keys count as one word on a
/// PDF page).
DisplayHighlight? _assemble(List<String> wordPatterns, List<bool> eligible, List<List<(String, String, String)>> plans,
    List<String> wordKeys, int distance, Map<String, String> customSpacing, bool anyOrder) {
  if (wordPatterns.isEmpty) return null;
  final proximity =
      resolveProximity(resolveGaps(customSpacing, distance, wordPatterns.length), distance, customSpacing, anyOrder);
  final combined = wordPatterns.length == 1 ? wordPatterns.first : '(?!)';
  final PreparedHighlightMatcher matcher;
  try {
    matcher = PreparedHighlightMatcher(plans, proximity, List.of(eligible)).withPdfWordKeys(wordKeys);
  } on FormatException {
    return null;
  }
  return DisplayHighlight(combined, wordPatterns, eligible, matcher);
}

String _buildTermsDisplayPattern(List<String> terms, String word, int budget) {
  final wordLen = word.runes.length;
  final byPriority = [for (final t in terms) (t, t.runes.length)]
    ..sort((a, b) {
      final ka = a.$1 != word ? 1 : 0, kb = b.$1 != word ? 1 : 0;
      if (ka != kb) return ka - kb;
      final da = (a.$2 - wordLen).abs(), db = (b.$2 - wordLen).abs();
      if (da != db) return da - db;
      return compareCodePoints(a.$1, b.$1);
    });
  final unique = <(String, int)>[];
  for (final t in byPriority) {
    if (unique.isEmpty || unique.last.$1 != t.$1) unique.add(t);
  }
  final kept = <(String, int, String)>[];
  var total = 0;
  for (final (term, termLen) in unique) {
    final branch = _charwiseDisplayPattern(term);
    final len = branch.runes.length;
    if (kept.isNotEmpty && total + len > budget) break;
    total += len;
    kept.add((term, termLen, branch));
  }
  kept.sort((a, b) => a.$2 != b.$2 ? b.$2 - a.$2 : compareCodePoints(a.$1, b.$1));
  final branches = [for (final k in kept) k.$3];
  return switch (branches.length) { 0 => '', 1 => branches.first, _ => '(?:${branches.join('|')})' };
}

String _normalizedTermCoveragePattern(List<(String, String, String)> plan) {
  final branches = plan.map((b) => '(?:${b.$1})(?:${b.$2})(?:${b.$3})');
  return '^(?:${branches.join('|')})\$'
      .replaceAll(attachedMarksClass, '')
      .replaceAll(optionalQuotes, '["\']{0,2}')
      .replaceAll(_gershayimDisplayClass, '(?:"|\'{2})')
      .replaceAll(_gereshDisplayClass, "'");
}

/// Otzaria's `build_display_highlight_from_terms`: [perWordTerms][i] = the index terms
/// word i of the normalized query matched.
DisplayHighlight? buildDisplayHighlightFromTerms(
    String query,
    int distance,
    Map<String, String> customSpacing,
    Map<int, List<String>> alternativeWords,
    Map<String, Map<String, bool>> searchOptions,
    List<List<String>> perWordTerms,
    bool anyOrder) {
  final words = splitQueryWords(normalizeForIndex(query));
  if (words.isEmpty) return null;
  final wordPatterns = <String>[];
  final eligible = <bool>[];
  final plans = <List<(String, String, String)>>[];
  final wordKeys = <String>[];
  for (var i = 0; i < words.length; i++) {
    final word = words[i];
    final flags = wordFlagsAt(words, i, searchOptions);
    final alts = alternativeWords[i] ?? const <String>[];
    final matched = i < perWordTerms.length ? perWordTerms[i] : const <String>[];
    final hasExpansion = flags.hasExpansion;
    String pattern;
    bool boundaryEligible;
    List<(String, String, String)> plan;
    if (matched.isNotEmpty && !hasExpansion) {
      pattern = _buildTermsDisplayPattern(matched, word, _maxDisplayPatternChars);
      plan = [('', pattern, '')];
      boundaryEligible = true;
    } else {
      final p = _buildWordDisplayPattern(word, flags, alts);
      if (p == null) return null;
      pattern = p;
      plan = _matcherBranches(word, flags, alts);
      if (flags.typo && pattern.isNotEmpty) {
        RegExp? covered;
        try {
          covered = RegExp(_normalizedTermCoveragePattern(plan), caseSensitive: false, unicode: true);
        } on FormatException {
          covered = null;
        }
        final typoTerms = [
          for (final t in matched)
            if (!(covered?.hasMatch(t) ?? false)) t
        ];
        final typoPattern = _buildTermsDisplayPattern(typoTerms, word, _maxDisplayPatternChars);
        if (typoPattern.isNotEmpty) {
          pattern = '(?:$pattern|$typoPattern)';
          plan.add(('', typoPattern, ''));
        }
      }
      boundaryEligible = !hasExpansion;
    }
    if (pattern.isEmpty) continue;
    wordPatterns.add(pattern);
    eligible.add(boundaryEligible);
    plans.add(plan);
    wordKeys.add(word);
  }
  return _assemble(wordPatterns, eligible, plans, wordKeys, distance, customSpacing, anyOrder);
}

// ── Literal in-book pattern ────────────────────────────────────────────────

const _hebrewLetterClass = '\u05D0-\u05EA\u05F0-\u05F2\uFB1D-\uFB4F';

String _quoteBoundaryFragment() {
  const q = '(?:["\u05F4\u201C\u201D]|[\'\u05F3\u2018\u2019]{1,2})';
  return '(?:$q(?:$_attachedMarksSet+$q)*)';
}

/// Otzaria's `build_literal_pattern` (`generateLiteralHighlightPattern`).
String? buildLiteralPattern(String query) {
  final words = splitWhitespace(query);
  if (words.isEmpty) return null;
  final last = words.length - 1;
  final phrase = [for (var i = 0; i < words.length; i++) _literalCharwisePattern(words[i], i == last)]
      .join(_wordSeparator);
  final qf = _quoteBoundaryFragment();
  const cls = _hebrewLetterClass, marks = attachedMarksClass;
  return '(?<![$cls]$marks$qf?$marks)(?:$phrase)(?!$marks$qf?$marks[$cls])';
}

bool _isQueryQuote(int c) =>
    c == 0x22 || c == 0x05F4 || c == 0x201C || c == 0x201D || c == 0x27 || c == 0x05F3 || c == 0x2018 || c == 0x2019;

bool _isQueryGershayim(int c) => c == 0x22 || c == 0x05F4 || c == 0x201C || c == 0x201D;

void _pushQuoteClass(StringBuffer out, int c) =>
    out.write(_isQueryGershayim(c) ? _gershayimDisplayClass : _gereshDisplayClass);

String _literalCharwisePattern(String word, bool isLastWord) {
  final chars = codePoints(word);
  final total = chars.length;
  var trailing = 0;
  if (isLastWord) {
    for (var i = total - 1; i >= 0 && _isQueryGershayim(chars[i]); i--) {
      trailing++;
    }
  }
  final coreLen = trailing == total ? total : total - trailing;
  final out = StringBuffer();
  var prevWasLetter = false;
  for (var i = 0; i < coreLen; i++) {
    final c = chars[i];
    if (prevWasLetter && _isBaseLetter(c)) out.write(optionalQuotes);
    prevWasLetter = _isBaseLetter(c);
    if (_isQueryQuote(c)) {
      _pushQuoteClass(out, c);
    } else {
      _pushEscapedChar(out, c);
    }
    out.write(attachedMarksClass);
  }
  if (coreLen < total) {
    out.write('(?=');
    for (var i = coreLen; i < total; i++) {
      _pushQuoteClass(out, chars[i]);
    }
    out.write(')');
  }
  return out.toString();
}

// ── Smart (semantic) query display ─────────────────────────────────────────

final _placeholderWord = RegExp(
    r'^((?:[ובכלמשה]\p{Mn}*){0,2})י(\p{Mn}*)([קד])(\p{Mn}*)ו(\p{Mn}*)([קד])(\p{Mn}*)$',
    unicode: true);

/// The app's `holyNameForPlaceholderWord`: a whole placeholder word (up to two prefixes)
/// spelled out.
String? placeholderAlternative(String word) {
  final m = _placeholderWord.firstMatch(word);
  if (m == null || m[3] != m[6]) return null;
  return '${m[1]}\u05d9${m[2]}\u05d4${m[4]}\u05d5${m[5]}\u05d4${m[7]}';
}

List<String> _alternatives(String word) => [word, if (placeholderAlternative(word) case final a?) a];

bool _hasAlternatives(String query) => splitQueryWords(query).any((w) => placeholderAlternative(w) != null);

/// The query's words as Otzaria's `hebrew_query` analyzer gives them (long tokens dropped,
/// lowercased).
List<String> displayTokens(String query) => [
      for (final t in hebrewTokens(codePoints(query)))
        if (_utf8Length(t.text) < maxTokenBytes) charwiseLowercase(t.text)
    ];

int _utf8Length(String s) {
  var n = 0;
  for (final c in s.runes) {
    n += c < 0x80 ? 1 : (c < 0x800 ? 2 : (c < 0x10000 ? 3 : 4));
  }
  return n;
}

/// The phrases [query] quotes, trimmed, in order (a quote between two Hebrew letters is an
/// acronym's).
List<String> quotedPhrases(String query) {
  bool isQuote(int c) => c == 0x22 || c == 0x05F4 || c == 0x201C || c == 0x201D || c == 0x201E;
  final q = codePoints(query);
  final phrases = <String>[];
  if (!q.any(isQuote)) return phrases;
  bool isLetter(int? c) => c != null && c >= 0x05D0 && c <= 0x05EA;
  int? open;
  int? previous;
  for (var i = 0; i < q.length; i++) {
    final c = q[i];
    final next = i + 1 < q.length ? q[i + 1] : null;
    if (isQuote(c) && !(isLetter(previous) && isLetter(next))) {
      if (open != null) {
        final phrase = rustTrim(fromCodePoints(q, open, i));
        if (phrase.isNotEmpty) phrases.add(phrase);
        open = null;
      } else {
        open = i + 1;
      }
    }
    if (!((c >= 0x0591 && c <= 0x05BD) || (c >= 0x05BF && c <= 0x05C7))) previous = c;
  }
  return phrases;
}

bool wholeQueryQuoted(String query) {
  final phrases = quotedPhrases(query);
  if (phrases.length != 1) return false;
  final words = displayTokens(query);
  final inner = displayTokens(phrases.first);
  if (words.isEmpty || words.length != inner.length) return false;
  for (var i = 0; i < words.length; i++) {
    if (words[i] != inner[i]) return false;
  }
  return true;
}

/// Otzaria's smart `display_pattern`: [outsideTerms] gives the display terms of a word
/// outside a quotation (its choices: the word and its placeholder spelling).
DisplayHighlight? smartDisplayPattern(String query, bool exact, List<String> Function(List<String>) outsideTerms) {
  DisplayHighlight? display(List<String> words, List<List<String>> terms) =>
      buildDisplayHighlightFromTerms(words.join(' '), 0, const {}, const {}, const {}, terms, false);
  DisplayHighlight? literal(List<String> words, bool expand) =>
      display(words, [for (final w in words) expand ? _alternatives(w) : [w]]);
  final expand = _hasAlternatives(query);
  final outside = displayTokens(query);
  final groups = <DisplayHighlight>[];
  if (exact) {
    if (literal(outside, expand) case final g?) groups.add(g);
  } else {
    for (final phrase in quotedPhrases(query)) {
      final words = displayTokens(phrase);
      for (final w in words) {
        final at = outside.indexOf(w);
        if (at >= 0) outside.removeAt(at);
      }
      if (literal(words, _hasAlternatives(phrase)) case final g?) groups.add(g);
    }
    for (final w in outside) {
      final choices = expand ? _alternatives(w) : [w];
      if (display([w], [outsideTerms(choices)]) case final g?) groups.add(g);
    }
  }
  if (groups.isEmpty) return null;
  return DisplayHighlight(
    groups.length == 1 ? groups.first.combinedPattern : '(?!)',
    [for (final g in groups) ...g.wordPatterns],
    [for (final g in groups) ...g.wordBoundaryEligible],
    PreparedHighlightMatcher.fromGroups([for (final g in groups) g.matcher], exact),
  );
}
