using System;
using System.Collections.Generic;

namespace KitveiHakodesh.SeforimDbReading.SeforimDbFullTextSearch
{
    /// <summary>
    /// The scope key of each seforim.db line a writer is fed (same-section search: the lines
    /// sharing a key form one scope). The engine stores the key it is given and computes none
    /// (C ABI 44): this is the host's section rule (Otzaria's sections), one state machine per
    /// writer, fed in feed order. A new scope starts at each heading line (text starting with
    /// <c>&lt;h</c>); a plain line continues its group's last scope; a line with an anchor (a
    /// footnote) takes its anchor's scope. The two index lookups (the writer's last commit:
    /// <c>SeforimIndexWriter.ScopeOf</c> / <c>ScopeBefore</c>) are injected.
    /// Use: <c>line.ScopeKey = rule.Next(...)</c>, <c>writer.Add(line)</c>, then
    /// <see cref="Accept"/>; <see cref="GroupDeleted"/> after <c>DeleteBook</c>, <see cref="Reset"/>
    /// after a rollback.
    /// </summary>
    public sealed class SectionScopeKeys
    {
        private readonly Func<long, long?> _scopeOf;
        private readonly Func<long, long, long?> _scopeBefore;

        private bool _hasLast;
        private long _lastGroup;
        private long _lastKey;
        private Dictionary<long, long> _current = new Dictionary<long, long>();
        private Dictionary<long, long> _previous = new Dictionary<long, long>();
        private bool _started;
        private readonly HashSet<long> _deleted = new HashSet<long>();

        /// <param name="scopeOf">The stored scope key of a line id as of the last commit, or null.</param>
        /// <param name="scopeBefore">The stored scope key of the group's line with the greatest sort
        /// value below the given one as of the last commit, or null.</param>
        public SectionScopeKeys(Func<long, long?> scopeOf, Func<long, long, long?> scopeBefore)
        {
            _scopeOf = scopeOf ?? throw new ArgumentNullException(nameof(scopeOf));
            _scopeBefore = scopeBefore ?? throw new ArgumentNullException(nameof(scopeBefore));
        }

        private long _pendingId, _pendingGroup, _pendingKey;
        private bool _pendingAnchor, _pendingNewGroup;

        /// <summary>The key of the next line fed. <paramref name="given"/> (the caller's own key)
        /// is returned as is and recorded exactly as a computed key. Nothing is recorded until
        /// <see cref="Accept"/>: a line the engine refuses leaves the rule as it was.</summary>
        public long Next(long id, long group, long sort, string? text, long? anchor, long? given = null)
        {
            bool newGroup = !_hasLast || _lastGroup != group;
            long key;
            if (given.HasValue)
            {
                key = given.Value;
            }
            else if (anchor.HasValue)
            {
                // a new group: the current map becomes the previous one, the new current is empty
                bool known = newGroup
                    ? _current.TryGetValue(anchor.Value, out key)
                    : _current.TryGetValue(anchor.Value, out key) || _previous.TryGetValue(anchor.Value, out key);
                if (!known) key = _scopeOf(anchor.Value) ?? id;
            }
            else if (IsHeading(text))
            {
                key = id;
            }
            else if (!newGroup)
            {
                key = _lastKey;
            }
            else if (!_started && !_deleted.Contains(group))
            {
                key = _scopeBefore(group, sort) ?? id;
            }
            else
            {
                key = id;
            }
            _pendingId = id;
            _pendingGroup = group;
            _pendingKey = key;
            _pendingAnchor = anchor.HasValue;
            _pendingNewGroup = newGroup;
            return key;
        }

        /// <summary>The line of the last <see cref="Next"/> was queued: record it.</summary>
        public void Accept()
        {
            if (_pendingNewGroup)
            {
                var freed = _previous;
                _previous = _current;
                freed.Clear();
                _current = freed;
            }
            _started = true;
            _current[_pendingId] = _pendingKey;
            if (!_pendingAnchor)
            {
                _hasLast = true;
                _lastGroup = _pendingGroup;
                _lastKey = _pendingKey;
            }
            else if (_pendingNewGroup)
            {
                _hasLast = true;
                _lastGroup = _pendingGroup;
                _lastKey = _pendingId;
            }
        }

        /// <summary>The writer queued the deletion of a group's lines.</summary>
        public void GroupDeleted(long group) => _deleted.Add(group);

        /// <summary>A rollback: everything is forgotten, as in a new writer.</summary>
        public void Reset()
        {
            _hasLast = false;
            _lastGroup = 0;
            _lastKey = 0;
            _current.Clear();
            _previous.Clear();
            _started = false;
            _deleted.Clear();
        }

        /// <summary>A heading line: the text starts with the two chars <c>&lt;h</c> (ordinal,
        /// case-sensitive, no trimming).</summary>
        public static bool IsHeading(string? text) =>
            text != null && text.Length >= 2 && text[0] == '<' && text[1] == 'h';
    }

    /// <summary>
    /// The scope keys of one user document's lines, fed in order (whole or batch after batch:
    /// the state carries over): the <see cref="SectionScopeKeys"/> rule within the one document
    /// (line indexes as ids, the document as one group, nothing committed before it) and a new
    /// scope wherever the host's section changes (a PDF page). <see cref="Next"/> returns the
    /// index (within the document) of the line opening the line's scope, or null when that is
    /// the line itself: the value of <c>UserDocumentLine.ScopeKey</c> (C ABI 49).
    /// </summary>
    public sealed class DocumentSectionScopes
    {
        private readonly SectionScopeKeys _rule = new SectionScopeKeys(_ => null, (_, __) => null);
        private long _next;
        private long? _lastSection;

        /// <summary>The scope of the document's next line (<paramref name="text"/>, in host section
        /// <paramref name="section"/>, null = none).</summary>
        public long? Next(string? text, long? section)
        {
            long i = _next++;
            bool sectionChange = i > 0 && section != _lastSection;
            _lastSection = section;
            long scope = _rule.Next(i, 0, i, text, null, sectionChange ? i : (long?)null);
            _rule.Accept();
            return scope == i ? (long?)null : scope;
        }
    }
}
