using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using KitveiHakodesh.SeforimDbReading.Common;
using Microsoft.Data.Sqlite;

namespace KitveiHakodesh.SeforimDbReading.OtzariaIndex
{
    /// <summary>One line of a book as an index build of Otzaria's format reads it.</summary>
    public readonly struct OtzariaDbLine
    {
        public OtzariaDbLine(long id, long bookId, long lineIndex, string text)
        {
            Id = id; BookId = bookId; LineIndex = lineIndex; Text = text;
        }
        public long Id { get; }
        public long BookId { get; }
        public long LineIndex { get; }
        public string Text { get; }
    }

    /// <summary>One row an index build or per-book update could not read or lay out: a line is indexed empty (its id
    /// and position kept), a footnote is left out, and the build goes on (Dart <c>SkippedLine</c>).</summary>
    public readonly struct OtzariaSkippedLine
    {
        public OtzariaSkippedLine(long bookId, long lineId, string error)
        {
            BookId = bookId; LineId = lineId; Error = error;
        }
        public long BookId { get; }
        /// <summary>The line; a footnote's virtual line id (its source line's when it has no readable <c>noteIndex</c>).</summary>
        public long LineId { get; }
        public string Error { get; }
        public override string ToString() => "book " + BookId + " line " + LineId + ": " + Error;
    }

    /// <summary>
    /// seforim.db read for an index build in Otzaria's format: the C# twin of the build reads of the Dart
    /// package's <c>SeforimSqlDb</c> (<c>otzaria/lib/seforim_sql_db.dart</c>: <c>catalogBookOrder</c>,
    /// <c>bookLines</c>, <c>lineNoteRows</c>, <c>bookLineCount(s)</c>, <c>bookContentHashes</c>,
    /// <c>fingerprint</c>, <c>checkNoteIds</c>), query for query, so the documents and the payload equal
    /// Otzaria's own build. One read-only connection; every book read is chunked (no cursor stays open
    /// between chunks).
    /// </summary>
    public sealed class OtzariaSeforimSource : IDisposable
    {
        private const int BookLinesChunk = 2000;
        private const int BookLinesChunkBytes = 32000000;

        private readonly SqliteConnection _db;
        private readonly SeforimDbLineContentCodec _codec;
        private readonly bool _split;

        public OtzariaSeforimSource(string path)
        {
            Path = path ?? throw new ArgumentNullException(nameof(path));
            _db = SqliteConnectionFactory.OpenCorpusRead(path);
            try
            {
                bool lineHasContent = HasColumn("line", "content");
                _split = Table("line_content") && !lineHasContent;
                HasNotes = Table("line_note");
                _codec = SeforimDbLineContentCodec.Create(_db);
            }
            catch
            {
                _db.Dispose();
                throw;
            }
        }

        /// <summary>The database file.</summary>
        public string Path { get; }

        /// <summary>Schema 7: the database has <c>line_note</c>.</summary>
        public bool HasNotes { get; }

        private string ContentCol => _split ? "lc.content" : "l.content";
        private string ContentJoin => _split ? " LEFT JOIN line_content lc ON lc.id = l.id" : "";

        private bool Table(string name)
        {
            using var c = _db.CreateCommand();
            c.CommandText = "SELECT 1 FROM sqlite_master WHERE type='table' AND name=$n";
            c.Parameters.AddWithValue("$n", name);
            return c.ExecuteScalar() != null;
        }

        private bool HasColumn(string table, string column)
        {
            using var c = _db.CreateCommand();
            c.CommandText = "PRAGMA table_info(" + table + ")";
            using var r = c.ExecuteReader();
            while (r.Read()) if (r.GetString(1) == column) return true;
            return false;
        }

        private List<object?[]> Select(string sql, params object[] args)
        {
            using var c = _db.CreateCommand();
            c.CommandText = sql;
            for (int i = 0; i < args.Length; i++) c.Parameters.AddWithValue("$" + (i + 1), args[i]);
            var rows = new List<object?[]>();
            using var r = c.ExecuteReader();
            while (r.Read())
            {
                var row = new object?[r.FieldCount];
                for (int k = 0; k < row.Length; k++) row[k] = r.IsDBNull(k) ? null : r.GetValue(k);
                rows.Add(row);
            }
            return rows;
        }

        private static long? Long(object? v) => v == null ? (long?)null : Convert.ToInt64(v, CultureInfo.InvariantCulture);

        /// <summary>A line's (or note's) stored value as text: NULL reads as empty, a leading BOM dropped
        /// (Dart <c>decode</c>). Throws naming the line when it cannot be decoded.</summary>
        private string Text(long lineId, object? raw) => _codec.Decode(raw, lineId) ?? "";

        // A row's columns are read so that no value fails the whole statement (Dart SeforimSqlDb): a number column is
        // null when it holds anything else, a text column is its type and its stored bytes, decoded per row.
        private static string IntCol(string e) => "CASE WHEN typeof(" + e + ") = 'integer' THEN " + e + " END";
        private static string NumCol(string e) => "CASE WHEN typeof(" + e + ") IN ('integer', 'real') THEN " + e + " END";
        private static string TextCols(string e) => "typeof(" + e + "), CAST(" + e + " AS BLOB)";
        private static readonly Encoding StrictUtf8 = new UTF8Encoding(false, true);

        /// <summary><see cref="Text(long, object)"/> of a value <see cref="TextCols"/> read.</summary>
        private string Text(long lineId, object? type, object? bytes)
        {
            if (bytes == null) return "";
            var b = (byte[])bytes;
            if ((string)type! == "blob") return Text(lineId, b);
            string s;
            try { s = StrictUtf8.GetString(b); }
            catch (DecoderFallbackException) { throw new SeforimDbContentCodecException("Line " + lineId + ": its text is not valid UTF-8."); }
            return Text(lineId, s);
        }

        /// <summary>Book ids in catalog order (Dart <c>catalogBookOrder</c>): categories by
        /// (level, orderIndex&lt;0, orderIndex), in each folder its base books first, then subfolders, then
        /// the rest; books outside the tree last; each book's notes book right after it when it has notes.</summary>
        public List<long> CatalogBookOrder()
        {
            bool hasCatOrder = HasColumn("category", "orderIndex");
            bool hasBase = HasColumn("book", "isBaseBook");
            var cats = Select("SELECT id, parentId FROM category ORDER BY level"
                + (hasCatOrder ? ", CASE WHEN orderIndex < 0 THEN 1 ELSE 0 END, orderIndex" : ""));
            var known = new HashSet<long>(cats.Select(r => Long(r[0])!.Value));
            var children = new Dictionary<long, List<long>>();
            var roots = new List<long>();
            foreach (var r in cats)
            {
                long id = Long(r[0])!.Value;
                long? p = Long(r[1]);
                if (p.HasValue && known.Contains(p.Value))
                {
                    if (!children.TryGetValue(p.Value, out var list)) children[p.Value] = list = new List<long>();
                    list.Add(id);
                }
                else roots.Add(id);
            }
            var books = new Dictionary<long, List<(long Id, bool Base)>>();
            var orphans = new List<long>();
            foreach (var r in Select("SELECT id, categoryId, " + (hasBase ? "isBaseBook" : "0") + " AS b FROM book ORDER BY orderIndex, id"))
            {
                long? c = Long(r[1]);
                var e = (Long(r[0])!.Value, (Long(r[2]) ?? 0) != 0);
                if (c.HasValue && known.Contains(c.Value))
                {
                    if (!books.TryGetValue(c.Value, out var list)) books[c.Value] = list = new List<(long, bool)>();
                    list.Add(e);
                }
                else orphans.Add(e.Item1);
            }
            var order = new List<long>();
            void Walk(long c)
            {
                books.TryGetValue(c, out var own);
                own ??= new List<(long, bool)>();
                foreach (var b in own) if (b.Base) order.Add(b.Id);
                if (children.TryGetValue(c, out var ch)) foreach (long x in ch) Walk(x);
                foreach (var b in own) if (!b.Base) order.Add(b.Id);
            }
            foreach (long r in roots) Walk(r);
            order.AddRange(orphans);
            if (!HasNotes) return order;
            var withNotes = new HashSet<long>(Select("SELECT DISTINCT l.bookId FROM line_note n JOIN line l ON l.id = n.lineId WHERE typeof(l.bookId) = 'integer'")
                .Select(r => Long(r[0])!.Value));
            var result = new List<long>(order.Count * 2);
            foreach (long b in order)
            {
                result.Add(b);
                if (withNotes.Contains(b)) result.Add(SeforimDbNoteIds.EncodeBook(b));
            }
            return result;
        }

        /// <summary>Throws, naming the id, when a line / book id or a note does not fit the virtual id scheme
        /// (Dart <c>checkNoteIds</c>).</summary>
        public void CheckNoteIds()
        {
            if (!HasNotes) return;
            SeforimDbNoteIds.EnsureRepresentable(_db);
        }

        /// <summary>How many lines <paramref name="bookId"/> feeds (a notes book: its notes).</summary>
        public long BookLineCount(long bookId)
        {
            if (!SeforimDbNoteIds.TryDecodeBook(bookId, out long src))
                return Long(Select("SELECT COUNT(*) FROM line WHERE bookId = $1", bookId)[0][0]) ?? 0;
            if (!HasNotes) return 0;
            return Long(Select("SELECT COUNT(*) FROM line_note n JOIN line l ON l.id = n.lineId WHERE l.bookId = $1 AND typeof(n.noteIndex) = 'integer'", src)[0][0]) ?? 0;
        }

        /// <summary>Line counts per book id as the build feeds them, notes books included.</summary>
        public Dictionary<long, long> BookLineCounts()
        {
            var counts = new Dictionary<long, long>();
            foreach (var r in Select("SELECT bookId, COUNT(*) AS n FROM line GROUP BY bookId"))
                if (r[0] != null) counts[Long(r[0])!.Value] = Long(r[1])!.Value;
            if (HasNotes)
                foreach (var r in Select("SELECT l.bookId AS b, COUNT(*) AS n FROM line_note n JOIN line l ON l.id = n.lineId WHERE typeof(n.noteIndex) = 'integer' GROUP BY l.bookId"))
                    if (r[0] != null) counts[SeforimDbNoteIds.EncodeBook(Long(r[0])!.Value)] = Long(r[1])!.Value;
            return counts;
        }

        /// <summary>Each book's <c>book.contentHash</c> (NULL reads as 0); null when the database has no such
        /// column.</summary>
        public Dictionary<long, long>? BookContentHashes()
        {
            if (!HasColumn("book", "contentHash")) return null;
            var d = new Dictionary<long, long>();
            foreach (var r in Select("SELECT id, contentHash FROM book")) d[Long(r[0])!.Value] = Long(r[1]) ?? 0;
            return d;
        }

        /// <summary>The database file's identity as the Dart package stamps it in the index payload
        /// (<c>fingerprint</c>: <c>size|modified</c>, the write time in UTC as Dart's
        /// <c>DateTime.toIso8601String</c> writes it, to the microsecond).</summary>
        public string Fingerprint() => Fingerprint(Path);

        /// <summary><see cref="Fingerprint()"/> of the file at <paramref name="path"/>.</summary>
        public static string Fingerprint(string path)
        {
            var info = new FileInfo(path);
            return info.Length.ToString(CultureInfo.InvariantCulture) + "|" + DartIso8601(info.LastWriteTimeUtc);
        }

        /// <summary>Dart's <c>DateTime.toIso8601String</c> of a UTC time: <c>yyyy-MM-ddTHH:mm:ss.mmm</c>, then
        /// three more digits only when the microseconds are not zero, then <c>Z</c>.</summary>
        internal static string DartIso8601(DateTime utc)
        {
            long micros = (utc.Ticks / 10) % 1000;
            string s = utc.ToString("yyyy-MM-dd'T'HH:mm:ss.fff", CultureInfo.InvariantCulture);
            if (micros != 0) s += micros.ToString("000", CultureInfo.InvariantCulture);
            return s + "Z";
        }

        /// <summary>One book's lines in reading order (<c>lineIndex, id</c>), read in chunks (Dart
        /// <c>bookLines</c>; a notes book is never fed by an index of lines of parts, so it is not read
        /// here). A line whose <c>lineIndex</c> is no number has no place in that order: it comes after them, by id.
        /// With <paramref name="unreadable"/> (an index build): a row that cannot be decoded (its text, or a
        /// <c>lineIndex</c> that is no integer) is an empty line and its error is added there by line id; else it
        /// throws, naming the line.</summary>
        public IEnumerable<OtzariaDbLine> BookLines(long bookId, IDictionary<long, string>? unreadable = null)
        {
            if (SeforimDbNoteIds.IsVirtual(bookId))
                throw new ArgumentException("a notes book feeds no lines in an index of lines of parts", nameof(bookId));
            string from = ", l.id, " + TextCols(ContentCol) + " FROM line l" + ContentJoin + " WHERE l.bookId = $1 AND ";
            // SQLite orders NULL before every number, TEXT and BLOB after them
            string placed = "SELECT " + NumCol("l.lineIndex") + from
                + "l.lineIndex < '' AND (l.lineIndex > $2 OR (l.lineIndex = $2 AND l.id > $3)) ORDER BY l.lineIndex, l.id LIMIT ";
            string unplaced = "SELECT NULL" + from
                + "(l.lineIndex IS NULL OR l.lineIndex >= '') AND l.id > $2 ORDER BY +l.id LIMIT ";
            foreach (bool hasPlace in new[] { true, false })
            {
                object lastIndex = -(1L << 62);
                long lastId = -(1L << 62);
                int limit = BookLinesChunk;
                while (true)
                {
                    string count = limit.ToString(CultureInfo.InvariantCulture);
                    var rows = hasPlace ? Select(placed + count, bookId, lastIndex, lastId) : Select(unplaced + count, bookId, lastId);
                    var chunk = new List<OtzariaDbLine>();
                    long bytes = 0;
                    foreach (var r in rows)
                    {
                        lastIndex = r[0] ?? lastIndex;
                        lastId = Long(r[1])!.Value;
                        var line = FedLine(lastId, bookId, r[0], r[2], r[3], unreadable);
                        chunk.Add(line);
                        bytes += 2L * line.Text.Length + 64;
                        if (bytes >= BookLinesChunkBytes) break;
                    }
                    bool full = chunk.Count < rows.Count;
                    foreach (var l in chunk) yield return l;
                    if (!full && rows.Count < limit) break;
                    limit = full ? chunk.Count : BookLinesChunk;
                }
            }
        }

        private OtzariaDbLine FedLine(long id, long bookId, object? index, object? type, object? bytes,
            IDictionary<long, string>? unreadable)
        {
            long lineIndex = index is long i ? i : 0;
            try
            {
                if (!(index is long)) throw new SeforimDbContentCodecException("Line " + id + ": its lineIndex is not an integer.");
                return new OtzariaDbLine(id, bookId, lineIndex, Text(id, type, bytes));
            }
            catch (SeforimDbContentCodecException e) when (unreadable != null)
            {
                unreadable[id] = "indexed as an empty line: " + e.Message;
                return new OtzariaDbLine(id, bookId, lineIndex, "");
            }
        }

        /// <summary>The <c>line_note</c> rows of real lines (Dart <c>lineNoteRows</c>): each line's rows in
        /// <c>noteIndex</c> order; a line without notes is absent; a row that cannot be
        /// decoded is left out, its error added to <paramref name="unreadable"/> under its virtual line id (its source
        /// line's when the <c>noteIndex</c> is no integer).</summary>
        public Dictionary<long, List<OtzariaLineNote>> LineNoteRows(IReadOnlyList<long> lineIds,
            IDictionary<long, string>? unreadable = null)
        {
            var result = new Dictionary<long, List<OtzariaLineNote>>();
            void LeftOut(long id, string why) { if (unreadable != null) unreadable[id] = "a note is left out: " + why; }
            if (!HasNotes) return result;
            var ids = new List<long>();
            var seen = new HashSet<long>();
            foreach (long id in lineIds)
                if (!SeforimDbNoteIds.IsVirtual(id) && id >= 0 && id <= SeforimDbNoteIds.MaxSourceLineId && seen.Add(id)) ids.Add(id);
            for (int i = 0; i < ids.Count; i += 900)
            {
                var chunk = ids.GetRange(i, Math.Min(900, ids.Count - i));
                var sql = "SELECT n.lineId, " + IntCol("n.noteIndex") + ", " + IntCol("n.charPos") + ", " + IntCol("n.hasMarker") + ","
                    + " typeof(n.charPos) IN ('integer', 'null') AND typeof(n.hasMarker) IN ('integer', 'null'), "
                    + TextCols("n.body") + " FROM line_note n JOIN line l ON l.id = n.lineId"
                    + " WHERE n.lineId IN (" + string.Join(",", chunk.Select((_, k) => "$" + (k + 1))) + ") ORDER BY n.lineId, n.noteIndex";
                foreach (var r in Select(sql, chunk.Cast<object>().ToArray()))
                {
                    long lineId = Long(r[0])!.Value;
                    if (r[1] == null) { LeftOut(lineId, "its noteIndex is not an integer."); continue; }
                    long noteIndex = Long(r[1])!.Value;
                    if (noteIndex < 0 || noteIndex > SeforimDbNoteIds.MaxNoteIndex) continue;
                    long id = SeforimDbNoteIds.EncodeLine(lineId, noteIndex);
                    if (Long(r[4]) != 1) { LeftOut(id, "its charPos or hasMarker is not an integer."); continue; }
                    string body;
                    try { body = Text(id, r[5], r[6]); }
                    catch (SeforimDbContentCodecException e) { LeftOut(id, e.Message); continue; }
                    if (!result.TryGetValue(lineId, out var list)) result[lineId] = list = new List<OtzariaLineNote>();
                    list.Add(new OtzariaLineNote((int)Math.Max(int.MinValue, Math.Min(int.MaxValue, Long(r[2]) ?? -1)), (Long(r[3]) ?? 0) != 0, body));
                }
            }
            return result;
        }

        /// <summary>
        /// The texts an index of Otzaria's format holds for the given real lines (the line laid out with its
        /// footnotes, <see cref="OtzariaNoteLayout.LaidOutText"/>): what the index positions of a hit refer to, so a
        /// snippet window decided from the positions is finished on it. Read for exactly these ids (by primary
        /// key, 900 per statement; the notes of these lines only). A line that is gone, or whose content cannot be
        /// decoded, is absent.
        /// </summary>
        public Dictionary<long, string> LaidOutTexts(IReadOnlyList<long> lineIds)
        {
            var lines = new Dictionary<long, string>();
            var ids = new List<long>();
            var seen = new HashSet<long>();
            foreach (long id in lineIds)
                if (!SeforimDbNoteIds.IsVirtual(id) && id >= 0 && seen.Add(id)) ids.Add(id);
            for (int i = 0; i < ids.Count; i += 900)
            {
                var chunk = ids.GetRange(i, Math.Min(900, ids.Count - i));
                var sql = "SELECT l.id, " + TextCols(ContentCol) + " FROM line l" + ContentJoin
                    + " WHERE l.id IN (" + string.Join(",", chunk.Select((_, k) => "$" + (k + 1))) + ")";
                foreach (var r in Select(sql, chunk.Cast<object>().ToArray()))
                {
                    long id = Long(r[0])!.Value;
                    try { lines[id] = Text(id, r[1], r[2]); }
                    catch (SeforimDbContentCodecException) { }
                }
            }
            var notes = LineNoteRows(new List<long>(lines.Keys));
            var result = new Dictionary<long, string>(lines.Count);
            foreach (var kv in lines)
            {
                notes.TryGetValue(kv.Key, out var rows);
                result[kv.Key] = OtzariaNoteLayout.LaidOutText(kv.Value, rows);
            }
            return result;
        }

        public void Dispose() => _db.Dispose();
    }
}
