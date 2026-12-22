// Otzaria's prepared display matcher (otzaria_search_engine 7.2.0 `highlight_matcher.rs`
// and the `Proximity` / `WordWindows` of `gap_phrase.rs`, MIT, Copyright (c) 2026 otzaria;
// see THIRD-PARTY-NOTICES.md), in Dart, step for step. Regexes only test single index
// tokens; phrase gaps are resolved by dynamic programming, any order by the window search.
import 'otzaria_text_bold.dart' show boldRangesContain;
import 'otzaria_text_query.dart';

/// How the words of a multi-word query must lie relative to each other.
sealed class Proximity {
  const Proximity();

  /// The span an ordered match of [wordCount] words with at most [distance] words between
  /// each pair can take.
  factory Proximity.anyOrder(int wordCount, int distance) {
    final pairs = wordCount > 0 ? wordCount - 1 : 0;
    final span = pairs * (distance + 1);
    return AnyOrder(span > 0xFFFFFFFF ? 0xFFFFFFFF : span);
  }

  /// Strictly adjacent, in order.
  factory Proximity.adjacent(int wordCount) => Ordered(List.filled(wordCount > 0 ? wordCount - 1 : 0, 0));

  bool get isAnyOrder => this is AnyOrder;
}

/// In query order; `gaps[i]` = allowed words between words i and i+1.
final class Ordered extends Proximity {
  const Ordered(this.gaps);
  final List<int> gaps;
}

/// In any order, each word at its own position, within [maxSpan] positions.
final class AnyOrder extends Proximity {
  const AnyOrder(this.maxSpan);
  final int maxSpan;
}

/// Otzaria's `resolve_proximity`.
Proximity resolveProximity(List<int> gaps, int distance, Map<String, String> customSpacing, bool anyOrder) =>
    anyOrder && customSpacing.isEmpty ? Proximity.anyOrder(gaps.length + 1, distance) : Ordered(gaps);

/// Windows of word occurrences for [AnyOrder] (Otzaria's `WordWindows`).
final class _WordWindows {
  int wordCount = 0;
  final positions = <int>[];
  final starts = <int>[];
  final words = <int>[];

  void reset(int count) {
    wordCount = count;
    positions.clear();
    starts
      ..clear()
      ..add(0);
    words.clear();
  }

  int? push(int position, int word) {
    if (positions.isEmpty || positions.last != position) {
      positions.add(position);
      starts.add(words.length);
    }
    final begin = starts[starts.length - 2];
    for (var i = begin; i < words.length; i++) {
      if (words[i] == word) return null;
    }
    words.add(word);
    starts[starts.length - 1] = words.length;
    return words.length - 1;
  }

  int slot(int entry, int word) {
    final begin = starts[entry];
    for (var i = begin; i < starts[entry + 1]; i++) {
      if (words[i] == word) return i;
    }
    throw StateError('an assigned word fills its entry');
  }

  static const _unmatched = -1;

  int? nextWindow(int from, int maxSpan, List<int> assignment) {
    final k = wordCount;
    if (k == 0) return null;
    final coverage = List<int>.filled(k, 0);
    var covered = 0, shared = 0, left = from;
    for (var right = from; right < positions.length; right++) {
      final eb = starts[right], ee = starts[right + 1];
      if (ee - eb > 1) shared++;
      for (var i = eb; i < ee; i++) {
        final w = words[i];
        if (coverage[w] == 0) covered++;
        coverage[w]++;
      }
      while (positions[right] - positions[left] > maxSpan) {
        final lb = starts[left], le = starts[left + 1];
        if (le - lb > 1) shared--;
        for (var i = lb; i < le; i++) {
          final w = words[i];
          coverage[w]--;
          if (coverage[w] == 0) covered--;
        }
        left++;
      }
      if (covered < k || right + 1 - left < k) continue;
      if (shared == 0) {
        assignment
          ..clear()
          ..addAll(List.filled(k, _unmatched));
        for (var e = right; e >= left; e--) {
          final w = words[starts[e]];
          if (assignment[w] == _unmatched) assignment[w] = e;
        }
        return right;
      }
      if (_matchWindow(left, right, assignment)) return right;
    }
    return null;
  }

  bool _matchWindow(int left, int right, List<int> assignment) {
    final k = wordCount;
    final n = right + 1 - left;
    final adjacency = List.generate(k, (_) => <int>[]);
    for (var e = right; e >= left; e--) {
      for (var i = starts[e]; i < starts[e + 1]; i++) {
        adjacency[words[i]].add(e - left);
      }
    }
    final owner = List<int>.filled(n, _unmatched);
    for (var w = 0; w < k; w++) {
      final visited = List<bool>.filled(n, false);
      if (!_augment(w, adjacency, owner, visited)) return false;
    }
    assignment
      ..clear()
      ..addAll(List.filled(k, _unmatched));
    for (var i = 0; i < n; i++) {
      if (owner[i] != _unmatched) assignment[owner[i]] = left + i;
    }
    return true;
  }

  static bool _augment(int start, List<List<int>> adjacency, List<int> owner, List<bool> visited) {
    final stack = <List<int>>[
      [start, 0]
    ];
    while (stack.isNotEmpty) {
      final top = stack.last;
      final w = top[0], i = top[1];
      if (i >= adjacency[w].length) {
        stack.removeLast();
        continue;
      }
      final e = adjacency[w][i];
      top[1]++;
      if (visited[e]) continue;
      visited[e] = true;
      final holder = owner[e];
      if (holder == _unmatched) {
        for (final f in stack) {
          owner[adjacency[f[0]][f[1] - 1]] = f[0];
        }
        return true;
      }
      stack.add([holder, 0]);
    }
    return false;
  }
}

/// A UTF-16 range.
final class Range {
  const Range(this.start, this.end);
  final int start;
  final int end;
}

/// One match: word ranges relative to [start], in UTF-16 units.
final class Match {
  Match(this.start, this.end, this.wordRanges);
  final int start;
  int end;
  List<Range> wordRanges;
}

/// How an outer word may sit in its token.
const _whole = 0, _affixes = 1, _any = 2;

RegExp _compile(String pattern) => RegExp(pattern, caseSensitive: false, unicode: true);

/// Otzaria's `PreparedHighlightMatcher`.
final class PreparedHighlightMatcher {
  PreparedHighlightMatcher._(
      this._words, this._independentWords, this._proximity, this.boundaryEligible, this._groups, this._crossLine,
      this._pdfWordSlots,
      [this._wholeTerms]);

  /// Throws [FormatException] when a pattern does not compile (Otzaria's `Err`).
  ///
  /// Dart's `RegExpMatch` gives a group's text, not its bounds, so every alternative is
  /// `(lead)(root)(trail)` in a whole-token pattern: the root starts after its lead.
  factory PreparedHighlightMatcher(
      List<List<(String, String, String)>> branches, Proximity proximity, List<bool> boundaryEligible) {
    final cache = <String, RegExp>{};
    RegExp compile(String p) => cache[p] ??= _compile(p);
    final wordCount = branches.length;
    final edges = !proximity.isAnyOrder;
    final words = <List<RegExp>>[];
    final independent = <List<RegExp>>[];
    for (var i = 0; i < wordCount; i++) {
      final b = branches[i];
      final roots = b.map((x) => '()(${x.$2})()').join('|');
      final affixed = b.map((x) => '(${x.$1})(${x.$2})(${x.$3})').join('|');
      final unanchored = b.map((x) => '(${x.$2})').join('|');
      independent.add([compile('^(?:$roots)\$'), compile('^(?:$affixed)\$'), compile('(?:$unanchored)')]);
      final modes = <RegExp>[];
      for (var mode = 0; mode < 9; mode++) {
        final alternatives = b.map((x) {
          var lead = x.$1, trail = x.$3;
          if (edges && i == 0) {
            final m = mode % 3;
            if (m == _whole) {
              lead = '';
            } else if (m == _any) {
              lead = '.*?';
            }
          }
          if (edges && i + 1 == wordCount) {
            final m = mode ~/ 3;
            if (m == _whole) {
              trail = '';
            } else if (m == _any) {
              trail = '.*';
            }
          }
          return '($lead)(${x.$2})($trail)';
        }).join('|');
        modes.add(compile('^(?:$alternatives)\$'));
      }
      for (final r in [...modes, independent.last[0], independent.last[1]]) {
        if (r.pattern.isNotEmpty && _groupCount(r) != 3 * b.length) {
          throw FormatException('a root pattern holds its own capture group', r.pattern);
        }
      }
      words.add(modes);
    }
    return PreparedHighlightMatcher._(
        words, independent, proximity, boundaryEligible, const [], true, [for (var i = 0; i < wordCount; i++) i]);
  }

  /// A user regex's words (Otzaria's `UserRegexMatcher` over a term regex): each word
  /// matches a whole token by its own test (the engine's linear-time term regex), the
  /// words adjacent and in order, no cross-line joining.
  factory PreparedHighlightMatcher.wholeTerms(List<bool Function(String term)> tests) {
    final n = tests.length;
    return PreparedHighlightMatcher._(List.filled(n, const <RegExp>[]), List.filled(n, const <RegExp>[]),
        Proximity.adjacent(n), List.filled(n, true), const [], false, const [], tests);
  }

  /// Each group stays a complete phrase, even for word matches.
  factory PreparedHighlightMatcher.fromGroups(List<PreparedHighlightMatcher> groups, bool crossLine) =>
      PreparedHighlightMatcher._(const [], const [], const Ordered([]),
          [for (final g in groups) ...g.boundaryEligible], groups, crossLine, const []);

  final List<List<RegExp>> _words;
  final List<List<RegExp>> _independentWords;
  final Proximity _proximity;
  final List<bool> boundaryEligible;
  final List<PreparedHighlightMatcher> _groups;
  final bool _crossLine;
  final List<bool Function(String)>? _wholeTerms;

  /// For [findPdfWordMatches]: the query word each matcher word counts as (repeated query
  /// words count once). Empty for groups: they paint nothing on a PDF page.
  final List<int> _pdfWordSlots;

  bool allowsCrossLine() => _crossLine;

  /// The same matcher with each word counted by its [keys] entry (equal keys = one word)
  /// for [findPdfWordMatches].
  PreparedHighlightMatcher withPdfWordKeys(List<String> keys) {
    final slots = <String, int>{};
    return PreparedHighlightMatcher._(_words, _independentWords, _proximity, boundaryEligible, _groups, _crossLine,
        [for (final k in keys) slots.putIfAbsent(k, () => slots.length)], _wholeTerms);
  }

  List<Match> _findGroupMatches(String data, List<bool> requireBoundaries, bool requireAll, List<(int, int)>? allowed) {
    var offset = 0;
    final matches = <Match>[];
    for (final group in _groups) {
      final end = offset + group.boundaryEligible.length;
      final bounds = end <= requireBoundaries.length ? requireBoundaries.sublist(offset, end) : const <bool>[];
      final found = group.findMatches(data, bounds, allowed);
      if (requireAll && found.isEmpty) return [];
      matches.addAll(found);
      offset = end;
    }
    matches.sort((a, b) => a.start != b.start ? a.start - b.start : a.end - b.end);
    final merged = <Match>[];
    for (final m in matches) {
      final last = merged.isEmpty ? null : merged.last;
      if (last != null && m.start <= last.end) {
        final shift = m.start - last.start;
        if (m.end > last.end) last.end = m.end;
        final all = [
          ...last.wordRanges,
          for (final r in m.wordRanges) Range(shift + r.start, shift + r.end),
        ]..sort((a, b) => a.start != b.start ? a.start - b.start : a.end - b.end);
        final ranges = <Range>[];
        for (final r in all) {
          if (ranges.isNotEmpty && r.start <= ranges.last.end) {
            final p = ranges.removeLast();
            ranges.add(Range(p.start, p.end > r.end ? p.end : r.end));
          } else {
            ranges.add(r);
          }
        }
        last.wordRanges = ranges;
      } else {
        merged.add(m);
      }
    }
    return merged;
  }

  /// Phrase matches in displayed text (markup included), UTF-16 offsets. With [allowed]
  /// (UTF-16 ranges of [data]), only tokens lying inside one of them can match.
  List<Match> findMatches(String data, [List<bool> requireBoundaries = const [], List<(int, int)>? allowed]) {
    if (_groups.isNotEmpty) return _findGroupMatches(data, requireBoundaries, true, allowed);
    if (_words.isEmpty || data.isEmpty) return [];
    if (_words.length == 1) return findWordMatches(data, requireBoundaries, allowed);
    final text = _MappedText.stripMarkup(data);
    final tokens = hebrewTokens(text.text, emitQuoteFree: true);
    final candidates = List.generate(_words.length, (_) => <Range?>[]);
    final terms = _wholeTerms;
    final plans = <RegExp>[
      for (var i = 0; i < _words.length && terms == null; i++)
        () {
          final edge = _edge(i, requireBoundaries);
          final left = i == 0 ? edge : _whole;
          final right = i + 1 == _words.length ? edge : _whole;
          return _words[i][left + 3 * right];
        }()
    ];
    final mapped = _MappedText();
    for (final token in tokens) {
      final position = token.position;
      if (candidates[0].length <= position) {
        for (final row in candidates) {
          while (row.length < position + 1) {
            row.add(null);
          }
        }
      }
      if (allowed != null && !boldRangesContain(allowed, text.cpStarts[token.from], text.cpEnds[token.to - 1])) continue;
      text.normalizedToken(token.from, token.to, !(token.text.contains("'") || token.text.contains('"')), mapped);
      final hay = mapped.string;
      if (terms != null) {
        for (var i = 0; i < terms.length; i++) {
          if (candidates[i][position] == null && hay.isNotEmpty && terms[i](hay)) {
            candidates[i][position] = Range(mapped.starts[0], mapped.ends[hay.length - 1]);
          }
        }
        continue;
      }
      for (var i = 0; i < plans.length; i++) {
        if (candidates[i][position] != null) continue;
        final m = plans[i].firstMatch(hay);
        if (m == null) continue;
        final g = _rootBounds(m, anchored: true);
        if (g != null && g.$1 < g.$2) {
          candidates[i][position] = Range(mapped.starts[g.$1], mapped.ends[g.$2 - 1]);
        }
      }
    }
    return _resolve(candidates);
  }

  /// Each word's matches on its own. [allowed]: as in [findMatches].
  List<Match> findWordMatches(String data, [List<bool> requireBoundaries = const [], List<(int, int)>? allowed]) {
    if (_groups.isNotEmpty) return _findGroupMatches(data, requireBoundaries, false, allowed);
    final ranges = <Range>[];
    _visitWordRanges(_MappedText.stripMarkup(data), requireBoundaries, allowed, (_, r) => ranges.add(r));
    return _wordMatches(ranges);
  }

  /// On a plain-text PDF page ([data], lines split by `\n`, no markup): the words of every
  /// layout line holding at least [minWords] (of the query's word count) distinct query
  /// words; when no line does but the page as a whole does, every word match on the page.
  List<Match> findPdfWordMatches(String data, List<bool> requireBoundaries, int Function(int wordCount) minWords) {
    if (_pdfWordSlots.isEmpty) return [];
    final text = _MappedText();
    final lineEnds = <int>[];
    var end = 0;
    for (final c in data.runes) {
      final start = end;
      end += c > 0xFFFF ? 2 : 1;
      if (c == 0x0A) lineEnds.add(end);
      text._push(c, start, end);
    }
    lineEnds.add(end);
    var wordCount = 0;
    for (final s in _pdfWordSlots) {
      if (s + 1 > wordCount) wordCount = s + 1;
    }
    final required = minWords(wordCount);
    final pageWords = List.filled(wordCount, false);
    final lineWords = List.filled(wordCount, false);
    int seen(List<bool> words) => words.where((w) => w).length;
    final page = <Range>[];
    final matchingLines = <Range>[];
    var line = 0, first = 0;
    _visitWordRanges(text, requireBoundaries, null, (word, range) {
      if (range.start >= lineEnds[line]) {
        if (seen(lineWords) >= required) matchingLines.addAll(page.sublist(first));
        first = page.length;
        while (line < lineEnds.length && lineEnds[line] <= range.start) {
          line++;
        }
        lineWords.fillRange(0, wordCount, false);
      }
      final slot = _pdfWordSlots[word];
      lineWords[slot] = true;
      pageWords[slot] = true;
      page.add(range);
    });
    if (seen(lineWords) >= required) matchingLines.addAll(page.sublist(first));
    if (matchingLines.isNotEmpty) return _wordMatches(matchingLines);
    return seen(pageWords) >= required ? _wordMatches(page) : [];
  }

  /// Calls [visit] with (word index, source range) for every word match, in token order.
  void _visitWordRanges(_MappedText text, List<bool> requireBoundaries, List<(int, int)>? allowed,
      void Function(int word, Range range) visit) {
    final tokens = hebrewTokens(text.text, emitQuoteFree: true);
    final mapped = _MappedText();
    final terms = _wholeTerms;
    final plans = [
      for (var i = 0; i < _independentWords.length && terms == null; i++)
        (_independentWords[i][_edge(i, requireBoundaries)], _edge(i, requireBoundaries))
    ];
    for (final token in tokens) {
      if (allowed != null && !boldRangesContain(allowed, text.cpStarts[token.from], text.cpEnds[token.to - 1])) continue;
      text.normalizedToken(token.from, token.to, !(token.text.contains("'") || token.text.contains('"')), mapped);
      final hay = mapped.string;
      if (terms != null) {
        for (var i = 0; i < terms.length; i++) {
          if (hay.isNotEmpty && terms[i](hay)) visit(i, Range(mapped.starts[0], mapped.ends[hay.length - 1]));
        }
        continue;
      }
      for (var word = 0; word < plans.length; word++) {
        final (regex, edge) = plans[word];
        var at = 0;
        int? lastEnd;
        while (true) {
          var found = _matchAt(regex, hay, at);
          if (found == null) break;
          if (found.start == found.end && found.end == lastEnd) {
            if (at + 1 > hay.length) break;
            found = _matchAt(regex, hay, at + 1);
            if (found == null) break;
          }
          final g = _rootBounds(found, anchored: edge != _any);
          if (g == null || g.$1 == g.$2) break;
          visit(word, Range(mapped.starts[g.$1], mapped.ends[g.$2 - 1]));
          if (edge != _any) break;
          at = found.end;
          lastEnd = found.end;
        }
      }
    }
  }

  /// One match per range, in order, dropping a range that overlaps the one before.
  static List<Match> _wordMatches(List<Range> ranges) {
    ranges.sort((a, b) => a.start != b.start ? a.start - b.start : a.end - b.end);
    final matches = <Match>[];
    var previousEnd = 0;
    for (final r in ranges) {
      if (r.start < previousEnd) continue;
      previousEnd = r.end;
      matches.add(Match(r.start, r.end, [Range(0, r.end - r.start)]));
    }
    return matches;
  }

  static RegExpMatch? _matchAt(RegExp regex, String hay, int at) {
    if (at > hay.length) return null;
    final it = regex.allMatches(hay, at).iterator;
    return it.moveNext() ? it.current : null;
  }

  int _edge(int word, List<bool> requireBoundaries) {
    final eligible = boundaryEligible[word];
    final require = word < requireBoundaries.length ? requireBoundaries[word] : eligible;
    if (require) return _whole;
    return eligible ? _any : _affixes;
  }

  List<Match> _resolve(List<List<Range?>> candidates) {
    final tokenCount = candidates[0].length;
    if (tokenCount == 0) return [];
    final proximity = _proximity;
    final List<int> gaps;
    switch (proximity) {
      case AnyOrder(:final maxSpan):
        return _resolveAnyOrder(candidates, maxSpan);
      case Ordered(gaps: final g):
        gaps = g;
    }
    final wordCount = candidates.length;
    final successor = List.generate(wordCount - 1, (_) => List<int?>.filled(tokenCount, null));
    final viable = [for (final c in candidates[wordCount - 1]) c != null];
    for (var i = wordCount - 2; i >= 0; i--) {
      final next = List<int?>.filled(tokenCount + 1, null);
      for (var p = tokenCount - 1; p >= 0; p--) {
        next[p] = viable[p] ? p : next[p + 1];
      }
      for (var p = 0; p < tokenCount; p++) {
        final maxNext = p + gaps[i] + 1;
        final q = next[p + 1];
        successor[i][p] = candidates[i][p] != null && q != null && q <= maxNext ? q : null;
        viable[p] = successor[i][p] != null;
      }
    }
    final matches = <Match>[];
    var previousEnd = 0;
    for (var p = 0; p < tokenCount; p++) {
      if (!viable[p]) continue;
      final first = candidates[0][p]!;
      if (first.start < previousEnd) continue;
      final ranges = [first];
      var position = p;
      for (var i = 0; i < wordCount - 1; i++) {
        position = successor[i][position]!;
        ranges.add(candidates[i + 1][position]!);
      }
      final end = ranges.last.end;
      previousEnd = end;
      matches.add(Match(first.start, end, [for (final r in ranges) Range(r.start - first.start, r.end - first.start)]));
    }
    return matches;
  }

  static List<Match> _resolveAnyOrder(List<List<Range?>> candidates, int maxSpan) {
    final windows = _WordWindows()..reset(candidates.length);
    final slots = <Range>[];
    for (var position = 0; position < candidates[0].length; position++) {
      for (var word = 0; word < candidates.length; word++) {
        final range = candidates[word][position];
        if (range != null && windows.push(position, word) != null) slots.add(range);
      }
    }
    final matches = <Match>[];
    final assignment = <int>[];
    var from = 0;
    while (true) {
      final last = windows.nextWindow(from, maxSpan, assignment);
      if (last == null) break;
      final ranges = [for (var word = 0; word < assignment.length; word++) slots[windows.slot(assignment[word], word)]]
        ..sort((a, b) => a.start != b.start ? a.start - b.start : a.end - b.end);
      final start = ranges.first.start;
      final end = ranges.map((r) => r.end).reduce((a, b) => a > b ? a : b);
      matches.add(Match(start, end, [for (final r in ranges) Range(r.start - start, r.end - start)]));
      from = last + 1;
    }
    return matches;
  }
}

/// The number of capture groups of [r].
int _groupCount(RegExp r) => _countGroups(r.pattern);

/// Capture groups in a pattern's source: `(` not escaped, not in a class, not `(?`.
int _countGroups(String p) {
  var n = 0, inClass = false;
  for (var i = 0; i < p.length; i++) {
    final c = p[i];
    if (c == '\\') {
      i++;
    } else if (inClass) {
      if (c == ']') inClass = false;
    } else if (c == '[') {
      inClass = true;
    } else if (c == '(' && (i + 1 >= p.length || p[i + 1] != '?')) {
      n++;
    }
  }
  return n;
}

/// The root's bounds (UTF-16, in the haystack): in a whole-token pattern the first
/// alternative whose root took part, starting after its lead; in the unanchored roots
/// pattern the whole match.
(int, int)? _rootBounds(RegExpMatch m, {required bool anchored}) {
  if (!anchored) {
    for (var g = 1; g <= m.groupCount; g++) {
      if (m.group(g) != null) return (m.start, m.end);
    }
    return null;
  }
  for (var k = 0; 3 * k + 2 <= m.groupCount; k++) {
    final root = m.group(3 * k + 2);
    if (root != null) {
      final start = m.start + m.group(3 * k + 1)!.length;
      return (start, start + root.length);
    }
  }
  return null;
}

/// Text whose every UTF-16 unit maps to the source UTF-16 range it came from.
final class _MappedText {
  final text = <int>[]; // code points
  final starts = <int>[]; // per UTF-16 unit of the emitted text
  final ends = <int>[];
  final cpStarts = <int>[]; // per code point (the source text of a token)
  final cpEnds = <int>[];

  String get string => String.fromCharCodes(text);

  void _push(int c, int start, int end) {
    text.add(c);
    cpStarts.add(start);
    cpEnds.add(end);
    final n = c > 0xFFFF ? 2 : 1;
    for (var i = 0; i < n; i++) {
      starts.add(start);
      ends.add(end);
    }
  }

  void _extendLast(int end) {
    if (text.isEmpty) return;
    final n = text.last > 0xFFFF ? 2 : 1;
    for (var i = ends.length - n; i < ends.length; i++) {
      ends[i] = end;
    }
    cpEnds[cpEnds.length - 1] = end;
  }

  void _popLast() {
    final n = text.removeLast() > 0xFFFF ? 2 : 1;
    cpStarts.removeLast();
    cpEnds.removeLast();
    starts.removeRange(starts.length - n, starts.length);
    ends.removeRange(ends.length - n, ends.length);
  }

  static _MappedText stripMarkup(String data) {
    final out = _MappedText();
    final d = codePoints(data);
    var i = 0, utf16 = 0;
    var hasTagEnd = true, hasEntityEnd = true;
    while (i < d.length) {
      final c = d[i];
      if (c == 0x3C && hasTagEnd) {
        final close = d.indexOf(0x3E, i);
        if (close >= 0) {
          final end = utf16 + utf16Length(d, i, close + 1);
          if (tagBreaksWord(d, i, close)) out._push(0x20, utf16, end);
          i = close + 1;
          utf16 = end;
          continue;
        }
        hasTagEnd = false;
      } else if (c == 0x26 && hasEntityEnd) {
        final close = d.indexOf(0x3B, i);
        if (close >= 0) {
          if (close - i <= 1) {
            out._push(c, utf16, utf16 + 1);
            i++;
            utf16++;
            continue;
          }
          final end = utf16 + utf16Length(d, i, close + 1);
          final entity = fromCodePoints(d, i, close + 1);
          if (entity == '&nbsp;' || entity == '&thinsp;' || entity == '&ensp;' || entity == '&emsp;') {
            out._push(0x20, utf16, end);
          }
          i = close + 1;
          utf16 = end;
          continue;
        }
        hasEntityEnd = false;
      }
      final end = utf16 + (c > 0xFFFF ? 2 : 1);
      out._push(c, utf16, end);
      i++;
      utf16 = end;
    }
    return out;
  }

  /// Writes the token `text[start..end)` (code point indices) into [out].
  void normalizedToken(int start, int end, bool quoteFree, _MappedText out) {
    out.text.clear();
    out.starts.clear();
    out.ends.clear();
    out.cpStarts.clear();
    out.cpEnds.clear();
    for (var i = start; i < end; i++) {
      final c = text[i];
      final ss = cpStarts[i], se = cpEnds[i];
      if (isWordMark(c)) {
        out._extendLast(se);
      } else if (isTransparent(c)) {
        continue;
      } else if (isGeresh(c) || isGershayim(c)) {
        if (quoteFree) continue;
        var quote = isGeresh(c) ? 0x27 : 0x22;
        if (quote == 0x27 && out.text.isNotEmpty && out.text.last == 0x27) {
          final previousStart = out.cpStarts.last;
          out._popLast();
          quote = 0x22;
          out._push(quote, previousStart, se);
        } else if (quote == 0x22 && out.text.isNotEmpty && out.text.last == 0x22) {
          out._extendLast(se);
        } else {
          out._push(quote, ss, se);
        }
      } else if (foldPresentationForm(c) case final folded?) {
        for (final f in folded.runes) {
          if (!isWordMark(f)) out._push(f, ss, se);
        }
      } else {
        out._push(c, ss, se);
      }
    }
  }
}
