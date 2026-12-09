import 'models.dart';

/// The scope key rule of a line index writer (same-section search): the
/// engine stores the key the host gives and computes none (C ABI 44), so the
/// rule lives here. It is Otzaria's section rule: a new scope at each heading
/// line (text starting with `<h`), a footnote line takes its anchor line's
/// scope, the key is the id of the line that opens the scope. The shared
/// cases `testdata/scope_keys.json` keep every host's port identical.
///
/// One instance per writer, fed every added line in feed order. The two
/// lookups read the index as of the writer's LAST COMMIT
/// (`se_writer_scope_of`, `se_writer_scope_before`) and return null when the
/// index holds no such line.
final class ScopeKeyRule {
  ScopeKeyRule({required this.committedScopeOf, required this.committedScopeBefore});

  /// The committed scope key of the line with this id.
  final int? Function(int id) committedScopeOf;

  /// The committed scope key of the group's line with the greatest sort value
  /// below `sort`.
  final int? Function(int group, int sort) committedScopeBefore;

  // the last line that sets the running scope: (group, key)
  (int, int)? _last;
  // id -> key of the lines fed in the current group, and in the one before it
  // (a notes group follows its book)
  Map<int, int> _current = {};
  Map<int, int> _previous = {};
  bool _started = false;
  final Set<int> _deleted = {};

  /// The scope key of the next fed line. [anchor]: the line whose scope this
  /// line takes (a footnote's line). [given]: the caller's own key, taken as
  /// is and recorded exactly as a computed one.
  int next(int id, int group, int sort, String text, {int? anchor, int? given}) {
    final last = _last;
    final newGroup = last == null || last.$1 != group;
    final beforePrevious = _previous;
    if (newGroup) {
      _previous = _current;
      _current = {};
    }
    final int key;
    if (given != null) {
      key = given;
    } else if (anchor != null) {
      key = _current[anchor] ?? _previous[anchor] ?? committedScopeOf(anchor) ?? id;
    } else if (text.startsWith('<h')) {
      key = id;
    } else if (last != null && last.$1 == group) {
      key = last.$2;
    } else if (!_started && !_deleted.contains(group)) {
      // the first line of this writer continues a group fed before it
      key = committedScopeBefore(group, sort) ?? id;
    } else {
      key = id;
    }
    _journal?.add(_Undo(last, _started, newGroup ? beforePrevious : null, id, _current[id]));
    _started = true;
    _current[id] = key;
    if (anchor == null) {
      _last = (group, key);
    } else if (newGroup) {
      _last = (group, id);
    }
    return key;
  }

  // The lines fed since [begin], for [undoFrom] (null: not recording).
  List<_Undo>? _journal;

  /// Starts recording the fed lines, so that lines the engine then refuses
  /// can be taken back ([undoFrom]); [end] stops it.
  void begin() => _journal = [];

  void end() => _journal = null;

  /// Takes back the lines fed since [begin] from the one at index [from] on
  /// (0 = all of them): the state is as if they were never fed. Ends the
  /// recording.
  void undoFrom(int from) {
    final journal = _journal;
    _journal = null;
    if (journal == null) return;
    for (var i = journal.length - 1; i >= from && i >= 0; i--) {
      final u = journal[i];
      final previous = u.previousBefore;
      if (previous != null) {
        // the line opened a group: the maps go back as they were
        _current = _previous;
        _previous = previous;
      } else if (u.keyBefore case final k?) {
        _current[u.id] = k;
      } else {
        _current.remove(u.id);
      }
      _last = u.last;
      _started = u.started;
    }
  }

  /// The group's lines were deleted in this writer: its committed lines no
  /// longer continue into lines fed after it.
  void groupDeleted(int group) => _deleted.add(group);

  /// A rollback (or a new writer): everything is forgotten.
  void reset() {
    _last = null;
    _current = {};
    _previous = {};
    _started = false;
    _deleted.clear();
    _journal = null;
  }
}

// What one fed line changed: the state before it.
final class _Undo {
  _Undo(this.last, this.started, this.previousBefore, this.id, this.keyBefore);
  final (int, int)? last;
  final bool started;
  // set when the line opened a group: the `previous` map before it
  final Map<int, int>? previousBefore;
  final int id;
  final int? keyBefore;
}

/// A user document's lines in their wire form, each with its scope key: the
/// [ScopeKeyRule] within the one document (line indexes as ids, the document
/// as one group, nothing committed before it), and a new scope wherever the
/// line's [UserDocumentLine.sectionId] changes (a PDF page). The engine
/// stores the opening line's id as the key (C ABI 49).
List<Map<String, Object?>> documentLinesJson(List<UserDocumentLine> lines) => DocumentLinesEncoder().add(lines);

/// [documentLinesJson] over a document fed in batches (C ABI 55 streamed
/// put): line indexes, the rule's state and the section of the previous
/// line carry over from one batch to the next.
class DocumentLinesEncoder {
  final _rule = ScopeKeyRule(committedScopeOf: (_) => null, committedScopeBefore: (_, __) => null);
  int _next = 0;
  int? _lastSection;

  /// The next batch's lines in their wire form.
  List<Map<String, Object?>> add(List<UserDocumentLine> lines) {
    final out = <Map<String, Object?>>[];
    for (final l in lines) {
      final i = _next++;
      final pageChange = i > 0 && l.sectionId != _lastSection;
      _lastSection = l.sectionId;
      final key = _rule.next(i, 0, i, l.text, given: pageChange ? i : null);
      out.add(l.toJson(scopeKey: key == i ? null : key));
    }
    return out;
  }
}
