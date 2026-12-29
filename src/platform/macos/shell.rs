//! macOS shell helpers: no-op apartment guards, opening targets, revealing files in Finder.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

/// No-op stand-in for the Windows COM apartment guard so cross-platform call sites stay identical.
#[must_use]
pub struct Apartment;

pub fn init_com() -> Option<Apartment> {
    Some(Apartment)
}

#[allow(dead_code)]
pub fn init_automation() -> Option<Apartment> {
    Some(Apartment)
}

/// Opens a file, folder, `.app` bundle, URL, or executable with its default macOS handler.
/// Arguments are never parsed from `target`.
pub fn open(target: &str) -> Result<(), String> {
    if target.is_empty() {
        return Err("无法打开空目标".to_owned());
    }

    if !is_url(target) {
        let path = Path::new(target);
        if should_spawn_directly(path) {
            return spawn_executable(path, target);
        }
    }

    open_with_system(target)
}

/// Reveals `path` in Finder and selects it.
pub fn reveal(path: &str) -> Result<(), String> {
    if path.is_empty() || !Path::new(path).exists() {
        return Err("文件可能已经移动或删除".to_owned());
    }
    let status = Command::new("/usr/bin/open")
        .arg("-R")
        .arg("--")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|_| "无法打开文件所在位置".to_owned())?;
    if status.success() {
        Ok(())
    } else {
        Err("无法打开文件所在位置".to_owned())
    }
}

/// Returns true if `target` looks like a URL (RFC 3986 scheme `scheme://...` or `mailto:...`).
fn is_url(target: &str) -> bool {
    if let Some((scheme, _)) = target.split_once("://") {
        return is_valid_scheme(scheme);
    }
    if let Some((scheme, rest)) = target.split_once(':') {
        return scheme.eq_ignore_ascii_case("mailto") && !rest.is_empty();
    }
    false
}

fn is_valid_scheme(scheme: &str) -> bool {
    let mut bytes = scheme.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

/// Local regular files with the executable bit set and either no extension (CLI binary)
/// or a shell script extension (`.sh`, `.bash`, `.zsh`) are spawned directly in their
/// parent directory. `.app` bundles (directories), `.command`/`.tool` scripts (Terminal),
/// and documents (which may carry `+x` from FAT32/exFAT/SMB) go through `/usr/bin/open`.
fn should_spawn_directly(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || (meta.permissions().mode() & 0o111) == 0 {
        return false;
    }
    match path.extension().and_then(|ext| ext.to_str()) {
        None => true,
        Some(ext) => ["sh", "bash", "zsh"]
            .iter()
            .any(|allowed| ext.eq_ignore_ascii_case(allowed)),
    }
}

fn spawn_executable(path: &Path, target: &str) -> Result<(), String> {
    let mut cmd = Command::new(path);
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        cmd.current_dir(parent);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    match cmd.spawn() {
        Ok(mut child) => {
            // Do not block the launcher while the program runs. On Unix we
            // must still wait for a directly spawned child to release its PID.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        Err(e) if e.raw_os_error() == Some(libc::ENOEXEC) => open_with_system(target),
        Err(e) => Err(format!("无法打开 {target}（{e}）")),
    }
}

fn open_with_system(target: &str) -> Result<(), String> {
    let mut cmd = Command::new("/usr/bin/open");
    if !is_url(target) {
        cmd.arg("--");
    }
    let output = cmd
        .arg(target)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("无法打开 {target}（{e}）"))?;

    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let reason = if stderr.is_empty() {
            output
                .status
                .code()
                .map_or_else(|| "已中止".to_owned(), |code| format!("错误 {code}"))
        } else {
            stderr
        };
        Err(format!("无法打开 {target}（{reason}）"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn recognizes_urls_and_local_paths() {
        assert!(is_url("https://example.com/a.sh"));
        assert!(is_url("http://localhost:8080"));
        assert!(is_url("obsidian://open?vault=notes"));
        assert!(is_url("mailto:user@example.com"));
        assert!(!is_url("/Applications/Safari.app"));
        assert!(!is_url("/tmp/a:b.txt"));
        assert!(!is_url("123://invalid"));
        assert!(!is_url(""));
    }

    #[test]
    fn distinguishes_direct_executables_from_bundles_and_documents() {
        let dir = tempfile::tempdir().unwrap();
        let make = |name: &str, mode: u32| {
            let p = dir.path().join(name);
            fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(mode)).unwrap();
            p
        };

        let bin = make("mytool", 0o755);
        let sh = make("run.sh", 0o755);
        let non_exec_sh = make("plain.sh", 0o644);
        let command_script = make("terminal.command", 0o755);
        let exec_pdf = make("usb_doc.pdf", 0o755);
        let app_bundle = dir.path().join("Fake.app");
        fs::create_dir(&app_bundle).unwrap();

        assert!(should_spawn_directly(&bin));
        assert!(should_spawn_directly(&sh));
        assert!(!should_spawn_directly(&non_exec_sh));
        assert!(!should_spawn_directly(&command_script));
        assert!(!should_spawn_directly(&exec_pdf));
        assert!(!should_spawn_directly(&app_bundle));
    }

    #[test]
    fn executable_script_starts_in_its_parent_directory() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("fixture.in"), "ok").unwrap();
        let script = dir.path().join("run script.sh");
        fs::write(
            &script,
            "#!/bin/sh\necho $$ > pid\ncp fixture.in script.out\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        open(script.to_str().unwrap()).unwrap();

        let marker = dir.path().join("script.out");
        let start = Instant::now();
        while fs::read_to_string(&marker).as_deref().ok() != Some("ok") {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "script did not run in its parent directory"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let pid = fs::read_to_string(dir.path().join("pid"))
            .unwrap()
            .trim()
            .parse::<i32>()
            .unwrap();
        assert!(pid > 0);
        // Signal zero only checks for existence. A zombie still has a PID.
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "child was not reaped"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }

    #[test]
    fn reveal_reports_missing_path() {
        let err = reveal("/nonexistent-rtools-reveal-test-path").unwrap_err();
        assert_eq!(err, "文件可能已经移动或删除");
    }

    #[test]
    fn open_reports_missing_path() {
        let err = open("/nonexistent-rtools-open-test-path").unwrap_err();
        assert!(err.starts_with("无法打开 /nonexistent-rtools-open-test-path（"));
    }
}
