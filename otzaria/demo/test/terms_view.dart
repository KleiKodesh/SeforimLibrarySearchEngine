// Test helpers: a request's `terms` (appendix H) read back as the query
// string and per-word overrides the demo used to send, so the expectations
// stay readable.

/// The positive (or, with [negative], the negative) words of [json]'s terms.
List<Map<String, Object?>> termsOf(Map<String, Object?> json, {bool negative = false}) => [
      for (final t in (json['terms'] as List? ?? const []).cast<Map<String, Object?>>())
        if ((t['exclude'] == true) == negative) t
    ];

/// The words as FtsLib-style syntax: `~N` for a fuzzy word, a phrase's run in quotes.
String termsQuery(Map<String, Object?> json, {bool negative = false}) {
  final ts = termsOf(json, negative: negative);
  final out = <String>[];
  for (var i = 0; i < ts.length; i++) {
    final t = ts[i], p = t['phrase'];
    final open = p != null && (i == 0 || ts[i - 1]['phrase'] != p);
    final close = p != null && (i == ts.length - 1 || ts[i + 1]['phrase'] != p);
    final fuzzy = t['fuzzy_distance'];
    out.add('${open ? '"' : ''}${t['wildcard'] ?? t['text']}${fuzzy != null ? '~$fuzzy' : ''}${close ? '"' : ''}');
  }
  return out.join(' ');
}

/// Each word's overrides (the term without its text, phrase, fuzzy distance
/// and exclude flag; plain-text alternatives as strings), by word index,
/// only the words that have any.
Map<String, Object?> termsWords(Map<String, Object?> json, {bool negative = false}) {
  final ts = termsOf(json, negative: negative);
  final out = <String, Object?>{};
  for (var i = 0; i < ts.length; i++) {
    final m = {...ts[i]}..remove('text')..remove('phrase')..remove('fuzzy_distance')..remove('exclude');
    if (m['alternatives'] case final List alts) {
      m['alternatives'] = [for (final a in alts) a is Map && a.length == 1 ? a['text'] : a];
    }
    if (m.isNotEmpty) out['$i'] = m;
  }
  return out;
}
