//! Drive the actual search bar without registering system hotkeys or opening a window.
use super::*;
use egui::{Event, Key};

mod attachments;
mod file_menu;
mod window_position;
mod windows_clipboard;

pub(crate) use attachments::check_middle_picture;

struct Launcher {
    ctx: egui::Context,
    app: App,
}

impl From<&str> for selection_ui::Preview {
    fn from(text: &str) -> Self {
        Self {
            content: selection::Selection::Live(text.into()),
            from_clipboard: true,
        }
    }
}

impl Launcher {
    fn new() -> Self {
        let ctx = egui::Context::default();
        let mut app = App::launcher(&ctx, Palette::light());
        app.index = Some(Index::new(vec![
            search::Entry::new("微信".into(), "wx.lnk".into()),
            search::Entry::new("工具 2026".into(), "tools.lnk".into()),
        ]));
        app.show_label = "Ctrl+Space".into();
        app.translate_label = "Alt+Q".into();
        app.store.usage.insert("wx.lnk".into(), 12);
        app.refresh();
        let mut launcher = Self { ctx, app };
        launcher.frame(vec![]);
        launcher
    }

    fn frame(&mut self, events: Vec<Event>) {
        let commands = self.frame_commands(events);
        assert!(
            !commands.iter().any(|c| matches!(
                c,
                egui::OutputCommand::CopyText(_) | egui::OutputCommand::CopyImage(_)
            )),
            "unexpected clipboard write: {commands:?}"
        );
    }

    fn frame_commands(&mut self, events: Vec<Event>) -> Vec<egui::OutputCommand> {
        self.raw_frame(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(WIDTH, 600.))),
                events,
                ..Default::default()
            },
            false,
        )
    }

    fn raw_frame(&mut self, mut raw: egui::RawInput, logic: bool) -> Vec<egui::OutputCommand> {
        eframe::App::raw_input_hook(&mut self.app, &self.ctx, &mut raw);
        let mut frame = eframe::Frame::_new_kittest();
        let output = self.ctx.run_ui(raw, |ui| {
            if logic {
                eframe::App::logic(&mut self.app, ui.ctx(), &mut frame);
            }
            eframe::App::ui(&mut self.app, ui, &mut frame);
        });
        let commands = output.platform_output.commands.clone();
        output.drop_without_applying_deltas();
        commands
    }

    fn focus_frame(&mut self, focused: bool, mut raw: egui::RawInput) {
        raw.screen_rect = Some(Rect::from_min_size(pos2(0., 0.), vec2(WIDTH, 620.)));
        raw.focused = focused;
        raw.viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .focused = Some(focused);
        self.raw_frame(raw, true);
    }

    fn at(&mut self, seconds: f64, events: Vec<Event>) {
        self.focus_frame(
            true,
            egui::RawInput {
                time: Some(seconds),
                events,
                ..Default::default()
            },
        );
    }

    fn wait_for_plugins(&mut self) {
        let start = Instant::now();
        while self.app.plugins.loading() {
            assert!(start.elapsed() < Duration::from_secs(5));
            self.app.poll_workers(&self.ctx);
            std::thread::yield_now();
        }
        self.frame(vec![]);
    }

    // Inject a delayed read without opening the user's clipboard. The test
    // launcher has no native window, so Open::new also rejects real reads.
    fn pending_clipboard(&mut self) -> mpsc::Sender<Option<selection_ui::Preview>> {
        let (tx, rx) = mpsc::channel();
        self.app.panel.clipboard = Some(rx);
        self.app.items.clear();
        tx
    }

    fn wait_for_preview(&mut self) {
        self.wait_for_preview_in(View::Selection);
    }

    fn wait_for_preview_in(&mut self, view: View) {
        let start = Instant::now();
        while self.app.panel.clipboard.is_some() {
            assert!(start.elapsed() < Duration::from_secs(3));
            self.frame(vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
        self.frame(vec![]);
        assert_eq!(self.app.view, view);
        assert!(self.app.plugin_task.is_none() && self.app.tr_rx.is_none());
    }

    fn wait_for_result(&mut self) -> Result<String, String> {
        let start = Instant::now();
        loop {
            assert!(start.elapsed() < Duration::from_secs(12));
            self.app.poll_workers(&self.ctx);
            self.frame(vec![]);
            if let Some(result) = &self.app.plugin_task.as_ref().unwrap().result {
                return result.clone();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn type_text(&mut self, text: &str) {
        self.frame(vec![Event::Text(text.into())]);
    }

    fn press(&mut self, key: Key) {
        self.frame(keystroke(key).into());
        self.frame(vec![]);
    }

    fn click(&mut self, x: f32, y: f32) {
        self.click_button(pos2(x, y), egui::PointerButton::Primary);
    }

    fn click_label(&mut self, label: &str) {
        let labels = rendered_text(self);
        let pos = labels
            .iter()
            .find(|(s, _)| s == label)
            .unwrap_or_else(|| panic!("missing {label} in {labels:?}"))
            .1;
        self.click(pos.x, pos.y);
    }

    fn click_button(&mut self, pos: egui::Pos2, button: egui::PointerButton) {
        self.frame(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.frame(vec![Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
        self.frame(vec![]);
    }

    fn drag_panel(&mut self, x: f32, y: f32, button: egui::PointerButton) -> usize {
        let pos = pos2(x, y);
        self.frame(vec![Event::PointerMoved(pos)]);
        let end = pos + vec2(36., 0.);
        let pointer = |pos, pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut starts = 0;
        for event in [
            pointer(pos, true),
            Event::PointerMoved(end),
            pointer(end, false),
        ] {
            let mut frame = eframe::Frame::_new_kittest();
            let output = self.ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(WIDTH, 600.))),
                    events: vec![event],
                    ..Default::default()
                },
                |ui| eframe::App::ui(&mut self.app, ui, &mut frame),
            );
            starts += output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .iter()
                .filter(|cmd| matches!(cmd, egui::ViewportCommand::StartDrag))
                .count();
            output.drop_without_applying_deltas();
        }
        starts
    }

    fn assert_input(&self, expected: &str) {
        assert!(self.app.visible);
        assert_eq!(self.app.query, expected);
        assert!(self.ctx.memory(|m| m.has_focus(input_id())));
        let state = egui::TextEdit::load_state(&self.ctx, input_id()).unwrap();
        let caret = state.cursor.char_range().unwrap();
        assert!(caret.is_empty());
        assert_eq!(
            caret.primary.index,
            egui::text::CharIndex(expected.chars().count())
        );
    }
}

fn keystroke(key: Key) -> [Event; 2] {
    [true, false].map(|pressed| Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    })
}

#[test]
fn drag_panel_from_search_icon_free_space_and_headers() {
    use egui::PointerButton::Primary;
    let mut ui = Launcher::new();
    assert_eq!(ui.drag_panel(31., 32., Primary), 1);
    assert_eq!(ui.drag_panel(310., 32., Primary), 1);
    ui.type_text("hello world");
    assert_eq!(ui.drag_panel(310., 32., Primary), 1);
    ui.assert_input("hello world");
    ui.app
        .show_selection(&ui.ctx, SelectionTarget::Panel, Some("example".into()));
    assert_eq!(ui.drag_panel(31., 32., Primary), 1);
    assert_eq!(ui.drag_panel(300., ui.app.last_height - 16., Primary), 1);
    ui.app.view = View::Translate;
    ui.app.tr_source = "hello".into();
    assert_eq!(ui.drag_panel(230., 27., Primary), 1);
    ui.app.open_settings(&ui.ctx);
    assert_eq!(ui.drag_panel(230., 27., Primary), 1);
    ui.app.settings.page = settings::Page::Plugins;
    assert_eq!(ui.drag_panel(230., 27., Primary), 1);
}

#[test]
fn drag_panel_leaves_text_selection_buttons_and_sliders_alone() {
    use egui::PointerButton::{Middle, Primary, Secondary};
    let mut ui = Launcher::new();
    assert_eq!(ui.drag_panel(31., 32., Secondary), 0);
    assert_eq!(ui.drag_panel(31., 32., Middle), 0);
    assert_eq!(ui.drag_panel(700., 32., Primary), 0);
    ui.type_text("select this text");
    assert_eq!(ui.drag_panel(64., 32., Primary), 0);
    let cursor = egui::TextEdit::load_state(&ui.ctx, input_id())
        .unwrap()
        .cursor
        .char_range()
        .unwrap();
    assert!(!cursor.is_empty());
    ui.app.open_settings(&ui.ctx);
    assert_eq!(ui.drag_panel(597., 27., Primary), 0);
    assert_eq!(ui.drag_panel(515., 233., Primary), 0);
    assert_ne!(ui.app.settings.shortcuts.hold_ms, 500);
}

#[test]
#[ignore = "briefly focuses native Windows test controls for UI Automation"]
fn live_middle_selection() {
    use crate::platform::wide;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::UI::{
        Controls::EM_SETSEL, Input::KeyboardAndMouse::SetFocus, WindowsAndMessaging::*,
    };
    let mut ui = Launcher::new();
    // Stay above the translation limit so the hotkey test cannot send text online.
    let copied = format!("  {}  ", "x".repeat(translate::MAX_CHARS + 1));
    let key = hotkeys::parse("Alt+Q").unwrap();
    ui.app.hotkeys.active.translate = Some(key);
    use SelectionTarget::{Panel, Translate};
    // Keep a single foreground window while swapping controls. Destroying it
    // between captures lets Windows reactivate the previous application.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            wide("STATIC").as_ptr(),
            null(),
            WS_POPUP | WS_VISIBLE,
            0,
            0,
            180,
            90,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        )
    };
    assert!(!hwnd.is_null());
    let owner = unsafe {
        CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            null(),
        )
    };
    ui.app.hwnd = owner as isize;
    for (class, style, selection_end, expected, target) in [
        ("STATIC", 0, 0, copied.as_str(), Panel),
        ("STATIC", 0, 0, copied.as_str(), Translate),
        (
            "LISTBOX",
            LBS_MULTIPLESEL as u32,
            0,
            "first.txt\nlast.txt",
            Panel,
        ),
        ("EDIT", 0, 5, "Hello", Panel),
        ("EDIT", 0, 0, "", Panel),
        ("EDIT", ES_PASSWORD as u32, 5, "", Panel),
    ] {
        ui.app.hide(&ui.ctx);
        let control = unsafe {
            let w = CreateWindowExW(
                0,
                wide(class).as_ptr(),
                wide("Hello world").as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                0,
                0,
                180,
                90,
                hwnd,
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(!w.is_null());
            window::force_foreground(hwnd);
            SetFocus(w);
            if class == "EDIT" {
                SendMessageW(w, EM_SETSEL, 0, selection_end);
            } else if class == "LISTBOX" {
                for name in ["first.txt", "skip.txt", "last.txt"] {
                    SendMessageW(w, LB_ADDSTRING, 0, wide(name).as_ptr() as isize);
                }
                SendMessageW(w, LB_SETSEL, 1, 0);
                SendMessageW(w, LB_SETSEL, 1, 2);
            }
            w
        };
        // Simulate a custom view with no UIA text provider. The view handles
        // Ctrl+C by delegating to a hidden edit control in the same process.
        let copy_source = unsafe {
            if class == "STATIC" {
                let edit = CreateWindowExW(
                    0,
                    wide("EDIT").as_ptr(),
                    wide(expected).as_ptr(),
                    WS_CHILD,
                    0,
                    0,
                    0,
                    0,
                    hwnd,
                    null_mut(),
                    null_mut(),
                    null(),
                );
                assert!(!edit.is_null());
                SendMessageW(edit, EM_SETSEL, 0, -1);
                Some(edit)
            } else {
                None
            }
        };
        // Trigger only once the fixture has continuous foreground focus.
        let start = Instant::now();
        let mut focused_since = start;
        let mut last_activation = start;
        let mut sent = false;
        while !ui.app.visible && start.elapsed() < Duration::from_secs(8) {
            unsafe {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if let Some(edit) = copy_source
                        && msg.hwnd == control
                        && msg.message == WM_CHAR
                        && msg.wParam == 3
                    {
                        SendMessageW(edit, WM_COPY, 0, 0);
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if GetForegroundWindow() != hwnd {
                    // The real launcher discards a capture when the foreground
                    // changes. Re-arm only after the fixture regains focus.
                    sent = false;
                    focused_since = Instant::now();
                    if last_activation.elapsed() >= Duration::from_millis(500) {
                        window::force_foreground(hwnd);
                        last_activation = Instant::now();
                    }
                } else if !sent && focused_since.elapsed() >= Duration::from_millis(500) {
                    SetFocus(control);
                    let signal = match target {
                        Panel => Signal::Middle(hwnd as isize),
                        Translate => Signal::Hotkey(key.id(), hwnd as isize),
                    };
                    ui.app.sender.send(signal).unwrap();
                    sent = true;
                }
            }
            ui.app.handle_signals(&ui.ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        unsafe {
            DestroyWindow(control);
            if let Some(edit) = copy_source {
                DestroyWindow(edit);
            }
        }
        assert!(sent, "test control never gained foreground focus");
        ui.frame(vec![]);
        assert!(
            ui.app.visible,
            "window failed to open for {class} style {style}, hotkey = {}",
            target == Translate
        );
        if target == Translate {
            assert_eq!(ui.app.view, View::Translate);
            assert_eq!(ui.app.tr_source, expected);
            continue;
        }
        assert_eq!(ui.app.view, View::Selection);
        assert_eq!(ui.app.panel.text, expected);
        assert!(ui.app.query.is_empty());
        assert_eq!(ui.app.panel.editing, expected.is_empty());
        assert!(ui.app.tr_rx.is_none());
    }
    unsafe {
        DestroyWindow(hwnd);
        DestroyWindow(owner);
    }
}

#[test]
fn recovered_text_needs_confirmation_for_both_shortcuts() {
    for target in [SelectionTarget::Panel, SelectionTarget::Translate] {
        let mut ui = Launcher::new();
        let text = " /upper 待核对  ";
        ui.app.show_capture(
            &ui.ctx,
            target,
            Some(selection::Selection::Preview(text.into())),
        );
        ui.frame(vec![]);
        assert_eq!(ui.app.view, View::Selection);
        assert_eq!(ui.app.panel.text, text);
        assert!(ui.app.tr_rx.is_none());
        assert!(ui.app.plugin_task.is_none());
        assert!(ui.app.notice.as_ref().unwrap().0.contains("核对"));
    }
}

#[test]
fn whole_item_capture_opens_for_review_and_keeps_only_highlighted_text() {
    for target in [SelectionTarget::Panel, SelectionTarget::Translate] {
        let mut ui = Launcher::new();
        let text = "作者\n正文🙂 text\n09:00";
        ui.app.show_capture(
            &ui.ctx,
            target,
            Some(selection::Selection::Item(text.into())),
        );
        ui.frame(vec![]);
        assert_eq!(ui.app.view, View::Selection);
        assert!(ui.app.panel.editing);
        assert_eq!(ui.app.panel.text, text);
        assert!(ui.app.notice.as_ref().unwrap().0.contains("整项"));
        let id = egui::Id::unique("selection_source");
        let mut state = egui::TextEdit::load_state(&ui.ctx, id).unwrap();
        state
            .cursor
            .set_char_range(Some(CCursorRange::two(CCursor::new(6), CCursor::new(3))));
        egui::TextEdit::store_state(&ui.ctx, id, state);
        let button = rendered_text(&mut ui)
            .into_iter()
            .find(|(s, _)| s == "仅保留选中")
            .unwrap()
            .1;
        ui.click(button.x, button.y);
        assert_eq!(ui.app.panel.text, "正文🙂");
        assert!(!ui.app.panel.editing);
        ui.assert_input("");
        assert_eq!(ui.app.items[0].action, Action::Translate("正文🙂".into()));
        assert!(ui.app.tr_rx.is_none());
        assert!(ui.app.plugin_task.is_none());
    }
}

#[test]
fn middle_hold_opens_a_fresh_panel_even_when_the_source_exposes_no_text() {
    let mut ui = Launcher::new();
    ui.type_text("stale");
    ui.app.hide_on_blur(&ui.ctx);
    ui.app.show_selection(&ui.ctx, SelectionTarget::Panel, None);
    ui.frame(vec![]);
    assert!(ui.app.panel.editing);
    assert!(ui.app.panel.text.is_empty());
    ui.frame(vec![Event::Paste("quit".into())]);
    assert_eq!(ui.app.panel.text, "quit");
    ui.press(Key::Enter);
    ui.assert_input("");
    assert!(
        ui.app
            .items
            .iter()
            .any(|item| item.action == Action::Translate("quit".into()))
    );
    assert!(ui.app.items.iter().all(|item| item.action != Action::Quit));
    assert!(ui.app.tr_rx.is_none());
    ui.app
        .show_selection(&ui.ctx, SelectionTarget::Translate, None);
    ui.frame(vec![]);
    ui.assert_input("fy ");
}

#[test]
fn middle_hold_does_not_auto_translate_or_execute_the_selection() {
    let mut ui = Launcher::new();
    let text = "x".repeat(translate::MAX_CHARS + 1);
    ui.app
        .show_selection(&ui.ctx, SelectionTarget::Panel, Some(text.clone()));
    assert!(ui.app.tr_rx.is_none());
    assert!(ui.app.plugin_task.is_none());
    assert_eq!(ui.app.panel.text, text);
    assert!(ui.app.query.is_empty());
    ui.app
        .show_selection(&ui.ctx, SelectionTarget::Translate, Some(text));
    assert_eq!(ui.app.view, View::Translate);
    assert!(ui.app.tr_rx.is_some());
}

#[test]
fn middle_hold_offers_only_explicit_actions_and_keeps_the_selection_as_data() {
    let dir = tempfile::tempdir().unwrap();
    plugins::install_example(dir.path()).unwrap();
    let mut ui = Launcher::new();
    ui.app.plugins.catalog = plugins::Catalog::load(dir.path());
    let text = "/lower  Hello\n世界";
    ui.app
        .show_selection(&ui.ctx, SelectionTarget::Panel, Some(text.into()));
    ui.frame(vec![]);
    ui.assert_input("");
    assert_eq!(ui.app.panel.text, text);
    assert_eq!(ui.app.items.len(), 2);
    assert_eq!(ui.app.items[0].action, Action::Translate(text.into()));
    assert_eq!(ui.app.items[1].action, Action::Find);
    ui.app.store.enabled_plugins = ui
        .app
        .plugins
        .catalog
        .toggle("text-tools", &Default::default())
        .unwrap();
    ui.app.refresh();
    assert_eq!(ui.app.items.len(), 5);
    ui.press(Key::ArrowDown);
    ui.press(Key::ArrowDown);
    assert_eq!(
        ui.app.items[ui.app.selected].action,
        Action::RunPlugin {
            id: "text-tools".into(),
            keyword: "upper".into(),
            input: text.into(),
        }
    );
    assert!(ui.app.plugin_task.is_none());
    assert!(ui.app.tr_rx.is_none());
    ui.type_text("文本工具");
    assert_eq!(ui.app.items.len(), 3);
    ui.press(Key::Escape);
    ui.type_text("/UPP");
    assert_eq!(ui.app.items.len(), 1);
    assert!(
        matches!(&ui.app.items[0].action, Action::RunPlugin { keyword, input, .. } if keyword == "upper" && input == text)
    );
    ui.press(Key::Escape);
    assert_eq!(ui.app.panel.text, text);
    ui.press(Key::Escape);
    ui.assert_input("");
    assert!(ui.app.panel.text.is_empty());
    ui.app
        .show_selection(&ui.ctx, SelectionTarget::Panel, Some("quit".into()));
    ui.frame(vec![]);
    assert!(ui.app.items.iter().all(|i| i.action != Action::Quit));
    ui.type_text("gg !");
    ui.press(Key::Enter);
    assert_eq!(ui.app.view, View::Selection);
    assert!(ui.app.items.is_empty());
    assert!(
        rendered_text(&mut ui)
            .iter()
            .any(|(s, _)| s.contains("没有匹配的操作"))
    );
    ui.press(Key::Escape);
    ui.type_text("翻译");
    assert_eq!(ui.app.items.len(), 1);
    assert_eq!(ui.app.items[0].action, Action::Translate("quit".into()));
}

#[test]
fn selection_find_uses_source_and_restores_filtered_panel() {
    let mut ui = Launcher::new();
    let source = "Rust  Programming\n报告";
    ui.app
        .show_selection(&ui.ctx, SelectionTarget::Panel, Some(source.into()));
    ui.frame(vec![]);
    ui.type_text("find");
    assert_eq!(ui.app.items.len(), 1);
    assert_eq!(ui.app.items[0].action, Action::Find);
    assert!(matches!(ui.app.files, Files::Idle));
    ui.press(Key::Enter);
    assert_eq!(ui.app.view, View::Files);
    ui.assert_input("Rust  Programming 报告");
    assert!(matches!(&ui.app.files, Files::Waiting {text,..} if text == "Rust  Programming 报告"));
    ui.press(Key::Escape);
    assert_eq!(ui.app.view, View::Selection);
    ui.assert_input("find");
    assert_eq!(ui.app.panel.text, source);
    assert!(matches!(ui.app.files, Files::Idle));
    ui.app.hide(&ui.ctx);
    assert!(ui.app.panel.text.is_empty());
}

#[test]
fn selection_preview_edits_and_clears_independently_of_filter() {
    let mut ui = Launcher::new();
    ui.app
        .show_selection(&ui.ctx, SelectionTarget::Panel, Some("Hello".into()));
    ui.frame(vec![]);
    ui.type_text("fy");
    ui.click_label("编辑");
    ui.frame(vec![Event::Paste("\n世界".into())]);
    ui.click_label("完成");
    ui.assert_input("fy");
    assert_eq!(
        ui.app.items[0].action,
        Action::Translate("Hello\n世界".into())
    );
    ui.click_label("清空");
    assert!(ui.app.panel.text.is_empty());
    assert!(ui.app.items.is_empty());
    ui.frame(vec![Event::Paste("new text".into())]);
    ui.press(Key::Enter);
    ui.assert_input("fy");
    assert_eq!(ui.app.items[0].action, Action::Translate("new text".into()));
    assert!(ui.app.tr_rx.is_none());
}

#[test]
fn selection_filter_click_and_alt_two_use_the_edited_text() {
    let mut ui = Launcher::new();
    ui.app.show_selection(&ui.ctx, SelectionTarget::Panel, None);
    ui.frame(vec![]);
    ui.type_text("gg example");
    ui.click(200., 32.);
    ui.assert_input("");
    assert!(!ui.app.panel.editing);
    let events = keystroke(Key::Num2).map(|mut e| {
        if let Event::Key { modifiers, .. } = &mut e {
            *modifiers = egui::Modifiers::ALT;
        }
        e
    });
    ui.frame(events.into());
    ui.frame(vec![]);
    assert_eq!(ui.app.view, View::Files);
    ui.assert_input("gg example");
}

#[test]
fn selection_editor_keeps_newlines_and_last_character_before_enter() {
    let mut ui = Launcher::new();
    ui.app.show_selection(&ui.ctx, SelectionTarget::Panel, None);
    ui.frame(vec![]);
    ui.type_text("first");
    ui.frame(
        keystroke(Key::Enter)
            .map(|mut e| {
                if let Event::Key { modifiers, .. } = &mut e {
                    *modifiers = egui::Modifiers::SHIFT;
                }
                e
            })
            .into(),
    );
    assert_eq!(ui.app.panel.text, "first\n");
    let mut events = vec![Event::Text("second".into())];
    events.extend(keystroke(Key::Enter));
    ui.frame(events);
    ui.frame(vec![]);
    assert_eq!(ui.app.panel.text, "first\nsecond");
    ui.assert_input("");
    assert!(ui.app.tr_rx.is_none());
}

#[test]
fn selection_translation_uses_untruncated_text_and_returns_to_actions() {
    let mut ui = Launcher::new();
    // Over the translation limit, so no network call can be made.
    let text = "a".repeat(translate::MAX_CHARS + 1);
    ui.app
        .show_selection(&ui.ctx, SelectionTarget::Panel, Some(text.clone()));
    ui.frame(vec![]);
    assert!(rendered_text(&mut ui).iter().any(|(s, _)| s == "展开编辑"));
    ui.press(Key::Enter);
    assert_eq!(ui.app.view, View::Translate);
    assert_eq!(ui.app.tr_source, text);
    ui.press(Key::Backspace);
    assert_eq!(ui.app.view, View::Selection);
    ui.assert_input("");
    ui.type_text("find");
    ui.app.translate_own(&ui.ctx);
    assert_eq!(ui.app.tr_source, text);
    ui.press(Key::Backspace);
    ui.assert_input("find");
    assert_eq!(ui.app.panel.text, text);
}

#[test]
fn middle_button_is_independent_of_the_translation_shortcut() {
    let mut ui = Launcher::new();
    ui.app.update_labels();
    assert_eq!(ui.app.translate_label, "未启用");
    ui.app.hotkeys.active.translate = Some(hotkeys::parse("Alt+Q").unwrap());
    ui.app.update_labels();
    assert_eq!(ui.app.translate_label, "Alt+Q");
}

#[test]
#[ignore = "runs the bundled text plugin with a temporary profile"]
fn live_middle_plugin() {
    let dir = tempfile::tempdir().unwrap();
    plugins::install_example(dir.path()).unwrap();
    let mut ui = Launcher::new();
    ui.app.plugins.catalog = plugins::Catalog::load(dir.path());
    ui.app.store.enabled_plugins = ui
        .app
        .plugins
        .catalog
        .toggle("text-tools", &Default::default())
        .unwrap();
    let text = "/lower  Hello\n世界";
    ui.app
        .show_selection(&ui.ctx, SelectionTarget::Panel, Some(text.into()));
    ui.frame(vec![]);
    ui.type_text("大写");
    assert_eq!(ui.app.items.len(), 1);
    ui.press(Key::Enter);
    assert_eq!(ui.wait_for_result(), Ok(text.to_uppercase()));
    ui.press(Key::Escape);
    ui.assert_input("大写");
    assert_eq!(ui.app.panel.text, text);
    assert_eq!(ui.app.items.len(), 1);
}

#[test]
fn plugin_manager_is_explicit_and_escape_returns_to_the_single_bar() {
    let mut ui = Launcher::new();
    for query in ["plugins", "插件"] {
        ui.type_text(query);
        assert_eq!(ui.app.items.len(), 1, "{query}");
        assert_eq!(ui.app.items[0].title, "插件管理");
        ui.press(Key::Enter);
        assert_eq!(ui.app.view, View::Settings);
        assert!(ui.app.last_height > 150.);
        ui.press(Key::Escape);
        ui.assert_input("");
        assert_eq!(ui.app.last_height, INPUT_H);
    }
}

#[test]
fn plugin_page_preserves_the_settings_draft_and_is_not_a_home_tile() {
    let mut ui = Launcher::new();
    ui.click(700., 32.);
    ui.click(716., 233.);
    assert!(!ui.app.settings.shortcuts.middle_panel);
    ui.click(597., 27.);
    assert_eq!(ui.app.settings.page, settings::Page::Plugins);
    // Opening Explorer loses focus, which normally resets the settings draft.
    ui.click(571., 27.);
    assert!(matches!(&ui.app.settings.plugin_message, Some(Err(msg)) if msg.contains("保存")));
    ui.press(Key::Escape);
    assert_eq!(ui.app.settings.page, settings::Page::General);
    assert!(!ui.app.settings.shortcuts.middle_panel);
    ui.press(Key::Escape);
    ui.assert_input("");
    assert!(ui.app.store.shortcuts.middle_panel);
}

#[test]
fn manage_plugins_save_reload_and_disable_in_isolated_profile() {
    // Exercise the real settings buttons and JSON file without touching the user profile.
    use std::{env, fs};
    const PROFILE: &str = "RTOOLS_ISOLATED_PLUGIN_TEST";
    let Some(profile) = env::var_os(PROFILE) else {
        let tmp = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "interaction_tests::manage_plugins_save_reload_and_disable_in_isolated_profile",
            ])
            .env(PROFILE, tmp.path())
            .env("APPDATA", tmp.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(tmp.path().join("rtools/state.json").is_file());
        return;
    };
    assert_eq!(env::var_os("APPDATA"), Some(profile));
    let base = store::directory().unwrap();
    let root = base.join("plugins");
    let mut ui = Launcher::new();
    ui.app.plugins.root = Some(root.clone());
    ui.app.plugins.reload(&ui.ctx);
    ui.wait_for_plugins();
    ui.type_text("settings");
    ui.press(Key::Enter);
    ui.click(716., 233.); // unsaved change to the middle button
    ui.click(597., 27.);
    ui.click(470., 27.); // install example
    ui.wait_for_plugins();
    assert!(root.join("text-tools/main.ps1").is_file());
    assert_eq!(ui.app.plugins.catalog.plugins.len(), 1);
    assert!(ui.app.store.enabled_plugins.is_empty());
    // A failed write must not activate code in memory.
    fs::create_dir(base.join("state.json.tmp")).unwrap();
    ui.click(700., 165.);
    assert!(matches!(ui.app.settings.plugin_message, Some(Err(_))));
    assert!(ui.app.store.enabled_plugins.is_empty());
    fs::remove_dir(base.join("state.json.tmp")).unwrap();
    ui.click(700., 165.);
    assert!(ui.app.store.enabled_plugins.contains_key("text-tools"));
    assert!(store::Store::load().shortcuts.middle_panel);
    ui.press(Key::Escape);
    ui.click(684., ui.app.last_height - 30.); // save other settings after enabling
    let saved = store::Store::load();
    assert!(!saved.shortcuts.middle_panel);
    assert_eq!(saved.usage["wx.lnk"], 12);
    assert!(saved.enabled_plugins.contains_key("text-tools"));
    let mut ui = Launcher::new();
    ui.app.store = saved;
    ui.app.plugins.root = Some(root.clone());
    ui.app.plugins.reload(&ui.ctx);
    ui.wait_for_plugins();
    ui.type_text("/upper hello");
    assert!(matches!(&ui.app.items[0].action, Action::RunPlugin { .. }));
    ui.press(Key::Escape);
    ui.type_text("plugins");
    ui.press(Key::Enter);
    let manifest = root.join("text-tools/plugin.json");
    fs::write(
        &manifest,
        fs::read_to_string(&manifest)
            .unwrap()
            .replace("upper", "newname"),
    )
    .unwrap();
    ui.click(694., 27.); // reload
    ui.wait_for_plugins();
    assert_eq!(
        ui.app
            .plugins
            .catalog
            .commands(&ui.app.store.enabled_plugins)
            .count(),
        0
    );
    ui.click(700., 165.); // approve the changed plugin
    ui.press(Key::Escape);
    ui.type_text("/newname hi");
    assert!(matches!(&ui.app.items[0].action, Action::RunPlugin { .. }));
    ui.press(Key::Escape);
    ui.type_text("插件");
    ui.press(Key::Enter);
    ui.click(700., 165.);
    ui.press(Key::Escape);
    ui.type_text("/newname hi");
    assert!(ui.app.items.is_empty());
    assert!(store::Store::load().enabled_plugins.is_empty());
    assert!(manifest.is_file());
}

#[test]
fn slash_commands_only_complete_before_an_exact_match_and_never_run_while_typing() {
    let dir = tempfile::tempdir().unwrap();
    plugins::install_example(dir.path()).unwrap();
    let mut ui = Launcher::new();
    ui.app.plugins.catalog = plugins::Catalog::load(dir.path());
    ui.type_text("/upper hello");
    assert!(ui.app.items.is_empty());
    ui.app.store.enabled_plugins = ui
        .app
        .plugins
        .catalog
        .toggle("text-tools", &Default::default())
        .unwrap();
    ui.press(Key::Escape);
    ui.type_text("upper hello");
    assert!(ui.app.items.is_empty());
    ui.press(Key::Escape);
    ui.type_text("/");
    assert_eq!(ui.app.items.len(), 3);
    assert!(ui.app.items.iter().all(|i| i.kind == Kind::Plugin));
    ui.type_text("UP");
    assert_eq!(ui.app.items.len(), 1);
    ui.press(Key::Enter);
    ui.assert_input("/upper ");
    ui.type_text("你好  abc; & %  ");
    assert_eq!(
        ui.app.items[0].action,
        Action::RunPlugin {
            id: "text-tools".into(),
            keyword: "upper".into(),
            input: "你好  abc; & %  ".into()
        }
    );
    assert!(ui.app.plugin_task.is_none());
    ui.press(Key::Escape);
    ui.type_text("/up something");
    assert!(ui.app.items.is_empty());
    ui.press(Key::Escape);
    ui.type_text("find");
    ui.press(Key::Enter);
    ui.type_text("/upper hello");
    assert!(ui.app.items.is_empty());
    assert!(matches!(&ui.app.files, Files::Waiting { text, .. } if text == "/upper hello"));
}

#[test]
fn empty_text_command_previews_for_the_exact_plugin_without_executing() {
    let dir = tempfile::tempdir().unwrap();
    plugins::install_example(dir.path()).unwrap();
    let path = dir.path().join("text-tools/plugin.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    manifest["commands"].as_array_mut().unwrap().insert(
        0,
        serde_json::json!({"keyword":"upper2","title":"另一个命令"}),
    );
    std::fs::write(path, manifest.to_string()).unwrap();
    let mut ui = Launcher::new();
    ui.app.plugins.catalog = plugins::Catalog::load(dir.path());
    ui.app.store.enabled_plugins = ui
        .app
        .plugins
        .catalog
        .toggle("text-tools", &Default::default())
        .unwrap();
    ui.type_text("/UP");
    ui.press(Key::ArrowDown); // /upper2 precedes /upper in this fixture
    ui.frame(vec![keystroke(Key::Enter)[0].clone()]);
    ui.frame(keystroke(Key::Enter).into());
    ui.assert_input("/upper ");
    assert_eq!(ui.app.view, View::Apps);
    assert!(ui.app.panel.clipboard.is_none());
    assert!(
        rendered_text(&mut ui)
            .iter()
            .any(|(s, _)| s.contains("预览剪贴板"))
    );
    ui.press(Key::Enter);
    assert_eq!(ui.app.view, View::Selection);
    assert_eq!(ui.app.query, "/upper");
    assert!(ui.app.panel.editing);
    assert!(ui.app.plugin_task.is_none());
    assert!(ui.app.tr_rx.is_none());
    assert!(ui.app.panel.text.is_empty());
    assert!(ui.app.items.is_empty());
    ui.frame(vec![Event::Paste("  /lower 中\nquit  ".into())]);
    ui.press(Key::Enter);
    assert_eq!(ui.app.items.len(), 1);
    assert!(
        matches!(&ui.app.items[0].action, Action::RunPlugin { keyword, input, .. }
        if keyword == "upper" && input == "  /lower 中\nquit  ")
    );
    assert!(ui.app.plugin_task.is_none());
    ui.press(Key::Escape);
    ui.press(Key::Escape);
    ui.type_text("/upper2");
    assert!(matches!(&ui.app.items[0].action, Action::RunPlugin { input, .. } if input.is_empty()));
    ui.press(Key::Escape);
    ui.type_text("/UPPER   ");
    assert!(matches!(&ui.app.items[0].action, Action::RunPlugin { input, .. } if input == "  "));
}

#[test]
fn replacing_the_source_keeps_the_chosen_panel_action() {
    let mut ui = Launcher::new();
    ui.app
        .show_selection(&ui.ctx, SelectionTarget::Panel, Some("original".into()));
    ui.frame(vec![]);
    ui.press(Key::ArrowDown);
    assert_eq!(ui.app.items[ui.app.selected].action, Action::Find);
    ui.click_label("用剪贴板");
    ui.wait_for_preview();
    assert_eq!(ui.app.panel.text, "original");
    assert_eq!(ui.app.items[ui.app.selected].action, Action::Find);
    let pending = ui.pending_clipboard();
    ui.app.hide_on_blur(&ui.ctx);
    assert!(pending.send(Some("stale".into())).is_err());
    ui.app.show(&ui.ctx);
    ui.frame(vec![]);
    assert_eq!(ui.app.items[ui.app.selected].action, Action::Find);
    ui.pending_clipboard()
        .send(Some("replacement".into()))
        .unwrap();
    ui.app.refresh(); // An index update while the actions are hidden.
    ui.wait_for_preview();
    assert_eq!(ui.app.items[ui.app.selected].action, Action::Find);
    ui.click_label("编辑");
    ui.type_text("!");
    ui.press(Key::Enter);
    assert_eq!(ui.app.items[ui.app.selected].action, Action::Find);
    assert_eq!(ui.app.panel.text, "replacement!");
    ui.click_label("清空");
    assert!(ui.app.items.is_empty());
    ui.type_text("rewritten");
    ui.press(Key::Enter);
    assert_eq!(ui.app.items[ui.app.selected].action, Action::Find);
    ui.press(Key::Enter);
    assert_eq!(ui.app.view, View::Files);
    ui.assert_input("rewritten");
}

#[test]
fn clipboard_preview_preserves_the_filter_and_discards_stale_reads() {
    let mut ui = Launcher::new();
    ui.app
        .show_selection(&ui.ctx, SelectionTarget::Panel, Some("original".into()));
    ui.frame(vec![]);
    ui.type_text("find");
    ui.click_label("用剪贴板");
    ui.wait_for_preview();
    assert!(ui.app.notice.as_ref().unwrap().0.contains("未读到"));
    assert_eq!(ui.app.panel.text, "original");
    let text = "  /lower 中🙂\r\nquit  ";
    ui.pending_clipboard().send(Some(text.into())).unwrap();
    ui.press(Key::Enter); // a key delivered before the preview cannot execute it
    ui.assert_input("find");
    assert_eq!(ui.app.panel.text, text);
    assert_eq!(ui.app.items[0].action, Action::Find);
    assert!(rendered_text(&mut ui).iter().any(|(s, _)| s == "剪贴板"));
    assert!(ui.app.plugin_task.is_none() && ui.app.tr_rx.is_none());
    let late = ui.pending_clipboard();
    ui.type_text("x");
    assert!(late.send(Some("stale".into())).is_err());
    let hidden = ui.pending_clipboard();
    ui.app.hide_on_blur(&ui.ctx);
    assert!(hidden.send(Some("stale".into())).is_err());
    ui.app.show(&ui.ctx);
    assert_eq!(ui.app.panel.text, text);
}

#[test]
#[ignore = "runs the approved example with a simulated clipboard reply"]
fn live_plugin_clipboard_preview() {
    let dir = tempfile::tempdir().unwrap();
    plugins::install_example(dir.path()).unwrap();
    let mut ui = Launcher::new();
    ui.app.plugins.catalog = plugins::Catalog::load(dir.path());
    ui.app.store.enabled_plugins = ui
        .app
        .plugins
        .catalog
        .toggle("text-tools", &Default::default())
        .unwrap();
    ui.type_text("/upper");
    assert!(ui.app.panel.clipboard.is_none());
    ui.frame(vec![keystroke(Key::Enter)[0].clone()]);
    let text = "  /lower 中🙂\r\nquit  ";
    ui.pending_clipboard().send(Some(text.into())).unwrap();
    ui.frame(vec![]);
    ui.frame(vec![]);
    ui.assert_input("/upper");
    assert_eq!(ui.app.panel.text, text);
    ui.frame(keystroke(Key::Enter).into());
    assert!(ui.app.plugin_task.is_none() && ui.app.tr_rx.is_none());
    ui.press(Key::Enter);
    assert_eq!(ui.wait_for_result(), Ok(text.to_uppercase()));
    ui.press(Key::Escape);
    ui.assert_input("/upper");
    assert_eq!(ui.app.panel.text, text);
}

#[test]
fn slash_shows_no_stale_action_while_a_reload_is_in_progress() {
    let dir = tempfile::tempdir().unwrap();
    plugins::install_example(dir.path()).unwrap();
    let mut ui = Launcher::new();
    ui.app.plugins.root = Some(dir.path().to_owned());
    ui.app.plugins.reload(&ui.ctx);
    ui.type_text("/");
    assert!(ui.app.items.is_empty());
    ui.wait_for_plugins();
    assert_eq!(ui.app.items[0].action, Action::Plugins);
    ui.press(Key::Enter);
    assert_eq!(ui.app.settings.page, settings::Page::PluginsOnly);
}

#[test]
#[ignore = "runs the approved bundled PowerShell script with a temporary profile"]
fn live_plugin_search_result_and_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    plugins::install_example(dir.path()).unwrap();
    let mut ui = Launcher::new();
    ui.app.plugins.catalog = plugins::Catalog::load(dir.path());
    ui.app.store.enabled_plugins = ui
        .app
        .plugins
        .catalog
        .toggle("text-tools", &Default::default())
        .unwrap();
    ui.type_text("/lower QUIT");
    ui.press(Key::Enter);
    assert_eq!(ui.wait_for_result(), Ok("quit".into()));
    let ctrl_enter = keystroke(Key::Enter).map(|mut event| {
        if let Event::Key { modifiers, .. } = &mut event {
            modifiers.ctrl = true;
            modifiers.command = true;
        }
        event
    });
    let commands = ui.frame_commands(ctrl_enter.to_vec());
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, egui::OutputCommand::CopyText(t) if t == "quit")),
        "{commands:?}"
    );
    assert_eq!(ui.app.query, "/lower QUIT");
    ui.press(Key::Enter);
    ui.assert_input("quit");
    ui.app.refresh();
    assert!(
        ui.app.items.is_empty(),
        "returned text must not become an action"
    );
    ui.press(Key::Enter);
    ui.assert_input("quit");
    ui.press(Key::Escape);
    ui.type_text("/upper hello");
    ui.press(Key::Enter);
    assert!(ui.app.plugin_task.is_some());
    ui.press(Key::Escape);
    ui.assert_input("/upper hello");
    assert!(ui.app.plugin_task.is_none());
    ui.press(Key::Enter);
    ui.type_text(" again");
    assert!(ui.app.plugin_task.is_none());
    ui.press(Key::Enter);
    ui.app.hide(&ui.ctx);
    assert!(ui.app.plugin_task.is_none());
    assert!(!ui.app.visible);
}

#[test]
fn settings_show_the_installed_version_and_manual_update_button() {
    let mut ui = Launcher::new();
    assert!(matches!(ui.app.update, update::Check::Idle));
    ui.app.open_settings(&ui.ctx);
    let labels = rendered_text(&mut ui);
    assert!(matches!(ui.app.update, update::Check::Idle));
    assert!(labels.iter().any(|(s, _)| s == "检查更新"));
    assert!(
        labels
            .iter()
            .any(|(s, _)| s.contains(env!("CARGO_PKG_VERSION")))
    );
    assert!(!ui.app.settings.modified(&ui.app.store));
    ui.press(Key::Escape);
    ui.assert_input("");
}

#[test]
fn update_results_preserve_settings_and_only_open_github_on_click() {
    use update::Check;
    let mut ui = Launcher::new();
    ui.app.open_settings(&ui.ctx);
    ui.app.settings.shortcuts.hold_ms = 950;
    let (tx, rx) = mpsc::channel();
    ui.app.update = Check::Checking(rx);
    ui.app.hide_on_blur(&ui.ctx);
    ui.app
        .sender
        .send(Signal::Tray(tray::Command::CheckUpdate))
        .unwrap();
    ui.focus_frame(true, Default::default());
    assert_eq!(ui.app.view, View::Settings);
    assert!(rendered_text(&mut ui).iter().any(|(s, _)| s == "检查中…"));
    // The second request must not have replaced our pending worker.
    tx.send(Ok(semver::Version::new(99, 0, 0))).unwrap();
    ui.app.poll_workers(&ui.ctx);
    assert!(ui.frame_commands(vec![]).is_empty());
    let labels = rendered_text(&mut ui);
    assert!(labels.iter().any(|(s, _)| s == "发现新版 v99.0.0"));
    let pos = labels.iter().find(|(s, _)| s == "前往下载").unwrap().1;
    ui.frame(vec![Event::PointerMoved(pos)]);
    let click = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    assert!(ui.frame_commands(vec![click(true)]).is_empty());
    let commands = ui.frame_commands(vec![click(false)]);
    assert!(matches!(&commands[..], [egui::OutputCommand::OpenUrl(url)]
        if url.url == "https://github.com/fc235/Rtools/releases/latest"));
    assert_eq!(ui.app.settings.shortcuts.hold_ms, 950);
    assert_eq!(ui.app.store.shortcuts.hold_ms, 500);

    let (tx, rx) = mpsc::channel();
    ui.app.update = Check::Checking(rx);
    drop(tx);
    ui.app.poll_workers(&ui.ctx);
    let labels = rendered_text(&mut ui);
    assert!(labels.iter().any(|(s, _)| s == "查看发布页"));
    assert!(labels.iter().any(|(s, _)| s == "检查更新"));
    assert!(matches!(ui.app.update, Check::Failed(_)));
    ui.app.update = Check::Current;
    let labels = rendered_text(&mut ui);
    assert!(labels.iter().any(|(s, _)| s == "已是最新版本"));
    assert!(!labels.iter().any(|(s, _)| s == "前往下载"));
    ui.press(Key::Escape);
    ui.assert_input("");
}

#[test]
#[ignore = "queries the public rtools GitHub release API"]
fn live_update_check() {
    use update::Check;
    let mut ui = Launcher::new();
    ui.type_text("检查更新");
    assert!(matches!(ui.app.update, Check::Idle));
    ui.press(Key::Enter);
    let verify = |ui: &mut Launcher| {
        assert_eq!(ui.app.view, View::Settings);
        assert!(matches!(ui.app.update, Check::Checking(_)));
        let start = Instant::now();
        while matches!(ui.app.update, Check::Checking(_)) {
            assert!(start.elapsed() < Duration::from_secs(15));
            ui.app.poll_workers(&ui.ctx);
            std::thread::sleep(Duration::from_millis(20));
        }
        let labels = rendered_text(ui);
        let status = match &ui.app.update {
            Check::Current => "已是最新版本".to_string(),
            Check::Ahead(v) => format!("高于最新正式版 v{v}"),
            Check::Available(v) => format!("发现新版 v{v}"),
            Check::Failed(error) => panic!("{error}"),
            _ => unreachable!(),
        };
        println!("rtools v{} · {status}", env!("CARGO_PKG_VERSION"));
        assert!(labels.iter().any(|(s, _)| s == &status));
        assert!(!ui.app.settings.modified(&ui.app.store));
    };
    verify(&mut ui);
    ui.app.update = Check::Failed("检查超时，请重试");
    ui.click_label("检查更新");
    verify(&mut ui);
    ui.app.hide(&ui.ctx);
    ui.app
        .sender
        .send(Signal::Tray(tray::Command::CheckUpdate))
        .unwrap();
    ui.app.handle_signals(&ui.ctx);
    assert!(ui.app.visible);
    verify(&mut ui);
}

#[test]
fn settings_open_only_on_demand_and_escape_restores_the_search_bar() {
    let mut ui = Launcher::new();
    ui.type_text("设置");
    ui.press(Key::Enter);
    assert!(ui.app.last_height > 300.0);
    ui.press(Key::Escape);
    ui.assert_input("");
    assert_eq!(ui.app.last_height, INPUT_H);
    let mut keys = keystroke(Key::Comma);
    for event in &mut keys {
        if let Event::Key { modifiers, .. } = event {
            *modifiers = egui::Modifiers::CTRL;
        }
    }
    ui.frame(keys.into());
    ui.frame(vec![]);
    assert!(ui.app.last_height > 300.0);
    ui.press(Key::Escape);
    ui.assert_input("");
}

#[test]
fn recording_only_updates_the_draft_and_escape_cancels_one_level_at_a_time() {
    let mut ui = Launcher::new();
    ui.type_text("settings");
    ui.press(Key::Enter);
    assert_eq!(ui.app.view, View::Settings);
    ui.app.settings.recording = Some(settings::Slot::Show);
    ui.press(Key::A);
    assert!(ui.app.settings.error.is_some());
    assert!(ui.app.settings.shortcuts.show.is_none());
    ui.press(Key::Escape);
    assert!(ui.app.settings.recording.is_none());
    assert_eq!(ui.app.view, View::Settings);
    ui.app.settings.recording = Some(settings::Slot::Translate);
    // egui on Windows emits individual modifier key-down events before U,
    // sometimes in separate frames. They must not finish the recording.
    for (key, modifiers) in [
        (Key::ControlLeft, egui::Modifiers::CTRL),
        (
            Key::ShiftRight,
            egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
        ),
    ] {
        ui.frame(vec![Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        }]);
        assert!(ui.app.settings.recording.is_some());
        assert!(ui.app.settings.error.is_none());
    }
    let mut chord = keystroke(Key::U);
    for event in &mut chord {
        if let Event::Key { modifiers, .. } = event {
            *modifiers = egui::Modifiers::CTRL | egui::Modifiers::SHIFT;
        }
    }
    ui.frame(chord.into());
    assert!(ui.app.settings.recording.is_none());
    assert_eq!(
        hotkeys::parse(ui.app.settings.shortcuts.translate.as_deref().unwrap()).unwrap(),
        hotkeys::parse("Ctrl+Shift+U").unwrap()
    );
    ui.app.settings.shortcuts.middle_panel = false;
    ui.press(Key::Escape);
    ui.assert_input("");
    assert!(ui.app.store.shortcuts.translate.is_none());
    assert_eq!(ui.app.store.shortcuts.middle_delay(), Some(500));
}

#[test]
fn currently_registered_keys_can_be_recorded_without_toggling_the_launcher() {
    let mut ui = Launcher::new();
    let key = hotkeys::parse("Alt+Space").unwrap();
    ui.app.hotkeys.active.show = Some(key);
    ui.app.open_settings(&ui.ctx);
    ui.app.settings.recording = Some(settings::Slot::Translate);
    ui.app
        .sender
        .send(Signal::Hotkey(key.id(), ui.app.hwnd))
        .unwrap();
    ui.app.handle_signals(&ui.ctx);
    assert!(ui.app.visible);
    assert_eq!(ui.app.view, View::Settings);
    assert_eq!(ui.app.settings.shortcuts.translate, Some(key.to_string()));
    assert!(ui.app.settings.recording.is_none());
}

#[test]
fn local_apps_shows_only_the_heading_and_removable_entries() {
    let mut ui = Launcher::new();
    let path = PathBuf::from(r"C:\Apps\Viewer.exe");
    ui.app.store.app_files.push(path.clone());
    ui.app.open_settings(&ui.ctx);
    ui.frame(vec![]);
    let mut frame = eframe::Frame::_new_kittest();
    let output = ui.ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(WIDTH, 600.))),
            ..Default::default()
        },
        |root| eframe::App::ui(&mut ui.app, root, &mut frame),
    );
    let labels: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect();
    for label in [
        "本地应用",
        "应用",
        path.to_str().unwrap(),
        "移除",
        "开机启动",
    ] {
        assert!(labels.contains(&label), "missing {label}: {labels:?}");
    }
    for label in ["可直接拖入", "固定窗口", "粘贴文件夹路径", "添加", "浏览"] {
        assert!(
            !labels.iter().any(|s| s.contains(label)),
            "unexpected {label}"
        );
    }
    output.drop_without_applying_deltas();
    ui.click(700., 329.);
    assert!(ui.app.settings.app_files.is_empty());
    ui.press(Key::Escape);
    assert_eq!(ui.app.store.app_files, [path]);
}

#[test]
fn tray_commands_reopen_hidden_panel_keep_settings_draft_and_quit() {
    let mut ui = Launcher::new();
    ui.app.hide(&ui.ctx);
    ui.app
        .sender
        .send(Signal::Tray(tray::Command::Show))
        .unwrap();
    ui.focus_frame(true, Default::default());
    ui.assert_input("");
    ui.app
        .sender
        .send(Signal::Tray(tray::Command::Settings))
        .unwrap();
    ui.focus_frame(true, Default::default());
    assert_eq!(ui.app.view, View::Settings);
    let (_, pos) = rendered_text(&mut ui)
        .into_iter()
        .find(|(s, _)| s == "显示系统托盘图标")
        .unwrap();
    ui.click(716., pos.y);
    assert!(!ui.app.settings.show_tray_icon);
    assert!(ui.app.store.show_tray_icon);
    assert!(ui.app.settings.modified(&ui.app.store));
    ui.app.hide_on_blur(&ui.ctx);
    ui.app
        .sender
        .send(Signal::Tray(tray::Command::Settings))
        .unwrap();
    ui.focus_frame(true, Default::default());
    assert!(ui.app.visible);
    assert_eq!(ui.app.view, View::Settings);
    assert!(!ui.app.settings.show_tray_icon);
    ui.press(Key::Escape);
    ui.app.open_settings(&ui.ctx);
    assert!(ui.app.settings.show_tray_icon);
    ui.app.hide(&ui.ctx);
    ui.app
        .sender
        .send(Signal::Tray(tray::Command::Quit))
        .unwrap();
    let out = ui
        .ctx
        .run_ui(Default::default(), |root| ui.app.handle_signals(root.ctx()));
    assert!(
        out.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .any(|cmd| matches!(cmd, egui::ViewportCommand::Close))
    );
    out.drop_without_applying_deltas();
}

#[test]
fn startup_toggle_is_a_draft_until_saved() {
    let mut ui = Launcher::new();
    ui.click(700., 32.);
    assert!(!ui.app.settings.modified(&ui.app.store));
    ui.click(716., ui.app.last_height - 90.);
    assert!(ui.app.settings.modified(&ui.app.store));
    ui.click(74., ui.app.last_height - 30.); // Resetting keys leaves startup alone.
    assert!(ui.app.settings.modified(&ui.app.store));
    ui.press(Key::Escape);
    ui.click(700., 32.);
    assert!(!ui.app.settings.modified(&ui.app.store));
}

#[test]
fn startup_save_and_rollback_in_isolated_profile() {
    use crate::platform::startup;
    use std::{env, fs};
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteKeyW};
    const PROFILE: &str = "RTOOLS_STARTUP_TEST_PROFILE";
    let Some(profile) = env::var_os(PROFILE) else {
        let tmp = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "interaction_tests::startup_save_and_rollback_in_isolated_profile",
                "--nocapture",
            ])
            .env(PROFILE, tmp.path())
            .env("APPDATA", tmp.path())
            .spawn()
            .unwrap();
        let key = platform::wide(&format!(r"Software\rtools-test-{}", child.id()));
        let result = child.wait_with_output().unwrap();
        unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, key.as_ptr()) };
        assert!(result.status.success());
        return;
    };
    assert_eq!(env::var_os("APPDATA"), Some(profile));
    let mut ui = Launcher::new();
    ui.click(700., 32.);
    let y = ui.app.last_height;
    assert!(!ui.app.settings.startup);
    assert!(ui.app.settings.show_tray_icon);
    ui.click(716., y - 126.);
    assert!(!ui.app.settings.show_tray_icon);
    ui.click(716., y - 90.);
    assert!(ui.app.settings.startup);
    assert!(!startup::enabled().unwrap());
    let block = store::directory().unwrap().join("state.json.tmp");
    fs::create_dir_all(&block).unwrap();
    ui.click(684., y - 30.);
    assert!(ui.app.settings.error.is_some());
    assert!(!startup::enabled().unwrap());
    assert!(ui.app.store.show_tray_icon);
    fs::remove_dir(&block).unwrap();
    ui.click(684., y - 30.);
    ui.assert_input("");
    assert!(startup::enabled().unwrap());
    assert!(!store::Store::load().show_tray_icon);
    ui.click(700., 32.);
    assert!(ui.app.settings.startup);
    assert!(!ui.app.settings.show_tray_icon);
    ui.click(716., y - 126.);
    ui.click(716., y - 90.);
    ui.click(684., y - 30.);
    ui.assert_input("");
    assert!(!startup::enabled().unwrap());
    assert!(store::Store::load().show_tray_icon);
}

#[test]
fn badge_switches_folder_removal_and_cancel_are_clickable() {
    let mut ui = Launcher::new();
    ui.click(700., 32.);
    assert_eq!(ui.app.view, View::Settings);
    ui.click(565., 119.);
    assert!(ui.app.settings.recording.is_some());
    ui.press(Key::F8);
    assert_eq!(ui.app.settings.shortcuts.show.as_deref(), Some("F8"));
    ui.click(716., 163.);
    assert!(!ui.app.settings.shortcuts.keyboard_translation);
    ui.click(550., 233.);
    let chosen = ui.app.settings.shortcuts.hold_ms;
    assert!(chosen > 500 && chosen <= 1500, "{chosen}");
    ui.click(716., 233.);
    assert_eq!(ui.app.settings.shortcuts.middle_delay(), None);
    ui.click(450., 233.);
    assert_eq!(ui.app.settings.shortcuts.hold_ms, chosen);
    let height = ui.app.last_height;
    ui.focus_frame(true, dropped(&[std::env::temp_dir()]));
    ui.frame(vec![]);
    assert!(ui.app.last_height > height);
    ui.click(700., 329.);
    assert!(ui.app.settings.dirs.is_empty());
    ui.click(574., height - 30.);
    ui.assert_input("");
    assert_eq!(ui.app.store.shortcuts, store::Shortcuts::default());
    assert!(ui.app.store.app_dirs.is_empty());
}

#[test]
#[ignore = "isolated temporary profile with reserved test hotkeys and a test-only script"]
fn live_save_settings_and_index_a_custom_folder() {
    use std::{env, fs};
    const PROFILE: &str = "RTOOLS_TEST_SETTINGS_ROOT";
    let Some(root) = env::var_os(PROFILE) else {
        let temp = env::temp_dir().join(format!("rtools-profile-{}", std::process::id()));
        fs::create_dir(&temp).unwrap();
        let result = std::process::Command::new(env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "interaction_tests::live_save_settings_and_index_a_custom_folder",
                "--nocapture",
            ])
            .env(PROFILE, &temp)
            .env("APPDATA", &temp)
            .status()
            .unwrap();
        assert!(result.success());
        assert!(temp.join("rtools/state.json").is_file());
        fs::remove_dir_all(&temp).unwrap();
        return;
    };
    assert_eq!(env::var_os("APPDATA").as_ref(), Some(&root));
    let folder = PathBuf::from(root).join("快捷工具");
    fs::create_dir(&folder).unwrap();
    let script = folder.join("本地验证7726.Bat");
    fs::write(&script, "@rem Test only, do not execute").unwrap();
    let mut ui = Launcher::new();
    let (tx, rx) = mpsc::channel();
    ui.app.middle = Some(tx);
    ui.app.store.shortcuts.show = Some("ctrl+alt+shift+f18".into());
    ui.app.store.shortcuts.translate = Some("ctrl+alt+shift+f19".into());
    ui.app.hotkeys = hotkeys::Hotkeys::start(&ui.app.store.shortcuts);
    ui.app.update_labels();
    ui.type_text("settings");
    ui.press(Key::Enter);
    ui.click(560., 119.);
    let chord = keystroke(Key::F20).map(|mut event| {
        if let Event::Key { modifiers, .. } = &mut event {
            *modifiers = egui::Modifiers::CTRL | egui::Modifiers::ALT | egui::Modifiers::SHIFT;
        }
        event
    });
    ui.frame(chord.into());
    ui.click(716., 163.);
    ui.click(550., 233.);
    let hold = ui.app.settings.shortcuts.hold_ms;
    ui.focus_frame(true, dropped(std::slice::from_ref(&folder)));
    ui.frame(vec![]);
    assert_eq!(ui.app.settings.dirs, std::slice::from_ref(&folder));
    ui.click(685., ui.app.last_height - 30.);
    ui.assert_input("");
    assert_eq!(ui.app.show_label, "Ctrl+Alt+Shift+F20");
    assert!(ui.app.hotkeys.active.translate.is_none());
    assert_eq!(ui.app.translate_label, "未启用");
    assert_eq!(
        rx.try_recv().unwrap(),
        middle::Config {
            delay: Some(hold),
            translate: false
        }
    );
    let saved = store::Store::load();
    assert_eq!(saved.app_dirs, [folder]);
    assert_eq!(saved.shortcuts, ui.app.store.shortcuts);
    assert_eq!(saved.usage["wx.lnk"], 12);
    ui.type_text("bdyz7726.bat");
    let start = Instant::now();
    while ui.app.index_rx.is_some() {
        assert!(start.elapsed() < Duration::from_secs(15));
        ui.app.poll_workers(&ui.ctx);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        ui.app.items[0].action,
        Action::Launch(script.to_string_lossy().into_owned())
    );
    assert_eq!(ui.app.items[0].kind, Kind::App);
    assert!(ui.app.everything.get().is_none());
}

#[test]
fn fast_typing_after_enter_operates_on_the_next_input() {
    let mut ui = Launcher::new();
    let [down, up] = keystroke(Key::Enter);
    ui.frame(vec![
        Event::Text("12+8".into()),
        down,
        up,
        Event::Text("*5".into()),
    ]);
    ui.frame(vec![]);
    ui.assert_input("20*5");
    assert_eq!(ui.app.items[0].title, "100");
    ui.press(Key::Escape);
    let [down, up] = keystroke(Key::Enter);
    ui.frame(vec![
        Event::Text("find".into()),
        down,
        up,
        Event::Paste("report".into()),
    ]);
    ui.frame(vec![]);
    ui.assert_input("report");
    assert_eq!(ui.app.view, View::Files);
    assert!(matches!(&ui.app.files, Files::Waiting { text, .. } if text == "report"));
}

#[test]
fn typing_a_new_expression_resets_the_selection_before_enter() {
    let mut ui = Launcher::new();
    ui.type_text("2");
    ui.app.index = Some(Index::new(vec![
        search::Entry::new("工具 2026".into(), "tools.lnk".into()),
        search::Entry::new("编辑 2".into(), "edit.lnk".into()),
    ]));
    ui.app.refresh();
    ui.press(Key::ArrowDown);
    assert_eq!(ui.app.selected, 1);
    let [down, up] = keystroke(Key::Enter);
    ui.frame(vec![Event::Text("+3".into()), down, up]);
    ui.frame(vec![]);
    ui.assert_input("5");
}

#[test]
fn home_is_one_bar_and_normal_typing_only_searches_apps() {
    let mut ui = Launcher::new();
    assert_eq!(ui.app.last_height, INPUT_H);
    assert!(ui.app.items.is_empty());
    ui.type_text("wx");
    assert!(matches!(ui.app.files, Files::Idle));
    assert!(ui.app.everything.get().is_none());
    assert_eq!(ui.app.items.len(), 1);
    assert_eq!(ui.app.items[0].title, "微信");
    ui.press(Key::Escape);
    ui.assert_input("");
    assert_eq!(ui.app.last_height, INPUT_H);
    ui.type_text("no such app");
    assert!(ui.app.items.is_empty());
    assert!(matches!(ui.app.files, Files::Idle));
    ui.app.poll_workers(&ui.ctx);
    assert!(ui.app.everything.get().is_none());
}

#[test]
fn find_requires_enter_and_escape_returns_to_apps() {
    let mut ui = Launcher::new();
    ui.type_text("find");
    ui.assert_input("find");
    assert!(matches!(ui.app.files, Files::Idle));
    assert_eq!(ui.app.items[0].kind, Kind::Command);
    ui.press(Key::Enter);
    ui.assert_input("");
    assert!(ui.app.items.is_empty());
    assert_eq!(ui.app.view, View::Files);
    assert!(
        ui.app.last_height > INPUT_H,
        "filters are visible before typing"
    );
    assert!(ui.app.everything.get().is_none());
    ui.type_text("2+2");
    assert!(ui.app.items.is_empty());
    assert!(matches!(&ui.app.files, Files::Waiting {text,..} if text == "2+2"));
    ui.press(Key::Escape);
    ui.assert_input("");
    assert!(matches!(ui.app.files, Files::Idle));
    assert_eq!(ui.app.view, View::Apps);
    ui.type_text("wx");
    assert_eq!(ui.app.items[0].kind, Kind::App);
}

#[test]
fn file_controls_invalidate_old_hits_and_keep_the_query_focused() {
    use everything::Sort;
    use files::Category;
    let mut ui = Launcher::new();
    ui.type_text("find");
    ui.press(Key::Enter);
    ui.click(82., 86.); // EXE before entering any text
    assert_eq!(ui.app.file_options.category, Category::Exe);
    ui.assert_input("");
    ui.type_text("example");
    ui.app.files = Files::Ready(vec![everything::Hit {
        name: "example.exe".into(),
        ..Default::default()
    }]);
    ui.app.refresh();
    ui.click(170., 86.); // images
    assert_eq!(ui.app.file_options.category, Category::Image);
    assert!(ui.app.items.is_empty());
    assert!(ui.app.files.pending());
    let (tx, rx) = mpsc::channel();
    ui.app.files = Files::Loading {
        rx,
        rank_by: Some("example".into()),
        directory: None,
    };
    for (x, sort, desc) in [
        (570., Sort::Size, true),
        (570., Sort::Size, false),
        (631., Sort::Created, true),
        (705., Sort::Modified, true),
        (510., Sort::Name, false),
        (460., Sort::Relevance, false),
    ] {
        ui.click(x, 86.);
        assert!(ui.app.files.pending());
        assert_eq!(ui.app.file_options.sort, sort);
        assert_eq!(ui.app.file_options.descending, desc);
        assert_eq!(ui.app.file_options.category, Category::Image);
        ui.assert_input("example");
    }
    assert!(tx.send(Ok(vec![])).is_err());
    ui.press(Key::Escape);
    assert_eq!(ui.app.file_options, Default::default());
    assert_eq!(ui.app.last_height, INPUT_H);
}

#[test]
fn find_accepts_a_directory_drop_and_can_clear_the_scope() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("项目 文件");
    std::fs::create_dir(&dir).unwrap();
    let mut ui = Launcher::new();
    ui.type_text("find");
    ui.press(Key::Enter);
    ui.focus_frame(true, Default::default());
    ui.app.on_focus_lost(&ui.ctx, true);
    assert!(ui.app.visible, "keep the file view open during a drag");
    ui.focus_frame(false, dropped(std::slice::from_ref(&dir)));
    ui.assert_input("");
    assert!(ui.app.files.pending(), "browse the selected directory");
    assert!(ui.app.store.app_dirs.is_empty());
    assert!(
        !ui.app
            .file_options
            .directory
            .as_ref()
            .unwrap()
            .include_subdirs
    );
    assert!(
        rendered_text(&mut ui)
            .iter()
            .any(|(s, _)| s == dir.to_str().unwrap())
    );
    ui.click_label("清除范围");
    assert!(matches!(ui.app.files, Files::Idle));
    ui.assert_input("");
}

#[test]
fn find_scope_changes_discard_old_hits_and_keep_the_query_and_filters() {
    let mut ui = Launcher::new();
    ui.type_text("find");
    ui.press(Key::Enter);
    ui.type_text("report");
    ui.click_label("文档");
    ui.click_label("名称");
    ui.app.files = Files::Ready(vec![everything::Hit {
        name: "report.pdf".into(),
        ..Default::default()
    }]);
    ui.app.refresh();
    let dir = tempfile::tempdir().unwrap();
    ui.focus_frame(true, dropped(&[dir.path().to_owned()]));
    assert!(ui.app.items.is_empty());
    let (tx, rx) = mpsc::channel();
    ui.app.files = Files::Loading {
        rx,
        rank_by: None,
        directory: ui.app.file_options.directory.clone(),
    };
    ui.click_label("包含子目录");
    assert!(tx.send(Ok(vec![])).is_err());
    ui.assert_input("report");
    let Files::Waiting { options, .. } = &ui.app.files else {
        panic!("toggling subdirectories should start a new query");
    };
    assert!(options.directory.as_ref().unwrap().include_subdirs);
    assert_eq!(options.category, files::Category::Document);
    assert_eq!(options.sort, everything::Sort::Name);
    let options = options.clone();
    let file = tempfile::NamedTempFile::new().unwrap();
    ui.focus_frame(true, dropped(&[file.path().to_owned()]));
    assert_eq!(ui.app.file_options, options, "invalid drop changed scope");
    ui.click_label("包含子目录");
    assert!(
        !ui.app
            .file_options
            .directory
            .as_ref()
            .unwrap()
            .include_subdirs
    );
    ui.click_label("清除范围");
    ui.assert_input("report");
    assert!(ui.app.file_options.directory.is_none());
    assert!(ui.app.files.pending());
    assert_eq!(ui.app.file_options.category, files::Category::Document);
}

#[test]
fn sorting_holds_window_height_while_previous_items_are_no_longer_actionable() {
    let mut ui = Launcher::new();
    ui.type_text("find");
    ui.press(Key::Enter);
    ui.type_text("image");
    ui.app.files = Files::Ready(
        (0..16)
            .map(|i| everything::Hit {
                name: format!("image{i}.png"),
                ..Default::default()
            })
            .collect(),
    );
    ui.app.refresh();
    ui.frame(vec![]);
    let height = ui.app.last_height;
    ui.click(570., 86.);
    assert!(ui.app.files.pending() && ui.app.items.is_empty());
    assert_eq!(ui.app.last_height, height);
    ui.press(Key::Enter);
    ui.assert_input("image");
    ui.app.files = Files::Ready(vec![]);
    ui.frame(vec![]);
    assert!(ui.app.last_height < height);
}

#[test]
fn local_app_drops_reject_duplicates_and_cancel_discards_changes() {
    let root = tempfile::tempdir().unwrap();
    let app = root.path().join("本地 工具.cmd");
    std::fs::write(&app, "").unwrap();
    let mut ui = Launcher::new();
    ui.app.open_settings(&ui.ctx);
    ui.frame(vec![]);
    ui.focus_frame(true, dropped(std::slice::from_ref(&app)));
    assert_eq!(ui.app.settings.app_files, std::slice::from_ref(&app));
    assert!(ui.app.settings.dirs.is_empty());
    ui.focus_frame(true, dropped(std::slice::from_ref(&app)));
    assert_eq!(ui.app.settings.app_files.len(), 1);
    assert!(ui.app.settings.error.is_some());
    ui.focus_frame(true, dropped(&[root.path().to_owned()]));
    assert_eq!(ui.app.settings.dirs, [root.path()]);
    assert!(ui.app.settings.error.is_none());
    ui.press(Key::Escape);
    assert!(ui.app.store.app_files.is_empty() && ui.app.store.app_dirs.is_empty());
}

#[test]
fn visible_idle_returns_to_the_configured_home_after_last_input() {
    let mut ui = Launcher::new();
    ui.app.store.home_mode = HomeMode::Aggregate;
    ui.at(1., vec![Event::Text("find".into())]);
    ui.at(2., keystroke(Key::Enter).into());
    assert_eq!(ui.app.view, View::Files);
    ui.at(31., vec![Event::Text("report".into())]);
    ui.at(59., vec![Event::PointerMoved(pos2(300., 22.))]);
    ui.at(88.99, vec![]);
    ui.assert_input("report");
    ui.at(89., vec![]);
    assert_eq!(ui.app.view, View::Apps);
    ui.assert_input("");
    assert!(ui.app.last_height > INPUT_H);
    assert!(matches!(ui.app.files, Files::Idle));
    assert!(ui.app.resume_until.is_none());
}

#[test]
fn visible_idle_empty_selection_and_ime_have_distinct_lifetimes() {
    let mut ui = Launcher::new();
    ui.app.show_selection(&ui.ctx, SelectionTarget::Panel, None);
    ui.at(1., vec![]);
    assert!(ui.app.panel.editing);
    ui.at(31., vec![]);
    assert_eq!(ui.app.view, View::Apps);
    ui.at(
        32.,
        vec![Event::Ime(egui::ImeEvent::Preedit {
            text: "ni".into(),
            active_range_chars: None,
        })],
    );
    ui.at(63., vec![]);
    assert!(ui.app.composing);
    ui.at(64., vec![Event::Ime(egui::ImeEvent::Commit("你".into()))]);
    ui.at(93., vec![]);
    assert_eq!(ui.app.query, "你");
    ui.at(94., vec![]);
    ui.assert_input("");
}

#[test]
fn visible_idle_protects_settings_drafts_and_source_edits() {
    let mut ui = Launcher::new();
    ui.app.open_settings(&ui.ctx);
    ui.app.settings.shortcuts.hold_ms = 850;
    ui.at(40., vec![]);
    assert_eq!(ui.app.view, View::Settings);
    assert_eq!(ui.app.settings.shortcuts.hold_ms, 850);
    ui.app.settings.shortcuts = ui.app.store.shortcuts.clone();
    ui.at(70., vec![]);
    assert_eq!(ui.app.view, View::Apps);

    ui.app
        .show_selection(&ui.ctx, SelectionTarget::Panel, Some("original".into()));
    ui.app.panel.editing = true;
    ui.at(101., vec![]);
    assert_eq!(ui.app.panel.text, "original");
    ui.app.panel.editing = false;
    ui.at(131., vec![]);
    assert_eq!(ui.app.view, View::Apps);
    assert!(ui.app.panel.text.is_empty());
}

#[test]
fn blur_then_hotkey_restores_file_search_without_retyping() {
    let mut ui = Launcher::new();
    ui.type_text("find");
    ui.press(Key::Enter);
    ui.type_text("my report");
    let dir = tempfile::tempdir().unwrap();
    ui.focus_frame(true, dropped(&[dir.path().to_owned()]));
    ui.click_label("包含子目录");
    ui.click(123., 86.);
    ui.click(631., 86.);
    ui.app.files = Files::Ready(
        ["my report.pdf", "my report.doc"]
            .map(|name| everything::Hit {
                name: name.into(),
                ..Default::default()
            })
            .into(),
    );
    ui.app.refresh();
    ui.press(Key::ArrowDown);
    ui.focus_frame(true, Default::default());
    ui.focus_frame(false, Default::default());
    assert!(!ui.app.visible);
    let key = hotkeys::parse("Alt+Space").unwrap();
    ui.app.hotkeys.active.show = Some(key);
    ui.app.sender.send(Signal::Hotkey(key.id(), 123)).unwrap();
    ui.focus_frame(false, Default::default());
    ui.focus_frame(true, Default::default());
    assert_eq!(ui.app.view, View::Files);
    ui.assert_input("my report");
    assert!(matches!(&ui.app.files, Files::Ready(_)));
    assert_eq!(ui.app.selected, 1);
    assert_eq!(ui.app.file_options.category, files::Category::Document);
    assert_eq!(ui.app.file_options.sort, everything::Sort::Created);
    assert!(ui.app.file_options.descending);
    let scope = ui.app.file_options.directory.as_ref().unwrap();
    assert_eq!(scope.path(), dir.path().to_str().unwrap());
    assert!(scope.include_subdirs);
    ui.app
        .sender
        .send(Signal::Hotkey(key.id(), ui.app.hwnd))
        .unwrap();
    ui.focus_frame(false, Default::default());
    assert!(!ui.app.visible);
    ui.app.sender.send(Signal::Activate).unwrap();
    ui.focus_frame(true, Default::default());
    ui.assert_input("");
    assert_eq!(ui.app.view, View::Apps);
    assert!(ui.app.file_options.directory.is_none());
    assert!(ui.app.items.is_empty());
}

#[test]
fn opening_a_file_from_find_keeps_the_search_session_for_resume() {
    let mut ui = Launcher::new();
    ui.type_text("find");
    ui.press(Key::Enter);
    ui.type_text("report");
    ui.app.files = Files::Ready(vec![everything::Hit {
        name: "report.txt".into(),
        path: r"C:\__rtools_missing_report__.txt".into(),
        ..Default::default()
    }]);
    ui.app.refresh();
    ui.press(Key::Enter);
    let item = ui.app.items[0].clone();
    ui.app.run(&ui.ctx, item, LaunchMode::Open);
    assert!(!ui.app.visible);
    assert!(ui.app.resume_until.is_some());
    assert_eq!(ui.app.view, View::Files);
    assert_eq!(ui.app.query, "report");

    ui.app.sender.send(Signal::Activate).unwrap();
    ui.focus_frame(true, Default::default());
    assert!(ui.app.visible);
    assert_eq!(ui.app.view, View::Files);
    assert_eq!(ui.app.query, "report");
}

#[test]
fn activation_restores_unsaved_settings_but_not_key_recording_or_expired_content() {
    let mut ui = Launcher::new();
    ui.app.open_settings(&ui.ctx);
    ui.app.settings.shortcuts.hold_ms = 900;
    ui.app.settings.recording = Some(settings::Slot::Translate);
    ui.focus_frame(true, Default::default());
    ui.focus_frame(false, Default::default());
    assert!(!ui.app.visible);
    assert!(ui.app.settings.recording.is_none());
    assert!(
        ui.app
            .resume_until
            .unwrap()
            .saturating_duration_since(Instant::now())
            <= Duration::from_secs(30)
    );
    ui.app.sender.send(Signal::Activate).unwrap();
    ui.focus_frame(true, Default::default());
    assert_eq!(ui.app.view, View::Settings);
    assert_eq!(ui.app.settings.shortcuts.hold_ms, 900);
    assert_eq!(ui.app.store.shortcuts.hold_ms, 500);
    ui.focus_frame(false, Default::default());
    ui.app.resume_until = Some(Instant::now());
    ui.app.sender.send(Signal::Activate).unwrap();
    ui.focus_frame(true, Default::default());
    assert_eq!(ui.app.view, View::Apps);
    assert_eq!(ui.app.settings.shortcuts.hold_ms, 500);
    ui.assert_input("");
}

#[test]
fn blurred_result_is_still_editable_and_expiration_discards_unseen_content() {
    let mut ui = Launcher::new();
    ui.type_text("12+8");
    ui.press(Key::Enter);
    ui.focus_frame(true, Default::default());
    ui.focus_frame(false, Default::default());
    assert!(!ui.app.visible);
    ui.app.sender.send(Signal::Activate).unwrap();
    ui.focus_frame(true, Default::default());
    ui.assert_input("20");
    assert_eq!(ui.app.view, View::Result(Kind::Calc));
    ui.type_text("*2");
    ui.press(Key::Enter);
    ui.assert_input("40");
    ui.focus_frame(false, Default::default());
    ui.app.resume_until = Some(Instant::now());
    ui.focus_frame(false, Default::default());
    assert!(!ui.app.visible);
    assert_eq!(ui.app.query, "");
    assert_eq!(ui.app.view, View::Apps);
}

#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        panic!("should not read app contents")
    }
}

fn dropped(paths: &[PathBuf]) -> egui::RawInput {
    egui::RawInput {
        dropped_files: paths
            .iter()
            .map(|path| Arc::new(Dropped(path.clone())) as egui::DroppedFileHandle)
            .collect(),
        ..Default::default()
    }
}

#[test]
fn external_mouse_down_keeps_target_before_hover_and_cancel_still_hides() {
    let mut ui = Launcher::new();
    ui.type_text("wx");
    ui.app.had_focus = true;
    ui.app.on_focus_lost(&ui.ctx, true);
    assert!(ui.app.visible);
    ui.app.on_focus_lost(&ui.ctx, false); // release precedes the OLE drop message
    assert!(ui.app.visible);
    ui.app.drop_grace = Some(Instant::now());
    ui.app.on_focus_lost(&ui.ctx, false);
    assert!(!ui.app.visible);
    ui.app.sender.send(Signal::Activate).unwrap();
    ui.focus_frame(true, Default::default());
    ui.assert_input("wx");
    ui.app.open_settings(&ui.ctx);
    ui.frame(vec![]);
    ui.click(690., 295.); // The heading no longer pins the window.
    ui.focus_frame(false, Default::default());
    assert!(!ui.app.visible);
}

#[test]
fn home_and_settings_drops_save_in_isolated_profile_without_executing() {
    use std::{env, fs};
    const PROFILE: &str = "RTOOLS_TEST_DROP_PROFILE";
    let Some(root) = env::var_os(PROFILE) else {
        let tmp = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", "interaction_tests::home_and_settings_drops_save_in_isolated_profile_without_executing", "--nocapture"])
            .env(PROFILE, tmp.path())
            .env("APPDATA", tmp.path())
            .output().unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(tmp.path().join("rtools/state.json").is_file());
        return;
    };
    assert_eq!(env::var_os("APPDATA").as_ref(), Some(&root));
    let root = PathBuf::from(root);
    let files = [
        "便携验证7726.BAT",
        "单独 应用.exe",
        "工具快捷方式.lnk",
        "无关文件.txt",
        "不要执行.cmd",
    ]
    .map(|name| root.join(name));
    for f in &files {
        fs::write(f, "@echo sentinel>ran.txt").unwrap();
    }
    let mut ui = Launcher::new();
    ui.app
        .store
        .enabled_plugins
        .insert("test".into(), "approved".into());
    ui.app.store.save().unwrap();
    ui.type_text("bxyz7726.bat");
    assert!(ui.app.items.is_empty());
    ui.focus_frame(true, Default::default());
    // Failed persistence must leave the running index and profile intact.
    fs::create_dir(root.join("rtools/state.json.tmp")).unwrap();
    ui.focus_frame(false, dropped(&files[..1]));
    assert!(ui.app.store.app_files.is_empty());
    assert!(ui.app.items.is_empty());
    assert!(ui.app.notice.as_ref().unwrap().0.contains("无法写入"));
    fs::remove_dir(root.join("rtools/state.json.tmp")).unwrap();
    ui.focus_frame(true, Default::default());
    ui.focus_frame(false, dropped(&files[..4]));
    assert_eq!(ui.app.store.app_files, files[..3]);
    assert_eq!(
        ui.app.items[0].action,
        Action::Launch(files[0].to_str().unwrap().into())
    );
    assert!(ui.app.index_rx.is_none());
    let saved = store::Store::load();
    assert_eq!(saved.app_files, files[..3]);
    assert!(saved.app_dirs.is_empty());
    assert_eq!(saved.usage["wx.lnk"], 12);
    assert_eq!(saved.enabled_plugins["test"], "approved");
    // A subsequent background scan must not overwrite the explicit list.
    let (tx, rx) = mpsc::channel();
    ui.app.index_rx = Some(rx);
    tx.send(Index::new(vec![])).unwrap();
    drop(tx);
    ui.app.poll_workers(&ui.ctx);
    assert_eq!(ui.app.items.len(), 1);
    ui.focus_frame(
        false,
        dropped(&[
            files[0].clone(),
            PathBuf::from(files[1].to_str().unwrap().to_uppercase()),
        ]),
    );
    assert_eq!(ui.app.store.app_files.len(), 3);
    ui.app.open_settings(&ui.ctx);
    ui.focus_frame(true, Default::default());
    ui.focus_frame(false, dropped(&files[4..]));
    assert_eq!(ui.app.settings.app_files.len(), 4);
    assert_eq!(store::Store::load().app_files.len(), 3);
    ui.press(Key::Escape);
    ui.assert_input("");
    assert_eq!(ui.app.store.app_files.len(), 3);
    ui.app.open_settings(&ui.ctx);
    ui.focus_frame(true, Default::default());
    ui.focus_frame(false, dropped(&files[4..]));
    ui.focus_frame(true, Default::default());
    ui.click(685., ui.app.last_height - 30.);
    assert_eq!(store::Store::load().app_files.len(), 4);
    ui.assert_input("");
    ui.type_text("不要执行.cmd");
    assert_eq!(ui.app.items.len(), 1);
    assert!(!root.join("ran.txt").exists());
    ui.app.open_settings(&ui.ctx);
    ui.frame(vec![]);
    ui.click(700., 329.);
    ui.click(685., ui.app.last_height - 30.);
    assert_eq!(store::Store::load().app_files.len(), 3);
    assert!(files.iter().all(|p| p.is_file()));
}

#[test]
fn settings_survives_external_file_drag_and_stages_the_drop() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("便携工具.exe");
    std::fs::write(&app, "").unwrap();
    let mut ui = Launcher::new();
    ui.click(700., 32.);
    ui.focus_frame(true, Default::default());
    let hover = egui::RawInput {
        hovered_files: vec![egui::HoveredFile {
            path: Some(app.clone()),
            ..Default::default()
        }],
        ..Default::default()
    };
    ui.focus_frame(false, hover);
    assert!(
        ui.app.visible,
        "must stay visible while a file is being dragged"
    );
    let drop = dropped(std::slice::from_ref(&app));
    ui.focus_frame(false, drop);
    ui.focus_frame(true, Default::default());
    assert!(ui.app.visible);
    assert_eq!(ui.app.view, View::Settings);
    assert!(ui.app.settings.modified(&ui.app.store));
    assert!(
        ui.app.settings.dirs.is_empty(),
        "don't scan the entire parent directory"
    );
    ui.click(700., 329.);
    assert!(!ui.app.settings.modified(&ui.app.store));
    assert!(app.is_file());
}

fn plain_space() -> Vec<Event> {
    let [down, up] = keystroke(Key::Space);
    vec![down, Event::Text(" ".into()), up]
}

#[test]
fn spaces_in_commands_paths_calculations_files_and_ime_are_not_launches() {
    let mut ui = Launcher::new();
    ui.app.index = Some(Index::new(
        ["fy", "tr", "翻译", "bd", "gg", "2", "wx"]
            .into_iter()
            .map(|s| search::Entry::new(s.into(), format!("{s}.lnk")))
            .collect(),
    ));
    for text in [
        "fy",
        "tr",
        "翻译",
        "bd",
        "gg",
        "2",
        "2+2",
        "find",
        "/upper",
        "fy hello",
        "gg test",
        r"C:\Program",
    ] {
        ui.app.set_query(&ui.ctx, View::Apps, text.into());
        ui.frame(vec![]);
        ui.frame(plain_space());
        ui.frame(vec![]);
        ui.assert_input(&format!("{text} "));
    }
    ui.app.set_query(&ui.ctx, View::Files, "test".into());
    ui.frame(plain_space());
    ui.assert_input("test ");
    ui.app.set_query(&ui.ctx, View::Apps, "wx".into());
    ui.frame(vec![]);
    let mut chord = plain_space();
    for e in &mut chord {
        if let Event::Key { modifiers, .. } = e {
            *modifiers = egui::Modifiers::SHIFT;
        }
    }
    ui.frame(chord);
    ui.assert_input("wx ");
    ui.press(Key::Backspace);
    ui.frame(vec![Event::Ime(egui::ImeEvent::Preedit {
        text: "a".into(),
        active_range_chars: None,
    })]);
    ui.press(Key::Space);
    assert!(ui.app.visible);
    let mut commit = vec![Event::Ime(egui::ImeEvent::Commit("微信".into()))];
    commit.extend(plain_space());
    ui.frame(commit);
    assert!(ui.app.visible);
}

#[test]
#[ignore = "launches only a self-created test fixture"]
fn live_plain_space_opens_selected_app_but_ignores_pasted_spaces() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Test App.exe");
    let fixture = dir.path().join("fixture.rs");
    std::fs::write(
        &fixture,
        r#"#![windows_subsystem = "windows"]
        fn main() { std::fs::write("opened.txt", "ok").unwrap(); }"#,
    )
    .unwrap();
    assert!(
        std::process::Command::new("rustc")
            .arg(&fixture)
            .arg("-o")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let mut ui = Launcher::new();
    ui.app.index = Some(Index::new(vec![
        search::Entry::new(
            "Test App".into(),
            dir.path().join("absent.exe").to_string_lossy().into(),
        ),
        search::Entry::new("Test App 2".into(), path.to_string_lossy().into()),
    ]));
    ui.frame(vec![Event::Paste("Test App".into())]);
    ui.assert_input("Test App");
    ui.press(Key::ArrowDown);
    assert_eq!(ui.app.selected, 1);
    ui.frame(plain_space());
    assert!(
        !ui.app.visible,
        "Space should trigger the selected launch action"
    );
    assert!(ui.app.query.is_empty());
    let start = Instant::now();
    while std::fs::read_to_string(dir.path().join("opened.txt"))
        .ok()
        .as_deref()
        != Some("ok")
        || std::fs::remove_file(&path).is_err()
    {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn enter_reuses_calculator_result_without_copying_or_losing_focus() {
    let mut ui = Launcher::new();
    for (suffix, answer) in [
        ("12+8", "20"),
        ("*5", "100"),
        ("-101", "-1"),
        ("/4", "-0.25"),
    ] {
        ui.type_text(suffix);
        assert_eq!(ui.app.items.len(), 1);
        assert_eq!(ui.app.items[0].kind, Kind::Calc);
        assert_eq!(ui.app.items[0].title, answer);
        assert!(
            ui.app.last_height < INPUT_H + ROW_H + FOOTER_H,
            "one result row suffices"
        );
        ui.press(Key::Enter);
        ui.app.refresh(); // A late app index update must not turn 20 into a launch target.
        ui.assert_input(answer);
        assert!(ui.app.items.is_empty());
        assert_eq!(ui.app.last_height, INPUT_H);
    }
    ui.press(Key::Escape);
    ui.assert_input("");
    ui.type_text("20");
    assert_eq!(ui.app.items[0].kind, Kind::App);
}

#[test]
fn empty_file_mode_and_hiding_do_not_leak_into_next_app_search() {
    let mut ui = Launcher::new();
    ui.type_text("find");
    ui.press(Key::Enter);
    ui.press(Key::Escape);
    ui.assert_input("");
    assert_eq!(ui.app.view, View::Apps);
    ui.type_text("find");
    ui.press(Key::Enter);
    ui.type_text("quit");
    assert!(ui.app.items.is_empty());
    let (tx, rx) = mpsc::channel();
    ui.app.files = Files::Loading {
        rx,
        rank_by: Some("quit".into()),
        directory: None,
    };
    ui.app.hide(&ui.ctx);
    assert!(!ui.app.visible);
    assert!(tx.send(Ok(vec![])).is_err());
    assert_eq!(ui.app.view, View::Apps);
    assert_eq!(ui.app.query, "");
    assert!(ui.app.items.is_empty());
    assert!(matches!(ui.app.files, Files::Idle));
}

#[test]
fn invalid_expression_and_repeated_enter_do_not_launch_apps() {
    let mut ui = Launcher::new();
    ui.type_text("20/0");
    assert!(ui.app.items.is_empty());
    ui.press(Key::Enter);
    ui.assert_input("20/0");
    ui.press(Key::Backspace);
    ui.assert_input("20/");
    assert_eq!(
        ui.app.last_height, INPUT_H,
        "no warning while typing the next operand"
    );
    ui.type_text("1");
    ui.press(Key::Enter);
    ui.assert_input("20");
    assert!(ui.app.items.is_empty());
    ui.press(Key::Enter);
    ui.assert_input("20");
    assert!(ui.app.items.is_empty());
}

fn rendered_text(ui: &mut Launcher) -> Vec<(String, egui::Pos2)> {
    let mut frame = eframe::Frame::_new_kittest();
    let output = ui.ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(WIDTH, 620.))),
            ..Default::default()
        },
        |root| eframe::App::ui(&mut ui.app, root, &mut frame),
    );
    let labels = output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => {
                Some((t.galley.text().to_string(), t.pos + t.galley.size() / 2.))
            }
            _ => None,
        })
        .collect();
    output.drop_without_applying_deltas();
    labels
}

#[test]
fn aggregate_grid_has_eight_columns_and_two_recent_rows_beside_pins() {
    let mut ui = Launcher::new();
    ui.app.store.home_mode = HomeMode::Aggregate;
    ui.app.store.recent_apps = (0..19)
        .map(|i| AppRecord {
            name: format!("App{i}"),
            target: format!(r"C:\Apps\App{i}.lnk"),
        })
        .collect();
    ui.app
        .store
        .pinned_apps
        .push(ui.app.store.recent_apps[18].clone());
    ui.frame(vec![]);
    let labels = rendered_text(&mut ui);
    let point = |name: &str| {
        labels
            .iter()
            .find(|(s, _)| s == name)
            .unwrap_or_else(|| panic!("missing {name} in {labels:?}"))
            .1
    };
    assert!(point("已固定").y < point("最近使用").y);
    assert!(point("App18").y < point("App0").y);
    assert_eq!(point("App0").y, point("App7").y);
    assert_eq!(point("App0").x, point("App8").x);
    assert!(point("App15").y > point("App7").y);
    assert!(!labels.iter().any(|(s, _)| s == "App16"));
    let expand = point("展开");
    ui.click(expand.x, expand.y);
    assert!(rendered_text(&mut ui).iter().any(|(s, _)| s == "App17"));
    ui.click(expand.x, expand.y);
    assert!(!ui.app.aggregate_expanded);
    ui.type_text("wx");
    assert_eq!(ui.app.items[0].kind, Kind::App);
    assert!(!rendered_text(&mut ui).iter().any(|(s, _)| s == "最近使用"));
    ui.press(Key::Escape);
    assert!(rendered_text(&mut ui).iter().any(|(s, _)| s == "最近使用"));
}

#[test]
fn app_menu_on_search_results_pins_and_recents_only_dismisses_itself_on_escape() {
    let mut ui = Launcher::new();
    ui.app.store.home_mode = HomeMode::Aggregate;
    ui.app.store.pinned_apps.push(AppRecord {
        name: "Pinned".into(),
        target: r"C:\Apps\Pinned.lnk".into(),
    });
    ui.app.store.recent_apps.push(AppRecord {
        name: "Recent".into(),
        target: r"C:\Apps\Recent.exe".into(),
    });
    ui.app.index = Some(Index::new(vec![search::Entry::new(
        "Editor".into(),
        r"C:\Apps\Editor.lnk".into(),
    )]));
    for (name, extra) in [
        ("Pinned", Some("取消固定")),
        ("Recent", Some("移除最近记录")),
        ("Editor", None),
    ] {
        if name == "Editor" {
            ui.type_text("edit");
        }
        let (_, pos) = rendered_text(&mut ui)
            .into_iter()
            .find(|(s, _)| s == name)
            .unwrap();
        ui.click_button(pos, egui::PointerButton::Secondary);
        let labels = rendered_text(&mut ui);
        for label in ["打开原始位置", "打开数据目录", "以管理员身份运行"]
            .into_iter()
            .chain(extra)
        {
            assert!(labels.iter().any(|(s, _)| s == label), "{name}: {labels:?}");
        }
        assert!(egui::Popup::is_any_open(&ui.ctx));
        ui.press(Key::Escape);
        assert!(!egui::Popup::is_any_open(&ui.ctx));
        ui.assert_input(if name == "Editor" { "edit" } else { "" });
    }
}

#[test]
fn app_menu_disables_local_actions_for_store_ids_and_skips_commands() {
    let mut ui = Launcher::new();
    ui.app.index = Some(Index::new(vec![search::Entry::new(
        "StoreApp".into(),
        r"shell:AppsFolder\Example!App".into(),
    )]));
    ui.type_text("store");
    for action in ["打开原始位置", "以管理员身份运行"] {
        ui.click_button(pos2(100., 98.), egui::PointerButton::Secondary);
        assert!(
            rendered_text(&mut ui)
                .iter()
                .any(|(s, _)| s == "打开数据目录")
        );
        ui.click_label(action);
        ui.assert_input("store");
        assert!(ui.app.signals.try_recv().is_err());
    }
    ui.press(Key::Escape);
    ui.type_text("find");
    assert_eq!(ui.app.items[0].kind, Kind::Command);
    ui.click_button(pos2(100., 98.), egui::PointerButton::Secondary);
    assert!(!egui::Popup::is_any_open(&ui.ctx));
}

#[test]
fn app_menu_clicks_reach_the_requested_action_and_fail_without_recording_a_launch() {
    let root = tempfile::tempdir().unwrap();
    let broken = root.path().join("broken.lnk");
    std::fs::write(&broken, b"broken").unwrap();
    for (name, label, message) in [
        ("Broken", "打开原始位置", "无法读取快捷方式"),
        (
            "RtoolsNoProfileFixture.exe",
            "打开数据目录",
            "未找到数据目录",
        ),
        ("Missing.exe", "以管理员身份运行", "程序可能已经移动或删除"),
    ] {
        let mut ui = Launcher::new();
        ui.app.store.home_mode = HomeMode::Aggregate;
        if name == "Broken" {
            ui.app.store.recent_apps.push(AppRecord {
                name: name.into(),
                target: broken.to_str().unwrap().into(),
            });
        } else {
            ui.app.index = Some(Index::new(vec![
                search::Entry::local(&broken).unwrap(),
                search::Entry::local(&root.path().join(name)).unwrap(),
            ]));
            ui.type_text(name.trim_end_matches(".exe"));
        }
        let launch_counts = ui.app.store.usage.clone();
        let recents = ui.app.store.recent_apps.clone();
        let (_, pos) = rendered_text(&mut ui)
            .into_iter()
            .find(|(s, _)| s == name)
            .unwrap();
        ui.click_button(pos, egui::PointerButton::Secondary);
        ui.click_label(label);
        assert!(!ui.app.visible && !egui::Popup::is_any_open(&ui.ctx));
        let signal = ui.app.signals.recv_timeout(Duration::from_secs(5)).unwrap();
        let Signal::Opened(Err(reason)) = signal else {
            panic!("expected a launch error for {name}");
        };
        assert!(reason.contains(message), "{reason}");
        ui.app.sender.send(Signal::Opened(Err(reason))).unwrap();
        ui.app.handle_signals(&ui.ctx);
        assert!(ui.app.visible && ui.app.notice.is_some());
        if label == "打开数据目录" {
            assert_eq!(ui.app.query, name.trim_end_matches(".exe"));
        }
        assert_eq!(ui.app.store.usage, launch_counts);
        assert_eq!(ui.app.store.recent_apps, recents);
    }
}

#[test]
fn aggregate_save_and_context_menu_in_isolated_profile() {
    use std::env;
    const PROFILE: &str = "RTOOLS_TEST_HOME_PROFILE";
    let Some(root) = env::var_os(PROFILE) else {
        let tmp = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "interaction_tests::aggregate_save_and_context_menu_in_isolated_profile",
                "--nocapture",
            ])
            .env(PROFILE, tmp.path())
            .env("APPDATA", tmp.path())
            .status()
            .unwrap();
        assert!(status.success());
        assert!(tmp.path().join("rtools/state.json").is_file());
        return;
    };
    assert_eq!(env::var_os("APPDATA"), Some(root));
    let mut ui = Launcher::new();
    let point = |ui: &mut Launcher, name: &str| {
        let labels = rendered_text(ui);
        labels
            .iter()
            .find(|(s, _)| s == name)
            .unwrap_or_else(|| panic!("missing {name} in {labels:?}"))
            .1
    };
    let click = |ui: &mut Launcher, name: &str| {
        let pos = point(ui, name);
        ui.click(pos.x, pos.y);
    };
    ui.click(700., 32.);
    click(&mut ui, "完整模式");
    click(&mut ui, "保存并生效");
    assert_eq!(store::Store::load().home_mode, HomeMode::Aggregate);
    let record = AppRecord {
        name: "Example".into(),
        target: "example.lnk".into(),
    };
    for result in [Ok(None), Err("failed".into())] {
        ui.app.sender.send(Signal::Opened(result)).unwrap();
        ui.app.handle_signals(&ui.ctx);
        assert!(ui.app.store.recent_apps.is_empty());
    }
    ui.app
        .sender
        .send(Signal::Opened(Ok(Some(record.clone()))))
        .unwrap();
    ui.app.handle_signals(&ui.ctx);
    assert_eq!(
        store::Store::load().recent_apps,
        std::slice::from_ref(&record)
    );
    let custom = PathBuf::from(env::var_os(PROFILE).unwrap()).join("应用数据");
    std::fs::create_dir(&custom).unwrap();
    ui.app
        .store
        .save_app_data_dir(&record.target, Some(custom.clone()))
        .unwrap();
    let saved = store::Store::load();
    assert_eq!(saved.app_data_dir("EXAMPLE.LNK"), Some(custom.as_path()));
    assert_eq!(saved.app_data_dir("another.lnk"), None);
    let pos = point(&mut ui, "Example");
    ui.click_button(pos, egui::PointerButton::Secondary);
    click(&mut ui, "恢复自动定位数据目录");
    let saved = store::Store::load();
    assert!(saved.app_data_dir(&record.target).is_none());
    assert!(custom.is_dir());
    assert_eq!(saved.usage[&record.target], 1);
    for (label, pinned) in [
        ("固定到首页", true),
        ("取消固定", false),
        ("移除最近记录", false),
    ] {
        let pos = point(&mut ui, "Example");
        ui.click_button(pos, egui::PointerButton::Secondary);
        click(&mut ui, label);
        assert_eq!(store::Store::load().is_pinned(&record.target), pinned);
    }
    assert!(store::Store::load().recent_apps.is_empty());
}

#[test]
fn aggregate_setting_cancel_and_empty_home() {
    let mut ui = Launcher::new();
    ui.click(700., 32.);
    let (_, pos) = rendered_text(&mut ui)
        .into_iter()
        .find(|(s, _)| s == "完整模式")
        .unwrap();
    ui.click(pos.x, pos.y);
    assert_eq!(ui.app.settings.home_mode, HomeMode::Aggregate);
    ui.press(Key::Escape);
    assert_eq!(ui.app.store.home_mode, HomeMode::List);
    ui.app.store.home_mode = HomeMode::Aggregate;
    assert!(
        rendered_text(&mut ui)
            .iter()
            .any(|(s, _)| s.contains("从这里启动"))
    );
}

#[test]
fn find_only_offers_official_download_when_everything_is_missing() {
    let mut ui = Launcher::new();
    ui.type_text("find");
    ui.press(Key::Enter);
    ui.type_text("private report");
    let download = |ui: &mut Launcher| {
        rendered_text(ui)
            .into_iter()
            .find(|(text, _)| text == "官网下载 Everything")
    };
    for state in [
        Files::Failed(everything::UNRESPONSIVE),
        Files::Ready(vec![]),
    ] {
        ui.app.files = state;
        assert!(download(&mut ui).is_none());
    }
    ui.app.files = Files::Failed(everything::UNAVAILABLE);
    let (_, pos) = download(&mut ui).expect("missing download button");
    let pointer = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    ui.frame(vec![Event::PointerMoved(pos)]);
    ui.frame(vec![pointer(true)]);
    let commands = ui.frame_commands(vec![pointer(false)]);
    assert!(
        matches!(commands.as_slice(), [egui::OutputCommand::OpenUrl(link)]
        if link.url == "https://www.voidtools.com/zh-cn/downloads/")
    );
    ui.press(Key::Enter);
    ui.assert_input("private report");
    assert!(matches!(ui.app.files, Files::Waiting { .. }));
    assert!(download(&mut ui).is_none());
}

#[test]
fn file_error_can_be_retried_and_results_do_not_survive_escape() {
    let mut ui = Launcher::new();
    ui.type_text("find");
    ui.press(Key::Enter);
    ui.type_text("report");
    ui.app.files = Files::Failed(everything::UNAVAILABLE);
    assert!(
        rendered_text(&mut ui)
            .iter()
            .any(|(s, _)| s == everything::UNAVAILABLE)
    );
    ui.press(Key::Enter);
    ui.assert_input("report");
    assert!(matches!(&ui.app.files, Files::Waiting {text,..} if text == "report"));
    ui.app.files = Files::Ready(vec![everything::Hit {
        name: "report.txt".into(),
        path: "C:\\docs".into(),
        ..Default::default()
    }]);
    ui.app.refresh();
    assert_eq!(ui.app.items[0].kind, Kind::File);
    ui.press(Key::Escape);
    ui.assert_input("");
    assert!(ui.app.items.is_empty());
    assert!(matches!(ui.app.files, Files::Idle));
    ui.press(Key::Escape);
    assert!(!ui.app.visible);
}
