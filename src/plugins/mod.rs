//! Local command plugins. Discovery reads files only; no plugin code runs until
//! an explicitly approved command is chosen in the launcher.
mod runtime;

use eframe::egui;
use serde::Deserialize;
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::mpsc,
};
#[cfg(windows)]
use windows_sys::Win32::{
    Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash},
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    },
};

pub type Approvals = BTreeMap<String, String>;
const API_VERSION: u32 = 1;

pub fn engine_label(entry: &str) -> &'static str {
    match Path::new(entry)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("exe") => "EXE",
        Some("ps1") => "PowerShell",
        Some("py") => "Python",
        Some("sh" | "zsh" | "command") => "Shell",
        _ => "可执行文件",
    }
}

#[derive(Clone, Deserialize)]
pub struct Manifest {
    api_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    pub entry: String,
    pub commands: Vec<Command>,
}

#[derive(Clone, Deserialize)]
pub struct Command {
    pub keyword: String,
    pub title: String,
    #[serde(default)]
    pub on_empty: OnEmpty,
}

/// Applies only to an exact slash command. The wire format remains API 1.
#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OnEmpty {
    #[default]
    Run,
    PreviewClipboard,
}

fn reserved_device(stem: &str) -> bool {
    let name = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(name.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || name
            .strip_prefix("COM")
            .or_else(|| name.strip_prefix("LPT"))
            .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
}

impl Manifest {
    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let mut meta: Self =
            serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
                .map_err(|e| format!("plugin.json 格式错误：{e}"))?;
        if meta.api_version != API_VERSION {
            return Err(format!(
                "不支持 api_version {}，需要 {API_VERSION}",
                meta.api_version
            ));
        }
        let label = |s: &str, max: usize| {
            !s.trim().is_empty() && s.chars().count() <= max && !s.contains(char::is_control)
        };
        if meta.id.is_empty()
            || meta.id.len() > 64
            || !meta
                .id
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_.".contains(&c))
        {
            return Err("id 需要 1–64 个小写字母、数字或 - _ .".into());
        }
        if !label(&meta.name, 64)
            || !label(&meta.version, 32)
            || (!meta.description.is_empty() && !label(&meta.description, 256))
        {
            return Err("请检查插件名称、版本和描述".into());
        }
        // An entry is one file name, never a command line, device, ADS or subpath.
        let Some((stem, ext)) = meta.entry.rsplit_once('.') else {
            #[cfg(windows)]
            return Err("entry 应为插件目录内的 .ps1 或 .exe 文件名".into());
            #[cfg(not(windows))]
            return Err("entry 应为插件目录内的 .py、.sh、.zsh 或 .bin 文件名".into());
        };
        #[cfg(windows)]
        let valid_ext = matches!(ext.to_ascii_lowercase().as_str(), "ps1" | "exe");
        #[cfg(not(windows))]
        let valid_ext = matches!(
            ext.to_ascii_lowercase().as_str(),
            "py" | "sh" | "zsh" | "bin"
        );
        if !valid_ext
            || reserved_device(stem)
            || !stem.starts_with(char::is_alphanumeric)
            || !stem
                .chars()
                .all(|c| c.is_alphanumeric() || "-_ .".contains(c))
            || stem.contains("..")
            || !label(&meta.entry, 128)
        {
            #[cfg(windows)]
            return Err("entry 只允许同目录下的 .ps1 或 .exe 文件名".into());
            #[cfg(not(windows))]
            return Err("entry 只允许同目录下的 .py、.sh、.zsh 或 .bin 文件名".into());
        }
        if !(1..=64).contains(&meta.commands.len()) {
            return Err("每个插件需要 1–64 条命令".into());
        }
        let mut seen = HashSet::new();
        for cmd in &mut meta.commands {
            cmd.keyword.make_ascii_lowercase();
            if !label(&cmd.title, 80)
                || !label(&cmd.keyword, 32)
                || !cmd.keyword.starts_with(char::is_alphabetic)
                || !cmd
                    .keyword
                    .chars()
                    .all(|c| c.is_alphanumeric() || "-_".contains(c))
            {
                return Err("命令标题或关键词无效，关键词应以字母或汉字开头，不能有空格".into());
            }
            if !seen.insert(&cmd.keyword) {
                return Err(format!("命令 /{} 重复", cmd.keyword));
            }
        }
        Ok(meta)
    }
}

#[derive(Clone)]
pub struct Plugin {
    pub dir: PathBuf,
    pub meta: Manifest,
    fingerprint: String,
}

fn local_root(path: &Path) -> Result<(), String> {
    if path.to_str().and_then(crate::search::local_path).is_none() {
        return Err("插件目录必须位于本地磁盘".into());
    }
    Ok(())
}

#[cfg(windows)]
fn check_dir(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("无法读取目录：{e}"))?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err("需要真实的插件目录，不支持链接或联接点".into());
    }
    Ok(())
}

#[cfg(not(windows))]
fn check_dir(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("无法读取目录：{e}"))?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err("需要真实的插件目录，不支持符号链接".into());
    }
    Ok(())
}

#[cfg(windows)]
fn read_file(path: &Path, limit: u64, bytes: &mut Vec<u8>) -> Result<File, String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let error = |e| format!("无法读取 {name}：{e}");
    let mut file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(error)?;
    let meta = file.metadata().map_err(error)?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(format!("{name} 不是普通文件"));
    }
    if meta.len() > limit {
        return Err(format!("{name} 超过 {} KiB", limit / 1024));
    }
    let start = bytes.len();
    (&mut file)
        .take(limit + 1)
        .read_to_end(bytes)
        .map_err(error)?;
    if (bytes.len() - start) as u64 > limit {
        return Err(format!("{name} 超过 {} KiB", limit / 1024));
    }
    Ok(file)
}

#[cfg(not(windows))]
fn read_file(path: &Path, limit: u64, bytes: &mut Vec<u8>) -> Result<File, String> {
    use std::os::unix::fs::OpenOptionsExt;

    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let error = |e| format!("无法读取 {name}：{e}");
    let mut file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(error)?;
    let meta = file.metadata().map_err(error)?;
    if !meta.is_file() {
        return Err(format!("{name} 不是普通文件"));
    }
    if meta.len() > limit {
        return Err(format!("{name} 超过 {} KiB", limit / 1024));
    }
    let start = bytes.len();
    (&mut file)
        .take(limit + 1)
        .read_to_end(bytes)
        .map_err(error)?;
    if (bytes.len() - start) as u64 > limit {
        return Err(format!("{name} 超过 {} KiB", limit / 1024));
    }
    Ok(file)
}

#[cfg(windows)]
fn sha256(bytes: &[u8]) -> Result<[u8; 32], String> {
    let mut hash = [0u8; 32];
    // SAFETY: both buffers stay live for this call; input size is bounded above.
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            std::ptr::null(),
            0,
            bytes.as_ptr(),
            bytes.len() as u32,
            hash.as_mut_ptr(),
            hash.len() as u32,
        )
    };
    if status < 0 {
        return Err("无法校验插件内容".into());
    }
    Ok(hash)
}

#[cfg(target_os = "macos")]
fn sha256(bytes: &[u8]) -> Result<[u8; 32], String> {
    unsafe extern "C" {
        fn CC_SHA256(data: *const libc::c_void, len: u32, md: *mut u8) -> *mut u8;
    }
    let len = u32::try_from(bytes.len()).map_err(|_| "无法校验插件内容".to_owned())?;
    let mut hash = [0u8; 32];
    // SAFETY: `bytes` and `hash` stay live for this call; CC_SHA256 writes 32 bytes to `hash`.
    let ptr = unsafe { CC_SHA256(bytes.as_ptr().cast(), len, hash.as_mut_ptr()) };
    if ptr.is_null() {
        return Err("无法校验插件内容".into());
    }
    Ok(hash)
}

impl Plugin {
    fn read(dir: &Path) -> Result<(Self, File), String> {
        check_dir(dir)?;
        // Bind approval to the folder, exact manifest and entry bytes, not just
        // the self-declared id/version. Neither path nor raw JSON contains NUL.
        let mut bytes = dir.as_os_str().as_encoded_bytes().to_vec();
        bytes.push(0);
        let start = bytes.len();
        read_file(&dir.join("plugin.json"), 64 * 1024, &mut bytes)?;
        let meta = Manifest::parse(&bytes[start..])?;
        bytes.push(0);
        let file = read_file(&dir.join(&meta.entry), 64 * 1024 * 1024, &mut bytes)?;
        let hash = sha256(&bytes)?;
        let fingerprint = hash.iter().map(|b| format!("{b:02x}")).collect();
        Ok((
            Self {
                dir: dir.into(),
                meta,
                fingerprint,
            },
            file,
        ))
    }

    pub fn enabled(&self, approvals: &Approvals) -> bool {
        approvals.get(&self.meta.id) == Some(&self.fingerprint)
    }

    /// Recheck at execution, keeping the entry read-locked through the run.
    fn verify(&self) -> Result<File, String> {
        check_dir(self.dir.parent().ok_or("无效的插件目录")?)?;
        let (current, file) = Self::read(&self.dir)?;
        if current.fingerprint != self.fingerprint {
            return Err("插件已更改，请到插件管理重新加载并确认启用".into());
        }
        Ok(file)
    }
}

#[derive(Default)]
pub struct Catalog {
    pub plugins: Vec<Plugin>,
    pub problems: Vec<(String, String)>,
}

impl Catalog {
    pub fn load(root: &Path) -> Self {
        let mut catalog = Self::default();
        if let Err(error) = catalog.scan(root) {
            catalog.problems.push(("插件目录".into(), error));
        }
        catalog
    }

    fn scan(&mut self, root: &Path) -> Result<(), String> {
        local_root(root)?;
        if let Ok(false) = root.try_exists() {
            return Ok(());
        }
        check_dir(root)?;
        let mut folders = Vec::new();
        for entry in fs::read_dir(root).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if kind.is_dir() || kind.is_symlink() {
                folders.push(entry.path());
            }
        }
        folders.sort();
        let mut counts = HashMap::new();
        let folder = |p: &Path| {
            p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        for dir in folders {
            match Plugin::read(&dir) {
                Ok((plugin, _)) => {
                    *counts.entry(plugin.meta.id.clone()).or_insert(0) += 1;
                    self.plugins.push(plugin);
                }
                Err(error) => self.problems.push((folder(&dir), error)),
            }
        }
        self.plugins.retain(|plugin| {
            if counts[&plugin.meta.id] == 1 {
                return true;
            }
            self.problems.push((
                folder(&plugin.dir),
                format!("插件 id 重复：{}", plugin.meta.id),
            ));
            false
        });
        Ok(())
    }

    pub fn toggle(&self, id: &str, approvals: &Approvals) -> Result<Approvals, String> {
        let plugin = self
            .plugins
            .iter()
            .find(|p| p.meta.id == id)
            .ok_or("插件不存在，请重新加载")?;
        let mut next = approvals.clone();
        if plugin.enabled(approvals) {
            next.remove(id);
        } else {
            for other in self.plugins.iter().filter(|p| p.enabled(approvals)) {
                for cmd in &plugin.meta.commands {
                    if other.meta.commands.iter().any(|c| c.keyword == cmd.keyword) {
                        return Err(format!(
                            "/{} 已由「{}」使用，请先停用它",
                            cmd.keyword, other.meta.name
                        ));
                    }
                }
            }
            next.insert(id.to_owned(), plugin.fingerprint.clone());
        }
        Ok(next)
    }

    /// If two previously approved folders are restored together, never let
    /// directory ordering decide which process will receive the user's input.
    pub fn conflicts(&self, approvals: &Approvals) -> HashSet<&str> {
        let mut seen = HashSet::new();
        let mut conflicts = HashSet::new();
        if approvals.len() > 1 {
            for p in self.plugins.iter().filter(|p| p.enabled(approvals)) {
                for cmd in &p.meta.commands {
                    if !seen.insert(cmd.keyword.as_str()) {
                        conflicts.insert(cmd.keyword.as_str());
                    }
                }
            }
        }
        conflicts
    }

    pub fn commands<'a>(
        &'a self,
        approvals: &'a Approvals,
    ) -> impl Iterator<Item = (&'a Plugin, &'a Command)> {
        let conflicts = self.conflicts(approvals);
        self.plugins
            .iter()
            .filter(move |p| p.enabled(approvals))
            .flat_map(|p| p.meta.commands.iter().map(move |c| (p, c)))
            .filter(move |(_, c)| !conflicts.contains(c.keyword.as_str()))
    }

    pub fn start(
        &self,
        ctx: &egui::Context,
        approvals: &Approvals,
        id: &str,
        keyword: String,
        input: String,
    ) -> Result<Task, String> {
        let (plugin, command) = self
            .commands(approvals)
            .find(|(p, c)| p.meta.id == id && c.keyword == keyword)
            .ok_or("插件未启用或命令不存在")?;
        let label = format!("{}  ·  {}", plugin.meta.name, command.title);
        let plugin = plugin.clone();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        let (stop, cancelled) = mpsc::channel();
        std::thread::spawn(move || {
            let reply = runtime::execute(
                &plugin,
                &keyword,
                &input,
                &cancelled,
                std::time::Duration::from_secs(10),
            );
            if tx.send(reply).is_ok() {
                ctx.request_repaint();
            }
        });
        Ok(Task {
            label,
            rx,
            _stop: stop,
            result: None,
        })
    }
}

/// Each query owns both its response and the lifetime of the plugin process.
/// Dropping this on edit, Escape or focus loss cancels the worker, without any
/// global signal that could accidentally update a later invocation.
pub struct Task {
    pub label: String,
    pub result: Option<Result<String, String>>,
    rx: mpsc::Receiver<Result<String, String>>,
    _stop: mpsc::Sender<()>,
}

impl Task {
    pub fn poll(&mut self) {
        if self.result.is_none() {
            self.result = match self.rx.try_recv() {
                Ok(reply) => Some(reply),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(Err("插件任务已中断".into())),
            };
        }
    }
}

#[derive(Default)]
pub struct Manager {
    pub root: Option<PathBuf>,
    pub catalog: Catalog,
    scan: Option<mpsc::Receiver<Catalog>>,
}

impl Manager {
    pub fn loading(&self) -> bool {
        self.scan.is_some()
    }

    pub fn reload(&mut self, ctx: &egui::Context) {
        if self.loading() {
            return;
        }
        self.catalog = Catalog::default();
        let Some(root) = self.root.clone() else {
            #[cfg(windows)]
            let reason = "无法获取 APPDATA 路径";
            #[cfg(not(windows))]
            let reason = "无法获取数据目录路径";
            self.catalog
                .problems
                .push(("插件目录".into(), reason.into()));
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.scan = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Catalog::load(&root));
            ctx.request_repaint();
        });
    }

    pub fn poll(&mut self) -> bool {
        let Some(scan) = &self.scan else {
            return false;
        };
        match scan.try_recv() {
            Ok(catalog) => self.catalog = catalog,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => self
                .catalog
                .problems
                .push(("插件目录".into(), "加载中断，请重试".into())),
        }
        self.scan = None;
        true
    }
}

pub fn ensure_directory(root: &Path) -> Result<(), String> {
    local_root(root)?;
    fs::create_dir_all(root).map_err(|e| e.to_string())?;
    check_dir(root)
}

pub fn install_example(root: &Path) -> Result<(), String> {
    ensure_directory(root)?;
    let dir = root.join("text-tools");
    fs::create_dir(&dir).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            "text-tools 目录已存在，未覆盖已有文件".to_owned()
        } else {
            e.to_string()
        }
    })?;
    #[cfg(windows)]
    for (name, bytes) in [
        (
            "main.ps1",
            &include_bytes!("../../examples/plugins/text-tools/main.ps1")[..],
        ),
        (
            "plugin.json",
            &include_bytes!("../../examples/plugins/text-tools/plugin.json")[..],
        ),
    ] {
        File::create_new(dir.join(name))
            .and_then(|mut f| f.write_all(bytes))
            .map_err(|e| format!("无法写入示例：{e}"))?;
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;

        for (name, bytes, make_executable) in [
            (
                "main.py",
                &include_bytes!("../../examples/plugins/text-tools/main.py")[..],
                true,
            ),
            (
                "plugin.json",
                &include_bytes!("../../examples/plugins/text-tools/plugin.macos.json")[..],
                false,
            ),
        ] {
            let mut file =
                File::create_new(dir.join(name)).map_err(|e| format!("无法写入示例：{e}"))?;
            file.write_all(bytes)
                .map_err(|e| format!("无法写入示例：{e}"))?;
            if make_executable {
                file.set_permissions(fs::Permissions::from_mode(0o755))
                    .map_err(|e| format!("无法写入示例：{e}"))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
