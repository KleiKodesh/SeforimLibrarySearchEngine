// Test support: a search run to its end, and all its rows.
import 'package:otzaria_search/otzaria_search.dart';
import 'package:otzaria_search/seforim_db.dart';

/// The complete list of [options] and its rows, read [window] at a time.
Future<(ResultList, List<SearchHit>)> searchRows(SeforimLibrary lib, SearchOptions options,
    {Grouping? grouping,
    int maxRows = 0,
    SnippetMatchMode matchMode = SnippetMatchMode.bestWindow,
    int window = 200}) async {
  final list = await lib.search(options, grouping: grouping, maxRows: maxRows, matchMode: matchMode).last;
  return (list, [for (var at = 0; at < list.length; at += window) ...await lib.rows(list, at, window)]);
}
