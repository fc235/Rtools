//! One invocation = one process. Arguments are never part of a command line.
use super::Plugin;
use serde::Deserialize;
use std::{
    io::{Read, Write},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
#[cfg(windows)]
use std::{
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::PathBuf,
};
#[cfg(windows)]
use windows_sys::Win32::System::{
    JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    },
    Threading::CREATE_NO_WINDOW,
};

const MAX_OUTPUT: usize = 64 * 1024;
const TOO_LARGE: &str = "插件输出超过 64 KiB";
const CANCELLED: &str = "已取消插件运行";

pub(super) fn request(command: &str, input: &str) -> Vec<u8> {
    let mut bytes = serde_json::json!({
        "api_version": super::API_VERSION, "command": command, "input": input
    })
    .to_string()
    .into_bytes();
    bytes.push(b'\n');
    bytes
}

pub(super) fn parse_reply(bytes: &[u8]) -> Result<String, String> {
    #[derive(Deserialize)]
    #[serde(untagged, deny_unknown_fields)]
    enum Reply {
        Text { text: String },
        Error { error: String },
    }
    if bytes.len() > MAX_OUTPUT {
        return Err(TOO_LARGE.into());
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let reply = serde_json::from_slice(bytes)
        .map_err(|_| "插件需返回一个含 text 或 error 的 UTF-8 JSON 对象")?;
    match reply {
        Reply::Text { text } if !text.is_empty() && !text.contains('\0') => Ok(text),
        Reply::Error { error } if !error.trim().is_empty() => Err(error),
        _ => Err("插件返回了空内容或无效文字".into()),
    }
}

// The job is for cleanup, not a sandbox. Closing its last handle stops the
// associated processes even on cancellation, early returns or launcher exit.
#[cfg(windows)]
fn cleanup_job() -> Result<OwnedHandle, String> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: no inherited handle, the job's ownership is transferred once and
    // limits is a live structure of the specified size for the duration of the call.
    unsafe {
        let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if handle.is_null() {
            return Err("无法创建插件任务".into());
        }
        let job = OwnedHandle::from_raw_handle(handle);
        if SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            size_of_val(&limits) as u32,
        ) == 0
        {
            return Err("无法设置插件任务限制".into());
        }
        Ok(job)
    }
}

fn capture(pipe: impl Read + Send + 'static, limit: usize) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        if pipe.take(limit as u64 + 1).read_to_end(&mut buf).is_ok() {
            let _ = tx.send(buf);
        }
    });
    rx
}

#[cfg(windows)]
fn program(plugin: &Plugin) -> Result<Command, String> {
    let entry = plugin.dir.join(&plugin.meta.entry);
    if plugin.meta.entry.to_ascii_lowercase().ends_with(".exe") {
        return Ok(Command::new(entry));
    }
    // Never resolve the interpreter relative to the plugin or via PATH. Respect
    // the system's script execution policy and don't load a user's profile.
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .ok_or("找不到 Windows 系统目录")?;
    let mut ps = Command::new(root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    ps.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-File"])
        .arg(entry);
    Ok(ps)
}

#[cfg(not(windows))]
fn program(plugin: &Plugin) -> Result<Command, String> {
    let entry = plugin.dir.join(&plugin.meta.entry);
    let ext = plugin
        .meta
        .entry
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase());
    // Never resolve interpreters relative to the plugin or via PATH.
    let cmd = match ext.as_deref() {
        Some("py") => {
            let mut c = Command::new("/usr/bin/python3");
            c.arg(&entry);
            c
        }
        Some("sh") => {
            let mut c = Command::new("/bin/sh");
            c.arg(&entry);
            c
        }
        Some("zsh") => {
            let mut c = Command::new("/bin/zsh");
            c.arg(&entry);
            c
        }
        Some("bin") => Command::new(&entry),
        _ => return Err("不支持的插件入口类型".into()),
    };
    Ok(cmd)
}

#[cfg(windows)]
struct ManagedChild {
    _job: OwnedHandle,
    child: Child,
}

#[cfg(windows)]
fn spawn_managed(plugin: &Plugin) -> Result<ManagedChild, String> {
    let job = cleanup_job()?;
    let mut child = program(plugin)?
        .current_dir(&plugin.dir)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("无法启动插件：{e}"))?;
    // SAFETY: the job and child both own live handles. Attach before sending input.
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0
        && !matches!(child.try_wait(), Ok(Some(_)))
    {
        let _ = child.kill();
        return Err("无法管理插件进程，已终止运行".into());
    }
    Ok(ManagedChild { _job: job, child })
}

#[cfg(not(windows))]
struct CleanupGroup(libc::pid_t);

#[cfg(not(windows))]
impl CleanupGroup {
    fn kill(&mut self) {
        if self.0 > 0 {
            // SAFETY: `self.0` is the positive process group ID created via
            // `process_group(0)` for this child invocation. Sending SIGKILL kills
            // the child and any descendant processes in its process group.
            unsafe {
                libc::killpg(self.0, libc::SIGKILL);
            }
            self.0 = 0;
        }
    }
}

#[cfg(not(windows))]
impl Drop for CleanupGroup {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(not(windows))]
struct ManagedChild {
    group: CleanupGroup,
    child: Child,
}

#[cfg(not(windows))]
impl Drop for ManagedChild {
    fn drop(&mut self) {
        // Kill the process group first so `wait()` never blocks on timeout or cancellation.
        self.group.kill();
        let _ = self.child.wait();
    }
}

#[cfg(not(windows))]
fn spawn_managed(plugin: &Plugin) -> Result<ManagedChild, String> {
    use std::os::unix::process::CommandExt;

    let child = program(plugin)?
        .current_dir(&plugin.dir)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("无法启动插件：{e}"))?;
    let pgid = child.id() as libc::pid_t;
    Ok(ManagedChild {
        group: CleanupGroup(pgid),
        child,
    })
}

pub(super) fn execute(
    plugin: &Plugin,
    command: &str,
    input: &str,
    cancelled: &mpsc::Receiver<()>,
    timeout: Duration,
) -> Result<String, String> {
    let _entry = plugin.verify()?;
    if cancelled.try_recv() != Err(mpsc::TryRecvError::Empty) {
        return Err(CANCELLED.into());
    }
    let start = Instant::now();
    let mut managed = spawn_managed(plugin)?;
    // Use separate bounded readers and a writer: even a plugin that fills a
    // pipe before consuming its input must not block the timeout loop.
    let stdout = capture(managed.child.stdout.take().unwrap(), MAX_OUTPUT);
    let stderr = capture(managed.child.stderr.take().unwrap(), 4096);
    let mut stdin = managed.child.stdin.take().unwrap();
    let bytes = request(command, input);
    thread::spawn(move || {
        let _ = stdin.write_all(&bytes);
    });
    let mut output = None;
    let status = loop {
        if output.is_none()
            && let Ok(buf) = stdout.try_recv()
        {
            if buf.len() > MAX_OUTPUT {
                return Err(TOO_LARGE.into());
            }
            output = Some(buf);
        }
        if let Some(status) = managed
            .child
            .try_wait()
            .map_err(|e| format!("插件状态异常：{e}"))?
        {
            break status;
        }
        if start.elapsed() >= timeout {
            return Err("插件运行超时，已终止".into());
        }
        if !matches!(
            cancelled.recv_timeout(Duration::from_millis(15)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            return Err(CANCELLED.into());
        }
    };
    drop(managed);
    let drain = Duration::from_millis(500);
    if !status.success() {
        let bytes = stderr.recv_timeout(drain).unwrap_or_default();
        let detail = String::from_utf8_lossy(&bytes)
            .trim()
            .chars()
            .take(300)
            .collect::<String>();
        return Err(format!("插件执行失败（{status}） {detail}"));
    }
    let output = output
        .or_else(|| stdout.recv_timeout(drain).ok())
        .ok_or("无法获取插件输出")?;
    parse_reply(&output)
}
