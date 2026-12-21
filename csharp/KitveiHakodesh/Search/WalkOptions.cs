using SeforimSearch.Engine;

namespace KitveiHakodesh.Search
{
    /// <summary>The app's word options for a search (Otzaria's walk flags), applied as the
    /// search's defaults for words that set nothing (<see cref="ApplyTo"/>).</summary>
    public sealed class WalkOptions
    {
        public bool GrammarPrefixes { get; set; }
        public bool GrammarSuffixes { get; set; }
        public bool AramaicPrefixes { get; set; }
        public bool AramaicSuffixes { get; set; }
        public bool KtivMaleHaser { get; set; }
        public KtivRules KtivRules { get; set; }
        public bool PartOfWord { get; set; }
        public bool AdvancedPrefixes { get; set; }
        public bool AdvancedSuffixes { get; set; }
        public bool IgnoreQuotes { get; set; }
        public bool ExactQuotes { get; set; }
        public bool SpellingErrors { get; set; }
        public TypoMode TypoMode { get; set; }
        public bool MatchNikud { get; set; }
        public bool MatchTeamim { get; set; }
        public int? PrefixMaxLetters { get; set; }
        public int? SuffixMaxLetters { get; set; }
        public int? PartOfWordMaxLetters { get; set; }
        public int? GrammarPrefixMaxLetters { get; set; }

        public SearchOptions ApplyTo(SearchOptions o)
        {
            o.GrammarPrefixes = GrammarPrefixes; o.GrammarSuffixes = GrammarSuffixes;
            o.AramaicPrefixes = AramaicPrefixes; o.AramaicSuffixes = AramaicSuffixes;
            o.KtivMaleHaser = KtivMaleHaser; o.KtivRules = KtivRules; o.PartOfWord = PartOfWord;
            o.AdvancedPrefixes = AdvancedPrefixes; o.AdvancedSuffixes = AdvancedSuffixes;
            o.IgnoreQuotes = IgnoreQuotes; o.ExactQuotes = ExactQuotes; o.SpellingErrors = SpellingErrors;
            o.TypoMode = TypoMode; o.MatchNikud = MatchNikud; o.MatchTeamim = MatchTeamim;
            o.PrefixMaxLetters = PrefixMaxLetters; o.SuffixMaxLetters = SuffixMaxLetters;
            o.PartOfWordMaxLetters = PartOfWordMaxLetters; o.GrammarPrefixMaxLetters = GrammarPrefixMaxLetters;
            return o;
        }
    }
}
