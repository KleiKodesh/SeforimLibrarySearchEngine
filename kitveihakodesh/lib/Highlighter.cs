using System;
using System.Collections.Generic;
using KitveiHakodesh.Search.Native;

namespace KitveiHakodesh.Search
{
    /// <summary>
    /// The snippets of a finished search opened from its saved matcher
    /// (<see cref="SearchSession.SaveMatcher"/>): the texts of the rows to show in, their marks out.
    /// Needs no index and no search, so a host that keeps its hits scrolls through them reading only
    /// the shown rows' texts, also after the index was updated or closed. Holds the matched terms
    /// only. One thread at a time.
    /// </summary>
    public sealed unsafe class Highlighter : IDisposable
    {
        private readonly HighlighterHandle _handle;

        private Highlighter(HighlighterHandle handle) { _handle = handle; }

        /// <summary>Opens saved bytes with <paramref name="contextWords"/> words of context a side;
        /// <paramref name="allMatches"/>: every match of the whole text marked instead of the best
        /// window. Bytes that are damaged or of another version throw a
        /// <see cref="SeforimEngineException"/> of kind <see cref="EngineErrorKind.SavedMatcher"/>.</summary>
        public static Highlighter Open(byte[] savedMatcher, int contextWords, bool allMatches = false)
        {
            if (savedMatcher == null) throw new ArgumentNullException(nameof(savedMatcher));
            if (contextWords < 0) throw new ArgumentOutOfRangeException(nameof(contextWords));
            fixed (byte* p = savedMatcher)
                return new Highlighter(Interop.Check(NativeMethods.se_highlighter_open(
                    p, (UIntPtr)savedMatcher.Length, (uint)contextWords, allMatches ? 1u : 0u)));
        }

        /// <summary>Each row's snippet, as <see cref="SearchSession.LocatePairs"/> gives it (the same
        /// engine code): a row is a hit's text and, for a hit with <see cref="PlacedHit.NextLineId"/>,
        /// its next line's (<paramref name="nextTexts"/> left out: none has one). Null: the text does
        /// not match. Term ids are this highlighter's own (<see cref="TakeNewTerms"/>).</summary>
        public Snippet?[] Highlight(IReadOnlyList<string> texts, IReadOnlyList<string?>? nextTexts = null)
        {
            int n = texts.Count;
            if (n == 0) return Array.Empty<Snippet?>();
            return Snippet.ReadPairs(SearchSession.WithPairs(texts, nextTexts ?? new string?[n], (p, l, np, nl) =>
                Interop.TakeBuffer(NativeMethods.se_highlighter_highlight(_handle, p, l, np, nl, (UIntPtr)n))), n);
        }

        /// <summary>Terms added to the term table since the previous call, in id order: a mark's term id
        /// indexes the concatenation of every call's result.</summary>
        public List<string> TakeNewTerms() => SearchSession.Terms(NativeMethods.se_highlighter_take_new_terms(_handle));

        public void Dispose() => _handle.Dispose();
    }
}
