using System;
using System.Collections.Generic;
using System.Text;

namespace SeforimSearch.Engine
{
    /// <summary>The kind of a native engine error (C ABI <c>se_last_error_code</c>).</summary>
    public enum SeforimErrorCode
    {
        /// <summary>No native error (thrown by the package itself).</summary>
        None = 0,
        /// <summary>Any other error (IO, a lock, a damaged file, a bad request, ...).</summary>
        Other = 1,
        /// <summary>The search was cancelled.</summary>
        Cancelled = 2,
        /// <summary>A resume found the index changed since the first page.</summary>
        StaleResume = 3,
        /// <summary>The index on disk is of a format / schema this engine does not read (or has
        /// no schema spec): delete the directory, create the index fresh, feed it again.</summary>
        NeedsRebuild = 4,
        /// <summary>The index was written by a newer engine (its version stamp, index_stamp.json, is
        /// newer than this engine reads): do NOT delete or rebuild it; update the app or use another
        /// directory.</summary>
        NewerEngine = 5,
    }

    /// <summary>Thrown when the native engine reports an error.</summary>
    public sealed class SeforimEngineException : Exception
    {
        public SeforimEngineException(string message) : this(message, SeforimErrorCode.Other) { }

        public SeforimEngineException(string message, SeforimErrorCode code) : base(message) { Code = code; }

        /// <summary>The fixed start of the engine's "index needs rebuild" message (display only).</summary>
        [Obsolete("Branch on Code == SeforimErrorCode.NeedsRebuild (NeedsRebuild), not on the message.")]
        public const string NeedsRebuildPrefix = "index needs rebuild: ";

        /// <summary>The C ABI value as a code (unknown values read as <see cref="SeforimErrorCode.Other"/>).</summary>
        internal static SeforimErrorCode FromNative(int code) =>
            code >= 0 && code <= (int)SeforimErrorCode.NewerEngine ? (SeforimErrorCode)code : SeforimErrorCode.Other;

        /// <summary>The error's kind, as the engine reported it.</summary>
        public SeforimErrorCode Code { get; }

        /// <summary>A resume (<see cref="SearchOptions.AfterPosition"/> with
        /// <see cref="SearchOptions.ResumeStamp"/>) found the index changed since the first
        /// page: restart the search from the start (issue #12).</summary>
        public bool IsStaleResume => Code == SeforimErrorCode.StaleResume;

        /// <summary>The index has a format / schema the engine does not read
        /// (<see cref="SeforimErrorCode.NeedsRebuild"/>): delete it and build it afresh.</summary>
        public bool NeedsRebuild => Code == SeforimErrorCode.NeedsRebuild;

        /// <summary>The index was written by a newer engine (<see cref="SeforimErrorCode.NewerEngine"/>):
        /// leave it as is.</summary>
        public bool IsFromNewerEngine => Code == SeforimErrorCode.NewerEngine;
    }

    /// <summary>How an index is built. Fixed at creation.</summary>
    public sealed class IndexOptions
    {
        /// <summary>Store word positions. Off: a smaller index; word distance is
        /// still validated, from the line text by the snippet locator.</summary>
        public bool Positions { get; set; } = true;

        /// <summary>Keep nikud/te'amim in indexed terms (canonical order) and flag the lines
        /// that carry a mark. Every search ignores the marks unless
        /// <see cref="WalkOptions.MatchNikud"/> / <see cref="WalkOptions.MatchTeamim"/> asks
        /// for them (Otzaria's vocalized search), so default results equal the
        /// mark-stripped index's.</summary>
        public bool KeepMarks { get; set; }

        /// <summary>The line columns after the text field, in order (part of the index format).</summary>
        private static readonly string[] LineColumns = { "line_first", "line_last", "line_flags", "section_id",
            "chunk_key", "line_hash", "text_hash", "line_check", "window_keys" };

        /// <summary>The declared fields' names in order (what <see cref="ToWire"/> declares): an index whose stored
        /// fields do not start with these was built from an older schema.</summary>
        internal List<string> FieldNames()
        {
            var names = new List<string> { "line_id", "position", "book_id", "text" };
            if (KeepMarks) names.Add("marked");
            names.AddRange(LineColumns);
            return names;
        }

        /// <summary>The line index's schema: the engine holds no field names, so this package
        /// declares them (the line profile) and tells the engine which field plays which role.
        /// The field order is part of the index format.</summary>
        internal byte[] ToWire()
        {
            var w = new WireWriter().BeginObject().Name("schema").BeginObject().Name("fields").BeginArray();
            Number(w, "line_id", indexed: true, fast: true);
            Number(w, "position", indexed: false, fast: true);
            Number(w, "book_id", indexed: false, fast: true);
            w.BeginObject().Field("name", "text").Field("type", "text").Field("indexed", true)
                .Field("positions", Positions).Field("tokenizer", KeepMarks ? "hebrew_marked" : "hebrew").End();
            if (KeepMarks) Number(w, "marked", indexed: true, fast: false);
            foreach (string name in LineColumns)
                Number(w, name, indexed: false, fast: true);
            w.End().Name("roles").BeginObject()
                .Field("key", "line_id").Field("sort", "position").Field("group", "book_id").Field("text", "text")
                .Field("first_word", "line_first").Field("last_word", "line_last")
                .Field("flags", "line_flags").Field("scope", "section_id");
            if (KeepMarks) w.Field("marked", "marked");
            return w.End().End().End().ToBytes();
        }

        private static void Number(WireWriter w, string name, bool indexed, bool fast) =>
            w.BeginObject().Field("name", name).Field("type", "u64").Field("indexed", indexed).Field("fast", fast).End();
    }

    /// <summary>The state of an open index.</summary>
    public sealed class IndexInfo
    {
        public long NumLines { get; internal set; }
        public bool Positions { get; internal set; }
        public bool KeepMarks { get; internal set; }

        /// <summary>The payload committed with the last commit (resume watermark,
        /// provenance stamp, …), or null.</summary>
        public string? Payload { get; internal set; }
    }

    /// <summary>One line to index. Bare minimum: the index works in tandem with
    /// seforim.db, so it keeps only the line id, catalog position and book id (for
    /// filtered search); placement such as line index or section is read from SQLite
    /// by line id.</summary>
    public struct LineDocument
    {
        public long LineId;
        /// <summary>Rank in the library's catalog order: results are returned in it by default.</summary>
        public long Position;
        public long BookId;
        /// <summary>The raw line text (HTML allowed).</summary>
        public string Text;
        /// <summary>The line whose section this line belongs to (same-section scope): a footnote
        /// line's anchor line, added before it (Otzaria indexes a note inside its line). Null
        /// (every other line): the writer applies Otzaria's rule, a new section at each heading
        /// line (text starting with &lt;h). The rule runs in this package's writer (the engine
        /// stores the key it is given), over the lines in the order they are added.</summary>
        public long? SectionOf;
        /// <summary>The line's scope key (same-section scope: the lines sharing a key form one
        /// scope), when the caller decides it itself: stored as is, and the lines after it
        /// continue from it as from a computed key. Null (the default): the writer computes
        /// it (see <see cref="SectionOf"/>).</summary>
        public long? ScopeKey;
        /// <summary>No phrase continues into or out of this line (cross-line matching): set
        /// for headings (Otzaria's rule). The line's word count is computed by the engine.</summary>
        public bool NoCross;
    }

    /// <summary>How the typo option (שגיאות כתיב) expands a word.</summary>
    public enum TypoMode
    {
        /// <summary>Exactly Otzaria: edit distance 1 (its Levenshtein-1 scan) for a
        /// lone word of 4+ letters with typo as its only option; otherwise
        /// Otzaria's sampled list (confusions, transpositions, deletions,
        /// insertions of 13 letters; 3 letters: confusions only).</summary>
        Otzaria = 0,
        /// <summary>Edit distance 1 for every 4+-letter word in every combination
        /// (confusions only for 3 letters, nothing for 2 or fewer).</summary>
        FullEdit1 = 1,
    }

    /// <summary>Which rules the ktiv male / haser option uses.</summary>
    public enum KtivRules
    {
        /// <summary>Otzaria's vav / yod rules (default).</summary>
        Otzaria = 0,
        /// <summary>FtsLib's KetivExpander rules (cap 40), the walk's core forms.</summary>
        FtsLib = 1,
    }

    /// <summary>Hebrew walk options for a word (Otzaria's search options).</summary>
    public sealed class WalkOptions
    {
        /// <summary>קידומות דקדוקיות (Otzaria's slots: ו מ דא כש כ ב ש ל ה ד, then כש כ ב ש ל ה ד, then ה).</summary>
        public bool GrammarPrefixes { get; set; }
        /// <summary>סיומות דקדוקיות.</summary>
        public bool GrammarSuffixes { get; set; }
        /// <summary>קידומות ארמיות (ד/דא/א).</summary>
        public bool AramaicPrefixes { get; set; }
        /// <summary>סיומות ארמיות (ה↔א, ם↔ן).</summary>
        public bool AramaicSuffixes { get; set; }
        /// <summary>כתיב מלא/חסר.</summary>
        public bool KtivMaleHaser { get; set; }
        /// <summary>Which rules <see cref="KtivMaleHaser"/> uses. Default
        /// <see cref="KtivRules.Otzaria"/>; the C# demo (FtsLib rules) sets <see cref="KtivRules.FtsLib"/>.</summary>
        public KtivRules KtivRules { get; set; }
        /// <summary>חלק ממילה.</summary>
        public bool PartOfWord { get; set; }
        /// <summary>קידומות (מתקדם): any letters before.</summary>
        public bool AdvancedPrefixes { get; set; }
        /// <summary>סיומות (מתקדם): any letters after.</summary>
        public bool AdvancedSuffixes { get; set; }
        /// <summary>התעלם מגרשיים.</summary>
        public bool IgnoreQuotes { get; set; }
        /// <summary>Index terms must match as written. Off (default, Otzaria):
        /// a term also matches by its quote-free form, so רמבם finds רמב"ם.</summary>
        public bool ExactQuotes { get; set; }
        /// <summary>שגיאות כתיב, expanded per <see cref="TypoMode"/>.</summary>
        public bool SpellingErrors { get; set; }
        /// <summary>Which typo behaviour <see cref="SpellingErrors"/> uses. Default
        /// <see cref="TypoMode.Otzaria"/>.</summary>
        public TypoMode TypoMode { get; set; }
        /// <summary>Otzaria's match_nikud: typed nikud required on its letter, untyped marks
        /// free, only lines that carry a mark. Needs a KeepMarks index (else an error).</summary>
        public bool MatchNikud { get; set; }
        /// <summary>Otzaria's match_taamim: the same for te'amim.</summary>
        public bool MatchTeamim { get; set; }

        /// <summary>קידומות (מתקדם): max letters before the word. Null = default
        /// (3, or 5 for a word of ≤3 letters).</summary>
        public int? PrefixMaxLetters { get; set; }

        /// <summary>סיומות (מתקדם): max letters after the word. Null = default
        /// (5, or 7 for a word of ≤3 letters).</summary>
        public int? SuffixMaxLetters { get; set; }

        /// <summary>חלק ממילה: max letters on each side. Null = default
        /// (3, or 2 for a word of ≥4 letters).</summary>
        public int? PartOfWordMaxLetters { get; set; }

        /// <summary>קידומות דקדוקיות: max total letters of a stacked prefix.
        /// Null = no cap (Otzaria's full set).</summary>
        public int? GrammarPrefixMaxLetters { get; set; }

        internal void Write(WireWriter w)
        {
            w.BeginObject();
            void Flag(string name, bool value)
            {
                if (value) w.Field(name, true);
            }
            void Limit(string name, int? value)
            {
                if (value.HasValue) w.Field(name, Math.Max(0, value.Value));
            }
            Limit("prefix_max_letters", PrefixMaxLetters);
            Limit("suffix_max_letters", SuffixMaxLetters);
            Limit("part_of_word_max_letters", PartOfWordMaxLetters);
            Limit("grammar_prefix_max_letters", GrammarPrefixMaxLetters);
            Flag("grammar_prefixes", GrammarPrefixes);
            Flag("grammar_suffixes", GrammarSuffixes);
            Flag("aramaic_prefixes", AramaicPrefixes);
            Flag("aramaic_suffixes", AramaicSuffixes);
            Flag("ktiv_male_haser", KtivMaleHaser);
            Flag("part_of_word", PartOfWord);
            Flag("advanced_prefixes", AdvancedPrefixes);
            Flag("advanced_suffixes", AdvancedSuffixes);
            Flag("ignore_quotes", IgnoreQuotes);
            Flag("exact_quotes", ExactQuotes);
            Flag("spelling_errors", SpellingErrors);
            if (TypoMode == TypoMode.FullEdit1) w.Field("typo_mode", "full_edit1");
            if (KtivRules == KtivRules.FtsLib) w.Field("ktiv_rules", "ftslib");
            Flag("match_nikud", MatchNikud);
            Flag("match_teamim", MatchTeamim);
            w.End();
        }
    }

    /// <summary>One AND slot of a query.</summary>
    public abstract class QueryGroup
    {
        internal abstract void Write(WireWriter w);

        /// <summary>A word with walk options.</summary>
        public static QueryGroup Word(string word, WalkOptions? options = null) => new WordGroup(word, options ?? new WalkOptions());

        /// <summary>A wildcard pattern (* and ?). Any letter count, any '?'
        /// count, '*' unbounded (the walk cap is the only limit); a pattern with no required
        /// letter is rejected and skips its slot. <paramref name="ignoreQuotes"/>:
        /// the quote is transparent (FtsLib's quote-free terms).</summary>
        public static QueryGroup Wildcard(string pattern, bool ignoreQuotes = false) => new WildcardGroup(pattern, ignoreQuotes);

        /// <summary>FtsLib's %word / word% / %word%: its GrammarExpander tables
        /// (34 stacked prefixes, 32 suffixes).</summary>
        public static QueryGroup Grammar(string word, bool prefixes, bool suffixes, bool ignoreQuotes = false)
            => new GrammarGroup(word, prefixes, suffixes, ignoreQuotes);

        private sealed class GrammarGroup : QueryGroup
        {
            private readonly string _word;
            private readonly bool _prefixes, _suffixes, _ignoreQuotes;
            public GrammarGroup(string word, bool prefixes, bool suffixes, bool ignoreQuotes)
            {
                _word = word; _prefixes = prefixes; _suffixes = suffixes; _ignoreQuotes = ignoreQuotes;
            }
            internal override void Write(WireWriter w)
            {
                w.BeginObject().Field("kind", "grammar").Field("word", _word)
                    .Field("prefixes", _prefixes).Field("suffixes", _suffixes).Field("ignore_quotes", _ignoreQuotes).End();
            }
        }

        /// <summary>A slot any of the alternatives satisfies (a | b).</summary>
        public static QueryGroup Any(params QueryGroup[] alternatives) => new AnyGroup(alternatives);

        /// <summary>Levenshtein neighbours of a word (word~N), closest first,
        /// capped at 2000. Distance 1..3 (FtsLib's MaxAllowedDistance; 3 needs the
        /// FM-index sidecar, the walk path clamps to 2). With
        /// <paramref name="ignoreQuotes"/> distances are measured on the quote-free
        /// forms, as FtsLib's quote-free terms.</summary>
        public static QueryGroup Fuzzy(string word, int distance, bool ignoreQuotes = false) =>
            new FuzzyGroup(word, distance, ignoreQuotes);

        private sealed class FuzzyGroup : QueryGroup
        {
            private readonly string _word;
            private readonly int _distance;
            private readonly bool _ignoreQuotes;
            public FuzzyGroup(string word, int distance, bool ignoreQuotes)
            {
                _word = word; _distance = distance; _ignoreQuotes = ignoreQuotes;
            }
            internal override void Write(WireWriter w)
            {
                w.BeginObject().Field("kind", "fuzzy").Field("word", _word)
                    .Field("distance", Math.Max(1, Math.Min(3, _distance))).Field("ignore_quotes", _ignoreQuotes).End();
            }
        }

        private sealed class WordGroup : QueryGroup
        {
            private readonly string _word;
            private readonly WalkOptions _options;
            public WordGroup(string word, WalkOptions options) { _word = word; _options = options; }
            internal override void Write(WireWriter w)
            {
                w.BeginObject().Field("kind", "word").Field("word", _word).Name("options");
                _options.Write(w);
                w.End();
            }
        }

        private sealed class WildcardGroup : QueryGroup
        {
            private readonly string _pattern;
            private readonly bool _ignoreQuotes;
            public WildcardGroup(string pattern, bool ignoreQuotes) { _pattern = pattern; _ignoreQuotes = ignoreQuotes; }
            internal override void Write(WireWriter w)
            {
                w.BeginObject().Field("kind", "wildcard").Field("pattern", _pattern).Field("ignore_quotes", _ignoreQuotes).End();
            }
        }

        private sealed class AnyGroup : QueryGroup
        {
            private readonly QueryGroup[] _alternatives;
            public AnyGroup(QueryGroup[] alternatives) { _alternatives = alternatives; }
            internal override void Write(WireWriter w)
            {
                w.BeginObject().Field("kind", "any").Name("alternatives").BeginArray();
                foreach (var a in _alternatives) a.Write(w);
                w.End().End();
            }
        }
    }

    /// <summary>Otzaria's <c>WordMatchMode</c> for <see cref="SearchOptions.WordMatch"/>: how
    /// many slots a line needs, counted by the engine over the slots it searches (a word it
    /// drops is not counted). All = every slot, AnyWord = 1, MostWords = n/2 + 1, AtLeast =
    /// count (at least 1).</summary>
    public sealed class WordMatch
    {
        private readonly string _mode;
        private readonly int _count;

        private WordMatch(string mode, int count)
        {
            _mode = mode;
            _count = count;
        }

        public static WordMatch All() => new WordMatch("all", 0);
        public static WordMatch AnyWord() => new WordMatch("any_word", 0);
        public static WordMatch MostWords() => new WordMatch("most_words", 0);
        public static WordMatch AtLeast(int count) => new WordMatch("at_least", count < 0 ? 0 : count);

        internal void Write(WireWriter w)
        {
            w.BeginObject().Field("mode", _mode);
            if (_mode == "at_least") w.Field("count", _count);
            w.End();
        }
    }

    /// <summary>Otzaria's word proximity, an engine rule of its own (see the engine's
    /// <c>ProximitySpec</c>). With positions it runs in the query; without, the snippet
    /// locator validates it on the line text: both return the same lines.</summary>
    public sealed class Proximity
    {
        private readonly List<int>? _gaps;
        private readonly int _distance;

        private Proximity(List<int>? gaps, int distance)
        {
            _gaps = gaps;
            _distance = distance;
        }

        /// <summary>Groups in query order, at most gaps[i] words between group i and
        /// group i+1 (0 = adjacent); one entry per consecutive pair.</summary>
        public static Proximity Ordered(IEnumerable<int> gaps) => new Proximity(new List<int>(gaps), 0);

        /// <summary>Groups in any order, each at its own word, all inside one window of
        /// (k - 1) * (distance + 1) positions for k groups.</summary>
        public static Proximity AnyOrder(int distance) => new Proximity(null, distance);

        internal void Write(WireWriter w)
        {
            if (_gaps == null)
            {
                w.BeginObject().Field("mode", "any_order").Field("distance", Math.Max(0, _distance)).End();
                return;
            }
            w.BeginObject().Field("mode", "ordered").Name("gaps").BeginArray();
            foreach (int g in _gaps) w.Long(Math.Max(0, g));
            w.End().End();
        }
    }

    /// <summary>A search.</summary>
    public sealed class SearchRequest
    {
        /// <summary>AND across groups, OR within each group's expansion.</summary>
        public List<QueryGroup> Groups { get; } = new List<QueryGroup>();

        /// <summary>Drop hits with more words than this between the matched slots
        /// (מרחק בין מילים). Null = no limit.</summary>
        public int? MaxWordDistance { get; set; }

        /// <summary>Only windows where the groups appear in query order.</summary>
        public bool RequireOrdered { get; set; }

        /// <summary>Words of context per side of the match.</summary>
        public int ContextWords { get; set; } = 8;

        /// <summary>Per-pair spacing (Otzaria's customSpacing): Gaps[i] = max words
        /// between group i and group i+1 (0 = adjacent). Needs an index with
        /// positions; one entry per consecutive pair. Null = not used.</summary>
        public List<int>? Gaps { get; set; }

        /// <summary>Partial matching (Otzaria's wordMatchMode): a line needs only this
        /// many of the groups (anyWord = 1, mostWords = n/2 + 1, atLeast = N; clamped
        /// to 1..n). Null = all groups. Below the group count, MaxWordDistance,
        /// RequireOrdered and Gaps are not applied; the snippet is the tightest window
        /// holding that many groups.</summary>
        public int? MinGroups { get; set; }

        /// <summary>Otzaria's word proximity. When set it is the main query's distance
        /// rule: MaxWordDistance, RequireOrdered and Gaps are ignored for it (they are
        /// FtsLib's rule). MinGroups below the group count wins over it. Null = not used.</summary>
        public Proximity? Proximity { get; set; }

        /// <summary>Otzaria's negative query: lines carrying these words are dropped.
        /// Null = none.</summary>
        public ExcludeSpec? Exclude { get; set; }

        /// <summary>Whole-phrase alternatives ORed with <see cref="Groups"/> (Otzaria's
        /// acronym expansion: רמב"ם ↔ רבי משה בן מיימון). Each phrase's words are adjacent,
        /// in order and all required, whatever the main query's settings.</summary>
        public List<List<QueryGroup>> PhraseAlternatives { get; } = new List<List<QueryGroup>>();

        /// <summary>Filtered search by book: only lines whose book id is in this list come
        /// back (empty list = no hits). Null = every book.</summary>
        public List<long>? Books { get; set; }

        internal byte[] ToWire()
        {
            var w = new WireWriter();
            w.BeginObject().Name("groups").BeginArray();
            foreach (var g in Groups) g.Write(w);
            w.End().Name("max_word_distance");
            if (MaxWordDistance.HasValue) w.Long(MaxWordDistance.Value); else w.Null();
            w.Field("require_ordered", RequireOrdered);
            w.Field("context_words", ContextWords);
            if (Gaps != null)
            {
                w.Name("gaps").BeginArray();
                foreach (int g in Gaps) w.Long(Math.Max(0, g));
                w.End();
            }
            if (MinGroups.HasValue) w.Field("min_groups", MinGroups.Value);
            if (Proximity != null) { w.Name("proximity"); Proximity.Write(w); }
            WritePhrases(w, PhraseAlternatives);
            if (Books != null)
            {
                w.Name("books").BeginArray();
                foreach (long b in Books) w.Long(b);
                w.End();
            }
            if (Exclude != null) { w.Name("exclude"); Exclude.Write(w); }
            return w.End().ToBytes();
        }

        /// <summary>Writes the field phrase_alternatives: [[group, ...], ...] when there are any.</summary>
        internal static void WritePhrases(WireWriter w, List<List<QueryGroup>> phrases)
        {
            if (phrases.Count == 0) return;
            w.Name("phrase_alternatives").BeginArray();
            foreach (var phrase in phrases)
            {
                w.BeginArray();
                foreach (var g in phrase) g.Write(w);
                w.End();
            }
            w.End();
        }
    }

    /// <summary>Otzaria's negative query: the words to exclude, run as a query of their
    /// own with its own distance, order and spacing, always with every word required.
    /// A line matching it is dropped. Several words bound by
    /// <see cref="MaxWordDistance"/> / <see cref="RequireOrdered"/> (without Gaps) are
    /// checked on the line text when a snippet is located, so such lines are still
    /// among the hits and locate as null. Section-scoped exclusion is the host's job:
    /// search each negative word on its own, map the returned line ids to sections with
    /// SQLite (line_toc), intersect, and drop the positive hits in those sections.</summary>
    public sealed class ExcludeSpec
    {
        /// <summary>AND across groups, OR within each group's expansion.</summary>
        public List<QueryGroup> Groups { get; } = new List<QueryGroup>();

        /// <summary>Words allowed between the excluded words. Null = anywhere in the line.</summary>
        public int? MaxWordDistance { get; set; }

        /// <summary>The excluded words must appear in this order.</summary>
        public bool RequireOrdered { get; set; }

        /// <summary>Per-pair spacing for the excluded words (needs positions).</summary>
        public List<int>? Gaps { get; set; }

        /// <summary>Otzaria's proximity for the excluded words; when set, MaxWordDistance,
        /// RequireOrdered and Gaps are ignored. Null = not used.</summary>
        public Proximity? Proximity { get; set; }

        /// <summary>Whole phrases ORed with the negative query (Otzaria's acronym expansion),
        /// each as <see cref="SearchRequest.PhraseAlternatives"/>: adjacent, in order, all
        /// words. A line carrying one is dropped.</summary>
        public List<List<QueryGroup>> PhraseAlternatives { get; } = new List<List<QueryGroup>>();

        internal void Write(WireWriter w)
        {
            w.BeginObject().Name("groups").BeginArray();
            foreach (var g in Groups) g.Write(w);
            w.End().Name("max_word_distance");
            if (MaxWordDistance.HasValue) w.Long(MaxWordDistance.Value); else w.Null();
            w.Field("require_ordered", RequireOrdered);
            if (Gaps != null)
            {
                w.Name("gaps").BeginArray();
                foreach (int g in Gaps) w.Long(Math.Max(0, g));
                w.End();
            }
            if (Proximity != null) { w.Name("proximity"); Proximity.Write(w); }
            SearchRequest.WritePhrases(w, PhraseAlternatives);
            w.End();
        }
    }

    /// <summary>
    /// THE search API: the words with their flags (<see cref="Terms"/>; the library reads no
    /// query syntax, each app parses its own) and the word options, which apply to every word
    /// unless the word's own flags override them (Otzaria's wordOptions / alternativeWords). The engine builds one walk per word with all its options.
    /// <see cref="SearchRequest"/> is the low-level form it lowers to.
    /// </summary>
    public sealed class SearchOptions
    {
        public SearchOptions() { }
        /// <summary>A search as words + flags (appendix H): the app parses its own syntax into
        /// <see cref="WordSpec"/>s.</summary>
        public SearchOptions(IEnumerable<WordSpec> terms) { Terms.AddRange(terms); }

        /// <summary>The search as words + flags (appendix H): each word its text, its option
        /// overrides and its kind (wildcard, FtsLib grammar, fuzzy distance, negative, phrase, gap
        /// to the next word). Negative words are words with <see cref="WordOptions.Exclude"/>;
        /// <see cref="Exclude"/> carries only the negative query's distance / phrase /
        /// same-section fields.</summary>
        public List<WordSpec> Terms { get; } = new List<WordSpec>();

        /// <summary>Which indexes of a user index set the search reads (issue #44): the whole set
        /// (default; a library first when the index leading the set is one), the library alone
        /// or the user indexes alone.</summary>
        public UserSources Sources { get; set; } = UserSources.All;

        /// <summary>Only documents under these paths of the user indexes (a folder or a file, whole
        /// path segments, <c>\</c> or <c>/</c>; also inside ONE index). Null = no filter. Library
        /// lines never match a path filter.</summary>
        public IReadOnlyList<string>? PathPrefixes { get; set; }

        /// <summary>Opt-in per-hit score (<see cref="PlacedHit.Score"/>): BM25 over the statistics of every
        /// index searched together, summed over the query's words (a wildcard / fuzzy / grammar word scores as one
        /// synonym term: summed document frequencies and term frequencies). The order stays the requested one; the
        /// hits are all collected before the first arrives. Off by default and free when off. Not
        /// with Otzaria's relevance order.</summary>
        public bool WithScores { get; set; }

        // word options (every word)
        /// <summary>grammar prefixes (קידומות דקדוקיות).</summary>
        public bool GrammarPrefixes { get; set; }
        /// <summary>סיומות דקדוקיות.</summary>
        public bool GrammarSuffixes { get; set; }
        /// <summary>קידומות ארמיות.</summary>
        public bool AramaicPrefixes { get; set; }
        /// <summary>סיומות ארמיות.</summary>
        public bool AramaicSuffixes { get; set; }
        /// <summary>כתיב מלא/חסר.</summary>
        public bool KtivMaleHaser { get; set; }
        /// <summary>Which rules <see cref="KtivMaleHaser"/> uses. Default
        /// <see cref="KtivRules.Otzaria"/>; the C# demo (FtsLib rules) sets <see cref="KtivRules.FtsLib"/>.</summary>
        public KtivRules KtivRules { get; set; }
        /// <summary>חלק ממילה.</summary>
        public bool PartOfWord { get; set; }
        /// <summary>קידומות (any letters before).</summary>
        public bool AdvancedPrefixes { get; set; }
        /// <summary>סיומות (any letters after).</summary>
        public bool AdvancedSuffixes { get; set; }
        /// <summary>התעלם מגרשיים (also for wildcard / fuzzy / % words).</summary>
        public bool IgnoreQuotes { get; set; }
        /// <summary>Index terms must match as written (off: also by their quote-free form).</summary>
        public bool ExactQuotes { get; set; }
        /// <summary>שגיאות כתיב, expanded per <see cref="TypoMode"/>.</summary>
        public bool SpellingErrors { get; set; }
        /// <summary>Otzaria's match_nikud: typed nikud required, untyped marks free, only
        /// lines that carry a mark (needs a KeepMarks index).</summary>
        public bool MatchNikud { get; set; }
        /// <summary>Otzaria's match_taamim: the same for te'amim.</summary>
        public bool MatchTeamim { get; set; }
        public TypoMode TypoMode { get; set; }
        /// <summary>Limits (Otzaria). Null = the walk's defaults.</summary>
        public int? PrefixMaxLetters { get; set; }
        public int? SuffixMaxLetters { get; set; }
        public int? PartOfWordMaxLetters { get; set; }
        public int? GrammarPrefixMaxLetters { get; set; }

        // query level
        /// <summary>FtsLib's word distance. Null = no limit.</summary>
        public int? MaxWordDistance { get; set; }
        /// <summary>FtsLib: the words in query order.</summary>
        public bool RequireOrdered { get; set; }
        /// <summary>Partial matching as a slot count: slots a line needs. Null = all.
        /// WordMatch wins when set.</summary>
        public int? MinGroups { get; set; }
        /// <summary>Partial matching (Otzaria's wordMatchMode), counted by the engine over the
        /// slots it searches.</summary>
        public WordMatch? WordMatch { get; set; }
        /// <summary>Words of context per side of the snippet.</summary>
        public int ContextWords { get; set; } = 8;
        /// <summary>Otzaria's proximity, per TYPED word (gaps[i] between typed words i and i+1,
        /// words the engine drops included: it cuts them out and merges the gaps around them).
        /// When set, MaxWordDistance / RequireOrdered are not used.</summary>
        public Proximity? Proximity { get; set; }
        /// <summary>Otzaria's negative query's rules; its words are the <see cref="Terms"/> with
        /// <see cref="WordOptions.Exclude"/>, taking the word options above as their default.</summary>
        public ExcludeOptions? Exclude { get; set; }
        /// <summary>Filtered search: only these book ids. Null = every book.</summary>
        public List<long>? Books { get; set; }
        /// <summary>Filtered search by catalog position (issue G-K1, FtsLib's
        /// <c>FindSubstringCandidates</c> ranges): inclusive (First, Last) ranges, any order,
        /// overlaps allowed; an empty list = no hits. Null = every position. Combined with
        /// <see cref="Books"/>.</summary>
        public List<(long First, long Last)>? PositionRanges { get; set; }
        /// <summary>Catalog positions the caller already holds (FtsLib's <c>skipPositions</c>):
        /// a bitmap, bit <c>p &amp; 7</c> of byte <c>p &gt;&gt; 3</c> = engine position <c>p</c>
        /// (0-based). A line at a set position is no hit. Null = none.</summary>
        public byte[]? SkipPositions { get; set; }
        /// <summary>Decline instead of truncating: a word over its expansion cap gives no hit
        /// and <see cref="SearchInfo.Declined"/> (FtsLib's null), so the host scans itself.</summary>
        public bool DeclineOverCap { get; set; }
        /// <summary>FtsLib's substring query (<c>FindSubstringCandidates</c>): every word is
        /// cut into the indexer's terms, each matching EVERY term containing it (no affix
        /// budget), all on one line. A superset: the host confirms the substring on the text.
        /// Word options, distance and order do not apply.</summary>
        public bool Substring { get; set; }

        /// <summary>Whole phrases ORed with the query (Otzaria's acronym expansion).</summary>
        public List<PhraseOptions> PhraseAlternatives { get; } = new List<PhraseOptions>();
        /// <summary>Cross-line matching: a match may continue from the end of a line onto the
        /// start of the next line of the same book (one break at most). Such a hit has
        /// <see cref="PlacedHit.NextLineId"/>; locate it with
        /// <see cref="SearchSession.LocatePairs"/>. Off by default (FtsLib).</summary>
        public bool CrossLine { get; set; }

        /// <summary>Word-level descriptors: on an index with positions every hit keeps the best
        /// window decided from the positions during the search (<see cref="WordWindow"/>,
        /// <see cref="SearchSession.GetWordWindows"/>), and <see cref="SearchSession.FinishWindows"/>
        /// turns it plus the line text into the snippet without searching for the window again.
        /// Off (default): costs nothing.</summary>
        public bool WordWindows { get; set; }
        /// <summary>Otzaria's SameSection scope: every word (or WordMatch's count) anywhere in
        /// one section; the hits are that section's lines holding a word.</summary>
        public bool SameSection { get; set; }
        /// <summary>Resume (FtsLib's afterPosition): only lines at catalog positions strictly
        /// after this one (<see cref="PlacedHit.Position"/>, 0-based). Null: from the start.
        /// Totals and counts are then those of the rest.</summary>
        public long? AfterPosition { get; set; }
        /// <summary>The order identity a resume continues: the first page's
        /// <see cref="SearchInfo.OrderStamp"/>. With <see cref="AfterPosition"/> set and the index
        /// changed since (rebuilt or updated), the search throws a
        /// <see cref="SeforimEngineException"/> with <see cref="SeforimEngineException.IsStaleResume"/>
        /// instead of skipping or repeating hits. Null: no check (FtsLib's behaviour).</summary>
        public string? ResumeStamp { get; set; }
        /// <summary>The expansion cap: how many index terms one query word (walk, wildcard,
        /// fuzzy, %, regex word) may expand to, one cap across all segments, shortest first, the
        /// exact word typed always kept. Null: 2000 (FtsLib's). 0: uncapped. Hitting it sets
        /// <see cref="SearchInfo.Truncated"/>.</summary>
        public int? MaxExpandedTerms { get; set; }
        /// <summary>Otzaria's fuzzy mode with its magic dictionary loaded: relevance scores the
        /// fuzzy words as its lexical fuzzy query does, and a quoted phrase keeps each word's own
        /// slot (fuzzy, forms), in order, at most one word between neighbours. Off: a quoted
        /// phrase is literal and adjacent.</summary>
        public bool LexicalFuzzy { get; set; }
        /// <summary>Otzaria's plain distance / any order under <see cref="Proximity"/> (which
        /// carries its customSpacing when set): the negative query's default rule. Null: taken
        /// from <see cref="Proximity"/>.</summary>
        public int? ProximityBaseDistance { get; set; }
        /// <summary>With <see cref="ProximityBaseDistance"/>: Otzaria's any order.</summary>
        public bool ProximityBaseAnyOrder { get; set; }

        internal byte[] ToWire()
        {
            var w = new WireWriter();
            w.BeginObject();
            w.Name("terms").BeginArray();
            foreach (var t in Terms) t.Write(w);
            w.End();
            if (AfterPosition.HasValue) w.Field("after_position", AfterPosition.Value);
            if (ResumeStamp != null) w.Field("resume_stamp", ResumeStamp);
            if (MaxExpandedTerms.HasValue)
            {
                if (MaxExpandedTerms.Value < 0) throw new ArgumentOutOfRangeException(nameof(MaxExpandedTerms));
                w.Field("max_expanded_terms", MaxExpandedTerms.Value);
            }
            if (LexicalFuzzy) w.Field("lexical_fuzzy", true);
            if (ProximityBaseDistance.HasValue)
            {
                if (ProximityBaseDistance.Value < 0) throw new ArgumentOutOfRangeException(nameof(ProximityBaseDistance));
                w.Name("proximity_base").BeginObject().Field("distance", ProximityBaseDistance.Value)
                    .Field("any_order", ProximityBaseAnyOrder).End();
            }
            if (Sources != UserSources.All) w.Field("sources", Sources == UserSources.Library ? "library" : "user");
            if (PathPrefixes != null)
            {
                w.Name("path_prefixes").BeginArray();
                foreach (var prefix in PathPrefixes) w.String(prefix ?? "");
                w.End();
            }
            if (WithScores) w.Field("with_scores", true);
            if (CrossLine) w.Field("cross_line", true);
            if (WordWindows) w.Field("word_windows", true);
            if (SameSection) w.Field("same_section", true);
            WordFields(w, GrammarPrefixes, GrammarSuffixes, AramaicPrefixes, AramaicSuffixes, KtivMaleHaser,
                PartOfWord, AdvancedPrefixes, AdvancedSuffixes, IgnoreQuotes, ExactQuotes, SpellingErrors,
                MatchNikud, MatchTeamim, TypoMode, PrefixMaxLetters, SuffixMaxLetters, PartOfWordMaxLetters,
                GrammarPrefixMaxLetters, KtivRules);
            if (MaxWordDistance.HasValue) w.Field("max_word_distance", MaxWordDistance.Value);
            if (RequireOrdered) w.Field("require_ordered", true);
            if (MinGroups.HasValue) w.Field("min_groups", MinGroups.Value);
            if (WordMatch != null) { w.Name("word_match"); WordMatch.Write(w); }
            w.Field("context_words", ContextWords);
            if (Proximity != null) { w.Name("proximity"); Proximity.Write(w); }
            if (Exclude != null) { w.Name("exclude"); Exclude.Write(w); }
            if (Books != null)
            {
                w.Name("books").BeginArray();
                foreach (long b in Books) w.Long(b);
                w.End();
            }
            if (PositionRanges != null)
            {
                w.Name("position_ranges").BeginArray();
                foreach (var r in PositionRanges)
                {
                    if (r.First < 0 || r.Last < 0) throw new ArgumentOutOfRangeException(nameof(PositionRanges));
                    w.BeginArray().Long(r.First).Long(r.Last).End();
                }
                w.End();
            }
            if (SkipPositions != null) w.Field("skip_positions", Convert.ToBase64String(SkipPositions));
            if (DeclineOverCap) w.Field("decline_over_cap", true);
            if (Substring) w.Field("substring", true);
            if (PhraseAlternatives.Count > 0)
            {
                w.Name("phrase_alternatives").BeginArray();
                foreach (var phrase in PhraseAlternatives) phrase.Write(w);
                w.End();
            }
            return w.End().ToBytes();
        }

        /// <summary>Writes the word-option fields (",name":value), skipping nulls.</summary>
        internal static void WordFields(WireWriter w, bool? grammarPrefixes, bool? grammarSuffixes,
            bool? aramaicPrefixes, bool? aramaicSuffixes, bool? ktivMaleHaser, bool? partOfWord,
            bool? advancedPrefixes, bool? advancedSuffixes, bool? ignoreQuotes, bool? exactQuotes,
            bool? spellingErrors, bool? matchNikud, bool? matchTeamim, TypoMode? typoMode,
            int? prefixMaxLetters, int? suffixMaxLetters, int? partOfWordMaxLetters, int? grammarPrefixMaxLetters,
            KtivRules? ktivRules = null)
        {
            void Flag(string name, bool? v)
            {
                if (v.HasValue) w.Field(name, v.Value);
            }
            void Limit(string name, int? v)
            {
                if (v.HasValue) w.Field(name, Math.Max(0, v.Value));
            }
            Flag("grammar_prefixes", grammarPrefixes);
            Flag("grammar_suffixes", grammarSuffixes);
            Flag("aramaic_prefixes", aramaicPrefixes);
            Flag("aramaic_suffixes", aramaicSuffixes);
            Flag("ktiv_male_haser", ktivMaleHaser);
            Flag("part_of_word", partOfWord);
            Flag("advanced_prefixes", advancedPrefixes);
            Flag("advanced_suffixes", advancedSuffixes);
            Flag("ignore_quotes", ignoreQuotes);
            Flag("exact_quotes", exactQuotes);
            Flag("spelling_errors", spellingErrors);
            Flag("match_nikud", matchNikud);
            Flag("match_teamim", matchTeamim);
            if (typoMode.HasValue)
                w.Field("typo_mode", typoMode.Value == TypoMode.FullEdit1 ? "full_edit1" : "otzaria");
            Limit("prefix_max_letters", prefixMaxLetters);
            Limit("suffix_max_letters", suffixMaxLetters);
            Limit("part_of_word_max_letters", partOfWordMaxLetters);
            Limit("grammar_prefix_max_letters", grammarPrefixMaxLetters);
            if (ktivRules.HasValue)
                w.Field("ktiv_rules", ktivRules.Value == KtivRules.FtsLib ? "ftslib" : "otzaria");
        }
    }

    /// <summary>One word's overrides: the same fields as <see cref="SearchOptions"/>'
    /// word options, null = inherit, plus extra words for the word's slot.</summary>
    public sealed class WordOptions
    {
        public bool? GrammarPrefixes { get; set; }
        public bool? GrammarSuffixes { get; set; }
        public bool? AramaicPrefixes { get; set; }
        public bool? AramaicSuffixes { get; set; }
        public bool? KtivMaleHaser { get; set; }
        public KtivRules? KtivRules { get; set; }
        public bool? PartOfWord { get; set; }
        public bool? AdvancedPrefixes { get; set; }
        public bool? AdvancedSuffixes { get; set; }
        public bool? IgnoreQuotes { get; set; }
        public bool? ExactQuotes { get; set; }
        public bool? SpellingErrors { get; set; }
        public bool? MatchNikud { get; set; }
        public bool? MatchTeamim { get; set; }
        public TypoMode? TypoMode { get; set; }
        public int? PrefixMaxLetters { get; set; }
        public int? SuffixMaxLetters { get; set; }
        public int? PartOfWordMaxLetters { get; set; }
        public int? GrammarPrefixMaxLetters { get; set; }
        /// <summary>Extra words for this word's slot (Otzaria's alternativeWords), in
        /// query syntax, searched with this word's options.</summary>
        public List<string> Alternatives { get; } = new List<string>();
        /// <summary>Extra words searched as <see cref="Alternatives"/> but never marked in the
        /// snippet, unless a marked word of the search matched the same term (Otzaria's
        /// dictionary forms of a blacklisted lemma: searched, not highlighted).</summary>
        public List<string> UnmarkedAlternatives { get; } = new List<string>();
        /// <summary>The word's dictionary forms (Otzaria's MagicDictionary recall forms, read
        /// by the host): exact words in its slot, scored in Otzaria's lexical tier under
        /// relevance order.</summary>
        public List<string> LexicalForms { get; } = new List<string>();
        /// <summary>Dictionary forms of a blacklisted lemma: as <see cref="LexicalForms"/>, not
        /// marked.</summary>
        public List<string> UnmarkedLexicalForms { get; } = new List<string>();
        /// <summary>This word's own expansion cap, instead of
        /// <see cref="SearchOptions.MaxExpandedTerms"/> (0 = uncapped). Null: the request's.</summary>
        public int? MaxExpandedTerms { get; set; }
        /// <summary>This word (and its alternatives) as a fuzzy word at this edit distance, 0 to 2
        /// (Otzaria's smart fuzzy query; 0 = the word itself, quotes zero-width, or its quote-free
        /// form). Null: the word as typed.</summary>
        public int? FuzzyDistance { get; set; }

        // word kind and role (appendix H; read with SearchOptions.Terms only)
        /// <summary>Extra words for this word's slot as words with their own kind and overrides
        /// (inheriting this word's options); sent after <see cref="Alternatives"/>. Terms only.</summary>
        public List<WordSpec> AlternativeWords { get; } = new List<WordSpec>();
        /// <summary>A <c>*</c> / <c>?</c> pattern searched instead of the word's text (FtsLib's wildcard).</summary>
        public string? Wildcard { get; set; }
        /// <summary>FtsLib's grammatical prefixes table (<c>%word</c>).</summary>
        public bool FtsLibGrammarPrefixes { get; set; }
        /// <summary>FtsLib's grammatical suffixes table (<c>word%</c>).</summary>
        public bool FtsLibGrammarSuffixes { get; set; }
        /// <summary>A negative word: lines holding it are dropped.</summary>
        public bool? Exclude { get; set; }
        /// <summary>Phrase group id: the words with the same id are one quoted phrase.</summary>
        public int? Phrase { get; set; }
        /// <summary>Up to N words between this word and the next one, in typed order (0 =
        /// adjacent). Not with <see cref="SearchOptions.Proximity"/>; not on the last positive
        /// word or a negative word.</summary>
        public int? GapToNext { get; set; }

        internal void Write(WireWriter w)
        {
            w.BeginObject();
            WriteFields(w);
            w.End();
        }

        /// <summary>The fields, without the enclosing object (a <see cref="WordSpec"/> writes them flat).</summary>
        internal void WriteFields(WireWriter w)
        {
            w.Name("alternatives").BeginArray();
            foreach (var a in Alternatives) w.String(a);
            foreach (var a in AlternativeWords) a.Write(w);
            w.End();
            if (Wildcard != null) w.Field("wildcard", Wildcard);
            if (FtsLibGrammarPrefixes || FtsLibGrammarSuffixes)
                w.Name("ftslib_grammar").BeginObject().Field("prefixes", FtsLibGrammarPrefixes)
                    .Field("suffixes", FtsLibGrammarSuffixes).End();
            if (Exclude.HasValue) w.Field("exclude", Exclude.Value);
            if (Phrase.HasValue) w.Field("phrase", Math.Max(0, Phrase.Value));
            if (GapToNext.HasValue) w.Field("gap_to_next", Math.Max(0, GapToNext.Value));
            void Strings(string name, List<string> list)
            {
                if (list.Count == 0) return;
                w.Name(name).BeginArray();
                foreach (var x in list) w.String(x);
                w.End();
            }
            Strings("unmarked_alternatives", UnmarkedAlternatives);
            Strings("lexical_forms", LexicalForms);
            Strings("unmarked_lexical_forms", UnmarkedLexicalForms);
            if (MaxExpandedTerms.HasValue)
            {
                if (MaxExpandedTerms.Value < 0) throw new ArgumentOutOfRangeException(nameof(MaxExpandedTerms));
                w.Field("max_expanded_terms", MaxExpandedTerms.Value);
            }
            if (FuzzyDistance.HasValue)
            {
                if (FuzzyDistance.Value < 0 || FuzzyDistance.Value > 2) throw new ArgumentOutOfRangeException(nameof(FuzzyDistance));
                w.Field("fuzzy_distance", FuzzyDistance.Value);
            }
            SearchOptions.WordFields(w, GrammarPrefixes, GrammarSuffixes, AramaicPrefixes, AramaicSuffixes,
                KtivMaleHaser, PartOfWord, AdvancedPrefixes, AdvancedSuffixes, IgnoreQuotes, ExactQuotes,
                SpellingErrors, MatchNikud, MatchTeamim, TypoMode, PrefixMaxLetters, SuffixMaxLetters,
                PartOfWordMaxLetters, GrammarPrefixMaxLetters, KtivRules);
        }
    }

    /// <summary>One word of <see cref="SearchOptions.Terms"/> (appendix H: flags, not syntax): its
    /// text and its <see cref="Options"/> (overrides of the search's word options, null = inherit,
    /// plus its kind and role). Sent flat, as the engine's <c>WordSpec</c>.</summary>
    public sealed class WordSpec
    {
        public WordSpec(string text) { Text = text ?? ""; }
        public WordSpec(string text, WordOptions options) : this(text) { Options = options ?? new WordOptions(); }

        /// <summary>The word as typed (a wildcard's pattern goes in <see cref="WordOptions.Wildcard"/>).</summary>
        public string Text { get; set; }
        public WordOptions Options { get; } = new WordOptions();

        internal void Write(WireWriter w)
        {
            w.BeginObject().Field("text", Text ?? "");
            Options.WriteFields(w);
            w.End();
        }
    }

    /// <summary>The negative query's rules (Otzaria's negativeQuery). Its words are the
    /// <see cref="SearchOptions.Terms"/> with <see cref="WordOptions.Exclude"/>, all required,
    /// together; a negative word takes the global word options of <see cref="SearchOptions"/>
    /// as its default and has its own flags and alternatives (Otzaria's negativeSearchOptions /
    /// negativeAlternativeWords). There is no separate global set for the negative query: a
    /// host with one writes it onto every negative word.</summary>
    public sealed class ExcludeOptions
    {
        public ExcludeOptions() { }
        /// <summary>Whole phrases ORed with the negative query (Otzaria's acronym expansion
        /// of the negative words): a line carrying one, as a phrase, is dropped too.</summary>
        public List<PhraseOptions> PhraseAlternatives { get; } = new List<PhraseOptions>();
        public int? MaxWordDistance { get; set; }
        public bool RequireOrdered { get; set; }
        /// <summary>Per typed negative word. Null (and no MaxWordDistance / RequireOrdered) =
        /// the positive query's rule, as Otzaria's negativeDistance defaults to its distance:
        /// an any-order distance as is, an ordered rule with one distance for every pair;
        /// per-pair custom spacing is not inherited. Without a proximity, the query's
        /// MaxWordDistance / RequireOrdered.</summary>
        public Proximity? Proximity { get; set; }
        /// <summary>Otzaria's SameSection negative scope: a section holding every negative
        /// word is dropped whole.</summary>
        public bool SameSection { get; set; }

        internal void Write(WireWriter w)
        {
            w.BeginObject();
            if (SameSection) w.Field("same_section", true);
            if (PhraseAlternatives.Count > 0)
            {
                w.Name("phrase_alternatives").BeginArray();
                foreach (var phrase in PhraseAlternatives) phrase.Write(w);
                w.End();
            }
            if (MaxWordDistance.HasValue) w.Field("max_word_distance", MaxWordDistance.Value);
            if (RequireOrdered) w.Field("require_ordered", true);
            if (Proximity != null) { w.Name("proximity"); Proximity.Write(w); }
            w.End();
        }
    }

    /// <summary>A whole-phrase alternative: words adjacent, in order, all required,
    /// matched as written (plus the quote option and each word's own flags).</summary>
    public sealed class PhraseOptions
    {
        public PhraseOptions() { }
        public PhraseOptions(IEnumerable<WordSpec> terms) { Terms.AddRange(terms); }

        /// <summary>The phrase's words.</summary>
        public List<WordSpec> Terms { get; } = new List<WordSpec>();
        public bool IgnoreQuotes { get; set; }

        internal void Write(WireWriter w)
        {
            w.BeginObject().Name("terms").BeginArray();
            foreach (var t in Terms) t.Write(w);
            w.End().Field("ignore_quotes", IgnoreQuotes).End();
        }
    }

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

        /// <summary>Reads one record of the native flat format: header + marks.</summary>
        internal static Snippet Read(uint[] data, ref int i)
        {
            var s = new Snippet
            {
                Score = Clamp(data[i]),
                WordDistance = Clamp(data[i + 1]),
                WindowWordCount = (int)data[i + 2],
                Start = (int)data[i + 3],
                End = (int)data[i + 4],
                Flags = (int)data[i + 5],
            };
            int markCount = (int)data[i + 6];
            i += 7;
            var marks = new int[markCount * 3];
            for (int m = 0; m < marks.Length; m++) marks[m] = (int)data[i + m];
            i += marks.Length;
            s.Marks = marks;
            return s;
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
