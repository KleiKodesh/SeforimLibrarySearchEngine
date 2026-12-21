using System;
using System.Collections.Generic;
using System.Text;

namespace KitveiHakodesh.Search
{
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
        private static readonly string[] LineColumns = { "line_first", "line_last", "line_flags", "section_id" };

        /// <summary>The declared fields' names in order (what <see cref="ToWire"/> declares): an index whose stored
        /// fields do not start with these was built from an older schema.</summary>
        public List<string> FieldNames()
        {
            var names = new List<string> { "line_id", "position", "book_id", "text" };
            if (KeepMarks) names.Add("marked");
            names.AddRange(LineColumns);
            foreach (var f in ExtraFields) names.Add(f.Name);
            return names;
        }

        /// <summary>The caller's own columns after the line profile, in order (part of the index format): a
        /// stored text column, an indexed facet. Their values go in <see cref="LineDocument.Values"/>
        /// (<see cref="SeforimIndexWriter.AddLines"/>); a stored text reads back with
        /// <see cref="SeforimIndex.StoredTexts"/>. Indexes searched together must agree on the fields before
        /// them.</summary>
        public List<IndexField> ExtraFields { get; } = new List<IndexField>();

        /// <summary>A copy (the same settings and extra fields).</summary>
        public IndexOptions Clone()
        {
            var o = new IndexOptions { Positions = Positions, KeepMarks = KeepMarks };
            o.ExtraFields.AddRange(ExtraFields);
            return o;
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
            foreach (var f in ExtraFields)
                w.BeginObject().Field("name", f.Name).Field("type", f.Kind == IndexFieldKind.Facet ? "facet" : "text")
                    .Field("indexed", f.Indexed).Field("stored", f.Stored).End();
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

    /// <summary>The type of a caller's own column (<see cref="IndexOptions.ExtraFields"/>).</summary>
    public enum IndexFieldKind
    {
        /// <summary>A text value (stored to read back; indexed with the plain tokenizer).</summary>
        Text = 0,
        /// <summary>A facet path (<c>/a/b</c>): every ancestor is a term.</summary>
        Facet = 1,
    }

    /// <summary>A caller's own column of a line index.</summary>
    public sealed class IndexField
    {
        public IndexField(string name, IndexFieldKind kind, bool indexed, bool stored)
        {
            Name = name ?? throw new ArgumentNullException(nameof(name)); Kind = kind; Indexed = indexed; Stored = stored;
        }
        public string Name { get; }
        public IndexFieldKind Kind { get; }
        public bool Indexed { get; }
        public bool Stored { get; }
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
        /// <summary>The line's scope key (same-section scope: the lines sharing a key form one
        /// scope), decided by the caller (its own section rule): stored as is. Null (the default):
        /// the line is a scope of its own.</summary>
        public long? ScopeKey;
        /// <summary>No phrase continues into or out of this line (cross-line matching). The line's
        /// word count is computed by the engine.</summary>
        public bool NoCross;
        /// <summary>Values of the index's own columns (<see cref="IndexOptions.ExtraFields"/>), field name to
        /// value (a facet as <c>/a/b</c>); only <see cref="SeforimIndexWriter.AddLines"/> writes them.</summary>
        public IReadOnlyList<KeyValuePair<string, string>>? Values;
    }
}
