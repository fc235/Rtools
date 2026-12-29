//! macOS per-user login startup via a LaunchAgent plist. The plist file is the source of truth.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::PathBuf;

pub const ARG: &str = "--background";
const LABEL: &str = "com.rtools.launcher";

fn plist_path() -> Result<PathBuf, String> {
    #[cfg(not(test))]
    {
        let home = std::env::var_os("HOME").ok_or_else(|| "无法定位用户目录".to_string())?;
        Ok(PathBuf::from(home)
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LABEL}.plist")))
    }
    // Tests never touch the real ~/Library/LaunchAgents directory.
    #[cfg(test)]
    {
        Ok(std::env::temp_dir().join(format!("rtools-startup-test-{}.plist", std::process::id())))
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn render_plist(exe: &str) -> String {
    let label = xml_escape(LABEL);
    let exe = xml_escape(exe);
    let arg = xml_escape(ARG);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>Label</key>\n\
         \t<string>{label}</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         \t\t<string>{exe}</string>\n\
         \t\t<string>{arg}</string>\n\
         \t</array>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         \t<key>ProcessType</key>\n\
         \t<string>Interactive</string>\n\
         </dict>\n\
         </plist>\n"
    )
}

fn expected_plist() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|_| "无法定位当前程序".to_string())?;
    let exe_str = exe
        .to_str()
        .ok_or_else(|| "程序路径包含无效字符，无法设置开机启动".to_string())?;
    Ok(render_plist(exe_str))
}

pub fn enabled() -> Result<bool, String> {
    let path = plist_path()?;
    match std::fs::read(&path) {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!("无法读取开机启动项（{err}）")),
        Ok(bytes) if bytes == expected_plist()?.as_bytes() => Ok(true),
        Ok(_) => Err("存在其他同名启动项，未修改".into()),
    }
}

fn set(enable: bool) -> Result<(), String> {
    let path = plist_path()?;
    if enable {
        let content = expected_plist()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("无法修改开机启动项（{err}）"))?;
        }
        let mut tmp_os = OsString::from(path.as_os_str());
        tmp_os.push(".tmp");
        let tmp = PathBuf::from(tmp_os);
        std::fs::write(&tmp, content.as_bytes())
            .map_err(|err| format!("无法修改开机启动项（{err}）"))?;
        if let Err(err) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("无法修改开机启动项（{err}）"));
        }
        Ok(())
    } else {
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
            Err(err) => Err(format!("无法修改开机启动项（{err}）")),
        }
    }
}

/// Keep startup, the settings file and hotkey registration in sync on failure.
pub fn change(enable: bool, save: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let was_enabled = enabled()?;
    if enable == was_enabled {
        return save();
    }
    set(enable)?;
    if let Err(err) = save() {
        if enabled() != Ok(enable) || set(was_enabled).is_err() {
            return Err(format!("{err}，请重新检查开机启动项"));
        }
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn xml_escape_escapes_all_special_chars() {
        assert_eq!(
            xml_escape(r#"/Applications/R&T <"dev">'s/rtools"#),
            "/Applications/R&amp;T &lt;&quot;dev&quot;&gt;&apos;s/rtools"
        );
    }

    #[test]
    fn enable_disable_rollback_and_conflict() {
        let path = plist_path().unwrap();
        let _cleanup = Cleanup(path.clone());
        let _ = std::fs::remove_file(&path);

        assert_eq!(enabled(), Ok(false));

        // Failed save rolls back enabling.
        let err = change(true, || Err("保存失败".into())).unwrap_err();
        assert_eq!(err, "保存失败");
        assert_eq!(enabled(), Ok(false));
        assert!(!path.exists());

        // Successful enable creates matching plist.
        change(true, || Ok(())).unwrap();
        assert_eq!(enabled(), Ok(true));
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("<string>com.rtools.launcher</string>"));
        assert!(content.contains("<string>--background</string>"));
        assert!(content.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(content.contains("<key>ProcessType</key>\n\t<string>Interactive</string>"));

        // Failed save rolls back disabling.
        let err = change(false, || Err("保存失败".into())).unwrap_err();
        assert_eq!(err, "保存失败");
        assert_eq!(enabled(), Ok(true));

        // Successful disable removes plist.
        change(false, || Ok(())).unwrap();
        assert_eq!(enabled(), Ok(false));
        assert!(!path.exists());

        // Unrelated content at the same path reports a conflict and refuses modification.
        std::fs::write(&path, b"not our plist").unwrap();
        assert_eq!(enabled(), Err("存在其他同名启动项，未修改".into()));
        assert_eq!(
            change(true, || Ok(())),
            Err("存在其他同名启动项，未修改".into())
        );
    }
}
