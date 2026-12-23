using System;
using System.Collections.Generic;
using System.IO;

namespace KitveiHakodesh.SeforimDbReading.OtzariaIndex
{
    /// <summary>
    /// Where Otzaria keeps the library index of a seforim.db, found relative to the database (Otzaria's
    /// <c>AppPaths.getIndexPath</c> default, <c>lib/core/app_paths.dart</c> <c>_getDefaultIndexPath</c>: the
    /// <c>index</c> folder beside the library folder, i.e. <c>dirname(libraryPath)/index</c>, and the library
    /// index in its <c>library</c> subfolder, <c>SeforimBackend.indexDir</c>). The library folder holds
    /// seforim.db directly, or in one subfolder (Otzaria's <c>keyLibraryFolderName</c>), so the index root is
    /// <c>&lt;db folder&gt;/../index</c> or <c>&lt;db folder&gt;/../../index</c>. An index folder the user moved
    /// in Otzaria's settings (kept in Otzaria's own settings store) is not found.
    /// </summary>
    public static class OtzariaIndexLocation
    {
        /// <summary>Otzaria's index root folder name, beside its library folder.</summary>
        public const string IndexRootName = "index";

        /// <summary>The library index's subfolder of the index root (Otzaria <c>libraryIndexFolder</c>).</summary>
        public const string LibraryFolderName = "library";

        /// <summary>The index roots Otzaria would use for <paramref name="seforimDbPath"/>, nearest first.</summary>
        public static IReadOnlyList<string> CandidateRoots(string seforimDbPath)
        {
            var roots = new List<string>();
            string? dbDir = Path.GetDirectoryName(Path.GetFullPath(seforimDbPath));
            string? up1 = dbDir == null ? null : Path.GetDirectoryName(dbDir);
            if (up1 != null) roots.Add(Path.Combine(up1, IndexRootName));
            string? up2 = up1 == null ? null : Path.GetDirectoryName(up1);
            if (up2 != null) roots.Add(Path.Combine(up2, IndexRootName));
            return roots;
        }

        /// <summary>
        /// Otzaria's library index folder for <paramref name="seforimDbPath"/> (the <c>library</c> folder under
        /// Otzaria's index root), or null when the database is not seen as Otzaria's: no candidate root holds an
        /// Otzaria index root. A root counts when its <c>library</c> folder exists (built, being built, or
        /// emptied); the nearer root wins. The folder may hold no built index yet: check it with
        /// <see cref="OtzariaIndexFormat.NeedsBuild"/> under the update lock.
        /// </summary>
        public static string? FindLibraryIndex(string seforimDbPath)
        {
            if (string.IsNullOrEmpty(seforimDbPath)) return null;
            foreach (string root in CandidateRoots(seforimDbPath))
            {
                string library = Path.Combine(root, LibraryFolderName);
                if (Directory.Exists(library)) return library;
            }
            return null;
        }
    }
}
