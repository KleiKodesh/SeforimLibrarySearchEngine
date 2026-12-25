import 'dart:convert';
import 'dart:typed_data';

/// How an index is built. Fixed at creation.
class IndexOptions {
  const IndexOptions(
      {this.positions = true,
      this.keepMarks = false,
      this.textParts = false,
      this.extraFields = const []});

  /// Store word positions. Off: a smaller index; word distance is still
  /// validated from the line text by the snippet locator.
  final bool positions;

  /// Keep nikud/te'amim in indexed terms (canonical order) and flag the lines
  /// that carry a mark. Searches ignore the marks unless
  /// [WalkOptions.matchNikud] / [WalkOptions.matchTeamim] ask for them, so
  /// default results equal the mark-stripped index's.
  final bool keepMarks;

  /// Lines built of several parts (opt-in; off: every index built so far).
  /// A line is its [LineDocument.text] plus [LineDocument.parts], one
  /// document: all / any / most words, excluded words and counts take the
  /// line with its parts together (counted once); each part's words start
  /// [linePartGap] positions after the previous part's, so no phrase or word
  /// distance spans two parts; the cross-line edges are the first part's.
  /// The texts given back for snippets and checks are [joinLineParts] of the
  /// same parts. The package's index builder lays a line's footnotes out as
  /// Otzaria 7.6.2 indexes them (note_layout.dart: markers and bodies cut out
  /// of the line, one part per run of adjacent ones) and records it in the
  /// index payload (`"note_layout":"otzaria"`); an index of lines of parts
  /// without that record was built with the removed appended layout and needs
  /// a rebuild ([IndexInfo.oldNoteLayout]).
  final bool textParts;

  /// The caller's own columns after the line profile's (values written with
  /// [IndexWriter.addLinesWithValues], text read back with
  /// [SeforimIndex.storedTexts]). Part of the index format.
  final List<IndexField> extraFields;

  /// A copy with [extra] appended to [extraFields].
  IndexOptions withExtraFields(List<IndexField> extra) =>
      IndexOptions(
          positions: positions,
          keepMarks: keepMarks,
          textParts: textParts,
          extraFields: [...extraFields, ...extra]);

  /// The schema's field names, in order.
  List<String> fieldNames() => [
        for (final f in ((toJson()['schema'] as Map)['fields'] as List)) (f as Map)['name'] as String,
      ];

  /// The line index's schema: the engine holds no field names, so this
  /// package declares them (the line profile) and tells the engine which
  /// field plays which role. The field order is part of the index format.
  Map<String, Object?> toJson() {
    Map<String, Object?> number(String name, {bool indexed = false, bool fast = true}) =>
        {'name': name, 'type': 'u64', 'indexed': indexed, 'fast': fast};
    return {
      'schema': {
        'fields': [
          number('line_id', indexed: true),
          number('position'),
          number('book_id'),
          {
            'name': 'text',
            'type': 'text',
            'indexed': true,
            'positions': positions,
            'tokenizer': '${keepMarks ? 'hebrew_marked' : 'hebrew'}${textParts ? '_parts' : ''}',
          },
          if (keepMarks) number('marked', indexed: true, fast: false),
          for (final name in const ['line_first', 'line_last', 'line_flags', 'section_id'])
            number(name),
          for (final f in extraFields) f.toJson(),
        ],
        'roles': {
          'key': 'line_id',
          'sort': 'position',
          'group': 'book_id',
          'text': 'text',
          'first_word': 'line_first',
          'last_word': 'line_last',
          'flags': 'line_flags',
          'scope': 'section_id',
          if (keepMarks) 'marked': 'marked',
        },
      },
    };
  }
}

/// The state of an open index.
/// Which indexes a search reads ([SeforimIndex.attachPeers]).
enum SearchSources {
  /// This index and its peers, this index's hits first.
  all,

  /// This index only.
  own,

  /// The peers only.
  peers;

  /// The wire value (`library` / `user` for own / peers).
  String? get wire => switch (this) { all => null, own => 'library', peers => 'user' };
}

/// The type of a caller's own column ([IndexOptions.extraFields]).
enum IndexFieldKind {
  /// A text value (stored to read back; indexed with the plain tokenizer).
  text,

  /// A hierarchical facet (`/a/b`): with [IndexField.indexed], each ancestor is a term.
  facet,
}

/// A caller's own column of a line index.
class IndexField {
  const IndexField(this.name, this.kind, {this.indexed = false, this.stored = false});
  final String name;
  final IndexFieldKind kind;
  final bool indexed, stored;

  Map<String, Object?> toJson() =>
      {'name': name, 'type': kind == IndexFieldKind.facet ? 'facet' : 'text', 'indexed': indexed, 'stored': stored};
}

/// An index's write rules ([SeforimIndex.setRules]); null keeps the current value.
class IndexRules {
  const IndexRules({this.fullBuild, this.resort, this.peer});

  /// May a writer run a full (resumable) build.
  final bool? fullBuild;

  /// May a writer re-sort the index.
  final bool? resort;

  /// May the index be attached as a peer.
  final bool? peer;

  Map<String, Object?> toJson() => {
        if (fullBuild != null) 'full_build': fullBuild,
        if (resort != null) 'resort': resort,
        if (peer != null) 'peer': peer,
      };
}

class IndexInfo {
  const IndexInfo(
      {required this.numLines, required this.positions, required this.keepMarks, this.textParts = false, this.payload});
  final int numLines;
  final bool positions;
  final bool keepMarks;

  /// The index reads lines built of parts ([IndexOptions.textParts]).
  final bool textParts;

  /// The payload committed with the last commit, or null.
  final String? payload;

  /// An index of lines of parts ([textParts]) whose payload does not record
  /// Otzaria's footnote layout (`"note_layout":"otzaria"`): built with the
  /// removed appended layout (each note's body after the line, markers kept),
  /// so its texts no longer match what the package gives back: rebuild it
  /// ([SeforimIndexBuilder.needsBuild] says so). False for an index without
  /// a payload yet (a build in progress; needsBuild rebuilds it anyway).
  bool get oldNoteLayout => textParts && payload != null && !payload!.contains(noteLayoutPayload);

  factory IndexInfo.fromJson(Map<String, dynamic> j) => IndexInfo(
        numLines: (j['num_lines'] as num).toInt(),
        positions: j['positions'] as bool,
        keepMarks: j['keep_marks'] as bool,
        textParts: j['text_parts'] as bool? ?? false,
        payload: j['payload'] as String?,
      );
}

/// One line to index. Bare minimum: the index works in tandem with
/// seforim.db, so it keeps only the line id, catalog position and book id
/// (for filtered search); line index, sections etc. come from SQLite by id.
class LineDocument {
  const LineDocument({
    required this.lineId,
    required this.position,
    required this.bookId,
    required this.text,
    this.sectionOf,
    this.scopeKey,
    this.noCross = false,
    this.values,
    this.parts,
  });
  final int lineId;

  /// The line's further parts after [text] (an index built with
  /// [IndexOptions.textParts] only; null or empty: the text alone). Indexed
  /// as [joinLineParts] of the text and the parts.
  final List<String>? parts;

  /// The text the index reads: [text] joined with [parts].
  String get indexedText => joinLineParts(text, parts);

  /// Values of the index's own columns ([IndexOptions.extraFields]), field
  /// name to value (a facet as `/a/b`); only [IndexWriter.addLinesWithValues]
  /// writes them.
  final Map<String, String>? values;

  /// The line whose section this line belongs to (same-section scope): a
  /// footnote line's anchor line, added before it (Otzaria indexes a note
  /// inside its line). Null (every other line): the writer applies Otzaria's
  /// rule, a new section at each heading line (text starting with `<h`).
  /// The rule runs in [IndexWriter] over the lines in the order they are
  /// added (the engine stores the key it is given and computes none).
  final int? sectionOf;

  /// The line's scope key as the caller decides it (same-section scope: the
  /// lines sharing a key form one scope). Null (the default): the writer
  /// computes it by the section rule ([sectionOf]). When set it is stored as
  /// is, and the lines after it continue from it as from a computed key.
  final int? scopeKey;

  /// No phrase continues into or out of this line (cross-line matching): set
  /// for headings (Otzaria's rule). The word count is computed by the engine.
  final bool noCross;

  /// Rank in the library's catalog order: results are returned in it by default.
  final int position;
  final int bookId;

  /// The raw line text (HTML allowed).
  final String text;
}

/// What the package's index builder records in the payload of an index of
/// lines of parts ([IndexOptions.textParts]): its footnotes laid out as
/// Otzaria 7.6.2 indexes them (note_layout.dart, `otzariaNoteParts`: markers
/// and bodies cut out of the line, its words keeping consecutive positions
/// across them, one part per run of adjacent ones). The only layout; an index
/// without it is rebuilt ([IndexInfo.oldNoteLayout]).
const String noteLayoutPayload = '"note_layout":"otzaria"';

/// The char between two parts of a line's text (U+001F,
/// [IndexOptions.textParts]).
const String linePartBreak = '\u001F';

/// The word positions skipped at each part break ([IndexOptions.textParts]).
const int linePartGap = 1024;

/// A line's text and its further parts as the one text the index reads,
/// and the text a host gives back for the line's snippets and checks. No
/// parts: [text] itself.
String joinLineParts(String text, List<String>? parts) =>
    parts == null || parts.isEmpty ? text : [text, ...parts].join(linePartBreak);

/// The first part of a joined text (the line itself, without its parts).
String firstLinePart(String text) {
  final at = text.indexOf(linePartBreak);
  return at < 0 ? text : text.substring(0, at);
}

/// How the typo option (שגיאות כתיב) expands a word.
enum TypoMode {
  /// Default: edit distance 1. A lone word of 4+ letters with typo as its
  /// only option by the edit automaton; otherwise each single-letter edit is
  /// a root of its own, through the other options; 3 letters: the letter
  /// confusions. On a cap overflow the forms without a typo come first.
  editRoots('edit_roots'),

  /// Otzaria 7.0.1: as [editRoots], plus its sampled list (confusions,
  /// transpositions, deletions, insertions of 13 letters; at most
  /// [SearchOptions.typoListMax], 128 by default) before the edits, and the
  /// last letter's edits with the plain affix rules ([OtzariaSearch] sets it).
  sampledList('sampled_list'),

  /// Edit distance 1 for every 4+-letter word in every combination
  /// (confusions only for 3 letters, nothing for 2 or fewer).
  fullEdit1('full_edit1');

  const TypoMode(this.wire);

  /// The engine's JSON name.
  final String wire;
}

/// Which rules the ktiv male / haser option uses.
enum KtivRules {
  /// The vav / yod rules (Otzaria's; default).
  vavYod('vav_yod'),

  /// FtsLib's KetivExpander rules (cap 40), as the walk's core forms.
  ftslib('ftslib');

  const KtivRules(this.wire);

  /// The engine's JSON name.
  final String wire;
}

/// How [SeforimLibrary.search] writes a result's reference
/// ([SearchHit.reference], [GroupSibling]'s).
enum HitReference {
  /// The line's `heRef` from seforim.db (e.g. a verse reference). Default.
  heRef,

  /// The line's table-of-contents path, as Otzaria 7.6.2's result title: its
  /// TOC entry (`line_toc`) and each parent's text, root first, joined with
  /// ", ". A user document's line: the reference the host put with it
  /// ([UserDocumentLine.reference], e.g. a PDF page's `title, bookmark, עמוד
  /// N` as 7.6.2's app built it), else the trail of the headings before it, as
  /// 7.6.2 for a text book ([headingTrailReference]). Read only for the
  /// results returned.
  tocPath,
}

/// The order of the hits (Otzaria's ResultsOrder).
enum ResultsOrder {
  /// Catalog order, as FtsLib (the default; costs nothing).
  catalog,

  /// Otzaria's relevance: by tier, then base books first
  /// ([SearchOptions.baseBooks]), then BM25, then catalog order. Phrase,
  /// proximity and multi-word fuzzy queries need an index with positions;
  /// without, they come back in catalog order with the notice
  /// [SearchInfo.relevanceNeedsPositions] ([SearchSession.info]).
  relevance,

  /// Otzaria's generation order: by each book's generation order
  /// ([SearchOptions.bookGenerations]), then catalog order.
  generation,
}

/// Hebrew walk options for a word (Otzaria's search options).
class WalkOptions {
  const WalkOptions({
    this.grammarPrefixes = false,
    this.grammarSuffixes = false,
    this.aramaicPrefixes = false,
    this.aramaicSuffixes = false,
    this.ktivMaleHaser = false,
    this.ktivRules = KtivRules.vavYod,
    this.partOfWord = false,
    this.advancedPrefixes = false,
    this.advancedSuffixes = false,
    this.ignoreQuotes = false,
    this.exactQuotes = false,
    this.spellingErrors = false,
    this.typoMode = TypoMode.editRoots,
    this.matchNikud = false,
    this.matchTeamim = false,
    this.prefixMaxLetters,
    this.suffixMaxLetters,
    this.partOfWordMaxLetters,
    this.grammarPrefixMaxLetters,
    this.ktivMaxVariants,
    this.typoListMax,
    this.windowPerForm = false,
  });

  /// קידומות דקדוקיות.
  final bool grammarPrefixes;

  /// סיומות דקדוקיות.
  final bool grammarSuffixes;

  /// קידומות ארמיות.
  final bool aramaicPrefixes;

  /// סיומות ארמיות.
  final bool aramaicSuffixes;

  /// כתיב מלא/חסר.
  final bool ktivMaleHaser;

  /// Which rules [ktivMaleHaser] uses. Default [KtivRules.vavYod].
  final KtivRules ktivRules;

  /// חלק ממילה.
  final bool partOfWord;

  /// קידומות (מתקדם): any letters before.
  final bool advancedPrefixes;

  /// סיומות (מתקדם): any letters after.
  final bool advancedSuffixes;

  /// התעלם מגרשיים.
  final bool ignoreQuotes;

  /// Index terms must match as written. Off (default, Otzaria): a term also
  /// matches by its quote-free form, so רמבם finds רמב"ם.
  final bool exactQuotes;

  /// שגיאות כתיב, expanded per [typoMode].
  final bool spellingErrors;

  /// Which typo behaviour [spellingErrors] uses. Default [TypoMode.editRoots].
  final TypoMode typoMode;

  /// Otzaria's match_nikud: typed nikud required on its letter, untyped marks
  /// free, only lines that carry a mark (needs a keepMarks index).
  final bool matchNikud;

  /// Otzaria's match_taamim: the same for te'amim.
  final bool matchTeamim;

  /// Max letters before the word (advanced prefixes). Null = engine default
  /// (5 for a word of up to 3 letters, else 3).
  final int? prefixMaxLetters;

  /// Max letters after the word (advanced suffixes). Null = default (7 for a
  /// word of up to 3 letters, else 5).
  final int? suffixMaxLetters;

  /// Part of word: max letters per side. Null = default (3, or 2 for 4+ letters).
  final int? partOfWordMaxLetters;

  /// Grammar prefixes: max total letters of a stacked prefix. Null = no cap.
  final int? grammarPrefixMaxLetters;

  /// Ktiv (vav / yod rules): the most variants of one form. Null = 32.
  final int? ktivMaxVariants;

  /// [TypoMode.sampledList]: the sampled list's length. Null = 128.
  final int? typoListMax;

  /// The part-of-word window per core form (see [SearchOptions.windowPerForm]).
  final bool windowPerForm;

  Map<String, Object?> toJson() {
    final m = <String, Object?>{};
    void limit(String k, int? v) {
      if (v != null) m[k] = v < 0 ? 0 : v;
    }

    void flag(String k, bool v) {
      if (v) m[k] = true;
    }

    limit('prefix_max_letters', prefixMaxLetters);
    limit('suffix_max_letters', suffixMaxLetters);
    limit('part_of_word_max_letters', partOfWordMaxLetters);
    limit('grammar_prefix_max_letters', grammarPrefixMaxLetters);
    limit('ktiv_max_variants', ktivMaxVariants);
    limit('typo_list_max', typoListMax);
    flag('window_per_form', windowPerForm);
    flag('grammar_prefixes', grammarPrefixes);
    flag('grammar_suffixes', grammarSuffixes);
    flag('aramaic_prefixes', aramaicPrefixes);
    flag('aramaic_suffixes', aramaicSuffixes);
    flag('ktiv_male_haser', ktivMaleHaser);
    flag('part_of_word', partOfWord);
    flag('advanced_prefixes', advancedPrefixes);
    flag('advanced_suffixes', advancedSuffixes);
    flag('ignore_quotes', ignoreQuotes);
    flag('exact_quotes', exactQuotes);
    flag('spelling_errors', spellingErrors);
    if (typoMode != TypoMode.editRoots) m['typo_mode'] = typoMode.wire;
    if (ktivRules != KtivRules.vavYod) m['ktiv_rules'] = ktivRules.wire;
    flag('match_nikud', matchNikud);
    flag('match_teamim', matchTeamim);
    return m;
  }
}

/// One AND slot of a query.
sealed class QueryGroup {
  const QueryGroup();

  /// A word with walk options.
  const factory QueryGroup.word(String word, [WalkOptions options]) = WordGroup;

  /// A wildcard pattern (`*`, `?`), no letter / `?` / `*` limit (the walk cap
  /// is the only limit). A pattern with no required letter is rejected and
  /// skips its slot.
  const factory QueryGroup.wildcard(String pattern) = WildcardGroup;

  /// Levenshtein neighbours of [word], distance 1..3 (3 needs the FM-index
  /// sidecar; the walk path clamps to 2), closest first. With [ignoreQuotes]
  /// distances are measured on the quote-free forms.
  const factory QueryGroup.fuzzy(String word, int distance, {bool ignoreQuotes}) = FuzzyGroup;

  /// A slot any of the alternatives satisfies (a | b).
  const factory QueryGroup.any(List<QueryGroup> alternatives) = AnyGroup;

  Map<String, Object?> toJson();
}

class WordGroup extends QueryGroup {
  const WordGroup(this.word, [this.options = const WalkOptions()]);
  final String word;
  final WalkOptions options;
  @override
  Map<String, Object?> toJson() => {'kind': 'word', 'word': word, 'options': options.toJson()};
}

class WildcardGroup extends QueryGroup {
  const WildcardGroup(this.pattern);
  final String pattern;
  @override
  Map<String, Object?> toJson() => {'kind': 'wildcard', 'pattern': pattern};
}

class FuzzyGroup extends QueryGroup {
  const FuzzyGroup(this.word, this.distance, {this.ignoreQuotes = false});
  final String word;
  final int distance;
  final bool ignoreQuotes;
  @override
  Map<String, Object?> toJson() =>
      {'kind': 'fuzzy', 'word': word, 'distance': distance.clamp(1, 3), 'ignore_quotes': ignoreQuotes};
}

class AnyGroup extends QueryGroup {
  const AnyGroup(this.alternatives);
  final List<QueryGroup> alternatives;
  @override
  Map<String, Object?> toJson() => {'kind': 'any', 'alternatives': [for (final a in alternatives) a.toJson()]};
}

/// Otzaria's word proximity, an engine rule of its own (the engine's
/// `ProximitySpec`). With positions it runs in the query; without, the
/// snippet locator validates it on the line text: both return the same lines.
class Proximity {
  /// Groups in query order, at most gaps[i] words between group i and group
  /// i+1 (0 = adjacent); one entry per consecutive pair.
  const Proximity.ordered(List<int> this.gaps) : distance = 0;

  /// Groups in any order, each at its own word, all inside one window of
  /// (k - 1) * (distance + 1) positions for k groups.
  const Proximity.anyOrder(this.distance) : gaps = null;

  final List<int>? gaps;
  final int distance;

  Map<String, Object?> toJson() => gaps == null
      ? {'mode': 'any_order', 'distance': distance < 0 ? 0 : distance}
      : {
          'mode': 'ordered',
          'gaps': [for (final g in gaps!) g < 0 ? 0 : g]
        };
}

/// Otzaria's `WordMatchMode` for [SearchOptions.wordMatch]: how many slots a
/// line needs, counted by the engine over the slots it searches (a dropped
/// word is not counted). all = every slot, anyWord = 1, mostWords = n/2 + 1,
/// atLeast = [count] (at least 1).
class WordMatch {
  const WordMatch.all() : mode = 'all', count = 0;
  const WordMatch.anyWord() : mode = 'any_word', count = 0;
  const WordMatch.mostWords() : mode = 'most_words', count = 0;
  const WordMatch.atLeast(this.count) : mode = 'at_least';

  final String mode;
  final int count;

  Map<String, Object?> toJson() => {'mode': mode, if (mode == 'at_least') 'count': count < 0 ? 0 : count};
}

/// A search.
class SearchRequest {
  SearchRequest(
      {List<QueryGroup>? groups,
      this.maxWordDistance,
      this.requireOrdered = false,
      this.contextWords = 8,
      this.gaps,
      this.minGroups,
      this.proximity,
      this.exclude,
      List<List<QueryGroup>>? phraseAlternatives,
      this.books,
      this.sources = SearchSources.all})
      : groups = groups ?? [],
        phraseAlternatives = phraseAlternatives ?? [];

  /// Filtered search by book: only lines whose book id is in this list come
  /// back (empty list = no hits). Null = every book.
  List<int>? books;

  /// Which indexes the search reads (issue #44).
  SearchSources sources;

  /// Whole-phrase alternatives ORed with [groups] (Otzaria's acronym
  /// expansion: רמב"ם ↔ רבי משה בן מיימון). Each phrase's words are adjacent,
  /// in order and all required, whatever the main query's settings.
  final List<List<QueryGroup>> phraseAlternatives;

  /// Otzaria's negative query: lines carrying these words are dropped.
  /// Null = none.
  ExcludeSpec? exclude;

  /// Partial matching (Otzaria's wordMatchMode): a line needs only this many
  /// of the groups (anyWord = 1, mostWords = n/2 + 1, atLeast = N; clamped to
  /// 1..n). Null = all groups. Below the group count, [maxWordDistance],
  /// [requireOrdered] and [gaps] are not applied; the snippet is the tightest
  /// window holding that many groups.
  int? minGroups;

  /// Per-pair spacing (Otzaria's customSpacing): gaps[i] = max words between
  /// group i and group i+1 (0 = adjacent). Needs an index with positions; one
  /// entry per consecutive pair. Null = not used.
  List<int>? gaps;

  /// Otzaria's word proximity. When set it is the main query's distance rule:
  /// [maxWordDistance], [requireOrdered] and [gaps] are ignored for it (they
  /// are FtsLib's rule). [minGroups] below the group count wins over it.
  Proximity? proximity;

  /// AND across groups, OR within each group's expansion.
  final List<QueryGroup> groups;

  /// Drop hits with more words than this between matched slots. Null = none.
  int? maxWordDistance;

  /// Only windows where the groups appear in query order.
  bool requireOrdered;

  /// Words of context per side of the match.
  int contextWords;

  Map<String, Object?> toJson() => {
        'groups': [for (final g in groups) g.toJson()],
        'max_word_distance': maxWordDistance,
        'require_ordered': requireOrdered,
        'context_words': contextWords,
        if (gaps != null) 'gaps': [for (final g in gaps!) g < 0 ? 0 : g],
        if (minGroups != null) 'min_groups': minGroups,
        if (proximity != null) 'proximity': proximity!.toJson(),
        if (exclude != null) 'exclude': exclude!.toJson(),
        if (books != null) 'books': books,
        if (sources != SearchSources.all) 'sources': sources.wire,
        if (phraseAlternatives.isNotEmpty)
          'phrase_alternatives': [
            for (final p in phraseAlternatives) [for (final g in p) g.toJson()]
          ],
      };
}

/// Otzaria's negative query: the words to exclude, run as a query of their own
/// with its own distance, order and spacing, always with every word required.
/// A line matching it is dropped. Several words bound by
/// [maxWordDistance] / [requireOrdered] (without [gaps]) are checked on the
/// line text when a snippet is located, so such lines are still among the hits
/// and locate as null. Section-scoped exclusion is the host's job: search
/// each negative word on its own, map the returned line ids to sections with
/// SQLite (`line_toc`), intersect, and drop the positive hits there.
class ExcludeSpec {
  ExcludeSpec(
      {List<QueryGroup>? groups,
      this.maxWordDistance,
      this.requireOrdered = false,
      this.gaps,
      this.proximity,
      List<List<QueryGroup>>? phraseAlternatives})
      : groups = groups ?? [],
        phraseAlternatives = phraseAlternatives ?? [];

  /// AND across groups, OR within each group's expansion.
  final List<QueryGroup> groups;

  /// Whole phrases ORed with the negative query (Otzaria's acronym
  /// expansion), each as [SearchRequest.phraseAlternatives]: adjacent, in
  /// order, all words. A line carrying one is dropped.
  final List<List<QueryGroup>> phraseAlternatives;

  /// Words allowed between the excluded words. Null = anywhere in the line.
  int? maxWordDistance;

  /// The excluded words must appear in this order.
  bool requireOrdered;

  /// Per-pair spacing for the excluded words (needs positions).
  List<int>? gaps;

  /// Otzaria's proximity for the excluded words; when set, [maxWordDistance],
  /// [requireOrdered] and [gaps] are ignored.
  Proximity? proximity;

  Map<String, Object?> toJson() => {
        'groups': [for (final g in groups) g.toJson()],
        'max_word_distance': maxWordDistance,
        'require_ordered': requireOrdered,
        if (gaps != null) 'gaps': [for (final g in gaps!) g < 0 ? 0 : g],
        if (proximity != null) 'proximity': proximity!.toJson(),
        if (phraseAlternatives.isNotEmpty)
          'phrase_alternatives': [
            for (final p in phraseAlternatives) [for (final g in p) g.toJson()]
          ],
      };
}

/// Exact totals of a search (Otzaria's count / countByBook): the lines that
/// pass every filter, in all and per book id.
class HitCounts {
  const HitCounts(this.total, this.byBook, this.validated, this.exact);

  /// Lines that passed, among the hits counted so far.
  final int total;

  /// Lines per book id (books with none absent).
  final Map<int, int> byBook;

  /// Hits counted so far, from the first in hit order.
  final int validated;

  /// True when every hit is counted: the numbers are final.
  final bool exact;

  static HitCounts fromJson(Map<String, dynamic> j) => HitCounts(
        j['total'] as int,
        {for (final p in (j['books'] as List)) (p as List)[0] as int: p[1] as int},
        j['validated'] as int,
        j['exact'] as bool,
      );
}

/// A search's totals without its hits ([SeforimIndex.count]).
class SearchCount {
  const SearchCount(this.total, this.byBook, this.exact, this.truncated, this.declined, this.notices);

  /// Lines passing every filter; when [exact] is false, every candidate
  /// line (an upper bound: an index without positions whose rule the line
  /// texts decide, or a line regex; count through a search then).
  final int total;

  /// Lines per book id (books with none absent).
  final Map<int, int> byBook;

  /// See [total].
  final bool exact;

  /// A word hit its expansion cap ([SearchInfo.truncated]).
  final bool truncated;

  /// The search was declined ([SearchInfo.declined]): no count.
  final bool declined;

  /// How the search was served ([SearchInfo.notices]).
  final List<String> notices;

  static SearchCount fromJson(Map<String, dynamic> j) => SearchCount(
        j['total'] as int,
        {for (final p in (j['books'] as List)) (p as List)[0] as int: p[1] as int},
        j['exact'] as bool,
        j['truncated'] as bool,
        j['declined'] as bool,
        [for (final n in (j['notices'] as List)) n as String],
      );
}

/// A matching line (in the search's order, catalog by default): only the ids the index keeps. Any
/// other placement (line index, section) comes from SQLite by line id.
class PlacedHit {
  const PlacedHit(this.position, this.lineId, this.bookId, [this.nextLineId]);
  final int position;
  final int lineId;
  final int bookId;

  /// Cross-line matching: the next line's id when the match may continue
  /// onto it; locate the hit with both texts ([SearchSession.locatePairs]).
  final int? nextLineId;
  @override
  String toString() => 'PlacedHit(pos $position, line $lineId, book $bookId)';
}

/// One highlighted word inside a snippet: UTF-16 offsets (Dart string indices).
class SnippetMark {
  const SnippetMark(this.start, this.length, this.termId);
  final int start;
  final int length;

  /// Index into the session's term table (see [SearchSession.takeNewTerms]).
  final int termId;
}

/// One hit for [SearchSession.locateLines]: its index in the search's hits
/// (-1 when unknown) and its lines `(lineId, text)` in document order: the
/// matched line, and for a short window its neighbour lines (empty texts
/// are skipped).
class HitLines {
  const HitLines(this.hitIndex, this.lines);
  final int hitIndex;
  final List<(int, String)> lines;
}

/// A located snippet. Offsets are UTF-16 units into the located text, so
/// they index Dart strings directly.
class Snippet {
  Snippet({
    required this.score,
    required this.wordDistance,
    required this.windowWordCount,
    required this.start,
    required this.end,
    required this.flags,
    required this.marks,
    this.windowTerms = const [],
    this.breakAt,
  });

  static const int flagLeadingEllipsis = 1;

  /// A cross-line snippet: offsets are into `line + "\n" + nextLine` and this
  /// is the offset of that "\n" (render it as a line break). Null: in-line.
  final int? breakAt;
  static const int flagTrailingEllipsis = 2;

  /// Raw span of the tightest window (smaller = closer).
  final int score;

  /// Words between the matched slots in the tightest window.
  final int wordDistance;

  /// Words the window spans after context expansion.
  final int windowWordCount;
  final int start;
  final int end;
  final int flags;
  final List<SnippetMark> marks;

  /// Term ids of the best window's own matched words, no context word, in
  /// word order: what a relevance sort reads, whatever context is shown.
  /// Empty for a line regex.
  final List<int> windowTerms;

  bool get leadingEllipsis => flags & flagLeadingEllipsis != 0;
  bool get trailingEllipsis => flags & flagTrailingEllipsis != 0;

  /// Fewer words than the per-side context ("short"): the host may locate
  /// again over a longer text, e.g. the line joined with its neighbours.
  bool isShort(int contextWords) => windowWordCount < contextWords;

  static const int _maxInt32 = 0x7fffffff;

  /// Reads one record of the native flat format at [at]; returns it and the next index.
  static (Snippet, int) read(Uint32List d, int at, [int? breakAt]) {
    final markCount = d[at + 6];
    final marks = <SnippetMark>[
      for (var m = 0; m < markCount; m++)
        SnippetMark(d[at + 8 + m * 3], d[at + 9 + m * 3], d[at + 10 + m * 3]),
    ];
    final terms = at + 8 + markCount * 3;
    final end = terms + d[at + 7];
    final s = Snippet(
      score: d[at] > _maxInt32 ? _maxInt32 : d[at],
      wordDistance: d[at + 1] > _maxInt32 ? _maxInt32 : d[at + 1],
      windowWordCount: d[at + 2],
      start: d[at + 3],
      end: d[at + 4],
      flags: d[at + 5],
      marks: marks,
      windowTerms: d.sublist(terms, end),
      breakAt: breakAt,
    );
    return (s, end);
  }
}

/// THE search API: the words with their flags ([terms]; the library reads
/// no query syntax, each app parses its own) and the word options, which
/// apply to every word unless the word's own flags override them (Otzaria's
/// wordOptions / alternativeWords). The engine builds one walk per word with
/// all its options. [SearchRequest] is the low-level form it lowers to.
class SearchOptions {
  SearchOptions({
    List<WordSpec>? terms,
    this.lineRegex,
    this.grammarPrefixes = false,
    this.grammarSuffixes = false,
    this.aramaicPrefixes = false,
    this.aramaicSuffixes = false,
    this.ktivMaleHaser = false,
    this.ktivRules = KtivRules.vavYod,
    this.partOfWord = false,
    this.advancedPrefixes = false,
    this.advancedSuffixes = false,
    this.ignoreQuotes = false,
    this.exactQuotes = false,
    this.spellingErrors = false,
    this.matchNikud = false,
    this.matchTeamim = false,
    this.typoMode = TypoMode.editRoots,
    this.prefixMaxLetters,
    this.suffixMaxLetters,
    this.partOfWordMaxLetters,
    this.grammarPrefixMaxLetters,
    this.ktivMaxVariants,
    this.typoListMax,
    this.windowPerForm = false,
    this.maxWordDistance,
    this.requireOrdered = false,
    this.minGroups,
    this.wordMatch,
    this.contextWords = 8,
    this.proximity,
    this.exclude,
    this.books,
    List<PhraseOptions>? phraseAlternatives,
    this.order = ResultsOrder.catalog,
    Map<int, int>? bookGenerations,
    Set<int>? baseBooks,
    this.relevanceParams,
    this.crossLine = false,
    this.sameSection = false,
    this.wordWindows = false,
    this.afterPosition,
    this.resumeStamp,
    this.maxExpandedTerms,
    this.lexicalFuzzy = false,
    this.positionRanges,
    this.lineRanges,
    this.skipPositions,
    this.declineOverCap = false,
    this.capInScope = false,
    this.substring = false,
    this.sources = SearchSources.all,
    this.divineNameSpellings = true,
    this.alternativesAsPhrases = false,
    this.bm25Relevance = false,
    this.maxHits,
  })  : terms = terms ?? [],
        phraseAlternatives = phraseAlternatives ?? [],
        bookGenerations = bookGenerations ?? {},
        baseBooks = baseBooks ?? {};

  /// The search as words + flags (appendix H): each [WordSpec] one typed
  /// word with its options and kind (wildcard, FtsLib grammar, regex,
  /// fuzzy distance, negative, phrase, gap to the next word). The app parses
  /// its own syntax into these. Negative words are words with
  /// [WordSpec.exclude]; [exclude] carries only the negative query's
  /// distance / phrase / same-section fields.
  final List<WordSpec> terms;

  /// Otzaria's line regex (a user regex crossing spaces), without words.
  /// Not a library search: it runs in one book's text. Null = none.
  String? lineRegex;


  /// Cross-line matching: a match may continue from the end of a line onto
  /// the start of the next line of the same book (one break at most). Such
  /// a hit has [PlacedHit.nextLineId]. Off by default (FtsLib).
  bool crossLine;

  /// Word-level descriptors: on an index with positions every hit has the
  /// best window decided from the positions ([WordWindow],
  /// [SearchSession.wordWindows]: during the search when a rule of it needs
  /// the positions, else for the hits asked only); [SearchSession.finishWindows]
  /// turns it plus the line text into the snippet without searching for the
  /// window again.
  /// Off (default): costs nothing.
  bool wordWindows;

  /// Otzaria's SameSection scope: every word (or [wordMatch]'s count)
  /// anywhere in one section; the hits are its lines holding a word.
  bool sameSection;

  /// Resume (FtsLib's afterPosition): only lines at catalog positions
  /// strictly after this one ([PlacedHit.position], from 0). Null: from the
  /// start. Totals and counts are then those of the rest.
  int? afterPosition;

  /// The order identity a resume continues: the first page's
  /// [SearchInfo.orderStamp]. With [afterPosition] set and the index changed
  /// since (rebuilt or updated), the search throws a
  /// [StaleResumeException] instead of skipping or repeating hits (issue
  /// #12). Null: no check (FtsLib's behaviour).
  String? resumeStamp;

  /// The expansion cap: how many index terms one query word (walk,
  /// wildcard, fuzzy, `%`, regex word) may expand to, one cap across all
  /// segments, shortest first, the exact word typed always kept. Null: 2000
  /// (FtsLib's). 0: uncapped. Hitting it sets [SearchInfo.truncated].
  int? maxExpandedTerms;

  /// Otzaria's fuzzy mode with its magic dictionary loaded: relevance scores
  /// the fuzzy words as its lexical fuzzy query does, and a quoted phrase
  /// keeps each word's own slot (fuzzy, forms), in order, at most one word
  /// between neighbours. Off: a quoted phrase is literal and adjacent.
  bool lexicalFuzzy;

  // Word options: every word, unless the word's own flags override (see [WalkOptions]
  // for each one's meaning).
  bool grammarPrefixes, grammarSuffixes, aramaicPrefixes, aramaicSuffixes;
  bool ktivMaleHaser, partOfWord, advancedPrefixes, advancedSuffixes;

  /// התעלם מגרשיים (also for wildcard / fuzzy / `%` words).
  bool ignoreQuotes;
  bool exactQuotes, spellingErrors, matchNikud, matchTeamim;
  TypoMode typoMode;
  KtivRules ktivRules;
  int? prefixMaxLetters, suffixMaxLetters, partOfWordMaxLetters, grammarPrefixMaxLetters;

  /// Ktiv (vav / yod rules): the most variants of one form. Null = 32. Per word too.
  int? ktivMaxVariants;

  /// [TypoMode.sampledList]: the sampled list's length. Null = 128. Per word too.
  int? typoListMax;

  /// Part of word (or advanced prefixes and suffixes together) with no
  /// [partOfWordMaxLetters]: the window per core form of the word (ktiv
  /// variant, typo root), 3 a side for a form of up to 3 letters, else 2.
  /// Off (default): one window from the typed word's letters.
  bool windowPerForm;

  /// The most hits kept, in the order they are delivered: one more ends the
  /// search there with [SearchInfo.truncated] (hits the texts decide: as the
  /// count reaches them). Never a choice of the best. Null = every hit.
  int? maxHits;

  /// FtsLib's word distance. Null = no limit.
  int? maxWordDistance;

  /// FtsLib: the words in query order.
  bool requireOrdered;

  /// Partial matching as a slot count: slots a line needs. Null = all.
  /// [wordMatch] wins when set.
  int? minGroups;

  /// Partial matching (Otzaria's wordMatchMode), counted by the engine over
  /// the slots it searches.
  WordMatch? wordMatch;

  /// Words of context per side of the snippet.
  int contextWords;

  /// Otzaria's proximity, per TYPED word (gaps[i] between typed words i and
  /// i+1, words the engine drops included: it cuts them out and merges the
  /// gaps around them). When set, [maxWordDistance] / [requireOrdered] are
  /// not used.
  Proximity? proximity;

  /// Otzaria's negative query's rules; its words are the [terms] with
  /// [WordSpec.exclude], taking the word options above as their default.
  ExcludeOptions? exclude;

  /// Filtered search: only these book ids. Null = every book.
  List<int>? books;

  /// Filtered search by catalog position (issue G-K1): inclusive
  /// `(first, last)` ranges, any order, overlaps allowed; an empty list = no
  /// hits. Null = every position. Combined with [books].
  List<(int, int)>? positionRanges;

  /// Filtered search by lines of a book (an in-book search): inclusive
  /// `(bookId, firstLineIndex, lastLineIndex)` ranges, a line counted from 0
  /// in its book (a library book: seforim.db's `lineIndex`; a user document:
  /// its line). The engine turns them into catalog positions over the
  /// library and the attached user index before the search, so [maxHits]
  /// and the pages count only lines in range. Single lines: a range each,
  /// `(bookId, line, line)`. Combined with [books] and
  /// [positionRanges]; an empty list = no hits. Null = no line filter.
  List<(int, int, int)>? lineRanges;

  /// How a result's reference text is made ([HitReference]); host-side only
  /// (not sent to the engine). [SeforimLibrary.search] reads it. Default:
  /// the line's own `heRef`.
  HitReference hitReference = HitReference.heRef;

  /// Catalog positions the caller already holds (FtsLib's skipPositions): a
  /// bitmap, bit `p & 7` of byte `p >> 3` = engine position `p` (0-based). A
  /// line at a set position is no hit. Null = none.
  Uint8List? skipPositions;

  /// Decline instead of truncating: a word over its expansion cap gives no
  /// hit and [SearchInfo.declined] (FtsLib's null), so the host scans.
  bool declineOverCap;

  /// With [books] / [positionRanges]: each word's expansion cap counts only
  /// the index terms found in a line of that scope, so the cap and
  /// [SearchInfo.truncated] are the filtered search's own. Off (default):
  /// the cap counts terms over the whole index.
  bool capInScope;

  /// A plain word that is a divine name in one spelling also searches its
  /// other spellings. Default on; false: the word as typed only.
  bool divineNameSpellings;

  /// A word's alternative of several words ([WordSpec.alternatives]) is
  /// searched as a phrase in the word's place: its words adjacent and in
  /// order where the word stands. Off (default): each of its words joins the
  /// word's slot on its own. Takes a query of one word or an in-order
  /// [proximity] (a quoted phrase too); any order, partial matching, same
  /// section and FtsLib's distance are refused. Negative words and unmarked
  /// alternatives are not affected.
  bool alternativesAsPhrases;

  /// [ResultsOrder.relevance] by plain BM25 (as Otzaria 7.6.2 ranks): an exact word by
  /// its BM25 (its spellings as one term, frequency not counted: shorter
  /// lines first), no match tiers for it (an expanded word, by prefixes, ktiv,
  /// alternatives..., keeps the tiers), no base-books-first rule
  /// ([baseBooks] ignored); words anywhere in the line score alike (catalog
  /// order). Off (default): the ranking as before.
  bool bm25Relevance;

  /// FtsLib's substring query (`FindSubstringCandidates`): every word is cut
  /// into the indexer's terms, each matching EVERY term containing it (no
  /// affix budget), all on one line. A superset: the host confirms the
  /// substring on the text. Word options, distance and order do not apply.
  bool substring;

  /// Which indexes the search reads (issue #44): the library, the attached
  /// user index, or both (default).
  SearchSources sources;

  /// Whole phrases ORed with the query (Otzaria's acronym expansion).
  final List<PhraseOptions> phraseAlternatives;

  /// The order of the hits. Catalog by default.
  ResultsOrder order;

  /// For [ResultsOrder.generation]: book id to its generation order
  /// (Otzaria's generationOrder, from the host). Books absent come last;
  /// negative ids (no such book) are not sent.
  final Map<int, int> bookGenerations;

  /// For [ResultsOrder.relevance]: the base book ids (seforim.db
  /// `book.isBaseBook`, from the host), first within each relevance tier
  /// (never across tiers). Ignored by the other orders.
  final Set<int> baseBooks;

  /// For [ResultsOrder.relevance]: the scoring parameters (tier boosts,
  /// fuzzy floors). Null, or any field left null, keeps the default ranking.
  RelevanceParams? relevanceParams;

  Map<String, Object?> toJson() => {
        'terms': [for (final t in terms) t.toJson()],
        if (lineRegex != null) 'line_regex': lineRegex,
        if (crossLine) 'cross_line': true,
        if (wordWindows) 'word_windows': true,
        if (sameSection) 'same_section': true,
        if (afterPosition != null) 'after_position': afterPosition,
        if (resumeStamp != null) 'resume_stamp': resumeStamp,
        if (maxExpandedTerms != null) 'max_expanded_terms': maxExpandedTerms,
        if (lexicalFuzzy) 'lexical_fuzzy': true,
        ..._wordFields(grammarPrefixes, grammarSuffixes, aramaicPrefixes, aramaicSuffixes, ktivMaleHaser,
            partOfWord, advancedPrefixes, advancedSuffixes, ignoreQuotes, exactQuotes, spellingErrors,
            matchNikud, matchTeamim, typoMode == TypoMode.editRoots ? null : typoMode, prefixMaxLetters,
            suffixMaxLetters, partOfWordMaxLetters, grammarPrefixMaxLetters, ktivRules, ktivMaxVariants, typoListMax),
        if (windowPerForm) 'window_per_form': true,
        if (maxHits != null) 'max_hits': maxHits! < 0 ? 0 : maxHits,
        if (maxWordDistance != null) 'max_word_distance': maxWordDistance,
        if (requireOrdered) 'require_ordered': true,
        if (minGroups != null) 'min_groups': minGroups,
        if (wordMatch != null) 'word_match': wordMatch!.toJson(),
        'context_words': contextWords,
        if (proximity != null) 'proximity': proximity!.toJson(),
        if (exclude != null) 'exclude': exclude!.toJson(),
        if (books != null) 'books': books,
        if (sources != SearchSources.all) 'sources': sources.wire,
        if (positionRanges != null) 'position_ranges': [for (final r in positionRanges!) [r.$1, r.$2]],
        if (lineRanges != null) 'line_ranges': [for (final r in lineRanges!) [r.$1, r.$2, r.$3]],
        if (skipPositions != null) 'skip_positions': base64Encode(skipPositions!),
        if (declineOverCap) 'decline_over_cap': true,
        if (capInScope) 'cap_in_scope': true,
        if (!divineNameSpellings) 'divine_name_spellings': false,
        if (alternativesAsPhrases) 'alternatives_as_phrases': true,
        if (bm25Relevance) 'bm25_relevance': true,
        if (substring) 'substring': true,
        if (phraseAlternatives.isNotEmpty) 'phrase_alternatives': [for (final p in phraseAlternatives) p.toJson()],
        if (order != ResultsOrder.catalog) 'order': order.name,
        if (bookGenerations.isNotEmpty)
          'book_generations': [
            for (final e in bookGenerations.entries)
              if (e.key >= 0) [e.key, e.value.clamp(0, 0xFFFFFFFF)]
          ],
        if (baseBooks.isNotEmpty) 'base_books': [for (final b in baseBooks) if (b >= 0) b],
        if (relevanceParams != null && !relevanceParams!.isDefault) 'relevance_params': relevanceParams!.toJson(),
      };
}

/// The relevance order's scoring parameters ([SearchOptions.relevanceParams]).
/// Every field is optional: null keeps the engine's default (Otzaria's
/// values, shown per field), so an empty instance ranks exactly as none.
/// The per-group rank is [SearchOptions.baseBooks] and
/// [SearchOptions.bookGenerations].
class RelevanceParams {
  const RelevanceParams({
    this.tierBoosts,
    this.fuzzyExact,
    this.fuzzyExactBm25,
    this.fuzzyLexical,
    this.fuzzyEdit,
    this.fuzzyPhrase,
    this.typedPhrase,
  });

  /// One word's tier boosts: the typed form, that form inside a longer
  /// word, a spelling (ktiv male / haser) variant, the rest. Exactly four
  /// values (default 1000, 100, 10, 1).
  final List<double>? tierBoosts;

  /// A fuzzy word's constant floor for its exact word (default 1000).
  final double? fuzzyExact;

  /// The factor of the exact word's BM25 add-on (default 1).
  final double? fuzzyExactBm25;

  /// A dictionary (lexical) form of a fuzzy word (default 30).
  final double? fuzzyLexical;

  /// An edit-distance match of a fuzzy word (default 1).
  final double? fuzzyEdit;

  /// Several fuzzy words: the typed words adjacent (default 2000).
  final double? fuzzyPhrase;

  /// Several plain (not fuzzy) words: a line holding the typed words
  /// adjacent, in order, as typed, gets this bonus (Otzaria's phrase boost
  /// of fuzzy mode, for any search; an adjacent phrase only when a word is
  /// expanded). Null (default): no bonus. Needs an index with positions.
  final double? typedPhrase;

  /// True when no field is set.
  bool get isDefault =>
      tierBoosts == null &&
      fuzzyExact == null &&
      fuzzyExactBm25 == null &&
      fuzzyLexical == null &&
      fuzzyEdit == null &&
      fuzzyPhrase == null &&
      typedPhrase == null;

  Map<String, Object?> toJson() => {
        if (tierBoosts != null)
          'tier_boosts': tierBoosts!.length == 4
              ? tierBoosts
              : throw ArgumentError.value(tierBoosts, 'tierBoosts', 'exactly four values'),
        if (fuzzyExact != null) 'fuzzy_exact': fuzzyExact,
        if (fuzzyExactBm25 != null) 'fuzzy_exact_bm25': fuzzyExactBm25,
        if (fuzzyLexical != null) 'fuzzy_lexical': fuzzyLexical,
        if (fuzzyEdit != null) 'fuzzy_edit': fuzzyEdit,
        if (fuzzyPhrase != null) 'fuzzy_phrase': fuzzyPhrase,
        if (typedPhrase != null) 'typed_phrase': typedPhrase,
      };
}

Map<String, Object?> _wordFields(
    bool? grammarPrefixes,
    bool? grammarSuffixes,
    bool? aramaicPrefixes,
    bool? aramaicSuffixes,
    bool? ktivMaleHaser,
    bool? partOfWord,
    bool? advancedPrefixes,
    bool? advancedSuffixes,
    bool? ignoreQuotes,
    bool? exactQuotes,
    bool? spellingErrors,
    bool? matchNikud,
    bool? matchTeamim,
    TypoMode? typoMode,
    int? prefixMaxLetters,
    int? suffixMaxLetters,
    int? partOfWordMaxLetters,
    int? grammarPrefixMaxLetters,
    [KtivRules? ktivRules,
    int? ktivMaxVariants,
    int? typoListMax]) {
  final m = <String, Object?>{};
  void flag(String k, bool? v) {
    if (v != null) m[k] = v;
  }

  void limit(String k, int? v) {
    if (v != null) m[k] = v < 0 ? 0 : v;
  }

  flag('grammar_prefixes', grammarPrefixes);
  flag('grammar_suffixes', grammarSuffixes);
  flag('aramaic_prefixes', aramaicPrefixes);
  flag('aramaic_suffixes', aramaicSuffixes);
  flag('ktiv_male_haser', ktivMaleHaser);
  flag('part_of_word', partOfWord);
  flag('advanced_prefixes', advancedPrefixes);
  flag('advanced_suffixes', advancedSuffixes);
  flag('ignore_quotes', ignoreQuotes);
  flag('exact_quotes', exactQuotes);
  flag('spelling_errors', spellingErrors);
  flag('match_nikud', matchNikud);
  flag('match_teamim', matchTeamim);
  if (typoMode != null) m['typo_mode'] = typoMode.wire;
  if (ktivRules != null) m['ktiv_rules'] = ktivRules.wire;
  limit('prefix_max_letters', prefixMaxLetters);
  limit('suffix_max_letters', suffixMaxLetters);
  limit('part_of_word_max_letters', partOfWordMaxLetters);
  limit('grammar_prefix_max_letters', grammarPrefixMaxLetters);
  limit('ktiv_max_variants', ktivMaxVariants);
  limit('typo_list_max', typoListMax);
  return m;
}

/// One word's overrides: the same fields as [SearchOptions]' word options,
/// null = inherit, plus extra words for the word's slot.
class WordOptions {
  WordOptions({
    this.grammarPrefixes,
    this.grammarSuffixes,
    this.aramaicPrefixes,
    this.aramaicSuffixes,
    this.ktivMaleHaser,
    this.ktivRules,
    this.partOfWord,
    this.advancedPrefixes,
    this.advancedSuffixes,
    this.ignoreQuotes,
    this.exactQuotes,
    this.spellingErrors,
    this.matchNikud,
    this.matchTeamim,
    this.typoMode,
    this.prefixMaxLetters,
    this.suffixMaxLetters,
    this.partOfWordMaxLetters,
    this.grammarPrefixMaxLetters,
    this.ktivMaxVariants,
    this.typoListMax,
    List<String>? alternatives,
    List<String>? unmarkedAlternatives,
    List<String>? lexicalForms,
    List<String>? unmarkedLexicalForms,
    this.maxExpandedTerms,
    this.fuzzyDistance,
  })  : alternatives = alternatives ?? [],
        unmarkedAlternatives = unmarkedAlternatives ?? [],
        lexicalForms = lexicalForms ?? [],
        unmarkedLexicalForms = unmarkedLexicalForms ?? [];

  bool? grammarPrefixes, grammarSuffixes, aramaicPrefixes, aramaicSuffixes;
  bool? ktivMaleHaser, partOfWord, advancedPrefixes, advancedSuffixes;
  bool? ignoreQuotes, exactQuotes, spellingErrors, matchNikud, matchTeamim;
  TypoMode? typoMode;
  KtivRules? ktivRules;
  int? prefixMaxLetters, suffixMaxLetters, partOfWordMaxLetters, grammarPrefixMaxLetters;
  int? ktivMaxVariants, typoListMax;

  /// Extra words for this word's slot (Otzaria's alternativeWords), in query
  /// syntax, searched with this word's options.
  final List<String> alternatives;

  /// Extra words searched as [alternatives] but never marked in the snippet,
  /// unless a marked word of the search matched the same term (Otzaria's
  /// dictionary forms of a blacklisted lemma: searched, not highlighted).
  final List<String> unmarkedAlternatives;

  /// The word's dictionary forms (Otzaria's MagicDictionary recall forms,
  /// read by the host): exact words in its slot, scored in Otzaria's lexical
  /// tier under relevance order.
  final List<String> lexicalForms;

  /// Dictionary forms of a blacklisted lemma: as [lexicalForms], not marked.
  final List<String> unmarkedLexicalForms;

  /// This word's own expansion cap, instead of the request's (0 = uncapped).
  int? maxExpandedTerms;

  /// This word (and its alternatives) as a fuzzy word at this edit distance,
  /// 0 to 2 (Otzaria's smart fuzzy query; 0 = the word itself, quotes
  /// zero-width, or its quote-free form). Null: the word as typed.
  int? fuzzyDistance;

  Map<String, Object?> toJson() => {
        if (alternatives.isNotEmpty) 'alternatives': alternatives,
        if (unmarkedAlternatives.isNotEmpty) 'unmarked_alternatives': unmarkedAlternatives,
        if (lexicalForms.isNotEmpty) 'lexical_forms': lexicalForms,
        if (unmarkedLexicalForms.isNotEmpty) 'unmarked_lexical_forms': unmarkedLexicalForms,
        if (maxExpandedTerms != null) 'max_expanded_terms': maxExpandedTerms,
        if (fuzzyDistance != null) 'fuzzy_distance': fuzzyDistance,
        ..._wordFields(grammarPrefixes, grammarSuffixes, aramaicPrefixes, aramaicSuffixes, ktivMaleHaser,
            partOfWord, advancedPrefixes, advancedSuffixes, ignoreQuotes, exactQuotes, spellingErrors,
            matchNikud, matchTeamim, typoMode, prefixMaxLetters, suffixMaxLetters, partOfWordMaxLetters,
            grammarPrefixMaxLetters, ktivRules, ktivMaxVariants, typoListMax),
      };
}

/// FtsLib's grammar tables on a word (`%word` / `word%`).
class FtsLibGrammar {
  const FtsLibGrammar({this.prefixes = false, this.suffixes = false});
  final bool prefixes, suffixes;

  Map<String, Object?> toJson() => {'prefixes': prefixes, 'suffixes': suffixes};

  @override
  bool operator ==(Object other) => other is FtsLibGrammar && other.prefixes == prefixes && other.suffixes == suffixes;

  @override
  int get hashCode => Object.hash(prefixes, suffixes);
}

/// One word of [SearchOptions.terms] (appendix H: flags, not syntax): its
/// text, its option overrides ([options]: null fields inherit the search's
/// word options) and its kind and role. Serialized flat, as the engine's
/// `WordSpec` (`text` + the `WordOptions` fields).
class WordSpec {
  WordSpec(
    this.text, {
    WordOptions? options,
    this.wildcard,
    this.ftslibGrammar,
    this.regex,
    this.exclude,
    this.phrase,
    this.gapToNext,
    List<Object>? alternatives,
  })  : options = options ?? WordOptions(),
        alternatives = alternatives ?? [];

  /// The word as typed (a literal; for [regex] / [wildcard] words the
  /// pattern is in that field).
  String text;

  /// The word's overrides of the search's word options, its plain-text
  /// alternatives / forms ([WordOptions.alternatives], ...), its own
  /// expansion cap and fuzzy distance.
  final WordOptions options;

  /// A `*` / `?` pattern searched instead of [text] (FtsLib's wildcard).
  String? wildcard;

  /// FtsLib's grammar tables (`%word` / `word%`).
  FtsLibGrammar? ftslibGrammar;

  /// One word's regex (Otzaria's user regex, word kind), without slashes.
  String? regex;

  /// A negative word: lines holding it are dropped.
  bool? exclude;

  /// Phrase group id: the words with the same id are one quoted phrase.
  int? phrase;

  /// Up to N words between this word and the next one, in typed order
  /// (0 = adjacent). Not with [SearchOptions.proximity]; not on the last
  /// positive word or a negative word.
  int? gapToNext;

  /// Extra words for this word's slot, each a [WordSpec] (its own kind and
  /// overrides, inheriting this word's options) or a [String] (a plain
  /// word). Sent after [WordOptions.alternatives].
  final List<Object> alternatives;

  Map<String, Object?> toJson() {
    final m = <String, Object?>{'text': text, ...options.toJson()};
    if (alternatives.isNotEmpty) {
      m['alternatives'] = [
        ...options.alternatives,
        for (final a in alternatives)
          if (a is WordSpec)
            a.toJson()
          else if (a is String)
            a
          else
            throw ArgumentError('an alternative is a WordSpec or a String, got ${a.runtimeType}'),
      ];
    }
    if (wildcard != null) m['wildcard'] = wildcard;
    if (ftslibGrammar != null) m['ftslib_grammar'] = ftslibGrammar!.toJson();
    if (regex != null) m['regex'] = regex;
    if (exclude != null) m['exclude'] = exclude;
    if (phrase != null) m['phrase'] = phrase! < 0 ? 0 : phrase;
    if (gapToNext != null) m['gap_to_next'] = gapToNext! < 0 ? 0 : gapToNext;
    return m;
  }
}

/// The negative query's rules (Otzaria's negativeQuery). Its words are the
/// [SearchOptions.terms] with [WordSpec.exclude], all required, together; a
/// negative word takes the global word options of [SearchOptions] as its
/// default and has its own flags and alternatives (Otzaria's negativeSearchOptions /
/// negativeAlternativeWords). There is no separate global set for the
/// negative query: a host with one writes it onto every negative word.
class ExcludeOptions {
  ExcludeOptions(
      {List<PhraseOptions>? phraseAlternatives,
      this.maxWordDistance,
      this.requireOrdered = false,
      this.proximity,
      this.sameSection = false,
      this.sameSectionAdjacent = false})
      : phraseAlternatives = phraseAlternatives ?? [];

  /// Whole phrases ORed with the negative query (Otzaria's acronym expansion
  /// of the negative words): a line carrying one, as a phrase, is dropped too.
  final List<PhraseOptions> phraseAlternatives;
  int? maxWordDistance;
  bool requireOrdered;

  /// Per typed negative word. Null (and no [maxWordDistance] /
  /// [requireOrdered]) = no rule: a line holding every negative word
  /// anywhere is dropped. Nothing is taken from the positive query: a host
  /// whose negative words share its distance sends it here.
  Proximity? proximity;

  /// Otzaria's SameSection negative scope: a section holding every negative
  /// word is dropped whole.
  bool sameSection;

  /// With [sameSection]: a quoted phrase among the negative words (words
  /// sharing [WordSpec.phrase]) and each of [phraseAlternatives] counts only
  /// where its words are adjacent and in order, so a section holding them
  /// apart is not dropped. Needs an index with positions. Off (default):
  /// each word anywhere in the section.
  bool sameSectionAdjacent;

  Map<String, Object?> toJson() => {
        if (sameSection) 'same_section': true,
        if (sameSectionAdjacent) 'same_section_adjacent': true,
        if (phraseAlternatives.isNotEmpty) 'phrase_alternatives': [for (final p in phraseAlternatives) p.toJson()],
        if (maxWordDistance != null) 'max_word_distance': maxWordDistance,
        if (requireOrdered) 'require_ordered': true,
        if (proximity != null) 'proximity': proximity!.toJson(),
      };
}

/// A whole-phrase alternative: words adjacent, in order, all required,
/// matched as written (plus the quote option and each word's own flags).
class PhraseOptions {
  const PhraseOptions(this.terms, {this.ignoreQuotes = false});
  final List<WordSpec> terms;
  final bool ignoreQuotes;

  Map<String, Object?> toJson() => {'terms': [for (final t in terms) t.toJson()], 'ignore_quotes': ignoreQuotes};
}

/// A hit's word-level descriptor ([SearchOptions.wordWindows]): which way of
/// matching passed and its best window as the word positions of its first
/// and last matched words, decided from the index positions with no text.
/// [none]: no descriptor (a cross-line pair, located from its two lines).
class WordWindow {
  const WordWindow(this.matcher, this.left, this.right);
  static const none = WordWindow(0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF);
  final int matcher, left, right;
  bool get isNone => matcher == 0xFFFFFFFF;

  @override
  bool operator ==(Object other) =>
      other is WordWindow && other.matcher == matcher && other.left == left && other.right == right;

  @override
  int get hashCode => Object.hash(matcher, left, right);

  @override
  String toString() => 'WordWindow($matcher, $left, $right)';
}
