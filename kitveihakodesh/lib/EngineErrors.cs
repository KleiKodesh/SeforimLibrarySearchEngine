using System;
using System.Collections.Generic;
using System.Text;

namespace KitveiHakodesh.Search
{
    /// <summary>Thrown when the native engine reports an error.</summary>
    public sealed class SeforimEngineException : Exception
    {
        public SeforimEngineException(string message) : base(message) { }

        /// <summary>A resume (<see cref="SearchOptions.AfterPosition"/> with
        /// <see cref="SearchOptions.ResumeStamp"/>) found the index changed since the first
        /// page: restart the search from the start (issue #12).</summary>
        public bool IsStaleResume => Message.StartsWith("stale resume:", StringComparison.Ordinal);

        /// <summary>The fixed start of the engine's error for an index of an older layout that it no
        /// longer reads (a C ABI contract): delete the directory, create the index fresh, feed it again.</summary>
        public const string NeedsRebuildPrefix = "index needs rebuild: ";

        /// <summary>The index has an older layout the engine does not read (see <see cref="NeedsRebuildPrefix"/>).</summary>
        public bool NeedsRebuild => Message.StartsWith(NeedsRebuildPrefix, StringComparison.Ordinal);

        /// <summary>The fixed start of the engine's busy error (ABI 70): another process holds the index's
        /// update lock (the message names the owner), or the index is being replaced elsewhere.</summary>
        public const string BusyPrefix = "busy: ";

        /// <summary>Another holder has the index (see <see cref="BusyPrefix"/>): keep searching the
        /// current snapshot and retry later (<see cref="UpdateLock.Owner"/> says who).</summary>
        public bool IsBusy => Message.StartsWith(BusyPrefix, StringComparison.Ordinal);
    }
}
