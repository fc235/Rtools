//! Shell helpers: COM init, opening targets, revealing files in Explorer.

mod app;
mod delete;
pub use app::{open_data_directory, reveal_original, run_as_admin};
pub use delete::{can_delete, delete};

use super::wide;
use std::path::Path;
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED, CoInitializeEx,
    CoUninitialize,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Balance each successful COM initialization on the thread that owns it.
#[must_use]
pub struct Apartment(std::marker::PhantomData<*mut ()>);

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

pub fn init_com() -> Option<Apartment> {
    apartment(COINIT_APARTMENTTHREADED)
}
pub fn init_automation() -> Option<Apartment> {
    apartment(COINIT_MULTITHREADED)
}

fn apartment(model: i32) -> Option<Apartment> {
    let hr = unsafe { CoInitializeEx(std::ptr::null(), (model | COINIT_DISABLE_OLE1DDE) as u32) };
    (hr >= 0).then(|| Apartment(std::marker::PhantomData))
}

/// Modal folder selection on the launcher's COM-initialized UI thread.
pub fn pick_directory(
    owner: isize,
    title: &str,
    current: Option<&str>,
) -> windows::core::Result<Option<std::path::PathBuf>> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows::{
        Win32::{
            Foundation::{ERROR_CANCELLED, HWND},
            System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
            UI::Shell::{
                FOS_DONTADDTORECENT, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PICKFOLDERS,
                FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName,
                SIGDN_FILESYSPATH,
            },
        },
        core::PCWSTR,
    };
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            dialog.GetOptions()?
                | FOS_PICKFOLDERS
                | FOS_FORCEFILESYSTEM
                | FOS_NOCHANGEDIR
                | FOS_DONTADDTORECENT,
        )?;
        dialog.SetTitle(PCWSTR(wide(title).as_ptr()))?;
        if let Some(path) = current
            && let Ok(item) =
                SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide(path).as_ptr()), None)
        {
            let _ = dialog.SetFolder(&item);
        }
        if let Err(e) = dialog.Show(Some(HWND(owner as _))) {
            if e.code() == ERROR_CANCELLED.to_hresult() {
                return Ok(None);
            }
            return Err(e);
        }
        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let selected = OsString::from_wide(path.as_wide());
        CoTaskMemFree(Some(path.0.cast()));
        Ok(Some(selected.into()))
    }
}

/// Opens a file, folder, URL, shortcut or `shell:AppsFolder\...` target with its default handler.
pub fn open(target: &str) -> Result<(), String> {
    execute(target, SW_SHOWNORMAL)
}

/// Keep the shell's own working directory for shortcuts and URLs.
fn working_directory(target: &str) -> Option<&Path> {
    let path = crate::search::local_path(target)?;
    if crate::search::executable(path) {
        path.parent()
    } else {
        None
    }
}

/// Opens the literal target. Arguments are never parsed from the search box.
fn execute(target: &str, show: i32) -> Result<(), String> {
    let op = wide("open");
    let file = wide(target);
    let dir = working_directory(target).and_then(Path::to_str).map(wide);
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            dir.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
            show,
        )
    };
    // ShellExecute returns a value > 32 on success.
    if r as isize > 32 {
        Ok(())
    } else {
        Err(format!("无法打开 {target}（错误 {}）", r as isize))
    }
}

/// Select the item using a PIDL so spaces and commas need no special quoting.
pub fn reveal(path: &str) -> Result<(), String> {
    use windows::{
        Win32::{
            System::Com::CoTaskMemFree,
            UI::Shell::{SHOpenFolderAndSelectItems, SHParseDisplayName},
        },
        core::PCWSTR,
    };
    let path = wide(path);
    let mut pidl = std::ptr::null_mut();
    unsafe {
        SHParseDisplayName(PCWSTR(path.as_ptr()), None, &mut pidl, 0, None)
            .map_err(|_| "文件可能已经移动或删除".to_owned())?;
        let result = SHOpenFolderAndSelectItems(pidl, None, 0);
        CoTaskMemFree(Some(pidl.cast()));
        result.map_err(|_| "无法打开文件所在位置".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn scripts_and_exes_start_in_their_directory_but_shortcuts_keep_their_own_settings() {
        for name in ["run.bat", "Run.CMD", "应用.exe"] {
            let folder = Path::new(r"D:\工作 文件夹");
            let file = folder.join(name);
            assert_eq!(working_directory(file.to_str().unwrap()), Some(folder));
        }
        for target in [
            r"D:\a.lnk",
            r"shell:AppsFolder\app!id",
            "https://example.com/abc.exe",
            "test.bat",
        ] {
            assert_eq!(working_directory(target), None);
        }
    }

    #[test]
    #[ignore = "runs only self-created temporary fixtures through the Windows shell"]
    fn live_launch_local_fixtures() {
        use std::{
            fs,
            time::{Duration, Instant},
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
        let _com = init_com();
        let root = std::env::temp_dir().join(format!("rtools 本地应用 {}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("fixture.in"), "ok").unwrap();
        // Neither fixture can produce its marker in the wrong working directory.
        fs::write(
            root.join("fixture.rs"),
            r#"fn main() {
            let data=std::fs::read("fixture.in").unwrap();
            std::fs::write("exe.out",data).unwrap();
        }"#,
        )
        .unwrap();
        let exe = root.join("测试 软件.exe");
        assert!(
            std::process::Command::new("rustc")
                .arg(root.join("fixture.rs"))
                .arg("-o")
                .arg(&exe)
                .status()
                .unwrap()
                .success()
        );
        for ext in ["bat", "cmd", "exe"] {
            let file = exe.with_extension(ext);
            if ext != "exe" {
                fs::write(
                    &file,
                    format!("@if exist fixture.in type fixture.in > {ext}.out\r\n"),
                )
                .unwrap();
            }
            let query = format!("\"{}\"", file.display());
            let items =
                crate::results::build(&query, None, &Default::default(), &Default::default());
            let crate::results::Action::Launch(target) = &items[0].action else {
                panic!("not a launch action")
            };
            execute(target, SW_HIDE).unwrap();
            let start = Instant::now();
            let marker = root.join(format!("{ext}.out"));
            while fs::read_to_string(&marker).as_deref().ok() != Some("ok") {
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "{ext} did not start in the expected folder"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        // Windows retains an image lock until the child exits.
        let start = Instant::now();
        while fs::remove_file(&exe).is_err() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(20));
        }
        fs::remove_dir_all(&root).unwrap();
    }
}
