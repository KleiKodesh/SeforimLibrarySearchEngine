using System;
using System.Collections.Generic;
using System.Globalization;
using System.Text;
using System.Text.Json;
using System.Threading;
using KitveiHakodesh.Search;

namespace KitveiHakodesh.SeforimDbReading.OtzariaIndex
{
    /// <summary>What <see cref="OtzariaBookUpdates.UpdateChangedBooks"/> did (Dart <c>BookUpdateReport</c>).</summary>
    public sealed class OtzariaBookUpdateReport
    {
        /// <summary>False: a per-book update cannot serve this change (no built index, the database changed and
        /// has no <c>book.contentHash</c>, an index of another layout, or one without the per-book record): rebuild.</summary>
        public bool Applicable { get; internal set; } = true;
        public string Reason { get; internal set; } = "";
        public int Changed { get; internal set; }
        public int Added { get; internal set; }
        public int Removed { get; internal set; }
        public long LinesWritten { get; internal set; }
        /// <summary>A line count changed or a book was added / removed: the background merge is a repack in
        /// the catalog order (positions renumbered).</summary>
        public bool Repack { get; internal set; }
        public bool MergeStarted { get; internal set; }
        /// <summary>Lines that could not be read or laid out (written empty) and notes left out.</summary>
        public List<OtzariaSkippedLine> Skipped { get; } = new List<OtzariaSkippedLine>();

        /// <summary>True when the update wrote nothing (every book's hash as recorded).</summary>
        public bool NothingChanged => Applicable && Changed == 0 && Added == 0 && Removed == 0;

        public override string ToString() => !Applicable
            ? "per-book update not applicable: " + Reason
            : Changed + " changed, " + Added + " added, " + Removed + " removed books; " + LinesWritten + " lines written; "
              + "background " + (Repack ? "repack" : "merge") + " " + (MergeStarted ? "started" : "not needed")
              + (Skipped.Count == 0 ? "" : "; " + Skipped.Count + " lines skipped");
    }

    /// <summary>
    /// The per-book update of an index of Otzaria's format, rule for rule as the Dart package's
    /// <c>updateChangedBooks</c> (<c>otzaria/lib/book_updates.dart</c>, issue #29, Otzaria's rule on
    /// <c>book.contentHash</c>), so either program can update the shared index folder and the other reads the
    /// result as its own: the same payload record (<c>books</c>, <c>pending</c>, <c>order</c>, <c>db</c>,
    /// <c>lines</c>), the same positions, scope keys and repack decision. Run it holding the folder's update lock
    /// (<see cref="OtzariaIndexBuilder.Ensure"/> does): when the other program updated first, this one finds
    /// every hash as recorded and writes nothing.
    /// </summary>
    public static class OtzariaBookUpdates
    {
        /// <summary>The library books in catalog order (no virtual notes books): the order positions follow.</summary>
        internal static List<long> BookOrder(OtzariaSeforimSource db)
        {
            var order = new List<long>();
            foreach (long b in db.CatalogBookOrder()) if (!SeforimDbNoteIds.IsVirtual(b)) order.Add(b);
            return order;
        }

        /// <summary>The per-book record: id -&gt; [hash, lines, notes] (notes 0: a line's notes are its parts),
        /// Dart <c>bookRecord</c>.</summary>
        private static Dictionary<long, long[]> Record(Dictionary<long, long> hashes, Dictionary<long, long> counts)
        {
            var current = new Dictionary<long, long[]>();
            foreach (var e in hashes)
                current[e.Key] = new[] { e.Value, counts.TryGetValue(e.Key, out long n) ? n : 0, 0 };
            return current;
        }

        /// <summary>A build's final payload with its per-book record (<c>books</c>, <c>order</c>) as of the
        /// build's start, as Dart's index_builder writes it, so the next update finds what changed.</summary>
        internal static string WithBookRecord(string payload, Dictionary<long, long> hashes,
            Dictionary<long, long> counts, IReadOnlyList<long> order)
        {
            var p = Payload.Parse(payload)!;
            p.SetBooks(Record(hashes, counts));
            p.Set("order", Json(OrderStamp(order)));
            return p.ToString();
        }

        /// <summary>A stamp of the catalog book order the positions follow (Dart <c>_orderStamp</c>: FNV-1a over
        /// the ids, 32 bit, lower-case hex without leading zeros).</summary>
        public static string OrderStamp(IReadOnlyList<long> order)
        {
            uint h = 0x811c9dc5;
            foreach (long id in order)
            {
                // Dart: ((h ^ (id & 0xffffffff) ^ (id >> 32)) * 0x01000193) & 0xffffffff, on 64-bit ints
                ulong x = h ^ ((ulong)id & 0xffffffffUL) ^ (ulong)(id >> 32);
                h = (uint)((x * 0x01000193UL) & 0xffffffffUL);
            }
            return h.ToString("x", CultureInfo.InvariantCulture);
        }

        /// <summary>
        /// Compares each book's <c>book.contentHash</c> with the hashes the index recorded in its payload, then for
        /// every changed, new or removed book deletes its lines and adds its current ones; then starts the engine's
        /// background merge (a repack in the current catalog order when a line count changed, a book came or went,
        /// or the catalog order moved). Crash safety as Dart's: the books to write are recorded (<c>pending</c>)
        /// first, each commit holds whole books with their new hashes, the next call redoes the rest.
        /// <paramref name="ct"/> stops between books (<see cref="OperationCanceledException"/>; what is not
        /// committed is redone by the next call).
        /// </summary>
        public static OtzariaBookUpdateReport UpdateChangedBooks(SeforimIndex index, OtzariaSeforimSource db,
            Action<string>? log = null, int linesPerCommit = 20000, CancellationToken ct = default)
        {
            var report = new OtzariaBookUpdateReport();
            OtzariaBookUpdateReport NotApplicable(string why)
            {
                report.Applicable = false;
                report.Reason = why;
                return report;
            }

            var info = index.GetInfo();
            var payload = Payload.Parse(info.Payload);
            if (payload == null) return NotApplicable("no built index");
            var hashes = db.BookContentHashes();
            string fingerprint = db.Fingerprint();
            bool dbChanged = payload.GetString("db") != fingerprint;
            // only lines of parts (Otzaria's format): a line's notes are its parts, notes books feed nothing
            if (!info.TextParts) return NotApplicable("not an index of lines of parts: rebuild it");
            if (info.Payload != null && !OtzariaIndexFormat.HasOtzariaNoteLayout(info))
                return NotApplicable("index built with the old appended footnote layout: rebuild it");
            if (hashes == null)
            {
                // nothing tells which books changed: the index stays while the database is the one it was built from
                // (Dart bookUpdateNeeded), else a rebuild
                if (dbChanged) return NotApplicable("the database has no book.contentHash");
                report.MergeStarted = index.StartBackgroundMerge();
                return report;
            }
            var order = BookOrder(db);
            var counts = db.BookLineCounts();
            var first = new Dictionary<long, long>();   // engine positions, from 0
            long next = 0;
            foreach (long b in order)
            {
                first[b] = next;
                next += counts.TryGetValue(b, out long n) ? n : 0;
            }
            var current = Record(hashes, counts);

            // a full build records its books when the database has book.contentHash (OtzariaIndexBuilder, Dart
            // index_builder); without the record nothing tells which books changed
            var recorded = payload.Books();
            if (recorded == null) return NotApplicable("the index has no per-book record: rebuild it");

            var todo = new List<long>();
            var inTodo = new HashSet<long>();
            void Todo(long b) { if (inTodo.Add(b)) todo.Add(b); }
            foreach (long b in payload.Pending()) Todo(b);
            foreach (var e in current)
                if (!recorded.TryGetValue(e.Key, out var was) || was[0] != e.Value[0]) Todo(e.Key);
            foreach (long b in recorded.Keys)
                if (!current.ContainsKey(b)) Todo(b);
            if (todo.Count == 0)
            {
                if (dbChanged)
                {
                    payload.Set("db", Json(fingerprint));
                    using var w = index.OpenWriter(30000000, 1);
                    w.Commit(payload.ToString());
                }
                // a recorded repack the engine has not finished resumes
                report.MergeStarted = index.StartBackgroundMerge();
                return report;
            }
            foreach (long b in todo)
            {
                current.TryGetValue(b, out var now);
                recorded.TryGetValue(b, out var was);
                if (now != null && was != null) report.Changed++;
                else if (now != null) report.Added++;
                else report.Removed++;
                if (now == null || was == null || now[1] != was[1] || now[2] != was[2]) report.Repack = true;
            }
            // the books' tree order changed since the index's numbering: the written books' new positions would
            // overlap the others' old ones, so repack (an order change alone is not acted on: re-sorting is the
            // host's choice)
            string orderStamp = OrderStamp(order);
            if (payload.GetString("order") != orderStamp) report.Repack = true;
            var rank = new Dictionary<long, int>();
            for (int i = 0; i < order.Count; i++) rank[order[i]] = i;
            int RankOf(long b) => rank.TryGetValue(b, out int r) ? r : -1;
            // Dart's List.sort is not stable; ties (books outside the order, rank -1) keep their todo order here
            var books = new List<long>(todo);
            var at = new Dictionary<long, int>();
            for (int i = 0; i < books.Count; i++) at[books[i]] = i;
            books.Sort((a, b) => RankOf(a) != RankOf(b) ? RankOf(a).CompareTo(RankOf(b)) : at[a].CompareTo(at[b]));
            log?.Invoke("per-book update: " + report.Changed + " changed, " + report.Added + " added, " + report.Removed + " removed"
                + (report.Repack ? " (line counts changed: repack after)" : ""));

            long[]? repackOrder = report.Repack ? order.ToArray() : null;
            using (var w = index.OpenWriter(64000000, 2))
            {
                if (repackOrder != null) index.RecordBackgroundMerge(repackOrder);
                payload.SetPending(books);
                w.Commit(payload.ToString());
                var remaining = new List<long>(books);
                long sinceCommit = 0;
                int done = 0;
                var keys = new OtzariaIndexBuilder.ScopeKeys();
                foreach (long book in books)
                {
                    ct.ThrowIfCancellationRequested();
                    w.DeleteBook(book);
                    w.DeleteBook(SeforimDbNoteIds.EncodeBook(book));
                    if (current.TryGetValue(book, out var stamp))
                    {
                        if (first.TryGetValue(book, out long start))
                        {
                            foreach (var doc in OtzariaIndexBuilder.BookLineDocuments(db, book, start, report.Skipped))
                            {
                                var d = doc;
                                // the book was deleted first: its first line opens a scope (Dart ScopeKeyRule)
                                d.ScopeKey = keys.Next(d);
                                w.Add(d);
                                sinceCommit++;
                                report.LinesWritten++;
                            }
                        }
                        recorded[book] = stamp;
                    }
                    else
                    {
                        recorded.Remove(book);
                    }
                    remaining.Remove(book);
                    done++;
                    // whole books only per commit, with their new hashes
                    if (sinceCommit >= linesPerCommit || remaining.Count == 0)
                    {
                        payload.SetBooks(recorded);
                        payload.SetPending(remaining);
                        if (remaining.Count == 0)
                        {
                            payload.Set("db", Json(fingerprint));
                            payload.Set("lines", next.ToString(CultureInfo.InvariantCulture));
                            if (report.Repack) payload.Set("order", Json(orderStamp));
                        }
                        w.Commit(payload.ToString());
                        sinceCommit = 0;
                        log?.Invoke("  " + done + " / " + books.Count + " books, " + report.LinesWritten + " lines");
                    }
                }
            }   // disposing discards an uncommitted book (the next call redoes it)
            // the engine picks up a recorded repack's order
            report.MergeStarted = index.StartBackgroundMerge(repackOrder);
            return report;
        }

        /// <summary>A JSON string literal as Dart's <c>jsonEncode</c> writes it.</summary>
        private static string Json(string s)
        {
            var sb = new StringBuilder(s.Length + 2).Append('"');
            foreach (char c in s)
            {
                switch (c)
                {
                    case '"': sb.Append("\\\""); break;
                    case '\\': sb.Append("\\\\"); break;
                    case '\b': sb.Append("\\b"); break;
                    case '\f': sb.Append("\\f"); break;
                    case '\n': sb.Append("\\n"); break;
                    case '\r': sb.Append("\\r"); break;
                    case '\t': sb.Append("\\t"); break;
                    default:
                        if (c < 0x20) sb.Append("\\u").Append(((int)c).ToString("x4", CultureInfo.InvariantCulture));
                        else sb.Append(c);
                        break;
                }
            }
            return sb.Append('"').ToString();
        }

        /// <summary>
        /// The index payload (Dart <c>_Payload</c>): a JSON object kept in its key order, each value as raw JSON,
        /// so keys this port does not know are written back as read; a changed key keeps its place, a new one is
        /// appended (Dart's map order). Valid only with a <c>lines</c> key.
        /// </summary>
        private sealed class Payload
        {
            private readonly List<KeyValuePair<string, string>> _fields;

            private Payload(List<KeyValuePair<string, string>> fields) { _fields = fields; }

            public static Payload? Parse(string? s)
            {
                if (string.IsNullOrEmpty(s)) return null;
                try
                {
                    using var doc = JsonDocument.Parse(s!);
                    if (doc.RootElement.ValueKind != JsonValueKind.Object) return null;
                    var fields = new List<KeyValuePair<string, string>>();
                    bool lines = false;
                    foreach (var p in doc.RootElement.EnumerateObject())
                    {
                        fields.Add(new KeyValuePair<string, string>(p.Name, p.Value.GetRawText()));
                        if (p.Name == "lines") lines = true;
                    }
                    return lines ? new Payload(fields) : null;
                }
                catch (JsonException)
                {
                    return null;
                }
            }

            private int IndexOf(string key)
            {
                for (int i = 0; i < _fields.Count; i++) if (_fields[i].Key == key) return i;
                return -1;
            }

            public void Set(string key, string rawJson)
            {
                int i = IndexOf(key);
                if (i >= 0) _fields[i] = new KeyValuePair<string, string>(key, rawJson);
                else _fields.Add(new KeyValuePair<string, string>(key, rawJson));
            }

            private void Remove(string key)
            {
                int i = IndexOf(key);
                if (i >= 0) _fields.RemoveAt(i);
            }

            private JsonElement? Get(string key, out JsonDocument? doc)
            {
                doc = null;
                int i = IndexOf(key);
                if (i < 0) return null;
                doc = JsonDocument.Parse(_fields[i].Value);
                return doc.RootElement;
            }

            /// <summary>A string value (null when absent or not a string).</summary>
            public string? GetString(string key)
            {
                var e = Get(key, out var doc);
                using (doc) return e is { ValueKind: JsonValueKind.String } v ? v.GetString() : null;
            }

            /// <summary><c>books</c>: id -&gt; [hash, lines, notes], or null when not recorded.</summary>
            public Dictionary<long, long[]>? Books()
            {
                var e = Get("books", out var doc);
                using (doc)
                {
                    if (e is not { ValueKind: JsonValueKind.Object } o) return null;
                    var books = new Dictionary<long, long[]>();
                    foreach (var p in o.EnumerateObject())
                    {
                        var values = new List<long>();
                        foreach (var x in p.Value.EnumerateArray()) values.Add(ToLong(x));
                        books[long.Parse(p.Name, CultureInfo.InvariantCulture)] = values.ToArray();
                    }
                    return books;
                }
            }

            public void SetBooks(Dictionary<long, long[]> books)
            {
                var sb = new StringBuilder("{");
                bool firstBook = true;
                foreach (var kv in books)
                {
                    if (!firstBook) sb.Append(',');
                    firstBook = false;
                    sb.Append('"').Append(kv.Key.ToString(CultureInfo.InvariantCulture)).Append("\":[");
                    for (int i = 0; i < kv.Value.Length; i++)
                    {
                        if (i > 0) sb.Append(',');
                        sb.Append(kv.Value[i].ToString(CultureInfo.InvariantCulture));
                    }
                    sb.Append(']');
                }
                Set("books", sb.Append('}').ToString());
            }

            /// <summary><c>pending</c>: the books an interrupted update still has to write.</summary>
            public List<long> Pending()
            {
                var list = new List<long>();
                var e = Get("pending", out var doc);
                using (doc)
                    if (e is { ValueKind: JsonValueKind.Array } a)
                        foreach (var x in a.EnumerateArray()) list.Add(ToLong(x));
                return list;
            }

            public void SetPending(List<long> pending)
            {
                if (pending.Count == 0) { Remove("pending"); return; }
                var sb = new StringBuilder("[");
                for (int i = 0; i < pending.Count; i++)
                {
                    if (i > 0) sb.Append(',');
                    sb.Append(pending[i].ToString(CultureInfo.InvariantCulture));
                }
                Set("pending", sb.Append(']').ToString());
            }

            /// <summary>Dart's <c>(x as num).toInt()</c>.</summary>
            private static long ToLong(JsonElement x) =>
                x.TryGetInt64(out long v) ? v : (long)x.GetDouble();

            public override string ToString()
            {
                var sb = new StringBuilder("{");
                for (int i = 0; i < _fields.Count; i++)
                {
                    if (i > 0) sb.Append(',');
                    sb.Append(Json(_fields[i].Key)).Append(':').Append(_fields[i].Value);
                }
                return sb.Append('}').ToString();
            }
        }
    }
}
