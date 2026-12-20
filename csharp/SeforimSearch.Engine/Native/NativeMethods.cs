using System;
using System.Runtime.InteropServices;

namespace SeforimSearch.Engine.Native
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
    /// The C ABI of seforim_search_native (engine-ffi/src/lib.rs). Strings
    /// cross as UTF-8 pointer + length; status calls return 0 / -1 with the
    /// message in se_last_error.
    /// </summary>
    internal static unsafe class NativeMethods
    {
        private const string Lib = "seforim_search_native";

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_last_error();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_last_error_code();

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
        public static extern uint se_abi_version();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_native_library_path();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_reduce_paired_readings(byte* query, UIntPtr queryLen, out UIntPtr outLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_bytes_free(IntPtr data, UIntPtr len);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_buffer_free(SeBuffer buffer);

        // ── User indexes (issue #44) ──
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern ulong se_user_id_base();

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern UserIndexHandle se_user_index_create(byte* dir, UIntPtr dirLen, byte* options, UIntPtr optionsLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern UserIndexHandle se_user_index_open(byte* dir, UIntPtr dirLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_user_index_handle(UserIndexHandle user);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_user_index_close(IntPtr user);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_attach_users(IndexHandle index, IntPtr* users, UIntPtr count);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern long se_writer_put_document(WriterHandle writer, byte* json, UIntPtr jsonLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern long se_writer_doc_begin(WriterHandle writer, byte* json, UIntPtr jsonLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern long se_writer_doc_lines(WriterHandle writer, byte* json, UIntPtr jsonLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern long se_writer_doc_end(WriterHandle writer);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern long se_writer_delete_documents(WriterHandle writer, byte* json, UIntPtr jsonLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_index_documents(IndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_index_line_sources(IndexHandle index, ulong* ids, UIntPtr count);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_index_line_texts(IndexHandle index, ulong* ids, UIntPtr count);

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
        public static extern IntPtr se_index_info(IndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_index_build_fm_sidecar(IndexHandle index);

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
        public static extern int se_writer_refresh(WriterHandle writer);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_writer_rollback(WriterHandle writer);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_writer_merge_and_close(IntPtr writer);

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
        public static extern ulong se_search_copy_scores(SearchHandle search, ulong offset, ulong count, float* output);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern ulong se_search_copy_next_lines(SearchHandle search, ulong offset, ulong count, ulong* output);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern ulong se_search_copy_windows(SearchHandle search, ulong offset, ulong count, uint* output);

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
        public static extern IntPtr se_search_info(SearchHandle search);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_search_close(IntPtr search);

        // ── Documents index (engine-ffi/src/documents.rs) ──
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern DocsIndexHandle se_docs_create(byte* dir, UIntPtr dirLen, byte* spec, UIntPtr specLen);

        // ── Otzaria's vector set and semantic search (engine-ffi, feature otzaria) ──
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_vectors_open(IndexHandle index, byte* path, UIntPtr pathLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_vectors_close(IndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_vectors_library_changed(IndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_vectors_info(IndexHandle index);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_vectors_add_rows(IndexHandle index, ulong* lineIds, UIntPtr count, byte* content, UIntPtr contentLen, ulong* offsets, byte* notes, UIntPtr notesLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_semantic_search(IndexHandle index, float* query, UIntPtr dims, byte* options, UIntPtr optionsLen, IntPtr token);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_vectors_install(byte* setDir, UIntPtr setDirLen, byte* segment, UIntPtr segmentLen, byte* manifest, UIntPtr manifestLen,
                                                       byte* publishedSha256, UIntPtr publishedLen, byte* modelJson, UIntPtr modelJsonLen, IntPtr token);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_vectors_compact(byte* setDir, UIntPtr setDirLen, byte* policyJson, UIntPtr policyJsonLen, IntPtr token, IntPtr live);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_vectors_dir_info(byte* dir, UIntPtr dirLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_writer_book_chunk_keys(WriterHandle writer, ulong* lineIds, UIntPtr count, byte* content, UIntPtr contentLen, ulong* offsets, byte* notes, UIntPtr notesLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern KnnSetHandle se_knn_open(byte* dir, UIntPtr dirLen, byte* request, UIntPtr requestLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_knn_close(IntPtr set);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_knn_info(KnnSetHandle set);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern long se_knn_prefetch(KnnSetHandle set);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_knn_search(KnnSetHandle set, float* query, UIntPtr dims, byte* request, UIntPtr requestLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern int se_query_runtime_init(byte* path, UIntPtr pathLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern QueryModelHandle se_query_model_open(byte* dir, UIntPtr dirLen, byte* graph, UIntPtr graphLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern void se_query_model_close(IntPtr model);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern long se_query_model_dims(QueryModelHandle model);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern long se_query_embed(QueryModelHandle model, byte* query, UIntPtr queryLen, float* output, UIntPtr outputLen);

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr se_query_tokens(QueryModelHandle model, byte* query, UIntPtr queryLen);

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
