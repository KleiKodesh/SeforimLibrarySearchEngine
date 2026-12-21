using System;
using System.Runtime.InteropServices;

namespace SeforimSearch.Engine.Semantic
{
    /// <summary>SeforimSemanticSearch's C ABI (se_sss_*, engine/semantic-ffi) in seforim_search_native.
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
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_open(byte* request, UIntPtr len);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern void se_sss_close(IntPtr engine);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_vectors_info(byte* dir, UIntPtr len);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_coverage(byte* dir, UIntPtr len, IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_covered_books(byte* dir, UIntPtr len, IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_covered_books_stamp(byte* dir, UIntPtr len);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_window_span(byte* text, UIntPtr len, byte window);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern long se_sss_library_version(IntPtr engine);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_info(IntPtr engine);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_model_info(IntPtr engine);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_reload(IntPtr engine);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_search(IntPtr engine, byte* request, UIntPtr len, IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_similar(IntPtr engine, byte* request, UIntPtr len, IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_nearest(IntPtr engine, byte* request, UIntPtr len, IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_embed(IntPtr engine, byte* request, UIntPtr len, IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_query_tokens(IntPtr engine, byte* request, UIntPtr len);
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
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_combined_search(
            Native.IndexHandle index, byte* fullText, UIntPtr fullTextLen, IntPtr engine, byte* request, UIntPtr len,
            IntPtr fullTextCancel, IntPtr cancel);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_combined_need_lines(IntPtr combined);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern int se_sss_combined_add_lines(IntPtr combined, byte* request, UIntPtr len);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern IntPtr se_sss_combined_page(IntPtr combined, ulong offset, ulong count);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] public static extern void se_sss_combined_free(IntPtr combined);
    }
}
