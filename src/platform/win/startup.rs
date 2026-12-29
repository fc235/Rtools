//! Windows per-user login startup. The Run value is the source of truth.
use super::wide;
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    },
};

pub const ARG: &str = "--background";
const NAME: windows_sys::core::PCWSTR = windows_sys::w!("rtools");

fn key() -> Vec<u16> {
    #[cfg(not(test))]
    {
        wide(r"Software\Microsoft\Windows\CurrentVersion\Run")
    }
    // Tests never access the actual login key, even when APPDATA is redirected.
    #[cfg(test)]
    {
        wide(&format!(r"Software\rtools-test-{}", std::process::id()))
    }
}

fn command() -> Result<Vec<u16>, String> {
    use std::os::windows::ffi::OsStrExt;
    let exe = std::env::current_exe().map_err(|_| "无法定位当前程序")?;
    let mut cmd = vec![b'"' as u16];
    cmd.extend(exe.as_os_str().encode_wide());
    cmd.extend(wide(&format!("\" {ARG}")));
    Ok(cmd)
}

pub fn enabled() -> Result<bool, String> {
    let mut data = [0u16; 512];
    let mut size = size_of_val(&data) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key().as_ptr(),
            NAME,
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut size,
        )
    };
    match status {
        ERROR_FILE_NOT_FOUND => Ok(false),
        ERROR_SUCCESS if data[..size as usize / 2] == command()? => Ok(true),
        ERROR_SUCCESS => Err("存在其他同名启动项，未修改".into()),
        _ => Err(format!("无法读取开机启动项（错误 {status}）")),
    }
}

fn set(enable: bool) -> Result<(), String> {
    let path = key();
    let status = if enable {
        let cmd = command()?;
        if cmd.len() > 260 {
            return Err("程序路径过长，无法设置开机启动".into());
        }
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                path.as_ptr(),
                NAME,
                REG_SZ,
                cmd.as_ptr().cast(),
                size_of_val(cmd.as_slice()) as u32,
            )
        }
    } else {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, path.as_ptr(), NAME) }
    };
    if status == ERROR_SUCCESS || (!enable && status == ERROR_FILE_NOT_FOUND) {
        Ok(())
    } else {
        Err(format!("无法修改开机启动项（错误 {status}）"))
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
