// Test support: a data source that records what a search reads.
import 'dart:async';

import 'package:otzaria_search/seforim_db.dart';

/// A data source that records which lines the search read.
class RecordingSource implements SeforimDataSource {
  RecordingSource(this.inner);
  final SeforimDataSource inner;
  final texts = <int>{}, refs = <int>{}, locations = <int>{};
  var textReads = 0, largestRead = 0;

  /// Every read made while searching (texts, references, places, sections).
  var reads = 0;

  /// Called before a read of line texts, with how many it reads.
  void Function(int lines)? onTexts;

  /// A read of line texts waits for this one.
  Future<void>? hold;
  @override
  FutureOr<Map<int, String>> lineTexts(Iterable<int> ids) {
    reads++;
    textReads++;
    onTexts?.call(ids.length);
    if (ids.length > largestRead) largestRead = ids.length;
    texts.addAll(ids);
    if (hold case final hold?) return hold.then((_) => inner.lineTexts(ids));
    return inner.lineTexts(ids);
  }

  @override
  FutureOr<Map<int, SnippetText>> snippetTexts(Iterable<int> lineIds, Iterable<int> shortLineIds) {
    reads++;
    return inner.snippetTexts(lineIds, shortLineIds);
  }

  @override
  FutureOr<Map<int, LineLocation>> lineLocations(Iterable<int> ids) {
    reads++;
    locations.addAll(ids);
    return inner.lineLocations(ids);
  }

  @override
  FutureOr<Map<int, String>> heRefs(Iterable<int> ids) {
    reads++;
    refs.addAll(ids);
    return inner.heRefs(ids);
  }

  @override
  FutureOr<Map<int, String>> bookTitles() => inner.bookTitles();
  @override
  FutureOr<Map<int, int>> sectionsOf(Iterable<int> ids) {
    reads++;
    return inner.sectionsOf(ids);
  }

  @override
  List<int> catalogBookOrder() => inner.catalogBookOrder();
  @override
  int bookLineCount(int bookId) => inner.bookLineCount(bookId);
  @override
  Map<int, int> bookLineCounts() => inner.bookLineCounts();
  @override
  Iterable<DbLine> bookLines(int bookId) => inner.bookLines(bookId);
  @override
  bool get hasNotes => inner.hasNotes;
  @override
  void checkNoteIds() => inner.checkNoteIds();
  @override
  String fingerprint() => inner.fingerprint();
  @override
  Map<int, int>? bookContentHashes() => inner.bookContentHashes();
  @override
  void close() => inner.close();
}
