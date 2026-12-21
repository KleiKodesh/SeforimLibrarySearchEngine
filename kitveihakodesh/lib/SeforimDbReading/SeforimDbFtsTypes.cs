using System;

namespace KitveiHakodesh.SeforimDbReading.SeforimDbFullTextSearch
{
    /// <summary>Where a line sits: book and reading position (FtsLib dropped the TOC entry).</summary>
    public readonly struct FtsDocumentPlacement
    {
        public FtsDocumentPlacement(long bookId, int lineIndex)
        {
            BookId = bookId;
            LineIndex = lineIndex;
        }

        public long BookId { get; }
        public int LineIndex { get; }
    }

    /// <summary>
    /// A snippet's TEXT (Core's FtsSnippetText): the matched line's own text and, for a short
    /// window only, the plain context around it - the same book's non-empty lines up to
    /// <see cref="SeforimDbFtsSnippets.NeighbourLineRadius"/> before and after, each side
    /// joined by single spaces in document order. Empty sides for a line that is not short.
    /// </summary>
    public sealed class FtsSnippetText
    {
        public long LineId { get; set; }
        public string Text { get; set; } = "";
        public string Before { get; set; } = "";
        public string After { get; set; } = "";
        /// <summary>The line's row could not be decoded: <see cref="Text"/> is empty (issue #13).</summary>
        public bool Unreadable { get; set; }
    }

    /// <summary>Snippet constants of the seforim.db reads.</summary>
    public static class SeforimDbFtsSnippets
    {
        /// <summary>How many lines per side a SHORT snippet's context reaches (same book only;
        /// Core's SeforimDbFtsCorpus.SnippetNeighbourLineRadius).</summary>
        public const int NeighbourLineRadius = 2;
    }
}
