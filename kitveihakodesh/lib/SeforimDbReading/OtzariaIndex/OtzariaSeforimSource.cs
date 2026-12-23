using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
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
            var withNotes = new HashSet<long>(Select("SELECT DISTINCT l.bookId FROM line_note n JOIN line l ON l.id = n.lineId")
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
            return Long(Select("SELECT COUNT(*) FROM line_note n JOIN line l ON l.id = n.lineId WHERE l.bookId = $1", src)[0][0]) ?? 0;
        }

        /// <summary>Line counts per book id as the build feeds them, notes books included.</summary>
        public Dictionary<long, long> BookLineCounts()
        {
            var counts = new Dictionary<long, long>();
            foreach (var r in Select("SELECT bookId, COUNT(*) AS n FROM line GROUP BY bookId"))
                if (r[0] != null) counts[Long(r[0])!.Value] = Long(r[1])!.Value;
            if (HasNotes)
                foreach (var r in Select("SELECT l.bookId AS b, COUNT(*) AS n FROM line_note n JOIN line l ON l.id = n.lineId GROUP BY l.bookId"))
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
        /// here).</summary>
        public IEnumerable<OtzariaDbLine> BookLines(long bookId)
        {
            if (SeforimDbNoteIds.IsVirtual(bookId))
                throw new ArgumentException("a notes book feeds no lines in an index of lines of parts", nameof(bookId));
            long lastIndex = -(1L << 62), lastId = -(1L << 62);
            int limit = BookLinesChunk;
            while (true)
            {
                var rows = Select("SELECT l.id, l.lineIndex, " + ContentCol + " FROM line l" + ContentJoin
                    + " WHERE l.bookId = $1 AND (l.lineIndex > $2 OR (l.lineIndex = $3 AND l.id > $4))"
                    + " ORDER BY l.lineIndex, l.id LIMIT " + limit.ToString(CultureInfo.InvariantCulture),
                    bookId, lastIndex, lastIndex, lastId);
                var chunk = new List<OtzariaDbLine>();
                long bytes = 0;
                foreach (var r in rows)
                {
                    long id = Long(r[0])!.Value;
                    var line = new OtzariaDbLine(id, bookId, Long(r[1]) ?? 0, Text(id, r[2]));
                    chunk.Add(line);
                    bytes += 2L * line.Text.Length + 64;
                    if (bytes >= BookLinesChunkBytes) break;
                }
                bool full = chunk.Count < rows.Count;
                foreach (var l in chunk) yield return l;
                if (!full && rows.Count < limit) yield break;
                limit = full ? chunk.Count : BookLinesChunk;
                lastIndex = chunk[chunk.Count - 1].LineIndex;
                lastId = chunk[chunk.Count - 1].Id;
            }
        }

        /// <summary>The <c>line_note</c> rows of real lines (Dart <c>lineNoteRows</c>): each line's rows in
        /// <c>noteIndex</c> order; a line without notes is absent; an unreadable body is left out.</summary>
        public Dictionary<long, List<OtzariaLineNote>> LineNoteRows(IReadOnlyList<long> lineIds)
        {
            var result = new Dictionary<long, List<OtzariaLineNote>>();
            if (!HasNotes) return result;
            var ids = new List<long>();
            var seen = new HashSet<long>();
            foreach (long id in lineIds)
                if (!SeforimDbNoteIds.IsVirtual(id) && id >= 0 && id <= SeforimDbNoteIds.MaxSourceLineId && seen.Add(id)) ids.Add(id);
            for (int i = 0; i < ids.Count; i += 900)
            {
                var chunk = ids.GetRange(i, Math.Min(900, ids.Count - i));
                var sql = "SELECT n.lineId, n.noteIndex, n.charPos, n.hasMarker, n.body FROM line_note n JOIN line l ON l.id = n.lineId"
                    + " WHERE n.lineId IN (" + string.Join(",", chunk.Select((_, k) => "$" + (k + 1))) + ") ORDER BY n.lineId, n.noteIndex";
                foreach (var r in Select(sql, chunk.Cast<object>().ToArray()))
                {
                    long lineId = Long(r[0])!.Value, noteIndex = Long(r[1]) ?? -1;
                    if (noteIndex < 0 || noteIndex > SeforimDbNoteIds.MaxNoteIndex) continue;
                    string body;
                    try { body = Text(SeforimDbNoteIds.EncodeLine(lineId, noteIndex), r[4]); }
                    catch (SeforimDbContentCodecException) { continue; }
                    if (!result.TryGetValue(lineId, out var list)) result[lineId] = list = new List<OtzariaLineNote>();
                    list.Add(new OtzariaLineNote((int)(Long(r[2]) ?? -1), (Long(r[3]) ?? 0) != 0, body));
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
                var sql = "SELECT l.id, " + ContentCol + " FROM line l" + ContentJoin
                    + " WHERE l.id IN (" + string.Join(",", chunk.Select((_, k) => "$" + (k + 1))) + ")";
                foreach (var r in Select(sql, chunk.Cast<object>().ToArray()))
                {
                    long id = Long(r[0])!.Value;
                    try { lines[id] = Text(id, r[1]); }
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
