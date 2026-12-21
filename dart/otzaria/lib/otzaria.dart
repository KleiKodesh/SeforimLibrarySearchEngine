/// Otzaria's search over the seforim_search engine: everything specific to
/// Otzaria / seforim.db lives here, split by concern (db/, build/, update/,
/// lexicon/, text/, catalog/, query/, semantic/). The engine package knows
/// none of it.
library;

export 'src/db/data_source.dart';
export 'src/db/seforim_sql_db.dart';
export 'src/db/seforim_db.dart';
export 'src/db/zstd.dart';
export 'src/db/note_ids.dart';
export 'src/db/snippet_texts.dart';
export 'src/db/library.dart';
export 'src/db/grouping.dart';
export 'src/db/user_documents.dart';
export 'src/db/open.dart';
export 'src/build/index_builder.dart';
export 'src/build/index_format.dart';
export 'src/update/book_updates.dart';
export 'src/update/update_command.dart';
export 'src/lexicon/lexical_dictionary.dart' show LexicalDictionary, isBlacklisted, indexToken;
export 'src/lexicon/lexical_db.dart';
export 'src/lexicon/lexicon_text.dart';
export 'src/lexicon/translation_lexicon.dart';
export 'src/lexicon/acronym_lexicon.dart';
export 'src/text/otzaria_text.dart';
export 'src/catalog/facets.dart';
export 'src/query/otzaria_query.dart';
export 'src/semantic/semantic_models.dart';
export 'src/semantic/semantic_failure.dart';
export 'src/semantic/semantic_catalog.dart';
export 'src/semantic/semantic_release_locator.dart';
export 'src/semantic/semantic_download.dart';
export 'src/semantic/semantic_engine_models.dart';
export 'src/semantic/semantic_lifecycle.dart';
export 'src/semantic/semantic_engine_backend.dart';
export 'src/semantic/semantic_search_response.dart';
export 'src/semantic/semantic_zip.dart';
export 'src/semantic/semantic_disk.dart';
export 'src/semantic/semantic_commands.dart';
export 'src/semantic/semantic_live.dart';
export 'src/engine/engine.dart';
export 'src/app/otzaria_library.dart';
export 'src/app/cli.dart' show runOtzariaCli;
