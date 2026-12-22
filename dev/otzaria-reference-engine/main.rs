//! Headless driver for Otzaria's search engine (crate `search_engine`, commit e5b040a = 7.6.2), for
//! benchmarking it against SeforimdbSerachEngine on the same seforim.db.
//! See README.md for the commands and every port/assumption.

use std::collections::HashMap;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use rusqlite::Connection;
use search_engine::api::library_indexing::{
    IndexingCancellationToken, LibraryBookInput, LibraryBookSource, LibraryBookStatus,
};
use search_engine::api::search_engine::{
    configure_line_source, split_query_words, BookOrderEntry, ResultsOrder, SearchEngine,
    SearchPageResult, SearchScope, TextStorage, UserRegexCancellationToken, WordMatchMode,
};

type Res<T> = Result<T, String>;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The engine panics on some open failures (SearchEngine::new): report those as errors.
    let outcome = std::panic::catch_unwind(|| run(&args));
    match outcome {
        Ok(Ok(())) => ExitCode::SUCCESS,
        Ok(Err(e)) => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
        Err(p) => {
            let msg = p
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "panic".into());
            eprintln!("error: panic: {msg}");
            ExitCode::from(2)
        }
    }
}

fn usage() -> String {
    "usage:\n  otzaria-reference-engine build <seforim.db> <index dir>\n  otzaria-reference-engine search <seforim.db> <index dir> --mode exact|advanced|fuzzy [--distance N] [--options k1,k2] [--exclude \"words\"] [--match all|any|most|atleast] [--match-count N] [--limit N] [--offset N] [--repeat N] [--clear-cache] [--scope word|paragraph|section] [--any-order] [--nikud] [--books id,id] [--order catalogue|relevance|generation] [--generations file.json] [--counts file.json] <query...>\n  (--mode regex: a /.../ user regex; counts only, no result page)".into()
}

fn run(args: &[String]) -> Res<()> {
    match args.first().map(String::as_str) {
        Some("build") if args.len() == 3 => build(&args[1], &args[2]),
        Some("search") if args.len() >= 3 => search(&args[1], &args[2], &args[3..]),
        _ => Err(usage()),
    }
}

fn e<E: std::fmt::Display>(ctx: &str) -> impl FnOnce(E) -> String + '_ {
    move |err| format!("{ctx}: {err}")
}

// ── Catalogue ────────────────────────────────────────────────────────────────

struct Cat {
    id: i64,
    parent: Option<i64>,
    title: String,
}

struct BookRow {
    id: i64,
    category: Option<i64>,
    title: String,
    is_base: bool,
}

fn has_column(db: &Connection, table: &str, col: &str) -> Res<bool> {
    let mut st = db
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(e("pragma"))?;
    let names = st
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(e("pragma"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(e("pragma"))?;
    Ok(names.iter().any(|n| n == col))
}

/// Categories in load order: `ORDER BY level, (orderIndex<0), orderIndex`
/// (SeforimDbSqlStrings.CatalogIndexCategories).
fn load_categories(db: &Connection) -> Res<Vec<Cat>> {
    let sql = if has_column(db, "category", "orderIndex")? {
        "SELECT id, parentId, title FROM category ORDER BY level, CASE WHEN orderIndex < 0 THEN 1 ELSE 0 END, orderIndex"
    } else {
        "SELECT id, parentId, title FROM category ORDER BY level"
    };
    let mut st = db.prepare(sql).map_err(e("categories"))?;
    let rows = st
        .query_map([], |r| {
            Ok(Cat {
                id: r.get(0)?,
                parent: r.get(1)?,
                title: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            })
        })
        .map_err(e("categories"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(e("categories"))?;
    Ok(rows)
}

/// Books in load order: `ORDER BY orderIndex, id` (C# orders by orderIndex only, Dart adds id).
fn load_books(db: &Connection) -> Res<Vec<BookRow>> {
    let base = if has_column(db, "book", "isBaseBook")? { "isBaseBook" } else { "0" };
    let sql = format!(
        "SELECT id, categoryId, title, {base} FROM book ORDER BY orderIndex, id"
    );
    let mut st = db.prepare(&sql).map_err(e("books"))?;
    let rows = st
        .query_map([], |r| {
            Ok(BookRow {
                id: r.get(0)?,
                category: r.get(1)?,
                title: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                is_base: r.get::<_, Option<i64>>(3)?.unwrap_or(0) != 0,
            })
        })
        .map_err(e("books"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(e("books"))?;
    Ok(rows)
}

/// SeforimDbBookTreeOrder.IsBaseText: the isBaseBook flag only (issue #6).
fn is_base_text(b: &BookRow, _folder_title: &str) -> bool {
    b.is_base
}

/// Port of SeforimDbBookTreeOrder.Compute: per folder (1) own base texts, (2) subfolders
/// recursively, (3) remaining own books; negative ids last per level (stable); books whose
/// category is missing go last. Returns book ids in catalogue order.
fn tree_order(cats: &[Cat], books: &[BookRow]) -> Vec<i64> {
    let titles: HashMap<i64, &str> = cats.iter().map(|c| (c.id, c.title.as_str())).collect();
    let mut children: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut roots = Vec::new();
    for c in cats {
        match c.parent {
            Some(p) if titles.contains_key(&p) => children.entry(p).or_default().push(c.id),
            _ => roots.push(c.id),
        }
    }
    let mut own: HashMap<i64, Vec<&BookRow>> = HashMap::new();
    let mut orphans = Vec::new();
    for b in books {
        match b.category {
            Some(c) if titles.contains_key(&c) => own.entry(c).or_default().push(b),
            _ => orphans.push(b.id),
        }
    }
    for l in children.values_mut() {
        l.sort_by_key(|id| (*id < 0) as u8);
    }
    for l in own.values_mut() {
        l.sort_by_key(|b| (b.id < 0) as u8);
    }
    roots.sort_by_key(|id| (*id < 0) as u8);

    let mut order = Vec::with_capacity(books.len());
    let mut seen = std::collections::HashSet::new();
    fn walk(
        c: i64,
        titles: &HashMap<i64, &str>,
        children: &HashMap<i64, Vec<i64>>,
        own: &HashMap<i64, Vec<&BookRow>>,
        order: &mut Vec<i64>,
        seen: &mut std::collections::HashSet<i64>,
    ) {
        let folder = titles[&c];
        if let Some(bs) = own.get(&c) {
            for b in bs {
                if is_base_text(b, folder) && seen.insert(b.id) {
                    order.push(b.id);
                }
            }
        }
        if let Some(cs) = children.get(&c) {
            for &ch in cs {
                walk(ch, titles, children, own, order, seen);
            }
        }
        if let Some(bs) = own.get(&c) {
            for b in bs {
                if seen.insert(b.id) {
                    order.push(b.id);
                }
            }
        }
    }
    for r in roots {
        walk(r, &titles, &children, &own, &mut order, &mut seen);
    }
    for o in orphans {
        if seen.insert(o) {
            order.push(o);
        }
    }
    order
}

/// Category.path of the app (lib/library/models/library.dart:33): "/A/B/C" from the root,
/// stopping at a category titled 'ספריית אוצריא'; then BookFacet._normalizeCategoryPath.
fn category_path(cat: i64, by_id: &HashMap<i64, &Cat>) -> String {
    let mut parts = Vec::new();
    let mut cur = by_id.get(&cat).copied();
    let mut guard = 0;
    while let Some(c) = cur {
        if c.title == "ספריית אוצריא" || guard > 64 {
            break;
        }
        parts.push(c.title.trim().to_string());
        cur = c.parent.and_then(|p| by_id.get(&p).copied());
        guard += 1;
    }
    parts.reverse();
    let parts: Vec<String> = parts
        .iter()
        .flat_map(|p| p.split('/').map(str::to_string).collect::<Vec<_>>())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("/{}", parts.join("/"))
    }
}

// ── build ────────────────────────────────────────────────────────────────────

fn stage(name: &str, t: Instant) {
    println!("  stage: {name}: {:.3}s", t.elapsed().as_secs_f64());
}

fn build(db_path: &str, index_dir: &str) -> Res<()> {
    let total = Instant::now();
    configure_line_source(db_path.to_string()).map_err(e("configure_line_source"))?;

    let t = Instant::now();
    let db = Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(e("open db"))?;
    let cats = load_categories(&db)?;
    let books = load_books(&db)?;
    let order = tree_order(&cats, &books);
    let by_id: HashMap<i64, &Cat> = cats.iter().map(|c| (c.id, c)).collect();
    let book_by_id: HashMap<i64, &BookRow> = books.iter().map(|b| (b.id, b)).collect();
    stage("catalogue", t);

    std::fs::create_dir_all(index_dir).map_err(e("create index dir"))?;
    let t = Instant::now();
    let mut engine = SearchEngine::new(index_dir);
    engine.open_index_writer().map_err(e("open_index_writer"))?;
    stage("open", t);

    // Mirrors IndexingRepository._libraryBookInput (indexing_repository.dart:1099-1115).
    let inputs: Vec<LibraryBookInput> = order
        .iter()
        .map(|id| {
            let b = book_by_id[id];
            let cat_path = b.category.map(|c| category_path(c, &by_id)).unwrap_or_default();
            let key = format!("id:{}", b.id);
            LibraryBookInput {
                source: LibraryBookSource::Library,
                attached_slug: None,
                book_id: b.id,
                db_title: Some(b.title.clone()),
                title: b.title.clone(),
                topics: if cat_path.is_empty() { format!("/{key}") } else { format!("{cat_path}/{key}") },
                file_path: key,
                extra_facets: None,
                source_hash: None,
                text_storage: TextStorage::LibraryDb,
            }
        })
        .collect();

    let m = inputs.len();
    let cancel = IndexingCancellationToken::new();
    let t = Instant::now();
    let (mut done, mut docs, mut indexed, mut missing, mut failed) = (0usize, 0u64, 0usize, 0usize, 0usize);
    for chunk in inputs.chunks(200) {
        let res = engine
            .add_library_books(chunk.to_vec(), &cancel)
            .map_err(e("add_library_books"))?;
        for r in &res {
            match r.status {
                LibraryBookStatus::Indexed => {
                    indexed += 1;
                    docs += r.docs as u64;
                }
                LibraryBookStatus::Missing => missing += 1,
                _ => {
                    failed += 1;
                    eprintln!(
                        "book {} {:?}: {}",
                        r.book_id,
                        r.status,
                        r.error.clone().unwrap_or_default()
                    );
                }
            }
        }
        done += chunk.len();
        println!("indexed books {done} / {m} ({:.1} s)", t.elapsed().as_secs_f64());
    }
    stage("add books", t);

    let t = Instant::now();
    engine.commit().map_err(e("commit"))?;
    stage("commit", t);

    let t = Instant::now();
    engine.optimize().map_err(e("optimize"))?;
    stage("optimize", t);

    let t = Instant::now();
    let entries: Vec<BookOrderEntry> = order
        .iter()
        .enumerate()
        .map(|(i, id)| BookOrderEntry {
            file_path: format!("id:{id}"),
            catalogue_order: i as u32,
            generation_order: 0,
        })
        .collect();
    engine.set_book_order(entries).map_err(e("set_book_order"))?;
    stage("book order", t);

    println!(
        "build: {docs} lines, {indexed} books indexed ({missing} missing, {failed} failed) of {m} in {:.3}s",
        total.elapsed().as_secs_f64()
    );
    print_index_size(Path::new(index_dir))?;
    if failed > 0 {
        return Err(format!("{failed} books failed"));
    }
    Ok(())
}

fn print_index_size(dir: &Path) -> Res<()> {
    let mut files = Vec::new();
    fn walk(p: &Path, out: &mut Vec<(String, u64)>) -> std::io::Result<()> {
        for ent in std::fs::read_dir(p)? {
            let ent = ent?;
            let md = ent.metadata()?;
            if md.is_dir() {
                walk(&ent.path(), out)?;
            } else {
                let ext = ent
                    .path()
                    .extension()
                    .map(|x| x.to_string_lossy().to_string())
                    .unwrap_or_default();
                out.push((ext, md.len()));
            }
        }
        Ok(())
    }
    walk(dir, &mut files).map_err(e("index size"))?;
    let mb = |b: u64| b as f64 / (1024.0 * 1024.0);
    let total: u64 = files.iter().map(|f| f.1).sum();
    println!("index size: {:.1} MB in {} files", mb(total), files.len());
    let mut by_ext: std::collections::BTreeMap<String, u64> = Default::default();
    for (x, n) in files {
        *by_ext.entry(x).or_default() += n;
    }
    let mut v: Vec<_> = by_ext.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1));
    for (x, n) in v {
        println!("  .{x} {:.1} MB", mb(n));
    }
    Ok(())
}

// ── search ───────────────────────────────────────────────────────────────────

fn search(db_path: &str, index_dir: &str, rest: &[String]) -> Res<()> {
    let mut mode = None;
    let mut distance: u32 = 0;
    let mut distance_set = false;
    let mut options: Vec<String> = Vec::new();
    let mut exclude = String::new();
    let mut match_mode_s: Option<String> = None;
    let mut match_count = None;
    let mut limit: u32 = 2000;
    let mut offset: u32 = 0;
    let mut repeat: u32 = 1;
    let mut scope_s = String::from("word");
    let mut any_order: Option<bool> = None;
    let mut match_nikud = false;
    let mut clear_cache = false;
    let mut books: Vec<i64> = Vec::new();
    let mut order_s = String::from("catalogue");
    let mut generations: Option<String> = None;
    let mut counts_out: Option<String> = None;
    let mut words = Vec::new();
    let mut i = 0;
    let val = |i: usize| rest.get(i + 1).cloned().ok_or_else(|| format!("missing value for {}", rest[i]));
    while i < rest.len() {
        match rest[i].as_str() {
            "--mode" => { mode = Some(val(i)?); i += 2; }
            "--distance" => { distance = val(i)?.parse().map_err(e("--distance"))?; distance_set = true; i += 2; }
            "--options" => {
                options = val(i)?.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                i += 2;
            }
            "--exclude" => { exclude = val(i)?; i += 2; }
            "--match" => {
                match_mode_s = Some(val(i)?);
                let _: Option<WordMatchMode> = Some(match val(i)?.as_str() {
                    "all" => WordMatchMode::All,
                    "any" => WordMatchMode::AnyWord,
                    "most" => WordMatchMode::MostWords,
                    "atleast" => WordMatchMode::AtLeast,
                    o => return Err(format!("bad --match {o}")),
                });
                i += 2;
            }
            "--match-count" => { match_count = Some(val(i)?.parse::<u32>().map_err(e("--match-count"))?); i += 2; }
            "--repeat" => { repeat = val(i)?.parse().map_err(e("--repeat"))?; i += 2; }
            "--limit" => { limit = val(i)?.parse().map_err(e("--limit"))?; i += 2; }
            "--offset" => { offset = val(i)?.parse().map_err(e("--offset"))?; i += 2; }
            "--scope" => {
                scope_s = val(i)?;
                if !matches!(scope_s.as_str(), "word" | "paragraph" | "section") {
                    return Err(format!("bad --scope {scope_s}"));
                }
                i += 2;
            }
            "--any-order" => { any_order = Some(true); i += 1; }
            "--nikud" => { match_nikud = true; i += 1; }
            "--clear-cache" => { clear_cache = true; i += 1; }
            "--books" => {
                books = val(i)?.split(',').filter(|s| !s.trim().is_empty())
                    .map(|s| s.trim().parse::<i64>().map_err(e("--books"))).collect::<Res<Vec<_>>>()?;
                i += 2;
            }
            "--order" => {
                order_s = val(i)?;
                if !matches!(order_s.as_str(), "catalogue" | "catalog" | "relevance" | "generation") {
                    return Err(format!("bad --order {order_s}"));
                }
                i += 2;
            }
            "--generations" => { generations = Some(val(i)?); i += 2; }
            "--counts" => { counts_out = Some(val(i)?); i += 2; }
            _ => { words.push(rest[i].clone()); i += 1; }
        }
    }
    let query = words.join(" ");
    if query.trim().is_empty() {
        return Err(usage());
    }
    let mode = mode.ok_or_else(usage)?;

    configure_line_source(db_path.to_string()).map_err(e("configure_line_source"))?;
    let t = Instant::now();
    let mut engine = SearchEngine::new(index_dir);
    eprintln!("open: {} ms", t.elapsed().as_millis());
    let scope = || match scope_s.as_str() {
        "paragraph" => SearchScope::SameParagraph,
        "section" => SearchScope::SameSection,
        _ => SearchScope::WordDistance,
    };
    // --books: the books' `topics` facets exactly as `build` wrote them (TermSetQuery on topics).
    let facets: Vec<String> = if books.is_empty() {
        Vec::new()
    } else {
        let db = Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(e("open db"))?;
        let cats = load_categories(&db)?;
        let rows = load_books(&db)?;
        let by_id: HashMap<i64, &Cat> = cats.iter().map(|c| (c.id, c)).collect();
        let mut out = Vec::new();
        for id in &books {
            let b = rows.iter().find(|b| b.id == *id).ok_or_else(|| format!("--books: no book {id}"))?;
            let cat_path = b.category.map(|c| category_path(c, &by_id)).unwrap_or_default();
            let key = format!("id:{}", b.id);
            out.push(if cat_path.is_empty() { format!("/{key}") } else { format!("{cat_path}/{key}") });
        }
        out
    };

    // SearchQueryBuilder.expandGlobalOptionsToWords: the same options for every word,
    // keyed "{word}_{index}", over the engine's own split_query_words.
    let expand = |q: &str| -> HashMap<String, HashMap<String, bool>> {
        if options.is_empty() {
            return HashMap::new();
        }
        let global: HashMap<String, bool> = options.iter().map(|k| (k.clone(), true)).collect();
        split_query_words(q.to_string())
            .into_iter()
            .enumerate()
            .map(|(i, w)| (format!("{w}_{i}"), global.clone()))
            .collect()
    };

    let order = || match order_s.as_str() {
        "relevance" => ResultsOrder::Relevance,
        "generation" => ResultsOrder::Generation,
        _ => ResultsOrder::Catalogue,
    };
    // --generations: {"bookId": generation} (the app's chronologicalOrderForBook); the book order
    // is set again with the catalogue order of `build` and these generations (absent = last).
    if let Some(path) = &generations {
        let text = std::fs::read_to_string(path).map_err(e("--generations"))?;
        let gens: HashMap<String, u32> = serde_json::from_str(&text).map_err(e("--generations"))?;
        let db = Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(e("open db"))?;
        let order_ids = tree_order(&load_categories(&db)?, &load_books(&db)?);
        let entries: Vec<BookOrderEntry> = order_ids
            .iter()
            .enumerate()
            .map(|(i, id)| BookOrderEntry {
                file_path: format!("id:{id}"),
                catalogue_order: i as u32,
                generation_order: gens.get(&id.to_string()).copied().unwrap_or(u32::MAX),
            })
            .collect();
        engine.set_book_order(entries).map_err(e("set_book_order"))?;
    }
    let match_mode = || match match_mode_s.as_deref() {
        Some("all") => Some(WordMatchMode::All),
        Some("any") => Some(WordMatchMode::AnyWord),
        Some("most") => Some(WordMatchMode::MostWords),
        Some("atleast") => Some(WordMatchMode::AtLeast),
        _ => None,
    };

    // A user regex `/.../` (the app's UserRegexQuery): Otzaria's page comes through a Flutter
    // stream only, so the driver gives its counts (total + per book), no result page.
    if mode == "regex" {
        let cancel = UserRegexCancellationToken::new();
        let t = Instant::now();
        let c = engine
            .count_user_regex(query.clone(), facets.clone(), &cancel, None, None)
            .map_err(e("count_user_regex"))?;
        eprintln!("search: {} hits in {:.1} ms (first batch {:.1} ms)", c.count, t.elapsed().as_secs_f64() * 1000.0, 0.0);
        if let Some(path) = &counts_out {
            let b = engine
                .count_by_book_user_regex(query.clone(), facets.clone(), &cancel, None, None)
                .map_err(e("count_by_book_user_regex"))?;
            write_counts(path, c.count, c.truncated || b.truncated, &b.counts)?;
        }
        return Ok(());
    }

    let mut last: Option<SearchPageResult> = None;
    for _run in 0..repeat.max(1) {
    if clear_cache {
        // Drops the page / highlight caches (a missing path: no dictionary, as before), so a
        // repeated query is searched again instead of served from the page cache.
        engine.set_magic_dictionary_path(String::from("<none>"));
    }
    let t = Instant::now();
    let page: SearchPageResult = match mode.as_str() {
        "exact" => engine.search_and_count_exact(
            query.clone(), facets.clone(), limit, offset, order(), match_nikud, false, None, None, None, None,
        ),
        "fuzzy" => engine.search_and_count_fuzzy(
            query.clone(), facets.clone(), limit, offset,
            if distance_set { distance as u8 } else { 1 },
            order(), match_nikud, false, None, None, None, None,
        ),
        "advanced" => engine.search_and_count_advanced(
            query.clone(),
            exclude.clone(),
            facets.clone(),
            limit,
            offset,
            distance,
            distance,
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            expand(&query),
            expand(&exclude),
            order(),
            match_nikud,
            false,
            scope(),
            SearchScope::WordDistance,
            None,
            match_mode(),
            match_count,
            any_order,
            None, // cancel_request_id
            None, // bold_only
            None, // line_ranges
        ),
        o => return Err(format!("bad --mode {o}")),
    }
    .map_err(e("search"))?;
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    eprintln!(
        "search: {} hits in {:.1} ms (first batch {:.1} ms)",
        page.total_count, ms, ms
    );
    if page.truncated {
        eprintln!("note: truncated=true (engine served a partial expansion)");
    }
    last = Some(page);
    }
    let page = last.unwrap();

    // --counts: the per-book counts the app's facet tree shows (count_by_book_*, the same
    // options as the search), with the search's total.
    if let Some(path) = &counts_out {
        let b = match mode.as_str() {
            "exact" => engine.count_by_book_exact_with_status(
                query.clone(), facets.clone(), match_nikud, false, None, None, None,
            ),
            "fuzzy" => engine.count_by_book_fuzzy_with_status(
                query.clone(), facets.clone(), if distance_set { distance as u8 } else { 1 },
                match_nikud, false, None, None, None,
            ),
            _ => engine.count_by_book_advanced_with_status(
                query.clone(),
                exclude.clone(),
                facets.clone(),
                distance,
                distance,
                HashMap::new(),
                HashMap::new(),
                HashMap::new(),
                HashMap::new(),
                expand(&query),
                expand(&exclude),
                match_nikud,
                false,
                scope(),
                SearchScope::WordDistance,
                match_mode(),
                match_count,
                any_order,
                None,
                None,
                None,
            ),
        }
        .map_err(e("count_by_book"))?;
        write_counts(path, page.total_count, page.truncated || b.truncated, &b.counts)?;
    }

    use std::io::Write;
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    for r in &page.results {
        let book: Option<i64> = r.file_path.strip_prefix("id:").and_then(|s| s.parse().ok());
        let line = serde_json::json!({
            "book": book,
            "segment": r.segment,
            "title": r.title,
            "reference": r.reference,
            "text": r.text,
        });
        writeln!(out, "{line}").map_err(e("stdout"))?;
    }
    Ok(())
}

/// `{"total": N, "truncated": bool, "by_book": {"<book id>": n}}`; a facet key that is not
/// `id:<n>` is kept as given.
fn write_counts(path: &str, total: u32, truncated: bool, counts: &HashMap<String, u32>) -> Res<()> {
    let by_book: serde_json::Map<String, serde_json::Value> = counts
        .iter()
        .map(|(k, v)| (k.strip_prefix("id:").unwrap_or(k).to_string(), serde_json::json!(v)))
        .collect();
    let j = serde_json::json!({ "total": total, "truncated": truncated, "by_book": by_book });
    std::fs::write(path, j.to_string()).map_err(e("--counts"))
}
