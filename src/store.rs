//! Small persisted state: launch counts and settings, stored as JSON in %APPDATA%\rtools.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct Shortcuts {
    /// None keeps the existing environment/default fallback list.
    pub show: Option<String>,
    pub translate: Option<String>,
    pub keyboard_translation: bool,
    #[serde(alias = "middle_translation")]
    pub middle_panel: bool,
    pub hold_ms: u32,
}

impl Default for Shortcuts {
    fn default() -> Self {
        Self {
            show: None,
            translate: None,
            keyboard_translation: true,
            middle_panel: true,
            hold_ms: 500,
        }
    }
}

impl Shortcuts {
    pub const MIN_MS: u32 = 250;
    pub const MAX_MS: u32 = 1500;

    pub fn middle_delay(&self) -> Option<u32> {
        self.middle_panel
            .then(|| self.hold_ms.clamp(Self::MIN_MS, Self::MAX_MS))
    }
}

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
pub struct Store {
    /// target → launch count
    pub usage: HashMap<String, u32>,
    pub shortcuts: Shortcuts,
    pub app_dirs: Vec<PathBuf>,
    /// Individually added applications, never their parent directories.
    pub app_files: Vec<PathBuf>,
    pub enabled_plugins: crate::plugins::Approvals,
}

pub fn directory() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("rtools"))
}

fn path() -> Option<PathBuf> {
    let dir = directory()?;
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("state.json"))
}

impl Store {
    pub fn load() -> Self {
        let mut store: Self = path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        store.shortcuts.hold_ms = store
            .shortcuts
            .hold_ms
            .clamp(Shortcuts::MIN_MS, Shortcuts::MAX_MS);
        store
    }

    fn write_to(&self, file: &Path) -> std::io::Result<()> {
        let temporary = file.with_extension("json.tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(temporary, file)
    }

    pub fn save(&self) -> Result<(), String> {
        let file = path().ok_or("无法打开设置目录，请检查 APPDATA 权限")?;
        self.write_to(&file)
            .map_err(|_| "无法写入设置，请检查文件权限".to_owned())
    }

    pub fn record_launch(&mut self, target: &str) {
        let count = self.usage.entry(target.to_string()).or_default();
        *count = count.saturating_add(1);
        let _ = self.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_middle_preference_still_controls_the_panel() {
        let shortcuts: Shortcuts =
            serde_json::from_str(r#"{"middle_translation":false,"hold_ms":850}"#).unwrap();
        assert_eq!(shortcuts.middle_delay(), None);
        assert_eq!(shortcuts.hold_ms, 850);
    }

    #[test]
    fn old_state_gets_middle_click_and_keeps_usage_when_saving_preferences() {
        let mut store: Store = serde_json::from_str(r#"{"usage":{"app":7}}"#).unwrap();
        assert_eq!(store.shortcuts.middle_delay(), Some(500));
        assert!(store.enabled_plugins.is_empty());
        store
            .enabled_plugins
            .insert("test".into(), "approved fingerprint".into());
        assert!(store.app_dirs.is_empty());
        assert!(store.app_files.is_empty());
        let path =
            std::env::temp_dir().join(format!("rtools-settings-{}.json", std::process::id()));
        store.write_to(&path).unwrap();
        store.shortcuts.show = Some("alt+KeyU".into());
        store.shortcuts.keyboard_translation = false;
        store.shortcuts.hold_ms = 750;
        store.app_dirs.push(PathBuf::from(r"D:\应用 目录"));
        store
            .app_files
            .push(PathBuf::from(r"D:\应用 目录\独立软件.exe"));
        store.write_to(&path).unwrap();
        let saved: Store = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(saved.usage["app"], 7);
        assert_eq!(saved.shortcuts, store.shortcuts);
        assert_eq!(saved.app_dirs, store.app_dirs);
        assert_eq!(saved.app_files, store.app_files);
        assert_eq!(saved.enabled_plugins, store.enabled_plugins);
        store.shortcuts.middle_panel = false;
        assert_eq!(store.shortcuts.middle_delay(), None);
    }
}
