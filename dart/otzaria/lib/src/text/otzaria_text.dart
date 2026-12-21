// Otzaria's text and query helpers (otzaria_search_engine 7.2.0, ported into the
// engine byte for byte): the same names and shapes as the old package's API, so an
// app switches by changing its import. Otzaria's display highlight patterns are not
// here: highlight from the engine's own marks (snippet marks / locate offsets, UTF-16),
// as KitveiHakodesh does.
import 'dart:convert';
import 'dart:ffi';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

import 'package:seforim_search/src/native.dart';

SeforimNative get _n => SeforimNative.instance;

dynamic _text(Map<String, Object?> request) => using((a) {
      final (r, rl) = utf8Native(jsonEncode(request), a);
      return jsonDecode(_n.takeString(_n.textHelper(r, rl)));
    });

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
final class HighlightMatcher implements Finalizable {
  HighlightMatcher._(this._handle) {
    _n.matcherFinalizer.attach(this, _handle);
  }

  final Pointer<Void> _handle;

  /// The matches in displayed text (markup included), UTF-16 offsets.
  List<HighlightMatch> findMatches(String data) => using((a) {
        final (d, dl) = utf8Native(data, a);
        final j = jsonDecode(_n.takeString(_n.matcherFind(_handle, d, dl, 0, nullptr, 0))) as List;
        return [
          for (final m in j)
            HighlightMatch(m[0] as int, m[1] as int,
                [for (final r in m[2] as List) HighlightRange(r[0] as int, r[1] as int)])
        ];
      });
}

(Pointer<Void>, Map<String, dynamic>?) _open(Map<String, Object?> request) => using((a) {
      final (r, rl) = utf8Native(jsonEncode(request), a);
      final info = a<Pointer<Utf8>>();
      info.value = nullptr;
      final h = _n.matcherOpen(r, rl, info);
      if (info.value == nullptr) throw _n.error();
      final j = jsonDecode(_n.takeString(info.value)) as Map<String, dynamic>?;
      return (h, j);
    });

/// Otzaria's `prepareUserRegexMatcher`: the book-view matcher of a user regex
/// (the bare pattern, no slashes), null when it is invalid.
HighlightMatcher? prepareUserRegexMatcher(String pattern) {
  final (h, j) = _open({'kind': 'user_regex', 'pattern': pattern});
  if (j == null || h == nullptr) return null;
  return HighlightMatcher._(h);
}

/// One `line_note` row for [libraryBookTextFingerprint].
typedef BookNoteRow = ({int lineIndex, int charPos, bool hasMarker, String body});

/// Otzaria's `textHash` of a library book (`libraryBookContentFingerprint` after the
/// read), byte-identical to otzaria_search_engine 7.2.0: [rows] are the stored rows in
/// `lineIndex, id` order as read (zstd frames decoded, a TEXT value's own bytes, NULL
/// empty), [notes] its `line_note` rows in `lineIndex, noteIndex` order. Null when the
/// book has no text. The DB reading is the host's (`SeforimSqlDb.bookContentFingerprint`).
int? libraryBookTextFingerprint(List<Uint8List> rows, List<BookNoteRow> notes) => using((a) {
      var total = 0;
      for (final r in rows) {
        total += r.length;
      }
      final data = a<Uint8>(total == 0 ? 1 : total);
      final lens = a<Uint64>(rows.isEmpty ? 1 : rows.length);
      var at = 0;
      for (var i = 0; i < rows.length; i++) {
        data.asTypedList(total == 0 ? 1 : total).setAll(at, rows[i]);
        lens[i] = rows[i].length;
        at += rows[i].length;
      }
      final (nj, njl) = utf8Native(
          notes.isEmpty ? '' : jsonEncode([for (final n in notes) [n.lineIndex, n.charPos, n.hasMarker, n.body]]), a);
      final out = a<Uint64>();
      final status = _n.bookContentFingerprint(data, lens, rows.length, nj, njl, out);
      if (status < 0) throw _n.error();
      return status == 0 ? null : out.value;
    });
