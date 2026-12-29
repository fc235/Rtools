//! Minimal client for the Everything 1.4 IPC API (WM_COPYDATA, EVERYTHING_IPC_QUERY2).
//! See https://www.voidtools.com/support/everything/sdk/ipc/

use super::wide;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use std::{cell::Cell, cmp::Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, HWND_MESSAGE,
    MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SMTO_ABORTIFHUNG, SMTO_ERRORONEXIT,
    SendMessageTimeoutW, TranslateMessage, WM_COPYDATA, WM_USER, WNDCLASSW,
};

const IPC_WNDCLASS: &str = "EVERYTHING_TASKBAR_NOTIFICATION";
const EVERYTHING_IPC_COPYDATA_QUERY2W: usize = 18;
const IPC_IS_FILE_INFO_INDEXED: usize = 411;
const INFO_FOLDER_SIZE: isize = 2;
const REQUEST_NAME: u32 = 0x1;
const REQUEST_PATH: u32 = 0x2;
const REQUEST_SIZE: u32 = 0x10;
const REQUEST_CREATED: u32 = 0x20;
const REQUEST_MODIFIED: u32 = 0x40;
const BASIC: u32 = REQUEST_NAME | REQUEST_PATH;
const DETAILS: u32 = BASIC | REQUEST_SIZE | REQUEST_CREATED | REQUEST_MODIFIED;
const SORT_DATE_RUN_DESCENDING: u32 = 32;
const FIRST_REPLY: u32 = 0x5254_4f4f;
const MAX_REPLY_BYTES: usize = 8 * 1024 * 1024;
pub type Reply = Result<Vec<Hit>, &'static str>;
pub const UNAVAILABLE: &str = "未检测到 Everything，请启动标准版后按回车重试";
pub const UNRESPONSIVE: &str = "Everything 未响应，请检查它是否正在运行，然后按回车重试";
pub const ENGINE_NAME: &str = "Everything";
pub const HAS_DOWNLOAD_BUTTON: bool = true;

pub fn format_time(ticks: u64) -> Option<String> {
    use windows_sys::Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTimeEx},
    };
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTimeEx(std::ptr::null(), &utc, &mut local) == 0
        {
            return None;
        }
    }
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute
    ))
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Sort {
    #[default]
    Relevance,
    Name,
    Size,
    Created,
    Modified,
}

impl Sort {
    fn code(self, descending: bool) -> u32 {
        // EVERYTHING_IPC_SORT_* pairs use an odd ascending ID followed by descending.
        let asc = match self {
            Self::Relevance => return SORT_DATE_RUN_DESCENDING,
            Self::Name => 1,
            Self::Size => 5,
            Self::Created => 11,
            Self::Modified => 13,
        };
        asc + u32::from(descending)
    }

    fn compare(self, a: &Hit, b: &Hit, descending: bool) -> Ordering {
        let compare = |a: Option<u64>, b: Option<u64>| match (a, b) {
            (Some(x), Some(y)) if descending => y.cmp(&x),
            (Some(x), Some(y)) => x.cmp(&y),
            // Unavailable data (typically folder size) always comes last.
            _ => b.is_some().cmp(&a.is_some()),
        };
        match self {
            Self::Name => {
                use windows_sys::Win32::UI::Shell::StrCmpLogicalW;
                let result =
                    unsafe { StrCmpLogicalW(wide(&a.name).as_ptr(), wide(&b.name).as_ptr()) }
                        .cmp(&0);
                if descending { result.reverse() } else { result }
            }
            Self::Size => compare(a.size, b.size),
            Self::Created => compare(a.created, b.created),
            Self::Modified => compare(a.modified, b.modified),
            Self::Relevance => Ordering::Equal,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Hit {
    pub name: String,
    pub path: String,
    pub is_folder: bool,
    pub size: Option<u64>,
    // UTC FILETIME ticks, only requested for the file search view.
    pub created: Option<u64>,
    pub modified: Option<u64>,
}

impl Hit {
    pub fn full_path(&self) -> String {
        if self.path.is_empty() {
            self.name.clone()
        } else {
            format!(
                "{}{}{}",
                self.path.trim_end_matches(std::path::MAIN_SEPARATOR),
                std::path::MAIN_SEPARATOR,
                self.name
            )
        }
    }
}

// The window procedure has no user data pointer; replies arrive on the thread that
// created the window, so a thread-local slot is enough.
thread_local! {
    static EXPECTED: Cell<usize> = const { Cell::new(0) };
    static REPLY: Cell<Option<Vec<u8>>> = const { Cell::new(None) };
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_COPYDATA && lp != 0 {
        let cds = unsafe { &*(lp as *const COPYDATASTRUCT) };
        if cds.dwData != 0
            && cds.dwData == EXPECTED.get()
            && !cds.lpData.is_null()
            && (20..=MAX_REPLY_BYTES).contains(&(cds.cbData as usize))
        {
            let bytes =
                unsafe { std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize) };
            REPLY.set(Some(bytes.to_vec()));
        }
        return 1;
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

struct Query {
    text: String,
    max: u32,
    fields: u32,
    sort: Sort,
    descending: bool,
    mixed: bool,
}

impl Query {
    fn run(&self, mut search: impl FnMut(&str) -> Reply) -> Reply {
        if !self.mixed || self.sort == Sort::Relevance {
            return search(&self.text);
        }
        // Everything 1.4 groups folders before files (or after, descending).
        // Fetch the first N of each native sort, then merge them so no group
        // can push a better match past the result limit.
        let mut hits = search(&format!("file: <{}>", self.text))?;
        hits.extend(search(&format!("folder: <{}>", self.text))?);
        hits.sort_by(|a, b| self.sort.compare(a, b, self.descending));
        hits.truncate(self.max as usize);
        Ok(hits)
    }
}

/// A dedicated thread owning a message-only window that talks to Everything.
pub struct Client {
    tx: mpsc::Sender<(Query, mpsc::Sender<Reply>)>,
}

impl Client {
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::channel::<(Query, mpsc::Sender<Reply>)>();
        std::thread::spawn(move || {
            let hwnd = create_reply_window();
            let mut id = FIRST_REPLY;
            let mut next = None;
            while let Some(first) = next.take().or_else(|| rx.recv().ok()) {
                // Only the latest query still has a receiver in the launcher.
                let (query, reply) = rx.try_iter().last().unwrap_or(first);
                let hits = if hwnd.is_null() {
                    Err(UNRESPONSIVE)
                } else {
                    // Everything cancels the previous request on the same reply HWND.
                    // Don't wait for a slow date sort when the user edits the query.
                    query.run(|text| {
                        id = id.wrapping_add(1).max(1);
                        query_blocking(hwnd, text, &query, id, || {
                            next = rx.try_recv().ok();
                            next.is_some()
                        })
                    })
                };
                let _ = reply.send(hits);
            }
            if !hwnd.is_null() {
                unsafe { DestroyWindow(hwnd) };
            }
        });
        Client { tx }
    }

    /// Application discovery needs only names and paths, even for large batches.
    pub fn search(&self, query: &str, max: u32) -> mpsc::Receiver<Reply> {
        self.send(Query {
            text: query.into(),
            max,
            fields: BASIC,
            sort: Sort::Relevance,
            descending: true,
            mixed: false,
        })
    }

    pub fn search_files(
        &self,
        query: &str,
        max: u32,
        sort: Sort,
        descending: bool,
        mixed: bool,
    ) -> mpsc::Receiver<Reply> {
        self.send(Query {
            text: query.into(),
            max,
            fields: DETAILS,
            sort,
            descending,
            mixed,
        })
    }

    fn send(&self, query: Query) -> mpsc::Receiver<Reply> {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send((query, tx));
        rx
    }
}

fn create_reply_window() -> HWND {
    let class = wide("rtools_everything_reply");
    unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
        CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    }
}

fn folder_size_indexed(target: HWND) -> bool {
    let mut indexed = 0;
    unsafe {
        SendMessageTimeoutW(
            target,
            WM_USER,
            IPC_IS_FILE_INFO_INDEXED,
            INFO_FOLDER_SIZE,
            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            200,
            &mut indexed,
        ) != 0
            && indexed != 0
    }
}

fn query_blocking(
    reply_hwnd: HWND,
    text: &str,
    query: &Query,
    id: u32,
    mut superseded: impl FnMut() -> bool,
) -> Reply {
    let class = wide(IPC_WNDCLASS);
    let target = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
    if target.is_null() {
        return Err(UNAVAILABLE);
    }

    // EVERYTHING_IPC_QUERY2: reply_hwnd, reply_copydata_message, search_flags, offset,
    // max_results, request_flags, sort_type (all DWORD), then the UTF-16 search string.
    let mut buf: Vec<u8> = Vec::new();
    let sort = query.sort.code(query.descending);
    for v in [
        reply_hwnd as usize as u32,
        id,
        0,
        0,
        query.max,
        query.fields,
        sort,
    ] {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    for u in wide(text) {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    let cds = COPYDATASTRUCT {
        dwData: EVERYTHING_IPC_COPYDATA_QUERY2W,
        cbData: buf.len() as u32,
        lpData: buf.as_mut_ptr() as _,
    };
    // A late reply to a timed-out request must not satisfy the next request.
    EXPECTED.set(id as usize);
    REPLY.set(None);
    let mut accepted = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            target,
            WM_COPYDATA,
            reply_hwnd as WPARAM,
            &cds as *const _ as LPARAM,
            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            600,
            &mut accepted,
        )
    };
    if ok == 0 || accepted == 0 {
        return Err(UNRESPONSIVE);
    }

    let start = Instant::now();
    let timeout = if query.fields == BASIC {
        Duration::from_millis(1500)
    } else {
        Duration::from_secs(20)
    };
    while start.elapsed() < timeout {
        if superseded() {
            return Err(UNRESPONSIVE);
        }
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if let Some(data) = REPLY.take() {
            let mut hits = parse_reply(&data);
            if hits.len() > query.max as usize || data[4..8] != (hits.len() as u32).to_le_bytes() {
                return Err("Everything 返回的数据不完整，按回车重试");
            }
            // Everything may substitute name order for an unsupported sort.
            if sort != SORT_DATE_RUN_DESCENDING
                && !hits.is_empty()
                && data[16..20] != sort.to_le_bytes()
            {
                return Err("Everything 未按指定字段排序，请在 Everything 选项中启用对应索引");
            }
            // Older servers sometimes return 0 rather than -1 when the size
            // of a directory is not indexed. Never display that as zero bytes.
            if query.fields & REQUEST_SIZE != 0
                && hits.iter().any(|h| h.is_folder)
                && !folder_size_indexed(target)
            {
                for hit in hits.iter_mut().filter(|h| h.is_folder) {
                    hit.size = None;
                }
            }
            return Ok(hits);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err(UNRESPONSIVE)
}

/// Parses EVERYTHING_IPC_LIST2: totitems, numitems, offset, request_flags, sort_type,
/// then numitems × {flags, data_offset}. Each item's data is a sequence of
/// (DWORD len, UTF-16 chars, NUL) for name and path, then packed 64-bit values.
fn parse_reply(data: &[u8]) -> Vec<Hit> {
    let dword = |off: usize| -> Option<u32> {
        data.get(off..off + 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    };
    let (Some(num), Some(fields)) = (dword(4), dword(12)) else {
        return Vec::new();
    };
    if fields & BASIC != BASIC || fields & !DETAILS != 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for i in 0..num as usize {
        let base = 20 + i * 8;
        let (Some(flags), Some(mut off)) = (dword(base), dword(base + 4).map(|o| o as usize))
        else {
            break;
        };
        let mut read_str = || -> Option<String> {
            let len = dword(off)? as usize;
            let start = off + 4;
            let bytes = data.get(start..start + len * 2)?;
            off = start + (len + 1) * 2;
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            Some(String::from_utf16_lossy(&units))
        };
        let (Some(name), Some(path)) = (read_str(), read_str()) else {
            break;
        };
        let mut read_value = |field: u32| -> Option<Option<u64>> {
            if fields & field == 0 {
                return Some(None);
            }
            let value = i64::from_le_bytes(data.get(off..off + 8)?.try_into().ok()?);
            off += 8;
            // -1 denotes unavailable data; 0 is valid for an empty file, not a date.
            Some(
                u64::try_from(value)
                    .ok()
                    .filter(|&v| field == REQUEST_SIZE || v != 0),
            )
        };
        let (Some(size), Some(created), Some(modified)) = (
            read_value(REQUEST_SIZE),
            read_value(REQUEST_CREATED),
            read_value(REQUEST_MODIFIED),
        ) else {
            break;
        };
        out.push(Hit {
            name,
            path,
            is_folder: flags & 1 != 0,
            size,
            created,
            modified,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_str(buf: &mut Vec<u8>, s: &str) {
        let units: Vec<u16> = s.encode_utf16().collect();
        buf.extend_from_slice(&(units.len() as u32).to_le_bytes());
        for u in units.iter().chain(std::iter::once(&0)) {
            buf.extend_from_slice(&u.to_le_bytes());
        }
    }

    #[test]
    fn parses_list2_reply() {
        let mut data = Vec::new();
        for v in [2u32, 2, 0, 3, 32] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        let items_start = data.len();
        data.resize(items_start + 16, 0);
        let off1 = data.len() as u32;
        push_str(&mut data, "notes.txt");
        push_str(&mut data, r"C:\Users\me");
        let off2 = data.len() as u32;
        push_str(&mut data, "项目");
        push_str(&mut data, r"D:\");
        data[items_start..items_start + 4].copy_from_slice(&2u32.to_le_bytes());
        data[items_start + 4..items_start + 8].copy_from_slice(&off1.to_le_bytes());
        data[items_start + 8..items_start + 12].copy_from_slice(&1u32.to_le_bytes());
        data[items_start + 12..items_start + 16].copy_from_slice(&off2.to_le_bytes());

        let hits = parse_reply(&data);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].full_path(), r"C:\Users\me\notes.txt");
        assert!(!hits[0].is_folder);
        assert_eq!(hits[1].name, "项目");
        assert_eq!(hits[1].full_path(), r"D:\项目");
        assert!(hits[1].is_folder);
    }

    #[test]
    fn list2_handles_metadata_at_unaligned_offsets_and_missing_values() {
        let mut data = Vec::new();
        for v in [1u32, 1, 0, 0x73, 12, 0, 28] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        push_str(&mut data, "报告.pdf");
        push_str(&mut data, r"D:\资料");
        for v in [6_000_000_123u64, 133_500_000_000_000_000, u64::MAX] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        let hits = parse_reply(&data);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].size, Some(6_000_000_123));
        assert_eq!(hits[0].created, Some(133_500_000_000_000_000));
        assert_eq!(hits[0].modified, None);
        data.pop();
        assert!(parse_reply(&data).is_empty(), "reject a partial record");
    }

    #[test]
    #[ignore = "requires a running Everything index"]
    fn live_everything_file_sort_and_metadata_before_limit() {
        use std::os::windows::fs::MetadataExt;
        let client = Client::spawn();
        let root = std::env::current_dir().unwrap().join("src");
        let query = format!(r#"file: ext:rs "{}\""#, root.display());
        let all = client
            .search(&query, 256)
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert!(all.len() > 16);
        let metadata = all
            .iter()
            .map(|h| std::fs::metadata(h.full_path()).unwrap())
            .collect::<Vec<_>>();
        for sort in [Sort::Name, Sort::Size, Sort::Created, Sort::Modified] {
            for desc in [false, true] {
                let hits = client
                    .search_files(&query, 3, sort, desc, false)
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                assert_eq!(hits.len(), 3);
                for h in &hits {
                    let meta = std::fs::metadata(h.full_path()).unwrap();
                    assert_eq!(h.size, Some(meta.file_size()));
                    assert_eq!(h.created, Some(meta.creation_time()));
                    assert_eq!(h.modified, Some(meta.last_write_time()));
                }
                if sort == Sort::Name {
                    assert!(hits.windows(2).all(|p| if desc {
                        p[0].name >= p[1].name
                    } else {
                        p[0].name <= p[1].name
                    }));
                    continue;
                }
                let mut expected = metadata
                    .iter()
                    .map(|m| match sort {
                        Sort::Size => m.file_size(),
                        Sort::Created => m.creation_time(),
                        Sort::Modified => m.last_write_time(),
                        _ => unreachable!(),
                    })
                    .collect::<Vec<_>>();
                expected.sort_unstable();
                if desc {
                    expected.reverse();
                }
                let actual = hits
                    .iter()
                    .map(|h| match sort {
                        Sort::Size => h.size.unwrap(),
                        Sort::Created => h.created.unwrap(),
                        Sort::Modified => h.modified.unwrap(),
                        _ => unreachable!(),
                    })
                    .collect::<Vec<_>>();
                assert_eq!(actual, &expected[..3], "{sort:?} descending={desc}");
            }
        }
    }

    #[test]
    #[ignore = "requires the local Everything index"]
    fn live_everything() {
        let client = Client::spawn();
        let source = std::env::current_dir()
            .unwrap()
            .join(r"src\platform\everything.rs");
        let query = format!("\"{}\"", source.display());
        let run = |q: &str| {
            client
                .search(q, 16)
                .recv_timeout(Duration::from_secs(4))
                .unwrap()
                .unwrap()
        };
        assert!(run(&query).iter().any(|h| {
            h.full_path()
                .eq_ignore_ascii_case(&source.to_string_lossy())
        }));
        assert!(run("rtools-no-such-file-82ec422da1").is_empty());
    }
}
