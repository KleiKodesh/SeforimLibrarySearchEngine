/// The host side of the engine over Otzaria / Zayit `seforim.db`: the
/// ready-made [SeforimLibrary], the index build / per-book update with
/// progress ([SeforimIndexBuilder]), the snippet-text cache, grouping,
/// footnote ids and user-document helpers.
///
/// No sqlite library here: every database read goes through
/// [SeforimDataSource], which the host implements over ITS OWN database layer,
/// or gets as [SeforimSqlDb] (seforim.db's queries) over its own SQL
/// connection ([SeforimSqlConnection]); package:otzaria_search/seforim_db_sqlite.dart has the
/// ready-made package:sqlite3 one. Separate from
/// `otzaria_search.dart`: the engine itself knows no database.
library;

export 'data_source.dart';
export 'seforim_sql_db.dart';
export 'lexical_dictionary.dart' show LexicalDictionary, isBlacklisted, indexToken;
export 'note_ids.dart';
export 'snippet_texts.dart';
export 'book_updates.dart';
export 'index_builder.dart';
export 'library.dart';
export 'grouping.dart';
export 'user_documents.dart';
export 'user_index.dart';
