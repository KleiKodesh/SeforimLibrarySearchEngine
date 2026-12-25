using System;
using System.Collections.Generic;
using System.Text;

namespace KitveiHakodesh.Search
{
    /// <summary>What kind of failure a <see cref="SeforimEngineException"/> is (C ABI 94,
    /// <c>se_last_error_kind</c>: read from the engine's error itself, never its text).</summary>
    public enum EngineErrorKind
    {
        /// <summary>None of the kinds below (a request the index cannot serve, a bug...).</summary>
        Other = 1,
        /// <summary>The search's cancel token was cancelled.</summary>
        Cancelled = 2,
        /// <summary>Held elsewhere for now (another process updates the index, a lock taken): retry later.</summary>
        Busy = 3,
        /// <summary>The index must be built again (an older or another layout, or damage the engine detects).</summary>
        NeedsRebuild = 4,
        /// <summary>A resume found the index changed since the first page.</summary>
        StaleResume = 5,
        /// <summary>An I/O failure that may pass (access denied, a file in use, out of memory...).</summary>
        Passing = 6,
        /// <summary>The index's files are missing or corrupted: build it again.</summary>
        Damaged = 7,
        /// <summary>A saved matcher's bytes (<see cref="Highlighter.Open"/>) are damaged or of another
        /// version: search again and save it anew.</summary>
        SavedMatcher = 8,
    }

    /// <summary>Thrown when the native engine reports an error.</summary>
    public sealed class SeforimEngineException : Exception
    {
        public SeforimEngineException(string message) : this(message, EngineErrorKind.Other) { }

        public SeforimEngineException(string message, EngineErrorKind kind) : base(message) { Kind = kind; }

        /// <summary>The failure's kind (the engine's, for errors it reports).</summary>
        public EngineErrorKind Kind { get; }

        /// <summary>A resume (<see cref="SearchOptions.AfterPosition"/> with
        /// <see cref="SearchOptions.ResumeStamp"/>) found the index changed since the first
        /// page: restart the search from the start (issue #12).</summary>
        public bool IsStaleResume => Kind == EngineErrorKind.StaleResume;

        /// <summary>The fixed start of the engine's error for an index of an older layout that it no
        /// longer reads (a C ABI contract): delete the directory, create the index fresh, feed it again.</summary>
        public const string NeedsRebuildPrefix = "index needs rebuild: ";

        /// <summary>The index has an older layout the engine does not read (see <see cref="NeedsRebuildPrefix"/>).</summary>
        public bool NeedsRebuild => Kind == EngineErrorKind.NeedsRebuild;

        /// <summary>The fixed start of the engine's busy error (ABI 70): another process holds the index's
        /// update lock (the message names the owner), or the index is being replaced elsewhere.</summary>
        public const string BusyPrefix = "busy: ";

        /// <summary>Another holder has the index (see <see cref="BusyPrefix"/>): keep searching the
        /// current snapshot and retry later (<see cref="UpdateLock.Owner"/> says who).</summary>
        public bool IsBusy => Kind == EngineErrorKind.Busy;
    }
}
