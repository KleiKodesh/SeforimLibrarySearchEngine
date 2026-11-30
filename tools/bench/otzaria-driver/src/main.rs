//! Headless driver for Otzaria's search engine (crate `search_engine`, commit 5babbce = 7.0.1 + 38), for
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
    SearchPageResult, SearchScope, TextStorage, WordMatchMode,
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
    "usage:\n  otzaria-driver build <seforim.db> <index dir>\n  otzaria-driver search <seforim.db> <index dir> --mode exact|advanced|fuzzy [--distance N] [--options k1,k2] [--exclude \"words\"] [--match all|any|most|atleast] [--match-count N] [--limit N] [--repeat N] [--clear-cache] [--scope word|paragraph|section] [--any-order] [--nikud] [--books id,id] <query...>".into()
}

fn run(args: &[String]) -> Res<()> {
    match args.first().map(String::as_str) {
        Some("build") if args.len() == 3 => build(&args[1], &args[2]),
        Some("search") if args.len() >= 3 => search(&args[1], &args[2], &args[3..]),
        Some("fuzzyterms") if args.len() == 5 => fuzzyterms(&args[1], &args[2], &args[3], &args[4]),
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
    let mut repeat: u32 = 1;
    let mut scope_s = String::from("word");
    let mut any_order: Option<bool> = None;
    let mut match_nikud = false;
    let mut clear_cache = false;
    let mut books: Vec<i64> = Vec::new();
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
            query.clone(), facets.clone(), limit, 0, ResultsOrder::Catalogue, match_nikud, false, None, None,
        ),
        "fuzzy" => engine.search_and_count_fuzzy(
            query.clone(), facets.clone(), limit, 0,
            if distance_set { distance as u8 } else { 1 },
            ResultsOrder::Catalogue, match_nikud, false, None, None,
        ),
        "advanced" => engine.search_and_count_advanced(
            query.clone(),
            exclude.clone(),
            facets.clone(),
            limit,
            0,
            distance,
            distance,
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            expand(&query),
            expand(&exclude),
            ResultsOrder::Catalogue,
            match_nikud,
            false,
            scope(),
            SearchScope::WordDistance,
            None,
            match match_mode_s.as_deref() {
                Some("all") => Some(WordMatchMode::All),
                Some("any") => Some(WordMatchMode::AnyWord),
                Some("most") => Some(WordMatchMode::MostWords),
                Some("atleast") => Some(WordMatchMode::AtLeast),
                _ => None,
            },
            match_count,
            any_order,
            None, // cancel_request_id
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


// THROWAWAY PROBE (fuzzy-probe branch): Otzaria's fuzzy expansion and stage costs.
mod qt {
use std::sync::Arc;
use tantivy_fst::Automaton;
#[inline]
fn is_quote(byte: u8) -> bool {
    byte == b'\'' || byte == b'"'
}

/// Accepts a term when `A` accepts it, or accepts it with its quotes removed.
#[derive(Debug)]
pub struct QuoteTransparent<A> {
    inner: Arc<A>,
}

impl<A> QuoteTransparent<A> {
    pub fn new(inner: A) -> Self {
        Self {
            inner: Arc::new(inner),
        }
    }

    #[allow(dead_code)] pub fn from_arc(inner: Arc<A>) -> Self {
        Self { inner }
    }
}

impl<A> Clone for QuoteTransparent<A> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

/// The literal run and the quote-free run of the inner automaton; one run until the
/// first quote byte, which is the common case.
#[derive(Clone, Debug)]
pub enum QuoteState<S> {
    /// No quote yet; `letters`: a byte was consumed.
    Same { state: S, letters: bool },
    Split {
        literal: Option<S>,
        bare: Option<S>,
        /// The quote-free run consumed a letter: an all-quote term has no spelling.
        bare_letters: bool,
    },
}

impl<A: Automaton> Automaton for QuoteTransparent<A>
where
    A::State: Clone,
{
    type State = QuoteState<A::State>;

    fn start(&self) -> Self::State {
        QuoteState::Same {
            state: self.inner.start(),
            letters: false,
        }
    }

    fn is_match(&self, state: &Self::State) -> bool {
        match state {
            QuoteState::Same { state, .. } => self.inner.is_match(state),
            QuoteState::Split {
                literal,
                bare,
                bare_letters,
            } => {
                literal.as_ref().is_some_and(|s| self.inner.is_match(s))
                    || (*bare_letters && bare.as_ref().is_some_and(|s| self.inner.is_match(s)))
            }
        }
    }

    fn can_match(&self, state: &Self::State) -> bool {
        match state {
            QuoteState::Same { state, .. } => self.inner.can_match(state),
            QuoteState::Split { literal, bare, .. } => {
                literal.as_ref().is_some_and(|s| self.inner.can_match(s))
                    || bare.as_ref().is_some_and(|s| self.inner.can_match(s))
            }
        }
    }

    fn accept(&self, state: &Self::State, byte: u8) -> Self::State {
        let alive = |s: A::State| self.inner.can_match(&s).then_some(s);
        match state {
            QuoteState::Same { state, .. } if !is_quote(byte) => QuoteState::Same {
                state: self.inner.accept(state, byte),
                letters: true,
            },
            QuoteState::Same { state, letters } => QuoteState::Split {
                literal: alive(self.inner.accept(state, byte)),
                bare: alive(state.clone()),
                bare_letters: *letters,
            },
            QuoteState::Split {
                literal,
                bare,
                bare_letters,
            } => QuoteState::Split {
                literal: literal
                    .as_ref()
                    .and_then(|s| alive(self.inner.accept(s, byte))),
                bare: if is_quote(byte) {
                    bare.clone()
                } else {
                    bare.as_ref()
                        .and_then(|s| alive(self.inner.accept(s, byte)))
                },
                bare_letters: *bare_letters || !is_quote(byte),
            },
        }
    }
}

}

fn fuzzyterms(index_dir: &str, word: &str, dist: &str, out: &str) -> Res<()> {
    use tantivy::collector::Count;
    use tantivy::query::{FuzzyTermQuery, Query};
    use tantivy::schema::Term;
    use tantivy::DocSet;
    let dist: u8 = dist.parse().map_err(e("dist"))?;
    let threads = (std::thread::available_parallelism().map_or(1, |n| n.get()) / 2).clamp(1, 8);
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
    for multi in [false, false, true, true] {
        let mut index = tantivy::Index::open_in_dir(index_dir).map_err(e("open"))?;
        if multi && threads > 1 { index.set_multithread_executor(threads).map_err(e("exec"))?; }
        let reader = index.reader().map_err(e("reader"))?;
        let searcher = reader.searcher();
        let field = index.schema().get_field("text").map_err(e("field"))?;
        let segs = searcher.segment_readers();
        let t = Instant::now();
        let fq = FuzzyTermQuery::new(Term::from_field_text(field, word), dist, true);
        let qa = qt::QuoteTransparent::new(fq.automaton().map_err(e("dfa"))?);
        let t_dfa = ms(t);
        let mut terms: std::collections::BTreeMap<String, u64> = Default::default();
        let mut per_seg = Vec::new();
        let t = Instant::now();
        for seg in segs {
            let ts = Instant::now();
            let inv = seg.inverted_index(field).map_err(e("inv"))?;
            let mut st = inv.terms().search(qa.clone()).into_stream().map_err(e("stream"))?;
            let mut n = 0u64;
            while st.advance() {
                n += 1;
                *terms.entry(String::from_utf8_lossy(st.key()).into_owned()).or_default() += st.value().doc_freq as u64;
            }
            per_seg.push(format!("{{\"docs\":{},\"terms\":{},\"walk_ms\":{:.2}}}", seg.max_doc(), n, ms(ts)));
        }
        let t_walk = ms(t);
        let t = Instant::now();
        let aq = tantivy::query::BooleanQuery::new(vec![(tantivy::query::Occur::Must, Box::new(AQ(field, std::sync::Arc::new(qa.clone()))) as Box<dyn Query>)]);
        let count = searcher.search(&aq, &Count).map_err(e("count"))?;
        let t_count = ms(t);
        let t = Instant::now();
        let w = aq.weight(tantivy::query::EnableScoring::disabled_from_searcher(&searcher)).map_err(e("w"))?;
        let mut scorer_ms = 0.0; let mut drained = 0u64;
        for seg in segs {
            let ts = Instant::now();
            let mut sc = w.scorer(seg, 1.0).map_err(e("sc"))?;
            scorer_ms += ms(ts);
            let mut d = sc.doc();
            while d != tantivy::TERMINATED { drained += 1; d = sc.advance(); }
        }
        let t_union = ms(t);
        eprintln!("PROBE {{\"multithread\":{},\"threads\":{},\"segments\":{},\"distinct_terms\":{},\"dfa_ms\":{:.2},\"walk_all_segments_ms\":{:.2},\"count\":{},\"count_ms\":{:.2},\"union_single_thread_ms\":{:.2},\"union_scorer_build_ms\":{:.2},\"union_docs\":{},\"per_segment\":[{}]}}",
            multi, threads, segs.len(), terms.len(), t_dfa, t_walk, count, t_count, t_union, scorer_ms, drained, per_seg.join(","));
        if !multi {
            let mut ids = String::new();
            for seg in segs {
                let col = seg.fast_fields().u64("id").map_err(e("idcol"))?;
                let alive = seg.alive_bitset();
                let mut sc = w.scorer(seg, 1.0).map_err(e("sc"))?;
                let mut d = sc.doc();
                while d != tantivy::TERMINATED {
                    if alive.map_or(true, |a| a.is_alive(d)) {
                        if let Some(v) = col.first(d) { ids.push_str(&v.to_string()); ids.push(char::from(10)); }
                    }
                    d = sc.advance();
                }
            }
            std::fs::write(format!("{out}.ids"), ids).map_err(e("ids"))?;
        }
        let js = serde_json::to_string(&terms).map_err(e("json"))?;
        std::fs::write(out, js).map_err(e("write"))?;
    }
    Ok(())
}

#[derive(Clone)]
struct AQ(tantivy::schema::Field, std::sync::Arc<qt::QuoteTransparent<tantivy::query::DfaWrapper>>);
impl std::fmt::Debug for AQ { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("AQ") } }
impl tantivy::query::Query for AQ {
    fn weight(&self, _: tantivy::query::EnableScoring<'_>) -> tantivy::Result<Box<dyn tantivy::query::Weight>> {
        Ok(Box::new(tantivy::query::AutomatonWeight::<qt::QuoteTransparent<tantivy::query::DfaWrapper>>::new(self.0, std::sync::Arc::clone(&self.1))))
    }
}
