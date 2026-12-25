using System;
using System.Collections.Generic;
using System.Text;

namespace KitveiHakodesh.Search
{
    /// <summary>
    /// Exact totals of a search (Otzaria's count / countByBook): the lines that
    /// pass every filter, in all and per book id.
    /// </summary>
    public sealed class HitCounts
    {
        public HitCounts(long total, IReadOnlyDictionary<long, long> byBook, long validated, bool exact)
        {
            Total = total; ByBook = byBook; Validated = validated; Exact = exact;
        }
        /// <summary>Lines that passed, among the hits counted so far.</summary>
        public long Total { get; }
        /// <summary>Lines per book id (books with none absent).</summary>
        public IReadOnlyDictionary<long, long> ByBook { get; }
        /// <summary>Hits counted so far, from the first in hit order.</summary>
        public long Validated { get; }
        /// <summary>True when every hit is counted: the numbers are final.</summary>
        public bool Exact { get; }
    }

    /// <summary>
    /// A search's totals without its hits (<see cref="SeforimIndex.Count"/>).
    /// </summary>
    public sealed class SearchCount
    {
        public SearchCount(long total, IReadOnlyDictionary<long, long> byBook, bool exact, bool truncated, bool declined,
                           IReadOnlyList<string> notices)
        {
            Total = total; ByBook = byBook; Exact = exact; Truncated = truncated; Declined = declined; Notices = notices;
        }
        /// <summary>Lines passing every filter; when <see cref="Exact"/> is false, every candidate
        /// line (an upper bound: an index without positions whose rule the line texts decide, or a
        /// line regex; count through a search then).</summary>
        public long Total { get; }
        /// <summary>Lines per book id (books with none absent).</summary>
        public IReadOnlyDictionary<long, long> ByBook { get; }
        /// <summary>See <see cref="Total"/>.</summary>
        public bool Exact { get; }
        /// <summary>A word hit its expansion cap (<see cref="SearchInfo.Truncated"/>).</summary>
        public bool Truncated { get; }
        /// <summary>The search was declined (<see cref="SearchInfo.Declined"/>): no count.</summary>
        public bool Declined { get; }
        /// <summary>How the search was served (<see cref="SearchInfo.Notices"/>).</summary>
        public IReadOnlyList<string> Notices { get; }
    }

    /// <summary>One hit for <see cref="SearchSession.LocateLines"/>: its index in the search's hits
    /// (-1 when unknown) and its lines, document order: the matched line, and for a short
    /// window its neighbour lines (empty texts are skipped).</summary>
    public readonly struct HitLines
    {
        public HitLines(long hitIndex, IReadOnlyList<(long LineId, string Text)> lines)
        {
            HitIndex = hitIndex;
            Lines = lines;
        }

        public long HitIndex { get; }
        public IReadOnlyList<(long LineId, string Text)> Lines { get; }
    }

    /// <summary>A matching line (in the search's order, catalog by default): only the ids the index keeps. Any
    /// other placement (line index, section) comes from SQLite by line id.</summary>
    public readonly struct PlacedHit
    {
        public PlacedHit(long position, long lineId, long bookId) : this(position, lineId, bookId, null) { }
        public PlacedHit(long position, long lineId, long bookId, long? nextLineId) : this(position, lineId, bookId, nextLineId, null) { }
        public PlacedHit(long position, long lineId, long bookId, long? nextLineId, float? score)
        {
            Position = position; LineId = lineId; BookId = bookId; NextLineId = nextLineId; Score = score;
        }

        /// <summary>The hit's BM25 score over the global statistics of the whole index set searched (identical
        /// to one combined index) when the search ran with <see cref="SearchOptions.WithScores"/>; null
        /// otherwise. A cross-line hit is scored on its first line.</summary>
        public float? Score { get; }
        public long Position { get; }
        public long LineId { get; }
        public long BookId { get; }
        /// <summary>Cross-line matching: the next line's id when the match may continue onto
        /// it. Locate the hit with both texts (<see cref="SearchSession.LocatePairs"/>).</summary>
        public long? NextLineId { get; }
    }

    /// <summary>
    /// A located snippet (FtsLib's SnippetDescriptor fields as copied onto FtsHit).
    /// Offsets are UTF-16 units into the text that was located — .NET string
    /// indices.
    /// </summary>
    public sealed class Snippet
    {
        public const int FlagLeadingEllipsis = 1;
        public const int FlagTrailingEllipsis = 2;

        /// <summary>Raw span of the tightest window (smaller = closer).</summary>
        public int Score { get; internal set; }
        /// <summary>Words between the matched slots in the tightest window.</summary>
        public int WordDistance { get; internal set; }
        /// <summary>Words the window spans after context expansion.</summary>
        public int WindowWordCount { get; internal set; }
        public int Start { get; internal set; }
        public int End { get; internal set; }
        /// <summary>(start, length, termId) triples; termId indexes the session's term table.</summary>
        public int[] Marks { get; internal set; } = Array.Empty<int>();
        /// <summary>Term ids of the best window's own matched words, no context word, in word order:
        /// what a relevance sort reads, whatever context is shown. Empty for a line regex.</summary>
        public int[] WindowTerms { get; internal set; } = Array.Empty<int>();
        /// <summary><see cref="FlagLeadingEllipsis"/> | <see cref="FlagTrailingEllipsis"/>.</summary>
        public int Flags { get; internal set; }

        /// <summary>A cross-line snippet: offsets are into <c>line + "\n" + nextLine</c> and this
        /// is the UTF-16 offset of that "\n" (render it as a line break). Null: in-line.</summary>
        public int? BreakAt { get; internal set; }

        public bool LeadingEllipsis => (Flags & FlagLeadingEllipsis) != 0;
        public bool TrailingEllipsis => (Flags & FlagTrailingEllipsis) != 0;

        /// <summary>Fewer words than the per-side context ("short"): the host may
        /// locate again over a longer text, e.g. the line joined with its neighbours.</summary>
        public bool IsShort(int contextWords) => WindowWordCount < contextWords;

        /// <summary>Reads one record of the native flat format: header, marks, window terms.</summary>
        internal static Snippet Read(uint[] data, ref int i)
        {
            var s = new Snippet
            {
                Score = Clamp(data[i]),
                WordDistance = Clamp(data[i + 1]),
                WindowWordCount = Clamp(data[i + 2]), // u32::MAX: no window (a line regex snippet is the whole line)
                Start = (int)data[i + 3],
                End = (int)data[i + 4],
                Flags = (int)data[i + 5],
            };
            int marks = (int)data[i + 6] * 3, terms = (int)data[i + 7];
            i += 8;
            s.Marks = Ints(data, ref i, marks);
            s.WindowTerms = Ints(data, ref i, terms);
            return s;
        }

        /// <summary><paramref name="count"/> values from <paramref name="i"/> on.</summary>
        internal static int[] Ints(uint[] data, ref int i, int count)
        {
            if (count == 0) return Array.Empty<int>();
            var values = new int[count];
            for (int k = 0; k < count; k++) values[k] = (int)data[i + k];
            i += count;
            return values;
        }

        /// <summary>The snippets of <paramref name="n"/> rows as the calls that take next lines pack
        /// them: 0, 1 + a snippet, or 2 + the break + a snippet.</summary>
        internal static Snippet?[] ReadPairs(uint[] data, int n)
        {
            var results = new Snippet?[n];
            int at = 0;
            for (int i = 0; i < n; i++)
            {
                uint kind = data[at++];
                if (kind == 0) continue;
                int? brk = kind == 2 ? (int?)data[at++] : null;
                var s = Read(data, ref at);
                s.BreakAt = brk;
                results[i] = s;
            }
            return results;
        }

        private static int Clamp(uint v) => v > int.MaxValue ? int.MaxValue : (int)v;
    }

    /// <summary>
    /// A hit's word-level descriptor (<see cref="SearchOptions.WordWindows"/>): which way of
    /// matching passed and its best window as the word positions of the first and last matched
    /// words, decided from the index positions with no text. <see cref="None"/>: no descriptor
    /// (a cross-line pair, located from its two lines).
    /// </summary>
    public readonly struct WordWindow : IEquatable<WordWindow>
    {
        public WordWindow(uint matcher, uint left, uint right)
        {
            Matcher = matcher;
            Left = left;
            Right = right;
        }

        public static readonly WordWindow None = new WordWindow(uint.MaxValue, uint.MaxValue, uint.MaxValue);

        public uint Matcher { get; }
        public uint Left { get; }
        public uint Right { get; }
        public bool IsNone => Matcher == uint.MaxValue;

        public bool Equals(WordWindow other) => Matcher == other.Matcher && Left == other.Left && Right == other.Right;
        public override bool Equals(object? obj) => obj is WordWindow w && Equals(w);
        public override int GetHashCode() => (int)(Matcher * 31 + Left * 17 + Right);
    }
}
