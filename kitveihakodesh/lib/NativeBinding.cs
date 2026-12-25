// The C# binding of the engine's C ABI (seforim_search_native; engine/src/ffi.rs): P/Invoke
// declarations, safe handles, the ABI version check and SeforimSemanticSearch's se_sss_* calls.
// One file, thin; the API over it is in Engine/.
using System;
using System.Runtime.InteropServices;
using System.Text;
using KitveiHakodesh.Search.Native;

namespace KitveiHakodesh.Search
{
    /// <summary>
    /// The C ABI check: the native library's <c>se_abi_version()</c> must equal
    /// <see cref="Expected"/> (<c>SE_ABI_VERSION</c> in engine/src/ffi.rs; dev/release/check_sync.py
    /// keeps them in sync). Every public entry point runs <see cref="EnsureLoaded"/> once.
    /// </summary>
    public static class NativeAbi
    {
        /// <summary>The C ABI version this package was built for.</summary>
        public const int Expected = 97;

        private static readonly object Gate = new object();
        private static volatile bool _checked;

        /// <summary>The loaded library's ABI version (0 = older than ABI versioning).</summary>
        public static int Loaded
        {
            get
            {
                try { return (int)NativeMethods.se_abi_version(); }
                catch (EntryPointNotFoundException) { return 0; }
            }
        }

        /// <summary>The path the native library was loaded from ("" when unknown).</summary>
        public static string LoadedPath
        {
            get
            {
                try { return Interop.FromUtf8Z(NativeMethods.se_native_library_path()); }
                catch (EntryPointNotFoundException) { return ""; }
            }
        }

        /// <summary>Checks the loaded library once; throws <see cref="SeforimEngineException"/>
        /// naming both versions and the library path on a mismatch.</summary>
        public static void EnsureLoaded()
        {
            if (_checked) return;
            lock (Gate)
            {
                if (_checked) return;
                Verify(Loaded, LoadedPath, Expected);
                _checked = true;
            }
        }

        /// <summary>Switches the engine's structured data to MessagePack (ABI 39,
        /// <c>se_set_wire_format(1)</c>): every request this package builds is written as
        /// MessagePack and every result is read from MessagePack, with no JSON text anywhere
        /// between the engine and the caller. Process-wide; call it once at startup, before
        /// opening any index. Public types and behaviour are unchanged. Without it the engine
        /// speaks JSON (the default, as for the Dart package and tools).</summary>
        public static void UseMessagePack()
        {
            EnsureLoaded();
            lock (Gate)
            {
                if (Wire.MessagePack) return;
                Interop.Check(NativeMethods.se_set_wire_format(1));
                Wire.SetMessagePack();
            }
        }

        /// <summary>True after <see cref="UseMessagePack"/>.</summary>
        public static bool MessagePackEnabled => Wire.MessagePack;

        /// <summary>Throws unless <paramref name="loaded"/> == <paramref name="expected"/>.</summary>
        public static void Verify(int loaded, string path, int expected = Expected)
        {
            if (loaded == expected) return;
            string where = string.IsNullOrEmpty(path) ? "seforim_search_native (path unknown)" : path;
            throw new SeforimEngineException(
                "seforim_search_native ABI mismatch: the .NET package KitveiHakodesh.Search needs ABI " + expected +
                ", the library at \"" + where + "\" has ABI " +
                (loaded == 0 ? "0 (older than ABI versioning)" : loaded.ToString()) +
                ". Use the native library built for this package version.");
        }
    }
}

namespace KitveiHakodesh.Search.Native
{
    /// <summary>A u32 buffer owned by the native library (see se_buffer_free).</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal struct SeBuffer
    {
        public IntPtr Data;
        public UIntPtr Len;
        public UIntPtr Cap;
    }

    /// <summary>
    /// The C ABI of seforim_search_native (engine/src/ffi.rs). Strings
    /// cross as UTF-8 pointer + length; status calls return 0 / -1 with the
    /// message in se_last_error.
    /// </summary>
    internal static unsafe class NativeMethods
    {
        private const string Lib = "seforim_search_native";

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_last_error();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_string_free(IntPtr s);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_set_wire_format(uint format);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern uint se_wire_format();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_msgpack_free(IntPtr blob);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_version();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_build_info();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern uint se_abi_version();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_native_library_path();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_reduce_paired_readings(byte* query, UIntPtr queryLen, out UIntPtr outLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_bytes_free(IntPtr data, UIntPtr len);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_buffer_free(SeBuffer buffer);

        // ── Shared indexes, peers, rules, host columns ──
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern SharedIndexHandle se_shared_index_create(byte* dir, UIntPtr dirLen, byte* options, UIntPtr optionsLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern SharedIndexHandle se_shared_index_open(byte* dir, UIntPtr dirLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_shared_index_handle(SharedIndexHandle shared);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_shared_index_close(IntPtr shared);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_shared_index_close_wait(IntPtr shared);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_attach_peers(IndexHandle index, IntPtr* peers, UIntPtr count);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_set_rules(IndexHandle index, byte* json, UIntPtr jsonLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern long se_writer_add_lines_values(WriterHandle writer, byte* json, UIntPtr jsonLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_index_stored_texts(IndexHandle index, byte* field, UIntPtr fieldLen, ulong* ids, UIntPtr count);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_first_values(IndexHandle index, byte* field, UIntPtr fieldLen, ulong* keys, UIntPtr count, ulong* values);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_search_count(IndexHandle index, byte* request, UIntPtr requestLen, CancelTokenHandle token);

        // ── Index ──
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IndexHandle se_index_create(byte* dir, UIntPtr dirLen, byte* options, UIntPtr optionsLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IndexHandle se_index_open(byte* dir, UIntPtr dirLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_exists(byte* dir, UIntPtr dirLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_index_close(IntPtr index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_index_close_wait(IntPtr index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_index_info(IndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_build_fm_sidecar(IndexHandle index, CancelTokenHandle token);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_has_fm_sidecar(IndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_set_fm_auto_repair(IndexHandle index, int on);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_fm_sidecar_rebuilding(IndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_index_fm_sidecar_problem(IndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern long se_index_num_lines(IndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_reload(IndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_release_memory(IndexHandle index);

        // ── One index directory, several processes (ABI 70) ──
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IndexHandle se_index_open_ex(byte* dir, UIntPtr dirLen, uint flags);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern SharedIndexHandle se_shared_index_open_ex(byte* dir, UIntPtr dirLen, uint flags);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern DocsIndexHandle se_docs_open_ex(byte* dir, UIntPtr dirLen, uint flags);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_changed(IndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_reload_if_changed(IndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_docs_changed(DocsIndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_docs_reload_if_changed(DocsIndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern UpdateLockHandle se_update_lock_take(byte* dir, UIntPtr dirLen, byte* owner, UIntPtr ownerLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_update_lock_free(IntPtr lockHandle);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_update_owner(byte* dir, UIntPtr dirLen);

        // ── Writer ──
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern WriterHandle se_writer_open(IndexHandle index, UIntPtr heapBytes, UIntPtr numThreads);

        public const uint SE_WRITER_LOW_PRIORITY = 1;
        public const uint SE_WRITER_AUTO = 2;

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern ulong se_writer_memory_budget(WriterHandle writer);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_thread_background_begin();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_thread_background_end();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern WriterHandle se_writer_open_ex(IndexHandle index, UIntPtr heapBytes, UIntPtr numThreads, uint flags);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_writer_add(WriterHandle writer, ulong lineId, ulong position, ulong bookId,
                                               byte* text, UIntPtr textLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_writer_add_line(WriterHandle writer, ulong lineId, ulong position, ulong bookId,
                                                    ulong scopeKey, uint flags, byte* text, UIntPtr textLen);

        /// <summary>Line flags of se_writer_add_line: no phrase crosses the line; <c>scopeKey</c> is given.</summary>
        public const uint SE_LINE_NO_CROSS = 1;
        public const uint SE_LINE_HAS_SCOPE_KEY = 2;

        // 1 = found (written to value), 0 = none, -1 = error
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_scope_of(IndexHandle index, ulong key, out ulong value);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_scope_before(IndexHandle index, ulong group, ulong sort, out ulong value);

        // as of the last commit
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_writer_scope_of(WriterHandle writer, ulong key, out ulong value);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_writer_scope_before(WriterHandle writer, ulong group, ulong sort, out ulong value);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_writer_delete(WriterHandle writer, ulong lineId);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_writer_delete_book(WriterHandle writer, ulong bookId);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_start_background_merge(IndexHandle index, ulong* bookIds, UIntPtr count, uint flags);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_background_merge_state(IndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_wait_background_merge(IndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_stop_background_merge(IndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_writer_commit(WriterHandle writer, byte* payload, UIntPtr payloadLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_writer_rollback(WriterHandle writer);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_writer_merge_and_close(IntPtr writer, CancelTokenHandle token);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_resort_progress_new();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_resort_progress_get(IntPtr progress, out uint stage, out ulong done, out ulong total);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_resort_progress_free(IntPtr progress);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern long se_writer_resort_and_close(IntPtr writer, ulong* bookIds, UIntPtr count,
                                                             CancelTokenHandle token, IntPtr progress);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_writer_close(IntPtr writer);

        // ── Index lifecycle (ABI 83) ──
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_writer_close_wait(IntPtr writer);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern uint se_index_format();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_set_search_threads(uint threads);

        // ── Search ──
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern SearchHandle se_search(IndexHandle index, byte* request, UIntPtr requestLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern ulong se_search_hit_count(SearchHandle search);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern ulong se_search_copy_hits(SearchHandle search, ulong offset, ulong count, ulong* output);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern SeBuffer se_search_locate_batch(SearchHandle search, IntPtr* texts, UIntPtr* lens, UIntPtr count);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern SeBuffer se_search_locate_lines(SearchHandle search, long* hitIndexes, UIntPtr* lineCounts,
                                                             UIntPtr hitCount, ulong* lineIds, IntPtr* texts, UIntPtr* lens);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern SeBuffer se_search_hit_positions(SearchHandle search, ulong* lineIds, UIntPtr count);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern SeBuffer se_search_window_terms(SearchHandle search, ulong* lineIds, UIntPtr count);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern ulong se_search_copy_scores(SearchHandle search, ulong offset, ulong count, float* output);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern ulong se_search_copy_next_lines(SearchHandle search, ulong offset, ulong count, ulong* output);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern ulong se_search_copy_windows(SearchHandle search, ulong offset, ulong count, uint* output);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern SeBuffer se_search_window_words(SearchHandle search, ulong offset, ulong count);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_search_save_matcher(SearchHandle search, UIntPtr* outLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern HighlighterHandle se_highlighter_open(byte* bytes, UIntPtr len, uint contextWords, uint mode);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern SeBuffer se_highlighter_highlight(HighlighterHandle highlighter, IntPtr* texts, UIntPtr* lens,
                                                               IntPtr* nextTexts, UIntPtr* nextLens, UIntPtr count);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_highlighter_take_new_terms(HighlighterHandle highlighter);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_highlighter_close(IntPtr highlighter);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern SeBuffer se_search_finish_windows(SearchHandle search, uint* windows, IntPtr* texts, UIntPtr* lens,
                                                               IntPtr* nextTexts, UIntPtr* nextLens, UIntPtr count);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern SeBuffer se_search_locate_pairs(SearchHandle search, IntPtr* texts, UIntPtr* lens,
                                                             IntPtr* nextTexts, UIntPtr* nextLens, UIntPtr count);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern long se_search_count_batch_pairs(SearchHandle search, IntPtr* texts, UIntPtr* lens,
                                                              IntPtr* nextTexts, UIntPtr* nextLens, UIntPtr count);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_search_take_new_terms(SearchHandle search);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_search_group_terms(SearchHandle search);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern SearchHandle se_search_cancellable(IndexHandle index, byte* request, UIntPtr requestLen, CancelTokenHandle token);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern SearchHandle se_search_stream(IndexHandle index, byte* request, UIntPtr requestLen, CancelTokenHandle token);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_search_stream_pull(SearchHandle search, ulong minHits, long timeoutMs);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_last_error_cancelled();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern uint se_last_error_kind();

        /// <summary>Hybrid search (<c>se_hybrid_search</c>): <paramref name="vectors"/> an se_sss engine or zero.</summary>
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_hybrid_search(IndexHandle index, IntPtr vectors, byte* request, UIntPtr requestLen, CancelTokenHandle token);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern HybridSessionHandle se_hybrid_session_new(byte* request, UIntPtr requestLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_hybrid_session_page(IndexHandle index, IntPtr vectors, HybridSessionHandle session, UIntPtr offset, UIntPtr k, CancelTokenHandle token);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_hybrid_session_set_votes(HybridSessionHandle session, byte* votes, UIntPtr votesLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_hybrid_session_add_texts(HybridSessionHandle session, ulong* ids, IntPtr* texts, UIntPtr* lens, UIntPtr count);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_hybrid_session_add_book_rows(HybridSessionHandle session, byte* request, UIntPtr requestLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_hybrid_session_free(IntPtr session);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern CancelTokenHandle se_cancel_token_new();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_cancel_token_cancel(IntPtr token);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_cancel_token_free(IntPtr token);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_search_count_needs_text(SearchHandle search);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern long se_search_count_batch(SearchHandle search, IntPtr* texts, UIntPtr* lens, UIntPtr count);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_search_counts(SearchHandle search);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_find_in_texts(byte* request, UIntPtr requestLen, IntPtr* texts, UIntPtr* lens, UIntPtr count,
                                                     CancelTokenHandle token);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_search_info(SearchHandle search);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_search_close(IntPtr search);

        // ── Documents index (engine/src/ffi.rs) ──
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern DocsIndexHandle se_docs_create(byte* dir, UIntPtr dirLen, byte* spec, UIntPtr specLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern DocsIndexHandle se_docs_open(byte* dir, UIntPtr dirLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_docs_close(IntPtr index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_docs_info(DocsIndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_docs_reload(DocsIndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern DocsWriterHandle se_docs_writer_open(DocsIndexHandle index, ulong heapBytes, uint numThreads);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern long se_docs_writer_add(DocsWriterHandle writer, byte* docs, UIntPtr docsLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern long se_docs_writer_add_batch(DocsWriterHandle writer, byte* batch, UIntPtr batchLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_docs_writer_delete(DocsWriterHandle writer, byte* query, UIntPtr queryLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_docs_writer_commit(DocsWriterHandle writer, byte* payload, UIntPtr payloadLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_docs_writer_rollback(DocsWriterHandle writer);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_docs_writer_merge(DocsWriterHandle writer);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_docs_writer_close(IntPtr writer);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern DocsMatchesHandle se_docs_search(DocsIndexHandle index, byte* query, UIntPtr queryLen,
                                                              byte* request, UIntPtr requestLen, IntPtr cancel);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_docs_matches_free(IntPtr matches);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern ulong se_docs_matches_count(DocsMatchesHandle matches);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern ulong se_docs_matches_addresses(DocsMatchesHandle matches, ulong* output);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern ulong se_docs_matches_scores(DocsMatchesHandle matches, float* output);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_docs_matches_column_size(DocsMatchesHandle matches, uint column, out ulong values, out ulong bytes);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_docs_matches_numbers(DocsMatchesHandle matches, uint column, uint* counts, ulong* values);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_docs_matches_blobs(DocsMatchesHandle matches, uint column, uint* counts, uint* lengths, byte* bytes);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern ulong se_docs_matches_positions_size(DocsMatchesHandle matches, uint term);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_docs_matches_positions(DocsMatchesHandle matches, uint term, uint* counts, uint* values);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern ulong se_docs_matches_presence_words(DocsMatchesHandle matches);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_docs_matches_presence(DocsMatchesHandle matches, ulong* bits);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern ulong se_docs_matches_flag_words(DocsMatchesHandle matches);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_docs_matches_flags(DocsMatchesHandle matches, ulong* bits);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_docs_matches_document(DocsIndexHandle index, DocsMatchesHandle matches, ulong address);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_docs_terms(DocsIndexHandle index, byte* field, UIntPtr fieldLen,
                                                  byte* prefix, UIntPtr prefixLen, ulong limit);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern CompletionHandle se_completion_open(IndexHandle index, byte* options, UIntPtr optionsLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_completion_set_text(CompletionHandle session, byte* text, UIntPtr textLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_completion_add_texts(CompletionHandle session, ulong* lineIds, UIntPtr count, byte* content,
                                                         UIntPtr contentLen, ulong* offsets, ulong* missing, UIntPtr missingCount);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_completion_next(CompletionHandle session, IndexHandle index, IntPtr token);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_completion_close(IntPtr session);
    }
}

namespace KitveiHakodesh.Search.Native
{
    /// <summary>Owns a native index pointer; freed exactly once.</summary>
    internal sealed class IndexHandle : SafeHandle
    {
        public IndexHandle() : base(IntPtr.Zero, true) { }

        /// <summary>A view of an index the engine owns elsewhere (a user index's own handle):
        /// never closed from here.</summary>
        internal IndexHandle(IntPtr borrowed) : base(IntPtr.Zero, false) { SetHandle(borrowed); _borrowed = true; }

        private readonly bool _borrowed;
        private readonly System.Threading.ManualResetEventSlim _released = new System.Threading.ManualResetEventSlim(false);

        /// <summary>After <c>Dispose</c>: waits until the release ran (it runs on the thread whose
        /// native call held the handle last, when that call returns). Returns at once for a
        /// borrowed view or a handle that was never valid (no release runs for them). Never call
        /// it from inside a native call on this handle (a callback): it would wait for itself.</summary>
        internal void WaitReleased()
        {
            if (_borrowed || handle == IntPtr.Zero && !_releaseStarted) return;
            _released.Wait();
        }

        private volatile bool _releaseStarted;

        /// <summary>A view of the index a <see cref="SharedIndexHandle"/> owns: it holds a reference
        /// on <paramref name="owner"/> while it lives, so the shared index is closed only after this
        /// view is disposed and every native call through it has returned.</summary>
        internal IndexHandle(IntPtr borrowed, SharedIndexHandle owner) : base(IntPtr.Zero, true)
        {
            bool added = false;
            owner.DangerousAddRef(ref added);
            _owner = owner;
            SetHandle(borrowed);
        }

        private readonly SharedIndexHandle? _owner;
        public override bool IsInvalid => handle == IntPtr.Zero;

        /// <summary>Set by an explicit Dispose: the release waits until nothing of the index runs on
        /// (<c>se_index_close_wait</c>); the finalizer's release never waits.</summary>
        internal volatile bool WaitOnRelease;

        protected override bool ReleaseHandle()
        {
            _releaseStarted = true;
            try
            {
                // a shared index's view: the owner closes the index once this reference goes
                if (_owner != null) { _owner.DangerousRelease(); return true; }
                if (WaitOnRelease) NativeMethods.se_index_close_wait(handle);
                else NativeMethods.se_index_close(handle);
                return true;
            }
            finally { _released.Set(); }
        }
    }

    /// <summary>Owns a native shareable index pointer; freed exactly once. The index stays
    /// open inside every index it is attached to as a peer.</summary>
    internal sealed class SharedIndexHandle : SafeHandle
    {
        public SharedIndexHandle() : base(IntPtr.Zero, true) { }
        public override bool IsInvalid => handle == IntPtr.Zero;

        /// <summary>Set by an explicit Dispose: the release waits as <c>se_shared_index_close_wait</c>
        /// (only when this handle held the index last); the finalizer's release never waits.</summary>
        internal volatile bool WaitOnRelease;

        protected override bool ReleaseHandle()
        {
            if (WaitOnRelease) NativeMethods.se_shared_index_close_wait(handle);
            else NativeMethods.se_shared_index_close(handle);
            return true;
        }
    }

    /// <summary>Owns a native writer pointer; freed exactly once.</summary>
    internal sealed class WriterHandle : SafeHandle
    {
        public WriterHandle() : base(IntPtr.Zero, true) { }
        public override bool IsInvalid => handle == IntPtr.Zero;
        protected override bool ReleaseHandle() { NativeMethods.se_writer_close(handle); return true; }

        /// <summary>Hands the pointer to a native call that consumes it. Once handed over, closed or
        /// disposed it throws <see cref="ObjectDisposedException"/> (never passes a freed pointer on).</summary>
        public IntPtr Detach()
        {
            if (IsClosed || IsInvalid) throw new ObjectDisposedException(nameof(SeforimIndexWriter));
            IntPtr h = handle;
            SetHandleAsInvalid();
            // SetHandleAsInvalid keeps the field: cleared so a later Detach sees an invalid handle
            SetHandle(IntPtr.Zero);
            return h;
        }
    }

    /// <summary>Owns a native search pointer; freed exactly once.</summary>
    internal sealed class SearchHandle : SafeHandle
    {
        public SearchHandle() : base(IntPtr.Zero, true) { }
        public override bool IsInvalid => handle == IntPtr.Zero;
        protected override bool ReleaseHandle() { NativeMethods.se_search_close(handle); return true; }
    }

    /// <summary>Owns a native highlighter pointer; freed exactly once.</summary>
    internal sealed class HighlighterHandle : SafeHandle
    {
        public HighlighterHandle() : base(IntPtr.Zero, true) { }
        public override bool IsInvalid => handle == IntPtr.Zero;
        protected override bool ReleaseHandle() { NativeMethods.se_highlighter_close(handle); return true; }
    }

    /// <summary>Owns a native autocomplete session; freed exactly once.</summary>
    internal sealed class CompletionHandle : SafeHandle
    {
        public CompletionHandle() : base(IntPtr.Zero, true) { }
        public override bool IsInvalid => handle == IntPtr.Zero;
        protected override bool ReleaseHandle() { NativeMethods.se_completion_close(handle); return true; }
    }

    /// <summary>Owns a native cancel token; freed exactly once (a search holding
    /// it keeps its own reference inside the engine).</summary>
    internal sealed class CancelTokenHandle : SafeHandle
    {
        public CancelTokenHandle() : base(IntPtr.Zero, true) { }
        public override bool IsInvalid => handle == IntPtr.Zero;
        protected override bool ReleaseHandle() { NativeMethods.se_cancel_token_free(handle); return true; }
    }

    /// <summary>Owns an opened semantic engine (se_sss_open); closed exactly once, never while a call
    /// holds it (SemanticEngine.Use).</summary>
    internal sealed class SssEngineHandle : SafeHandle
    {
        public SssEngineHandle() : base(IntPtr.Zero, true) { }
        public override bool IsInvalid => handle == IntPtr.Zero;
        protected override bool ReleaseHandle() { KitveiHakodesh.Search.Semantic.SssNative.se_sss_close(handle); return true; }
    }

    /// <summary>Owns a combined search paging session (se_hybrid_session_new); freed exactly once,
    /// never while a call holds it.</summary>
    internal sealed class HybridSessionHandle : SafeHandle
    {
        public HybridSessionHandle() : base(IntPtr.Zero, true) { }
        public override bool IsInvalid => handle == IntPtr.Zero;
        protected override bool ReleaseHandle() { NativeMethods.se_hybrid_session_free(handle); return true; }
    }

    /// <summary>Owns a held update lock (se_update_lock_take); released exactly once.</summary>
    internal sealed class UpdateLockHandle : SafeHandle
    {
        public UpdateLockHandle() : base(IntPtr.Zero, true) { }
        public override bool IsInvalid => handle == IntPtr.Zero;
        protected override bool ReleaseHandle() { NativeMethods.se_update_lock_free(handle); return true; }
    }

    /// <summary>Owns a native documents index pointer; freed exactly once.</summary>
    internal sealed class DocsIndexHandle : SafeHandle
    {
        public DocsIndexHandle() : base(IntPtr.Zero, true) { }
        public override bool IsInvalid => handle == IntPtr.Zero;
        protected override bool ReleaseHandle() { NativeMethods.se_docs_close(handle); return true; }
    }

    /// <summary>Owns a native documents writer pointer; freed exactly once.</summary>
    internal sealed class DocsWriterHandle : SafeHandle
    {
        public DocsWriterHandle() : base(IntPtr.Zero, true) { }
        public override bool IsInvalid => handle == IntPtr.Zero;
        protected override bool ReleaseHandle() { NativeMethods.se_docs_writer_close(handle); return true; }
    }

    /// <summary>Owns a documents search's matches; freed exactly once.</summary>
    internal sealed class DocsMatchesHandle : SafeHandle
    {
        public DocsMatchesHandle() : base(IntPtr.Zero, true) { }
        public override bool IsInvalid => handle == IntPtr.Zero;
        protected override bool ReleaseHandle() { NativeMethods.se_docs_matches_free(handle); return true; }
    }

    /// <summary>UTF-8 marshalling and native-error helpers.</summary>
    internal static class Interop
    {
        private static readonly UTF8Encoding Utf8 = new UTF8Encoding(false);

        public static byte[] ToUtf8(string? s) => s == null ? Array.Empty<byte>() : Utf8.GetBytes(s);

        public static unsafe string FromUtf8Z(IntPtr p)
        {
            if (p == IntPtr.Zero) return "";
            byte* b = (byte*)p;
            int len = 0;
            while (b[len] != 0) len++;
            return Utf8.GetString(b, len);
        }

        /// <summary>The native library's last error for this thread.</summary>
        public static string LastError()
        {
            string message = FromUtf8Z(NativeMethods.se_last_error());
            return message.Length == 0 ? "unknown native error" : message;
        }

        /// <summary>The exception for the last native error: an
        /// <see cref="OperationCanceledException"/> when the search was cancelled.</summary>
        public static Exception Fail(string message)
        {
            if (NativeMethods.se_last_error_cancelled() != 0) return new OperationCanceledException(message);
            uint kind = NativeMethods.se_last_error_kind();
            return new SeforimEngineException(message, kind >= 1 && kind <= 8 ? (EngineErrorKind)kind : EngineErrorKind.Other);
        }

        /// <summary>Throws when a status call failed.</summary>
        public static void Check(int status)
        {
            if (status != 0) throw Fail(LastError());
        }

        /// <summary>Throws when a handle-returning call failed.</summary>
        public static T Check<T>(T handle) where T : SafeHandle
        {
            if (handle.IsInvalid) throw Fail(LastError());
            return handle;
        }

        /// <summary>Reads and frees an engine-owned JSON string.</summary>
        public static string TakeString(IntPtr p)
        {
            if (p == IntPtr.Zero) throw Fail(LastError());
            try { return FromUtf8Z(p); }
            finally { NativeMethods.se_string_free(p); }
        }

        /// <summary>Copies and frees engine-owned UTF-8 bytes given as pointer + length
        /// (an embedded NUL is kept).</summary>
        public static unsafe string TakeBytes(IntPtr p, UIntPtr len)
        {
            if (p == IntPtr.Zero) throw Fail(LastError());
            try { return Utf8.GetString((byte*)p, checked((int)(ulong)len)); }
            finally { NativeMethods.se_bytes_free(p, len); }
        }

        /// <summary>Copies and frees engine-owned bytes given as pointer + length.</summary>
        public static byte[] TakeRawBytes(IntPtr p, UIntPtr len)
        {
            if (p == IntPtr.Zero) throw Fail(LastError());
            try
            {
                var bytes = new byte[checked((int)(ulong)len)];
                Marshal.Copy(p, bytes, 0, bytes.Length);
                return bytes;
            }
            finally { NativeMethods.se_bytes_free(p, len); }
        }

        /// <summary>Copies and frees an engine-owned u32 buffer.</summary>
        public static uint[] TakeBuffer(SeBuffer buffer)
        {
            if (buffer.Data == IntPtr.Zero && (ulong)buffer.Len == 0 && (ulong)buffer.Cap == 0)
            {
                // Either an empty result or an error; errors leave a message.
                string error = FromUtf8Z(NativeMethods.se_last_error());
                if (error.Length != 0) throw Fail(error);
                return Array.Empty<uint>();
            }
            try
            {
                int len = checked((int)(ulong)buffer.Len);
                var result = new uint[len];
                if (len > 0)
                {
                    var asInts = new int[len];
                    Marshal.Copy(buffer.Data, asInts, 0, len);
                    Buffer.BlockCopy(asInts, 0, result, 0, len * 4);
                }
                return result;
            }
            finally
            {
                NativeMethods.se_buffer_free(buffer);
            }
        }
    }
}

namespace KitveiHakodesh.Search.Semantic
{
    /// <summary>SeforimSemanticSearch's C ABI (se_sss_*, engine/src/ffi.rs) in seforim_search_native.
    /// Strings cross as UTF-8 pointer + length; results in the wire format (free as the rest).</summary>
    internal static unsafe class SssNative
    {
        private const string Lib = "seforim_search_native";

        // An explicit static constructor (no beforefieldinit) runs before the first call of any
        // se_sss_* below: the ABI check every public entry point of the package makes.
        static SssNative() => NativeAbi.EnsureLoaded();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_last_error();
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_cancel_new();
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern void se_sss_cancel(IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern void se_sss_cancel_free(IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern SssEngineHandle se_sss_open(byte* request, UIntPtr len);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern void se_sss_close(IntPtr engine);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_vectors_info(byte* dir, UIntPtr len);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_coverage(byte* dir, UIntPtr len, IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_covered_books(byte* dir, UIntPtr len, IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_covered_books_stamp(byte* dir, UIntPtr len);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_window_span(byte* text, UIntPtr len, byte window);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_window_passages(byte* request, UIntPtr len);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern long se_sss_library_version(IntPtr engine);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_info(IntPtr engine);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_model_info(IntPtr engine);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_reload(IntPtr engine);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_search(IntPtr engine, byte* request, UIntPtr len, IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_similar(IntPtr engine, byte* request, UIntPtr len, IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_nearest(IntPtr engine, byte* request, UIntPtr len, IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_embed(IntPtr engine, byte* request, UIntPtr len, IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_query_tokens(IntPtr engine, byte* request, UIntPtr len);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_relocate(IntPtr engine, byte* request, UIntPtr len);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_highlights(IntPtr engine, byte* request, UIntPtr len, IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_highlights_now(IntPtr engine, byte* request, UIntPtr len);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_compact(IntPtr engine, byte* policy, UIntPtr len, IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_verify(IntPtr engine, IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_retire_previous(IntPtr engine, IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_update_start(byte* request, UIntPtr len);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_update_progress(IntPtr update);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern void se_sss_update_cancel(IntPtr update);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_update_wait(IntPtr update);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern void se_sss_update_free(IntPtr update);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_http_next(IntPtr update, uint waitMs);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern int se_sss_http_head(IntPtr update, ulong id, ushort status, byte* headers, UIntPtr len);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern int se_sss_http_body(IntPtr update, ulong id, byte* data, UIntPtr len, uint waitMs);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern int se_sss_http_end(IntPtr update, ulong id, byte* error, UIntPtr len);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_vectors_format(byte* dir, UIntPtr len);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_model_check(byte* request, UIntPtr len, IntPtr cancel);
    }
}
