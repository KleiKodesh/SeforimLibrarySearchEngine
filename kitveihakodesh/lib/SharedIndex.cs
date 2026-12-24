using System;
using System.Collections.Generic;
using KitveiHakodesh.Search.Native;

namespace KitveiHakodesh.Search
{
    /// <summary>Which indexes of a set a search reads (<see cref="SearchOptions.Sources"/>,
    /// <see cref="SeforimIndex.AttachPeers"/>).</summary>
    public enum SearchSources
    {
        /// <summary>The index and every attached peer: ONE search over the union of their segments, as over
        /// one combined index (the index alone when no peer is attached).</summary>
        All = 0,
        /// <summary>The index alone.</summary>
        Own = 1,
        /// <summary>The attached peers alone (and the index too when its rules make it a peer).</summary>
        Peers = 2,
    }

    /// <summary>An index's rules (<see cref="SeforimIndex.SetRules"/>); null = unchanged. The defaults allow
    /// the full build and re-sort, and the index is not a peer.</summary>
    public sealed class IndexRules
    {
        /// <summary>The auto writer may run the one-feed full build.</summary>
        public bool? FullBuild { get; set; }
        /// <summary><see cref="SeforimIndexWriter.ResortAndClose"/> is allowed.</summary>
        public bool? Resort { get; set; }
        /// <summary>A search with <see cref="SearchSources.Peers"/> reads this index too.</summary>
        public bool? Peer { get; set; }
    }

    /// <summary>
    /// An index opened as a SHAREABLE handle: it can be attached to other indexes as a peer
    /// (<see cref="SeforimIndex.AttachPeers"/>), and it stays open inside every index it is attached to.
    /// Writers, searches and info go through <see cref="Index"/>. Dispose after the indexes and writers
    /// using it.
    /// </summary>
    public sealed unsafe class SharedSeforimIndex : IDisposable
    {
        private readonly SharedIndexHandle _handle;

        private SharedSeforimIndex(SharedIndexHandle handle)
        {
            _handle = handle;
            Index = SeforimIndex.Wrap(new IndexHandle(NativeMethods.se_shared_index_handle(handle), handle));
        }

        /// <summary>The index (open writers, search it alone). Owned by this object: do not dispose it.</summary>
        public SeforimIndex Index { get; }

        /// <summary>Creates a fresh index in <paramref name="directory"/>, WIPING it (as
        /// <see cref="SeforimIndex.Create(string, IndexOptions?)"/>).</summary>
        public static SharedSeforimIndex Create(string directory, IndexOptions? options = null)
        {
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            byte[] opts = (options ?? new IndexOptions()).ToWire();
            fixed (byte* d = dir)
            fixed (byte* o = opts)
                return new SharedSeforimIndex(Interop.Check(
                    NativeMethods.se_shared_index_create(d, (UIntPtr)dir.Length, o, (UIntPtr)opts.Length)));
        }

        /// <summary>Opens an existing index.</summary>
        public static SharedSeforimIndex Open(string directory)
        {
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            fixed (byte* d = dir)
                return new SharedSeforimIndex(Interop.Check(NativeMethods.se_shared_index_open(d, (UIntPtr)dir.Length)));
        }

        /// <summary>Opens an existing index READ-ONLY (as <see cref="SeforimIndex.OpenReadOnly"/>).</summary>
        public static SharedSeforimIndex OpenReadOnly(string directory)
        {
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            fixed (byte* d = dir)
                return new SharedSeforimIndex(Interop.Check(NativeMethods.se_shared_index_open_ex(d, (UIntPtr)dir.Length, 1)));
        }

        /// <summary>Opens an existing index with the host deciding every merge (as
        /// <see cref="SeforimIndex.OpenNoMerge"/>, <paramref name="warm"/> included).</summary>
        public static SharedSeforimIndex OpenNoMerge(string directory, bool warm = false)
        {
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            fixed (byte* d = dir)
                return new SharedSeforimIndex(Interop.Check(
                    NativeMethods.se_shared_index_open_ex(d, (UIntPtr)dir.Length,
                        SeforimIndex.OpenNoMergeFlag | (warm ? SeforimIndex.OpenWarmFlag : 0))));
        }

        internal SharedIndexHandle Handle => _handle;

        /// <summary>Frees the handle. As the index's last holder (no index it is attached to keeps it) it
        /// WAITS as <see cref="SeforimIndex.Dispose"/> (ABI 89, <c>se_shared_index_close_wait</c>): use it
        /// before deleting or replacing the folder; dispose off the UI thread. The finalizer's close never
        /// waits.</summary>
        public void Dispose()
        {
            _handle.WaitOnRelease = true;
            // the view first: later calls on Index throw ObjectDisposedException, and the shared index
            // closes when the last call running through the view returns
            Index.DisposeView();
            _handle.Dispose();
        }
    }

    public sealed unsafe partial class SeforimIndex
    {
        /// <summary>Attaches a SET of peers, replacing the earlier set (empty detaches): a search then reads this
        /// index and every peer as ONE index (<see cref="SearchSources"/>). Every peer must have this index's
        /// options and extend its fields; ids must be unique across the set (the caller's). A peer already
        /// disposed throws <see cref="ObjectDisposedException"/> and the earlier set stays; one disposed later
        /// stays open here while attached.</summary>
        public void AttachPeers(IReadOnlyList<SharedSeforimIndex> peers)
        {
            if (peers == null) throw new ArgumentNullException(nameof(peers));
            var raw = new IntPtr[Math.Max(1, peers.Count)];
            // the array hides the handles from P/Invoke: a reference on each keeps a peer another thread
            // disposes alive until the call has taken its own (a closed one throws here)
            var held = new List<SharedIndexHandle>(peers.Count);
            try
            {
                for (int i = 0; i < peers.Count; i++)
                {
                    var peer = peers[i].Handle;
                    bool added = false;
                    peer.DangerousAddRef(ref added);
                    held.Add(peer);
                    raw[i] = peer.DangerousGetHandle();
                }
                fixed (IntPtr* p = raw)
                    Interop.Check(NativeMethods.se_index_attach_peers(_handle, p, (UIntPtr)held.Count));
            }
            finally
            {
                foreach (var peer in held) peer.DangerousRelease();
            }
        }

        /// <summary>Sets this index's rules (kept while it is open; set them again after every open).</summary>
        public void SetRules(IndexRules rules)
        {
            if (rules == null) throw new ArgumentNullException(nameof(rules));
            var w = new WireWriter().BeginObject();
            if (rules.FullBuild.HasValue) w.Field("full_build", rules.FullBuild.Value);
            if (rules.Resort.HasValue) w.Field("resort", rules.Resort.Value);
            if (rules.Peer.HasValue) w.Field("peer", rules.Peer.Value);
            byte[] json = w.End().ToBytes();
            fixed (byte* j = json)
                Interop.Check(NativeMethods.se_index_set_rules(_handle, j, (UIntPtr)json.Length));
        }

        /// <summary>The stored values of the text column <paramref name="field"/> (declared with
        /// <see cref="IndexField.Stored"/>) for these line ids, in this index alone as searches see it now:
        /// null for an unknown id or a line without a value.</summary>
        public IReadOnlyList<string?> StoredTexts(string field, IReadOnlyList<long> lineIds)
        {
            if (lineIds == null) throw new ArgumentNullException(nameof(lineIds));
            byte[] f = Interop.ToUtf8(field);
            var ids = new ulong[Math.Max(1, lineIds.Count)];
            for (int i = 0; i < lineIds.Count; i++) ids[i] = (ulong)lineIds[i];
            IntPtr raw;
            fixed (byte* fp = f.Length == 0 ? new byte[1] : f)
            fixed (ulong* p = ids)
                raw = NativeMethods.se_index_stored_texts(_handle, fp, (UIntPtr)f.Length, p, (UIntPtr)lineIds.Count);
            var list = (List<object?>)Wire.Take(raw)!;
            var result = new List<string?>(list.Count);
            foreach (var o in list) result.Add(o as string);
            return result;
        }
    }

    public sealed unsafe partial class SeforimIndexWriter
    {
        /// <summary>Queues lines with values of the schema's own columns (<see cref="LineDocument.Values"/>,
        /// <see cref="IndexOptions.ExtraFields"/>), in one call. The lines are checked whole first: an unknown
        /// column or a wrong value adds none. Not visible to searches until <see cref="Commit"/>.</summary>
        public void AddLines(IReadOnlyList<LineDocument> lines)
        {
            if (lines == null) throw new ArgumentNullException(nameof(lines));
            var w = new WireWriter().BeginArray();
            foreach (var l in lines)
            {
                w.BeginObject().Field("line_id", l.LineId).Field("position", l.Position).Field("book_id", l.BookId)
                    .Field("text", l.IndexedText);
                if (l.ScopeKey.HasValue) w.Field("scope_key", l.ScopeKey.Value);
                if (l.NoCross) w.Field("no_cross", true);
                if (l.Values != null && l.Values.Count > 0)
                {
                    w.Name("values").BeginObject();
                    foreach (var v in l.Values) w.Field(v.Key, v.Value ?? "");
                    w.End();
                }
                w.End();
            }
            byte[] json = w.End().ToBytes();
            long r;
            fixed (byte* j = json) r = NativeMethods.se_writer_add_lines_values(_handle, j, (UIntPtr)json.Length);
            if (r < 0) throw new SeforimEngineException(Interop.LastError());
        }
    }
}
