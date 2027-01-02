//! Extra actions for the launcher's local application entries.
mod data;
pub use data::open_data_directory;

use super::{reveal, wide};
use crate::search::{executable, local_path};
use std::{io, path::Path, ptr::null};
use windows::{
    Win32::{
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ},
        UI::Shell::{IShellLinkW, ShellLink},
    },
    core::{Interface, PCWSTR},
};
use windows_sys::Win32::{
    Foundation::ERROR_CANCELLED,
    UI::{
        Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW},
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
};

struct AppTarget {
    path: String,
    arguments: String,
    directory: String,
    show: i32,
}

impl AppTarget {
    fn resolve(target: &str) -> Result<Self, String> {
        let path = local_path(target).ok_or("此应用没有可定位的本地文件")?;
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
        {
            let app = Self::shortcut(target).map_err(|_| "无法读取快捷方式，请检查文件是否有效")?;
            if app.path.is_empty() {
                return Err("此快捷方式没有可定位的目标文件".into());
            }
            return Ok(app);
        }
        Ok(Self {
            path: target.into(),
            arguments: String::new(),
            directory: String::new(),
            show: SW_SHOWNORMAL,
        })
    }

    fn shortcut(target: &str) -> windows::core::Result<Self> {
        // Keep the original argument string and quoting up to the Windows
        // command-line limit. An empty field may return S_FALSE.
        let mut buf = vec![0u16; 32768];
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let file: IPersistFile = link.cast()?;
            file.Load(PCWSTR(wide(target).as_ptr()), STGM_READ)?;
            Ok(Self {
                path: read_field(&mut buf, |b| link.GetPath(b, std::ptr::null_mut(), 0))?,
                arguments: read_field(&mut buf, |b| link.GetArguments(b))?,
                directory: read_field(&mut buf, |b| link.GetWorkingDirectory(b))?,
                show: link.GetShowCmd()?.0,
            })
        }
    }

    fn for_admin(target: &str) -> Result<Self, String> {
        let mut app = Self::resolve(target)?;
        let path = local_path(&app.path)
            .filter(|p| executable(p))
            .ok_or("仅支持以管理员身份运行本地程序或脚本")?;
        if !path.is_file() {
            return Err("程序可能已经移动或删除".into());
        }
        if app.directory.is_empty() {
            app.directory = path
                .parent()
                .and_then(Path::to_str)
                .unwrap_or_default()
                .into();
        }
        Ok(app)
    }
}

fn read_field(
    buf: &mut [u16],
    get: impl FnOnce(&mut [u16]) -> windows::core::Result<()>,
) -> windows::core::Result<String> {
    buf[0] = 0;
    get(buf)?;
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Ok(String::from_utf16(&buf[..len])?)
}

pub fn reveal_original(target: &str) -> Result<(), String> {
    reveal(&AppTarget::resolve(target)?.path)
}

/// False means the user cancelled the UAC prompt. Never retry unelevated.
pub fn run_as_admin(target: &str) -> Result<bool, String> {
    invoke_runas(&AppTarget::for_admin(target)?, |info| {
        if unsafe { ShellExecuteExW(info) } != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    })
}

fn invoke_runas(
    app: &AppTarget,
    execute: impl FnOnce(&mut SHELLEXECUTEINFOW) -> io::Result<()>,
) -> Result<bool, String> {
    let file = wide(&app.path);
    let args = (!app.arguments.is_empty()).then(|| wide(&app.arguments));
    let dir = (!app.directory.is_empty()).then(|| wide(&app.directory));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: windows_sys::w!("runas"),
        lpFile: file.as_ptr(),
        lpParameters: args.as_ref().map_or(null(), |s| s.as_ptr()),
        lpDirectory: dir.as_ref().map_or(null(), |s| s.as_ptr()),
        nShow: app.show,
        ..Default::default()
    };
    match execute(&mut info) {
        Ok(()) => Ok(true),
        Err(e) if e.raw_os_error() == Some(ERROR_CANCELLED as i32) => Ok(false),
        Err(e) => Err(format!("无法以管理员身份运行（{e}）")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWMAXIMIZED;

    #[test]
    fn shortcut_points_to_original_and_preserves_launch_settings() -> windows::core::Result<()> {
        let _com = crate::platform::shell::init_com().unwrap();
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("起始 目录");
        fs::create_dir(&work).unwrap();
        let exe = root.path().join("工具, 1.exe");
        fs::write(&exe, []).unwrap();
        let shortcut = root.path().join("名称不同.LNK");
        let shortcut = shortcut.to_str().unwrap();
        let exe = exe.to_str().unwrap();
        let work = work.to_str().unwrap();
        let arguments = r#"--profile "中文  目录" --option="a,b""#;
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(PCWSTR(wide(exe).as_ptr()))?;
            link.SetWorkingDirectory(PCWSTR(wide(work).as_ptr()))?;
            link.SetArguments(PCWSTR(wide(arguments).as_ptr()))?;
            link.SetShowCmd(SW_SHOWMAXIMIZED)?;
            link.cast::<IPersistFile>()?
                .Save(PCWSTR(wide(shortcut).as_ptr()), true)?;
        }
        assert_eq!(AppTarget::resolve(shortcut).unwrap().path, exe);
        let app = AppTarget::for_admin(shortcut).unwrap();
        // Inspect the actual ShellExecuteEx request without asking for elevation.
        let cancelled = invoke_runas(&app, |info| {
            unsafe {
                assert_eq!(PCWSTR(info.lpVerb).to_string().unwrap(), "runas");
                assert_eq!(PCWSTR(info.lpFile).to_string().unwrap(), exe);
                assert_eq!(PCWSTR(info.lpParameters).to_string().unwrap(), arguments);
                assert_eq!(PCWSTR(info.lpDirectory).to_string().unwrap(), work);
            }
            assert_eq!(info.nShow, SW_SHOWMAXIMIZED.0);
            Err(io::Error::from_raw_os_error(ERROR_CANCELLED as i32))
        });
        assert_eq!(cancelled, Ok(false));
        assert_eq!(invoke_runas(&app, |_| Ok(())), Ok(true));
        assert!(invoke_runas(&app, |_| Err(io::ErrorKind::PermissionDenied.into())).is_err());
        fs::remove_file(exe).unwrap();
        assert!(AppTarget::for_admin(shortcut).is_err());
        Ok(())
    }

    #[test]
    fn plain_shortcut_uses_program_directory_and_no_arguments() -> windows::core::Result<()> {
        let _com = crate::platform::shell::init_com().unwrap();
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("bin");
        fs::create_dir(&folder).unwrap();
        let exe = folder.join("app.exe");
        fs::write(&exe, []).unwrap();
        let shortcut = root.path().join("app.lnk");
        let shortcut = shortcut.to_str().unwrap();
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(PCWSTR(wide(exe.to_str().unwrap()).as_ptr()))?;
            link.cast::<IPersistFile>()?
                .Save(PCWSTR(wide(shortcut).as_ptr()), true)?;
        }
        let app = AppTarget::for_admin(shortcut).unwrap();
        assert_eq!(Path::new(&app.path), exe);
        assert_eq!(Path::new(&app.directory), folder);
        assert!(app.arguments.is_empty());
        Ok(())
    }

    #[test]
    fn admin_only_accepts_existing_local_programs_and_scripts() {
        let _com = crate::platform::shell::init_com().unwrap();
        let root = tempfile::tempdir().unwrap();
        for name in [
            "工具.exe",
            "run.CMD",
            "run.bat",
            "bad.lnk",
            "page.url",
            "text.txt",
        ] {
            let file = root.path().join(name);
            fs::write(&file, []).unwrap();
            let app = AppTarget::for_admin(file.to_str().unwrap());
            if executable(&file) {
                let app = app.unwrap();
                assert_eq!(Path::new(&app.path), file);
                assert_eq!(Path::new(&app.directory), root.path());
                assert!(app.arguments.is_empty());
            } else {
                assert!(app.is_err(), "{name}");
            }
        }
        for target in [
            "cmd.exe",
            r"shell:AppsFolder\Example!App",
            "https://example.com/app.exe",
        ] {
            assert!(AppTarget::for_admin(target).is_err());
        }
    }
}
