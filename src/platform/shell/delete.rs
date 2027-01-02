//! Delete the selected search hit through Explorer, including shortcuts themselves.
use super::wide;
use std::{fs, os::windows::fs::MetadataExt};
use windows::{
    Win32::{
        Foundation::{ERROR_CANCELLED, HWND},
        Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY,
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
        UI::{
            Shell::{
                COPYENGINE_E_CANCELLED, COPYENGINE_E_USER_CANCELLED, FOF_NO_CONNECTED_ELEMENTS,
                FOF_WANTNUKEWARNING, FOFX_ADDUNDORECORD, FOFX_RECYCLEONDELETE, FileOperation,
                IFileOperation, IShellItem, SHCreateItemFromParsingName,
            },
            WindowsAndMessaging::{IDOK, MB_DEFBUTTON2, MB_ICONWARNING, MB_OKCANCEL, MessageBoxW},
        },
    },
    core::{PCWSTR, w},
};

pub fn can_delete(target: &str) -> bool {
    // Never let Shell normalization or a lossy UTF-16 conversion pick another item.
    crate::search::local_path(target).is_some_and(|path| {
        path.to_str() == Some(target)
            && path.file_name().is_some()
            && !target.contains('\u{fffd}')
            && !target.split(['\\', '/']).any(|s| s.ends_with([' ', '.']))
    })
}

/// Modal on the launcher's STA, like the folder picker. Cancel is the default.
pub fn delete(owner: isize, target: &str, folder: bool) -> Result<bool, String> {
    let owner = HWND(owner as _);
    if !can_delete(target) {
        return Err("不能删除此位置".into());
    }
    let check_type = || {
        let meta = fs::symlink_metadata(target).map_err(|_| "无法访问，文件可能已经移动或删除")?;
        let is_folder = meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
        if is_folder != folder {
            return Err("文件类型已改变，请重新搜索");
        }
        Ok(())
    };
    check_type()?;
    let what = if folder {
        "文件夹及其全部内容"
    } else {
        "文件"
    };
    let question = wide(&format!(
        "确定要删除以下{what}吗？\n\n{target}\n\nWindows 将优先移入回收站。"
    ));
    let answer = unsafe {
        MessageBoxW(
            Some(owner),
            PCWSTR(question.as_ptr()),
            w!("确认删除"),
            MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2,
        )
    };
    if answer != IDOK {
        return Ok(false);
    }
    check_type()?;
    match recycle(owner, target) {
        Err(e)
            if matches!(
                e.code(),
                COPYENGINE_E_CANCELLED | COPYENGINE_E_USER_CANCELLED
            ) || e.code() == ERROR_CANCELLED.to_hresult() =>
        {
            Ok(false)
        }
        Err(e) => Err(format!("删除失败（{e}）")),
        Ok(done) => Ok(done),
    }
}

fn recycle(owner: HWND, target: &str) -> windows::core::Result<bool> {
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide(target).as_ptr()), None)?;
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        op.SetOwnerWindow(owner)?;
        // Keep Windows' permanent-delete warning and never delete companion files.
        op.SetOperationFlags(
            FOFX_RECYCLEONDELETE
                | FOFX_ADDUNDORECORD
                | FOF_WANTNUKEWARNING
                | FOF_NO_CONNECTED_ELEMENTS,
        )?;
        op.DeleteItem(&item, None)?;
        let result = op.PerformOperations();
        let aborted = op.GetAnyOperationsAborted();
        result?;
        Ok(!aborted?.as_bool())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_only_accepts_unambiguous_local_items() {
        for path in [
            r"C:\",
            r"D:\dir\..",
            r"C:\a\..\b",
            r"C:\a.",
            r"C:\a ",
            r"C:\a:b",
            r"\\server\share\file",
            "demo.exe",
            "shell:AppsFolder",
            "C:\\\u{fffd}",
        ] {
            assert!(!can_delete(path), "{path}");
        }
        assert!(can_delete(r"C:\目录 A\文件, 1.lnk"));
    }
}
