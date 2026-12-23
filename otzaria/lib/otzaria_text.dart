// Otzaria's text and query helpers with the names and shapes of otzaria_search_engine
// 7.6.2's Dart API (`sanitizeQuery`, `splitQueryWords`, `queryWordSpans`, the highlight
// patterns and matchers with their bold-only and PDF-page variants, `parseUserRegex`,
// `prepareUserRegexMatcher`, the library book `textHash`), so an app switches by changing
// its import. Pure Dart over the engine's
// generic regex capabilities ([regexPlan], [LineRegex]); byte-identical to the old engine
// (golden tests: test/otzaria_text_test.dart).
import 'package:otzaria_search/otzaria_search.dart' show LineRegex, SeforimEngineException, TermRegex, regexPlan;

import 'otzaria_query.dart' show WordMatchMode;
import 'otzaria_text_bold.dart';
import 'otzaria_text_display.dart';
import 'otzaria_text_matcher.dart';
import 'otzaria_text_query.dart' as q;

export 'otzaria_query.dart' show WordMatchMode;
export 'otzaria_book_fingerprint.dart' show BookNoteRow, OtzariaBookFingerprint, libraryBookTextFingerprint, rehydrateInlineNotes;

/// Otzaria's `sanitizeQuery`: the query normalised exactly as the engine reads it.
String sanitizeQuery(String query) => q.sanitizeQuery(query);

/// Otzaria's `splitQueryWords`: the query's words as the index tokenizes them (the words
/// per-word options are keyed by, `"{word}_{index}"`).
List<String> splitQueryWords(String query) => q.splitQueryWords(query);

/// One query word and its source range (Otzaria's `QueryWordSpan`, UTF-16 units).
final class QueryWordSpan {
  const QueryWordSpan(this.word, this.start, this.end);
  final String word;
  final int start;
  final int end;
}

/// Otzaria's `queryWordSpans`: [splitQueryWords] with each word's source selection; a
/// paired reading `(X) [Y]` contributes only Y.
List<QueryWordSpan> queryWordSpans(String query) =>
    [for (final (w, s, e) in q.queryWordSpans(query)) QueryWordSpan(w, s, e)];

/// Otzaria's `generateLiteralHighlightPattern`: the regex of a literal in-book search
/// (compile with `RegExp(pattern, caseSensitive: false, unicode: true)`); null for a
/// whitespace-only query.
String? generateLiteralHighlightPattern(String query) => buildLiteralPattern(query);

/// Otzaria's `UserRegexKind`.
enum UserRegexKind { invalid, singleWord, wordSequence, crossSpace }

/// Otzaria's `UserRegexPlan` of a `/.../` query.
final class UserRegexPlan {
  const UserRegexPlan(this.kind, this.pattern, this.words, this.reason);
  final UserRegexKind kind;

  /// The whole folded pattern (Rust regex syntax); an edge `^` / `$` reads `\A` / `\z`.
  final String pattern;
  final List<String> words;
  final String? reason;
}

/// Otzaria's `MAX_PATTERN_CHARS`: a `/.../` query whose inner pattern is longer is invalid
/// (searched as plain text). Otzaria's own limit: the engine's bound is a safety limit only.
const int otzariaMaxPatternChars = 300;

/// Otzaria's `parseUserRegex`: the engine's analysis of a `/.../` query ([regexPlan]),
/// with Otzaria's pattern length limit ([otzariaMaxPatternChars]).
UserRegexPlan parseUserRegex(String raw) {
  final q = raw.trim();
  if (q.length > 2 &&
      q.startsWith('/') &&
      q.endsWith('/') &&
      q.substring(1, q.length - 1).runes.length > otzariaMaxPatternChars) {
    return const UserRegexPlan(
        UserRegexKind.invalid, '', <String>[], 'longer than $otzariaMaxPatternChars characters');
  }
  final p = regexPlan(raw);
  final kind = switch (p.kind) {
    'word' => UserRegexKind.singleWord,
    'words' => UserRegexKind.wordSequence,
    'line' => UserRegexKind.crossSpace,
    _ => UserRegexKind.invalid,
  };
  return UserRegexPlan(kind, p.pattern, p.words, p.reason);
}

/// A UTF-16 range (Otzaria's `HighlightRange`).
final class HighlightRange {
  const HighlightRange(this.start, this.end);
  final int start;
  final int end;
}

/// One match (Otzaria's `HighlightMatch`): word ranges relative to [start].
final class HighlightMatch {
  const HighlightMatch(this.start, this.end, this.wordRanges);
  final int start;
  final int end;
  final List<HighlightRange> wordRanges;
}

List<HighlightMatch> _convert(List<Match> ms) =>
    [for (final m in ms) HighlightMatch(m.start, m.end, [for (final r in m.wordRanges) HighlightRange(r.start, r.end)])];

/// A prepared display matcher: Otzaria's `HighlightMatcher` and `UserRegexMatcher`.
final class HighlightMatcher {
  HighlightMatcher._pattern(PreparedHighlightMatcher this._matcher, {bool userRegex = false})
      : _line = null,
        _userRegex = userRegex;
  HighlightMatcher._line(LineRegex this._line)
      : _matcher = null,
        _userRegex = true;

  final PreparedHighlightMatcher? _matcher;
  final LineRegex? _line;

  /// A user regex's matcher (Otzaria's `UserRegexMatcher`): phrase matches only, no
  /// token boundaries.
  final bool _userRegex;

  /// Whether a display caller may join adjacent lines to complete this pattern.
  bool allowsCrossLine() => _matcher?.allowsCrossLine() ?? false;

  /// Phrase matches in displayed text (markup included), UTF-16 offsets.
  List<HighlightMatch> findMatches(String data, {List<bool> requireTokenBoundaries = const []}) {
    final line = _line;
    if (line != null) {
      return [
        for (final (s, e) in line.find(data)) HighlightMatch(s, e, [HighlightRange(0, e - s)])
      ];
    }
    return _convert(_matcher!.findMatches(data, _userRegex ? const [] : requireTokenBoundaries));
  }

  /// Each word's matches on its own (a user regex: [findMatches]).
  List<HighlightMatch> findWordMatches(String data, {List<bool> requireTokenBoundaries = const []}) {
    if (_userRegex) return findMatches(data);
    return _convert(_matcher!.findWordMatches(data, requireTokenBoundaries));
  }

  /// [findMatches] restricted to the source-bold text of the line's original HTML
  /// [data] (`<b>`, `<strong>`, headings, inline `font-weight` 600+); offsets stay those
  /// of [data]. [sourceRanges]: the caller's own bold ranges (UTF-16) instead; malformed
  /// ones (out of order, empty, past the end, splitting a surrogate pair) match nothing.
  List<HighlightMatch> findMatchesInBold(String data,
      {List<bool> requireTokenBoundaries = const [], List<HighlightRange>? sourceRanges}) {
    final bold = _boldRanges(data, sourceRanges);
    final line = _line;
    if (line != null) return [for (final m in findMatches(data)) if (boldRangesContain(bold, m.start, m.end)) m];
    return _convert(_matcher!.findMatches(data, _userRegex ? const [] : requireTokenBoundaries, bold));
  }

  /// [findWordMatches] restricted to the source-bold text, as [findMatchesInBold].
  List<HighlightMatch> findWordMatchesInBold(String data,
      {List<bool> requireTokenBoundaries = const [], List<HighlightRange>? sourceRanges}) {
    if (_userRegex) return findMatchesInBold(data, sourceRanges: sourceRanges);
    return _convert(_matcher!.findWordMatches(data, requireTokenBoundaries, _boldRanges(data, sourceRanges)));
  }

  /// On a plain-text PDF page ([data], layout lines split by `\n`): paints the words on
  /// every line holding enough distinct query words for [wordMatchMode] (default: all;
  /// [wordMatchCount] for [WordMatchMode.atLeast], at least 1, at most the word count);
  /// when only the page as a whole holds enough, every word match on the page. A smart
  /// (semantic) pattern paints nothing here; a user regex paints its [findMatches].
  List<HighlightMatch> findPdfWordMatches(String data,
      {List<bool> requireTokenBoundaries = const [], WordMatchMode? wordMatchMode, int? wordMatchCount}) {
    if (_userRegex) return findMatches(data);
    return _convert(_matcher!.findPdfWordMatches(data, requireTokenBoundaries, (n) {
      final min = switch (wordMatchMode ?? WordMatchMode.all) {
        WordMatchMode.all => n,
        WordMatchMode.anyWord => 1,
        WordMatchMode.mostWords => n ~/ 2 + 1,
        WordMatchMode.atLeast => (wordMatchCount ?? 1) < 1 ? 1 : wordMatchCount ?? 1,
      };
      return min < n ? min : n;
    }));
  }

  static List<(int, int)> _boldRanges(String data, List<HighlightRange>? supplied) => supplied == null
      ? sourceBoldRanges(data)
      : checkedSourceBoldRanges(data, [for (final r in supplied) (r.start, r.end)]);
}

/// Otzaria's `HighlightPattern`.
final class HighlightPattern {
  const HighlightPattern(this.combinedPattern, this.wordPatterns, this.wordBoundaryEligible, this.matcher);

  /// A single word's regex, or the never-match `(?!)` for several words (use [matcher]).
  final String combinedPattern;
  final List<String> wordPatterns;
  final List<bool> wordBoundaryEligible;
  final HighlightMatcher matcher;
}

HighlightPattern? _pattern(DisplayHighlight? d) => d == null
    ? null
    : HighlightPattern(d.combinedPattern, d.wordPatterns, d.wordBoundaryEligible, HighlightMatcher._pattern(d.matcher));

/// Otzaria's `generateHighlightPattern`: highlights an advanced search's matches in an
/// opened book exactly as the engine matched them. [customSpacing] is keyed `"i-(i+1)"`,
/// [alternativeWords] by word position, [searchOptions] `"{word}_{index}"` with Otzaria's
/// option names. Null when the query has no highlightable word.
HighlightPattern? generateHighlightPattern({
  required String query,
  required int distance,
  Map<String, String> customSpacing = const {},
  Map<int, List<String>> alternativeWords = const {},
  Map<String, Map<String, bool>> searchOptions = const {},
  bool anyOrder = false,
}) =>
    _pattern(buildDisplayHighlight(query, _distance(distance), customSpacing, alternativeWords, searchOptions, anyOrder));

/// Otzaria's distance is unsigned (a u32): a negative one is refused.
int _distance(int distance) =>
    distance >= 0 && distance <= 0xFFFFFFFF ? distance : throw RangeError.range(distance, 0, 0xFFFFFFFF, 'distance');

/// How a smart (semantic) query's words are painted: as typed, or with their fuzzy forms.
enum SemanticLexicalMode { exact, fuzzy }

/// Otzaria's `generateSmartHighlightPattern`: give [lexicalMode] (Otzaria's call) or
/// [exact] (`true` = [SemanticLexicalMode.exact]), not both.
HighlightPattern? generateSmartHighlightPattern(
    {required String query, SemanticLexicalMode? lexicalMode, bool? exact}) {
  if ((lexicalMode == null) == (exact == null)) {
    throw ArgumentError('give exactly one of lexicalMode and exact');
  }
  final isExact = exact ?? lexicalMode == SemanticLexicalMode.exact;
  return _pattern(smartDisplayPattern(query, isExact || wholeQueryQuoted(query), (words) => words));
}

/// Index terms as Otzaria's plain `text` field holds them: marks dropped, deduplicated.
List<String> _plainTerms(List<String> terms) {
  final out = <String>[];
  for (final t in terms) {
    final plain = String.fromCharCodes(t.runes.where((c) => !(q.isAttachedMark(c) || q.isGeneralCombiningMark(c))));
    if (!out.contains(plain)) out.add(plain);
  }
  return out;
}

/// `SearchEngine::quoteless_variant`.
String? _quotelessVariant(String token) {
  if (!token.contains('"') && !token.contains("'")) return null;
  final clean = token.replaceAll('"', '').replaceAll("'", '');
  return clean.isEmpty ? null : clean;
}

/// A token's display term set, sorted by code point (a `BTreeSet`): the matched terms,
/// the token itself and its quote-free form.
Set<String> _tokenTerms(String token, List<String> matched) =>
    {..._plainTerms(matched), token, if (_quotelessVariant(token) case final v?) v};

List<String> _sorted(Iterable<String> s) => s.toSet().toList()..sort(q.compareCodePoints);

/// Otzaria's `generateIndexHighlightPattern` after its term scan: [perWordTerms][i] = the
/// index terms query word i matched (a search's `SearchSession.groupTerms`); a word with
/// none paints its query shape, as Otzaria's does.
HighlightPattern? generateIndexHighlightPattern({
  required String query,
  required int distance,
  required List<List<String>> perWordTerms,
  Map<String, String> customSpacing = const {},
  Map<int, List<String>> alternativeWords = const {},
  Map<String, Map<String, bool>> searchOptions = const {},
  bool anyOrder = false,
}) =>
    _pattern(buildDisplayHighlightFromTerms(query, _distance(distance), customSpacing, alternativeWords, searchOptions,
        [for (final t in perWordTerms) _plainTerms(t)], anyOrder));

/// The tokens whose fuzzy terms [generateIndexFuzzyHighlightPattern] reads, in order; null
/// when they do not align with the query's words (no terms are read then).
List<String>? fuzzyIndexHighlightTokens(String query) {
  final tokens = displayTokens(query);
  final words = q.splitQueryWords(q.normalizeForIndex(query));
  return tokens.length == words.length ? tokens : null;
}

/// Otzaria's `generateIndexFuzzyHighlightPattern` after its term scan: [perTokenTerms][i]
/// = the index terms within the edit distance of token i of [fuzzyIndexHighlightTokens]
/// plus its dictionary forms (the token itself and its quote-free form are added here).
HighlightPattern? generateIndexFuzzyHighlightPattern(
    {required String query, required List<List<String>> perTokenTerms}) {
  final tokens = fuzzyIndexHighlightTokens(query);
  final perWord = tokens == null
      ? <List<String>>[]
      : [
          for (var i = 0; i < tokens.length; i++)
            _sorted(_tokenTerms(tokens[i], i < perTokenTerms.length ? perTokenTerms[i] : const []))
        ];
  return _pattern(buildDisplayHighlightFromTerms(query, 0, const {}, const {}, const {}, perWord, false));
}

/// The words whose fuzzy terms [generateIndexSmartHighlightPattern] reads (empty for an
/// exact query).
List<String> smartIndexHighlightWords(String query, {required bool exact}) {
  final words = <String>[];
  smartDisplayPattern(query, exact || wholeQueryQuoted(query), (choices) {
    for (final c in choices) {
      if (!words.contains(c)) words.add(c);
    }
    return const [];
  });
  return words;
}

/// Otzaria's `generateIndexSmartHighlightPattern` after its term scans: [terms][word] = the
/// index terms within the edit distance of a word of [smartIndexHighlightWords] plus its
/// dictionary forms.
HighlightPattern? generateIndexSmartHighlightPattern(
        {required String query, required bool exact, Map<String, List<String>> terms = const {}}) =>
    _pattern(smartDisplayPattern(query, exact || wholeQueryQuoted(query), (choices) {
      final set = <String>{};
      for (final c in choices) {
        set.addAll(_tokenTerms(c, terms[c] ?? const []));
      }
      return _sorted(set);
    }));

/// Otzaria's `prepareUserRegexMatcher`: the book-view matcher of a `/.../` query, null when
/// it is invalid. Use [HighlightMatcher.findMatches] (no boundaries).
HighlightMatcher? prepareUserRegexMatcher(String raw) {
  final plan = parseUserRegex(raw);
  switch (plan.kind) {
    case UserRegexKind.invalid:
      return null;
    case UserRegexKind.crossSpace:
      final line = LineRegex.open(raw);
      return line == null ? null : HighlightMatcher._line(line);
    case UserRegexKind.singleWord || UserRegexKind.wordSequence:
      // each word as a whole token by the engine's linear-time regex (Otzaria compiles
      // these with Rust's regex; a backtracking RegExp could hang on a nested quantifier)
      final List<TermRegex> words;
      try {
        words = [for (final w in plan.words) TermRegex.open(w)];
      } on SeforimEngineException {
        return null;
      }
      return HighlightMatcher._pattern(
          PreparedHighlightMatcher.wholeTerms([for (final w in words) w.isMatch]),
          userRegex: true);
  }
}
