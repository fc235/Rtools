//! A query owns its reply channel. Editing the query drops the previous hits and receiver.
use crate::platform::everything::{self, Hit, Sort};
use std::{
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

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Options {
    pub category: Category,
    pub sort: Sort,
    pub descending: bool,
}

impl Options {
    fn query(self, text: &str) -> String {
        // Group the entire expression, so both sides of a user's OR stay filtered.
        match (self.category.filter(), text) {
            ("", _) => text.into(),
            (filter, "") => filter.into(),
            (filter, _) => format!("{filter} <{text}>"),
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
        self,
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
    },
    Ready(Vec<Hit>),
    Failed(&'static str),
}

impl Files {
    /// In the file view all nonempty input belongs to Everything, even a command or formula.
    pub fn for_query(query: &str, options: Options) -> Self {
        match query.trim() {
            "" if options.category == Category::All => Self::Idle,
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
            *self = Self::Loading { rx, rank_by };
        }
        let Self::Loading { rx, rank_by } = self else {
            return false;
        };
        *self = match rx.try_recv() {
            Ok(Ok(mut hits)) => {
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
    fn edits_invalidate_visible_and_inflight_results() {
        let mut state = Files::Ready(vec![file("first.txt")]);
        assert_eq!(state.hits().len(), 1);
        state = Files::for_query("second", Options::default());
        assert!(state.pending() && state.hits().is_empty());
        let (tx, rx) = mpsc::channel();
        state = Files::Loading {
            rx,
            rank_by: Some("second".into()),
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
        assert!(Files::for_query("", opts).pending());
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
