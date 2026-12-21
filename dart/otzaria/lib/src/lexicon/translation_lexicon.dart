import 'dart:convert';
import 'dart:io';

import 'package:otzaria/src/lexicon/lexicon_text.dart';

/// Port of Otzaria's `TranslationLexicon` (otzaria_search_engine v5.0.0,
/// `rust/src/lexicons.rs`): Aramaic↔Hebrew single-word translations from the
/// app's `assets/dictionary.json`, both directions, for the Aramaic
/// translation option. The expansions become word alternatives (an OR group), exactly as
/// Otzaria injects them into `alternative_words`.
///
/// This is host-side on purpose: the dictionary is an Otzaria app asset, not
/// engine logic.
typedef _Maps = (Map<String, List<String>>, Map<String, List<String>>);

class TranslationLexicon {
  TranslationLexicon._(this._built) : _pending = null;

  /// Parsed on first lookup ([load]): only a search using the translation
  /// option pays for the build.
  TranslationLexicon._lazy(String Function() read) : _pending = read;

  /// Otzaria `MAX_TRANSLATION_EXPANSIONS`: per word, both directions together.
  static const maxExpansions = 16;

  final String Function()? _pending;
  _Maps? _built;
  _Maps get _maps => _built ??= _build(_pending!());
  Map<String, List<String>> get _forward => _maps.$1;
  Map<String, List<String>> get _reverse => _maps.$2;

  /// Loads `dictionary.json`: `{dictionaryName: [{headword: gloss}, ...]}`.
  /// Every dictionary is merged (Otzaria's regression: not only the first).
  /// The file is read and parsed on the first lookup; a missing file still
  /// fails here.
  static TranslationLexicon load(String path) {
    if (!File(path).existsSync()) throw FileSystemException('translation dictionary not found', path);
    return TranslationLexicon._lazy(() => File(path).readAsStringSync());
  }

  static TranslationLexicon parse(String json) => TranslationLexicon._(_build(json));

  static _Maps _build(String json) {
    final top = jsonDecode(json);
    if (top is! Map<String, dynamic>) {
      throw const FormatException('translation dictionary: expected a top-level {name: [entries]} object');
    }
    final forward = <String, List<String>>{}, reverse = <String, List<String>>{};
    // dictionaries and head words in Otzaria's (sorted) order, not the
    // file's: the caps and the reverse lists depend on it
    for (final name in sortedKeys(top)) {
      final list = top[name];
      if (list is! List) continue;
      for (final entry in list) {
        if (entry is! Map) continue;
        for (final headword in sortedKeys(entry)) {
          final gloss = entry[headword];
          if (gloss is! String) continue;
          final head = _normalize(headword.trim());
          if (head.isEmpty) continue;
          for (final word in _glossWords(gloss)) {
            _pushCapped(forward, head, word);
            _pushCapped(reverse, word, head);
          }
        }
      }
    }
    return (forward, reverse);
  }

  /// The word's translations in both directions (Aramaic→Hebrew, then
  /// Hebrew→Aramaic), dictionary order, without the word itself, up to [cap].
  List<String> expansions(String token, [int cap = maxExpansions]) {
    final key = _normalize(token.trim());
    final out = <String>[];
    for (final list in [_forward[key], _reverse[key]]) {
      if (list == null) continue;
      for (final w in list) {
        if (w != key && !out.contains(w)) {
          out.add(w);
          if (out.length >= cap) return out;
        }
      }
    }
    return out;
  }

  /// Head words loaded (for logs/tests).
  int get length => _forward.length;

  static void _pushCapped(Map<String, List<String>> map, String key, String value) {
    if (key == value) return;
    final list = map.putIfAbsent(key, () => []);
    if (list.length < maxExpansions && !list.contains(value)) list.add(value);
  }

  /// Otzaria `gloss_translation_words`: drop `{...}` and `(...)` blocks, split
  /// on `***` and `, ; . :`, keep single-word items only.
  static List<String> _glossWords(String gloss) {
    final cleaned = StringBuffer();
    var curly = 0, paren = 0;
    for (final c in gloss.runes.map(String.fromCharCode)) {
      switch (c) {
        case '{':
          curly++;
        case '}':
          if (curly > 0) curly--;
        case '(':
          paren++;
        case ')':
          if (paren > 0) paren--;
        default:
          if (curly == 0 && paren == 0) cleaned.write(c);
      }
    }
    final out = <String>[];
    for (final meaning in cleaned.toString().split('***')) {
      for (final piece in meaning.split(RegExp('[,;.:]'))) {
        final word = piece.trim();
        if (word.isEmpty || word.split(RegExp(r'\s+')).length != 1) continue;
        final n = _normalize(word);
        if (n.isNotEmpty && !out.contains(n)) out.add(n);
      }
    }
    return out;
  }

  /// Otzaria `normalize_for_index` (see [normalizeLexiconWord]).
  static String _normalize(String text) => normalizeLexiconWord(text);
}
