// The engine's user-regex analysis and matchers (se_regex_plan, se_term_regex_*,
// se_line_regex_*): a `/.../` query's kind and folded patterns, a whole-term matcher of
// one word pattern, and the matches of a pattern that spans spaces in a line's text.
import 'dart:convert';
import 'dart:ffi';

import 'package:ffi/ffi.dart';

import 'native.dart';

SeforimNative get _n => SeforimNative.instance;

/// The engine's plan of a user regex query (`/.../`, as search reads it).
final class RegexPlan {
  const RegexPlan(this.kind, this.pattern, this.words, this.reason);

  /// `invalid` ([reason] says why), `word` (one word), `words` (several words, each a
  /// word pattern) or `line` (spans spaces: match it with [LineRegex]).
  final String kind;

  /// The whole folded pattern (Rust regex syntax); an edge `^` / `$` reads `\A` / `\z`.
  final String pattern;

  /// Each word's pattern (Rust regex syntax); empty for `line` and `invalid`.
  final List<String> words;
  final String? reason;
}

/// The engine's plan of the user regex query [query].
RegexPlan regexPlan(String query) => using((a) {
      final (q, ql) = utf8Native(query, a);
      final j = jsonDecode(_n.takeString(_n.regexPlan(q, ql))) as Map<String, dynamic>;
      return RegexPlan(
          j['kind'] as String, j['pattern'] as String, (j['words'] as List).cast<String>(), j['reason'] as String?);
    });

/// A whole-term matcher of one word pattern of a [RegexPlan] (`words`): a term matches
/// only as a whole, case-insensitively, in linear time (the engine's regex, not a
/// backtracking `RegExp`). Native memory is released by a finalizer.
final class TermRegex implements Finalizable {
  TermRegex._(this._handle) {
    _n.termRegexFinalizer.attach(this, _handle);
  }

  final Pointer<Void> _handle;

  /// The matcher of [pattern]; throws [SeforimEngineException] when it does not compile.
  static TermRegex open(String pattern) => using((a) {
        final (p, pl) = utf8Native(pattern, a);
        return TermRegex._(_n.checkPtr(_n.termRegexOpen(p, pl)));
      });

  /// Whether the whole [term] matches.
  bool isMatch(String term) => using((a) {
        final (t, tl) = utf8Native(term, a);
        final r = _n.termRegexIsMatch(_handle, t, tl);
        if (r < 0) throw _n.error();
        return r == 1;
      });
}

/// The line matcher of a user regex query of kind `line` ([regexPlan]): its matches in
/// a line's text, markup included. Native memory is released by a finalizer.
final class LineRegex implements Finalizable {
  LineRegex._(this._handle) {
    _n.lineRegexFinalizer.attach(this, _handle);
  }

  final Pointer<Void> _handle;

  /// The matcher of [query], or null when it is not of kind `line` or cannot compile.
  static LineRegex? open(String query) => using((a) {
        final (q, ql) = utf8Native(query, a);
        final h = _n.lineRegexOpen(q, ql);
        return h == nullptr ? null : LineRegex._(h);
      });

  /// The matches in [text] as UTF-16 `(start, end)` ranges into it.
  List<(int, int)> find(String text) => using((a) {
        final (t, tl) = utf8Native(text, a);
        final j = jsonDecode(_n.takeString(_n.lineRegexFind(_handle, t, tl))) as List;
        return [for (final r in j) ((r as List)[0] as int, r[1] as int)];
      });
}
