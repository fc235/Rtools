//! Resolve an existing per-user folder only when the app menu requests it.
use super::{AppTarget, local_path, wide};
use std::{
    env,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        UI::Shell::CommandLineToArgvW,
    },
    core::PCWSTR,
};

pub fn open_data_directory(target: &str, saved: Option<&Path>) -> Result<(), String> {
    let folder = data_directory(target, saved)?;
    super::super::open(&folder)
}

fn data_directory(target: &str, saved: Option<&Path>) -> Result<String, String> {
    let path = saved
        .map(Path::to_owned)
        .or_else(|| detect(target))
        .ok_or("未找到数据目录，按住 Shift 点击「打开数据目录」可指定")?;
    if path.to_str().and_then(local_path).is_none() || !path.is_dir() {
        return Err("数据目录已失效，按住 Shift 点击「打开数据目录」可重新指定".into());
    }
    path.into_os_string()
        .into_string()
        .map_err(|_| "数据目录路径无效".into())
}

fn detect(target: &str) -> Option<PathBuf> {
    let local = PathBuf::from(env::var_os("LOCALAPPDATA")?);
    if let Some(id) = target.strip_prefix(r"shell:AppsFolder\") {
        return package_folder(&local, id);
    }
    let app = AppTarget::resolve(target).ok()?;
    let roaming = PathBuf::from(env::var_os("APPDATA")?);
    desktop_folder(&app, Path::new(target), &roaming, &local)
}

fn package_folder(local: &Path, id: &str) -> Option<PathBuf> {
    let (family, app) = id.split_once('!')?;
    if app.is_empty()
        || !family.contains('_')
        || !family
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return None;
    }
    let path = local.join("Packages").join(family);
    path.is_dir().then_some(path)
}

fn desktop_folder(app: &AppTarget, target: &Path, roaming: &Path, local: &Path) -> Option<PathBuf> {
    let exe = local_path(&app.path)?;
    let install = exe.parent()?;
    let stem = exe.file_stem()?.to_str()?;
    let name = stem.to_ascii_lowercase();
    // Portable VS Code keeps its profiles next to Code.exe.
    if name == "code" && install.join("data").is_dir() {
        return Some(install.join("data"));
    }
    if let Some(dir) = user_data_argument(&app.arguments) {
        // A missing custom profile must not silently open another profile.
        return local_path(&dir).filter(|p| p.is_dir()).map(Path::to_owned);
    }
    let known = match name.as_str() {
        "chrome" => Some(local.join(r"Google\Chrome\User Data")),
        "msedge" => Some(local.join(r"Microsoft\Edge\User Data")),
        "firefox" => Some(roaming.join(r"Mozilla\Firefox")),
        "qq" => Some(roaming.join(r"Tencent\QQ")),
        "wechat" => Some(roaming.join(r"Tencent\WeChat")),
        "weixin" => Some(roaming.join(r"Tencent\Weixin")),
        _ => None,
    };
    if let Some(dir) = known.filter(|p| p.is_dir()) {
        return Some(dir);
    }

    // Check exact app/shortcut names and vendor/product pairs. Don't scan the
    // user's profile or mistake an installation under Local for app data.
    let mut names = vec![PathBuf::from(stem)];
    if let Some(alias) = target.file_stem().and_then(|n| n.to_str())
        && !alias.eq_ignore_ascii_case(stem)
    {
        names.push(PathBuf::from(alias));
    }
    let product = if install
        .file_name()
        .is_some_and(|s| s.eq_ignore_ascii_case("bin") || s.eq_ignore_ascii_case("Application"))
    {
        install.parent()?
    } else {
        install
    };
    if let Some(vendor) = product.parent().and_then(Path::file_name)
        && let Some(folder) = product.file_name()
    {
        names.push(Path::new(vendor).join(folder));
        names.push(Path::new(vendor).join(stem));
    }
    if matches!(name.as_str(), "app" | "main" | "launcher" | "start")
        && let Some(folder) = product.file_name()
    {
        names.insert(0, PathBuf::from(folder));
    }
    let low = local.with_file_name("LocalLow");
    for root in [roaming, local, &low] {
        for name in &names {
            let dir = root.join(name);
            if name
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
            {
                continue;
            }
            if dir.is_dir()
                && !exe
                    .ancestors()
                    .any(|a| a.as_os_str().eq_ignore_ascii_case(&dir))
            {
                return Some(dir);
            }
        }
    }
    ["User Data", "data"]
        .into_iter()
        .map(|name| install.join(name))
        .find(|p| p.is_dir())
}

fn user_data_argument(arguments: &str) -> Option<String> {
    if !arguments.contains("--user-data-dir") {
        return None;
    }
    // Supply argv[0] because Windows parses the executable differently. Never
    // execute the shortcut or interpret its arguments as a shell command.
    let line = wide(&format!("app.exe {arguments}"));
    let mut count = 0;
    let args = unsafe {
        let argv = CommandLineToArgvW(PCWSTR(line.as_ptr()), &mut count);
        if argv.is_null() {
            return None;
        }
        let args = std::slice::from_raw_parts(argv, count as usize)
            .iter()
            .map(|arg| arg.to_string())
            .collect::<Result<Vec<_>, _>>();
        let _ = LocalFree(Some(HLOCAL(argv.cast())));
        args.ok()?
    };
    let mut args = args.into_iter().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--" {
            break;
        }
        if arg == "--user-data-dir" {
            return Some(args.next().unwrap_or_default());
        }
        if let Some(dir) = arg.strip_prefix("--user-data-dir=") {
            return Some(dir.into());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn folder(parent: &Path, name: &str) -> PathBuf {
        let path = parent.join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn windows_shortcut_resolves_its_own_profile_without_launching() -> windows::core::Result<()> {
        use windows::{
            Win32::{
                System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile},
                UI::Shell::{IShellLinkW, ShellLink},
            },
            core::Interface,
        };
        let _com = crate::platform::shell::init_com().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let profile = folder(tmp.path(), "独立配置 1");
        let args = format!(r#"--user-data-dir="{}""#, profile.display());
        let exe = tmp.path().join("FakeBrowser.exe");
        fs::write(&exe, [])?;
        let shortcut = tmp.path().join("快捷方式.lnk");
        let target = shortcut.to_str().unwrap();
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(PCWSTR(wide(exe.to_str().unwrap()).as_ptr()))?;
            link.SetArguments(PCWSTR(wide(&args).as_ptr()))?;
            link.cast::<IPersistFile>()?
                .Save(PCWSTR(wide(target).as_ptr()), true)?;
        }
        assert_eq!(
            data_directory(target, None).unwrap(),
            profile.to_str().unwrap()
        );
        let custom = folder(tmp.path(), "自定义");
        assert_eq!(
            data_directory(target, Some(&custom)).unwrap(),
            custom.to_str().unwrap()
        );
        Ok(())
    }

    #[test]
    fn profiles_and_manual_choices_never_fall_back_to_another_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = folder(tmp.path(), "我的 配置");
        let chrome = folder(tmp.path(), r"Google\Chrome\User Data");
        let path = Path::new(r"C:\Applications\Chrome.exe");
        let mut app = AppTarget::resolve(path.to_str().unwrap()).unwrap();
        let detect = |app: &AppTarget| desktop_folder(app, path, tmp.path(), tmp.path());
        assert_eq!(detect(&app), Some(chrome));
        for separator in ["=", " "] {
            app.arguments = format!(
                r#"--flag --user-data-dir{separator}"{}" --other"#,
                profile.display()
            );
            assert_eq!(detect(&app).as_deref(), Some(profile.as_path()));
        }
        let target = path.to_str().unwrap();
        assert_eq!(
            data_directory(target, Some(&profile)).unwrap(),
            profile.to_str().unwrap()
        );
        fs::remove_dir(&profile).unwrap();
        assert!(detect(&app).is_none());
        assert!(data_directory(target, Some(&profile)).is_err());
        fs::write(&profile, []).unwrap();
        assert!(data_directory(target, Some(&profile)).is_err());
    }

    #[test]
    fn exact_app_names_shortcuts_vendor_and_portable_data_are_supported() {
        let tmp = tempfile::tempdir().unwrap();
        let local = folder(tmp.path(), "Local");
        let roaming = folder(tmp.path(), "Roaming");
        let install = folder(&local, r"Programs\Vendor\Editor\bin");
        let app = AppTarget::resolve(install.join("Editor.exe").to_str().unwrap()).unwrap();
        let detect = || desktop_folder(&app, Path::new(r"C:\Desktop\编辑器.lnk"), &roaming, &local);
        folder(&roaming, "Editor Pro");
        assert_eq!(detect(), None);
        assert_eq!(Some(folder(&install, "data")), detect());
        assert_eq!(
            Some(folder(tmp.path(), r"LocalLow\Vendor\Editor")),
            detect()
        );
        assert_eq!(Some(folder(&local, "Editor")), detect());
        assert_eq!(Some(folder(&roaming, "编辑器")), detect());
        assert_eq!(Some(folder(&roaming, "Editor")), detect());
    }

    #[test]
    fn package_family_is_one_exact_path_component() {
        let tmp = tempfile::tempdir().unwrap();
        let package = folder(tmp.path(), r"Packages\Publisher.Product_123");
        assert_eq!(
            package_folder(tmp.path(), "Publisher.Product_123!App"),
            Some(package)
        );
        for id in [
            "Publisher.Product_123!",
            "missing_123!App",
            r"..\Packages\Publisher.Product_123!App",
        ] {
            assert!(package_folder(tmp.path(), id).is_none());
        }
    }
}
