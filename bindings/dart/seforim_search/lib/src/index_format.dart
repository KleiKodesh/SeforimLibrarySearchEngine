/// The library index's format, for a host that ships a prebuilt index and must
/// know whether this engine opens it as is (a different value: rebuild it).
///
/// [indexSchemaVersion] is the engine's indexing-output version (the same value
/// as the C# host's `TantivySeforimIndex.IndexFormatVersion`; tools/release/check_sync.py
/// checks it): bumped whenever the indexing output changes.
const String indexFormat = 'seforim_search';
const String indexSchemaVersion = 'tantivy22';
