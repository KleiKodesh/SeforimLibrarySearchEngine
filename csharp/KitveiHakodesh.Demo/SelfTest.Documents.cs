using System;
using System.IO;
using System.Linq;
using SeforimSearch.Engine;

namespace KitveiHakodesh.Demo
{
    internal static partial class SelfTest
    {
        /// <summary>The generic documents index (C ABI 42): a host-declared schema, documents
        /// with several values and host tokens, every match with columns, positions and scores.</summary>
        private static void DocumentsIndexTest(string unusedDb, string dir)
        {
            string path = Path.Combine(dir, "docs-index");
            var spec = new SchemaSpec();
            spec.Fields.Add(new FieldSpec("id", "u64") { Indexed = true, Fast = true, Stored = true });
            spec.Fields.Add(new FieldSpec("ord", "u64") { Fast = true });
            spec.Fields.Add(new FieldSpec("delta", "i64") { Fast = true });
            spec.Fields.Add(new FieldSpec("path", "text") { Indexed = true, Fast = true, Stored = true });
            spec.Fields.Add(new FieldSpec("words", "text") { Indexed = true, Positions = true });
            spec.Roles["key"] = "id";
            spec.Roles["sort"] = "ord";
            using (var index = DocumentsIndex.Create(path, spec))
            {
                bool threw = false;
                try { DocumentsIndex.Create(Path.Combine(dir, "docs-bad"), new SchemaSpec()).Dispose(); }
                catch (SeforimEngineException) { threw = true; }
                Check(threw, "an empty schema is refused");
                using (var writer = index.OpenWriter(20_000_000, 1))
                {
                    var batch = new DocumentBatch();
                    batch.BeginDocument();
                    batch.AddU64("id", 2); batch.AddU64("ord", 20); batch.AddI64("delta", -5);
                    batch.AddString("path", @"c:\b\two.txt"); batch.AddString("path", "alias");
                    batch.AddTokens("words", "x y x", new[] { "x", "y", "x" });
                    batch.BeginDocument();
                    batch.AddU64("id", 1); batch.AddU64("ord", 10); batch.AddString("path", @"c:\a\one.pdf");
                    batch.AddTokens("words", "y", new[] { "y" });
                    batch.BeginDocument();
                    batch.AddU64("id", ulong.MaxValue); batch.AddU64("ord", 30); batch.AddString("path", @"d:\three.txt");
                    long added = writer.Add(batch);
                    Check(added == 3, "added " + added);
                    writer.Commit("p1");
                    writer.Merge();
                    var info = index.Info();
                    Check(info.NumDocs == 3 && info.Payload == "p1" && info.Spec.Roles.ContainsKey("sort"), "info: " + info.NumDocs + " " + info.Payload);

                    var request = new MatchRequest { Scores = true };
                    request.Fast.AddRange(new[] { "id", "path", "delta" });
                    request.Positions.Add(("words", "x"));
                    using (var m = index.Search(DocQuery.Wildcard("path", "c:*"), request))
                    {
                        Check(m.Count == 2, "matches " + m.Count);
                        var ids = m.Numbers(0);
                        Check(ids.Counts.SequenceEqual(new uint[] { 1, 1 }) && ids.Values.SequenceEqual(new ulong[] { 1, 2 }), "ids in sort order");
                        var paths = m.Strings(1);
                        Check(paths[0].SequenceEqual(new[] { @"c:\a\one.pdf" }) && paths[1].Length == 2, "paths, several values");
                        var delta = m.Numbers(2);
                        Check(delta.Counts.SequenceEqual(new uint[] { 0, 1 }) && unchecked((long)delta.Values[0]) == -5, "a missing and a negative value");
                        var pos = m.Positions(0);
                        Check(pos.Counts.SequenceEqual(new uint[] { 0, 2 }) && pos.Values.SequenceEqual(new uint[] { 0, 2 }), "positions");
                        Check(m.Scores().Length == 2 && m.Addresses().Length == 2, "scores and addresses");
                        string doc = string.Join("|", m.Document(m.Addresses()[1]).Values.SelectMany(v => v as System.Collections.IEnumerable is { } e && v is not string ? e.Cast<object>() : new[] { v }));
                        Check(doc.Contains("two.txt") && doc.Contains("alias"), "stored fields: " + doc);
                        threw = false;
                        try { m.Numbers(1); } catch (SeforimEngineException) { threw = true; }
                        Check(threw, "a text column is not numeric");
                    }
                    var idOnly = new MatchRequest();
                    idOnly.Fast.Add("id");
                    using (var m = index.Search(DocQuery.Term("id", ulong.MaxValue), idOnly))
                        {
                        Check(m.Count == 1 && m.Numbers(0).Values[0] == ulong.MaxValue && m.Scores().Length == 0, "a u64 above i64 round trips");
                        var stored = m.Document(m.Addresses()[0])["id"];
                        Check((stored is System.Collections.Generic.IList<object?> l ? l[0] : stored) is ulong u && u == ulong.MaxValue, "and is exact in its stored field");
                    }
                    var terms = index.Terms("words");
                    Check(terms.Length == 2 && terms[0].Key == "x" && terms[0].Value == 1 && terms[1].Value == 2, "terms");

                    writer.Delete(DocQuery.Term("id", 2UL));
                    writer.Rollback();
                    Check(index.Info().NumDocs == 3, "a rolled back delete changes nothing");
                    writer.Delete(DocQuery.Prefix("path", @"c:\b"));
                    writer.Commit();
                }
            }
            using (var index = DocumentsIndex.Open(path))
            using (var m = index.Search(DocQuery.All()))
                Check(m.Count == 2 && index.Info().NumDocs == 2, "reopened: " + m.Count);
        }
    }
}
