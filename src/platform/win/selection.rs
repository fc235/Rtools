//! Read a live selection first. Recovered text always requires confirmation.

mod clipboard;
mod recent;
pub use clipboard::clipboard_text;
pub use recent::Recent;
pub(super) use recent::Tracker;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::{
    Foundation::HWND,
    System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationElementArray,
        IUIAutomationSelectionItemPattern, IUIAutomationSelectionPattern, IUIAutomationTextPattern,
        IUIAutomationValuePattern, SupportedTextSelection_None, TreeScope_Children,
        TreeScope_Descendants, UIA_CONTROLTYPE_ID, UIA_ClassNamePropertyId,
        UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_GroupControlTypeId,
        UIA_PaneControlTypeId, UIA_SelectionItemPatternId, UIA_SelectionPatternId,
        UIA_StatusBarControlTypeId, UIA_TextControlTypeId, UIA_TextPatternId, UIA_ValuePatternId,
    },
};
use windows_sys::Win32::UI::{
    Controls::{EM_GETPASSWORDCHAR, EM_GETSEL},
    Input::KeyboardAndMouse::{
        GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
        VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    },
    WindowsAndMessaging::{
        ES_PASSWORD, GA_ROOT, GUITHREADINFO, GWL_STYLE, GetAncestor, GetClassNameW,
        GetForegroundWindow, GetGUIThreadInfo, GetWindowLongW, GetWindowThreadProcessId,
        SMTO_ABORTIFHUNG, SMTO_ERRORONEXIT, SendMessageTimeoutW, WM_COPY, WM_GETTEXTLENGTH,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Focus {
    window: isize,
    control: isize,
    pid: u32,
}

impl Focus {
    fn current() -> Option<Self> {
        unsafe {
            let window = GetForegroundWindow();
            let mut pid = 0;
            let thread = GetWindowThreadProcessId(window, &mut pid);
            if thread == 0 || pid == 0 {
                return None;
            }
            let mut info = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            GetGUIThreadInfo(thread, &mut info);
            Some(Self {
                window: window as isize,
                control: info.hwndFocus as isize,
                pid,
            })
        }
    }
}

static BUSY: AtomicBool = AtomicBool::new(false);

/// Bound capture independently of any individual action's input limit.
pub const MAX_CHARS: usize = 16 * 1024;

pub enum Selection {
    Live(String),
    Preview(String),
    Item(String),
}

fn captured_text(text: String) -> Option<String> {
    (!text.trim().is_empty() && text.chars().count() <= MAX_CHARS).then_some(text)
}

// A collapsed text range blocks copying the current line. A native editor
// can provide more precise evidence than its accessibility provider.
fn can_copy(has_text_provider: bool, editor_selection: Option<bool>, terminal: bool) -> bool {
    !terminal && editor_selection.unwrap_or(!has_text_provider)
}

/// Reserve one operation at hotkey time. Even the queued result owns the guard:
/// a repeated press must not open the launcher in the middle of a copy/restore.
pub struct Capture(Focus);

impl Drop for Capture {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

impl Capture {
    pub fn begin(expected_window: isize) -> Option<Self> {
        let focus = Focus::current()?;
        if focus.window != expected_window {
            return None;
        }
        (!BUSY.swap(true, Ordering::AcqRel)).then(|| Self(focus))
    }

    pub fn is_current(&self) -> bool {
        Focus::current().as_ref() == Some(&self.0)
    }

    pub fn read(&self, owner: isize, recent: Option<&Recent>) -> Option<Selection> {
        if !self.is_current() {
            return None;
        }
        let point = recent::cursor();
        let recovery = recent.map(|r| r.take(self.0));
        let _com = super::shell::init_automation()?;
        let automation: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok()?;
        let (element, selected) = self.focused_selection(&automation)?;
        let (outside_editor, fallback) = if let Some(reply) = recovery {
            match reply.recv_timeout(Duration::from_secs(1)) {
                Ok(Some(recent::Recovery::OutsideEditor(result))) => (true, result),
                Ok(Some(recent::Recovery::Fallback(text))) => (false, Some(text)),
                Ok(None) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => (false, None),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return None,
            }
        } else {
            (false, None)
        };
        let has_text_provider = selected.is_some();
        if !outside_editor
            && let Some(text) = selected
                .filter(|s| !s.is_empty())
                .or_else(|| edit_text(&element, self.0))
        {
            return self
                .still_focused(&automation, &element)
                .then(|| captured_text(text))
                .flatten()
                .map(Selection::Live);
        }

        let start = Instant::now();
        while modifiers_down() {
            if start.elapsed() >= Duration::from_millis(700) || !self.is_current() {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let element = self.editor_after_alt(&automation, element)?;
        // Prefer copied text to the name of a focused list item. A child view
        // may have its own text selection inside the selected row.
        let selected = if outside_editor {
            fallback
        } else {
            self.copy_selection(owner, &automation, &element, has_text_provider)
                .and_then(captured_text)
                .map(Selection::Live)
                .or(fallback)
        };
        let selected = selected.or_else(|| {
            let pointed = point.and_then(|p| recent::selection_at(&automation, self.0, p));
            // Hovering one selected file must not discard the rest of a
            // multi-selection. Actual text still takes priority over names.
            if matches!(pointed, Some(Selection::Preview(_))) {
                return pointed;
            }
            selected_items(&element).or(pointed)
        })?;
        self.still_focused(&automation, &element)
            .then_some(selected)
    }

    fn copy_selection(
        &self,
        owner: isize,
        automation: &IUIAutomation,
        element: &IUIAutomationElement,
        has_text_provider: bool,
    ) -> Option<String> {
        if self.0.control == 0 || !self.is_current() {
            return None;
        }
        let class = window_class(self.0.control)?;
        let host = window_class(self.0.window)?;
        let element_class = unsafe { element.CurrentClassName() }.ok()?.to_string();
        let terminal = [host.as_str(), &class, &element_class]
            .into_iter()
            .any(terminal_class);
        let may_copy = || {
            let editor_selection = native_selection(self.0.control, &class).or_else(|| {
                (element_class == "ScintillaEditView")
                    .then(|| qt_selection_count(automation, self.0.window).is_some_and(|n| n > 0))
            });
            can_copy(has_text_provider, editor_selection, terminal)
        };
        if !may_copy() {
            return None;
        }
        let previous = clipboard::Snapshot::take(owner as _)?;
        if !may_copy()
            || !self.still_focused(automation, element)
            || modifiers_down()
            || !previous.unchanged()
        {
            return None;
        }
        if edit_class(&class) {
            // EM_GETSEL confirmed a selection. Address only this control, even
            // when its application consumes Ctrl+C before dispatching it.
            let delivered = unsafe {
                SendMessageTimeoutW(
                    self.0.control as _,
                    WM_COPY,
                    0,
                    0,
                    SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
                    150,
                    std::ptr::null_mut(),
                )
            };
            // A timed-out receiver may still finish copying. Don't send a
            // second request or abandon a pending clipboard restoration.
            if delivered == 0 || !previous.unchanged() {
                return previous.read_and_restore(self.0.pid);
            }
            if !self.still_focused(automation, element)
                || modifiers_down()
                || !may_copy()
                || !previous.unchanged()
            {
                return None;
            }
        }
        if !send_copy() {
            return None;
        }
        // Finish restoring the clipboard even if the user switches away.
        previous.read_and_restore(self.0.pid)
    }

    fn focused_selection(
        &self,
        automation: &IUIAutomation,
    ) -> Option<(IUIAutomationElement, Option<String>)> {
        // Chromium initially exposes only the host pane while enabling its
        // accessibility tree. Reacquire focus only during that transition.
        let start = Instant::now();
        loop {
            if !self.is_current() {
                return None;
            }
            let element = unsafe { automation.GetFocusedElement() }.ok()?;
            if !safe_control(&element) {
                return None;
            }
            let chromium = is_chromium(&element);
            let selected = accessible_selection(&element);
            if unsafe { element.CurrentProcessId() }.ok()? != self.0.pid as i32 {
                if !chromium {
                    return Some((element, selected));
                }
                return None;
            }
            let kind = unsafe { element.CurrentControlType() }.ok()?;
            if chromium
                && kind == UIA_PaneControlTypeId
                && selected.is_none()
                && start.elapsed() < Duration::from_millis(200)
            {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            let mut selected =
                document_selection(automation, &element, self.0.pid, kind, selected)?;
            // Electron can expose the document before its selection is ready.
            // Retry once on the same non-edit surface, regardless of the host app.
            if chromium
                && selected.as_deref().is_none_or(str::is_empty)
                && [
                    UIA_GroupControlTypeId,
                    UIA_TextControlTypeId,
                    UIA_DocumentControlTypeId,
                    UIA_PaneControlTypeId,
                ]
                .contains(&kind)
            {
                std::thread::sleep(Duration::from_millis(50));
                if !self.still_focused(automation, &element) {
                    return None;
                }
                selected = document_selection(
                    automation,
                    &element,
                    self.0.pid,
                    kind,
                    accessible_selection(&element),
                )?
                .or(selected);
            }
            return Some((element, selected));
        }
    }
}

// A focused group can have a collapsed range even when its document owns
// a selection. Preserve that empty range if no document provides text so
// we don't accidentally authorize a simulated copy. Outer None aborts.
fn document_selection(
    automation: &IUIAutomation,
    focus: &IUIAutomationElement,
    pid: u32,
    kind: UIA_CONTROLTYPE_ID,
    selected: Option<String>,
) -> Option<Option<String>> {
    if !needs_document(kind, selected.as_deref()) {
        return Some(selected);
    }
    unsafe {
        let walker = automation.RawViewWalker().ok()?;
        let mut current = focus.clone();
        for _ in 0..32 {
            let Ok(parent) = walker.GetParentElement(&current) else {
                break;
            };
            current = parent;
            if current.CurrentProcessId().ok()? != pid as i32 {
                break;
            }
            if !safe_control(&current) {
                return None;
            }
            let kind = current.CurrentControlType().ok()?;
            if kind == UIA_DocumentControlTypeId {
                return Some(accessible_selection(&current).or(selected));
            }
            if kind == UIA_EditControlTypeId {
                return None;
            }
        }
        Some(selected)
    }
}

impl Capture {
    fn still_focused(&self, automation: &IUIAutomation, element: &IUIAutomationElement) -> bool {
        unsafe {
            automation.GetFocusedElement().is_ok_and(|current| {
                automation
                    .CompareElements(element, &current)
                    .is_ok_and(|v| v.as_bool())
                    && safe_control(&current)
            }) && self.is_current()
        }
    }

    /// Windows consumes Q for the global hotkey. Qt can see only Alt, so on
    /// release it focuses the menu bar even though the editor is still selected.
    fn editor_after_alt(
        &self,
        automation: &IUIAutomation,
        original: IUIAutomationElement,
    ) -> Option<IUIAutomationElement> {
        unsafe {
            let current = automation.GetFocusedElement().ok()?;
            if current.CurrentClassName().ok()? != "QMenuBar" {
                return Some(original);
            }
            let original_class = original.CurrentClassName().ok()?;
            if (original_class != "QMenuBar" && original_class != "ScintillaEditView")
                || qt_selection_count(automation, self.0.window)? == 0
            {
                return None;
            }
            let root = automation
                .ElementFromHandle(HWND(self.0.window as _))
                .ok()?;
            let condition = automation
                .CreatePropertyCondition(UIA_ClassNamePropertyId, &"ScintillaEditView".into())
                .ok()?;
            let editors = root.FindAll(TreeScope_Descendants, &condition).ok()?;
            let mut visible = None;
            for i in 0..editors.Length().ok()? {
                let candidate = editors.GetElement(i).ok()?;
                if !candidate.CurrentIsOffscreen().ok()?.as_bool() {
                    if visible.is_some() {
                        return None;
                    }
                    visible = Some(candidate);
                }
            }
            let editor = visible?;
            if !safe_control(&editor) || !self.still_focused(automation, &current) {
                return None;
            }
            editor.SetFocus().ok()?;
            Some(editor)
        }
    }
}

fn needs_document(kind: UIA_CONTROLTYPE_ID, selected: Option<&str>) -> bool {
    kind != UIA_EditControlTypeId
        && kind != UIA_DocumentControlTypeId
        && selected.is_none_or(str::is_empty)
}

fn safe_control(element: &IUIAutomationElement) -> bool {
    // If password status cannot be established, fail closed on both paths.
    unsafe { element.CurrentIsPassword().is_ok_and(|v| !v.as_bool()) }
}

// Ctrl+C can interrupt a command. Check the host and focused control classes
// rather than the executable running inside the terminal.
fn terminal_class(class: &str) -> bool {
    [
        "ConsoleWindowClass",
        "CASCADIA_HOSTING_WINDOW_CLASS",
        "TermControl",
        "TerminalControl",
        "VirtualConsoleClass",
        "VirtualConsoleClassMain",
        "mintty",
    ]
    .iter()
    .any(|name| class.eq_ignore_ascii_case(name))
}

fn is_chromium(element: &IUIAutomationElement) -> bool {
    unsafe {
        element.CurrentFrameworkId().is_ok_and(|id| id == "Chrome")
            || element.CurrentClassName().is_ok_and(|class| {
                class == "Chrome_WidgetWin_1" || class == "Chrome_RenderWidgetHostHWND"
            })
    }
}

/// None = no usable text provider. Some("") = supported, but no selection.
fn accessible_selection(element: &IUIAutomationElement) -> Option<String> {
    unsafe {
        let pattern: IUIAutomationTextPattern =
            element.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
        if pattern.SupportedTextSelection().ok() == Some(SupportedTextSelection_None) {
            return None;
        }
        let ranges = pattern.GetSelection().ok()?;
        let mut selected = String::new();
        let count = ranges.Length().ok()?;
        if count > 32 {
            return Some(String::new());
        }
        for i in 0..count {
            let text = ranges
                .GetElement(i)
                .ok()?
                .GetText((2 * MAX_CHARS + 1) as i32)
                .ok()?
                .to_string();
            if !text.is_empty() {
                if !selected.is_empty() {
                    selected.push('\n');
                }
                selected.push_str(&text);
                if selected.len() > MAX_CHARS * 4 {
                    break;
                }
            }
        }
        Some(selected)
    }
}

fn selection_children(
    container: &IUIAutomationElement,
) -> Option<(IUIAutomationElementArray, i32)> {
    unsafe {
        let pattern: IUIAutomationSelectionPattern =
            container.GetCurrentPatternAs(UIA_SelectionPatternId).ok()?;
        let items = pattern.GetCurrentSelection().ok()?;
        let count = items.Length().ok()?;
        (1..=64).contains(&count).then_some((items, count))
    }
}

/// Lists can focus either the container or a single item in a multi-selection.
/// Read only the names reported by the selection provider, never the entire list.
fn selected_items(element: &IUIAutomationElement) -> Option<Selection> {
    unsafe {
        let item = element
            .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
            .ok();
        let container = item
            .as_ref()
            .and_then(|i| i.CurrentSelectionContainer().ok());
        let (items, count) = selection_children(container.as_ref().unwrap_or(element))?;
        let pid = element.CurrentProcessId().ok()?;
        let mut names = Vec::new();
        for i in 0..count {
            let selected = items.GetElement(i).ok()?;
            if !safe_control(&selected) || selected.CurrentProcessId().ok()? != pid {
                return None;
            }
            let name = captured_text(selected.CurrentName().ok()?.to_string())?;
            if count == 1 {
                return Some(Selection::Item(name));
            }
            names.push(clean(&name)?);
        }
        captured_text(names.join("\n")).map(Selection::Preview)
    }
}

fn window_class(control: isize) -> Option<String> {
    let mut class = [0; 128];
    let n = unsafe { GetClassNameW(control as _, class.as_mut_ptr(), class.len() as i32) };
    (n > 0).then(|| String::from_utf16_lossy(&class[..n as usize]))
}

fn edit_class(class: &str) -> bool {
    [
        "Edit",
        "RichEdit",
        "RichEdit20A",
        "RichEdit20W",
        "RICHEDIT50W",
    ]
    .iter()
    .any(|name| class.eq_ignore_ascii_case(name))
}

/// Query selection bounds without reading a document or passing pointers
/// between processes. A timeout is not evidence of a selection.
fn native_selection(control: isize, class: &str) -> Option<bool> {
    const SCI_GETSELECTIONEMPTY: u32 = 2650;
    let message = if edit_class(class) {
        EM_GETSEL
    } else if class == "Scintilla" {
        SCI_GETSELECTIONEMPTY
    } else {
        return None;
    };
    Some(query(control, message).is_some_and(|result| {
        if message == EM_GETSEL {
            edit_offsets(result).is_some()
        } else {
            result == 0
        }
    }))
}

fn query(control: isize, message: u32) -> Option<usize> {
    let mut result = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            control as _,
            message,
            0,
            0,
            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            100,
            &mut result,
        )
    };
    (ok != 0).then_some(result)
}

fn edit_offsets(packed: usize) -> Option<std::ops::Range<usize>> {
    // EM_GETSEL returns -1 for offsets that don't fit in the packed result.
    let start = packed & 0xffff;
    let end = (packed >> 16) & 0xffff;
    (start < end).then_some(start..end)
}

/// A standard Unicode Edit may expose only ValuePattern. Check an actual
/// selection first and slice the BSTR by its UTF-16 offsets. Rich Edit uses
/// different line-break rules, so leave it to TextPattern and WM_COPY.
fn edit_text(element: &IUIAutomationElement, focus: Focus) -> Option<String> {
    unsafe {
        if element.CurrentControlType().ok()? != UIA_EditControlTypeId
            || element.CurrentProcessId().ok()? != focus.pid as i32
            || !safe_control(element)
        {
            return None;
        }
        let hwnd = element.CurrentNativeWindowHandle().ok()?.0;
        let control = hwnd as isize;
        if hwnd.is_null()
            || GetAncestor(hwnd, GA_ROOT) as isize != focus.window
            || !window_class(control)?.eq_ignore_ascii_case("Edit")
            || GetWindowLongW(hwnd, GWL_STYLE) & ES_PASSWORD != 0
            || query(control, EM_GETPASSWORDCHAR)? != 0
        {
            return None;
        }
        let offsets = edit_offsets(query(control, EM_GETSEL)?)?;
        let len = query(control, WM_GETTEXTLENGTH)?;
        if len > u16::MAX as usize || offsets.end > len || offsets.len() > 2 * MAX_CHARS {
            return None;
        }
        let pattern: IUIAutomationValuePattern =
            element.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
        let value = pattern.CurrentValue().ok()?;
        if value.len() != len
            || !safe_control(element)
            || edit_offsets(query(control, EM_GETSEL)?)? != offsets
        {
            return None;
        }
        String::from_utf16(value.get(offsets)?).ok()
    }
}

/// Qt ScintillaEditView can return an empty (-1, -1) range even for
/// highlighted text. Its status bar, unlike the text provider, reports the
/// actual selection count. Never infer a selection from the document or caret.
fn qt_selection_count(automation: &IUIAutomation, window: isize) -> Option<usize> {
    unsafe {
        let root = automation.ElementFromHandle(HWND(window as _)).ok()?;
        let condition = automation.CreateTrueCondition().ok()?;
        let children = root.FindAll(TreeScope_Children, &condition).ok()?;
        for i in 0..children.Length().ok()? {
            let child = children.GetElement(i).ok()?;
            if child.CurrentControlType().ok() != Some(UIA_StatusBarControlTypeId) {
                continue;
            }
            let labels = child.FindAll(TreeScope_Children, &condition).ok()?;
            for j in 0..labels.Length().ok()? {
                let label = labels.GetElement(j).ok()?.CurrentName().ok()?.to_string();
                if let Some(count) = selection_count(&label) {
                    return Some(count);
                }
            }
        }
    }
    None
}

fn selection_count(label: &str) -> Option<usize> {
    let label = label.to_ascii_lowercase();
    ["选中", "選中", "selected", "selection", "sel"]
        .iter()
        .find_map(|key| {
            let (_, rest) = label.rsplit_once(key)?;
            let count = rest.trim_start().strip_prefix([':', '：'])?.trim_start();
            count
                .split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse()
                .ok()
        })
}

fn clean(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn modifiers_down() -> bool {
    [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
        .into_iter()
        .any(|vk| unsafe { GetAsyncKeyState(vk as i32) < 0 })
}

fn key_input(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send_copy() -> bool {
    let key = b'C' as VIRTUAL_KEY;
    let inputs = [
        key_input(VK_CONTROL, false),
        key_input(key, false),
        key_input(key, true),
        key_input(VK_CONTROL, true),
    ];
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        ) == inputs.len() as u32
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // A noninteractive station has no foreground window. Address the test EDIT
    // by handle, then use the same selection providers as a middle-button hold.
    pub(crate) fn read_test_editor(hwnd: isize) -> Selection {
        let _com = crate::platform::shell::init_automation().unwrap();
        let automation: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.unwrap();
        let element = unsafe { automation.ElementFromHandle(HWND(hwnd as _)) }.unwrap();
        let focus = Focus {
            window: hwnd,
            control: hwnd,
            pid: std::process::id(),
        };
        assert!(safe_control(&element));
        let text = accessible_selection(&element)
            .filter(|s| !s.is_empty())
            .or_else(|| edit_text(&element, focus))
            .and_then(captured_text)
            .expect("missing native selection");
        Selection::Live(text)
    }

    #[test]
    #[ignore = "opens a local test page in an isolated Chrome profile"]
    fn live_chromium_message_selection() {
        use std::process::Command;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            FindWindowExW, GetWindowTextW, PostMessageW, WM_CLOSE,
        };
        let dir = tempfile::tempdir().unwrap();
        let html = dir.path().join("message.html");
        std::fs::write(
            &html,
            r#"<!doctype html><meta charset=utf-8>
            <main tabindex=0><p>Before</p><span style="font:32px monospace">rtools 测试</span><p>After</p></main>
            <textarea>unrelated</textarea>
            <script>
            document.addEventListener('copy', event => event.preventDefault());
            document.querySelector('main').focus();
            const text = document.querySelector('span').firstChild;
            getSelection().setBaseAndExtent(text,0,text,text.length);
            if (String(getSelection()) === 'rtools 测试') document.title='rtools-selection-fixture';
            setTimeout(() => {
              getSelection().removeAllRanges();
              const prefix = document.createRange();
              prefix.setStart(text, 0);
              prefix.setEnd(text, 6);
              const ratio = prefix.getBoundingClientRect().width / text.parentElement.getBoundingClientRect().width;
              document.title='rtools-selection-fixture-cleared-' + Math.round(ratio * 1000);
            }, 1800);
            </script>"#,
        )
        .unwrap();
        let mut child = Command::new(r"C:\Program Files\Google\Chrome\Application\chrome.exe")
            .arg(format!(
                "--user-data-dir={}",
                dir.path().join("profile").display()
            ))
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--force-renderer-accessibility=complete",
                "--disable-backgrounding-occluded-windows",
                "--disable-renderer-backgrounding",
            ])
            .arg(format!(
                "--app=file:///{}",
                html.display().to_string().replace('\\', "/")
            ))
            .spawn()
            .unwrap();
        let start = Instant::now();
        let mut activated = false;
        let focus = loop {
            // Windows may open the isolated browser in the background. Only
            // activate the fixture window owned by the process we just started.
            if !activated && start.elapsed() > Duration::from_millis(750) {
                unsafe {
                    let mut hwnd = std::ptr::null_mut();
                    loop {
                        hwnd = FindWindowExW(
                            std::ptr::null_mut(),
                            hwnd,
                            windows_sys::w!("Chrome_WidgetWin_1"),
                            std::ptr::null(),
                        );
                        if hwnd.is_null() {
                            break;
                        }
                        let mut pid = 0;
                        GetWindowThreadProcessId(hwnd, &mut pid);
                        if pid != child.id() {
                            continue;
                        }
                        let mut title = [0; 256];
                        let n = GetWindowTextW(hwnd, title.as_mut_ptr(), 256);
                        if String::from_utf16_lossy(&title[..n as usize])
                            .contains("rtools-selection-fixture")
                        {
                            crate::platform::window::force_foreground(hwnd as isize);
                            activated = true;
                            break;
                        }
                    }
                }
            }
            if let Some(f) = Focus::current()
                && f.pid == child.id()
            {
                let mut title = [0; 256];
                let n = unsafe { GetWindowTextW(f.window as _, title.as_mut_ptr(), 256) };
                if String::from_utf16_lossy(&title[..n as usize])
                    .contains("rtools-selection-fixture")
                {
                    break f;
                }
            }
            if start.elapsed() > Duration::from_secs(8) {
                let _ = child.kill();
                let _ = child.wait();
                panic!("fixture failed to get foreground focus");
            }
            std::thread::sleep(Duration::from_millis(40));
        };

        crate::platform::window::force_foreground(focus.window as _);
        // No clipboard owner, so this must come from the accessibility tree.
        let start = Instant::now();
        let selected = loop {
            let value = Capture::begin(focus.window).and_then(|c| c.read(0, None));
            if value.is_some() || start.elapsed() > Duration::from_millis(850) {
                break value;
            }
            crate::platform::window::force_foreground(focus.window as _);
            std::thread::sleep(Duration::from_millis(40));
        };
        let recovery = recent::tests::check_browser_drag(focus);
        unsafe { PostMessageW(focus.window as _, WM_CLOSE, 0, 0) };
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if start.elapsed() > Duration::from_secs(5) {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        assert_eq!(recovery, Ok(()));
        assert!(matches!(selected, Some(Selection::Live(s)) if s == "rtools 测试"));
    }

    #[test]
    fn chromium_child_can_report_an_empty_range_inside_selected_message() {
        for kind in [
            UIA_GroupControlTypeId,
            UIA_TextControlTypeId,
            UIA_PaneControlTypeId,
        ] {
            assert!(needs_document(kind, Some("")));
            assert!(needs_document(kind, None));
            assert!(!needs_document(kind, Some("selected")));
        }
        for kind in [UIA_EditControlTypeId, UIA_DocumentControlTypeId] {
            assert!(!needs_document(kind, Some("")));
            assert!(!needs_document(kind, None));
        }
    }

    #[test]
    fn copy_fallback_is_global_but_respects_empty_selections() {
        assert!(can_copy(false, None, false));
        assert!(!can_copy(true, None, false));
        for provider in [false, true] {
            assert!(!can_copy(provider, Some(false), false));
            assert!(can_copy(provider, Some(true), false));
        }
    }

    #[test]
    fn terminal_controls_never_receive_a_copy_chord() {
        for class in [
            "ConsoleWindowClass",
            "CASCADIA_HOSTING_WINDOW_CLASS",
            "TermControl",
        ] {
            assert!(terminal_class(class));
            assert!(!can_copy(false, None, terminal_class(class)));
            assert!(!can_copy(true, Some(true), terminal_class(class)));
        }
        assert!(!terminal_class("CustomView"));
    }

    #[test]
    fn qt_selection_is_not_the_line_or_column_number() {
        assert_eq!(selection_count("行：1 列：22 选中：22"), Some(22));
        assert_eq!(selection_count("行：1 列：22 选中：0"), Some(0));
        assert_eq!(selection_count("Ln: 5 Col: 14 Sel: 7 | 1"), Some(7));
        assert_eq!(selection_count("Selected: 3"), Some(3));
        assert_eq!(selection_count("行：23 列：42"), None);
        assert_eq!(selection_count("选中：-1"), None);
    }

    #[test]
    fn selection_keeps_plugin_input_intact_or_declines_an_oversize_value() {
        let text = "  line one\n  line two  ";
        assert_eq!(captured_text(text.into()).as_deref(), Some(text));
        assert_eq!(captured_text("x".repeat(MAX_CHARS + 1)), None);
        assert_eq!(captured_text("  \n".into()), None);
    }

    #[test]
    fn only_nonempty_selections_are_sent() {
        assert_eq!(clean("  hello world  ").as_deref(), Some("hello world"));
        assert_eq!(clean(" \n\t "), None);
    }

    #[test]
    fn a_control_change_in_the_same_window_cancels_capture() {
        let original = Focus {
            window: 1,
            control: 2,
            pid: 3,
        };
        assert!(
            original
                != Focus {
                    control: 4,
                    ..original
                }
        );
        assert!(original != Focus { pid: 4, ..original });
    }
}
