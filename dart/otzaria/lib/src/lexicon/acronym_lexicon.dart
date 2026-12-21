import 'dart:convert';
import 'dart:io';

import 'lexicon_text.dart' show normalizeLexiconWord;

import 'package:otzaria/src/query/otzaria_query.dart' show splitQueryWords;

/// Port of Otzaria's `AcronymLexicon` (otzaria_search_engine v5.0.0,
/// `rust/src/lexicons.rs`) over the app's `assets/Acronyms.json`
/// (`{acronym: [expansion phrases], ...}`), for the acronyms option.
/// Keys are kept quote-free; single-word expansions are skipped.
///
/// Host-side on purpose: the dictionary is an Otzaria app asset. The engine
/// only gets the result, as `SearchRequest.phraseAlternatives`.
/// Acronym → expansions (word lists), expansion words → acronyms.
typedef _Maps = (Map<String, List<List<String>>>, Map<String, List<String>>);

class AcronymLexicon {
  AcronymLexicon._(this._built) : _pending = null;

  /// Parsed on first lookup ([load]): the file is ~2 MB and its build costs
  /// several hundred ms, paid only by a search that uses the acronyms option.
  AcronymLexicon._lazy(String Function() read) : _pending = read;

  final String Function()? _pending;
  _Maps? _built;
  _Maps get _maps => _built ??= _build(_pending!());

  /// Otzaria `MAX_ACRONYM_EXPANSIONS`.
  static const maxExpansions = 16;

  Map<String, List<List<String>>> get _forward => _maps.$1;
  Map<String, List<String>> get _reverse => _maps.$2;

  /// The file is read and parsed on the lexicon's first lookup, not here.
  /// A missing file still fails here, at startup.
  static AcronymLexicon load(String path) {
    if (!File(path).existsSync()) throw FileSystemException('acronyms dictionary not found', path);
    return AcronymLexicon._lazy(() => File(path).readAsStringSync());
  }

  static AcronymLexicon parse(String json) {
    return AcronymLexicon._(_build(json));
  }

  static _Maps _build(String json) {
    final top = jsonDecode(json);
    if (top is! Map<String, dynamic>) {
      throw const FormatException('acronyms dictionary: expected a top-level {acronym: [expansions]} object');
    }
    final forward = <String, List<List<String>>>{}, reverse = <String, List<String>>{};
    // keys in Otzaria's (sorted) order, not the file's: the caps and the
    // reverse lists depend on it
    for (final acronym in _sortedKeys(top)) {
      final expansions = top[acronym];
      final key = _stripQuotes(_normalize(acronym));
      if (key.isEmpty || expansions is! List) continue;
      for (final e in expansions) {
        if (e is! String) continue;
        final words = splitQueryWords(_normalize(e));
        if (words.length < 2) continue; // a one-word expansion adds nothing
        final list = forward.putIfAbsent(key, () => []);
        if (list.length < maxExpansions && !list.any((w) => _same(w, words))) list.add(words);
        final joined = words.join(' ');
        if (joined != key) {
          final r = reverse.putIfAbsent(joined, () => []);
          if (r.length < maxExpansions && !r.contains(key)) r.add(key);
        }
      }
    }
    return (forward, reverse);
  }

  /// Acronym → its expansions, each a word list, up to [cap].
  List<List<String>> expand(String token, [int cap = maxExpansions]) =>
      (_forward[_stripQuotes(token)] ?? const []).take(cap).toList();

  /// Expansion words → the (quote-free) acronyms they open, up to [cap].
  List<String> acronymsFor(List<String> words, [int cap = maxExpansions]) =>
      words.length < 2 ? const [] : (_reverse[words.join(' ')] ?? const []).take(cap).toList();

  int get length => _forward.length;

  /// Otzaria `acronym_alternatives`: only when the WHOLE query is one
  /// semantic unit. A lone acronym → its expansions; a query that is a known
  /// expansion → its acronyms (one-word phrases).
  List<List<String>> alternativesFor(List<String> queryWords) {
    final words = [for (final w in queryWords) _normalize(w)];
    return [
      if (words.length == 1) ...expand(words.first),
      for (final a in acronymsFor(words)) [a],
    ];
  }

  static bool _same(List<String> a, List<String> b) =>
      a.length == b.length && Iterable.generate(a.length).every((i) => a[i] == b[i]);

  /// Otzaria `strip_quote_chars`: ASCII and Hebrew geresh / gershayim (the
  /// Hebrew ones are already folded to ASCII by [normalizeLexiconWord]).
  static String _stripQuotes(String s) => s.replaceAll(RegExp('["\']'), '');

  /// `sortedKeys` (code point order, Otzaria's BTreeMap) without its
  /// per-compare rune lists: UTF-16 order is code point order except a
  /// surrogate against U+E000..U+FFFF, which is fixed up here.
  static List<String> _sortedKeys(Map<String, dynamic> map) => map.keys.toList()..sort(_byCodePoint);

  static int _byCodePoint(String a, String b) {
    final n = a.length < b.length ? a.length : b.length;
    for (var i = 0; i < n; i++) {
      final x = a.codeUnitAt(i), y = b.codeUnitAt(i);
      if (x == y) continue;
      final xs = x >= 0xD800 && x <= 0xDFFF, ys = y >= 0xD800 && y <= 0xDFFF;
      if (xs != ys && (xs ? y : x) >= 0xE000) return xs ? 1 : -1;
      return x - y;
    }
    return a.length - b.length;
  }

  /// Otzaria `normalize_for_index` (see [normalizeLexiconWord]).
  static String _normalize(String text) => normalizeLexiconWord(text);
}
