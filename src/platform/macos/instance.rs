//! Reopening the application wakes the running launcher, even if all hotkeys are taken.
//! Uses a per-user `flock` lock file paired with a Unix domain socket in `temp_dir()`.

use std::fs::{File, OpenOptions, Permissions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

const ACTIVATE_MSG: &[u8] = b"activate\n";

pub struct Instance {
    listener: UnixListener,
    sock_path: PathBuf,
    // Kept last so the `flock` lock remains held until the socket file is removed and closed.
    _lock: File,
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.sock_path);
    }
}

/// A login launch (`background == true`) should never wake an existing instance.
/// On unexpected filesystem errors, keep the launcher usable without single-instance support.
pub fn claim(background: bool) -> Result<Option<Instance>, ()> {
    let uid = unsafe { libc::getuid() };
    let dir = std::env::temp_dir();
    let lock_path = dir.join(format!("rtools-{uid}.lock"));
    let sock_path = dir.join(format!("rtools-{uid}.sock"));
    claim_at(lock_path, sock_path, background)
}

fn claim_at(
    lock_path: PathBuf,
    sock_path: PathBuf,
    background: bool,
) -> Result<Option<Instance>, ()> {
    let Ok(lock_file) = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
    else {
        return Ok(None);
    };

    let rc = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
            if !background {
                wake(&sock_path);
            }
            return Err(());
        }
        return Ok(None);
    }

    let _ = std::fs::remove_file(&sock_path);
    let Ok(listener) = UnixListener::bind(&sock_path) else {
        return Ok(None);
    };
    let _ = std::fs::set_permissions(&sock_path, Permissions::from_mode(0o600));

    Ok(Some(Instance {
        listener,
        sock_path,
        _lock: lock_file,
    }))
}

fn wake(sock_path: &Path) {
    // Brief retry in case the primary instance just acquired `flock` and is binding the socket.
    for attempt in 0..5 {
        if let Ok(mut stream) = UnixStream::connect(sock_path) {
            let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
            let _ = stream.write_all(ACTIVATE_MSG);
            let _ = stream.flush();
            return;
        }
        if attempt < 4 {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

pub fn listen(instance: Instance, activate: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        // Keep `instance` (and its open `_lock` fd) alive for the lifetime of the thread.
        for conn in instance.listener.incoming() {
            let Ok(stream) = conn else {
                continue;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
            let mut buf = Vec::with_capacity(16);
            let _ = stream.take(32).read_to_end(&mut buf);
            if buf.starts_with(b"activate") {
                activate();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn lock_prevents_second_instance_and_wakes_foreground() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("rtools-test.lock");
        let sock = dir.path().join("rtools-test.sock");

        let primary = claim_at(lock.clone(), sock.clone(), false)
            .expect("first claim should succeed")
            .expect("should return Instance");

        let (tx, rx) = mpsc::channel();
        listen(primary, move || {
            let _ = tx.send(());
        });

        // Background relaunch must exit without waking the existing instance.
        assert!(claim_at(lock.clone(), sock.clone(), true).is_err());
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());

        // Foreground relaunch must exit AND wake the existing instance.
        assert!(claim_at(lock, sock, false).is_err());
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_ok());
    }

    #[test]
    fn dropping_instance_releases_lock_and_socket() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("rtools-drop.lock");
        let sock = dir.path().join("rtools-drop.sock");

        let first = claim_at(lock.clone(), sock.clone(), false)
            .unwrap()
            .unwrap();
        assert!(sock.exists());
        assert!(claim_at(lock.clone(), sock.clone(), true).is_err());

        drop(first);
        assert!(!sock.exists());

        let second = claim_at(lock, sock, false).unwrap();
        assert!(second.is_some());
    }
}
