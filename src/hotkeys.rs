//! Hotkeys are registered on the eframe thread. One event handler forwards
//! IDs; the current bindings (not the launch-time IDs) determine their actions.
use crate::store::Shortcuts;
use global_hotkey::{
    GlobalHotKeyManager,
    hotkey::{Code, HotKey, Modifiers},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bindings {
    pub show: Option<HotKey>,
    pub translate: Option<HotKey>,
}

#[derive(Default)]
pub struct Hotkeys {
    pub active: Bindings,
    manager: Option<GlobalHotKeyManager>,
}

impl Hotkeys {
    pub fn start(config: &Shortcuts) -> Self {
        let mut keys = Self {
            manager: GlobalHotKeyManager::new().ok(),
            ..Self::default()
        };
        // A saved combination may have been taken since the previous launch.
        // Keep the launcher accessible without overwriting the user's preference.
        let _ = keys.change(config, true, || Ok(()));
        keys
    }

    pub fn apply(
        &mut self,
        config: &Shortcuts,
        save: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        self.change(config, false, save)
    }

    pub fn needs_retry(&self, config: &Shortcuts) -> bool {
        if self.manager.is_none() {
            return false;
        }
        let show_ok = match &config.show {
            Some(spec) => parse(spec).ok() == self.active.show,
            None => self.active.show.is_some(),
        };
        let translate_ok = !config.keyboard_translation
            || match &config.translate {
                Some(spec) => parse(spec).ok() == self.active.translate,
                None => self.active.translate.is_some(),
            };
        !show_ok || !translate_ok
    }

    /// Recheck saved bindings without rewriting settings. This is used after
    /// startup fallback, because another application may release the saved
    /// key while rtools is still running.
    pub fn retry(&mut self, config: &Shortcuts) -> bool {
        let Some(manager) = self.manager.as_ref() else {
            return false;
        };
        let previous = self.active;
        let next = self.active.retry(config, |key, enable| {
            if enable {
                manager.register(key).is_ok()
            } else {
                manager.unregister(key).is_ok()
            }
        });
        self.active = next;
        self.active != previous
    }

    fn change(
        &mut self,
        config: &Shortcuts,
        startup: bool,
        save: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let manager = self
            .manager
            .as_ref()
            .ok_or("全局快捷键不可用，请重新启动 rtools")?;
        self.active = self.active.replace(
            config,
            startup,
            |key, enable| {
                if enable {
                    manager.register(key).is_ok()
                } else {
                    manager.unregister(key).is_ok()
                }
            },
            save,
        )?;
        Ok(())
    }
}

pub fn label(key: HotKey) -> String {
    let mut text = String::new();
    #[cfg(target_os = "macos")]
    let names = [
        (Modifiers::CONTROL, "Ctrl+"),
        (Modifiers::ALT, "Option+"),
        (Modifiers::SHIFT, "Shift+"),
        (Modifiers::META, "Cmd+"),
    ];
    #[cfg(not(target_os = "macos"))]
    let names = [
        (Modifiers::CONTROL, "Ctrl+"),
        (Modifiers::ALT, "Alt+"),
        (Modifiers::SHIFT, "Shift+"),
        (Modifiers::META, "Win+"),
    ];
    for (flag, name) in names {
        if key.mods.contains(flag) {
            text.push_str(name);
        }
    }
    let name = key.key.to_string();
    text.push_str(
        name.strip_prefix("Key")
            .or_else(|| name.strip_prefix("Digit"))
            .unwrap_or(&name),
    );
    text
}

pub fn parse(spec: &str) -> Result<HotKey, String> {
    let key = spec
        .parse::<HotKey>()
        .map_err(|_| "不支持该按键，请换一组快捷键")?;
    if matches!(
        key.key,
        Code::ControlLeft
            | Code::ControlRight
            | Code::AltLeft
            | Code::AltRight
            | Code::ShiftLeft
            | Code::ShiftRight
            | Code::MetaLeft
            | Code::MetaRight
    ) {
        return Err("请在修饰键之外再按一个主键".into());
    }
    let function = key
        .key
        .to_string()
        .strip_prefix('F')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=24).contains(&n));
    if !function
        && !key
            .mods
            .intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::META)
    {
        #[cfg(target_os = "macos")]
        return Err("请按 Cmd、Option 或 Ctrl 加其他键，也可以单独使用功能键".into());
        #[cfg(not(target_os = "macos"))]
        return Err("请按 Ctrl 或 Alt 加其他键，也可以单独使用功能键".into());
    }
    // In particular Ctrl+C / Cmd+C must remain available for selection fallback.
    #[cfg(target_os = "macos")]
    const RESERVED: &[&str] = &[
        "meta+c",
        "meta+x",
        "meta+v",
        "meta+q",
        "meta+w",
        "meta+h",
        "meta+tab",
        "meta+comma",
        "meta+enter",
        "meta+space",
        "ctrl+c",
        "ctrl+x",
        "ctrl+v",
        "ctrl+comma",
        "ctrl+enter",
    ];
    #[cfg(not(target_os = "macos"))]
    const RESERVED: &[&str] = &[
        "ctrl+c",
        "ctrl+x",
        "ctrl+v",
        "ctrl+insert",
        "ctrl+comma",
        "ctrl+enter",
        "alt+f4",
        "alt+tab",
        "ctrl+alt+delete",
    ];
    if key.key == Code::F12
        || RESERVED
            .iter()
            .any(|s| s.parse::<HotKey>().ok() == Some(key))
    {
        return Err(format!("{} 是保留快捷键，请更换", label(key)));
    }
    Ok(key)
}

impl Bindings {
    pub fn key(self, id: u32) -> Option<HotKey> {
        [self.show, self.translate]
            .into_iter()
            .flatten()
            .find(|k| k.id() == id)
    }

    /// Register only the difference, keeping old keys active until both new
    /// bindings and the settings file succeed. Swapping the two costs no calls.
    fn replace(
        self,
        config: &Shortcuts,
        startup: bool,
        mut set: impl FnMut(HotKey, bool) -> bool,
        save: impl FnOnce() -> Result<(), String>,
    ) -> Result<Self, String> {
        let mut added = Vec::new();
        let mut used = Vec::new();
        let mut reserve = |spec: &str| -> Result<HotKey, String> {
            let key = parse(spec)?;
            if used.contains(&key) {
                return Err("唤起和翻译不能使用相同的快捷键".into());
            }
            if self.key(key.id()).is_none() {
                if !set(key, true) {
                    return Err(format!("{} 已被占用或无法注册，请换一组", label(key)));
                }
                added.push(key);
            }
            used.push(key);
            Ok(key)
        };
        let attempt = (|| {
            let mut next = Self::default();
            let mut requested = |spec: &Option<String>| match spec {
                Some(spec) if startup => Ok(reserve(spec).ok()),
                Some(spec) => reserve(spec).map(Some),
                None => Ok(None),
            };
            // Explicit choices have priority over either automatic binding.
            next.show = requested(&config.show)?;
            if config.keyboard_translation {
                next.translate = requested(&config.translate)?;
            }
            let mut automatic = |env: &str, defaults: &[&str]| {
                std::env::var(env)
                    .ok()
                    .as_deref()
                    .into_iter()
                    .chain(defaults.iter().copied())
                    .find_map(|s| reserve(s).ok())
            };
            if next.show.is_none() {
                #[cfg(target_os = "macos")]
                const SHOW_DEFAULTS: &[&str] = &["alt+Space", "ctrl+alt+Space", "alt+KeyR"];
                #[cfg(not(target_os = "macos"))]
                const SHOW_DEFAULTS: &[&str] = &["alt+Space", "ctrl+Space", "alt+KeyR"];
                next.show = automatic("RTOOLS_HOTKEY", SHOW_DEFAULTS);
            }
            if config.keyboard_translation && next.translate.is_none() {
                next.translate = automatic(
                    "RTOOLS_TRANSLATE_HOTKEY",
                    &["ctrl+alt+KeyT", "alt+KeyQ", "ctrl+alt+KeyF"],
                );
            }
            if !startup && next.show.is_none() {
                return Err("没有可用的唤起快捷键，请手动指定".into());
            }
            if !startup && config.keyboard_translation && next.translate.is_none() {
                return Err("没有可用的翻译快捷键，请手动指定或关闭键盘翻译".into());
            }
            save()?;
            Ok(next)
        })();
        let next = match attempt {
            Ok(next) => next,
            Err(error) => {
                for key in added {
                    set(key, false);
                }
                return Err(error);
            }
        };
        for old in [self.show, self.translate].into_iter().flatten() {
            if next.key(old.id()).is_none() {
                set(old, false);
            }
        }
        Ok(next)
    }

    fn retry(self, config: &Shortcuts, set: impl FnMut(HotKey, bool) -> bool) -> Self {
        self.replace(config, true, set, || Ok(())).unwrap_or(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixed() -> Shortcuts {
        Shortcuts {
            show: Some("alt+space".into()),
            translate: Some("alt+q".into()),
            ..Default::default()
        }
    }
    fn old() -> Bindings {
        Bindings {
            show: parse("alt+Space").ok(),
            translate: parse("alt+KeyQ").ok(),
        }
    }

    #[test]
    fn labels_and_protected_keys() {
        #[cfg(target_os = "macos")]
        {
            assert_eq!(label(parse("ctrl+alt+KeyT").unwrap()), "Ctrl+Option+T");
            assert_eq!(label(parse("alt+Space").unwrap()), "Option+Space");
            assert_eq!(label(parse("meta+KeyK").unwrap()), "Cmd+K");
        }
        #[cfg(not(target_os = "macos"))]
        {
            assert_eq!(label(parse("ctrl+alt+KeyT").unwrap()), "Ctrl+Alt+T");
            assert_eq!(label(parse("alt+Space").unwrap()), "Alt+Space");
            assert_eq!(label(parse("meta+KeyK").unwrap()), "Win+K");
        }
        assert_eq!(label(parse("ctrl+shift+1").unwrap()), "Ctrl+Shift+1");
        assert!(parse("F8").is_ok());
        for key in [
            "c",
            "shift+d",
            "F12",
            "ctrl+enter",
            "ctrl+comma",
            "ctrl+ControlLeft",
            "alt+AltRight",
            "ctrl+shift+ShiftLeft",
            "ctrl+KeyC",
            "ctrl+v",
        ] {
            assert!(parse(key).is_err(), "{key}");
        }
        #[cfg(target_os = "macos")]
        for key in [
            "meta+c",
            "meta+x",
            "meta+v",
            "meta+q",
            "meta+w",
            "meta+h",
            "meta+tab",
            "meta+comma",
            "meta+enter",
            "meta+space",
        ] {
            assert!(parse(key).is_err(), "{key}");
        }
        #[cfg(not(target_os = "macos"))]
        for key in ["alt+f4", "alt+tab", "ctrl+insert", "ctrl+alt+delete"] {
            assert!(parse(key).is_err(), "{key}");
        }
    }

    #[test]
    #[ignore = "temporarily registers Ctrl+Alt+Shift+F21 through F24 on Windows"]
    fn live_hotkey_rebind_rollback_and_disable() {
        let spec = |n| format!("Ctrl+Alt+Shift+F{n}");
        let mut config = Shortcuts {
            show: Some(spec(21)),
            translate: Some(spec(22)),
            ..Default::default()
        };
        let mut keys = Hotkeys::start(&config);
        let original = keys.active;
        let key = |n| parse(&spec(n)).unwrap();
        assert_eq!(original.show, Some(key(21)));
        assert_eq!(original.translate, Some(key(22)));
        let other = GlobalHotKeyManager::new().unwrap();
        other.register(key(24)).unwrap();
        config.show = Some(spec(23));
        config.translate = Some(spec(24));
        assert!(
            keys.apply(&config, || panic!("must not save on conflict"))
                .is_err()
        );
        assert_eq!(keys.active, original);
        other.register(key(23)).unwrap();
        other.unregister(key(23)).unwrap();
        other.unregister(key(24)).unwrap();
        assert!(keys.apply(&config, || Err("write failed".into())).is_err());
        assert_eq!(keys.active, original);
        keys.apply(&config, || Ok(())).unwrap();
        assert_eq!(keys.active.show, Some(key(23)));
        assert_eq!(keys.active.translate, Some(key(24)));
        other.register(key(21)).unwrap();
        other.register(key(22)).unwrap();
        config.keyboard_translation = false;
        keys.apply(&config, || Ok(())).unwrap();
        assert_eq!(keys.active.translate, None);
        other.register(key(24)).unwrap();
    }

    #[test]
    fn registration_failure_releases_only_new_keys_and_never_saves() {
        let mut config = fixed();
        config.show = Some("ctrl+alt+u".into());
        config.translate = Some("ctrl+alt+y".into());
        let mut calls = Vec::new();
        let result = old().replace(
            &config,
            false,
            |key, add| {
                calls.push((label(key), add));
                key.key != Code::KeyY
            },
            || panic!(),
        );
        assert!(result.is_err());
        #[cfg(target_os = "macos")]
        let expected = [
            ("Ctrl+Option+U".into(), true),
            ("Ctrl+Option+Y".into(), true),
            ("Ctrl+Option+U".into(), false),
        ];
        #[cfg(not(target_os = "macos"))]
        let expected = [
            ("Ctrl+Alt+U".into(), true),
            ("Ctrl+Alt+Y".into(), true),
            ("Ctrl+Alt+U".into(), false),
        ];
        assert_eq!(calls, expected);
    }
    #[test]
    fn swaps_reuse_registrations_and_duplicate_keys_are_rejected() {
        let mut config = fixed();
        std::mem::swap(&mut config.show, &mut config.translate);
        let swapped = old()
            .replace(&config, false, |_, _| panic!(), || Ok(()))
            .unwrap();
        assert_eq!(swapped.translate, old().show);
        assert_eq!(swapped.show, old().translate);
        config.translate = Some("Alt+KeyQ".into());
        assert!(
            old()
                .replace(&config, false, |_, _| panic!(), || panic!())
                .is_err()
        );
    }
    #[test]
    fn mouse_only_mode_releases_the_keyboard_binding_after_successful_save() {
        let mut config = fixed();
        config.keyboard_translation = false;
        assert!(
            old()
                .replace(
                    &config,
                    false,
                    |_, _| panic!(),
                    || Err("write failed".into())
                )
                .is_err()
        );
        let mut removed = vec![];
        let new = old()
            .replace(
                &config,
                false,
                |k, on| {
                    assert!(!on);
                    removed.push(k);
                    true
                },
                || Ok(()),
            )
            .unwrap();
        assert_eq!(new.show, old().show);
        assert!(new.translate.is_none());
        assert_eq!(removed, [old().translate.unwrap()]);
    }

    #[test]
    fn retry_restores_a_requested_key_after_fallback_becomes_available() {
        let config = Shortcuts {
            show: Some("alt+space".into()),
            translate: Some("alt+q".into()),
            ..Default::default()
        };
        let fallback = Bindings {
            show: Some(parse("ctrl+space").unwrap()),
            translate: old().translate,
        };
        let mut calls = Vec::new();
        let restored = fallback.retry(&config, |key, enabled| {
            calls.push((label(key), enabled));
            true
        });
        assert_eq!(restored.show, old().show);
        assert_eq!(restored.translate, old().translate);
        #[cfg(target_os = "macos")]
        let expected = [("Option+Space".into(), true), ("Ctrl+Space".into(), false)];
        #[cfg(not(target_os = "macos"))]
        let expected = [("Alt+Space".into(), true), ("Ctrl+Space".into(), false)];
        assert_eq!(calls, expected);
    }
}
