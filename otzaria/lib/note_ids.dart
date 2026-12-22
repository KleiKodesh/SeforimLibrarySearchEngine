/// Issue #13: schema 7 footnotes (`line_note`) are indexed as virtual "notes
/// books". One place for the id scheme (the C# host has `SeforimDbNoteIds`).
///
///   R = 2^52; every real line / book id must be below it.
///   virtual line id = R + (lineId << 16) + noteIndex   (lineId < 2^36, noteIndex 0..65535)
///   virtual book id = R + bookId
/// The largest virtual line id is 2^53 - 1: 64-bit, and still exact as a
/// JavaScript number (Number.MAX_SAFE_INTEGER).
library;

const int noteIdBase = 1 << 52;
const int noteIndexBits = 16;
const int maxNoteSourceLineId = (1 << 36) - 1;
const int maxNoteIndex = (1 << noteIndexBits) - 1;

/// Where a notes-book hit comes from: note [noteIndex] of line [sourceLineId].
typedef NoteSource = ({int sourceLineId, int noteIndex});

bool isVirtualId(int id) => id >= noteIdBase;

int noteLineId(int lineId, int noteIndex) {
  if (lineId < 0 || lineId > maxNoteSourceLineId) {
    throw StateError('line_note: line id $lineId does not fit the notes id range (must be < 2^36)');
  }
  if (noteIndex < 0 || noteIndex > maxNoteIndex) {
    throw StateError('line_note: noteIndex $noteIndex of line $lineId is outside 0..$maxNoteIndex');
  }
  return noteIdBase + (lineId << noteIndexBits) + noteIndex;
}

int notesBookId(int bookId) {
  if (bookId < 0 || bookId >= noteIdBase) {
    throw StateError('book id $bookId is in the reserved notes range (must be < 2^52)');
  }
  return noteIdBase + bookId;
}

/// The source of a virtual line id; null for a real one.
NoteSource? noteSourceOf(int lineId) {
  if (!isVirtualId(lineId)) return null;
  final v = lineId - noteIdBase;
  return (sourceLineId: v >> noteIndexBits, noteIndex: v & maxNoteIndex);
}

/// The source book of a virtual book id; null for a real one.
int? sourceBookOf(int bookId) => isVirtualId(bookId) ? bookId - noteIdBase : null;

/// The build's loud guard: throws, naming the id, when the database does not
/// fit the scheme (null = table/column absent).
void checkNoteIdLimits({int? maxLineId, int? maxBookId, int? maxNoteLineId, int? minNoteIndex, int? maxNoteIdx}) {
  if (maxLineId != null && maxLineId >= noteIdBase) {
    throw StateError('line id $maxLineId is in the reserved notes range (must be < 2^52)');
  }
  if (maxBookId != null && maxBookId >= noteIdBase) {
    throw StateError('book id $maxBookId is in the reserved notes range (must be < 2^52)');
  }
  if (maxNoteLineId != null && maxNoteLineId > maxNoteSourceLineId) {
    throw StateError('line_note: line id $maxNoteLineId does not fit the notes id range (must be < 2^36)');
  }
  if (minNoteIndex != null && minNoteIndex < 0) {
    throw StateError('line_note: noteIndex $minNoteIndex is outside 0..$maxNoteIndex');
  }
  if (maxNoteIdx != null && maxNoteIdx > maxNoteIndex) {
    throw StateError('line_note: noteIndex $maxNoteIdx is outside 0..$maxNoteIndex');
  }
}

// A footnote body element (`<i class="... footnote ...">`), and a `<sup>` element.
final _footnoteBody =
    RegExp(r'<i\b[^>]*\bclass\s*=\s*"[^"]*\bfootnote\b[^"]*"[^>]*>.*?</i>', caseSensitive: false, dotAll: true);
final _supElement = RegExp(r'<sup\b[^>]*>.*?</sup>', caseSensitive: false, dotAll: true);

/// True when [line] already holds a footnote body of its own outside any
/// `<sup>` (a line stored with its notes inline): Otzaria 7.6.2 then puts no
/// `line_note` body back into it (its `rehydrate_inline_notes` leaves such a
/// line alone), so its notes are not added as parts either.
bool lineHoldsFootnoteBody(String line) {
  if (!line.contains('<i') && !line.contains('<I')) return false;
  final bodies = _footnoteBody.allMatches(line).toList();
  if (bodies.isEmpty) return false;
  final sups = _supElement.allMatches(line).toList();
  return bodies.any((b) => !sups.any((s) => s.start <= b.start && b.start < s.end));
}

/// The parts a line carries in an index built with lines of parts
/// (IndexOptions.textParts): its footnote bodies ([notes], in `noteIndex`
/// order), or null when it has none or already holds a body inline
/// ([lineHoldsFootnoteBody]). The index builder and every reader of such an
/// index use this one rule, so the text they give back is the text indexed.
List<String>? lineNoteParts(String line, List<String>? notes) =>
    notes == null || notes.isEmpty || lineHoldsFootnoteBody(line) ? null : notes;
