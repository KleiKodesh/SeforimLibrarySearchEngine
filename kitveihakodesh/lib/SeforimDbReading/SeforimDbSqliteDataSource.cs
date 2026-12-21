using System;
using System.IO;
using KitveiHakodesh.SeforimDbReading;

namespace KitveiHakodesh.SeforimDbReading.SeforimDbFullTextSearch
{
    /// <summary>
    /// seforim.db as the demo's host layer reads it: a <see cref="SeforimDbFtsCorpusPool"/>
    /// keeps the database open across searches (<see cref="OpenCorpus"/> leases a corpus), and
    /// <see cref="SeforimDbContentFingerprint"/> is the provenance stamp the index records.
    /// Every method may be called from any thread; each lease is used by one caller at a time.
    /// </summary>
    public sealed class SeforimDbSqliteDataSource : IDisposable
    {
        private readonly SeforimDbFtsCorpusPool _pool;

        public SeforimDbSqliteDataSource(string databasePath)
        {
            DatabasePath = databasePath ?? throw new ArgumentNullException(nameof(databasePath));
            _pool = new SeforimDbFtsCorpusPool(databasePath);
        }

        public string DatabasePath { get; }

        public bool IsAvailable => !string.IsNullOrWhiteSpace(DatabasePath) && File.Exists(DatabasePath);

        public SeforimDbFtsCorpus OpenCorpus() => _pool.Rent();

        public string ContentFingerprint(string prefix) => SeforimDbContentFingerprint.Compute(DatabasePath, prefix);

        public string? DescribeFingerprintChange(string? recorded, string current) =>
            SeforimDbContentFingerprint.DescribeChange(recorded, current);

        public void ReleaseIdle() => _pool.ReleaseIdle();

        public void Dispose() => _pool.Dispose();
    }
}
