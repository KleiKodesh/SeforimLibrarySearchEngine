using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.Json;
using KitveiHakodesh.Search;

namespace KitveiHakodesh.SeforimDbReading.SeforimDbFullTextSearch
{
    // The user indexes (issue #44): host documents that are not in the library (a user's folders of
    // Word files and PDFs), kept in SEPARATE line indexes with their own directories and searched with
    // the library (or alone) as ONE index through the engine's peers. This is Kitvei HaKodesh's usage
    // on the engine binding's generic API: the schema (the library's + a stored text column and a path
    // facet), the id layout, the registry of documents (a log beside the index, whose committed length is
    // the index's commit payload: see Registry), path rules and the process-wide pool of document numbers.
    //
    // Ids (unique across every index of a set: the union's order, cross-line position + 1, per-book
    // counts): book id IdBase + n, line id = position = IdBase + (n << LineBits) + line, n = 40 bits of a
    // hash of the document's path and stamp (DocNumber). The library's ids stay below IdBase.

    /// <summary>One line of a user document.</summary>
    public readonly struct UserDocumentLine
    {
        public UserDocumentLine(string text, long locator = 0, long? scopeKey = null, bool noCross = false, string? reference = null)
        {
            Text = text; Locator = locator; ScopeKey = scopeKey; NoCross = noCross; Reference = reference;
        }
        /// <summary>The host's reference of the line (e.g. a PDF page's "title, bookmark, page N"), kept in the
        /// documents registry (one entry per run of lines with the same locator and reference) and given back as
        /// <see cref="UserLineSource.Reference"/>. Null: none.</summary>
        public string? Reference { get; }
        /// <summary>The line's text (indexed; kept only when the document is put with <c>storeText</c>).</summary>
        public string Text { get; }
        /// <summary>The host's locator of the line: a PDF page number, a FastDocView paragraph number.</summary>
        public long Locator { get; }
        /// <summary>The line's same-section scope (see <see cref="DocumentSectionScopes"/>): the index (0-based,
        /// within the document) of the line opening the scope, at most the line's own index. Null: the line
        /// opens a scope of its own.</summary>
        public long? ScopeKey { get; }
        /// <summary>No phrase continues into or out of this line.</summary>
        public bool NoCross { get; }
    }

    /// <summary>A document of a user index.</summary>
    public sealed class UserDocumentInfo
    {
        /// <summary>The document's path as stored: separators are <c>/</c>, case kept (see <see cref="UserSpaceIndex.NormalizePath"/>).</summary>
        public string Path { get; internal set; } = "";
        /// <summary>The host's stamp of the file when it was put (size + mtime, a USN...).</summary>
        public string Stamp { get; internal set; } = "";
        /// <summary>Internal book id (from the path and stamp, never chosen by the host).</summary>
        public long BookId { get; internal set; }
        public long Lines { get; internal set; }
        /// <summary>False: the index holds no line text; the host reads it from the file by locator.</summary>
        public bool Stored { get; internal set; }
    }

    /// <summary>Where a user line (a hit's line id) comes from.</summary>
    public sealed class UserLineSource
    {
        public string Path { get; internal set; } = "";
        /// <summary>The line's locator (a page, a paragraph number).</summary>
        public long Locator { get; internal set; }
        /// <summary>The line's number in its document (0-based).</summary>
        public long Line { get; internal set; }
        /// <summary>False: ask the host's file reader for the text, not <see cref="UserSpaceIndex.LineTexts"/>.</summary>
        public bool Stored { get; internal set; }
        /// <summary>The reference the host put with the line (<see cref="UserDocumentLine.Reference"/>); null when none.</summary>
        public string? Reference { get; internal set; }
    }

    /// <summary>
    /// A user index: documents that are not in the library, identified by FILE PATH, typically one index
    /// per folder the user picked. Write with <see cref="OpenWriter"/>; search it alone through
    /// <see cref="Index"/>, with others through a <see cref="UserSpaceIndexSet"/>, or with the library
    /// through <see cref="AttachTo"/>. Dispose after the sets and writers using it.
    /// </summary>
    public sealed class UserSpaceIndex : IDisposable
    {
        /// <summary>The first id of user lines and documents (2^62); library ids stay below.</summary>
        public const long IdBase = 1L << 62;
        /// <summary>Bits of the line number inside a document's ids (4M lines per document).</summary>
        public const int LineBits = 22;
        /// <summary>Bits of the document number (a hash of its path).</summary>
        public const int DocBits = 40;
        /// <summary>The stored line text column.</summary>
        public const string TextField = "doc_text";
        /// <summary>The path facet column (every ancestor folder is a term of the line).</summary>
        public const string PathField = "path";

        private readonly SharedSeforimIndex _shared;
        internal readonly long Uid;
        /// <summary>The committed documents; a commit changes it in place, by the documents it changed.</summary>
        internal volatile Registry Committed;
        /// <summary>Held by a commit and by a re-read of the committed documents, so neither undoes the other.</summary>
        internal readonly object CommitGate = new object();

        private UserSpaceIndex(SharedSeforimIndex shared, string directory, bool created)
        {
            _shared = shared;
            Directory = directory;
            try
            {
                Index.SetRules(new IndexRules { FullBuild = false, Resort = false, Peer = true });
                // a created index is empty, also when another handle kept the old one open: its files are then
                // replaced by the first commit, and until then the payload is still the old one's
                Committed = created ? new Registry(Index.GetInfo().Payload) : ReadCommitted(null)!;
            }
            catch
            {
                shared.Dispose();
                throw;
            }
            Uid = DocumentNumberPool.Register(this);
        }

        /// <summary>The documents of the last commit; null when they are <paramref name="known"/>'s.</summary>
        private Registry? ReadCommitted(Registry? known)
        {
            var info = Index.GetInfo();
            if (known != null)
            {
                if (info.Payload == known.Payload) return null;
                Index.Reload();   // another handle committed: its lines come with its documents
                info = Index.GetInfo();
            }
            while (true)
            {
                Registry read;
                try { read = Registry.Read(Directory, info.Payload); }
                catch (FileNotFoundException e)
                {
                    // another process committed a new log and deleted this one after the payload was read
                    string? payload = info.Payload;
                    Index.Reload();
                    info = Index.GetInfo();
                    if (info.Payload != payload) continue;
                    throw new SeforimEngineException(SeforimEngineException.NeedsRebuildPrefix + "the user index's documents registry is missing: " + e.Message, EngineErrorKind.NeedsRebuild);
                }
                // lines but no documents: the registry is not in the host payload (an index written by the
                // engine's own user documents, before 3ff5dd2, kept it in a payload section this code cannot
                // read); re-putting into it would leave every old line in place
                if (read.Count == 0 && info.NumLines > 0)
                    throw new SeforimEngineException(SeforimEngineException.NeedsRebuildPrefix + Directory
                        + " holds lines but no documents registry (an older layout)", EngineErrorKind.NeedsRebuild);
                return read;
            }
        }

        /// <summary>Follows a commit of another handle or process; nothing is read when there was none.</summary>
        private void CatchUp()
        {
            lock (CommitGate)
            {
                var read = ReadCommitted(Committed);
                if (read == null) return;
                Committed = read;
                DocumentNumberPool.Sync(Uid, read);
            }
        }

        /// <summary>The index directory.</summary>
        public string Directory { get; }

        /// <summary>The user index as an index (search it alone, info, FM sidecar). Owned by this object: do
        /// not dispose it; write through <see cref="OpenWriter"/>.</summary>
        public SeforimIndex Index => _shared.Index;

        internal SharedSeforimIndex Shared => _shared;

        /// <summary>A user index's options: the library's (<paramref name="library"/>, which every index
        /// searched with it must equal) plus the stored text and the path facet.</summary>
        public static IndexOptions OptionsOver(IndexOptions? library)
        {
            var o = (library ?? new IndexOptions()).Clone();
            o.ExtraFields.Add(new IndexField(TextField, IndexFieldKind.Text, indexed: false, stored: true));
            o.ExtraFields.Add(new IndexField(PathField, IndexFieldKind.Facet, indexed: true, stored: false));
            return o;
        }

        /// <summary>Creates a fresh user index in <paramref name="directory"/>, WIPING it. <paramref name="options"/>
        /// = the library's options (see <see cref="OptionsOver"/>).</summary>
        public static UserSpaceIndex Create(string directory, IndexOptions? options = null) =>
            new UserSpaceIndex(SharedSeforimIndex.Create(directory, OptionsOver(options)), directory, created: true);

        /// <summary>Opens an existing user index. An index without the user columns, one whose documents
        /// registry this code does not read, or one holding lines with no registry (an older layout), throws a <see cref="SeforimEngineException"/>
        /// with <see cref="SeforimEngineException.NeedsRebuild"/>.</summary>
        public static UserSpaceIndex Open(string directory)
        {
            var shared = SharedSeforimIndex.Open(directory);
            if (!HasUserFields(directory))
            {
                shared.Dispose();
                throw new SeforimEngineException(SeforimEngineException.NeedsRebuildPrefix + directory + " is not a user index", EngineErrorKind.NeedsRebuild);
            }
            return new UserSpaceIndex(shared, directory, created: false);
        }

        /// <summary><see cref="Open"/>, or, when the index has an older layout (<see cref="SeforimEngineException.NeedsRebuild"/>)
        /// or its stored fields do not start with the fields <paramref name="options"/> (the library's) declares now,
        /// <see cref="Create"/> in its place. <paramref name="rebuilt"/> true: the index is new and empty, so the
        /// host feeds every document again.</summary>
        public static UserSpaceIndex OpenOrRebuild(string directory, IndexOptions options, out bool rebuilt)
        {
            rebuilt = false;
            if (!HasFieldsOf(directory, options))
            {
                rebuilt = true;
                return Create(directory, options);
            }
            try
            {
                return Open(directory);
            }
            catch (SeforimEngineException e) when (e.NeedsRebuild)
            {
                rebuilt = true;
                return Create(directory, options);
            }
        }

        private static List<string>? StoredFieldNames(string directory)
        {
            string file = System.IO.Path.Combine(directory, "schema_spec.json");
            if (!File.Exists(file)) return null;
            using var doc = JsonDocument.Parse(File.ReadAllText(file));
            var names = new List<string>();
            if (doc.RootElement.TryGetProperty("fields", out var fields))
                foreach (var f in fields.EnumerateArray())
                    if (f.TryGetProperty("name", out var n)) names.Add(n.GetString() ?? "");
            return names;
        }

        /// <summary>The stored schema starts with the fields <paramref name="options"/> declares, in order (names
        /// only). An index without the file is left to <see cref="Open"/> to judge.</summary>
        private static bool HasFieldsOf(string directory, IndexOptions options)
        {
            var stored = StoredFieldNames(directory);
            if (stored == null) return true;
            var wanted = options.FieldNames();
            if (stored.Count < wanted.Count) return false;
            for (int i = 0; i < wanted.Count; i++)
                if (!string.Equals(stored[i], wanted[i], StringComparison.Ordinal)) return false;
            return true;
        }

        private static bool HasUserFields(string directory)
        {
            var stored = StoredFieldNames(directory);
            return stored == null || (stored.Contains(TextField) && stored.Contains(PathField));
        }

        /// <summary>The path in its stored form: <c>\</c> becomes <c>/</c>, empty segments are dropped, case is kept,
        /// and a POSIX absolute path keeps its root (<c>/home/a.pdf</c>), as Dart's <c>normalizeUserPath</c>.</summary>
        public static string NormalizePath(string path)
        {
            string joined = string.Join("/", path.Split(new[] { '/', '\\' }, StringSplitOptions.RemoveEmptyEntries));
            return path.StartsWith("/", StringComparison.Ordinal) && joined.Length > 0 ? "/" + joined : joined;
        }

        /// <summary>True for an id of the user range.</summary>
        public static bool IsUserId(long id) => id >= IdBase;

        /// <summary>The line id of line <paramref name="line"/> of document number <paramref name="no"/>.</summary>
        internal static long LineId(long no, long line) => IdBase + (no << LineBits) + line;

        /// <summary>The document number of a (normalized) path in the version its host's stamp names: 40 bits of a
        /// fixed 64-bit hash (FNV-1a over the path, a zero byte and the stamp, + a finalizer), the same in every index
        /// and in Dart's <c>userDocNumber</c>; <paramref name="salt"/> re-hashes when it is taken.</summary>
        internal static long DocNumber(string path, string stamp, ulong salt)
        {
            unchecked
            {
                ulong h = 0xcbf29ce484222325UL ^ (salt * 0x9e3779b97f4a7c15UL);
                foreach (byte b in Encoding.UTF8.GetBytes(path + "\0" + stamp))
                    h = (h ^ b) * 0x100000001b3UL;
                h ^= h >> 33;
                h *= 0xff51afd7ed558ccdUL;
                h ^= h >> 33;
                return (long)(h & ((1UL << DocBits) - 1));
            }
        }

        /// <summary>Re-reads the committed documents (after another handle wrote the index).</summary>
        public void Reload()
        {
            Index.Reload();
            CatchUp();
        }

        /// <summary>Opens the index's writer (one per index directory). <paramref name="lowPriority"/>: background
        /// indexing threads (<see cref="SeforimIndex.OpenWriter(long, int, bool)"/>).</summary>
        public UserSpaceWriter OpenWriter(long heapBytes, int threads = 0, bool lowPriority = false)
        {
            var engineWriter = Index.OpenWriter(heapBytes, threads, lowPriority);
            try
            {
                // no other writer from here on: what the index holds now is what this writer's commits add to
                CatchUp();
                var writer = new UserSpaceWriter(this, engineWriter);
                // a registry still inside the payload (written before the log) moves to its log once, here
                if (Committed.InPayload) writer.Commit();
                Committed.DeleteOtherLogs(Directory);
                return writer;
            }
            catch
            {
                engineWriter.Dispose();
                throw;
            }
        }

        /// <summary>The documents of this index, by internal book id.</summary>
        public IReadOnlyList<UserDocumentInfo> Documents() => Committed.Infos();

        /// <summary>Where each line comes from (path, locator, line number); null for a library line, an unknown id,
        /// or a STALE hit: a line of a document replaced or deleted since the search ran (a replaced document gets a
        /// new number, so its old line ids never resolve to the new version; see <see cref="IsStale"/>: the file
        /// changed, search again).</summary>
        public IReadOnlyList<UserLineSource?> LineSources(IReadOnlyList<long> lineIds) => UserSpaceIndexSet.Sources(new[] { this }, lineIds);

        /// <summary>True for a hit of the user range whose <see cref="LineSources"/> entry is null: its document was
        /// replaced or deleted after the search ran (the app shows "the file changed, search again"), not an error.</summary>
        public static bool IsStale(long lineId, UserLineSource? source) => source == null && IsUserId(lineId);

        /// <summary>The stored text of each line; null for a line without one (a library line, an unknown id, or a
        /// document put with <c>storeText: false</c>: the host reads that text by locator).</summary>
        public IReadOnlyList<string?> LineTexts(IReadOnlyList<long> lineIds) => UserSpaceIndexSet.Texts(new[] { this }, lineIds);

        /// <summary>Attaches <paramref name="users"/> to <paramref name="library"/> as its peers (replacing the
        /// earlier set; empty detaches): a search of the library then reads them too
        /// (<see cref="SearchOptions.Sources"/>). No document may be in two of them.</summary>
        public static void AttachTo(SeforimIndex library, IReadOnlyList<UserSpaceIndex> users)
        {
            UserSpaceIndexSet.CheckDisjoint(users);
            library.AttachPeers(users.Select(u => u.Shared).ToList());
        }

        public void Dispose()
        {
            DocumentNumberPool.Drop(Uid);
            _shared.Dispose();
        }
    }

    /// <summary>
    /// Several user indexes searched as ONE index: the union of their segments, so every option, cap,
    /// filter, count and BM25 statistic is global. No library is needed. The first index leads the set (the
    /// others are attached to it as peers); a set is fixed, build a new one when a folder is added or
    /// removed. It does not own its indexes. A document may be in only one index of a set.
    /// </summary>
    public sealed class UserSpaceIndexSet
    {
        public UserSpaceIndexSet(IReadOnlyList<UserSpaceIndex> indexes)
        {
            if (indexes == null) throw new ArgumentNullException(nameof(indexes));
            if (indexes.Count == 0) throw new ArgumentException("a set needs at least one user index", nameof(indexes));
            CheckDisjoint(indexes);
            Indexes = indexes;
            indexes[0].Index.AttachPeers(indexes.Skip(1).Select(u => u.Shared).ToList());
        }

        /// <summary>The user indexes searched together.</summary>
        public IReadOnlyList<UserSpaceIndex> Indexes { get; }

        /// <summary>The set as an index: search, counts, snippet sessions. Owned by the lead user index.</summary>
        public SeforimIndex Index => Indexes[0].Index;

        /// <summary>Every document of the set, by internal book id.</summary>
        public IReadOnlyList<UserDocumentInfo> Documents() =>
            Indexes.SelectMany(i => i.Committed.Infos()).OrderBy(d => d.BookId).ToList();

        /// <summary>Path, locator and line number of each line (null for an unknown id or a stale hit, see
        /// <see cref="UserSpaceIndex.IsStale"/>).</summary>
        public IReadOnlyList<UserLineSource?> LineSources(IReadOnlyList<long> lineIds) => Sources(Indexes, lineIds);

        /// <summary>The stored text of each line (null where <see cref="UserLineSource.Stored"/> is false).</summary>
        public IReadOnlyList<string?> LineTexts(IReadOnlyList<long> lineIds) => Texts(Indexes, lineIds);

        /// <summary>The book ids of the documents under these paths (folders or files, whole path segments,
        /// <c>\</c> or <c>/</c>; an empty path = every document): the search filter
        /// <see cref="SearchOptions.Books"/> of a path filter.</summary>
        public List<long> BooksUnder(IEnumerable<string> prefixes) => BooksUnder(Indexes, prefixes);

        /// <summary><see cref="BooksUnder(IEnumerable{string})"/> over any indexes.</summary>
        public static List<long> BooksUnder(IEnumerable<UserSpaceIndex> indexes, IEnumerable<string> prefixes)
        {
            var books = new SortedSet<long>();
            var list = prefixes.ToList();
            foreach (var ix in indexes)
                foreach (var p in list)
                    books.UnionWith(ix.Committed.BooksUnder(p));
            return books.ToList();
        }

        internal static IReadOnlyList<UserLineSource?> Sources(IReadOnlyList<UserSpaceIndex> indexes, IReadOnlyList<long> lineIds)
        {
            var result = new List<UserLineSource?>(lineIds.Count);
            foreach (long id in lineIds)
            {
                UserLineSource? found = null;
                foreach (var ix in indexes)
                    if ((found = ix.Committed.Resolve(id)) != null) break;
                result.Add(found);
            }
            return result;
        }

        internal static IReadOnlyList<string?> Texts(IReadOnlyList<UserSpaceIndex> indexes, IReadOnlyList<long> lineIds)
        {
            var result = new string?[lineIds.Count];
            var byIndex = new Dictionary<UserSpaceIndex, List<int>>();
            for (int i = 0; i < lineIds.Count; i++)
                foreach (var ix in indexes)
                {
                    var s = ix.Committed.Resolve(lineIds[i]);
                    if (s == null) continue;
                    if (s.Stored)
                    {
                        if (!byIndex.TryGetValue(ix, out var at)) byIndex[ix] = at = new List<int>();
                        at.Add(i);
                    }
                    break;
                }
            foreach (var kv in byIndex)
            {
                var texts = kv.Key.Index.StoredTexts(UserSpaceIndex.TextField, kv.Value.Select(i => lineIds[i]).ToList());
                for (int k = 0; k < kv.Value.Count; k++) result[kv.Value[k]] = texts[k];
            }
            return result;
        }

        /// <summary>No document is in two of the indexes (the same path, or two paths sharing a number: one
        /// was written while the other index was closed; re-put one of them, it then gets a free number).</summary>
        internal static void CheckDisjoint(IReadOnlyList<UserSpaceIndex> indexes)
        {
            var seen = new Dictionary<long, string>();
            var distinct = new HashSet<UserSpaceIndex>();
            foreach (var ix in indexes)
            {
                if (!distinct.Add(ix)) continue;
                foreach (var (no, path) in ix.Committed.Numbers())
                {
                    if (seen.TryGetValue(no, out var other))
                        throw new SeforimEngineException(other == path
                            ? $"the document {path} is in two of the attached user indexes"
                            : $"the documents {other} and {path} share one document number (written while the other index was closed): re-put one of them, it then gets a free number");
                    seen[no] = path;
                }
            }
        }
    }

    /// <summary>
    /// A user index's writer: documents by path, each one book (deleted and re-added on a re-put), their
    /// registry committed atomically with the lines. It holds only the documents changed since the last commit,
    /// over the index's committed ones, so opening it and a commit cost by the change, not by the documents the
    /// index holds. Not thread-safe.
    /// </summary>
    public sealed class UserSpaceWriter : IDisposable
    {
        private readonly UserSpaceIndex _index;
        /// <summary>The documents changed since the last commit, by path (null: deleted).</summary>
        private readonly Dictionary<string, Registry.Entry?> _changes = new Dictionary<string, Registry.Entry?>(StringComparer.Ordinal);
        /// <summary>The numbers of the documents put in <see cref="_changes"/>.</summary>
        private readonly HashSet<long> _put = new HashSet<long>();
        /// <summary>The numbers taken or given up since the last commit (the pool drops the ones left unused).</summary>
        private readonly HashSet<long> _touched = new HashSet<long>();
        private string? _open;
        private bool _dirty;
        /// <summary>A commit failed: whether the index names what it wrote is not known, so the next one writes a
        /// new log and touches no byte the index may name.</summary>
        private bool _newLog;

        internal UserSpaceWriter(UserSpaceIndex index, SeforimIndexWriter writer)
        {
            _index = index;
            Writer = writer;
        }

        /// <summary>The engine writer (FM sidecar, merges). Add lines only through this object.</summary>
        public SeforimIndexWriter Writer { get; }

        /// <summary>Adds or replaces the document at <paramref name="path"/> (visible after <see cref="Commit"/>).
        /// <paramref name="stamp"/> is the host's change stamp (<see cref="UserDocumentInfo.Stamp"/>);
        /// <paramref name="storeText"/> false indexes the text without keeping it (the host reads it from the file
        /// by locator). Returns the internal book id (a new one when it replaces). A refused put leaves the writer
        /// with no open document (<see cref="Rollback"/> drops what was queued).</summary>
        public long PutDocument(string path, string stamp, IReadOnlyList<UserDocumentLine> lines, bool storeText = true)
        {
            CheckLines(0, lines);
            long book = BeginDocument(path, stamp, storeText);
            try
            {
                AddDocumentLines(lines);
                EndDocument();
            }
            catch
            {
                _open = null;
                throw;
            }
            return book;
        }

        /// <summary>Begins a STREAMED put of the document at <paramref name="path"/>: the same result as
        /// <see cref="PutDocument"/>, its lines fed by <see cref="AddDocumentLines"/> in batches and closed by
        /// <see cref="EndDocument"/>. Its number is settled and its old lines deleted here. One open document
        /// per writer: a begin, put, delete or commit while one is open throws. Returns the book id.</summary>
        public long BeginDocument(string path, string stamp, bool storeText = true)
        {
            NoOpenDocument();
            string key = UserSpaceIndex.NormalizePath(path ?? "");
            if (key.Length == 0) throw new SeforimEngineException("a document needs a path");
            var (no, old) = Put(key, stamp ?? "", storeText);
            _dirty = true;
            if (old.HasValue) Writer.DeleteBook(UserSpaceIndex.IdBase + old.Value);
            DocumentNumberPool.Add(_index.Uid, no, key);
            _open = key;
            return UserSpaceIndex.IdBase + no;
        }

        /// <summary>The document at <paramref name="path"/> with this writer's changes.</summary>
        private Registry.Entry? Find(string path) =>
            _changes.TryGetValue(path, out var changed) ? changed : _index.Committed.Find(path);

        /// <summary>True when a document of this index, with this writer's changes, has <paramref name="no"/>.</summary>
        private bool Has(long no) =>
            _put.Contains(no) || (_index.Committed.PathOf(no) is string path && !_changes.ContainsKey(path));

        private void Change(string path, Registry.Entry? entry)
        {
            if (Find(path) is { } was)
            {
                _put.Remove(was.No);
                _touched.Add(was.No);
            }
            _changes[path] = entry;
            if (entry == null) return;
            _put.Add(entry.No);
            _touched.Add(entry.No);
        }

        /// <summary>Records the document at <paramref name="path"/> (normalized) with no lines yet; returns its
        /// number and the number it had when it replaces one. The number comes from the path AND the stamp (issue
        /// #55 item 208), so a new version of a file has another number than the old one, also when the old one was
        /// deleted and committed first: a hit of a search opened before resolves to nothing (a stale hit, never the
        /// new version's line). A replaced document never keeps its number, whatever the stamp. The number is salted
        /// until it is free here and in every other open user index.</summary>
        private (long No, long? Old) Put(string path, string stamp, bool stored)
        {
            long? old = Find(path)?.No;
            long no;
            ulong salt = 0;
            while (true)
            {
                no = UserSpaceIndex.DocNumber(path, stamp, salt);
                if (no != old && !Has(no) && !DocumentNumberPool.Taken(no, path)) break;
                if (++salt > 100_000) throw new SeforimEngineException("no free document number for this path");
            }
            Change(path, new Registry.Entry { Stored = stored, No = no, Stamp = stamp });
            return (no, old);
        }

        /// <summary>Adds the next lines of the open document; line indexes (and so
        /// <see cref="UserDocumentLine.ScopeKey"/>) continue over the whole document. A batch is checked whole
        /// first (an error adds none). Returns the document's line count so far.</summary>
        public long AddDocumentLines(IReadOnlyList<UserDocumentLine> batch)
        {
            string key = _open ?? throw new InvalidOperationException("no open document: BeginDocument first");
            var e = _changes[key]!;
            long first = e.Lines;
            CheckLines(first, batch);
            string facet = key.StartsWith("/", StringComparison.Ordinal) ? key : "/" + key;
            var docs = new List<LineDocument>(batch.Count);
            for (int i = 0; i < batch.Count; i++)
            {
                var l = batch[i];
                long id = UserSpaceIndex.LineId(e.No, first + i);
                var values = new List<KeyValuePair<string, string>> { new KeyValuePair<string, string>(UserSpaceIndex.PathField, facet) };
                if (e.Stored) values.Add(new KeyValuePair<string, string>(UserSpaceIndex.TextField, l.Text ?? ""));
                docs.Add(new LineDocument
                {
                    LineId = id, Position = id, BookId = UserSpaceIndex.IdBase + e.No, Text = l.Text ?? "",
                    ScopeKey = l.ScopeKey.HasValue ? UserSpaceIndex.LineId(e.No, l.ScopeKey.Value) : id,
                    NoCross = l.NoCross, Values = values,
                });
            }
            if (docs.Count > 0) Writer.AddLines(docs);
            // the registry counts the batch once every line is queued
            for (int i = 0; i < batch.Count; i++)
                if (e.Loc.Count == 0 || e.Loc[e.Loc.Count - 1].Locator != batch[i].Locator
                    || e.Loc[e.Loc.Count - 1].Reference != batch[i].Reference)
                    e.Loc.Add((first + i, batch[i].Locator, batch[i].Reference));
            e.Lines = first + batch.Count;
            return e.Lines;
        }

        /// <summary>Ends the open document (visible after <see cref="Commit"/>); returns its line count.</summary>
        public long EndDocument()
        {
            string key = _open ?? throw new InvalidOperationException("no open document: BeginDocument first");
            _open = null;
            return _changes[key]!.Lines;
        }

        /// <summary>Deletes the documents at these paths (unknown paths are skipped); returns how many were
        /// indexed. Visible after <see cref="Commit"/>.</summary>
        public int DeleteDocuments(IEnumerable<string> paths)
        {
            NoOpenDocument();
            var gone = new List<long>();
            foreach (var p in paths)
            {
                string path = UserSpaceIndex.NormalizePath(p ?? "");
                if (!(Find(path) is { } e)) continue;
                Change(path, null);
                gone.Add(e.No);
            }
            if (gone.Count > 0) _dirty = true;
            foreach (long no in gone) Writer.DeleteBook(UserSpaceIndex.IdBase + no);
            return gone.Count;
        }

        /// <summary>Commits the lines with the documents registry (one atomic commit): the changed documents are
        /// written to the registry's log and flushed first, then the index's commit names the log's new length. A
        /// process that ends in between leaves the index at its last commit (see <see cref="Registry"/>).</summary>
        public void Commit()
        {
            NoOpenDocument();
            lock (_index.CommitGate)
            {
                var committed = _index.Committed;
                bool newLog = _newLog;
                _newLog = true;
                var written = committed.Write(_index.Directory, _changes, newLog);
                Writer.Commit(written.Payload);
                _newLog = false;
                committed.Apply(_changes, written);
            }
            Settle();
        }

        /// <summary>Drops everything queued since the last commit.</summary>
        public void Rollback()
        {
            try { Writer.Rollback(); }
            finally { Settle(); }
        }

        /// <summary>Nothing is changed over the committed documents from here on.</summary>
        private void Settle()
        {
            DocumentNumberPool.Settle(_index.Uid, _touched, _index.Committed);
            _changes.Clear();
            _put.Clear();
            _touched.Clear();
            _open = null;
            _dirty = false;
        }

        /// <summary>Merges the index into one segment (keeping the last commit) and closes the writer
        /// (<see cref="SeforimIndexWriter.MergeAndClose"/>, its cancel too).</summary>
        public void MergeAndClose(System.Threading.CancellationToken ct = default)
        {
            NoOpenDocument();
            if (_dirty) Commit();
            Writer.MergeAndClose(ct);
        }

        /// <summary>Closes the writer, discarding anything uncommitted.</summary>
        public void Dispose()
        {
            if (_dirty) Settle();
            Writer.Dispose();
        }

        private void NoOpenDocument()
        {
            if (_open != null)
                throw new SeforimEngineException($"the document {_open} is open: EndDocument first (one open document per writer)");
        }

        /// <summary>A document holds fewer than 2^LineBits lines; each scope key is at most its line's index.</summary>
        private static void CheckLines(long first, IReadOnlyList<UserDocumentLine> lines)
        {
            if (first + lines.Count >= 1L << UserSpaceIndex.LineBits)
                throw new SeforimEngineException($"a document has at most {(1L << UserSpaceIndex.LineBits) - 1} lines");
            for (int i = 0; i < lines.Count; i++)
                if (lines[i].ScopeKey is long k && (k < 0 || k > first + i))
                    throw new SeforimEngineException($"document line {first + i}: scope key {k} is after the line (it is the index of the line opening its scope)");
        }
    }

    /// <summary>
    /// The committed documents of a user index. On disk they are a LOG in the index's directory, a JSON line per
    /// document put or deleted (the last one of a path counts), and the index's commit payload names the log and
    /// its committed length: <c>{"documents":"documents-(id).log","length":N}</c>. So a commit writes the documents it
    /// changed, not all of them (issue #55 item 209).
    ///
    /// Crash safety: the new lines are written after the committed length and flushed to the disk BEFORE the
    /// index's (atomic) commit names the new length. A process that ends before that commit leaves lines past the
    /// length the index names: they are not read, and the next writer cuts them off. The bytes the index names are
    /// never changed.
    ///
    /// Once the lines no longer in use pass the ones in use (and <see cref="SlackBytes"/>), a commit writes the
    /// documents to a NEW log and names it: at most one byte more per byte logged before, spread over the commits
    /// that logged them. The old log goes when the next writer opens.
    ///
    /// Safe to read from any thread while a commit applies its changes.
    /// </summary>
    internal sealed class Registry
    {
        internal sealed class Entry
        {
            public bool Stored = true;
            public long No;
            public string Stamp = "";
            public long Lines;
            /// <summary>The length of the document's line in the log.</summary>
            public long Bytes;
            /// <summary>Locator runs (first line, locator, the host's reference or null), ascending.</summary>
            public List<(long First, long Locator, string? Reference)> Loc = new List<(long, long, string?)>();

            /// <summary>The locator of the run holding <paramref name="line"/> (0 before the first run): a binary
            /// search, since a FastDocView document has a run per paragraph and every hit asks.</summary>
            public long LocatorOf(long line) => RunOf(line)?.Locator ?? 0;

            /// <summary>The reference of the run holding <paramref name="line"/> (null before the first run).</summary>
            public string? ReferenceOf(long line) => RunOf(line)?.Reference;

            private (long First, long Locator, string? Reference)? RunOf(long line)
            {
                // the first run starting after the line; the one before it holds the line
                int lo = 0, hi = Loc.Count;
                while (lo < hi)
                {
                    int mid = lo + (hi - lo) / 2;
                    if (Loc[mid].First <= line) lo = mid + 1; else hi = mid;
                }
                return lo == 0 ? null : Loc[lo - 1];
            }
        }

        /// <summary>What <see cref="Write"/> wrote: the log and length the index's commit must name.</summary>
        internal readonly struct Written
        {
            public Written(string log, long length, long live) { Log = log; Length = length; Live = live; }
            public readonly string Log;
            public readonly long Length, Live;
            public string Payload => "{\"documents\":\"" + Log + "\",\"length\":" + Length.ToString(CultureInfo.InvariantCulture) + "}";
        }

        /// <summary>A log holds at least this much out of use before it is written anew.</summary>
        internal const long SlackBytes = 64 * 1024;
        private const string LogPrefix = "documents-", LogSuffix = ".log";

        // held to change the documents and to read them outside a commit; nothing else is locked under it
        private readonly object _gate = new object();
        private readonly SortedDictionary<string, Entry> _docs = new SortedDictionary<string, Entry>(StringComparer.Ordinal);
        private readonly Dictionary<long, string> _byNo = new Dictionary<long, string>();
        /// <summary>The log the index names (null: none yet) and its committed length.</summary>
        private string? _log;
        private long _length;
        /// <summary>The bytes of the log's lines in use.</summary>
        private long _live;

        /// <summary>No documents, over an index whose commit payload is <paramref name="payload"/>.</summary>
        public Registry(string? payload) { Payload = payload; }

        /// <summary>The commit payload these documents belong to.</summary>
        public string? Payload { get; private set; }

        public int Count { get { lock (_gate) return _docs.Count; } }

        /// <summary>The documents were read from the payload itself, where they were before the log.</summary>
        public bool InPayload => _log == null && Count > 0;

        /// <summary>The documents a commit payload names (null = none). Anything else is an older layout or a damaged
        /// log: needs a rebuild. Throws <see cref="FileNotFoundException"/> when the log is not there.</summary>
        public static Registry Read(string directory, string? payload)
        {
            var r = new Registry(payload);
            if (string.IsNullOrEmpty(payload)) return r;
            try
            {
                using var doc = JsonDocument.Parse(payload!);
                // before the log the payload held every document; the first writer moves them (OpenWriter)
                if (doc.RootElement.TryGetProperty("docs", out var docs))
                {
                    foreach (var d in docs.EnumerateObject()) r.Set(d.Name, ReadEntry(d.Value));
                    return r;
                }
                r._log = doc.RootElement.GetProperty("documents").GetString() ?? throw new FormatException("no log name");
                r._length = doc.RootElement.GetProperty("length").GetInt64();
                using var log = new FileStream(Path.Combine(directory, r._log), FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
                foreach (var line in LogLines(log, r._length))
                {
                    using var json = JsonDocument.Parse(line);
                    var v = json.RootElement;
                    string path = v.GetProperty("path").GetString() ?? throw new FormatException("a document without a path");
                    Entry? e = v.TryGetProperty("gone", out _) ? null : ReadEntry(v);
                    if (e != null) e.Bytes = line.Length + 1;
                    r.Set(path, e);
                }
            }
            catch (Exception ex) when (ex is JsonException || ex is KeyNotFoundException || ex is InvalidOperationException || ex is FormatException)
            {
                throw new SeforimEngineException(SeforimEngineException.NeedsRebuildPrefix + "the user index's documents registry is of an older layout or damaged: " + ex.Message, EngineErrorKind.NeedsRebuild);
            }
            return r;
        }

        /// <summary>The lines in the first <paramref name="length"/> bytes; each is valid until the next is asked.</summary>
        private static IEnumerable<ReadOnlyMemory<byte>> LogLines(Stream log, long length)
        {
            var buffer = new byte[1 << 16];
            int from = 0, have = 0;
            while (true)
            {
                int end = Array.IndexOf(buffer, (byte)'\n', from, have);
                if (end >= 0)
                {
                    yield return new ReadOnlyMemory<byte>(buffer, from, end - from);
                    have -= end + 1 - from;
                    from = end + 1;
                    continue;
                }
                if (length == 0)
                {
                    if (have > 0) throw new FormatException("the documents log ends inside a line");
                    yield break;
                }
                if (from > 0)
                {
                    Buffer.BlockCopy(buffer, from, buffer, 0, have);
                    from = 0;
                }
                if (have == buffer.Length) Array.Resize(ref buffer, have * 2);
                int read = log.Read(buffer, have, (int)Math.Min(length, buffer.Length - have));
                if (read <= 0) throw new FormatException("the documents log is shorter than the index's commit says");
                have += read;
                length -= read;
            }
        }

        private static Entry ReadEntry(JsonElement v)
        {
            var e = new Entry
            {
                Stored = !v.TryGetProperty("stored", out var st) || st.GetBoolean(),
                No = v.GetProperty("no").GetInt64(),
                Stamp = v.GetProperty("stamp").GetString() ?? "",
                Lines = v.GetProperty("lines").GetInt64(),
            };
            // a run's reference is its optional third entry
            foreach (var run in v.GetProperty("loc").EnumerateArray())
                e.Loc.Add((run[0].GetInt64(), run[1].GetInt64(), run.GetArrayLength() > 2 ? run[2].GetString() : null));
            return e;
        }

        /// <summary>Puts (null: removes) a document; the caller holds the gate or owns the registry alone.</summary>
        private void Set(string path, Entry? e)
        {
            if (_docs.TryGetValue(path, out var was))
            {
                _live -= was.Bytes;
                _docs.Remove(path);
                // the number may have gone to another document changed in the same commit
                if (_byNo.TryGetValue(was.No, out var holder) && holder == path) _byNo.Remove(was.No);
            }
            if (e == null) return;
            _live += e.Bytes;
            _docs[path] = e;
            _byNo[e.No] = path;
        }

        /// <summary>Writes the changed documents (null: deleted) to the log, flushed to the disk, for the index's
        /// commit to name; nothing here changes until <see cref="Apply"/>. <paramref name="newLog"/>: into a new log,
        /// with every other document. Called, as <see cref="Apply"/>, under the index's commit gate: nothing else
        /// changes the documents, so searches read on while the disk writes.</summary>
        public Written Write(string directory, IReadOnlyDictionary<string, Entry?> changes, bool newLog)
        {
            using var lines = new MemoryStream();
            long live = _live;
            foreach (var kv in changes)
            {
                if (_docs.TryGetValue(kv.Key, out var was)) live -= was.Bytes;
                else if (kv.Value == null) continue;   // put and deleted since the last commit
                WriteLine(lines, kv.Key, kv.Value);
                if (kv.Value != null) live += kv.Value.Bytes;
            }
            if (_log == null || newLog || _length + lines.Length > 2 * live + SlackBytes) return WriteNew(directory, changes);
            if (lines.Length > 0)
            {
                using var log = new FileStream(Path.Combine(directory, _log), FileMode.Open, FileAccess.Write, FileShare.ReadWrite | FileShare.Delete);
                if (log.Length < _length) throw new IOException("the user index's documents log is shorter than its last commit");
                log.SetLength(_length);   // what a commit that did not land left behind
                log.Seek(0, SeekOrigin.End);
                lines.WriteTo(log);
                log.Flush(flushToDisk: true);
            }
            return new Written(_log, _length + lines.Length, live);
        }

        private Written WriteNew(string directory, IReadOnlyDictionary<string, Entry?> changes)
        {
            string name = LogPrefix + Guid.NewGuid().ToString("N") + LogSuffix;
            using var log = new FileStream(Path.Combine(directory, name), FileMode.CreateNew, FileAccess.Write, FileShare.ReadWrite | FileShare.Delete);
            using var line = new MemoryStream();
            void Add(string path, Entry e)
            {
                line.SetLength(0);
                WriteLine(line, path, e);
                line.WriteTo(log);
            }
            foreach (var kv in _docs)
                if (!changes.ContainsKey(kv.Key)) Add(kv.Key, kv.Value);
            foreach (var kv in changes)
                if (kv.Value != null) Add(kv.Key, kv.Value);
            log.Flush(flushToDisk: true);
            return new Written(name, log.Length, log.Length);
        }

        private static void WriteLine(MemoryStream to, string path, Entry? e)
        {
            long start = to.Length;
            using (var w = new Utf8JsonWriter(to))
            {
                w.WriteStartObject();
                w.WriteString("path", path);
                if (e == null) w.WriteBoolean("gone", true);
                else
                {
                    w.WriteBoolean("stored", e.Stored);
                    w.WriteNumber("no", e.No);
                    w.WriteString("stamp", e.Stamp);
                    w.WriteNumber("lines", e.Lines);
                    w.WriteStartArray("loc");
                    foreach (var r in e.Loc)
                    {
                        w.WriteStartArray();
                        w.WriteNumberValue(r.First);
                        w.WriteNumberValue(r.Locator);
                        if (r.Reference != null) w.WriteStringValue(r.Reference);
                        w.WriteEndArray();
                    }
                    w.WriteEndArray();
                }
                w.WriteEndObject();
            }
            to.WriteByte((byte)'\n');
            if (e != null) e.Bytes = to.Length - start;
        }

        /// <summary>The index's commit named <paramref name="written"/>: its changes are the committed documents now.</summary>
        public void Apply(IReadOnlyDictionary<string, Entry?> changes, Written written)
        {
            lock (_gate)
            {
                foreach (var kv in changes) Set(kv.Key, kv.Value);
                _log = written.Log;
                _length = written.Length;
                _live = written.Live;
                Payload = written.Payload;
            }
        }

        /// <summary>Deletes the logs the index no longer names (replaced ones, and new ones whose commit did not
        /// land). Only with the index's writer open. One that is held stays until the next writer.</summary>
        public void DeleteOtherLogs(string directory)
        {
            if (_log == null) return;
            foreach (string file in System.IO.Directory.GetFiles(directory, LogPrefix + "*" + LogSuffix))
            {
                if (string.Equals(Path.GetFileName(file), _log, StringComparison.OrdinalIgnoreCase)) continue;
                try { File.Delete(file); }
                catch (IOException) { }
                catch (UnauthorizedAccessException) { }
            }
        }

        public Entry? Find(string path)
        {
            lock (_gate) return _docs.TryGetValue(path, out var e) ? e : null;
        }

        /// <summary>The path of the document with number <paramref name="no"/>, or null.</summary>
        public string? PathOf(long no)
        {
            lock (_gate) return _byNo.TryGetValue(no, out var path) ? path : null;
        }

        /// <summary>Every document's number and path.</summary>
        public List<(long No, string Path)> Numbers()
        {
            lock (_gate) return _docs.Select(kv => (kv.Value.No, kv.Key)).ToList();
        }

        public List<UserDocumentInfo> Infos()
        {
            lock (_gate)
                return _docs.Select(kv => new UserDocumentInfo
                {
                    Path = kv.Key, Stamp = kv.Value.Stamp, BookId = UserSpaceIndex.IdBase + kv.Value.No,
                    Lines = kv.Value.Lines, Stored = kv.Value.Stored,
                }).OrderBy(d => d.BookId).ToList();
        }

        public UserLineSource? Resolve(long lineId)
        {
            if (!UserSpaceIndex.IsUserId(lineId)) return null;
            long rel = lineId - UserSpaceIndex.IdBase;
            long no = rel >> UserSpaceIndex.LineBits, line = rel & ((1L << UserSpaceIndex.LineBits) - 1);
            string? key;
            Entry e;
            lock (_gate)
            {
                if (!_byNo.TryGetValue(no, out key)) return null;
                e = _docs[key];
            }
            // a committed document's entry never changes (a new version is a new entry)
            if (line >= e.Lines) return null;
            return new UserLineSource { Path = key, Locator = e.LocatorOf(line), Line = line, Stored = e.Stored, Reference = e.ReferenceOf(line) };
        }

        /// <summary>The book ids of the documents under <paramref name="prefix"/> (a folder or a file path,
        /// whole segments; empty = every document).</summary>
        public List<long> BooksUnder(string prefix)
        {
            string p = UserSpaceIndex.NormalizePath(prefix ?? "");
            var books = new List<long>();
            lock (_gate)
                foreach (var kv in _docs)
                    if (p.Length == 0 || kv.Key == p || (kv.Key.StartsWith(p, StringComparison.Ordinal) && kv.Key[p.Length] == '/'))
                        books.Add(UserSpaceIndex.IdBase + kv.Value.No);
            return books;
        }
    }

    /// <summary>The document numbers of every user index open in this process, so a put picks a number free
    /// across ALL of them: a collision between indexes searched together never reaches the host. (An index
    /// written while the others were closed can still collide; a re-put then picks a free number.)</summary>
    internal static class DocumentNumberPool
    {
        private static readonly object Gate = new object();
        private static long _nextUid = 1;
        private static readonly Dictionary<long, List<(long Uid, string Path)>> Pool = new Dictionary<long, List<(long, string)>>();
        /// <summary>The numbers each open index holds in <see cref="Pool"/>: a sync or drop of one
        /// index touches its own numbers only, not those of every open index (issue #55 item 209).</summary>
        private static readonly Dictionary<long, HashSet<long>> ByUid = new Dictionary<long, HashSet<long>>();

        public static long Register(UserSpaceIndex index)
        {
            lock (Gate)
            {
                long uid = _nextUid++;
                SyncLocked(uid, index.Committed);
                return uid;
            }
        }

        /// <summary>True when another document (a different path) of any open index has <paramref name="no"/>.</summary>
        public static bool Taken(long no, string path)
        {
            lock (Gate) return Pool.TryGetValue(no, out var v) && v.Any(e => e.Path != path);
        }

        public static void Add(long uid, long no, string path)
        {
            lock (Gate)
            {
                if (!Pool.TryGetValue(no, out var v)) Pool[no] = v = new List<(long, string)>();
                if (!v.Any(e => e.Uid == uid && e.Path == path)) v.Add((uid, path));
                Held(uid).Add(no);
            }
        }

        private static HashSet<long> Held(long uid)
        {
            if (!ByUid.TryGetValue(uid, out var held)) ByUid[uid] = held = new HashSet<long>();
            return held;
        }

        /// <summary>Replaces everything <paramref name="uid"/> holds with the registry's documents.</summary>
        public static void Sync(long uid, Registry reg)
        {
            lock (Gate) SyncLocked(uid, reg);
        }

        /// <summary>After a commit or a rollback of <paramref name="uid"/>: of the numbers it
        /// <paramref name="touched"/> since the last commit, the ones no committed document has are free again.
        /// Costs by those numbers, not by the documents of the open indexes (issue #55 item 209).</summary>
        public static void Settle(long uid, IEnumerable<long> touched, Registry committed)
        {
            lock (Gate)
                foreach (long no in touched)
                {
                    if (committed.PathOf(no) != null) continue;
                    if (ByUid.TryGetValue(uid, out var held)) held.Remove(no);
                    RemoveLocked(uid, no);
                }
        }

        private static void RemoveLocked(long uid, long no)
        {
            if (!Pool.TryGetValue(no, out var v)) return;
            v.RemoveAll(e => e.Uid == uid);
            if (v.Count == 0) Pool.Remove(no);
        }

        public static void Drop(long uid)
        {
            lock (Gate) DropLocked(uid);
        }

        private static void SyncLocked(long uid, Registry reg)
        {
            DropLocked(uid);
            var held = Held(uid);
            foreach (var (no, path) in reg.Numbers())
            {
                if (!Pool.TryGetValue(no, out var v)) Pool[no] = v = new List<(long, string)>();
                v.Add((uid, path));
                held.Add(no);
            }
        }

        private static void DropLocked(long uid)
        {
            if (!ByUid.TryGetValue(uid, out var held)) return;
            ByUid.Remove(uid);
            foreach (long no in held) RemoveLocked(uid, no);
        }
    }
}
