//! A query owns its reply channel. Editing the query drops the previous hits and receiver.
use crate::platform::everything::{self, Hit, Sort};
use std::{
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

const MAX_FILES: usize = 16;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Category {
    #[default]
    All,
    Exe,
    Document,
    Image,
    Video,
    Audio,
    Archive,
    Script,
    Folder,
}

impl Category {
    fn filter(self) -> &'static str {
        match self {
            Self::All => "",
            Self::Exe => "file: ext:exe",
            Self::Document => {
                "file: ext:doc;docx;docm;xls;xlsx;xlsm;ppt;pptx;pptm;pdf;txt;md;rtf;csv;wps;et;dps;odt;ods;odp;epub;pages;numbers;key"
            }
            Self::Image => {
                "file: ext:jpg;jpeg;jfif;png;gif;bmp;webp;svg;ico;tif;tiff;heic;heif;avif;psd;raw;dng;cr2;nef;arw"
            }
            Self::Video => {
                "file: ext:mp4;mkv;avi;mov;wmv;flv;webm;m4v;mpeg;mpg;ts;m2ts;rm;rmvb;3gp;vob;asf"
            }
            Self::Audio => "file: ext:mp3;wav;flac;aac;m4a;ogg;wma;opus;ape;mid;midi;aiff;amr;dsf",
            Self::Archive => "file: ext:zip;rar;7z;tar;gz;tgz;bz2;xz;zst;cab;iso;jar",
            Self::Script => "file: ext:bat;cmd;ps1;vbs;js;py;sh;ahk;wsf;lua;rb",
            Self::Folder => "folder:",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Directory {
    path: String,
    pub include_subdirs: bool,
}

impl Directory {
    pub fn new(path: &Path) -> Option<Self> {
        let path = std::path::absolute(crate::search::local_path(path.to_str()?)?).ok()?;
        if !path.is_dir() {
            return None;
        }
        Some(Self {
            path: path.into_os_string().into_string().ok()?,
            include_subdirs: false,
        })
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    fn filter(&self) -> String {
        if self.include_subdirs {
            // The final separator excludes siblings such as "Reports-old".
            format!(r#""{}\""#, self.path.trim_end_matches('\\'))
        } else {
            format!(r#"parent:"{}""#, self.path)
        }
    }

    // A malformed Everything expression can close a group early. Don't expose
    // results outside the selected directory even if the server returns them.
    fn retain_hits(&self, hits: &mut Vec<Hit>) {
        let root = self.path.trim_end_matches('\\').to_lowercase();
        hits.retain(|hit| {
            let parent = hit.path.trim_end_matches('\\').to_lowercase();
            parent == root
                || (self.include_subdirs
                    && parent
                        .strip_prefix(&root)
                        .is_some_and(|s| s.starts_with('\\')))
        });
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Options {
    pub category: Category,
    pub sort: Sort,
    pub descending: bool,
    pub directory: Option<Directory>,
}

impl Options {
    fn query(&self, text: &str) -> String {
        let mut filter = self.category.filter().to_owned();
        if let Some(dir) = &self.directory {
            if !filter.is_empty() {
                filter.push(' ');
            }
            filter.push_str(&dir.filter());
        }
        // Group the entire expression, so both sides of a user's OR stay filtered.
        if filter.is_empty() {
            text.into()
        } else if text.is_empty() {
            filter
        } else {
            format!("{filter} <{text}>")
        }
    }

    pub fn select_sort(&mut self, sort: Sort) {
        self.descending = if sort == self.sort {
            sort != Sort::Relevance && !self.descending
        } else {
            matches!(sort, Sort::Size | Sort::Created | Sort::Modified)
        };
        self.sort = sort;
    }

    fn search(
        &self,
        client: &everything::Client,
        text: &str,
        max: usize,
    ) -> mpsc::Receiver<everything::Reply> {
        client.search_files(
            &self.query(text),
            max as u32,
            self.sort,
            self.descending,
            self.category == Category::All,
        )
    }
}

#[derive(Default)]
pub enum Files {
    #[default]
    Idle,
    Waiting {
        due: Instant,
        text: String,
        options: Options,
    },
    Loading {
        rx: mpsc::Receiver<everything::Reply>,
        rank_by: Option<String>,
        directory: Option<Directory>,
    },
    Ready(Vec<Hit>),
    Failed(&'static str),
}

impl Files {
    /// In the file view all nonempty input belongs to Everything, even a command or formula.
    pub fn for_query(query: &str, options: Options) -> Self {
        match query.trim() {
            "" if options.category == Category::All && options.directory.is_none() => Self::Idle,
            text => Self::Waiting {
                due: Instant::now() + Duration::from_millis(90),
                text: text.into(),
                options,
            },
        }
    }

    pub fn pending(&self) -> bool {
        matches!(self, Self::Waiting { .. } | Self::Loading { .. })
    }

    pub fn hits(&self) -> &[Hit] {
        if let Self::Ready(hits) = self {
            hits
        } else {
            &[]
        }
    }

    /// Everything may still return the old path immediately after a successful delete.
    pub fn remove_deleted(&mut self, target: &str) {
        if let Self::Ready(hits) = self {
            let removed = target.to_lowercase();
            hits.retain(|hit| !Path::new(&hit.full_path().to_lowercase()).starts_with(&removed));
        }
    }

    /// Returns true once, when a reply or an error is available.
    pub fn poll(&mut self, client: &everything::Client, ctx: &eframe::egui::Context) -> bool {
        if let Self::Waiting { due, text, options } = self {
            let remaining = due.saturating_duration_since(Instant::now());
            if !remaining.is_zero() {
                ctx.request_repaint_after(remaining);
                return false;
            }
            let relevance = options.sort == Sort::Relevance;
            let max = if relevance { MAX_FILES * 4 } else { MAX_FILES };
            let rx = options.search(client, text, max);
            let rank_by = (relevance && !text.is_empty()).then(|| std::mem::take(text));
            *self = Self::Loading {
                rx,
                rank_by,
                directory: options.directory.take(),
            };
        }
        let Self::Loading {
            rx,
            rank_by,
            directory,
        } = self
        else {
            return false;
        };
        *self = match rx.try_recv() {
            Ok(Ok(mut hits)) => {
                if let Some(directory) = directory {
                    directory.retain_hits(&mut hits);
                }
                if let Some(text) = rank_by {
                    rank(&mut hits, text);
                }
                hits.truncate(MAX_FILES);
                Self::Ready(hits)
            }
            Ok(Err(reason)) => Self::Failed(reason),
            Err(mpsc::TryRecvError::Disconnected) => Self::Failed(everything::UNRESPONSIVE),
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(16));
                return false;
            }
        };
        true
    }
}

pub fn subtitle(hit: &Hit, sort: Sort) -> String {
    let mut parts = Vec::new();
    if let Some(size) = hit.size {
        parts.push(format_size(size));
    }
    let (label, time) = if sort == Sort::Created {
        ("创建", hit.created)
    } else {
        ("修改", hit.modified)
    };
    if let Some(stamp) = time.and_then(local_time) {
        parts.push(format!("{label} {stamp}"));
    }
    if !hit.path.is_empty() {
        parts.push(hit.path.clone());
    }
    parts.join("   ·   ")
}

fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = "B";
    for suffix in ["KB", "MB", "GB", "TB", "PB", "EB"] {
        if value < 1024. {
            break;
        }
        value /= 1024.;
        unit = suffix;
    }
    format!("{} {unit}", (value * 10.).round() / 10.)
}

fn local_time(ticks: u64) -> Option<String> {
    use windows_sys::Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTimeEx},
    };
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTimeEx(std::ptr::null(), &utc, &mut local) == 0
        {
            return None;
        }
    }
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute
    ))
}

/// Keep Everything's order within each group and for operator queries.
fn rank(hits: &mut [Hit], text: &str) {
    if text.contains([':', '*', '?', '"', '|', ' ']) {
        return;
    }
    let query = text.to_lowercase();
    hits.sort_by_cached_key(|hit| {
        let name = hit.name.to_lowercase();
        if name == query {
            0
        } else if name.starts_with(&query) {
            1
        } else {
            2
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn file(name: &str) -> Hit {
        Hit {
            name: name.into(),
            path: "C:".into(),
            ..Default::default()
        }
    }

    #[test]
    fn deleting_a_folder_removes_only_its_tree_from_visible_hits() {
        let mut state = Files::Ready(vec![
            Hit {
                is_folder: true,
                ..file("Demo")
            },
            Hit {
                path: r"c:\demo\sub".into(),
                ..file("nested.txt")
            },
            Hit {
                path: r"C:\Demo-old".into(),
                ..file("keep.txt")
            },
            file("Demo.txt"),
        ]);
        state.remove_deleted(r"C:\Demo");
        assert_eq!(state.hits().len(), 2);
        assert_eq!(state.hits()[0].name, "keep.txt");
        state.remove_deleted(r"C:\Demo.txt");
        assert_eq!(state.hits().len(), 1);
        assert_eq!(state.hits()[0].name, "keep.txt");
    }

    #[test]
    fn edits_invalidate_visible_and_inflight_results() {
        let mut state = Files::Ready(vec![file("first.txt")]);
        assert_eq!(state.hits().len(), 1);
        state = Files::for_query("second", Options::default());
        assert!(state.pending() && state.hits().is_empty());
        let (tx, rx) = mpsc::channel();
        state = Files::Loading {
            rx,
            rank_by: Some("second".into()),
            directory: None,
        };
        assert!(state.pending());
        state = Files::for_query("third", Options::default());
        assert!(tx.send(Ok(vec![file("second.txt")])).is_err());
        assert!(state.hits().is_empty());
    }

    #[test]
    fn file_mode_does_not_parse_launcher_commands() {
        for query in ["", "   "] {
            assert!(matches!(
                Files::for_query(query, Options::default()),
                Files::Idle
            ));
        }
        for query in [
            "x",
            "find",
            "quit",
            "2+2",
            "fy hello",
            "f report",
            "ext:rs \"a b\"",
        ] {
            assert!(
                matches!(Files::for_query(query, Options::default()), Files::Waiting { text, .. } if text == query)
            );
        }
    }

    #[test]
    fn category_filters_group_or_terms_and_browse_with_an_empty_query() {
        let mut opts = Options::default();
        assert_eq!(opts.query("cat | dog"), "cat | dog");
        opts.category = Category::Exe;
        assert_eq!(opts.query("cat | dog"), "file: ext:exe <cat | dog>");
        assert_eq!(opts.query(""), "file: ext:exe");
        assert!(Files::for_query("", opts.clone()).pending());
        opts.category = Category::Folder;
        assert_eq!(opts.query("ext:rs"), "folder: <ext:rs>");
        for (cat, ext) in [
            (Category::Document, "docx"),
            (Category::Document, "pdf"),
            (Category::Image, "png"),
            (Category::Image, "jpg"),
            (Category::Video, "mp4"),
            (Category::Audio, "mp3"),
            (Category::Archive, "zip"),
            (Category::Script, "bat"),
        ] {
            opts.category = cat;
            assert!(
                opts.query("")
                    .strip_prefix("file: ext:")
                    .unwrap()
                    .split(';')
                    .any(|s| s == ext)
            );
        }
    }

    #[test]
    fn directory_scope_groups_the_query_and_excludes_sibling_paths() {
        let mut opts = Options {
            directory: Some(Directory {
                path: r"D:\项目 A".into(),
                include_subdirs: false,
            }),
            ..Default::default()
        };
        assert_eq!(opts.query(""), r#"parent:"D:\项目 A""#);
        assert_eq!(opts.query("a | b"), r#"parent:"D:\项目 A" <a | b>"#);
        let hits = [
            r"d:\项目 a",
            r"D:\项目 A\子\目录",
            r"D:\项目 AB",
            r"E:\项目 A",
        ]
        .map(|path| Hit {
            path: path.into(),
            ..file("demo.txt")
        });
        let mut direct = hits.to_vec();
        let dir = opts.directory.as_mut().unwrap();
        dir.retain_hits(&mut direct);
        assert_eq!(direct.len(), 1);
        dir.include_subdirs = true;
        let mut nested = hits.to_vec();
        dir.retain_hits(&mut nested);
        assert_eq!(nested.len(), 2);
        opts.category = Category::Folder;
        assert_eq!(opts.query("a | b"), r#"folder: "D:\项目 A\" <a | b>"#);
    }

    #[test]
    fn directory_scope_accepts_drive_roots_but_rejects_invalid_paths() {
        let mut root = std::env::current_dir().unwrap();
        while root.pop() {}
        let mut dir = Directory::new(&root).unwrap();
        assert_eq!(dir.filter(), format!(r#"parent:"{}""#, root.display()));
        dir.include_subdirs = true;
        assert_eq!(dir.filter(), format!(r#""{}""#, root.display()));
        for path in ["", ".", r"C:relative", r"C:\*", r"\\server\share"] {
            assert!(Directory::new(Path::new(path)).is_none());
        }
        let file = tempfile::NamedTempFile::new().unwrap();
        assert!(Directory::new(file.path()).is_none());
    }

    #[test]
    #[ignore = "requires a running Everything index"]
    fn live_everything_directory_scope_applies_before_sort_and_limit() {
        let tmp = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let root = tmp.path().join("项目 A");
        let child = root.join("子目录").join("第二层");
        let sibling = tmp.path().join("项目 AB");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        for (dir, name) in [
            (&sibling, "a.txt"),
            (&child, "b.txt"),
            (&root, "c.txt"),
            (&root, "d.png"),
        ] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let client = everything::Client::spawn();
        let mut opts = Options {
            directory: Directory::new(tmp.path()),
            sort: Sort::Name,
            ..Default::default()
        };
        opts.directory.as_mut().unwrap().include_subdirs = true;
        let search = |options: &Options, text, max| {
            options
                .search(&client, text, max)
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap()
                .into_iter()
                .map(|hit| hit.name)
                .collect::<Vec<_>>()
        };
        // Wait for the index to include all fixtures, including the sibling.
        let start = Instant::now();
        while search(&opts, "ext:txt;png", 16).len() < 4 {
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "fixture not indexed"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        opts.directory = Some(Directory::new(&root).unwrap());
        let query = "a.txt | b.txt | c.txt | d.png";
        assert_eq!(search(&opts, query, 1), ["c.txt"]);
        assert_eq!(search(&opts, "", 16), ["c.txt", "d.png", "子目录"]);
        opts.directory.as_mut().unwrap().include_subdirs = true;
        assert_eq!(search(&opts, query, 1), ["b.txt"]);
        opts.category = Category::Document;
        assert_eq!(search(&opts, query, 16), ["b.txt", "c.txt"]);
    }

    #[test]
    #[ignore = "requires a running Everything index"]
    fn live_everything_category_and_or_expression() {
        let client = everything::Client::spawn();
        let root = std::env::current_dir().unwrap();
        let text = format!(
            r#""{}\README.md" | "{}\src\main.rs""#,
            root.display(),
            root.display()
        );
        let search = |category, text: &str| {
            let options = Options {
                category,
                sort: Sort::Name,
                ..Default::default()
            };
            options
                .search(&client, text, 16)
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap()
        };
        let all = search(Category::All, &text);
        assert!(all.iter().any(|h| h.name == "main.rs"));
        let docs = search(Category::Document, &text);
        assert!(docs.iter().any(|h| h.name == "README.md"));
        assert!(!docs.iter().any(|h| h.name == "main.rs"));
        let folders = search(Category::Folder, &format!(r#""{}\src""#, root.display()));
        assert!(!folders.is_empty() && folders.iter().all(|h| h.is_folder));
        for category in [
            Category::Exe,
            Category::Image,
            Category::Audio,
            Category::Video,
            Category::Archive,
            Category::Script,
        ] {
            let hits = search(category, "");
            let extensions = category.filter().strip_prefix("file: ext:").unwrap();
            assert!(!hits.is_empty(), "{category:?}");
            assert!(
                hits.iter().all(|h| !h.is_folder
                    && h.name.rsplit_once('.').is_some_and(|(_, suffix)| extensions
                        .split(';')
                        .any(|ext| ext.eq_ignore_ascii_case(suffix)))),
                "{category:?}"
            );
        }
    }

    #[test]
    #[ignore = "requires a running Everything index"]
    fn live_everything_mixed_files_and_folders_sort() {
        let client = everything::Client::spawn();
        let root = std::env::current_dir().unwrap().join("src");
        let text = format!(r#""{}\""#, root.display());
        for sort in [Sort::Size, Sort::Modified, Sort::Created, Sort::Name] {
            for descending in [false, true] {
                let opts = Options {
                    sort,
                    descending,
                    ..Default::default()
                };
                let hits = opts
                    .search(&client, &text, 16)
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                assert!(!hits.is_empty());
                assert_eq!(hits.len(), 16);
                if sort == Sort::Name {
                    assert!(hits.windows(2).all(|p| if descending {
                        p[0].name >= p[1].name
                    } else {
                        p[0].name <= p[1].name
                    }));
                }
                let key = |h: &Hit| match sort {
                    Sort::Size => h.size,
                    Sort::Created => h.created,
                    Sort::Modified => h.modified,
                    _ => None,
                };
                let keys = hits.iter().filter_map(key).collect::<Vec<_>>();
                assert!(
                    keys.windows(2).all(|p| if descending {
                        p[0] >= p[1]
                    } else {
                        p[0] <= p[1]
                    }),
                    "{sort:?} desc={descending}"
                );
            }
        }
    }

    #[test]
    fn file_size_and_time_labels_are_readable() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1024), "1 KB");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(4 * 1024 * 1024 * 1024), "4 GB");
        let time = local_time(133_500_000_000_000_000).unwrap();
        assert!(time.starts_with("2024-"));
        assert_eq!(time.len(), 16);
        assert_eq!(local_time(u64::MAX), None);
    }

    #[test]
    fn rank_exact_then_prefix_then_substring() {
        let mut hits = vec![file("myreport"), file("Report.xls"), file("report")];
        rank(&mut hits, "report");
        assert_eq!(
            hits.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(),
            ["report", "Report.xls", "myreport"]
        );
    }
}
