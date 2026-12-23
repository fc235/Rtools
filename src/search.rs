//! Search index over launchable apps, with pinyin matching for Chinese names
//! and a usage boost for frequently launched entries.

use fuzzy_matcher::FuzzyMatcher;
use fuzzy_matcher::skim::SkimMatcherV2;
use pinyin::ToPinyinMulti;
use std::collections::{HashMap, HashSet};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

/// Only accept local drive paths here. Never interpret pasted text as a command,
/// a device name, a network share or an NTFS alternate data stream.
pub fn local_path(input: &str) -> Option<&Path> {
    let text = input.trim();
    let text = text
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(text);
    let path = Path::new(text);
    (path.is_absolute()
        && matches!(text.as_bytes(), [b'a'..=b'z' | b'A'..=b'Z', b':', ..])
        && !text[2..].contains([':', '"', '\0', '\n', '\r', '*', '?']))
    .then_some(path)
}

pub fn executable(path: &Path) -> bool {
    path.extension()
        .and_then(|v| v.to_str())
        .is_some_and(|ext| {
            ["exe", "bat", "cmd"]
                .iter()
                .any(|allowed| ext.eq_ignore_ascii_case(allowed))
        })
}

pub fn app_file(path: &Path) -> bool {
    executable(path)
        || path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    /// What gets opened: a file path or `shell:AppsFolder\<AppUserModelID>`.
    pub target: String,
    /// Lowercase strings that the query is matched against.
    keys: Vec<String>,
    /// Automatic discovery also sees helper executables. Prefer the user's own apps.
    discovered: bool,
    added: bool,
}

impl Entry {
    pub fn local(path: &Path) -> Option<Self> {
        let name = path.file_stem()?.to_str()?;
        Some(Self::new(name.to_owned(), path.to_str()?.to_owned()))
    }

    pub fn new(name: String, target: String) -> Self {
        let lower = name.to_lowercase();
        let mut keys = vec![lower];
        for (full, initials) in pinyin_variants(&name) {
            for k in [full, initials] {
                if !keys.contains(&k) {
                    keys.push(k);
                }
            }
        }
        Entry {
            name,
            target,
            keys,
            discovered: false,
            added: false,
        }
    }

    pub fn is_store_app(&self) -> bool {
        self.target.starts_with("shell:AppsFolder")
    }
}

/// Max number of polyphone combinations kept per name.
const MAX_VARIANTS: usize = 16;

/// Returns (full pinyin, initials) pairs for every reading combination of a string
/// (e.g. 音乐 → yinyue and yinle). Non-Chinese characters are kept as-is.
fn pinyin_variants(s: &str) -> Vec<(String, String)> {
    let mut variants = vec![(String::new(), String::new())];
    let mut prev_alnum = false;
    for (c, multi) in s.chars().zip(s.to_pinyin_multi()) {
        match multi {
            Some(m) => {
                let mut readings: Vec<&str> = m.into_iter().map(|p| p.plain()).collect();
                readings.dedup();
                let mut next = Vec::new();
                for (full, init) in &variants {
                    for r in &readings {
                        if next.len() < MAX_VARIANTS {
                            next.push((format!("{full}{r}"), format!("{init}{}", &r[..1])));
                        }
                    }
                }
                variants = next;
                prev_alnum = false;
            }
            None => {
                let lc = c.to_lowercase().to_string();
                for (full, init) in &mut variants {
                    full.push_str(&lc);
                    if c.is_alphanumeric() && !prev_alnum {
                        init.push_str(&lc);
                    }
                }
                prev_alnum = c.is_alphanumeric();
            }
        }
    }
    variants
}

pub struct Index {
    entries: Vec<Entry>,
    scanned: usize,
    matcher: SkimMatcherV2,
}

impl Index {
    pub fn new(entries: Vec<Entry>) -> Self {
        Index {
            scanned: entries.len(),
            entries,
            matcher: SkimMatcherV2::default(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Overlay the explicit list on each batch without launching another scan.
    /// Removing a path must not remove a shortcut or app already in that batch.
    pub fn set_app_files(&mut self, files: &[PathBuf]) {
        self.entries.truncate(self.scanned);
        let key = |path: &str| path.replace('/', r"\").to_lowercase();
        let mut remaining: HashSet<_> = files
            .iter()
            .filter_map(|p| p.to_str().and_then(local_path))
            .filter(|p| app_file(p))
            .map(|p| key(p.to_str().unwrap()))
            .collect();
        for e in &mut self.entries {
            e.added = !remaining.is_empty() && remaining.remove(&key(&e.target));
        }
        for path in files {
            if let Some(text) = path.to_str()
                && remaining.remove(&key(text))
                && path.is_file()
                && let Some(mut entry) = Entry::local(path)
            {
                entry.added = true;
                self.entries.push(entry);
            }
        }
    }

    /// Fuzzy search. `usage` maps target → launch count and boosts frequent apps.
    pub fn search(&self, query: &str, limit: usize, usage: &HashMap<String, u32>) -> Vec<&Entry> {
        let q = query.trim().to_lowercase();
        // An explicit extension filters the file type, not a fuzzy substring:
        // "rw.bat" must not launch an exe or a similarly named shortcut.
        // Recognize an explicit launchable extension, including shortcuts.
        // The extension is a type filter and is removed before matching the
        // display name or its pinyin keys.
        let ext = app_file(Path::new(&q)).then(|| q.rsplit_once('.').unwrap());
        let q = ext.map_or(q.as_str(), |(stem, _)| stem);
        if q.is_empty() || q.contains(['\\', '/', ':', '"']) {
            return Vec::new();
        }
        let mut scored: Vec<_> = self
            .entries
            .iter()
            .filter_map(|e| {
                if let Some((_, suffix)) = ext
                    && !Path::new(&e.target)
                        .extension()?
                        .eq_ignore_ascii_case(suffix)
                {
                    return None;
                }
                let exact = e.keys[0] == q;
                let automatic = e.discovered && !e.added;
                if automatic
                    && !exact
                    && ext.is_none()
                    && q.len() == 1
                    && !usage.contains_key(&e.target)
                {
                    return None;
                }
                let best = e
                    .keys
                    .iter()
                    .filter_map(|k| {
                        // Only use loose fuzzy matches for user-curated entries.
                        // Otherwise arbitrary system utilities or scripts can win.
                        if automatic && !k.contains(q) {
                            return None;
                        }
                        let mut s = self.matcher.fuzzy_match(k, q)?;
                        if k == q {
                            s += 200;
                        } else if k.starts_with(q) {
                            s += 100;
                        }
                        Some(s)
                    })
                    .max()?;
                let uses = usage.get(&e.target).copied().unwrap_or(0) as i64;
                let bonus = if e.added {
                    60
                } else if automatic {
                    -120
                } else {
                    0
                };
                Some((exact, best + uses.min(20) * 15 + bonus, e))
            })
            .collect();
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then(b.1.cmp(&a.1))
                .then_with(|| a.2.name.chars().count().cmp(&b.2.name.chars().count()))
        });
        scored.into_iter().take(limit).map(|(_, _, e)| e).collect()
    }
}

/// Resolve redirected folders (including OneDrive desktops) using the Windows Shell.
pub fn shortcuts() -> Vec<Entry> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::UI::Shell::{
        FOLDERID_CommonPrograms, FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_PublicDesktop,
        KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath,
    };
    let mut out = Vec::new();
    for (id, depth) in [
        (FOLDERID_Programs, 4),
        (FOLDERID_CommonPrograms, 4),
        (FOLDERID_Desktop, 2),
        (FOLDERID_PublicDesktop, 2),
    ] {
        let folder = unsafe {
            let Ok(ptr) = SHGetKnownFolderPath(&id, KF_FLAG_DONT_VERIFY, None) else {
                continue;
            };
            let path = PathBuf::from(std::ffi::OsString::from_wide(ptr.as_wide()));
            windows::Win32::System::Com::CoTaskMemFree(Some(ptr.0.cast()));
            path
        };
        walk(&folder, depth, Source::Shortcut, &mut out);
    }
    dedup(&mut out);
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Shortcut,
    User,
    Automatic,
}

pub fn include_local(entries: &mut Vec<Entry>, dirs: &[PathBuf]) {
    for dir in dirs {
        walk(dir, 32, Source::User, entries);
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        walk(
            &PathBuf::from(local).join("Programs"),
            3,
            Source::Automatic,
            entries,
        );
    }
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(root) = std::env::var_os(var) {
            walk(Path::new(&root), 2, Source::Automatic, entries);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        let mut seen = HashSet::new();
        for dir in std::env::split_paths(&path) {
            if let Some(path) = dir.to_str().and_then(local_path)
                && seen.insert(path.to_string_lossy().to_lowercase())
            {
                walk(path, 0, Source::Automatic, entries);
            }
        }
    }
    dedup(entries);
}

/// Optional acceleration for portable apps on other drives. Only two fixed
/// extension filters are sent to local Everything, never the launcher's input.
pub fn include_discovered(entries: &mut Vec<Entry>) {
    let client = crate::platform::everything::Client::spawn();
    for extensions in ["bat;cmd", "exe"] {
        let query = format!(
            r#"file: ext:{extensions} !"\Windows\" !"\$Recycle.Bin\" !"\node_modules\" !"\AppData\" !"\ProgramData\" !"\WindowsApps\" !"\WinSxS\""#
        );
        let Ok(Ok(hits)) = client
            .search(&query, 16_000)
            .recv_timeout(std::time::Duration::from_secs(3))
        else {
            break;
        };
        for hit in hits {
            if !hit.is_folder {
                add_discovered(&hit.full_path(), entries);
            }
        }
    }
    dedup(entries);
}

fn add_discovered(target: &str, entries: &mut Vec<Entry>) {
    let Some(path) = local_path(target) else {
        return;
    };
    if !executable(path) {
        return;
    }
    let lower = target.replace('/', r"\").to_lowercase();
    if [
        r"\$recycle.bin\",
        r"\node_modules\",
        r"\temp\",
        r"\.git\",
        r"\windowsapps\",
        r"\winsxs\",
        r"\target\debug\deps\",
        r"\target\release\deps\",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        return;
    }
    let Some(name) = Path::new(&lower).file_stem().and_then(|s| s.to_str()) else {
        return;
    };
    if is_noise(name)
        || name.starts_with("unins")
        || name.contains("crashpad")
        || matches!(
            name,
            "update" | "updater" | "setup" | "install" | "uninst" | "helper" | "crashreporter"
        )
    {
        return;
    }
    if let Some(mut entry) = Entry::local(path) {
        entry.discovered = true;
        entries.push(entry);
    }
}

pub fn include_store_apps(entries: &mut Vec<Entry>) {
    for (name, app_id) in store_apps() {
        if !name.is_empty() && !is_noise(&name) {
            entries.push(Entry::new(name, format!(r"shell:AppsFolder\{app_id}")));
        }
    }
    dedup(entries);
}

fn dedup(entries: &mut Vec<Entry>) {
    let mut names = HashSet::new();
    let mut paths = HashSet::new();
    entries.retain(|e| {
        if executable(Path::new(&e.target)) {
            paths.insert(e.target.replace('/', r"\").to_lowercase())
        } else {
            names.insert(e.name.to_lowercase())
        }
    });
    entries.sort_by(|a, b| a.name.cmp(&b.name));
}

fn is_noise(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("uninstall")
        || name.contains("卸载")
        || lower.ends_with(" help")
        || lower.contains("readme")
}

/// Store apps have an AppUserModelID containing `!`. Desktop apps are already covered by shortcuts.
fn store_apps() -> Vec<(String, String)> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let script = "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-StartApps | ForEach-Object { $_.Name + \"`t\" + $_.AppID }";
    let Ok(out) = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .filter(|(_, id)| id.contains('!'))
        .map(|(n, id)| {
            (
                n.trim_start_matches('\u{feff}').trim().to_string(),
                id.trim().to_string(),
            )
        })
        .collect()
}

fn walk(dir: &Path, depth: usize, source: Source, out: &mut Vec<Entry>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for item in rd.flatten() {
        let path = item.path();
        let Ok(meta) = item.metadata() else { continue };
        // Junctions, unlike plain symlinks, also need checking on Windows.
        if meta.is_dir() {
            if depth > 0 && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
                walk(&path, depth - 1, source, out);
            }
            continue;
        }
        if source == Source::Automatic {
            if let Some(target) = path.to_str() {
                add_discovered(target, out);
            }
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !executable(&path)
            && (source != Source::Shortcut || !matches!(ext.as_str(), "lnk" | "url" | "appref-ms"))
        {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if source == Source::Shortcut && is_noise(name) {
            continue;
        }
        if let Some(entry) = Entry::local(&path) {
            out.push(entry);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_files_are_immediate_deduplicated_and_removable_without_a_rescan() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ["任务.bat", "同名.exe", "快捷方式.lnk", "ignored.txt"]
            .map(|name| dir.path().join(name));
        for file in &paths {
            std::fs::write(file, "").unwrap();
        }
        let mut index = Index::new(vec![
            Entry::local(&paths[0]).unwrap(),
            Entry::new("同名".into(), r"C:\Other\同名.exe".into()),
        ]);
        let usage = HashMap::new();
        index.set_app_files(&paths);
        assert_eq!(index.len(), 4);
        assert_eq!(index.search("rw.bat", 5, &usage).len(), 1);
        assert_eq!(index.search("kjfs.lnk", 5, &usage).len(), 1);
        assert_eq!(
            index.search("tm.exe", 5, &usage)[0].target,
            paths[1].to_str().unwrap()
        );
        assert_eq!(
            index.search("kjfs", 5, &usage)[0].target,
            paths[2].to_str().unwrap()
        );
        index.set_app_files(&paths);
        assert_eq!(index.len(), 4);
        index.set_app_files(&[]);
        assert_eq!(index.len(), 2);
        assert!(index.search("kjfs", 5, &usage).is_empty());
        assert_eq!(
            index.search("tm.exe", 5, &usage)[0].target,
            r"C:\Other\同名.exe"
        );
    }

    #[test]
    fn extra_apps_do_not_shadow_start_menu_or_explicit_folders() {
        let mut entries = vec![
            Entry::new("Editor".into(), r"D:\Desktop\Editor.lnk".into()),
            Entry::new("Editor".into(), r"D:\User\Editor.exe".into()),
        ];
        for path in [
            r"D:\Tools\Editor.exe",
            r"D:\user\editor.EXE",
            r"D:\Tools\Editor.txt",
            r"E:\Tools\update.exe",
            r"E:\Tools\Uninstall.exe",
            r"E:\$Recycle.Bin\Editor.exe",
            r"E:\node_modules\Editor.cmd",
            r"\\host\share\test.exe",
        ] {
            add_discovered(path, &mut entries);
        }
        dedup(&mut entries);
        let idx = Index::new(entries);
        assert_eq!(idx.len(), 3);
        let usage = HashMap::new();
        let apps = idx.search("Editor", 6, &usage);
        assert_eq!(apps[0].target, r"D:\Desktop\Editor.lnk");
        assert_eq!(
            idx.search("editor.exe", 6, &usage)[0].target,
            r"D:\User\Editor.exe"
        );
        assert!(idx.search("editor.bat", 6, &usage).is_empty());
    }

    #[test]
    fn direct_names_beat_fuzzy_or_initials_matches_and_short_queries_avoid_random_scripts() {
        let mut apps = vec![
            Entry::new("Deploy Agent".into(), r"D:\Tools\Deploy Agent.bat".into()),
            Entry::new("Chrome Beta".into(), r"D:\Desktop\Chrome Beta.lnk".into()),
        ];
        for path in [
            r"E:\local\deploy.bat",
            r"D:\Software\chrome.exe",
            r"E:\local\archive-cache-reset.cmd",
        ] {
            add_discovered(path, &mut apps);
        }
        let index = Index::new(apps);
        let usage = HashMap::new();
        assert_eq!(index.search("deploy.bat", 6, &usage)[0].name, "deploy");
        assert_eq!(index.search("chrome", 6, &usage)[0].name, "chrome");
        assert!(index.search("ahvt", 6, &usage).is_empty());
        assert!(
            index
                .search("a", 6, &usage)
                .iter()
                .all(|a| a.name != "archive-cache-reset")
        );
    }

    #[test]
    #[ignore = "requires a running Everything index"]
    fn live_executable_index() {
        let mut apps = Vec::new();
        let start = std::time::Instant::now();
        include_discovered(&mut apps);
        let batches = apps
            .iter()
            .filter(|a| a.target.to_ascii_lowercase().ends_with(".bat"))
            .count();
        eprintln!(
            "Discovered {} applications including {} batch files in {:?}",
            apps.len(),
            batches,
            start.elapsed()
        );
        assert!(
            apps.iter()
                .all(|entry| executable(Path::new(&entry.target)))
        );
        assert!(
            apps.iter()
                .any(|app| app.name.eq_ignore_ascii_case("Everything"))
        );
    }

    #[test]
    fn portable_programs_are_discovered_by_stem_extension_and_pinyin_without_running_them() {
        let dir = std::env::temp_dir().join(format!("rtools-index-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let nested = dir.join("免安装 程序");
        std::fs::create_dir(&nested).unwrap();
        for p in [
            "任务.BAT",
            "任务.exe",
            "自定义.CmD",
            "other.txt",
            "setup.exe.bak",
        ] {
            std::fs::write(nested.join(p), "@echo sentinel>ran.txt").unwrap();
        }
        std::fs::write(dir.join("任务.exe"), "").unwrap();
        let mut entries = vec![];
        walk(&dir, 4, Source::User, &mut entries);
        walk(&nested, 2, Source::User, &mut entries);
        dedup(&mut entries);
        let index = Index::new(entries);
        assert!(!nested.join("ran.txt").exists());
        std::fs::remove_dir_all(&dir).unwrap();
        let usage = HashMap::new();
        assert_eq!(index.len(), 4);
        for q in ["任务", "renwu", "rw"] {
            assert_eq!(index.search(q, 8, &usage).len(), 3, "{q}");
        }
        assert_eq!(index.search("任务.exe", 8, &usage).len(), 2);
        for q in ["任务.bat", "RenWu.Bat", "rw.bat"] {
            let hits = index.search(q, 8, &usage);
            assert_eq!(hits.len(), 1, "{q}");
            assert_eq!(hits[0].target, nested.join("任务.BAT").to_string_lossy());
        }
        assert_eq!(index.search("zdy.cmd", 8, &usage).len(), 1);
    }

    fn idx() -> Index {
        Index::new(
            [
                "微信",
                "Google Chrome",
                "网易云音乐",
                "Visual Studio Code",
                "WinRAR",
            ]
            .into_iter()
            .map(|n| Entry::new(n.into(), n.into()))
            .collect(),
        )
    }

    #[test]
    fn pinyin_keys() {
        let v = pinyin_variants("网易云音乐");
        assert!(v.contains(&("wangyiyunyinyue".into(), "wyyyy".into())));
        assert!(v.contains(&("wangyiyunyinle".into(), "wyyyl".into())));
        assert!(pinyin_variants("QQ音乐").iter().any(|(_, i)| i == "qyy"));
    }

    #[test]
    fn matches_pinyin_and_initials() {
        let i = idx();
        let none = HashMap::new();
        assert_eq!(i.search("weixin", 5, &none)[0].name, "微信");
        assert_eq!(i.search("wx", 5, &none)[0].name, "微信");
        assert_eq!(i.search("wyy", 5, &none)[0].name, "网易云音乐");
    }

    #[test]
    fn matches_english_fuzzy() {
        let i = idx();
        let none = HashMap::new();
        assert_eq!(i.search("chrome", 5, &none)[0].name, "Google Chrome");
        assert_eq!(i.search("vsc", 5, &none)[0].name, "Visual Studio Code");
        assert!(i.search("", 5, &none).is_empty());
    }

    #[test]
    fn usage_boosts_ranking() {
        let i = idx();
        let none = HashMap::new();
        // "w" is WinRAR's exact initials, so it wins without usage data.
        assert_eq!(i.search("w", 5, &none)[0].name, "WinRAR");
        let usage = HashMap::from([("微信".to_string(), 20)]);
        assert_eq!(i.search("w", 5, &usage)[0].name, "微信");
    }
}
