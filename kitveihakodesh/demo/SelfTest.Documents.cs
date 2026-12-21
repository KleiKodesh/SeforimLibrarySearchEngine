using System;
using System.IO;
using System.Linq;
using KitveiHakodesh.Search;

namespace SeforimSearch.Demo
{
    internal static partial class SelfTest
    {
        /// <summary>The generic documents index (C ABI 42): a host-declared schema, documents
        /// with several values and host tokens, every match with columns, positions and scores.</summary>
        private static void DocumentsIndexTest(string unusedDb, string dir)
        {
            string path = Path.Combine(dir, "docs-index");
            const string spec = @"{""fields"":[
                {""name"":""id"",""type"":""u64"",""indexed"":true,""fast"":true,""stored"":true},
                {""name"":""ord"",""type"":""u64"",""fast"":true},
                {""name"":""delta"",""type"":""i64"",""fast"":true},
                {""name"":""path"",""type"":""text"",""indexed"":true,""fast"":true,""stored"":true},
                {""name"":""words"",""type"":""text"",""indexed"":true,""positions"":true}],
                ""roles"":{""key"":""id"",""sort"":""ord""}}";
            using (var index = DocumentsIndex.Create(path, spec))
            {
                bool threw = false;
                try { DocumentsIndex.Create(Path.Combine(dir, "docs-bad"), @"{""fields"":[]}").Dispose(); }
                catch (SeforimEngineException) { threw = true; }
                Check(threw, "an empty schema is refused");
                using (var writer = index.OpenWriter(20_000_000, 1))
                {
                    long added = writer.Add(@"[
                        {""id"":2,""ord"":20,""delta"":-5,""path"":[""c:\\b\\two.txt"",""alias""],
                         ""words"":{""tokens"":[{""text"":""x""},{""text"":""y"",""position"":4},{""text"":""x"",""position"":6}]}},
                        {""id"":1,""ord"":10,""path"":""c:\\a\\one.pdf"",""words"":{""tokens"":[{""text"":""y""}]}},
                        {""id"":18446744073709551615,""ord"":30,""path"":""d:\\three.txt""}]");
                    Check(added == 3, "added " + added);
                    writer.Commit("p1");
                    writer.Merge();
                    var info = index.Info();
                    Check(info.NumDocs == 3 && info.Payload == "p1" && info.SpecJson.Contains("\"sort\""), "info: " + info.NumDocs + " " + info.Payload);

                    using (var m = index.Search(@"{""type"":""wildcard"",""field"":""path"",""pattern"":""c:*""}",
                        @"{""fast"":[""id"",""path"",""delta""],""positions"":[{""field"":""words"",""value"":""x""}],""scores"":true}"))
                    {
                        Check(m.Count == 2, "matches " + m.Count);
                        var ids = m.Numbers(0);
                        Check(ids.Counts.SequenceEqual(new uint[] { 1, 1 }) && ids.Values.SequenceEqual(new ulong[] { 1, 2 }), "ids in sort order");
                        var paths = m.Strings(1);
                        Check(paths[0].SequenceEqual(new[] { @"c:\a\one.pdf" }) && paths[1].Length == 2, "paths, several values");
                        var delta = m.Numbers(2);
                        Check(delta.Counts.SequenceEqual(new uint[] { 0, 1 }) && unchecked((long)delta.Values[0]) == -5, "a missing and a negative value");
                        var pos = m.Positions(0);
                        Check(pos.Counts.SequenceEqual(new uint[] { 0, 2 }) && pos.Values.SequenceEqual(new uint[] { 0, 6 }), "positions");
                        Check(m.Scores().Length == 2 && m.Addresses().Length == 2, "scores and addresses");
                        string doc = m.Document(m.Addresses()[1]);
                        Check(doc.Contains("two.txt") && doc.Contains("alias"), "stored fields: " + doc);
                        threw = false;
                        try { m.Numbers(1); } catch (SeforimEngineException) { threw = true; }
                        Check(threw, "a text column is not numeric");
                    }
                    using (var m = index.Search(@"{""type"":""term"",""field"":""id"",""value"":18446744073709551615}", @"{""fast"":[""id""]}"))
                        {
                        Check(m.Count == 1 && m.Numbers(0).Values[0] == ulong.MaxValue && m.Scores().Length == 0, "a u64 above i64 round trips");
                        Check(m.Document(m.Addresses()[0]).Contains("18446744073709551615"), "and is exact in its stored field");
                    }
                    var terms = index.Terms("words");
                    Check(terms.Length == 2 && terms[0].Key == "x" && terms[0].Value == 1 && terms[1].Value == 2, "terms");

                    writer.Delete(@"{""type"":""term"",""field"":""id"",""value"":2}");
                    writer.Rollback();
                    Check(index.Info().NumDocs == 3, "a rolled back delete changes nothing");
                    writer.Delete(@"{""type"":""prefix"",""field"":""path"",""value"":""c:\\b""}");
                    writer.Commit();
                }
            }
            using (var index = DocumentsIndex.Open(path))
            using (var m = index.Search(@"{""type"":""all""}"))
                Check(m.Count == 2 && index.Info().NumDocs == 2, "reopened: " + m.Count);
        }
    }
}
