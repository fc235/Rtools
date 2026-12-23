//! Read the selection of the focused control or its containing web document.

mod clipboard;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::{
    Foundation::HWND,
    System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationSelectionItemPattern,
        IUIAutomationSelectionPattern, IUIAutomationTextPattern, SupportedTextSelection_None,
        TreeScope_Children, TreeScope_Descendants, UIA_CONTROLTYPE_ID, UIA_ClassNamePropertyId,
        UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_GroupControlTypeId,
        UIA_PaneControlTypeId, UIA_SelectionItemPatternId, UIA_SelectionPatternId,
        UIA_StatusBarControlTypeId, UIA_TextControlTypeId, UIA_TextPatternId,
    },
};
use windows_sys::Win32::UI::{
    Controls::EM_GETSEL,
    Input::KeyboardAndMouse::{
        GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
        VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    },
    WindowsAndMessaging::{
        GUITHREADINFO, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo,
        GetWindowThreadProcessId, SMTO_ABORTIFHUNG, SMTO_ERRORONEXIT, SendMessageTimeoutW,
    },
};

#[derive(PartialEq, Eq)]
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Keyboard,
    Middle,
}

impl Trigger {
    fn input(self, text: String) -> Option<String> {
        match self {
            Self::Keyboard => clean(&text),
            Self::Middle => {
                (!text.trim().is_empty() && text.chars().count() <= MAX_CHARS).then_some(text)
            }
        }
    }

    fn can_copy(
        self,
        has_text_provider: bool,
        editor_selection: Option<bool>,
        chat_view: bool,
    ) -> bool {
        // Don't send Ctrl+C to arbitrary apps on a middle press. Editors may
        // copy an entire line and terminals may interrupt a running command.
        editor_selection.unwrap_or(!has_text_provider && (self == Self::Keyboard || chat_view))
    }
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

    pub fn read(&self, owner: isize, trigger: Trigger) -> Option<String> {
        if !self.is_current() {
            return None;
        }
        let _com = super::shell::init_automation()?;
        let automation: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok()?;
        let (element, mut selected) = self.focused_selection(&automation)?;
        if trigger == Trigger::Middle
            && selected.as_deref().is_none_or(str::is_empty)
            && let Some(items) = selected_items(&element)
        {
            selected = Some(items);
        }
        let has_text_provider = selected.is_some();
        if let Some(text) = selected.filter(|s| !s.is_empty()) {
            return self
                .still_focused(&automation, &element)
                .then(|| trigger.input(text))
                .flatten();
        }

        let start = Instant::now();
        while modifiers_down() {
            if start.elapsed() >= Duration::from_millis(700) || !self.is_current() {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let element = if trigger == Trigger::Keyboard {
            self.editor_after_alt(&automation, element)?
        } else {
            element
        };
        // A normal collapsed range means no selection, not permission to copy
        // the current line. Only override it with positive editor evidence.
        let may_copy = || {
            let editor_selection = native_selection(self.0.control).or_else(|| {
                unsafe { element.CurrentClassName() }
                    .is_ok_and(|s| s == "ScintillaEditView")
                    .then(|| qt_selection_count(&automation, self.0.window).is_some_and(|n| n > 0))
            });
            let chat_view = trigger == Trigger::Middle
                && !has_text_provider
                && editor_selection.is_none()
                && is_chat_view(&element, self.0.pid);
            trigger.can_copy(has_text_provider, editor_selection, chat_view)
        };
        if self.0.control == 0 || !may_copy() {
            return None;
        }
        let previous = clipboard::Snapshot::take(owner as _)?;
        if !may_copy()
            || !self.still_focused(&automation, &element)
            || modifiers_down()
            || !previous.unchanged()
        {
            return None;
        }
        if !send_copy() {
            return None;
        }
        // Finish restoring the clipboard even if the user switches away.
        let text = previous.read_and_restore(self.0.pid)?;
        self.still_focused(&automation, &element)
            .then(|| trigger.input(text))
            .flatten()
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
            if !is_chromium(&element) {
                let selected = accessible_selection(&element);
                return Some((element, selected));
            }
            if unsafe { element.CurrentProcessId() }.ok()? != self.0.pid as i32 {
                return None;
            }
            let selected = accessible_selection(&element);
            let kind = unsafe { element.CurrentControlType() }.ok()?;
            if kind == UIA_PaneControlTypeId
                && selected.is_none()
                && start.elapsed() < Duration::from_millis(200)
            {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            let mut selected = self.chromium_selection(automation, &element, kind, selected)?;
            // Electron can expose the document before its selection is ready.
            // Retry once on the same chat surface, never on a newly focused input.
            if selected.as_deref().is_none_or(str::is_empty) && is_chat_view(&element, self.0.pid) {
                std::thread::sleep(Duration::from_millis(50));
                if !self.still_focused(automation, &element) {
                    return None;
                }
                selected = self
                    .chromium_selection(automation, &element, kind, accessible_selection(&element))?
                    .or(selected);
            }
            return Some((element, selected));
        }
    }

    // A focused group can have a collapsed range even when its document owns
    // a selection. Preserve that empty range if no document provides text so
    // we don't accidentally authorize a simulated copy. Outer None aborts.
    fn chromium_selection(
        &self,
        automation: &IUIAutomation,
        focus: &IUIAutomationElement,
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
                if current.CurrentProcessId().ok()? != self.0.pid as i32 {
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

// Some Electron builds expose only the host pane, even after UIA settles.
// Limit the keyboard-style fallback to known chat hosts and non-edit controls.
fn is_chat_view(element: &IUIAutomationElement, pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
    };
    unsafe {
        if element.CurrentProcessId().ok() != Some(pid as i32) || !is_chromium(element) {
            return false;
        }
        let Ok(kind) = element.CurrentControlType() else {
            return false;
        };
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return false;
        }
        let mut path = [0; 1024];
        let mut len = path.len() as u32;
        let ok =
            QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, path.as_mut_ptr(), &mut len);
        CloseHandle(process);
        ok != 0 && chat_control(&String::from_utf16_lossy(&path[..len as usize]), kind)
    }
}

fn chat_control(path: &str, kind: UIA_CONTROLTYPE_ID) -> bool {
    let name = std::path::Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    (name.eq_ignore_ascii_case("ChatGPT.exe") || name.eq_ignore_ascii_case("Codex.exe"))
        && [
            UIA_GroupControlTypeId,
            UIA_TextControlTypeId,
            UIA_DocumentControlTypeId,
            UIA_PaneControlTypeId,
        ]
        .contains(&kind)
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

/// Lists can focus either the container or a single item in a multi-selection.
/// Read only the names reported by the selection provider, never the entire list.
fn selected_items(element: &IUIAutomationElement) -> Option<String> {
    unsafe {
        let item = element
            .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
            .ok();
        let container = item
            .as_ref()
            .and_then(|i| i.CurrentSelectionContainer().ok());
        let pattern: IUIAutomationSelectionPattern = container
            .as_ref()
            .unwrap_or(element)
            .GetCurrentPatternAs(UIA_SelectionPatternId)
            .ok()?;
        let items = pattern.GetCurrentSelection().ok()?;
        let count = items.Length().ok()?;
        if !(1..=64).contains(&count) {
            return None;
        }
        let mut names = Vec::new();
        for i in 0..count {
            let selected = items.GetElement(i).ok()?;
            if !safe_control(&selected) {
                return None;
            }
            names.push(clean(&selected.CurrentName().ok()?.to_string())?);
        }
        Some(names.join("\n"))
    }
}

/// Query selection bounds without reading a document or passing pointers
/// between processes. A timeout is not evidence of a selection.
fn native_selection(control: isize) -> Option<bool> {
    const SCI_GETSELECTIONEMPTY: u32 = 2650;
    let mut class = [0; 64];
    let n = unsafe { GetClassNameW(control as _, class.as_mut_ptr(), class.len() as i32) };
    let class = String::from_utf16_lossy(&class[..n as usize]);
    let message = if class.eq_ignore_ascii_case("Edit") {
        EM_GETSEL
    } else if class == "Scintilla" {
        SCI_GETSELECTIONEMPTY
    } else {
        return None;
    };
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
    Some(
        ok != 0
            && if message == EM_GETSEL {
                // Both halves are 0xffff when either offset is too large to pack.
                result as u16 != (result >> 16) as u16
            } else {
                result == 0
            },
    )
}

/// Notepad--'s Qt ScintillaEditView returns an empty (-1, -1) range even for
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
mod tests {
    use super::*;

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
            <main tabindex=0><p>Before</p><span>rtools 测试</span><p>After</p></main>
            <textarea>unrelated</textarea>
            <script>
            document.querySelector('main').focus();
            const text = document.querySelector('span').firstChild;
            getSelection().setBaseAndExtent(text,0,text,text.length);
            if (String(getSelection()) === 'rtools 测试') document.title='rtools-selection-fixture';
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
                            crate::platform::window::force_foreground(hwnd);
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
        // No owner window: neither trigger can use the clipboard to pass this test.
        let read = |trigger| Capture::begin(focus.window)?.read(0, trigger);
        let middle = read(Trigger::Middle);
        let keyboard = read(Trigger::Keyboard);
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
        assert_eq!(middle.as_deref(), Some("rtools 测试"));
        assert_eq!(keyboard, middle);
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
    fn mouse_needs_positive_selection_evidence_before_copying_from_unknown_controls() {
        // A middle press can also mean pan or auto-scroll. Some code editors
        // copy an entire unselected line; a terminal may interrupt a command.
        assert!(!Trigger::Middle.can_copy(false, None, false));
        assert!(Trigger::Keyboard.can_copy(false, None, false));
        for trigger in [Trigger::Middle, Trigger::Keyboard] {
            assert!(!trigger.can_copy(true, None, false));
            assert!(!trigger.can_copy(false, Some(false), false));
            assert!(trigger.can_copy(true, Some(true), false));
            assert!(trigger.can_copy(false, Some(true), false));
        }
    }

    #[test]
    fn middle_uses_keyboard_fallback_only_for_chat_surfaces_without_a_provider() {
        assert!(chat_control(r"C:\app\ChatGPT.exe", UIA_PaneControlTypeId));
        assert!(chat_control("codex.exe", UIA_GroupControlTypeId));
        assert!(!chat_control("Codex.exe", UIA_EditControlTypeId));
        assert!(!chat_control("Code.exe", UIA_PaneControlTypeId));
        assert!(!chat_control("OtherChatGPT.exe", UIA_GroupControlTypeId));
        assert!(Trigger::Middle.can_copy(false, None, true));
        assert!(!Trigger::Middle.can_copy(true, None, true));
        assert!(!Trigger::Middle.can_copy(false, Some(false), true));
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
        assert_eq!(Trigger::Middle.input(text.into()).as_deref(), Some(text));
        assert_eq!(Trigger::Middle.input("x".repeat(MAX_CHARS + 1)), None);
        assert_eq!(Trigger::Keyboard.input(text.into()), clean(text));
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
