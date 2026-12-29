//! Spotlight (`mdfind`) file search backend for macOS, matching the Windows Everything client API.

use std::cmp::Ordering;
use std::fs;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub type Reply = Result<Vec<Hit>, &'static str>;
pub const UNAVAILABLE: &str = "Spotlight 搜索暂不可用，请按回车重试";
pub const UNRESPONSIVE: &str = "Spotlight 未响应，请按回车重试";
pub const ENGINE_NAME: &str = "Spotlight";
pub const HAS_DOWNLOAD_BUTTON: bool = false;

const TICKS_PER_SEC: u64 = 10_000_000;
const EPOCH_DIFF: u64 = 11_644_473_600;
const MAX_UNIX_SECS: u64 = 253_402_300_799; // 9999-12-31 23:59:59 UTC

/// Formats Windows FILETIME-compatible 100ns UTC ticks since 1601-01-01 as local `YYYY-MM-DD HH:MM`.
pub fn format_time(ticks: u64) -> Option<String> {
    let secs_total = ticks / TICKS_PER_SEC;
    if secs_total < EPOCH_DIFF {
        return None;
    }
    let unix = secs_total - EPOCH_DIFF;
    if unix > MAX_UNIX_SECS {
        return None;
    }
    let time = libc::time_t::try_from(unix).ok()?;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ptr = unsafe { libc::localtime_r(&time, &mut tm) };
    if ptr.is_null() {
        return None;
    }
    let year = tm.tm_year + 1900;
    if !(0..=9999).contains(&year) {
        return None;
    }
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        year,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    ))
}

fn system_time_to_ticks(time: SystemTime) -> Option<u64> {
    let dur = time.duration_since(UNIX_EPOCH).ok()?;
    let secs = dur.as_secs().checked_add(EPOCH_DIFF)?;
    let subsec_ticks = u64::from(dur.subsec_nanos() / 100);
    secs.checked_mul(TICKS_PER_SEC)?.checked_add(subsec_ticks)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Sort {
    #[default]
    Relevance,
    Name,
    Size,
    Created,
    Modified,
}

impl Sort {
    fn compare(self, a: &Hit, b: &Hit, descending: bool) -> Ordering {
        let compare_opt = |x: Option<u64>, y: Option<u64>| match (x, y) {
            (Some(x), Some(y)) if descending => y.cmp(&x),
            (Some(x), Some(y)) => x.cmp(&y),
            // Unavailable data (typically folder size) always comes last.
            _ => y.is_some().cmp(&x.is_some()),
        };
        let primary = match self {
            Self::Name => {
                let ord = natural_cmp(&a.name, &b.name);
                if descending { ord.reverse() } else { ord }
            }
            Self::Size => compare_opt(a.size, b.size),
            Self::Created => compare_opt(a.created, b.created),
            Self::Modified => compare_opt(a.modified, b.modified),
            Self::Relevance => Ordering::Equal,
        };
        if primary != Ordering::Equal || self == Self::Relevance || self == Self::Name {
            primary
        } else {
            natural_cmp(&a.name, &b.name)
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Hit {
    pub name: String,
    pub path: String,
    pub is_folder: bool,
    pub size: Option<u64>,
    // Windows FILETIME-compatible 100ns UTC ticks since 1601-01-01.
    pub created: Option<u64>,
    pub modified: Option<u64>,
}

impl Hit {
    pub fn full_path(&self) -> String {
        if self.path.is_empty() {
            self.name.clone()
        } else {
            format!(
                "{}{}{}",
                self.path.trim_end_matches(std::path::MAIN_SEPARATOR),
                std::path::MAIN_SEPARATOR,
                self.name
            )
        }
    }
}

struct Query {
    text: String,
    max: u32,
    details: bool,
    sort: Sort,
    descending: bool,
}

impl Query {
    fn enough(&self, count: usize, raw_seen: usize) -> bool {
        // A later hit can still win any explicit sort.
        if self.sort != Sort::Relevance {
            return false;
        }
        let max = self.max as usize;
        let limit = if self.details {
            max.saturating_mul(8).min(400).max(max)
        } else {
            max
        };
        count >= limit || raw_seen >= limit.saturating_mul(4).max(1600)
    }

    fn add(&self, hits: &mut Vec<Hit>, hit: Hit) {
        let same_path = |row: &Hit| row.name == hit.name && row.path == hit.path;
        if self.sort == Sort::Relevance {
            if !hits.iter().any(same_path) {
                hits.push(hit);
            }
            return;
        }
        let max = self.max as usize;
        // Keep only the best rows, in stable order. Repeated paths from a
        // direct lookup and mdfind must occupy a single slot.
        let pos = hits.partition_point(|row| {
            self.sort.compare(row, &hit, self.descending) != Ordering::Greater
        });
        if pos >= max || hits.iter().any(same_path) {
            return;
        }
        if hits.len() == max {
            hits.pop();
        }
        hits.insert(pos, hit);
    }
}

/// Dedicated background worker that runs Spotlight (`mdfind`) queries and cancels stale ones.
pub struct Client {
    tx: mpsc::Sender<(Query, mpsc::Sender<Reply>)>,
}

impl Client {
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::channel::<(Query, mpsc::Sender<Reply>)>();
        std::thread::spawn(move || {
            let mut next = None;
            while let Some(first) = next.take().or_else(|| rx.recv().ok()) {
                // Only the latest query still has a live receiver in the launcher.
                let (query, reply) = rx.try_iter().last().unwrap_or(first);
                let hits = run_query(&query, || {
                    next = rx.try_recv().ok();
                    next.is_some()
                });
                let _ = reply.send(hits);
            }
        });
        Client { tx }
    }

    /// Application and path discovery; populates basic name, path, and folder flag.
    #[allow(dead_code)]
    pub fn search(&self, query: &str, max: u32) -> mpsc::Receiver<Reply> {
        self.send(Query {
            text: query.into(),
            max,
            details: false,
            sort: Sort::Relevance,
            descending: true,
        })
    }

    /// File search view with full metadata (size, created, modified) and sorting.
    pub fn search_files(
        &self,
        query: &str,
        max: u32,
        sort: Sort,
        descending: bool,
        _mixed: bool,
    ) -> mpsc::Receiver<Reply> {
        self.send(Query {
            text: query.into(),
            max,
            details: true,
            sort,
            descending,
        })
    }

    fn send(&self, query: Query) -> mpsc::Receiver<Reply> {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send((query, tx));
        rx
    }
}

/// Ensures an `mdfind` child process is always terminated and reaped on early exit.
struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn wait(mut self) -> Option<ExitStatus> {
        self.0.take().and_then(|mut child| child.wait().ok())
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn run_query(query: &Query, mut superseded: impl FnMut() -> bool) -> Reply {
    if query.max == 0 {
        return Ok(Vec::new());
    }
    let Some(expr) = parse_query(&query.text) else {
        return Ok(Vec::new());
    };
    let plan = compile_plan(&expr);

    let max_results = query.max as usize;
    let mut hits = Vec::with_capacity(max_results.min(64));

    // Check explicit existing paths directly so exact path queries (e.g. a directory itself
    // or a freshly created/unindexed file) always appear even if `-onlyin` excludes the root.
    for candidate in &plan.direct_candidates {
        if query.enough(hits.len(), 0) {
            break;
        }
        if let Some(hit) = evaluate_path(candidate, &expr, query.details, plan.browse_only, false) {
            query.add(&mut hits, hit);
        }
    }

    let mut cmd = Command::new("/usr/bin/mdfind");
    cmd.arg("-0");
    for scope in &plan.scopes {
        cmd.arg("-onlyin").arg(scope);
    }
    cmd.arg(&plan.spotlight_query);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
            ) =>
        {
            return Err(UNAVAILABLE);
        }
        Err(_) => return Err(UNRESPONSIVE),
    };
    let mut stdout = child.stdout.take().ok_or(UNRESPONSIVE)?;
    let guard = ChildGuard(Some(child));

    let timeout = if query.details {
        Duration::from_secs(15)
    } else {
        Duration::from_secs(5)
    };
    let start = Instant::now();
    let fd = stdout.as_raw_fd();
    let mut chunk = [0u8; 8192];
    let mut pending = Vec::new();
    let mut raw_seen = 0usize;
    let mut stopped_early = false;
    let mut eof = false;

    while !eof {
        if superseded() {
            drop(stdout);
            drop(guard);
            return Err(UNRESPONSIVE);
        }
        let Some(remaining) = timeout.checked_sub(start.elapsed()) else {
            drop(stdout);
            drop(guard);
            return Err(UNRESPONSIVE);
        };
        let wait_ms = remaining.as_millis().clamp(1, 25) as libc::c_int;
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
        if rc < 0 {
            if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(UNRESPONSIVE);
        }
        if rc == 0 {
            continue;
        }
        if pfd.revents & (libc::POLLIN | libc::POLLHUP) != 0 {
            match stdout.read(&mut chunk) {
                Ok(0) => {
                    eof = true;
                }
                Ok(n) => {
                    pending.extend_from_slice(&chunk[..n]);
                    let mut consumed = 0;
                    while let Some(rel) = pending[consumed..].iter().position(|&b| b == 0) {
                        let end = consumed + rel;
                        if end > consumed {
                            raw_seen += 1;
                            if let Ok(path_str) = std::str::from_utf8(&pending[consumed..end])
                                && let Some(hit) = evaluate_path(
                                    path_str,
                                    &expr,
                                    query.details,
                                    plan.browse_only,
                                    true,
                                )
                            {
                                query.add(&mut hits, hit);
                            }
                            if query.enough(hits.len(), raw_seen) {
                                stopped_early = true;
                                break;
                            }
                        }
                        consumed = end + 1;
                    }
                    if consumed > 0 {
                        pending.drain(..consumed);
                    }
                    if stopped_early {
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(UNRESPONSIVE),
            }
        } else if pfd.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
            return Err(UNRESPONSIVE);
        }
    }

    if eof && !pending.is_empty() && !query.enough(hits.len(), raw_seen) {
        if let Ok(path_str) = std::str::from_utf8(&pending)
            && let Some(hit) = evaluate_path(path_str, &expr, query.details, plan.browse_only, true)
        {
            query.add(&mut hits, hit);
        }
    }

    drop(stdout);
    if stopped_early {
        drop(guard);
    } else if !guard.wait().is_some_and(|status| status.success())
        && (hits.is_empty() || query.sort != Sort::Relevance)
    {
        return Err(UNAVAILABLE);
    }

    hits.truncate(max_results);
    Ok(hits)
}

fn evaluate_path(
    full_path: &str,
    expr: &Expr,
    details: bool,
    browse_only: bool,
    from_spotlight: bool,
) -> Option<Hit> {
    if full_path.is_empty() {
        return None;
    }
    if browse_only && is_noisy_browse_path(full_path) {
        return None;
    }
    let path = Path::new(full_path);
    let meta = fs::metadata(path).ok()?;
    let is_app = is_app_bundle(path);
    let is_folder = meta.is_dir() && !is_app;

    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| full_path.to_owned());
    let parent = path
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    let hit = Hit {
        name,
        path: parent,
        is_folder,
        size: if details && !meta.is_dir() {
            Some(meta.len())
        } else {
            None
        },
        created: if details {
            meta.created().ok().and_then(system_time_to_ticks)
        } else {
            None
        },
        modified: if details {
            meta.modified().ok().and_then(system_time_to_ticks)
        } else {
            None
        },
    };

    let full_lower = full_path.to_lowercase();
    let name_lower = hit.name.to_lowercase();
    if !matches_expr(expr, &hit, &full_lower, &name_lower, from_spotlight) {
        return None;
    }

    Some(hit)
}

fn is_app_bundle(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
}

fn is_noisy_browse_path(path: &str) -> bool {
    const NOISY: &[&str] = &[
        "/Library/Caches/",
        "/Library/Logs/",
        "/Library/Saved Application State/",
        "/Library/Containers/",
        "/Library/Group Containers/",
        "/.Trash/",
        "/node_modules/",
        "/.git/",
        "/.cargo/",
    ];
    NOISY.iter().any(|needle| path.contains(needle))
}

// ---------------------------------------------------------------------------
// Everything-syntax query AST, parser, Spotlight compiler, and post-filter
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
enum Expr {
    And(Vec<Expr>),
    Or(Vec<Expr>),
    Not(Box<Expr>),
    FileOnly,
    FolderOnly,
    Exts(Vec<String>),
    Term(String),
}

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Pipe,
    Lt,
    Gt,
    Bang,
    Word(String),
}

fn tokenize(input: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'|' => {
                tokens.push(Token::Pipe);
                i += 1;
            }
            b'<' => {
                tokens.push(Token::Lt);
                i += 1;
            }
            b'>' => {
                tokens.push(Token::Gt);
                i += 1;
            }
            b'!' if i + 1 < bytes.len() && !bytes[i + 1].is_ascii_whitespace() => {
                tokens.push(Token::Bang);
                i += 1;
            }
            b'"' => {
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += 1;
                }
                let word = &input[start..i];
                if i < bytes.len() && bytes[i] == b'"' {
                    i += 1;
                }
                if !word.is_empty() {
                    tokens.push(Token::Word(word.to_owned()));
                }
            }
            _ => {
                let start = i;
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && !matches!(bytes[i], b'|' | b'<' | b'>' | b'"')
                {
                    i += 1;
                }
                let word = &input[start..i];
                if !word.is_empty() {
                    tokens.push(Token::Word(word.to_owned()));
                }
            }
        }
    }
    tokens
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        if self.pos < self.tokens.len() {
            let tok = std::mem::replace(&mut self.tokens[self.pos], Token::Pipe);
            self.pos += 1;
            Some(tok)
        } else {
            None
        }
    }

    fn parse_or(&mut self) -> Option<Expr> {
        let mut branches = Vec::new();
        if let Some(first) = self.parse_and() {
            branches.push(first);
        }
        while matches!(self.peek(), Some(Token::Pipe)) {
            self.next();
            if let Some(next_branch) = self.parse_and() {
                branches.push(next_branch);
            }
        }
        match branches.len() {
            0 => None,
            1 => branches.pop(),
            _ => Some(Expr::Or(branches)),
        }
    }

    fn parse_and(&mut self) -> Option<Expr> {
        let mut items = Vec::new();
        while let Some(tok) = self.peek() {
            if matches!(tok, Token::Pipe) || (self.depth > 0 && matches!(tok, Token::Gt)) {
                break;
            }
            if let Some(atom) = self.parse_atom() {
                items.push(atom);
            }
        }
        match items.len() {
            0 => None,
            1 => items.pop(),
            _ => Some(Expr::And(items)),
        }
    }

    fn parse_atom(&mut self) -> Option<Expr> {
        match self.next()? {
            Token::Bang => self.parse_atom().map(|inner| Expr::Not(Box::new(inner))),
            Token::Lt => {
                self.depth += 1;
                let inner = self.parse_or();
                if matches!(self.peek(), Some(Token::Gt)) {
                    self.next();
                }
                self.depth -= 1;
                inner
            }
            Token::Gt => Some(Expr::Term(">".to_owned())),
            Token::Word(word) => parse_word(word),
            Token::Pipe => None,
        }
    }
}

fn parse_word(word: String) -> Option<Expr> {
    if word.eq_ignore_ascii_case("file:") {
        return Some(Expr::FileOnly);
    }
    if word.eq_ignore_ascii_case("folder:") {
        return Some(Expr::FolderOnly);
    }
    if word.len() >= 4 && word.as_bytes()[..4].eq_ignore_ascii_case(b"ext:") {
        let exts: Vec<String> = word[4..]
            .split(';')
            .map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase())
            .filter(|e| !e.is_empty())
            .collect();
        return (!exts.is_empty()).then_some(Expr::Exts(exts));
    }
    Some(Expr::Term(word))
}

fn parse_query(input: &str) -> Option<Expr> {
    let tokens = tokenize(input);
    if tokens.is_empty() {
        return None;
    }
    let mut parser = Parser {
        tokens,
        pos: 0,
        depth: 0,
    };
    parser.parse_or()
}

#[derive(Debug)]
struct SearchPlan {
    spotlight_query: String,
    scopes: Vec<PathBuf>,
    direct_candidates: Vec<String>,
    browse_only: bool,
}

fn compile_plan(expr: &Expr) -> SearchPlan {
    let mut direct_candidates = Vec::new();
    collect_direct_candidates(expr, &mut direct_candidates);

    let mut scopes = extract_scopes(expr);
    let has_term = has_positive_term(expr);
    let app_only = is_app_only(expr);
    let browse_only = !has_term && !app_only;

    if scopes.is_empty() && !has_term {
        if app_only {
            for candidate in ["/Applications", "/System/Applications"] {
                let p = PathBuf::from(candidate);
                if p.is_dir() {
                    scopes.push(p);
                }
            }
            if let Some(home) = home_dir() {
                scopes.push(home);
            }
        } else if let Some(home) = home_dir() {
            scopes.push(home);
        }
    }
    dedup_scopes(&mut scopes);

    let spotlight_query =
        to_spotlight(expr, true).unwrap_or_else(|| "kMDItemFSName != ''".to_owned());

    SearchPlan {
        spotlight_query,
        scopes,
        direct_candidates,
        browse_only,
    }
}

fn home_dir() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    home.is_dir().then_some(home)
}

fn has_positive_term(expr: &Expr) -> bool {
    match expr {
        Expr::Term(_) => true,
        Expr::And(xs) | Expr::Or(xs) => xs.iter().any(has_positive_term),
        Expr::Not(_) | Expr::FileOnly | Expr::FolderOnly | Expr::Exts(_) => false,
    }
}

fn is_app_only(expr: &Expr) -> bool {
    match expr {
        Expr::Exts(exts) => exts.len() == 1 && exts[0] == "app",
        Expr::And(xs) => {
            !xs.iter().any(|x| matches!(x, Expr::FolderOnly)) && xs.iter().any(is_app_only)
        }
        _ => false,
    }
}

fn collect_direct_candidates(expr: &Expr, out: &mut Vec<String>) {
    match expr {
        Expr::Term(term) if term.starts_with('/') => {
            let trimmed = if term.len() > 1 {
                term.trim_end_matches('/')
            } else {
                term.as_str()
            };
            if Path::new(trimmed).exists() && !out.iter().any(|p| p == trimmed) {
                out.push(trimmed.to_owned());
            }
        }
        Expr::And(xs) | Expr::Or(xs) => {
            for x in xs {
                collect_direct_candidates(x, out);
            }
        }
        Expr::Not(_) | Expr::FileOnly | Expr::FolderOnly | Expr::Exts(_) | Expr::Term(_) => {}
    }
}

fn extract_scopes(expr: &Expr) -> Vec<PathBuf> {
    match expr {
        Expr::Term(term) if term.starts_with('/') => {
            let trimmed = if term.len() > 1 {
                term.trim_end_matches('/')
            } else {
                term.as_str()
            };
            let path = Path::new(trimmed);
            if path.is_dir() {
                return vec![path.to_path_buf()];
            }
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
                && parent.is_dir()
            {
                return vec![parent.to_path_buf()];
            }
            Vec::new()
        }
        Expr::And(xs) => {
            let mut scopes = Vec::new();
            for x in xs {
                scopes.extend(extract_scopes(x));
            }
            scopes
        }
        Expr::Or(xs) => {
            let mut all = Vec::new();
            for x in xs {
                let branch = extract_scopes(x);
                // If any OR branch is unscoped, the full query must stay unscoped.
                if branch.is_empty() {
                    return Vec::new();
                }
                all.extend(branch);
            }
            all
        }
        Expr::Not(_) | Expr::FileOnly | Expr::FolderOnly | Expr::Exts(_) | Expr::Term(_) => {
            Vec::new()
        }
    }
}

fn dedup_scopes(scopes: &mut Vec<PathBuf>) {
    scopes.sort_by_key(|p| p.components().count());
    let mut kept: Vec<PathBuf> = Vec::with_capacity(scopes.len());
    for scope in scopes.drain(..) {
        if !kept.iter().any(|parent| scope.starts_with(parent)) {
            kept.push(scope);
        }
    }
    *scopes = kept;
}

fn to_spotlight(expr: &Expr, top_level: bool) -> Option<String> {
    match expr {
        Expr::FileOnly => Some("kMDItemContentTypeTree != 'public.folder'".to_owned()),
        Expr::FolderOnly => Some(
            "(kMDItemContentTypeTree == 'public.folder' && kMDItemContentType != 'com.apple.application-bundle')"
                .to_owned(),
        ),
        Expr::Exts(exts) => {
            let parts: Vec<String> = exts
                .iter()
                .map(|ext| {
                    if ext == "app" {
                        "kMDItemContentType == 'com.apple.application-bundle'".to_owned()
                    } else {
                        format!("kMDItemFSName == '*.{}'c", escape_spotlight_literal(ext))
                    }
                })
                .collect();
            if parts.is_empty() {
                None
            } else if parts.len() == 1 {
                parts.into_iter().next()
            } else {
                Some(format!("({})", parts.join(" || ")))
            }
        }
        Expr::Term(term) => {
            if term.contains('/') {
                if term.ends_with('/') || Path::new(term).is_dir() {
                    // Directory scope is handled via `-onlyin` and path post-filtering.
                    return None;
                }
                let leaf = term.rsplit('/').next().unwrap_or("");
                if leaf.is_empty() {
                    return None;
                }
                Some(spotlight_name_predicate(leaf))
            } else {
                Some(spotlight_name_predicate(term))
            }
        }
        Expr::Not(inner) => {
            if contains_path_term(inner) {
                return None;
            }
            to_spotlight(inner, false).map(|sub| format!("!({sub})"))
        }
        Expr::And(xs) => {
            let parts: Vec<String> = xs.iter().filter_map(|x| to_spotlight(x, false)).collect();
            match parts.len() {
                0 => None,
                1 => parts.into_iter().next(),
                _ if top_level => Some(parts.join(" && ")),
                _ => Some(format!("({})", parts.join(" && "))),
            }
        }
        Expr::Or(xs) => {
            let mut parts = Vec::with_capacity(xs.len());
            for x in xs {
                // If any OR branch is unconstrained in Spotlight, we cannot narrow Spotlight.
                parts.push(to_spotlight(x, false)?);
            }
            match parts.len() {
                0 => None,
                1 => parts.into_iter().next(),
                _ if top_level => Some(parts.join(" || ")),
                _ => Some(format!("({})", parts.join(" || "))),
            }
        }
    }
}

fn contains_path_term(expr: &Expr) -> bool {
    match expr {
        Expr::Term(t) => t.contains('/'),
        Expr::And(xs) | Expr::Or(xs) => xs.iter().any(contains_path_term),
        Expr::Not(inner) => contains_path_term(inner),
        Expr::FileOnly | Expr::FolderOnly | Expr::Exts(_) => false,
    }
}

fn spotlight_name_predicate(term: &str) -> String {
    let pattern = if term.contains(['*', '?']) {
        escape_spotlight_wildcard(term)
    } else {
        format!("*{}*", escape_spotlight_literal(term))
    };
    format!("(kMDItemFSName == '{pattern}'cd || kMDItemDisplayName == '{pattern}'cd)")
}

/// Escapes `\`, `'`, `*`, and `?` for a literal substring inside a Spotlight single-quoted query.
fn escape_spotlight_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '\\' | '\'' | '*' | '?') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Escapes `\` and `'` while preserving user-supplied `*` and `?` wildcards.
fn escape_spotlight_wildcard(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '\\' | '\'') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn matches_expr(
    expr: &Expr,
    hit: &Hit,
    full_lower: &str,
    name_lower: &str,
    from_spotlight: bool,
) -> bool {
    match expr {
        Expr::And(xs) => xs
            .iter()
            .all(|x| matches_expr(x, hit, full_lower, name_lower, from_spotlight)),
        Expr::Or(xs) => {
            // If an OR mixes path and non-path branches, enforce name matching on non-path
            // branches too so a path branch's Spotlight leaf match cannot satisfy another branch.
            let trust_spotlight = from_spotlight && !contains_path_term(expr);
            xs.iter()
                .any(|x| matches_expr(x, hit, full_lower, name_lower, trust_spotlight))
        }
        Expr::Not(inner) => !matches_expr(inner, hit, full_lower, name_lower, false),
        Expr::FileOnly => !hit.is_folder,
        Expr::FolderOnly => hit.is_folder,
        Expr::Exts(exts) => Path::new(&hit.name)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| exts.iter().any(|allowed| ext.eq_ignore_ascii_case(allowed))),
        Expr::Term(term) => {
            let needle = term.to_lowercase();
            if term.contains('/') {
                term_matches(&needle, full_lower)
            } else if from_spotlight {
                // Spotlight already matched kMDItemFSName or localized kMDItemDisplayName.
                true
            } else {
                term_matches(&needle, name_lower)
            }
        }
    }
}

fn term_matches(needle_lower: &str, haystack_lower: &str) -> bool {
    if needle_lower.contains(['*', '?']) {
        wildcard_match(needle_lower, haystack_lower)
    } else {
        haystack_lower.contains(needle_lower)
    }
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Case-insensitive natural alphanumeric comparison (`file2` < `file10`), matching `StrCmpLogicalW`.
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = 0;
    let mut bi = 0;
    let mut tie_break = Ordering::Equal;

    while ai < a.len() && bi < b.len() {
        let ca = a[ai..].chars().next().unwrap();
        let cb = b[bi..].chars().next().unwrap();

        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let a_start = ai;
            while ai < a.len() && a.as_bytes()[ai].is_ascii_digit() {
                ai += 1;
            }
            let b_start = bi;
            while bi < b.len() && b.as_bytes()[bi].is_ascii_digit() {
                bi += 1;
            }
            let da = &a[a_start..ai];
            let db = &b[b_start..bi];
            let na = da.trim_start_matches('0');
            let nb = db.trim_start_matches('0');
            let ord = na.len().cmp(&nb.len()).then_with(|| na.cmp(nb));
            if ord != Ordering::Equal {
                return ord;
            }
            tie_break = tie_break.then_with(|| da.len().cmp(&db.len()));
        } else {
            ai += ca.len_utf8();
            bi += cb.len_utf8();
            let ord = ca.to_lowercase().cmp(cb.to_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
            tie_break = tie_break.then_with(|| ca.cmp(&cb));
        }
    }

    (a.len() - ai).cmp(&(b.len() - bi)).then(tie_break)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorted_results_include_late_matches_and_keep_only_the_requested_count() {
        let query = Query {
            text: "report".into(),
            max: 16,
            details: true,
            sort: Sort::Size,
            descending: true,
        };
        let mut hits = Vec::new();
        for size in 1..=401 {
            if query.enough(hits.len(), size as usize - 1) {
                break;
            }
            query.add(
                &mut hits,
                Hit {
                    name: format!("report-{size}"),
                    size: Some(size),
                    ..Default::default()
                },
            );
        }
        assert_eq!(hits.first().unwrap().size, Some(401));
        assert_eq!(hits.len(), 16);
        assert_eq!(hits.last().unwrap().size, Some(386));
        assert!(!query.enough(hits.len(), 2000));
    }

    #[test]
    fn sorted_results_match_a_full_sort_for_all_orders_and_deduplicate_paths() {
        let input: Vec<_> = (0..50)
            .map(|i| Hit {
                name: format!("report-{}", (i * 17) % 50),
                size: (i % 4 != 0).then_some(i % 5),
                created: Some(i),
                modified: Some(50 - i),
                ..Default::default()
            })
            .collect();
        for sort in [Sort::Size, Sort::Created, Sort::Modified, Sort::Name] {
            for descending in [false, true] {
                let query = Query {
                    text: "report".into(),
                    max: 8,
                    details: true,
                    sort,
                    descending,
                };
                let mut expected = input.clone();
                expected.sort_by(|a, b| sort.compare(a, b, descending));
                let mut hits = Vec::new();
                for hit in &input {
                    query.add(&mut hits, hit.clone());
                    query.add(&mut hits, hit.clone());
                    assert!(hits.len() <= 8);
                }
                assert!(
                    hits.iter()
                        .map(|h| &h.name)
                        .eq(expected.iter().take(8).map(|h| &h.name)),
                    "{sort:?} desc={descending}"
                );
            }
        }
    }

    #[test]
    fn formats_filetime_ticks_and_rejects_invalid_values() {
        let time = format_time(133_500_000_000_000_000).unwrap();
        assert!(time.starts_with("2024-"), "got {time}");
        assert_eq!(time.len(), 16);
        assert_eq!(format_time(0), None);
        assert_eq!(format_time(u64::MAX), None);

        let now_ticks = system_time_to_ticks(SystemTime::now()).unwrap();
        let formatted = format_time(now_ticks).unwrap();
        assert_eq!(formatted.len(), 16);
    }

    #[test]
    fn translates_everything_queries_to_spotlight() {
        let app_plan = compile_plan(&parse_query("file: ext:app").unwrap());
        assert!(
            app_plan
                .spotlight_query
                .contains("kMDItemContentType == 'com.apple.application-bundle'"),
            "{}",
            app_plan.spotlight_query
        );

        let folder_plan = compile_plan(&parse_query("folder: <src>").unwrap());
        assert!(
            folder_plan
                .spotlight_query
                .contains("kMDItemContentTypeTree == 'public.folder'"),
            "{}",
            folder_plan.spotlight_query
        );
        assert!(
            folder_plan
                .spotlight_query
                .contains("kMDItemContentType != 'com.apple.application-bundle'"),
            "{}",
            folder_plan.spotlight_query
        );
        assert!(
            folder_plan
                .spotlight_query
                .contains("kMDItemFSName == '*src*'cd"),
            "{}",
            folder_plan.spotlight_query
        );

        let doc_plan = compile_plan(&parse_query("file: ext:pdf;doc <cat | dog>").unwrap());
        assert!(
            doc_plan
                .spotlight_query
                .contains("kMDItemFSName == '*.pdf'c")
        );
        assert!(
            doc_plan
                .spotlight_query
                .contains("kMDItemFSName == '*.doc'c")
        );
        assert!(doc_plan.spotlight_query.contains("'*cat*'cd"));
        assert!(doc_plan.spotlight_query.contains("'*dog*'cd"));
        assert!(doc_plan.spotlight_query.contains(" || "));

        let escaped_plan = compile_plan(&parse_query(r#"it's \test"#).unwrap());
        assert!(
            escaped_plan.spotlight_query.contains(r"*it\'s*"),
            "{}",
            escaped_plan.spotlight_query
        );
        assert!(
            escaped_plan.spotlight_query.contains(r"*\\test*"),
            "{}",
            escaped_plan.spotlight_query
        );

        let chinese_plan = compile_plan(&parse_query("测试报告").unwrap());
        assert!(
            chinese_plan.spotlight_query.contains("*测试报告*"),
            "{}",
            chinese_plan.spotlight_query
        );

        let stray_gt = compile_plan(&parse_query("foo > bar").unwrap());
        assert!(stray_gt.spotlight_query.contains("*foo*"));
        assert!(stray_gt.spotlight_query.contains("*bar*"));

        assert!(parse_query("   ").is_none());
    }

    #[test]
    fn post_filter_handles_path_negation_and_or_expressions() {
        let expr =
            parse_query(r#"file: ext:rs !"/target/" <"src/main.rs" | "src/files.rs">"#).unwrap();
        let make = |path: &str, name: &str| Hit {
            name: name.into(),
            path: path.into(),
            is_folder: false,
            ..Default::default()
        };

        let ok_hit = make("/repo/src", "main.rs");
        let full = ok_hit.full_path().to_lowercase();
        assert!(matches_expr(&expr, &ok_hit, &full, "main.rs", true));

        let excluded = make("/repo/target/src", "main.rs");
        let full = excluded.full_path().to_lowercase();
        assert!(!matches_expr(&expr, &excluded, &full, "main.rs", true));

        let wrong_path = make("/repo/other", "main.rs");
        let full = wrong_path.full_path().to_lowercase();
        assert!(!matches_expr(&expr, &wrong_path, &full, "main.rs", true));

        let folder = Hit {
            name: "main.rs".into(),
            path: "/repo/src".into(),
            is_folder: true,
            ..Default::default()
        };
        let full = folder.full_path().to_lowercase();
        assert!(!matches_expr(&expr, &folder, &full, "main.rs", true));
    }

    #[test]
    fn natural_sorting_orders_numbers_logically_and_puts_missing_values_last() {
        let mut names = [
            "file10.txt",
            "file2.txt",
            "File1.txt",
            "file20.txt",
            "file02.txt",
        ];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            [
                "File1.txt",
                "file2.txt",
                "file02.txt",
                "file10.txt",
                "file20.txt"
            ]
        );

        let a = Hit {
            name: "folder".into(),
            is_folder: true,
            size: None,
            ..Default::default()
        };
        let b = Hit {
            name: "small.txt".into(),
            size: Some(10),
            ..Default::default()
        };
        let c = Hit {
            name: "big.txt".into(),
            size: Some(100),
            ..Default::default()
        };

        let mut asc = vec![a.clone(), c.clone(), b.clone()];
        asc.sort_by(|x, y| Sort::Size.compare(x, y, false));
        assert_eq!(
            asc.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(),
            ["small.txt", "big.txt", "folder"]
        );

        let mut desc = vec![a, b, c];
        desc.sort_by(|x, y| Sort::Size.compare(x, y, true));
        assert_eq!(
            desc.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(),
            ["big.txt", "small.txt", "folder"]
        );
    }

    #[test]
    fn hit_full_path_handles_root_and_nested_unix_paths() {
        let root_child = Hit {
            name: "Applications".into(),
            path: "/".into(),
            ..Default::default()
        };
        assert_eq!(root_child.full_path(), "/Applications");

        let app = Hit {
            name: "Safari.app".into(),
            path: "/Applications".into(),
            ..Default::default()
        };
        assert_eq!(app.full_path(), "/Applications/Safari.app");

        let bare = Hit {
            name: "/".into(),
            path: String::new(),
            ..Default::default()
        };
        assert_eq!(bare.full_path(), "/");
    }

    #[test]
    #[ignore = "requires macOS Spotlight index"]
    fn live_spotlight_apps_and_files() {
        let client = Client::spawn();
        let apps = client
            .search("file: ext:app", 32)
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert!(!apps.is_empty());
        assert!(
            apps.iter()
                .all(|h| !h.is_folder && h.name.ends_with(".app"))
        );

        let root = std::env::current_dir().unwrap().join("src");
        let query = format!(r#"file: ext:rs "{}/""#, root.display());
        let files = client
            .search_files(&query, 8, Sort::Name, false, false)
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert!(!files.is_empty());
        assert!(files.iter().all(|h| !h.is_folder && h.size.is_some()));
    }
}
