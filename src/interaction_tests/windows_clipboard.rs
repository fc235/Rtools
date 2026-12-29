//! Exercise the real Win32 clipboard without touching the interactive station.
use super::*;
use crate::platform::wide;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::HWND,
    System::{
        DataExchange::{
            CloseClipboard, CountClipboardFormats, EmptyClipboard, GetClipboardOwner,
            GetClipboardSequenceNumber, GetOpenClipboardWindow, OpenClipboard,
        },
        StationsAndDesktops::*,
    },
    UI::{Controls::EM_SETSEL, WindowsAndMessaging::*},
};

struct Fixture {
    editor: HWND,
    launcher: HWND,
}

impl Fixture {
    fn new() -> Self {
        // The station is process-wide. Only switch in the single-test child,
        // before creating any windows or launching the clipboard worker.
        unsafe {
            let access = WINSTA_CREATEDESKTOP
                | WINSTA_ACCESSCLIPBOARD
                | WINSTA_ACCESSGLOBALATOMS
                | WINSTA_READATTRIBUTES;
            let station = CreateWindowStationW(null(), 0, access as u32, null());
            assert!(!station.is_null(), "{}", std::io::Error::last_os_error());
            assert_ne!(SetProcessWindowStation(station), 0);
            assert_eq!(GetProcessWindowStation(), station);
            let mut flags = USEROBJECTFLAGS::default();
            assert_ne!(
                GetUserObjectInformationW(
                    station,
                    UOI_FLAGS,
                    (&raw mut flags).cast(),
                    size_of_val(&flags) as u32,
                    null_mut()
                ),
                0
            );
            assert_eq!(flags.dwFlags & WSF_VISIBLE as u32, 0, "interactive station");
            let name = wide(&format!("rtools-test-{}", std::process::id()));
            let desktop = CreateDesktopW(
                name.as_ptr(),
                null(),
                null(),
                0,
                DESKTOP_CREATEWINDOW | DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS,
                null(),
            );
            assert!(!desktop.is_null());
            assert_ne!(SetThreadDesktop(desktop), 0);
            let window = |class: &str, style, parent| {
                let hwnd = CreateWindowExW(
                    0,
                    wide(class).as_ptr(),
                    null(),
                    style,
                    0,
                    0,
                    400,
                    100,
                    parent,
                    null_mut(),
                    null_mut(),
                    null(),
                );
                assert!(!hwnd.is_null());
                hwnd
            };
            Self {
                editor: window("EDIT", WS_POPUP | ES_MULTILINE as u32, null_mut()),
                launcher: window("STATIC", 0, HWND_MESSAGE),
            }
        }
    }

    fn select(&self, text: &str, start: usize, end: isize) {
        unsafe {
            assert_ne!(SetWindowTextW(self.editor, wide(text).as_ptr()), 0);
            SendMessageW(self.editor, EM_SETSEL, start, end);
        }
    }

    fn copy(&self, text: &str) -> u32 {
        self.select(text, 0, -1);
        unsafe {
            // Windows may reuse the logon's noninteractive station. Hold the
            // clipboard until the same thread's EDIT performs and closes WM_COPY.
            assert_ne!(OpenClipboard(self.editor), 0);
            let owner = GetClipboardOwner();
            if owner != self.editor && (!owner.is_null() || CountClipboardFormats() != 0) {
                CloseClipboard();
                panic!("another process is using the noninteractive clipboard");
            }
            SendMessageW(self.editor, WM_COPY, 0, 0);
            if GetOpenClipboardWindow() == self.editor {
                CloseClipboard();
            }
            assert_eq!(GetClipboardOwner(), self.editor);
            assert!(CountClipboardFormats() > 0);
            GetClipboardSequenceNumber()
        }
    }

    fn clear(&self) {
        unsafe {
            if OpenClipboard(self.editor) != 0 {
                if GetClipboardOwner() == self.editor {
                    EmptyClipboard();
                }
                CloseClipboard();
            }
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.clear();
        unsafe {
            DestroyWindow(self.editor);
            DestroyWindow(self.launcher);
        }
    }
}

#[test]
#[ignore = "runs PowerShell with a real clipboard on a noninteractive window station"]
fn live_plugin_windows_clipboard() {
    const CHILD: &str = "RTOOLS_CLIPBOARD_TEST_CHILD";
    let Some(profile) = std::env::var_os(CHILD) else {
        let profile = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "interaction_tests::windows_clipboard::live_plugin_windows_clipboard",
                "--nocapture",
            ])
            .env(CHILD, profile.path())
            .env("APPDATA", profile.path())
            .status()
            .unwrap();
        assert!(status.success(), "clipboard child failed: {status}");
        assert!(
            profile.path().join("rtools/plugins").is_dir(),
            "no child test ran"
        );
        return;
    };
    assert_eq!(std::env::var_os("APPDATA"), Some(profile));

    let fixture = Fixture::new();
    let root = store::directory().unwrap().join("plugins");
    std::fs::create_dir_all(&root).unwrap();
    let (id, command, expected) = if let Some(src) = std::env::var_os("RTOOLS_TEST_TEMPLATE") {
        // Only run an external script when the developer explicitly supplied it.
        let dir = root.join("my-plugin");
        std::fs::create_dir(&dir).unwrap();
        for file in ["plugin.json", "main.ps1"] {
            std::fs::copy(PathBuf::from(&src).join(file), dir.join(file)).unwrap();
        }
        ("my-plugin", "/oneline", "Hello 世界🙂")
    } else {
        plugins::install_example(&root).unwrap();
        ("text-tools", "/upper", "HELLO\r\n世界🙂")
    };
    let mut ui = Launcher::new();
    ui.app.hwnd = fixture.launcher as isize;
    ui.app.store.show_tray_icon = false;
    ui.app.plugins.root = Some(root);
    ui.app.plugins.reload(&ui.ctx);
    ui.wait_for_plugins();
    ui.app.store.enabled_plugins = ui
        .app
        .plugins
        .catalog
        .toggle(id, &Default::default())
        .unwrap();

    let text = "Hello\r\n世界🙂";
    let before = fixture.copy(text);
    ui.type_text(command);
    assert!(ui.app.panel.clipboard.is_none());
    assert!(
        rendered_text(&mut ui)
            .iter()
            .any(|(s, _)| s.contains("预览剪贴板"))
    );
    ui.press(Key::Enter);
    ui.wait_for_preview();
    ui.assert_input(command);
    assert_eq!(ui.app.panel.text, text, "{:?}", ui.app.notice);
    assert!(ui.app.panel.from_clipboard);
    assert!(
        rendered_text(&mut ui)
            .iter()
            .any(|(s, _)| s == "Hello 世界🙂")
    );
    assert_eq!(unsafe { GetClipboardSequenceNumber() }, before);
    let after = fixture.copy("different");
    assert_ne!(before, after);
    ui.press(Key::Enter);
    assert_eq!(ui.wait_for_result().as_deref(), Ok(expected));
    assert_eq!(unsafe { GetClipboardSequenceNumber() }, after);
    ui.press(Key::Escape);
    ui.assert_input(command);
    assert_eq!(ui.app.panel.text, text);

    // Select a strict substring, including CRLF and a surrogate pair. The
    // clipboard still holds unrelated text throughout this invocation.
    fixture.select(
        &format!("skip {text} end"),
        5,
        5 + text.encode_utf16().count() as isize,
    );
    let selection = selection::tests::read_test_editor(fixture.editor as isize);
    ui.app
        .show_capture(&ui.ctx, SelectionTarget::Panel, Some(selection));
    ui.frame(vec![]);
    assert_eq!(ui.app.panel.text, text);
    assert!(!ui.app.panel.from_clipboard);
    let filter = &command[1..];
    let check_command = |ui: &Launcher, row: usize| {
        assert_eq!(
            ui.app.items[row].action,
            Action::RunPlugin {
                id: id.into(),
                keyword: filter.into(),
                input: ui.app.panel.text.clone(),
            }
        );
    };
    // Alt+3 runs the first plugin without first moving the highlight to it.
    check_command(&ui, 2);
    ui.frame(
        keystroke(Key::Num3)
            .map(|mut event| {
                if let Event::Key { modifiers, .. } = &mut event {
                    *modifiers = egui::Modifiers::ALT;
                }
                event
            })
            .into(),
    );
    assert_eq!(ui.wait_for_result().as_deref(), Ok(expected));
    assert_eq!(unsafe { GetClipboardSequenceNumber() }, after);
    ui.press(Key::Escape);
    ui.assert_input("");
    check_command(&ui, ui.app.selected);
    assert_eq!(ui.app.panel.text, text);
    ui.click_label("用剪贴板");
    ui.wait_for_preview();
    check_command(&ui, ui.app.selected);
    assert_eq!(ui.app.panel.text, "different");
    ui.click_label("清空");
    ui.type_text("手动输入");
    ui.press(Key::Enter);
    assert!(!ui.app.panel.from_clipboard);
    check_command(&ui, ui.app.selected);
    ui.type_text(filter);
    for invalid in [" \r\n ".to_owned(), "x".repeat(selection::MAX_CHARS + 1)] {
        let sequence = fixture.copy(&invalid);
        ui.click_label("用剪贴板");
        ui.wait_for_preview();
        assert!(ui.app.notice.as_ref().unwrap().0.contains("未读到"));
        assert_eq!(ui.app.panel.text, "手动输入");
        assert_eq!(unsafe { GetClipboardSequenceNumber() }, sequence);
    }
    fixture.clear();
    assert_eq!(unsafe { CountClipboardFormats() }, 0);
    ui.click_label("用剪贴板");
    ui.wait_for_preview();
    assert!(ui.app.notice.as_ref().unwrap().0.contains("未读到"));
    assert_eq!(ui.app.panel.text, "手动输入");
    ui.assert_input(filter);
    ui.press(Key::Enter);
    assert_eq!(ui.wait_for_result().as_deref(), Ok("手动输入"));
    ui.press(Key::Escape);
    ui.assert_input(filter);
    assert_eq!(ui.app.panel.text, "手动输入");
    ui.press(Key::Escape);
    ui.assert_input("");
    assert_eq!(ui.app.selected, 0);
    assert_eq!(ui.app.panel.text, "手动输入");
    ui.press(Key::Escape);
    assert_eq!(ui.app.view, View::Apps);
    assert!(ui.app.panel.text.is_empty());
}
