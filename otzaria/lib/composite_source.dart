// Several seforim.db-shaped databases read as ONE library (roadmap gap G5): Otzaria's
// main seforim.db, its attached databases and its user-books database (user_books.db,
// same schema). Each database is a part with a stable slot the host chooses; its
// line / book / section ids are shifted into the slot's id range, so one index holds
// the books of every part, and every read goes to the part an id belongs to.
import 'dart:async';

import 'data_source.dart';
import 'note_ids.dart';
import 'note_layout.dart' show LineNote;
import 'seforim_sql_db.dart' show SeforimSqlDb;

/// Bits of a part's own (local) line / book / section id: each must be below 2^30.
const int compositeLocalBits = 30;

/// Slots are 0..63: the largest composite line id, (64 << 30) - 1, stays below 2^36,
/// so a part's footnotes still fit the notes id scheme (note_ids.dart).
const int compositeMaxSlot = 63;

const int _localMask = (1 << compositeLocalBits) - 1;

int _shift(int slot, int local, String what) {
  if (slot < 0 || slot > compositeMaxSlot) throw RangeError.range(slot, 0, compositeMaxSlot, 'slot');
  if (local < 0 || local > _localMask) {
    throw StateError('composite source: $what id $local of the database in slot $slot does not fit '
        'the composite id range (must be < 2^$compositeLocalBits)');
  }
  return (slot << compositeLocalBits) + local;
}

/// The composite id of line [localId] of the part in [slot]: `(slot << 30) + localId`;
/// a notes line (note_ids.dart) re-encoded around its composite source line. Throws,
/// naming the slot and id, when the local id does not fit (2^30 and over).
int compositeLineId(int slot, int localId) {
  final note = noteSourceOf(localId);
  return note == null
      ? _shift(slot, localId, 'line')
      : noteLineId(_shift(slot, note.sourceLineId, 'line'), note.noteIndex);
}

/// The composite id of book [localId] of the part in [slot] (a notes book: around its
/// composite source book).
int compositeBookId(int slot, int localId) {
  final book = sourceBookOf(localId);
  return book == null ? _shift(slot, localId, 'book') : notesBookId(_shift(slot, book, 'book'));
}

/// The composite id of section (TOC entry) [localId] of the part in [slot]; 0 (no
/// section) stays 0.
int compositeSectionId(int slot, int localId) => localId == 0 ? 0 : _shift(slot, localId, 'section');

/// The slot and the part's own id of a composite line id.
({int slot, int localId}) splitCompositeLineId(int id) {
  final note = noteSourceOf(id);
  if (note == null) return (slot: id >> compositeLocalBits, localId: id & _localMask);
  final s = note.sourceLineId;
  return (slot: s >> compositeLocalBits, localId: noteLineId(s & _localMask, note.noteIndex));
}

/// The slot and the part's own id of a composite book id.
({int slot, int localId}) splitCompositeBookId(int id) {
  final book = sourceBookOf(id);
  if (book == null) return (slot: id >> compositeLocalBits, localId: id & _localMask);
  return (slot: book >> compositeLocalBits, localId: notesBookId(book & _localMask));
}

/// One database of a [CompositeSeforimDataSource]. [slot] (0..[compositeMaxSlot]) is
/// the host's STABLE number for this database: the index stores ids that carry it, so a
/// database keeps its slot across runs (adding or removing another database never
/// renumbers it; a slot freed by a removed database is given to another only after an
/// index build or update without it). Slot 0 keeps the database's own ids (the main
/// seforim.db: an index built from it alone stays valid).
class CompositePart {
  const CompositePart(this.slot, this.source);
  final int slot;
  final SeforimDataSource source;
}

/// A part of [CompositeSeforimDataSource.opener]: its slot and how to open its source on
/// the build isolate (sendable, as [SeforimDataSourceOpener]).
typedef CompositePartOpener = ({int slot, SeforimDataSourceOpener open});

/// Several databases as one [SeforimDataSource] (roadmap G5): Otzaria's seforim.db,
/// its attached databases and user_books.db (each a [SeforimDb] / [SeforimSqlDb] over
/// the host's connection, or any source). Ids are composite ([compositeLineId],
/// [compositeBookId], [compositeSectionId]): each read is split by slot, sent to that
/// part with its own ids, and its answer mapped back. The catalog order is the parts'
/// orders one after the other, in the order given (the host's: main library first, then
/// attached databases by priority, then user books). An id of a slot no part holds is
/// absent from every answer (a book: 0 lines).
///
/// A part's id that does not fit its slot's range (2^30 and over) throws a
/// [StateError] naming the slot and id when it is read (an index build reads every
/// one). Single-isolate use, as its parts.
class CompositeSeforimDataSource implements SeforimDataSource, LineNotesSource, TocPathSource {
  /// [parts]: at least one, slots distinct. [closeParts]: [close] closes them.
  CompositeSeforimDataSource(List<CompositePart> parts, {this.closeParts = true}) : parts = List.unmodifiable(parts) {
    if (parts.isEmpty) throw ArgumentError.value(parts, 'parts', 'at least one part');
    for (final p in parts) {
      if (p.slot < 0 || p.slot > compositeMaxSlot) throw RangeError.range(p.slot, 0, compositeMaxSlot, 'slot');
      if (_bySlot.containsKey(p.slot)) throw ArgumentError.value(p.slot, 'slot', 'two parts share this slot');
      _bySlot[p.slot] = p.source;
    }
  }

  /// A [SeforimDataSourceOpener] of the composite over [parts] (each opened on the
  /// calling isolate; a part that fails to open closes the ones opened before it).
  static SeforimDataSourceOpener opener(List<CompositePartOpener> parts) {
    final list = List<CompositePartOpener>.of(parts);
    return () {
      final opened = <CompositePart>[];
      try {
        for (final p in list) {
          opened.add(CompositePart(p.slot, p.open()));
        }
        return CompositeSeforimDataSource(opened);
      } catch (_) {
        for (final p in opened) {
          p.source.close();
        }
        rethrow;
      }
    };
  }

  final List<CompositePart> parts;
  final bool closeParts;
  final Map<int, SeforimDataSource> _bySlot = {};
  bool _closed = false;

  /// The part's source in [slot], or null.
  SeforimDataSource? partAt(int slot) => _bySlot[slot];

  /// [ids] by the slot of a part that holds them, each as the part's own id
  /// ([split]); ids of no part dropped.
  Map<int, List<int>> _bySlotIds(Iterable<int> ids, ({int slot, int localId}) Function(int) split) {
    final out = <int, List<int>>{};
    for (final id in ids) {
      final s = split(id);
      if (_bySlot.containsKey(s.slot)) (out[s.slot] ??= []).add(s.localId);
    }
    return out;
  }

  /// Each part's answer (sync or a Future), merged by [merge] in part order once all
  /// are in: synchronous when every part answered synchronously.
  static FutureOr<R> _join<T, R>(List<(int, FutureOr<T>)> answers, R Function(List<(int, T)>) merge) {
    if (answers.every((a) => a.$2 is! Future)) return merge([for (final a in answers) (a.$1, a.$2 as T)]);
    return Future.wait([for (final a in answers) Future.value(a.$2)])
        .then((all) => merge([for (var i = 0; i < answers.length; i++) (answers[i].$1, all[i])]));
  }

  /// A per-line read: [ids] split by slot, each part's map re-keyed to composite line ids.
  FutureOr<Map<int, V>> _lineMap<V>(Iterable<int> ids, FutureOr<Map<int, V>> Function(SeforimDataSource, List<int>) read,
      [V Function(int slot, V value)? value]) {
    final grouped = _bySlotIds(ids, splitCompositeLineId);
    return _join<Map<int, V>, Map<int, V>>(
        [for (final e in grouped.entries) (e.key, read(_bySlot[e.key]!, e.value))],
        (all) => {
              for (final (slot, m) in all)
                for (final e in m.entries) compositeLineId(slot, e.key): value == null ? e.value : value(slot, e.value),
            });
  }

  @override
  FutureOr<Map<int, String>> lineTexts(Iterable<int> ids) => _lineMap(ids, (s, local) => s.lineTexts(local));

  /// Each part's [LineNotesSource.lineNoteRows]; a part that holds notes but
  /// cannot read them per line throws (its lines' texts would not be the
  /// texts indexed).
  @override
  FutureOr<Map<int, List<LineNote>>> lineNoteRows(Iterable<int> lineIds) => _lineMap(lineIds, (s, local) {
        if (s case final LineNotesSource n) return n.lineNoteRows(local);
        if (s.hasNotes) throw StateError('composite source: a part holds footnotes but does not read them per line (LineNotesSource)');
        return const <int, List<LineNote>>{};
      });

  @override
  FutureOr<Map<int, SnippetText>> snippetTexts(Iterable<int> lineIds, Iterable<int> shortLineIds) {
    final lines = _bySlotIds(lineIds, splitCompositeLineId);
    final short = _bySlotIds(shortLineIds, splitCompositeLineId);
    return _join<Map<int, SnippetText>, Map<int, SnippetText>>([
      for (final slot in {...lines.keys, ...short.keys})
        (slot, _bySlot[slot]!.snippetTexts(lines[slot] ?? const [], short[slot] ?? const [])),
    ], (all) => {
          for (final (slot, m) in all)
            for (final e in m.entries)
              compositeLineId(slot, e.key):
                  SnippetText(compositeLineId(slot, e.value.lineId), e.value.text, e.value.before, e.value.after),
        });
  }

  @override
  FutureOr<Map<int, LineLocation>> lineLocations(Iterable<int> ids) => _lineMap(ids, (s, local) => s.lineLocations(local),
      (slot, l) => (bookId: compositeBookId(slot, l.bookId), lineIndex: l.lineIndex));

  @override
  FutureOr<Map<int, String>> heRefs(Iterable<int> ids) => _lineMap(ids, (s, local) => s.heRefs(local));

  /// Each part's [TocPathSource.tocPaths] (a part that reads none: none).
  @override
  FutureOr<Map<int, String>> tocPaths(Iterable<int> ids) =>
      _lineMap(ids, (s, local) => s is TocPathSource ? (s as TocPathSource).tocPaths(local) : const <int, String>{});

  @override
  FutureOr<Map<int, int>> sectionsOf(Iterable<int> ids) =>
      _lineMap(ids, (s, local) => s.sectionsOf(local), (slot, section) => compositeSectionId(slot, section));

  @override
  FutureOr<Map<int, String>> bookTitles() => _join<Map<int, String>, Map<int, String>>(
      [for (final p in parts) (p.slot, p.source.bookTitles())],
      (all) => {
            for (final (slot, m) in all)
              for (final e in m.entries) compositeBookId(slot, e.key): e.value,
          });

  @override
  List<int> catalogBookOrder() => [
        for (final p in parts)
          for (final b in p.source.catalogBookOrder()) compositeBookId(p.slot, b),
      ];

  @override
  int bookLineCount(int bookId) {
    final s = splitCompositeBookId(bookId);
    return _bySlot[s.slot]?.bookLineCount(s.localId) ?? 0;
  }

  @override
  Map<int, int> bookLineCounts() => {
        for (final p in parts)
          for (final e in p.source.bookLineCounts().entries) compositeBookId(p.slot, e.key): e.value,
      };

  @override
  Iterable<DbLine> bookLines(int bookId) sync* {
    final s = splitCompositeBookId(bookId);
    final source = _bySlot[s.slot];
    if (source == null) return;
    for (final l in source.bookLines(s.localId)) {
      yield DbLine(compositeLineId(s.slot, l.id), compositeBookId(s.slot, l.bookId), l.lineIndex,
          compositeSectionId(s.slot, l.tocEntryId), l.text);
    }
  }

  @override
  bool get hasNotes => parts.any((p) => p.source.hasNotes);

  @override
  void checkNoteIds() {
    for (final p in parts) {
      p.source.checkNoteIds();
    }
  }

  /// Every part's stamp with its slot: any part changing changes it.
  @override
  String fingerprint() => 'composite:${[for (final p in parts) '${p.slot}=${p.source.fingerprint()}'].join(';')}';

  /// Every part's hashes, or null when one part has none (the whole is then rebuilt).
  @override
  Map<int, int>? bookContentHashes() {
    final out = <int, int>{};
    for (final p in parts) {
      final h = p.source.bookContentHashes();
      if (h == null) return null;
      for (final e in h.entries) {
        out[compositeBookId(p.slot, e.key)] = e.value;
      }
    }
    return out;
  }

  /// [SeforimSqlDb.leanScan] on each part that is one (an index build's full scan).
  void leanScan(bool on) {
    for (final p in parts) {
      final s = p.source;
      if (s is SeforimSqlDb) s.leanScan(on);
    }
  }

  /// The composite ids of lines a part ([SeforimSqlDb]) could not decode on a search
  /// read ([SeforimSqlDb.unreadableLineIds]).
  Set<int> get unreadableLineIds => {
        for (final p in parts)
          if (p.source case final SeforimSqlDb db)
            for (final id in db.unreadableLineIds) compositeLineId(p.slot, id),
      };

  /// [SeforimSqlDb.lenientBookLines] on each part that is one.
  set lenientBookLines(bool on) {
    for (final p in parts) {
      final s = p.source;
      if (s is SeforimSqlDb) s.lenientBookLines = on;
    }
  }

  /// [SeforimSqlDb.oneDatabase] on each part that is one.
  void oneDatabase(bool on, [void Function()? checkCancelled]) {
    for (final p in parts) {
      final s = p.source;
      if (s is SeforimSqlDb) s.oneDatabase(on, checkCancelled);
    }
  }

  /// [SeforimSqlDb.clearUnreadable] on each part that is one.
  void clearUnreadable() {
    for (final p in parts) {
      final s = p.source;
      if (s is SeforimSqlDb) s.clearUnreadable();
    }
  }

  /// Closes the parts when [closeParts]; idempotent.
  @override
  void close() {
    if (_closed) return;
    _closed = true;
    if (!closeParts) return;
    Object? first;
    StackTrace? firstStack;
    for (final p in parts) {
      try {
        p.source.close();
      } catch (e, st) {
        first ??= e;
        firstStack ??= st;
      }
    }
    if (first != null) Error.throwWithStackTrace(first, firstStack!);
  }
}
