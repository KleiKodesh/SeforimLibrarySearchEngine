using System;
using System.Collections.Generic;
using KitveiHakodesh.Search.Native;

namespace KitveiHakodesh.Search
{
    /// <summary>
    /// The update lock of an index directory (ABI 70): ONE updater per directory across processes, so
    /// Otzaria and Kitvei HaKodesh can use the same index at once. Writers, the background merge and the
    /// engine's sidecar repair take it themselves; take it yourself to keep a whole multi-step update
    /// (many writers and commits) your own. Readers never take it. The OS releases it when the process
    /// ends, however it ends. Another process holding it: <see cref="Take"/> throws a
    /// <see cref="SeforimEngineException"/> with <see cref="SeforimEngineException.IsBusy"/>.
    /// </summary>
    public sealed unsafe class UpdateLock : IDisposable
    {
        private readonly UpdateLockHandle _handle;
        private UpdateLock(UpdateLockHandle handle) { _handle = handle; }

        /// <summary>Takes the update lock of <paramref name="directory"/> (created if missing), or joins
        /// this process's hold. <paramref name="owner"/>: plain text naming this program, shown to other
        /// processes by <see cref="Owner"/>. When the other process holds it for the engine's own sidecar
        /// repair, that repair is asked to stop and is waited for up to 2 s.</summary>
        public static UpdateLock Take(string directory, string? owner = null)
        {
            if (directory == null) throw new ArgumentNullException(nameof(directory));
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            byte[] own = Interop.ToUtf8(owner);
            fixed (byte* d = dir)
            fixed (byte* o = own)
                return new UpdateLock(Interop.Check(
                    NativeMethods.se_update_lock_take(d, (UIntPtr)dir.Length, o, (UIntPtr)own.Length)));
        }

        /// <summary>Who holds the update lock of <paramref name="directory"/>; null when it is free.</summary>
        public static UpdateLockOwner? Owner(string directory)
        {
            if (directory == null) throw new ArgumentNullException(nameof(directory));
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            object? value;
            fixed (byte* d = dir)
                value = Wire.Take(NativeMethods.se_update_owner(d, (UIntPtr)dir.Length), true);
            if (!(value is Dictionary<string, object?> o)) return null;
            return new UpdateLockOwner
            {
                Pid = Json.ToLong(o["pid"]),
                StartedMs = Json.ToLong(o["started_ms"]),
                Phase = (string)o["phase"]!,
                Host = o.TryGetValue("host", out object? h) ? h as string ?? "" : "",
                Here = o.TryGetValue("here", out object? here) && here is bool b && b,
            };
        }

        /// <summary>Releases this hold (the directory's lock goes when this process's last holder,
        /// a writer or the background merge included, lets go).</summary>
        public void Dispose() => _handle.Dispose();
    }

    /// <summary>The holder of an index directory's update lock (<see cref="UpdateLock.Owner"/>).</summary>
    public sealed class UpdateLockOwner
    {
        /// <summary>The holding process's id (0 when its record is being written).</summary>
        public long Pid { get; set; }

        /// <summary>When the hold started (Unix ms).</summary>
        public long StartedMs { get; set; }

        /// <summary><c>writing</c> (an update or a writer), <c>merging</c> (the background merge) or
        /// <c>sidecar</c> (the engine's sidecar repair; it yields to <see cref="UpdateLock.Take"/>).</summary>
        public string Phase { get; set; } = "";

        /// <summary>The owner text the holder gave (<see cref="UpdateLock.Take"/>); "" when none.</summary>
        public string Host { get; set; } = "";

        /// <summary>True when the holder is this process.</summary>
        public bool Here { get; set; }
    }
}
