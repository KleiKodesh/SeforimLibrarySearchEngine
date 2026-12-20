using System;
using System.Collections.Generic;
using System.Text;
using System.Threading;
using Microsoft.Data.Sqlite;
using SeforimSearch.Demo.Common;
using SeforimSearch.Demo.SeforimDb;

namespace SeforimSearch.Demo.SeforimDbFullTextSearch
{
    /// <summary>
    /// The seforim database, served to the FTS engine through its corpus seam
    /// (<see cref="IFtsCorpus"/>) — Core reads the lines, the engine indexes and searches them,
    /// and the engine's own built-in reader is never used.
    ///
    /// The engine is constructed as
    /// <c>Fts5SeforimIndex(indexPath, () => new SeforimDbFtsCorpus(dbPath))</c> and opens no
    /// content database of its own.
    ///
    /// ONE CONNECTION PER LEASE, ONE USER AT A TIME (concurrent searches must never share a
    /// connection). The database is kept OPEN across searches and batches: a
    /// <see cref="SeforimDbFtsCorpusPool"/> keeps <see cref="SeforimDbCorpusConnection"/>s
    /// (connection, schema probe, zstd dictionary, prepared statements) and hands each one out
    /// in a fresh lease, this class. The lease returns its connection EXACTLY ONCE (idempotent
    /// Dispose), refuses every call after that, and its lazy sequences are counted: a
    /// connection whose lease ends with a sequence still open (an abandoned enumerator) is
    /// closed instead of pooled, so nothing can keep a pooled connection busy. A corpus made
    /// with the public constructor owns a private connection, closed on Dispose.
    ///
    /// NOT part of <see cref="SeforimDbQueries"/>, although it reads the same file: that class
    /// opens a connection per method and returns lists, which is right for request/response
    /// queries and wrong for an indexing scan that streams millions of rows over one handle.
    /// Different lifetime, different class.
    /// </summary>
    public sealed class SeforimDbFtsCorpus : IDisposable
    {
        private readonly SeforimDbCorpusConnection _c;
        private readonly SeforimDbFtsCorpusPool? _pool;
        private int _disposed;

        /// <summary>A corpus over its own connection, closed on Dispose (no pool).</summary>
        public SeforimDbFtsCorpus(string databasePath) : this(new SeforimDbCorpusConnection(databasePath), null) { }

        internal SeforimDbFtsCorpus(SeforimDbCorpusConnection connection, SeforimDbFtsCorpusPool? pool)
        {
            _c = connection;
            _pool = pool;
        }

        /// <summary>The leased connection (tests: identity checks).</summary>
        internal SeforimDbCorpusConnection Connection => _c;

        private SeforimDbCorpusConnection C =>
            Volatile.Read(ref _disposed) == 0 ? _c : throw new ObjectDisposedException(nameof(SeforimDbFtsCorpus));

        /// <summary>Wraps a lazy sequence: counted open while enumerated (released in its
        /// finally), and every step checks the lease is still live.</summary>
        private IEnumerable<T> Guard<T>(IEnumerable<T> source)
        {
            var c = _c;
            Interlocked.Increment(ref c.OpenSequences); // counted BEFORE the live check below
            try
            {
                _ = C;
                using var items = source.GetEnumerator();
                while (true)
                {
                    _ = C; // checked BEFORE the step: a dead lease never touches the connection
                    if (!items.MoveNext()) break;
                    yield return items.Current;
                }
            }
            finally
            {
                Interlocked.Decrement(ref c.OpenSequences);
            }
        }

        public long CountDocuments() => C.CountDocuments();
        public long CountDocumentsUpTo(long upToId) => C.CountDocumentsUpTo(upToId);
        public string? GetDocumentText(long id) => C.GetDocumentText(id);
        public IEnumerable<(long Id, string Text)> ReadDocuments(int limit, CancellationToken ct = default) =>
            Guard(C.ReadDocuments(limit, ct));
        public IEnumerable<(long Id, string Text)> ReadDocumentsInResultOrder(long skip, CancellationToken ct = default) =>
            Guard(C.ReadDocumentsInResultOrder(skip, ct));
        public IEnumerable<(long Id, string Text, long BookId)> ReadDocumentsWithBookInResultOrder(long skip,
                                                                                               CancellationToken ct = default,
                                                                                               Action<long, long, Exception>? onBookError = null) =>
            Guard(C.ReadDocumentsWithBookInResultOrder(skip, ct, onBookError));
        public IEnumerable<(long Id, string Text)> ReadDocumentsAfter(long afterId, int limit = 0, CancellationToken ct = default) =>
            Guard(C.ReadDocumentsAfter(afterId, limit, ct));
        public IEnumerable<(long Id, string Text, string Title)> FetchDocuments(IEnumerable<long> ids) =>
            Guard(C.FetchDocuments(ids));
        public IEnumerable<(long Id, string Text, FtsDocumentPlacement Placement)> FetchPlacedDocuments(IEnumerable<long> ids) =>
            Guard(C.FetchPlacedDocuments(ids));
        public Dictionary<long, FtsDocumentPlacement> FetchPlacements(IReadOnlyList<long> ids) => C.FetchPlacements(ids);
        public Dictionary<long, (long First, long Count)> BookPositionRanges() => C.BookPositionRanges();

        /// <summary>The book ids in the index order (catalog order, each notes book after its
        /// book): the order a re-sort (<c>resort</c>) brings an existing index to.</summary>
        public List<long> CatalogBookOrder() => C.CatalogBookOrder();
        public Dictionary<long, long>? BookContentHashes() => C.BookContentHashes();
        public IEnumerable<(long Id, string Text)> ReadBookDocuments(long bookId, CancellationToken ct = default) =>
            Guard(C.ReadBookDocuments(bookId, ct));
        public long? PositionOfLine(long lineId, Dictionary<long, (long First, long Count)> books) =>
            C.PositionOfLine(lineId, books);
        public List<FtsSnippetText> FetchSnippetTexts(IReadOnlyList<long> lineIds, IReadOnlyCollection<long> shortLineIds) =>
            C.FetchSnippetTexts(lineIds, shortLineIds);

        /// <summary>How many lines per side a SHORT snippet's context reaches (same book only;
        /// Core's SeforimDbFtsCorpus.SnippetNeighbourLineRadius).</summary>
        public const int SnippetNeighbourLineRadius = SeforimDbFtsSnippets.NeighbourLineRadius;
        public IDictionary<long, (string Previous, string Next)> FetchNeighbourText(IReadOnlyList<long> ids, int radius) =>
            C.FetchNeighbourText(ids, radius);

        /// <summary>Ends the lease, once: the connection goes back to the pool (kept open) or
        /// is closed (no pool, pool full / disposed, file changed, or a sequence of this lease
        /// was left open). A second Dispose does nothing.</summary>
        public void Dispose()
        {
            if (Interlocked.Exchange(ref _disposed, 1) != 0) return;
            if (_pool != null && _pool.Return(_c)) return;
            _c.Close();
        }
    }

    /// <summary>One open seforim.db: connection, schema, codec and prepared statements. Used
    /// by one lease at a time; the pool keeps it between leases.</summary>
    internal sealed class SeforimDbCorpusConnection
    {
        /// <summary>SQLite's default variable limit is 999; staying under it caps the IN-lists.
        /// How many ids a fetch is asked for at a time is the CALLER's decision (the searcher's
        /// batch plan); this only splits a request that would not fit one statement.</summary>
        private const int SqliteInListChunkSize = 999;

        private readonly SqliteConnection _connection;

        /// <summary>
        /// The database's shape, and the decoder for its line text. Held for the life of this
        /// corpus because it owns ONE connection used for the whole indexing scan: probing the
        /// schema once and loading the zstd dictionary once is the point, over millions of rows.
        /// Both are read-only after construction, matching this class's single-threaded use.
        /// </summary>
        private readonly SeforimDbSchema _schema;
        private readonly SeforimDbLineContentCodec _codec;

        /// <summary>The database has a <c>line_note</c> table (Otzaria schema 7): each book with
        /// footnotes gets a virtual notes book right after it (<see cref="SeforimDbNoteIds"/>,
        /// issue #13). False = every read is exactly as before. (Core 02236a02.)</summary>
        private readonly bool _hasNotes;

        /// <summary>The database file's stamp when it was opened (the pool drops a stale
        /// connection), and how many lazy sequences are open on it (see the lease's Guard).</summary>
        internal readonly SeforimDbFileStamp Stamp;
        internal int OpenSequences;

        /// <summary>Prepared statements kept with the connection, by SQL text (the IN-list
        /// statements differ only by their chunk size). A statement in use (a lazy sequence
        /// still reading it) is not handed out twice: the caller gets a one-off instead.</summary>
        private readonly Dictionary<string, (SqliteCommand Command, string[] Names)> _statements =
            new Dictionary<string, (SqliteCommand, string[])>();
        private readonly HashSet<SqliteCommand> _busy = new HashSet<SqliteCommand>();

        public SeforimDbCorpusConnection(string databasePath)
        {
            Stamp = SeforimDbFileStamp.Of(databasePath);
            _connection = SqliteConnectionFactory.OpenCorpusRead(databasePath);
            _schema = SeforimDbSchema.ForDatabase(_connection, databasePath);
            _codec = SeforimDbLineContentCodec.Create(_connection);
            _hasNotes = SeforimDbSchema.TableExists(_connection, "line_note");

            // Scan tuning on top of the standard corpus-read policy, per connection: an index
            // build reads every line of a multi-gigabyte file in one pass, which earns a bigger
            // page cache than the request/response reads get, and temp_store=MEMORY keeps the
            // neighbour self-join's transient structures off disk. Matches the built-in reader.
            // (The full build's scan itself drops to a 2 MB cache and no mmap for its duration:
            // see ReadDocumentsWithBookInResultOrder.)
            using var command = _connection.CreateCommand();
            command.CommandText =
                "PRAGMA cache_size=-65536;" +   // up to 64 MB page cache
                "PRAGMA temp_store=MEMORY;";
            command.ExecuteNonQuery();
            _dataVersion = ReadDataVersion();
        }

        /// <summary>`PRAGMA data_version` when this connection was opened: it changes when
        /// another connection commits, including a WAL write that leaves the main file's stamp
        /// alone (a new zstd dictionary, a schema change). The pool checks it on every rent and
        /// reopens, so the schema probe and the codec are rebuilt (issue #8).</summary>
        private readonly long _dataVersion;

        private long ReadDataVersion()
        {
            using var command = _connection.CreateCommand();
            command.CommandText = "PRAGMA data_version";
            return Convert.ToInt64(command.ExecuteScalar());
        }

        /// <summary>True when another connection committed since this one was opened (or the
        /// check itself fails): the pool then closes it instead of handing it out.</summary>
        internal bool DatabaseChanged()
        {
            try { return ReadDataVersion() != _dataVersion; }
            catch (SqliteException) { return true; }
        }

        public long CountDocuments()
        {
            using var command = _connection.CreateCommand();
            command.CommandText = SeforimDbSqlStrings.FtsCountLines;
            long lines = (long)command.ExecuteScalar()!;
            if (!_hasNotes) return lines;
            command.CommandText = SeforimDbSqlStrings.FtsCountNotes;
            return lines + (long)command.ExecuteScalar()!;
        }

        public long CountDocumentsUpTo(long upToId)
        {
            using var command = _connection.CreateCommand();
            command.CommandText = SeforimDbSqlStrings.FtsCountLinesUpTo;
            command.Parameters.AddWithValue("@id", upToId);
            return (long)command.ExecuteScalar()!;
        }

        public string? GetDocumentText(long id)
        {
            if (_hasNotes && SeforimDbNoteIds.IsVirtual(id))
            {
                foreach (var note in FetchNotes(new[] { id })) return DecodeNote(note.Body, id);
                return null;
            }
            using var command = _connection.CreateCommand();
            command.CommandText = SeforimDbSqlStrings.FtsGetLineContent(_schema);
            command.Parameters.AddWithValue("@id", id);
            return _codec.Decode(command.ExecuteScalar(), id);
        }

        public IEnumerable<(long Id, string Text)> ReadDocuments(int limit, CancellationToken ct = default)
        {
            using var command = _connection.CreateCommand();
            command.CommandText = SeforimDbSqlStrings.FtsReadLines(_schema, limit > 0);
            if (limit > 0) command.Parameters.AddWithValue("@lim", limit);

            using var reader = command.ExecuteReader();
            while (reader.Read())
            {
                ct.ThrowIfCancellationRequested();
                yield return (reader.GetInt64(0), _codec.DecodeColumnOrEmpty(reader, 1, reader.GetInt64(0)));
            }
        }

        /// <summary>
        /// Every line in the order the app shows the library: books in catalog tree order
        /// (<see cref="SeforimDbBookTreeOrder"/>, the frontend's treeOrder), each book's lines
        /// in reading order — so the full-text index stores, and returns, lines in that order.
        /// Lines of a book the catalog does not list (none in the shipped databases) follow at
        /// the end, by book id, so every line is indexed exactly once. <paramref name="skip"/>
        /// counts lines in this order: whole books are skipped by their line counts.
        /// </summary>
        public IEnumerable<(long Id, string Text)> ReadDocumentsInResultOrder(long skip, CancellationToken ct = default)
        {
            foreach (var d in ReadDocumentsWithBookInResultOrder(skip, ct))
                yield return (d.Id, d.Text);
        }

        /// <summary><see cref="ReadDocumentsInResultOrder"/> plus each line's book id, which the
        /// engine index keeps for filtered search by book (the only placement it stores; the
        /// loop already reads book by book, so this costs no extra query). Not in Core: FtsLib
        /// stored no book id.
        /// <paramref name="onBookError"/> (null = a read error ends the scan, as before): a book whose
        /// lines cannot be read or decoded is reported as (book id, lines of it not yielded, error)
        /// and the scan goes on with the next book. Errors outside a book's own read (the catalog
        /// pass, cancellation) still end the scan.</summary>
        public IEnumerable<(long Id, string Text, long BookId)> ReadDocumentsWithBookInResultOrder(long skip,
                                                                                               CancellationToken ct = default,
                                                                                               Action<long, long, Exception>? onBookError = null)
        {
            // The guard, once per build: an id the notes encoding cannot hold fails the build
            // here, naming it, instead of colliding silently.
            if (_hasNotes) SeforimDbNoteIds.EnsureRepresentable(_connection);
            var (bookOrder, lineCounts) = BooksInResultOrder();

            // The full scan reads every line once, in order: a page cache and a mapped
            // window only add resident memory (each page is read once). A 2 MB cache and no
            // mmap for the scan's duration cut the index build's peak with no time cost
            // (memexp run 46315698852); the connection's own settings come back after it.
            // Build A/B only: SEFORIM_EXP_LEGACY_BUILD=1 keeps them.
            string? lv = Environment.GetEnvironmentVariable("SEFORIM_EXP_LEGACY_BUILD");
            bool lean = string.IsNullOrEmpty(lv) || lv == "0";
            if (lean) Pragma("PRAGMA cache_size=-2048;PRAGMA mmap_size=0;");
            try
            {
                using var command = _connection.CreateCommand();
                command.CommandText = SeforimDbSqlStrings.FtsReadBookLines(_schema);
                var pBook = command.Parameters.Add("@b", SqliteType.Integer);
                var pSkip = command.Parameters.Add("@skip", SqliteType.Integer);
                using var notes = _connection.CreateCommand();
                notes.CommandText = SeforimDbSqlStrings.FtsReadBookNotes;
                var pNotesBook = notes.Parameters.Add("@b", SqliteType.Integer);
                var pNotesSkip = notes.Parameters.Add("@skip", SqliteType.Integer);
                foreach (long bookId in bookOrder)
                {
                    long lines = lineCounts[bookId];
                    if (skip >= lines) { skip -= lines; continue; }
                    // lines of this book not yielded yet (a resume starts mid-book)
                    long left = lines - skip;
                    bool isNotes = SeforimDbNoteIds.TryDecodeBook(bookId, out long sourceBookId);
                    // A notes book: the source book's notes in source order, the body alone
                    // (the engine gives a note its anchor line's section, from the id).
                    var cmd = isNotes ? notes : command;
                    (isNotes ? pNotesBook : pBook).Value = isNotes ? sourceBookId : bookId;
                    (isNotes ? pNotesSkip : pSkip).Value = skip;
                    skip = 0;
                    SqliteDataReader? reader = null;
                    try
                    {
                        while (true)
                        {
                            (long Id, string Text, long BookId) row;
                            try
                            {
                                reader ??= cmd.ExecuteReader();
                                if (!reader.Read()) break;
                                ct.ThrowIfCancellationRequested();
                                if (isNotes)
                                {
                                    long id = SeforimDbNoteIds.EncodeLine(reader.GetInt64(0), reader.GetInt64(1));
                                    row = (id, DecodeNoteForSearch(reader.IsDBNull(2) ? null : reader.GetValue(2), id), bookId);
                                }
                                else
                                {
                                    long lineId = reader.GetInt64(0);
                                    row = (lineId, DecodeForSearch(reader, 1, lineId), bookId);
                                }
                            }
                            catch (Exception e) when (onBookError != null && !(e is OperationCanceledException))
                            {
                                // this book only: report it and go on with the next one
                                onBookError!(bookId, Math.Max(0, left), e);
                                break;
                            }
                            left--;
                            yield return row;
                        }
                    }
                    finally { reader?.Dispose(); }
                }
            }
            finally
            {
                if (lean) Pragma(ScanCacheRestore + SqliteConnectionFactory.CorpusMmapPragma);
            }
        }

        /// <summary>The scan cache of <see cref="SeforimDbCorpusConnection(string)"/>, restored after a full scan.</summary>
        private const string ScanCacheRestore = "PRAGMA cache_size=-65536;";

        private void Pragma(string sql)
        {
            using var c = _connection.CreateCommand();
            c.CommandText = sql;
            c.ExecuteNonQuery();
        }

        /// <summary>One book's documents as <see cref="ReadDocumentsWithBookInResultOrder"/> reads
        /// them (a notes book id reads its source book's notes), for the per-book index update
        /// (issue #29): the book's lines in reading order, no catalog pass. Not in Core.</summary>
        public IEnumerable<(long Id, string Text)> ReadBookDocuments(long bookId, CancellationToken ct = default)
        {
            if (SeforimDbNoteIds.TryDecodeBook(bookId, out long sourceBookId))
            {
                if (!_hasNotes) yield break;
                using var notes = _connection.CreateCommand();
                notes.CommandText = SeforimDbSqlStrings.FtsReadBookNotes;
                notes.Parameters.AddWithValue("@b", sourceBookId);
                notes.Parameters.AddWithValue("@skip", 0L);
                using var noteReader = notes.ExecuteReader();
                while (noteReader.Read())
                {
                    ct.ThrowIfCancellationRequested();
                    long id = SeforimDbNoteIds.EncodeLine(noteReader.GetInt64(0), noteReader.GetInt64(1));
                    yield return (id, DecodeNoteForSearch(noteReader.IsDBNull(2) ? null : noteReader.GetValue(2), id));
                }
                yield break;
            }
            using var command = _connection.CreateCommand();
            command.CommandText = SeforimDbSqlStrings.FtsReadBookLines(_schema);
            command.Parameters.AddWithValue("@b", bookId);
            command.Parameters.AddWithValue("@skip", 0L);
            using var reader = command.ExecuteReader();
            while (reader.Read())
            {
                ct.ThrowIfCancellationRequested();
                long lineId = reader.GetInt64(0);
                yield return (lineId, DecodeForSearch(reader, 1, lineId));
            }
        }

        public IEnumerable<(long Id, string Text)> ReadDocumentsAfter(long afterId, int limit = 0, CancellationToken ct = default)
        {
            using var command = _connection.CreateCommand();
            command.CommandText = SeforimDbSqlStrings.FtsReadLinesAfter(_schema, limit > 0);
            command.Parameters.AddWithValue("@after", afterId);
            if (limit > 0) command.Parameters.AddWithValue("@lim", limit);

            using var reader = command.ExecuteReader();
            while (reader.Read())
            {
                ct.ThrowIfCancellationRequested();
                yield return (reader.GetInt64(0), _codec.DecodeColumnOrEmpty(reader, 1, reader.GetInt64(0)));
            }
        }

        /// <summary>Search-result content without placement - the plain corpus seam, and the
        /// searcher's verification fetch: id and text only, by primary key from the table that
        /// holds the text (<see cref="SeforimDbSqlStrings.FtsFetchLines"/>). The Title slot is
        /// left empty on purpose: Core enriches hits with their book ID instead and never reads
        /// the engine's title.</summary>
        public IEnumerable<(long Id, string Text, string Title)> FetchDocuments(IEnumerable<long> ids)
        {
            var chunk = new List<long>(SqliteInListChunkSize);
            List<long>? noteIds = null;

            foreach (long id in ids)
            {
                if (_hasNotes && SeforimDbNoteIds.IsVirtual(id)) { (noteIds ??= new List<long>()).Add(id); continue; }
                chunk.Add(id);
                if (chunk.Count == SqliteInListChunkSize)
                {
                    foreach (var row in FetchTextChunk(chunk)) yield return row;
                    chunk.Clear();
                }
            }

            if (chunk.Count > 0)
                foreach (var row in FetchTextChunk(chunk)) yield return row;

            if (noteIds != null)
                foreach (var note in FetchNotes(noteIds))
                    yield return (note.Id, DecodeNoteForSearch(note.Body, note.Id), "");
        }

        private IEnumerable<(long Id, string Text, string Title)> FetchTextChunk(List<long> ids)
        {
            var (command, parameterNames, cached) =
                Statement(SeforimDbSqlStrings.FtsFetchLines(_schema, ids.Count), ids.Count);
            try
            {
                for (int i = 0; i < ids.Count; i++)
                    command.Parameters[parameterNames[i]].Value = ids[i];

                using var reader = command.ExecuteReader();
                while (reader.Read())
                    yield return (reader.GetInt64(0), DecodeForSearch(reader, 1, reader.GetInt64(0)), "");
            }
            finally
            {
                Release(command, cached);
            }
        }

        /// <summary>
        /// The books in result order with their line counts: the one definition of the index
        /// order, read by the build (<see cref="ReadDocumentsWithBookInResultOrder"/>) and by
        /// <see cref="BookPositionRanges"/>, so the two can never disagree. (Core 277de7a9.)
        /// </summary>
        private (List<long> BookOrder, Dictionary<long, long> LineCounts) BooksInResultOrder()
            => BooksInResultOrderCore();

        /// <summary>The book ids in the index order (see <see cref="SeforimDbFtsCorpus.CatalogBookOrder"/>).</summary>
        public List<long> CatalogBookOrder() => BooksInResultOrderCore().BookOrder;

        private (List<long> BookOrder, Dictionary<long, long> LineCounts) BooksInResultOrderCore()
        {
            var treeOrder = SeforimDbBookTreeOrder.Load(_connection);

            var lineCounts = new Dictionary<long, long>();
            using (var count = _connection.CreateCommand())
            {
                count.CommandText = SeforimDbSqlStrings.FtsLineCountsByBook;
                using var r = count.ExecuteReader();
                while (r.Read()) lineCounts[r.GetInt64(0)] = r.GetInt64(1);
            }

            var bookOrder = new List<long>(lineCounts.Keys);
            bookOrder.Sort((a, b) =>
            {
                bool hasA = TreeRank(treeOrder, a, out int rankA), hasB = TreeRank(treeOrder, b, out int rankB);
                if (hasA != hasB) return hasA ? -1 : 1;
                return hasA ? rankA.CompareTo(rankB) : a.CompareTo(b);
            });
            if (!_hasNotes) return (bookOrder, lineCounts);

            // Each book with notes is followed by its notes book (issue #13).
            var noteCounts = new Dictionary<long, long>();
            using (var count = _connection.CreateCommand())
            {
                count.CommandText = SeforimDbSqlStrings.FtsNoteCountsByBook;
                using var r = count.ExecuteReader();
                while (r.Read()) noteCounts[r.GetInt64(0)] = r.GetInt64(1);
            }
            if (noteCounts.Count == 0) return (bookOrder, lineCounts);
            var withNotes = new List<long>(bookOrder.Count + noteCounts.Count);
            foreach (long bookId in bookOrder)
            {
                withNotes.Add(bookId);
                if (!noteCounts.TryGetValue(bookId, out long notes)) continue;
                long notesBook = SeforimDbNoteIds.EncodeBook(bookId);
                withNotes.Add(notesBook);
                lineCounts[notesBook] = notes;
            }
            return (withNotes, lineCounts);
        }

        /// <summary>A book's catalog rank; false when the catalog does not list it (the catalog
        /// keys real book ids as int; a larger id is unlisted).</summary>
        private static bool TreeRank(Dictionary<int, int> treeOrder, long bookId, out int rank)
        {
            rank = 0;
            return bookId >= 0 && bookId <= int.MaxValue && treeOrder.TryGetValue((int)bookId, out rank);
        }

        /// <summary>Each book's <c>book.contentHash</c> (Otzaria's per-book change stamp; a NULL
        /// reads as 0), for the per-book index update (issue #29). Null when the column is missing
        /// (a database without it can only be rebuilt whole). Not in Core.</summary>
        public Dictionary<long, long>? BookContentHashes()
        {
            if (!SeforimDbSchema.ColumnExists(_connection, "book", "contentHash")) return null;
            var hashes = new Dictionary<long, long>();
            using var command = _connection.CreateCommand();
            command.CommandText = "SELECT id, contentHash FROM book";
            using var reader = command.ExecuteReader();
            while (reader.Read()) hashes[reader.GetInt64(0)] = reader.IsDBNull(1) ? 0 : reader.GetInt64(1);
            return hashes;
        }

        /// <summary>
        /// Each book's run of index positions: books in result order, a book's lines in reading
        /// order, so a book is the contiguous run [First, First + Count - 1]. Positions are
        /// FtsLib's (its rowid, from 1), as Core; the engine's own positions are these minus one
        /// (TantivySeforimIndex.Search converts). (Core 277de7a9.)
        /// </summary>
        public Dictionary<long, (long First, long Count)> BookPositionRanges()
        {
            var (bookOrder, lineCounts) = BooksInResultOrder();
            var ranges = new Dictionary<long, (long First, long Count)>(bookOrder.Count);
            long next = 1;
            foreach (long bookId in bookOrder)
            {
                long count = lineCounts[bookId];
                ranges[bookId] = (next, count);
                next += count;
            }
            return ranges;
        }

        /// <summary>
        /// A line's index position (<see cref="BookPositionRanges"/>: the book's first position
        /// plus the line's rank in the book). Two primary-key / index reads. Null for a line that
        /// no longer exists or a book the ranges do not hold. (Core 277de7a9.)
        /// </summary>
        public long? PositionOfLine(long lineId, Dictionary<long, (long First, long Count)> books)
        {
            if (SeforimDbNoteIds.TryDecodeLine(lineId, out long sourceLineId, out int noteIndex))
            {
                foreach (var note in FetchNotes(new[] { lineId }))
                {
                    if (!books.TryGetValue(SeforimDbNoteIds.EncodeBook(note.BookId), out var notesBook)) return null;
                    using var rankCommand = _connection.CreateCommand();
                    rankCommand.CommandText = SeforimDbSqlStrings.FtsNoteRankInBook;
                    rankCommand.Parameters.AddWithValue("@b", note.BookId);
                    rankCommand.Parameters.AddWithValue("@li", note.LineIndex);
                    rankCommand.Parameters.AddWithValue("@id", sourceLineId);
                    rankCommand.Parameters.AddWithValue("@ni", noteIndex);
                    long noteRank = (long)rankCommand.ExecuteScalar()!;
                    return noteRank < notesBook.Count ? notesBook.First + noteRank : null;
                }
                return null;
            }
            var placement = FetchPlacements(new[] { lineId });
            if (!placement.TryGetValue(lineId, out var at) || !books.TryGetValue(at.BookId, out var book)) return null;
            using var command = _connection.CreateCommand();
            command.CommandText = SeforimDbSqlStrings.FtsLineRankInBook;
            command.Parameters.AddWithValue("@b", at.BookId);
            command.Parameters.AddWithValue("@li", at.LineIndex);
            command.Parameters.AddWithValue("@id", lineId);
            long rank = (long)command.ExecuteScalar()!;
            return rank < book.Count ? book.First + rank : null;
        }

        /// <summary>
        /// The placement (book id, lineIndex) of each line, no text - what the
        /// searcher reads AFTER verification, for the hits that passed
        /// (<see cref="SeforimDbSqlStrings.FtsFetchPlacements"/>). An id with no line is absent.
        /// </summary>
        public Dictionary<long, FtsDocumentPlacement> FetchPlacements(IReadOnlyList<long> ids)
        {
            var placements = new Dictionary<long, FtsDocumentPlacement>(ids?.Count ?? 0);
            if (ids == null || ids.Count == 0) return placements;

            // A note is placed in its notes book; lineIndex = its source line's.
            if (_hasNotes)
            {
                List<long>? noteIds = null, realIds = null;
                foreach (long id in ids)
                    if (SeforimDbNoteIds.IsVirtual(id)) (noteIds ??= new List<long>()).Add(id);
                    else (realIds ??= new List<long>()).Add(id);
                if (noteIds != null)
                {
                    foreach (var note in FetchNotes(noteIds))
                        placements[note.Id] = new FtsDocumentPlacement(SeforimDbNoteIds.EncodeBook(note.BookId), note.LineIndex);
                    ids = realIds ?? (IReadOnlyList<long>)Array.Empty<long>();
                    if (ids.Count == 0) return placements;
                }
            }

            for (int start = 0; start < ids.Count; start += SqliteInListChunkSize)
            {
                int count = Math.Min(SqliteInListChunkSize, ids.Count - start);
                var (command, parameterNames, cached) =
                    Statement(SeforimDbSqlStrings.FtsFetchPlacements(_schema, count), count);
                try
                {
                    for (int i = 0; i < count; i++)
                        command.Parameters[parameterNames[i]].Value = ids[start + i];

                    using var reader = command.ExecuteReader();
                    while (reader.Read())
                        placements[reader.GetInt64(0)] = new FtsDocumentPlacement(
                            bookId: reader.IsDBNull(1) ? 0 : reader.GetInt64(1),
                            lineIndex: reader.IsDBNull(2) ? 0 : reader.GetInt32(2));
                }
                finally
                {
                    Release(command, cached);
                }
            }
            return placements;
        }

        /// <summary>Search-result content plus each line's placement (book id, lineIndex),
        /// from the one `line` row the content fetch reads - what lets the
        /// searcher finish a hit without a second query. See
        /// <see cref="SeforimDbSqlStrings.FtsFetchPlacedLines"/>.</summary>
        public IEnumerable<(long Id, string Text, FtsDocumentPlacement Placement)> FetchPlacedDocuments(IEnumerable<long> ids)
        {
            var chunk = new List<long>(SqliteInListChunkSize);
            List<long>? noteIds = null;

            foreach (long id in ids)
            {
                if (_hasNotes && SeforimDbNoteIds.IsVirtual(id)) { (noteIds ??= new List<long>()).Add(id); continue; }
                chunk.Add(id);
                if (chunk.Count == SqliteInListChunkSize)
                {
                    foreach (var row in FetchPlacedChunk(chunk)) yield return row;
                    chunk.Clear();
                }
            }

            if (chunk.Count > 0)
                foreach (var row in FetchPlacedChunk(chunk)) yield return row;

            if (noteIds != null)
                foreach (var note in FetchNotes(noteIds))
                    yield return (note.Id, DecodeNoteForSearch(note.Body, note.Id),
                                  new FtsDocumentPlacement(SeforimDbNoteIds.EncodeBook(note.BookId), note.LineIndex));
        }

        private IEnumerable<(long Id, string Text, FtsDocumentPlacement Placement)> FetchPlacedChunk(List<long> ids)
        {
            var (command, parameterNames, cached) =
                Statement(SeforimDbSqlStrings.FtsFetchPlacedLines(_schema, ids.Count), ids.Count);
            try
            {
                for (int i = 0; i < ids.Count; i++)
                    command.Parameters[parameterNames[i]].Value = ids[i];

                using var reader = command.ExecuteReader();
                while (reader.Read())
                {
                    var placement = new FtsDocumentPlacement(
                        bookId: reader.IsDBNull(2) ? 0 : reader.GetInt64(2),
                        lineIndex: reader.IsDBNull(3) ? 0 : reader.GetInt32(3));
                    yield return (reader.GetInt64(0), DecodeForSearch(reader, 1, reader.GetInt64(0)), placement);
                }
            }
            finally
            {
                Release(command, cached);
            }
        }

        /// <summary>The prepared statement for <paramref name="sql"/> with @p0..@p(n-1), kept
        /// with the connection; a one-off (cached = false) while the kept one is in use.</summary>
        private (SqliteCommand Command, string[] Names, bool Cached) Statement(string sql, int parameterCount)
        {
            if (!_statements.TryGetValue(sql, out var entry))
            {
                var command = _connection.CreateCommand();
                command.CommandText = sql;
                entry = (command, AddChunkParameters(command, parameterCount));
                _statements[sql] = entry;
            }
            if (_busy.Add(entry.Command)) return (entry.Command, entry.Names, true);
            var oneOff = _connection.CreateCommand();
            oneOff.CommandText = sql;
            return (oneOff, AddChunkParameters(oneOff, parameterCount), false);
        }

        private void Release(SqliteCommand command, bool cached)
        {
            if (cached) _busy.Remove(command);
            else command.Dispose();
        }

        /// <summary>
        /// Core's FetchSnippetTexts: the snippet texts of the given lines, ONE statement per
        /// chunk (<see cref="SeforimDbSqlStrings.FtsFetchSnippetLines"/>): every line's own
        /// text, and for the lines in <paramref name="shortLineIds"/> also their non-empty
        /// same-book neighbours within <see cref="SeforimDbFtsCorpus.SnippetNeighbourLineRadius"/>,
        /// each side joined by single spaces in document order. A line with no text row is
        /// absent. A short id need not also appear in <paramref name="lineIds"/>.
        /// </summary>
        public List<FtsSnippetText> FetchSnippetTexts(IReadOnlyList<long> lineIds, IReadOnlyCollection<long> shortLineIds)
        {
            var shortSet = new HashSet<long>(shortLineIds);
            var plain = new List<long>(lineIds.Count);
            foreach (long id in lineIds) if (!shortSet.Contains(id)) plain.Add(id);
            var shortIds = new List<long>(shortSet);

            var texts = new Dictionary<long, string>(plain.Count + shortIds.Count);
            var unreadable = new HashSet<long>();

            // A note's snippet is its text alone: no neighbour context (issue #13).
            List<long>? noteIds = null;
            if (_hasNotes)
            {
                foreach (long id in plain) if (SeforimDbNoteIds.IsVirtual(id)) (noteIds ??= new List<long>()).Add(id);
                foreach (long id in shortIds) if (SeforimDbNoteIds.IsVirtual(id)) (noteIds ??= new List<long>()).Add(id);
                if (noteIds != null)
                {
                    plain.RemoveAll(SeforimDbNoteIds.IsVirtual);
                    shortIds.RemoveAll(SeforimDbNoteIds.IsVirtual);
                    foreach (var note in FetchNotes(noteIds))
                        texts[note.Id] = DecodeNoteForSearch(note.Body, note.Id, unreadable);
                }
            }
            var before = new Dictionary<long, SortedList<int, string>>();
            var after = new Dictionary<long, SortedList<int, string>>();

            // One chunk stays under SQLite's 999 variables (@radius is one more).
            const int perStatement = SqliteInListChunkSize - 1;
            int p = 0, q = 0;
            while (p < plain.Count || q < shortIds.Count)
            {
                int plainCount = Math.Min(perStatement, plain.Count - p);
                int shortCount = Math.Min(perStatement - plainCount, shortIds.Count - q);
                using var command = _connection.CreateCommand();
                command.CommandText = SeforimDbSqlStrings.FtsFetchSnippetLines(_schema, plainCount, shortCount);
                for (int i = 0; i < plainCount; i++) command.Parameters.AddWithValue("@p" + i, plain[p + i]);
                for (int i = 0; i < shortCount; i++) command.Parameters.AddWithValue("@s" + i, shortIds[q + i]);
                if (shortCount > 0) command.Parameters.AddWithValue("@radius", SeforimDbFtsCorpus.SnippetNeighbourLineRadius);
                p += plainCount;
                q += shortCount;

                using var reader = command.ExecuteReader();
                while (reader.Read())
                {
                    long id = reader.GetInt64(0);
                    int delta = reader.GetInt32(1);
                    // A neighbour that cannot be read is context only: it is left out, and
                    // only the matched line itself is reported unreadable.
                    string text = delta == 0
                        ? DecodeForSearch(reader, 2, id, unreadable, alwaysLenient: true)
                        : DecodeForSearch(reader, 2, -1, null, alwaysLenient: true);
                    if (delta == 0) { texts[id] = text; continue; }
                    if (text.Length == 0) continue;   // empty neighbours are skipped, not joined
                    var side = delta < 0 ? before : after;
                    if (!side.TryGetValue(id, out var parts)) side[id] = parts = new SortedList<int, string>();
                    parts[delta] = text;
                }
            }

            var result = new List<FtsSnippetText>(texts.Count);
            foreach (var entry in texts)
            {
                result.Add(new FtsSnippetText
                {
                    LineId = entry.Key,
                    Text = entry.Value,
                    Before = before.TryGetValue(entry.Key, out var b) ? string.Join(" ", b.Values) : "",
                    After = after.TryGetValue(entry.Key, out var a) ? string.Join(" ", a.Values) : "",
                    Unreadable = unreadable.Contains(entry.Key),
                });
            }
            return result;
        }

        public IDictionary<long, (string Previous, string Next)> FetchNeighbourText(
            IReadOnlyList<long> ids, int radius)
        {
            var neighbours = new Dictionary<long, (string Previous, string Next)>(ids?.Count ?? 0);
            foreach (var entry in FetchNeighbourLines(ids, radius))
                neighbours[entry.Key] = (entry.Value.Previous, entry.Value.Next);
            return neighbours;
        }

        /// <summary>
        /// <see cref="FetchNeighbourText"/> plus WHICH lines each side was joined from, in the
        /// same document order. Empty neighbour lines are skipped on both counts, so joining
        /// the ids' texts with single spaces reproduces <c>Previous</c> / <c>Next</c>. One
        /// self-join per chunk of ids; the searcher no longer uses this — it serves its short
        /// snippet context (that is <see cref="FetchSnippetTexts"/>) — so it only backs the
        /// plain corpus seam.
        /// </summary>
        private IDictionary<long, SeforimDbFtsNeighbourLines> FetchNeighbourLines(
            IReadOnlyList<long>? ids, int radius)
        {
            var neighbours = new Dictionary<long, SeforimDbFtsNeighbourLines>(ids?.Count ?? 0);
            if (ids == null || ids.Count == 0 || radius <= 0) return neighbours;

            // Neighbour lines per matched id, keyed by their lineIndex delta, so each side joins
            // back in document order: previous = negative deltas ascending, next = positive.
            var previousParts = new Dictionary<long, SortedList<int, (long Id, string Text)>>();
            var nextParts = new Dictionary<long, SortedList<int, (long Id, string Text)>>();

            using (var command = _connection.CreateCommand())
            {
                string[] parameterNames = AddChunkParameters(command, SqliteInListChunkSize);
                command.Parameters.AddWithValue("@radius", radius);

                for (int start = 0; start < ids.Count; start += SqliteInListChunkSize)
                {
                    int count = Math.Min(SqliteInListChunkSize, ids.Count - start);
                    command.CommandText = SeforimDbSqlStrings.FtsFetchNeighborLines(_schema, count);
                    for (int i = 0; i < count; i++)
                        command.Parameters[parameterNames[i]].Value = ids[start + i];

                    using var reader = command.ExecuteReader();
                    while (reader.Read())
                    {
                        long matchedId = reader.GetInt64(0);
                        int delta = reader.GetInt32(1);
                        string text = _codec.DecodeColumnOrEmpty(reader, 2, reader.GetInt64(3));
                        if (text.Length == 0) continue;
                        long neighbourId = reader.GetInt64(3);

                        var side = delta < 0 ? previousParts : nextParts;
                        if (!side.TryGetValue(matchedId, out var parts))
                            side[matchedId] = parts = new SortedList<int, (long, string)>();
                        parts[delta] = (neighbourId, text);
                    }
                }
            }

            foreach (long id in ids)
            {
                var entry = new SeforimDbFtsNeighbourLines();
                if (previousParts.TryGetValue(id, out var p)) Collect(p, entry.PreviousIds, out entry.Previous);
                if (nextParts.TryGetValue(id, out var n)) Collect(n, entry.NextIds, out entry.Next);
                if (entry.Previous.Length > 0 || entry.Next.Length > 0) neighbours[id] = entry;
            }

            return neighbours;

            static void Collect(SortedList<int, (long Id, string Text)> parts, List<long> idsOut, out string joined)
            {
                var texts = new List<string>(parts.Count);
                foreach (var part in parts.Values)
                {
                    idsOut.Add(part.Id);
                    texts.Add(part.Text);
                }
                joined = string.Join(" ", texts);
            }
        }

        /// <summary>
        /// The notes behind the given virtual line ids, with their source placement (book id,
        /// lineIndex) and RAW body; the caller decodes. A note with no row (or no line row) is
        /// absent. One statement per chunk of distinct source lines. (Core 02236a02.)
        /// </summary>
        private IEnumerable<(long Id, object? Body, long BookId, int LineIndex)> FetchNotes(IEnumerable<long> virtualIds)
        {
            if (!_hasNotes) yield break;
            var wanted = new HashSet<long>();
            var sourceLines = new List<long>();
            var seenLines = new HashSet<long>();
            foreach (long id in virtualIds)
            {
                if (!SeforimDbNoteIds.TryDecodeLine(id, out long lineId, out _) || !wanted.Add(id)) continue;
                if (seenLines.Add(lineId)) sourceLines.Add(lineId);
            }
            for (int start = 0; start < sourceLines.Count; start += SqliteInListChunkSize)
            {
                int count = Math.Min(SqliteInListChunkSize, sourceLines.Count - start);
                using var command = _connection.CreateCommand();
                command.CommandText = SeforimDbSqlStrings.FtsFetchNotes(count);
                for (int i = 0; i < count; i++) command.Parameters.AddWithValue("@p" + i, sourceLines[start + i]);
                using var reader = command.ExecuteReader();
                while (reader.Read())
                {
                    long lineId = reader.GetInt64(0), noteIndex = reader.GetInt64(1);
                    if (lineId < 0 || lineId > SeforimDbNoteIds.MaxSourceLineId || noteIndex < 0 || noteIndex > SeforimDbNoteIds.MaxNoteIndex) continue;
                    long id = SeforimDbNoteIds.EncodeLine(lineId, noteIndex);
                    if (!wanted.Contains(id)) continue;
                    yield return (id, reader.IsDBNull(2) ? null : reader.GetValue(2),
                                  reader.IsDBNull(3) ? 0 : reader.GetInt64(3), reader.IsDBNull(4) ? 0 : reader.GetInt32(4));
                }
            }
        }

        /// <summary>A note body, strict (the index build): an undecodable body throws an error
        /// naming the note and its line.</summary>
        private string DecodeNote(object? body, long virtualId)
        {
            try { return _codec.Decode(body) ?? string.Empty; }
            catch (SeforimDbContentCodecException exception)
            {
                SeforimDbNoteIds.TryDecodeLine(virtualId, out long lineId, out int noteIndex);
                throw new SeforimDbContentCodecException("Note " + noteIndex + " of line " + lineId + ": " + exception.Message);
            }
        }

        /// <summary>
        /// A line's text on the SEARCH path. Inside a search's
        /// <see cref="SeforimDbFtsUnreadableRows"/> scope (or with <paramref name="alwaysLenient"/>)
        /// an undecodable row reads as empty and is recorded with its id (in the scope and in
        /// <paramref name="unreadable"/>); otherwise it throws, naming the line (issue #8).
        /// </summary>
        private string DecodeForSearch(SqliteDataReader reader, int ordinal, long lineId,
                                       HashSet<long>? unreadable = null, bool alwaysLenient = false)
        {
            try { return _codec.DecodeColumnOrEmpty(reader, ordinal, lineId); }
            catch (SeforimDbContentCodecException exception)
                when (alwaysLenient || SeforimDbFtsUnreadableRows.Current != null)
            {
                if (lineId >= 0)
                {
                    SeforimDbFtsUnreadableRows.Current?.Report(lineId, exception.Message);
                    unreadable?.Add(lineId);
                }
                return string.Empty;
            }
        }

        /// <summary>DecodeForSearch for a note body. Snippet texts (<paramref name="unreadable"/>
        /// given) are always lenient.</summary>
        private string DecodeNoteForSearch(object? body, long virtualId, HashSet<long>? unreadable = null)
        {
            try { return DecodeNote(body, virtualId); }
            catch (SeforimDbContentCodecException exception)
                when (unreadable != null || SeforimDbFtsUnreadableRows.Current != null)
            {
                SeforimDbFtsUnreadableRows.Current?.Report(virtualId, exception.Message);
                unreadable?.Add(virtualId);
                return string.Empty;
            }
        }

        /// <summary>Pre-registers @p0..@pN once per command, so chunk loops only assign values
        /// instead of rebuilding the parameter collection per chunk.</summary>
        private static string[] AddChunkParameters(SqliteCommand command, int count)
        {
            var names = new string[count];
            for (int i = 0; i < count; i++)
            {
                names[i] = "@p" + i;
                command.Parameters.Add(names[i], SqliteType.Integer);
            }
            return names;
        }

        /// <summary>True when nothing of the last lease is still running on the connection
        /// (no prepared statement marked busy), so it can serve the next one.</summary>
        internal bool IsIdle() => _busy.Count == 0;

        internal void Close()
        {
            foreach (var entry in _statements.Values) entry.Command.Dispose();
            _statements.Clear();
            // The codec holds the database's zstd dictionary, which is megabytes - release it
            // with the connection it belongs to rather than waiting for a collection.
            _codec.Dispose();
            _connection.Dispose();
        }
    }

    /// <summary>The database file's identity for "did it change": size and last write time
    /// of the main file. The -wal file is not stamped: a reader alone can create or touch it,
    /// which would make every corpus look stale. Rent once per caller and Dispose once.</summary>
    internal readonly struct SeforimDbFileStamp : IEquatable<SeforimDbFileStamp>
    {
        private readonly long _length, _ticks;

        private SeforimDbFileStamp(long length, long ticks)
        {
            _length = length; _ticks = ticks;
        }

        public static SeforimDbFileStamp Of(string path)
        {
            var file = new System.IO.FileInfo(path);
            return new SeforimDbFileStamp(
                file.Exists ? file.Length : -1, file.Exists ? file.LastWriteTimeUtc.Ticks : 0);
        }

        public bool Equals(SeforimDbFileStamp o) =>
            _length == o._length && _ticks == o._ticks;
        public override bool Equals(object? obj) => obj is SeforimDbFileStamp o && Equals(o);
        public override int GetHashCode() => (_length, _ticks).GetHashCode();
    }

    /// <summary>
    /// Keeps the seforim.db open across searches: corpora (each one connection, its schema
    /// probe, zstd dictionary and prepared statements) are rented, used by one caller at a
    /// time, and returned on Dispose. Concurrent searches rent different corpora (a new one
    /// is opened when none is idle; up to <see cref="MaxIdle"/> stay open). When the database
    /// file changes (size or write time of the main file), idle corpora are closed and
    /// the next rent opens a fresh one; one rented before the change closes when returned.
    /// An idle connection whose `PRAGMA data_version` moved (a WAL commit, e.g. a new zstd
    /// dictionary) is reopened on rent too (issue #8).
    /// </summary>
    public sealed class SeforimDbFtsCorpusPool : IDisposable
    {
        private const int MaxIdle = 4;

        private readonly string _databasePath;
        private readonly Stack<SeforimDbCorpusConnection> _idle = new Stack<SeforimDbCorpusConnection>();
        private readonly object _lock = new object();
        private bool _disposed;

        public SeforimDbFtsCorpusPool(string databasePath)
        {
            _databasePath = databasePath ?? throw new ArgumentNullException(nameof(databasePath));
        }

        /// <summary>How many connections are kept idle (tests).</summary>
        internal int IdleCount { get { lock (_lock) return _idle.Count; } }

        /// <summary>A fresh lease on an open connection; its Dispose returns it here, once.</summary>
        public SeforimDbFtsCorpus Rent()
        {
            var stamp = SeforimDbFileStamp.Of(_databasePath);
            List<SeforimDbCorpusConnection>? stale = null;
            SeforimDbCorpusConnection? connection = null;
            lock (_lock)
            {
                if (_disposed) throw new ObjectDisposedException(nameof(SeforimDbFtsCorpusPool));
                while (_idle.Count > 0)
                {
                    var c = _idle.Pop();
                    if (c.Stamp.Equals(stamp) && !c.DatabaseChanged()) { connection = c; break; }
                    (stale ??= new List<SeforimDbCorpusConnection>()).Add(c);
                }
            }
            if (stale != null) foreach (var c in stale) c.Close();
            return new SeforimDbFtsCorpus(connection ?? new SeforimDbCorpusConnection(_databasePath), this);
        }

        /// <summary>Takes a connection back from its (ending) lease; false: the caller closes
        /// it. Refused when a sequence is still open on it (abandoned enumerator), when the
        /// file changed, the pool is full or disposed.</summary>
        internal bool Return(SeforimDbCorpusConnection connection)
        {
            if (Volatile.Read(ref connection.OpenSequences) != 0 || !connection.IsIdle()) return false;
            bool current = connection.Stamp.Equals(SeforimDbFileStamp.Of(_databasePath));
            lock (_lock)
            {
                if (_disposed || !current || _idle.Count >= MaxIdle) return false;
                _idle.Push(connection);
                return true;
            }
        }

        /// <summary>Closes the idle connections and keeps the pool usable (the next rent
        /// opens a fresh one): the engine's idle memory release.</summary>
        public void ReleaseIdle()
        {
            SeforimDbCorpusConnection[] idle;
            lock (_lock)
            {
                idle = _idle.ToArray();
                _idle.Clear();
            }
            foreach (var c in idle) c.Close();
        }

        public void Dispose()
        {
            SeforimDbCorpusConnection[] idle;
            lock (_lock)
            {
                _disposed = true;
                idle = _idle.ToArray();
                _idle.Clear();
            }
            foreach (var c in idle) c.Close();
        }
    }

    /// <summary>One matched line's same-book neighbours: each side's joined text and the ids
    /// it was joined from, in document order. See <see cref="SeforimDbFtsCorpus.FetchNeighbourText"/>.</summary>
    internal sealed class SeforimDbFtsNeighbourLines
    {
        public string Previous = "";
        public string Next = "";
        public readonly List<long> PreviousIds = new List<long>();
        public readonly List<long> NextIds = new List<long>();
    }
}
