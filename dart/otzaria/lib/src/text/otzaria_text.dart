import 'dart:convert';
// Otzaria's text and query helpers (otzaria_search_engine 7.2.0, ported into the
// engine byte for byte): the same names and shapes as the old package's API, so an
// app switches by changing its import. Otzaria's display highlight patterns are not
// here: highlight from the engine's own marks (snippet marks / locate offsets, UTF-16),
// as KitveiHakodesh does.
import 'dart:typed_data';

import 'package:seforim_search/seforim_search.dart' as se;

import '../engine/errors.dart';
import '../engine/index.dart' show rawRow;

dynamic _text(Map<String, Object?> request) => guard(() => se.Engine.call(request));

/// Otzaria's `sanitizeQuery`: the query normalised exactly as the engine reads it.
String sanitizeQuery(String query) => _text({'op': 'sanitize_query', 'query': query}) as String;

// Splitting a typed query into words is frontend syntax: the app splits its own
// query (no splitQueryWords / queryWordSpans here).

/// Otzaria's `UserRegexKind`.
enum UserRegexKind { invalid, singleWord, wordSequence, crossSpace }

/// Otzaria's `UserRegexPlan` of a user regex pattern (bare, no slashes: they are app syntax).
final class UserRegexPlan {
  const UserRegexPlan(this.kind, this.pattern, this.words, this.reason);
  final UserRegexKind kind;

  /// The whole folded pattern; an edge `^` / `$` reads `\A` / `\z`.
  final String pattern;
  final List<String> words;
  final String? reason;
}

/// Otzaria's `parseUserRegex` on the bare pattern (no slashes: `/.../` is the
/// app's syntax, the app strips it).
UserRegexPlan parseUserRegex(String pattern) {
  final j = _text({'op': 'user_regex_plan', 'pattern': pattern}) as Map<String, dynamic>;
  final kind = switch (j['kind'] as String) {
    'single_word' => UserRegexKind.singleWord,
    'word_sequence' => UserRegexKind.wordSequence,
    'cross_space' => UserRegexKind.crossSpace,
    _ => UserRegexKind.invalid,
  };
  return UserRegexPlan(kind, j['pattern'] as String, (j['words'] as List).cast<String>(), j['reason'] as String?);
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

/// A prepared native user-regex display matcher (Otzaria's `UserRegexMatcher`).
/// Freed with the object (a native finalizer).
final class HighlightMatcher {
  HighlightMatcher._(this._o);

  final se.EngineObject _o;

  /// The matches in displayed text (markup included), UTF-16 offsets.
  List<HighlightMatch> findMatches(String data) => [
        for (final m in guard(() => _o.call({'op': 'find', 'text': data})) as List)
          HighlightMatch(m[0] as int, m[1] as int, [for (final r in m[2] as List) HighlightRange(r[0] as int, r[1] as int)])
      ];
}

/// Otzaria's `prepareUserRegexMatcher`: the book-view matcher of a user regex
/// (the bare pattern, no slashes), null when it is invalid.
HighlightMatcher? prepareUserRegexMatcher(String pattern) {
  final h = (_text({
    'op': 'matcher_open',
    'request': {'kind': 'user_regex', 'pattern': pattern}
  }) as Map)['handle'] as int;
  return h == 0 ? null : HighlightMatcher._(se.EngineObject(h));
}

/// One `line_note` row for [libraryBookTextFingerprint].
typedef BookNoteRow = ({int lineIndex, int charPos, bool hasMarker, String body});

/// Otzaria's `textHash` of a library book (`libraryBookContentFingerprint` after the
/// read), byte-identical to otzaria_search_engine 7.2.0: [rows] are the stored rows in
/// `lineIndex, id` order as read (zstd frames decoded, a TEXT value's own bytes, NULL
/// empty), [notes] its `line_note` rows in `lineIndex, noteIndex` order. Null when the
/// book has no text. The DB reading is the host's (`SeforimSqlDb.bookContentFingerprint`).
int? libraryBookTextFingerprint(List<Uint8List> rows, List<BookNoteRow> notes) {
  // The reply `{"fingerprint": u64 | null}` is read here once, as its bytes: a u64
  // above 2^63 is no Dart JSON int (it would decode as a lossy double).
  final reply = ascii.decode(guard(() => se.Engine.callBinary({
        'op': 'book_content_fingerprint',
        'rows': [for (final r in rows) rawRow(r)],
        'notes': [for (final n in notes) [n.lineIndex, n.charPos, n.hasMarker, n.body]],
      })));
  final m = RegExp(r'"fingerprint"\s*:\s*(\d+|null)').firstMatch(reply);
  final v = m?.group(1);
  if (v == null || v == 'null') return null;
  return BigInt.parse(v).toSigned(64).toInt();
}

