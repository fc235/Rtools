#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app_drop;
mod calc;
mod file_ui;
mod files;
mod home;
mod hotkeys;
mod platform;
mod plugin_ui;
mod plugins;
mod results;
mod search;
mod selection_ui;
mod settings;
mod store;
mod theme;
mod translate;
mod update;

use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, TextureHandle, pos2, vec2};
use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat, TextWrapping};
use files::Files;
use global_hotkey::{GlobalHotKeyEvent, HotKeyState};
use platform::everything;
use platform::{icon, middle, selection, shell, tray, window};
use results::{Action, Item, Kind, Mode};
use search::Index;
use std::cell::OnceCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use store::{AppRecord, HomeMode};
use theme::{Palette, glyph};
use translate::Translation;

const WIDTH: f32 = 760.0;
const INPUT_H: f32 = 64.0;
const ROW_H: f32 = 54.0;
const MAX_VISIBLE: usize = 8;
const FOOTER_H: f32 = 34.0;
const RESUME_FOR: Duration = Duration::from_secs(30);
/// On macOS, keep a fixed-size transparent NSWindow with an outer shadow margin and
/// paint the dynamic-height rounded card on the GPU. This eliminates NSWindow resize
/// storms, upward AppKit origin jumps, and Metal CAMetalLayer swapchain stalls.
#[cfg(all(target_os = "macos", not(test)))]
const CARD_PAD: f32 = 20.0;
#[cfg(not(all(target_os = "macos", not(test))))]
const CARD_PAD: f32 = 0.0;
#[cfg(all(target_os = "macos", not(test)))]
const MACOS_WINDOW_H: f32 = 700.0;
#[cfg(target_os = "macos")]
const QUICK_SELECT_MOD: egui::Modifiers = egui::Modifiers::COMMAND;
#[cfg(not(target_os = "macos"))]
const QUICK_SELECT_MOD: egui::Modifiers = egui::Modifiers::ALT;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SelectionTarget {
    Panel,
    Translate,
}

/// Messages from global inputs and background workers.
enum Signal {
    Hotkey(u32, isize),
    Middle(isize),
    Activate,
    Tray(tray::Command),
    /// Selected text grabbed from another app (None if nothing was selected).
    Selection(
        selection::Capture,
        SelectionTarget,
        Option<selection::Selection>,
    ),
    Opened(Result<Option<AppRecord>, String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Apps,
    /// External selections are data, even when they look like launcher commands.
    Selection,
    Files,
    /// A committed value is editable, not a new command or application search.
    Result(Kind),
    Translate,
    Settings,
}

enum TrState {
    Loading,
    Done(Translation),
    Failed(String),
}

/// Loads shell icons on a COM thread and caches them as textures.
struct Icons {
    tx: mpsc::Sender<String>,
    rx: mpsc::Receiver<(String, Option<icon::Rgba>)>,
    /// None = loading or no icon.
    cache: HashMap<String, Option<TextureHandle>>,
}

impl Icons {
    fn spawn(ctx: &egui::Context) -> Self {
        let (tx, requests) = mpsc::channel::<String>();
        let (done, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _com = shell::init_com();
            for path in requests {
                let img = icon::file_icon(&path);
                if done.send((path, img)).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        Icons {
            tx,
            rx,
            cache: HashMap::new(),
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok((path, img)) = self.rx.try_recv() {
            let tex = img.map(|i| {
                let image =
                    egui::ColorImage::from_rgba_unmultiplied([i.width, i.height], &i.pixels);
                ctx.load_texture(format!("icon:{path}"), image, egui::TextureOptions::LINEAR)
            });
            self.cache.insert(path, tex);
        }
    }

    fn get(&mut self, path: &str) -> Option<TextureHandle> {
        if !self.cache.contains_key(path) {
            // Avoid keeping every file ever browsed in GPU memory.
            if self.cache.len() >= 384 {
                self.cache.clear();
            }
            self.cache.insert(path.to_string(), None);
            let _ = self.tx.send(path.to_string());
        }
        self.cache.get(path).cloned().flatten()
    }
}

struct App {
    palette: Palette,
    hwnd: isize,
    query: String,
    panel: selection_ui::Panel,
    deferred_input: Vec<egui::Event>,
    composing: bool,
    selected: usize,
    scroll_to_selected: bool,
    items: Vec<Item>,
    index: Option<Index>,
    index_rx: Option<mpsc::Receiver<Index>>,
    store: store::Store,
    plugins: plugins::Manager,
    plugin_task: Option<plugins::Task>,
    everything: OnceCell<everything::Client>,
    files: Files,
    file_options: files::Options,
    icons: Icons,
    view: View,
    tr_source: String,
    tr_state: TrState,
    tr_rx: Option<mpsc::Receiver<Result<Translation, String>>>,
    visible: bool,
    resume_until: Option<Instant>,
    drop_grace: Option<Instant>,
    had_focus: bool,
    shown_at: Instant,
    hotkey_retry_at: Instant,
    forced_focus: bool,
    focus_input: bool,
    placed: bool,
    signals: mpsc::Receiver<Signal>,
    sender: mpsc::Sender<Signal>,
    tray: Option<tray::Tray>,
    hotkeys: hotkeys::Hotkeys,
    middle: Option<mpsc::Sender<middle::Config>>,
    recent: Option<selection::Recent>,
    settings: settings::Draft,
    update: update::Check,
    show_label: String,
    translate_label: String,
    notice: Option<(String, Instant)>,
    last_height: f32,
    aggregate_expanded: bool,
}

fn spawn_indexer(ctx: &egui::Context, dirs: &[PathBuf]) -> mpsc::Receiver<Index> {
    let (tx, rx) = mpsc::channel();
    let ctx = ctx.clone();
    let dirs = dirs.to_owned();
    std::thread::spawn(move || {
        let _com = shell::init_com();
        let mut entries = search::shortcuts();
        // The PowerShell lookup takes much longer than local shortcut discovery.
        if tx.send(Index::new(entries.clone())).is_err() {
            return;
        }
        ctx.request_repaint();
        search::include_local(&mut entries, &dirs);
        if tx.send(Index::new(entries.clone())).is_err() {
            return;
        }
        ctx.request_repaint();
        search::include_discovered(&mut entries);
        if tx.send(Index::new(entries.clone())).is_err() {
            return;
        }
        ctx.request_repaint();
        search::include_store_apps(&mut entries);
        let _ = tx.send(Index::new(entries));
        drop(tx);
        ctx.request_repaint();
    });
    rx
}

fn hwnd_of(cc: &eframe::CreationContext<'_>) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        Ok(RawWindowHandle::AppKit(h)) => h.ns_view.as_ptr() as isize,
        _ => 0,
    }
}

fn input_id() -> egui::Id {
    egui::Id::unique("query_input")
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        let palette = if window::prefers_light_theme() {
            Palette::light()
        } else {
            Palette::dark()
        };
        let mut app = Self::launcher(&ctx, palette);
        let hwnd = hwnd_of(cc);
        window::style(
            hwnd,
            if palette.dark {
                0x0046_3E3C
            } else {
                0x00DE_D8D6
            },
        );

        app.hwnd = hwnd;
        app.store = store::Store::load();
        app.sync_tray(&ctx);
        if !app.store.app_files.is_empty() {
            app.sync_app_files();
        }
        app.plugins.root = store::directory().map(|dir| dir.join("plugins"));
        app.plugins.reload(&ctx);
        app.index_rx = Some(spawn_indexer(&ctx, &app.store.app_dirs));
        app.hotkeys = hotkeys::Hotkeys::start(&app.store.shortcuts);
        app.update_labels();
        let tx = app.sender.clone();
        let handler_ctx = ctx.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            if e.state == HotKeyState::Pressed {
                let _ = tx.send(Signal::Hotkey(e.id, window::foreground()));
                handler_ctx.request_repaint();
            }
        }));
        let tx = app.sender.clone();
        let recent = selection::Recent::start();
        app.recent = Some(recent.clone());
        app.middle = Some(middle::listen(
            middle::Config {
                delay: app.store.shortcuts.middle_delay(),
                translate: app.hotkeys.active.translate.is_some(),
            },
            recent,
            move |window| {
                let _ = tx.send(Signal::Middle(window));
                ctx.request_repaint();
            },
        ));
        app
    }

    fn launcher(ctx: &egui::Context, palette: Palette) -> Self {
        theme::install_fonts(ctx);
        theme::apply(ctx, &palette);
        let (sender, signals) = mpsc::channel();
        App {
            palette,
            hwnd: 0,
            query: String::new(),
            panel: Default::default(),
            deferred_input: Vec::new(),
            composing: false,
            selected: 0,
            scroll_to_selected: false,
            items: Vec::new(),
            index: None,
            index_rx: None,
            store: store::Store::default(),
            plugins: Default::default(),
            plugin_task: None,
            everything: OnceCell::new(),
            files: Files::Idle,
            file_options: Default::default(),
            icons: Icons::spawn(ctx),
            view: View::Apps,
            tr_source: String::new(),
            tr_state: TrState::Loading,
            tr_rx: None,
            visible: true,
            resume_until: None,
            drop_grace: None,
            had_focus: false,
            shown_at: Instant::now(),
            hotkey_retry_at: Instant::now(),
            forced_focus: false,
            focus_input: true,
            placed: false,
            signals,
            sender,
            tray: None,
            hotkeys: Default::default(),
            middle: None,
            recent: None,
            settings: Default::default(),
            update: Default::default(),
            show_label: String::new(),
            translate_label: String::new(),
            notice: None,
            last_height: 0.0,
            aggregate_expanded: false,
        }
    }

    fn hwnd(&self) -> isize {
        self.hwnd
    }

    fn sync_tray(&mut self, ctx: &egui::Context) {
        if !self.store.show_tray_icon {
            self.tray = None;
        } else if self.tray.is_none() && self.hwnd != 0 {
            let tx = self.sender.clone();
            let ctx = ctx.clone();
            self.tray = tray::Tray::show(self.hwnd(), move |command| {
                let _ = tx.send(Signal::Tray(command));
                ctx.request_repaint();
            });
        }
    }

    fn notify(&mut self, msg: impl Into<String>) {
        self.notice = Some((msg.into(), Instant::now()));
    }

    fn plugin_query(&self) -> bool {
        self.view == View::Apps && matches!(results::parse_mode(&self.query), Mode::Plugin(_))
    }

    fn sync_app_files(&mut self) {
        self.index
            .get_or_insert_with(|| Index::new(Vec::new()))
            .set_app_files(&self.store.app_files);
        self.refresh();
    }

    /// Called only after a successful save. Individual files work immediately;
    /// only changes to the folder list require scanning those directories.
    fn apply_store(&mut self, ctx: &egui::Context, next: store::Store) -> bool {
        let files_changed = self.store.app_files != next.app_files;
        let dirs_changed = self.store.app_dirs != next.app_dirs;
        self.store = next;
        if files_changed {
            self.sync_app_files();
        }
        if dirs_changed {
            self.index_rx = Some(spawn_indexer(ctx, &self.store.app_dirs));
        }
        dirs_changed
    }

    fn refresh(&mut self) {
        let items = match self.view {
            View::Apps | View::Selection
                if self.plugin_task.is_some()
                    || (self.plugins.loading() && self.plugin_query()) =>
            {
                Vec::new()
            }
            View::Selection if self.panel.clipboard.is_some() => Vec::new(),
            View::Selection => results::selection_items(
                &self.panel.text,
                &self.query,
                &self.plugins.catalog,
                &self.store,
            ),
            View::Apps => results::build(
                &self.query,
                self.index.as_ref(),
                &self.store,
                &self.plugins.catalog,
            ),
            View::Files => results::file_items(self.files.hits(), self.file_options.sort),
            View::Result(_) | View::Translate | View::Settings => Vec::new(),
        };
        if self.view == View::Selection {
            // Changing the source doesn't reorder the filtered actions. Keep
            // the chosen row while a read, an empty editor or a running plugin
            // hides it. Row zero could send the text to online translation.
            if !items.is_empty() && self.selected >= items.len() {
                self.selected = 0;
            }
        } else if self.selected != 0 {
            self.selected = self
                .items
                .get(self.selected)
                .and_then(|old| items.iter().position(|item| item.action == old.action))
                .unwrap_or_default();
        }
        self.items = items;
    }

    fn on_query_changed(&mut self) {
        self.selected = 0;
        self.refresh_actions();
    }

    fn refresh_actions(&mut self) {
        self.panel.clipboard = None;
        self.plugin_task = None;
        self.scroll_to_selected = true;
        self.files = if self.view == View::Files {
            Files::for_query(&self.query, self.file_options)
        } else {
            self.file_options = Default::default();
            Files::Idle
        };
        self.refresh();
    }

    fn set_query(&mut self, ctx: &egui::Context, view: View, q: String) {
        if !matches!(view, View::Selection | View::Files) {
            self.panel.reset(ctx);
        }
        self.view = view;
        self.query = q;
        self.on_query_changed();
        self.focus_input = true;
        // Put the caret at the end instead of the start.
        let id = input_id();
        let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(CCursorRange::one(CCursor::new(
                self.query.chars().count(),
            ))));
        egui::TextEdit::store_state(ctx, id, state);
        ctx.request_repaint();
    }

    /// Centers the window horizontally on the monitor under the cursor, a bit above the middle.
    fn place(&self, ctx: &egui::Context) {
        let ppp = ctx
            .input(|i| i.viewport().native_pixels_per_point)
            .unwrap_or(1.0);
        if let Some((x, y)) = window::window_position(WIDTH, ppp) {
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos2(
                x - CARD_PAD,
                y - CARD_PAD,
            )));
        }
    }

    fn show(&mut self, ctx: &egui::Context) {
        if !self.visible {
            self.place(ctx);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        #[cfg(target_os = "macos")]
        if self.hwnd != 0 {
            window::force_foreground(self.hwnd());
        }
        self.visible = true;
        self.resume_until = None;
        self.drop_grace = None;
        self.had_focus = false;
        self.forced_focus = false;
        self.shown_at = Instant::now();
        self.focus_input = true;
        self.refresh();
        ctx.request_repaint();
        ctx.request_repaint_after(Duration::from_millis(120));
    }

    fn reset_session(&mut self, ctx: &egui::Context) {
        self.resume_until = None;
        self.aggregate_expanded = false;
        self.settings = settings::Draft::default();
        self.tr_rx = None;
        self.tr_state = TrState::Loading;
        self.tr_source.clear();
        self.notice = None;
        egui::TextEdit::store_state(ctx, input_id(), Default::default());
        self.set_query(ctx, View::Apps, String::new());
    }

    fn conceal(&mut self, ctx: &egui::Context) {
        self.panel.clipboard = None;
        self.deferred_input.clear();
        self.composing = false;
        self.visible = false;
        self.drop_grace = None;
        self.had_focus = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        if self.hwnd != 0 {
            window::deactivate(self.hwnd);
        }
    }

    /// Only losing focus is resumable. Esc, executing an action and manually
    /// toggling the window off always start a fresh session next time.
    fn hide(&mut self, ctx: &egui::Context) {
        self.reset_session(ctx);
        self.conceal(ctx);
    }

    fn hide_on_blur(&mut self, ctx: &egui::Context) {
        self.settings.recording = None;
        // Never run a plugin in the background or replay it on restore. A
        // completed result, like a translation, can be kept in memory as-is.
        if self
            .plugin_task
            .as_ref()
            .is_some_and(|task| task.result.is_none())
        {
            self.plugin_task = None;
        }
        self.resume_until = Some(Instant::now() + RESUME_FOR);
        ctx.request_repaint_after(RESUME_FOR);
        self.conceal(ctx);
    }

    fn start_translation(&mut self, ctx: &egui::Context, text: String) {
        self.panel.clipboard = None;
        if self.view == View::Selection {
            self.panel.remember_filter(&self.query);
        }
        self.plugin_task = None;
        self.view = View::Translate;
        self.deferred_input.clear();
        self.files = Files::Idle;
        self.file_options = Default::default();
        self.tr_source = text.clone();
        self.tr_state = TrState::Loading;
        self.notice = None;
        ctx.request_repaint();
        let (tx, rx) = mpsc::channel();
        self.tr_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(translate::translate(&text));
            ctx.request_repaint();
        });
    }

    fn back_to_search(&mut self, ctx: &egui::Context) {
        self.tr_rx = None;
        if self.return_to_panel(ctx) {
            return;
        }
        let q = format!(
            "fy {}",
            self.tr_source
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        );
        self.set_query(ctx, View::Apps, q);
    }

    fn run(&mut self, ctx: &egui::Context, item: Item, reveal: bool) {
        match item.action {
            Action::Launch(target) | Action::OpenUrl(target) => {
                let show_location =
                    reveal && !target.starts_with("shell:") && item.kind != Kind::Web;
                let record = item.kind == Kind::App && !show_location;
                let tx = self.sender.clone();
                let repaint = ctx.clone();
                std::thread::spawn(move || {
                    let _com = shell::init_com();
                    let result = if show_location {
                        shell::reveal(&target)
                    } else {
                        shell::open(&target)
                    };
                    let _ = tx.send(Signal::Opened(result.map(|()| {
                        record.then_some(AppRecord {
                            name: item.title,
                            target,
                        })
                    })));
                    repaint.request_repaint();
                });
                if self.view == View::Files {
                    self.hide_on_blur(ctx);
                } else {
                    self.hide(ctx);
                }
            }
            Action::Find => {
                let query = if self.view == View::Selection {
                    self.panel.remember_filter(&self.query);
                    self.panel.text.lines().collect::<Vec<_>>().join(" ")
                } else {
                    String::new()
                };
                self.set_query(ctx, View::Files, query);
            }
            Action::UseResult(answer) => self.set_query(ctx, View::Result(Kind::Calc), answer),
            Action::Translate(text) => self.start_translation(ctx, text),
            Action::Settings => self.open_settings(ctx),
            Action::CheckUpdate => {
                self.open_settings(ctx);
                self.update.start(ctx);
            }
            Action::Plugins => {
                self.open_settings(ctx);
                self.settings.page = settings::Page::PluginsOnly;
            }
            Action::CompletePlugin(command) => self.set_query(ctx, View::Apps, command),
            Action::PreviewClipboard(command) => {
                self.panel.reset(ctx);
                self.panel.editing = true;
                self.set_query(ctx, View::Selection, command);
                self.preview_clipboard(ctx);
            }
            Action::RunPlugin { id, keyword, input } => {
                self.panel.editing = false;
                match self.plugins.catalog.start(
                    ctx,
                    &self.store.enabled_plugins,
                    &id,
                    keyword,
                    input,
                ) {
                    Ok(task) => {
                        self.plugin_task = Some(task);
                        self.items.clear();
                        self.notice = None;
                    }
                    Err(e) => self.notify(e),
                }
                ctx.request_repaint();
            }
            Action::Reindex => {
                self.index_rx = Some(spawn_indexer(ctx, &self.store.app_dirs));
                self.notify("正在重建应用索引…");
                self.set_query(ctx, View::Apps, String::new());
            }
            Action::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }

    fn translate_own(&mut self, ctx: &egui::Context) {
        let text = match self.view {
            View::Translate | View::Settings => return,
            View::Selection => &self.panel.text,
            View::Files | View::Result(_) => self.query.trim(),
            View::Apps => match results::parse_mode(&self.query) {
                Mode::Plugin(_) => return,
                Mode::Translate(t) | Mode::Apps(t) | Mode::Calc(t) | Mode::Web(_, t) => t,
            },
        };
        if !text.is_empty() {
            self.start_translation(ctx, text.to_owned());
        }
    }

    fn capture_selection(&self, ctx: &egui::Context, foreground: isize, target: SelectionTarget) {
        if foreground == 0 || window::is_self(self.hwnd, foreground) {
            return;
        }
        let Some(capture) = selection::Capture::begin(foreground) else {
            return;
        };
        let tx = self.sender.clone();
        let ctx = ctx.clone();
        let hwnd = self.hwnd;
        let recent = self.recent.clone();
        std::thread::spawn(move || {
            let text = capture.read(hwnd, recent.as_ref());
            let _ = tx.send(Signal::Selection(capture, target, text));
            ctx.request_repaint();
        });
    }

    fn show_capture(
        &mut self,
        ctx: &egui::Context,
        target: SelectionTarget,
        result: Option<selection::Selection>,
    ) {
        match result {
            Some(selection::Selection::Item(text)) => {
                self.show_selection(ctx, SelectionTarget::Panel, Some(text));
                self.panel.editing = true;
                self.notify("只读到整项，请在备选区选出需要的文字");
            }
            Some(selection::Selection::Preview(text)) => {
                self.show_selection(ctx, SelectionTarget::Panel, Some(text));
                self.notify("已恢复文字，请核对后再执行");
            }
            Some(selection::Selection::Live(text)) => self.show_selection(ctx, target, Some(text)),
            None => self.show_selection(ctx, target, None),
        }
    }

    fn show_selection(
        &mut self,
        ctx: &egui::Context,
        target: SelectionTarget,
        text: Option<String>,
    ) {
        self.reset_session(ctx);
        match (target, text) {
            (SelectionTarget::Panel, text) => {
                if text.is_none() {
                    self.notify("未读取到选中内容，可直接输入或粘贴");
                }
                self.panel.text = text.unwrap_or_default();
                self.panel.editing = self.panel.text.is_empty();
                self.set_query(ctx, View::Selection, String::new());
            }
            (SelectionTarget::Translate, Some(text)) => self.start_translation(ctx, text),
            (SelectionTarget::Translate, None) => {
                self.set_query(ctx, View::Apps, "fy ".into());
                self.notify("没有获取到选中的文字，可以直接输入要翻译的内容");
            }
        }
        self.show(ctx);
    }

    fn handle_signals(&mut self, ctx: &egui::Context) {
        // Check before processing activation too: a hidden viewport may not
        // have received its timer repaint, e.g. while the PC was asleep.
        if let Some(until) = self.resume_until {
            let remaining = until.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.reset_session(ctx);
            } else {
                ctx.request_repaint_after(remaining);
            }
        }
        while let Ok(sig) = self.signals.try_recv() {
            match sig {
                Signal::Hotkey(id, foreground) => {
                    let Some(key) = self.hotkeys.active.key(id) else {
                        continue;
                    };
                    if self.visible
                        && self.view == View::Settings
                        && self.settings.recording.is_some()
                    {
                        self.settings.record(Ok(key));
                    } else if Some(key) == self.hotkeys.active.show {
                        if self.visible && window::is_self(self.hwnd, foreground) {
                            self.hide(ctx);
                        } else {
                            self.show(ctx);
                        }
                    } else if window::is_self(self.hwnd, foreground) {
                        self.translate_own(ctx);
                    } else {
                        self.capture_selection(ctx, foreground, SelectionTarget::Translate);
                    }
                }
                Signal::Middle(foreground) => {
                    if self.store.shortcuts.middle_panel {
                        self.capture_selection(ctx, foreground, SelectionTarget::Panel);
                    }
                }
                Signal::Activate | Signal::Tray(tray::Command::Show) => self.show(ctx),
                Signal::Tray(command @ (tray::Command::Settings | tray::Command::CheckUpdate)) => {
                    self.show(ctx);
                    if self.view == View::Settings {
                        self.settings.page = settings::Page::General;
                    } else {
                        self.open_settings(ctx);
                    }
                    if matches!(command, tray::Command::CheckUpdate) {
                        self.update.start(ctx);
                    }
                }
                Signal::Tray(tray::Command::Quit) => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                Signal::Tray(tray::Command::TaskbarCreated) => {
                    self.tray = None;
                    self.sync_tray(ctx);
                }
                Signal::Selection(capture, target, text) => {
                    if (target == SelectionTarget::Translate || self.store.shortcuts.middle_panel)
                        && capture.is_current()
                    {
                        self.show_capture(ctx, target, text);
                    }
                }
                Signal::Opened(Ok(Some(record))) => {
                    self.store.record_launch(record);
                    if let Err(error) = self.store.save() {
                        self.notify(error);
                    }
                }
                Signal::Opened(Ok(None)) => {}
                Signal::Opened(Err(msg)) => {
                    self.notify(msg);
                    if !self.visible {
                        self.show(ctx);
                    }
                }
            }
        }
    }

    fn poll_workers(&mut self, ctx: &egui::Context) {
        self.update.poll();
        let now = Instant::now();
        let needs_tray = self.store.show_tray_icon && self.hwnd != 0 && self.tray.is_none();
        let needs_hotkey = self.hotkeys.needs_retry(&self.store.shortcuts);
        if (needs_tray || needs_hotkey) && now >= self.hotkey_retry_at {
            self.hotkey_retry_at = now + Duration::from_secs(1);
            // Explorer may not have created its notification area at login yet.
            self.sync_tray(ctx);
            if self.hotkeys.retry(&self.store.shortcuts) {
                self.update_labels();
                if let Some(middle) = &self.middle {
                    let _ = middle.send(middle::Config {
                        delay: self.store.shortcuts.middle_delay(),
                        translate: self.hotkeys.active.translate.is_some(),
                    });
                }
            }
            if (self.store.show_tray_icon && self.hwnd != 0 && self.tray.is_none())
                || self.hotkeys.needs_retry(&self.store.shortcuts)
            {
                ctx.request_repaint_after(Duration::from_secs(1));
            }
        }
        if self.plugins.poll() && (self.plugin_query() || self.view == View::Selection) {
            self.refresh();
        }
        if let Some(task) = &mut self.plugin_task {
            task.poll();
        }
        if let Some(rx) = &self.index_rx {
            let mut changed = false;
            let mut done = false;
            loop {
                match rx.try_recv() {
                    Ok(index) => {
                        self.index = Some(index);
                        changed = true;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        done = true;
                        break;
                    }
                }
            }
            if done {
                self.index_rx = None;
                if self
                    .notice
                    .as_ref()
                    .is_some_and(|(msg, _)| msg == "正在重建应用索引…")
                {
                    self.notify(format!(
                        "索引完成，共 {} 个应用",
                        self.index.as_ref().map_or(0, Index::len)
                    ));
                }
            }
            if changed {
                self.sync_app_files();
            }
        }

        if self.files.pending()
            && self
                .files
                .poll(self.everything.get_or_init(everything::Client::spawn), ctx)
        {
            self.refresh();
        }

        if let Some(res) = self.tr_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.tr_rx = None;
            self.tr_state = match res {
                Ok(t) => TrState::Done(t),
                Err(e) => TrState::Failed(e),
            };
        }

        self.icons.poll(ctx);

        if let Some((_, at)) = &self.notice {
            let left = Duration::from_secs(4).saturating_sub(at.elapsed());
            if left.is_zero() {
                self.notice = None;
            } else {
                ctx.request_repaint_after(left);
            }
        }
    }
}

fn plain_space(event: &egui::Event) -> bool {
    matches!(event, egui::Event::Key {key: egui::Key::Space, pressed: true, repeat: false, modifiers, ..} if modifiers.is_none())
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        use egui::Event;
        if self.view == View::Settings && self.visible && input.focused {
            self.settings.handle_keys(input);
        }
        if !input.focused || !self.visible || matches!(self.view, View::Translate | View::Settings)
        {
            self.deferred_input.clear();
            self.composing = false;
            return;
        }
        // TextEdit consumes a whole frame at once. Give Enter a chance to replace
        // the input before processing any keystrokes that followed it in that frame.
        if !self.deferred_input.is_empty() {
            input.events.splice(..0, self.deferred_input.drain(..));
        }
        if let Some(i) = input.events.iter().position(|e| {
            matches!(
                e,
                Event::Key {
                    key: egui::Key::Enter,
                    pressed: true,
                    ..
                }
            )
        }) && input.events[i + 1..].iter().any(|e| {
            matches!(
                e,
                Event::Text(_) | Event::Paste(_) | Event::Ime(_) | Event::Key { pressed: true, .. }
            )
        }) {
            self.deferred_input = input.events.split_off(i + 1);
            ctx.request_repaint();
        }
        let mut ime = self.composing;
        for event in &input.events {
            if let Event::Ime(event) = event {
                ime = true;
                self.composing =
                    matches!(event, egui::ImeEvent::Preedit { text, .. } if !text.is_empty());
            }
        }
        // Resolve typed characters before deciding whether Space means "open" or
        // is part of the text (e.g. the first space in "fy hello").
        if self.view == View::Apps
            && !ime
            && let Some(i) = input.events.iter().position(plain_space)
            && input.events[..i].iter().any(|e| {
                matches!(
                    e,
                    Event::Text(_)
                        | Event::Paste(_)
                        | Event::Cut
                        | Event::Key { pressed: true, .. }
                )
            })
        {
            let mut rest = input.events.split_off(i);
            rest.append(&mut self.deferred_input);
            self.deferred_input = rest;
            ctx.request_repaint();
        }
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.placed {
            self.placed = true;
            self.place(ctx);
        }
        self.handle_signals(ctx);
        self.poll_workers(ctx);

        self.handle_drops(ctx);
        match ctx.input(|i| i.viewport().focused) {
            Some(true) if self.visible => {
                self.had_focus = true;
                self.drop_grace = None;
            }
            Some(false) if self.visible && self.had_focus => {
                let dragging = (self.hwnd != 0 && window::primary_down())
                    || ctx.input(|i| !i.raw.hovered_files.is_empty());
                self.on_focus_lost(ctx, dragging);
            }
            _ => {}
        }
        // If Windows refused to hand us focus (e.g. after copying a selection), insist once.
        if self.visible
            && !self.had_focus
            && !self.forced_focus
            && self.shown_at.elapsed() > Duration::from_millis(100)
            && !window::primary_down()
        {
            self.forced_focus = true;
            window::force_foreground(self.hwnd());
        }
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        if CARD_PAD > 0.0 {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            visuals.window_fill.to_normalized_gamma_f32()
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if !self.visible {
            return;
        }
        let ctx = ui.ctx().clone();
        if self.view != View::Settings
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Comma))
        {
            self.open_settings(&ctx);
        }
        let full = ui.max_rect();
        let card_area = if CARD_PAD > 0.0 {
            Rect::from_min_size(
                full.min + vec2(CARD_PAD, CARD_PAD),
                vec2(WIDTH, (full.height() - CARD_PAD * 2.0).max(INPUT_H)),
            )
        } else {
            full
        };
        let bg_slots = if CARD_PAD > 0.0 {
            Some((
                ui.painter().add(egui::Shape::Noop),
                ui.painter().add(egui::Shape::Noop),
            ))
        } else {
            ui.painter().rect_filled(full, 0.0, self.palette.card);
            None
        };
        let content = ui.scope_builder(egui::UiBuilder::new().max_rect(card_area), |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            match self.view {
                View::Apps | View::Selection | View::Files | View::Result(_) => {
                    self.search_view(ui, &ctx)
                }
                View::Translate => self.translate_view(ui, &ctx),
                View::Settings => self.settings_view(ui, &ctx),
            }
        });
        // Consume the opening keystroke before making preview actions available.
        self.poll_clipboard(&ctx);
        // Fit the window (or macOS card) to its content.
        let h = content.response.rect.height().ceil().max(INPUT_H);
        // Keep the old result-list height while a file query or sort change is
        // waiting for Everything/Spotlight. The old rows are no longer actionable,
        // but shrinking the panel for one frame makes the window jump before the
        // replacement results arrive. Once the reply is ready, fit normally.
        let hold_file_height =
            self.view == View::Files && self.files.pending() && self.last_height > h;
        let card_h = if hold_file_height {
            self.last_height
        } else {
            h
        };
        let card_rect = if CARD_PAD > 0.0 {
            Rect::from_min_size(card_area.min, vec2(WIDTH, card_h))
        } else {
            full
        };
        if let Some((shadow_idx, card_idx)) = bg_slots {
            let shadow = egui::Shadow {
                offset: [0, 6],
                blur: 18,
                spread: 0,
                color: if self.palette.dark {
                    Color32::from_black_alpha(120)
                } else {
                    Color32::from_black_alpha(52)
                },
            };
            ui.painter()
                .set(shadow_idx, shadow.as_shape(card_rect, 12.0));
            let border = if self.palette.dark {
                Color32::from_rgb(0x3C, 0x3E, 0x46)
            } else {
                Color32::from_rgb(0xD6, 0xD8, 0xDE)
            };
            ui.painter().set(
                card_idx,
                egui::epaint::RectShape::new(
                    card_rect,
                    12.0,
                    self.palette.card,
                    egui::Stroke::new(1.0, border),
                    egui::StrokeKind::Outside,
                ),
            );
            if ctx.input(|i| {
                i.pointer.primary_pressed()
                    && i.pointer
                        .interact_pos()
                        .is_some_and(|pos| !card_rect.contains(pos))
            }) {
                self.hide_on_blur(&ctx);
            }
        }
        self.paint_drop_target(ui, card_rect);
        if self.visible
            && content.response.rect.height() > 0.0
            && (h - self.last_height).abs() > 0.5
            && !hold_file_height
        {
            self.last_height = h;
            if CARD_PAD == 0.0 {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(vec2(WIDTH, h)));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Search view

impl App {
    fn space_opens_app(&self) -> bool {
        let q = self.query.trim();
        self.view == View::Apps
            && self
                .items
                .get(self.selected)
                .is_some_and(|i| i.kind == Kind::App)
            && !q.chars().all(|c| c.is_ascii_digit() || c == '.')
            && search::local_path(q).is_none()
            && matches!(
                results::parse_mode(&format!("{} ", self.query)),
                Mode::Apps(_)
            )
    }

    fn search_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        const DIGITS: [egui::Key; 9] = [
            egui::Key::Num1,
            egui::Key::Num2,
            egui::Key::Num3,
            egui::Key::Num4,
            egui::Key::Num5,
            egui::Key::Num6,
            egui::Key::Num7,
            egui::Key::Num8,
            egui::Key::Num9,
        ];
        let p = self.palette;
        let none = egui::Modifiers::NONE;
        let editing = self.view == View::Selection && self.panel.editing;
        let composing = self.view == View::Selection
            && (self.composing
                || ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Ime(_)))));
        let (esc, enter, ctrl_enter, up, down, tab) = ctx.input_mut(|i| {
            if composing {
                return (false, false, false, false, false, false);
            }
            // A held shortcut must not advance from completion to preview to execution.
            if self.plugin_query() || (self.view == View::Selection && !editing) {
                i.events.retain(|e| {
                    !matches!(
                        e,
                        egui::Event::Key {
                            key,
                            modifiers,
                            pressed: true,
                            repeat: true,
                            ..
                        } if *key == egui::Key::Enter
                            || ((if cfg!(target_os = "macos") {
                                modifiers.command
                            } else {
                                modifiers.alt
                            }) && DIGITS.contains(key))
                    )
                });
            }
            let newline = editing && i.events.iter().any(|event| {
                matches!(event, egui::Event::Key { key: egui::Key::Enter, modifiers, pressed: true, .. } if modifiers.shift)
            });
            (
                i.consume_key(none, egui::Key::Escape),
                !newline && i.consume_key(none, egui::Key::Enter),
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter),
                !editing && i.consume_key(none, egui::Key::ArrowUp),
                !editing && i.consume_key(none, egui::Key::ArrowDown),
                i.consume_key(none, egui::Key::Tab),
            )
        });
        let finish_edit =
            editing && (enter || ctrl_enter || tab || (esc && !self.panel.text.is_empty()));
        if esc && !finish_edit {
            if self.plugin_task.is_some() {
                self.notice = None;
                self.refresh_actions();
                self.focus_input = true;
            } else if self.view == View::Selection && !self.query.is_empty() {
                self.set_query(ctx, View::Selection, String::new());
            } else if self.view == View::Files && self.panel.can_return() {
                self.return_to_panel(ctx);
            } else {
                if self.view == View::Apps && self.query.is_empty() {
                    self.hide(ctx);
                    return;
                }
                self.notice = None;
                self.set_query(ctx, View::Apps, String::new());
            }
        }
        let n = self.items.len();
        if n > 0 && (down || (tab && !editing)) {
            self.selected = (self.selected + 1) % n;
            self.scroll_to_selected = true;
        }
        if n > 0 && up {
            self.selected = (self.selected + n - 1) % n;
            self.scroll_to_selected = true;
        }
        // Handle a physical key before TextEdit sees the paired Text(" ") and
        // resets the selection. Pasting, IME candidate picking and Shift+Space
        // remain ordinary text input, as does editing in the middle of a name.
        if !self.composing
            && ctx.input(|i| {
                i.focused
                    && i.events.iter().any(plain_space)
                    && !i.events.iter().any(|e| matches!(e, egui::Event::Ime(_)))
            })
            && self.space_opens_app()
            && ctx.memory(|m| m.has_focus(input_id()))
            && egui::TextEdit::load_state(ctx, input_id())
                .and_then(|s| s.cursor.char_range())
                .is_some_and(|r| r.is_empty() && r.primary.index.0 == self.query.chars().count())
        {
            self.run(ctx, self.items[self.selected].clone(), false);
            return;
        }
        let mut chosen = None;
        for (i, key) in DIGITS.into_iter().enumerate() {
            if !editing
                && !composing
                && ctx.input_mut(|inp| inp.consume_key(QUICK_SELECT_MOD, key))
            {
                chosen = Some((i, false));
            }
        }

        // Search bar.
        let w = ui.available_width();
        let (bar, _) = ui.allocate_exact_size(vec2(w, INPUT_H), Sense::hover());
        let painter = ui.painter().clone();
        let (symbol, hint) = match self.view {
            View::Files => (glyph::FOLDER, "输入文件名、路径，或选择分类浏览"),
            View::Selection => (glyph::SEARCH, "筛选操作或插件"),
            View::Result(kind) => (kind.glyph(), ""),
            View::Apps if self.plugin_query() => (glyph::PLUGIN, ""),
            _ => (glyph::SEARCH, "搜索应用或输入算式"),
        };
        painter.text(
            pos2(bar.left() + 31.0, bar.center().y),
            Align2::CENTER_CENTER,
            symbol,
            theme::icon_font(20.0),
            p.accent,
        );
        let badge_w = self.draw_badge(ui, bar);
        let settings_badge =
            self.view == View::Apps && matches!(results::parse_mode(&self.query), Mode::Apps(_));
        if settings_badge {
            let badge = Rect::from_center_size(
                pos2(bar.right() - 22. - badge_w / 2., bar.center().y),
                vec2(badge_w, 30.),
            );
            let settings = ui
                .interact(badge, egui::Id::unique("badge_settings"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(if cfg!(target_os = "macos") {
                    "设置  Cmd+,"
                } else {
                    "设置  Ctrl+,"
                });
            settings.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "设置"));
            if settings.clicked() {
                self.open_settings(ctx);
                return;
            }
        }
        let edit_rect = Rect::from_min_max(
            pos2(bar.left() + 58.0, bar.top()),
            pos2(bar.right() - badge_w - 24.0, bar.bottom()),
        );
        let hint = egui::RichText::new(hint).size(18.0).color(p.faint);
        let edit = ui
            .scope_builder(
                egui::UiBuilder::new().max_rect(edit_rect).layout(
                    egui::Layout::centered_and_justified(egui::Direction::TopDown),
                ),
                |ui| {
                    egui::TextEdit::singleline(&mut self.query)
                        .id(input_id())
                        .char_limit(if self.view == View::Files {
                            selection::MAX_CHARS
                        } else {
                            translate::MAX_CHARS + 4
                        })
                        .font(FontId::proportional(21.0))
                        .text_color(p.text)
                        .hint_text(hint)
                        .frame(egui::Frame::NONE)
                        .align(Align2::LEFT_CENTER)
                        .desired_width(f32::INFINITY)
                        .show(ui)
                },
            )
            .inner;
        let input = edit.response.response;
        // Leave space past the last glyph to start a backwards selection.
        panel_drag(
            ui,
            "icon",
            Rect::from_min_max(bar.min, edit_rect.left_bottom()),
        );
        if !self.composing && !editing {
            let start = if self.query.is_empty() {
                edit_rect.left()
            } else {
                edit.galley_pos.x + edit.galley.size().x + 16.
            };
            let end = if settings_badge {
                edit_rect.right()
            } else {
                bar.right()
            };
            panel_drag(
                ui,
                "bar",
                Rect::from_min_max(pos2(start, bar.top()), pos2(end, bar.bottom())),
            );
        }
        if editing && (input.clicked() || input.is_pointer_button_down_on()) {
            self.panel.editing = false;
        }
        if !self.panel.editing && (self.focus_input || !input.has_focus()) {
            input.request_focus();
            self.focus_input = false;
        }
        if input.changed() {
            self.notice = None;
            if matches!(self.view, View::Result(_)) {
                self.view = View::Apps;
            }
            self.on_query_changed();
            ctx.request_repaint();
        }
        if self.plugin_task.is_some() {
            self.plugin_output(ui, ctx, enter, ctrl_enter);
            return;
        }
        if self.view == View::Selection {
            self.selection_source(ui, ctx);
            // Let the editor consume any text delivered in the same frame as Enter.
            if finish_edit {
                self.panel.editing = false;
                input.request_focus();
                ctx.request_repaint();
            }
        }
        if self.view == View::Files && file_ui::toolbar(ui, &p, &mut self.file_options) {
            self.on_query_changed();
            input.request_focus();
            ctx.request_repaint();
        }
        if self.view == View::Apps
            && self.query.trim().is_empty()
            && self.store.home_mode == HomeMode::Aggregate
        {
            self.aggregate_view(ui, ctx);
            return;
        }
        if (self.view != View::Selection
            && self.query.trim().is_empty()
            && matches!(self.files, Files::Idle))
            || (self.view == View::Selection && self.panel.text.trim().is_empty())
            || matches!(self.view, View::Result(_))
        {
            if self.notice.is_some() || self.view == View::Selection {
                self.draw_search_footer(ui);
            }
            return;
        }
        if self.view == View::Apps
            && self.items.is_empty()
            && matches!(results::parse_mode(&self.query), Mode::Calc(s) if s.ends_with(calc::OPERATORS))
        {
            return; // The user is still entering the next operand.
        }
        // The last typed character and Enter can arrive together. Use the updated selection.
        if enter && matches!(self.files, Files::Failed(_)) {
            self.on_query_changed();
            ctx.request_repaint();
        } else if !editing && (enter || ctrl_enter) {
            chosen = Some((self.selected, ctrl_enter));
        }
        divider(ui, &p);
        if !self.items.is_empty() {
            let mut hovered = None;
            let scroll_to = std::mem::take(&mut self.scroll_to_selected);
            ui.add_space(6.0);
            egui::ScrollArea::vertical()
                .id_salt("results")
                .max_height(if self.panel.editing {
                    5. * ROW_H
                } else {
                    MAX_VISIBLE as f32 * ROW_H
                })
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (i, item) in self.items.iter().enumerate() {
                        let selected = i == self.selected;
                        let resp = draw_row(ui, &p, item, i, selected, &mut self.icons);
                        if resp.hovered() && ui.input(|inp| inp.pointer.delta() != egui::Vec2::ZERO)
                        {
                            hovered = Some(i);
                        }
                        if resp.clicked() {
                            chosen = Some((i, ui.input(|inp| inp.modifiers.command)));
                        }
                        if selected && scroll_to {
                            resp.scroll_to_me(None);
                        }
                    }
                });
            ui.add_space(6.0);
            if let Some(i) = hovered {
                self.selected = i;
            }
        } else {
            self.draw_empty(ui);
        }

        self.draw_search_footer(ui);

        if let Some((i, reveal)) = chosen
            && let Some(item) = self.items.get(i).cloned()
        {
            self.selected = i;
            self.run(ctx, item, reveal);
        }
    }

    /// Reuse the shortcut hint for settings without adding a home screen tile.
    fn draw_badge(&self, ui: &egui::Ui, bar: Rect) -> f32 {
        let p = &self.palette;
        let at = pos2(bar.right() - 22.0, bar.center().y);
        let label = match self.view {
            View::Files => "文件搜索",
            View::Selection if self.panel.from_clipboard => "剪贴板",
            View::Selection => "选中内容",
            View::Result(Kind::Plugin) => "插件结果",
            View::Result(_) => "继续计算",
            _ => match results::parse_mode(&self.query) {
                Mode::Calc(_) => "计算器",
                Mode::Web(engine, _) => engine,
                Mode::Translate(_) => "翻译",
                Mode::Plugin(_) => "插件",
                Mode::Apps(_) => {
                    return chip(
                        ui.painter(),
                        at,
                        Align2::RIGHT_CENTER,
                        &self.show_label,
                        p.chip,
                        p.subtext,
                        12.0,
                    );
                }
            },
        };
        chip(
            ui.painter(),
            at,
            Align2::RIGHT_CENTER,
            label,
            p.accent.gamma_multiply(0.22),
            p.accent,
            12.5,
        )
    }

    fn draw_empty(&self, ui: &mut egui::Ui) {
        let p = &self.palette;
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 64.0), Sense::hover());
        let msg = if self.view == View::Selection {
            if self.panel.clipboard.is_some() {
                "正在读取剪贴板…"
            } else if self.plugins.loading() {
                "正在加载插件…"
            } else {
                "没有匹配的操作，按 Esc 清除筛选"
            }
        } else if self.view == View::Files {
            match &self.files {
                Files::Failed(reason) => reason,
                Files::Ready(_) => "没有找到文件或文件夹，试试更短的关键词",
                _ => "正在搜索本地文件…",
            }
        } else {
            match results::parse_mode(&self.query) {
                Mode::Translate(_) => "输入要翻译的文字，按回车进行中英互译",
                Mode::Calc(_) => "请补全或检查算式，例如 (1 + 2) × 3",
                Mode::Web(_, _) => "输入关键词，回车在浏览器中搜索",
                Mode::Plugin(_) if self.plugins.loading() => "正在加载插件…",
                Mode::Plugin(_) => "没有匹配的插件命令，输入 / 查看命令，或输入「插件」管理插件",
                Mode::Apps(_) if self.index_rx.is_some() => "正在索引本地应用…",
                Mode::Apps(_) => {
                    if cfg!(target_os = "macos") {
                        "没有匹配的应用，可粘贴程序完整路径，或按 Cmd+, 添加目录"
                    } else {
                        "没有匹配的应用，可粘贴程序完整路径，或按 Ctrl+, 添加目录"
                    }
                }
            }
        };
        let x = r.left() + 32.0;
        let center = pos2(x, r.center().y);
        if self.files.pending() {
            egui::Spinner::new()
                .color(p.accent)
                .paint_at(ui, Rect::from_center_size(center, vec2(16., 16.)));
        } else {
            let symbol = if matches!(self.files, Files::Failed(_)) {
                glyph::WARNING
            } else {
                glyph::INFO
            };
            ui.painter().text(
                center,
                Align2::CENTER_CENTER,
                symbol,
                theme::icon_font(16.),
                p.faint,
            );
        }
        ui.painter().text(
            center + vec2(22., 0.),
            Align2::LEFT_CENTER,
            msg,
            FontId::proportional(14.5),
            p.subtext,
        );
        if everything::HAS_DOWNLOAD_BUTTON
            && self.view == View::Files
            && matches!(self.files, Files::Failed(everything::UNAVAILABLE))
        {
            let download = settings::button(
                ui,
                settings::right(r, 22., 158.),
                "官网下载 Everything",
                p.chip,
                p.accent,
            );
            if download
                .on_hover_text("打开 voidtools 中文下载页，请选择 1.4 标准版（非精简版）")
                .clicked()
            {
                ui.ctx().open_url(egui::OpenUrl::new_tab(
                    "https://www.voidtools.com/zh-cn/downloads/",
                ));
            }
        }
    }

    fn draw_search_footer(&self, ui: &mut egui::Ui) {
        let p = &self.palette;
        let selected = self.items.get(self.selected);
        let mut hints = vec![];
        if self.view == View::Selection && self.panel.editing {
            hints.push(("Enter", "完成编辑"));
            hints.push(("Shift+Enter", "换行"));
        } else if let Some(item) = selected {
            if self.items.len() > 1 {
                hints.push(("↑↓", "选择"));
            }
            let action = match item.action {
                Action::Find => "进入文件搜索",
                Action::UseResult(_) => return, // The result row has its own Enter hint.
                Action::Translate(_) => "翻译",
                Action::Settings => "打开设置",
                Action::CheckUpdate => "检查更新",
                Action::Plugins => "管理插件",
                Action::CompletePlugin(_) => "补全命令",
                Action::PreviewClipboard(_) => "预览剪贴板",
                Action::RunPlugin { .. } => "运行插件",
                Action::Reindex | Action::Quit => "执行",
                _ => "打开",
            };
            hints.push((
                if self.space_opens_app() {
                    "Enter / 空格"
                } else {
                    "Enter"
                },
                action,
            ));
            if matches!(&item.action, Action::Launch(t) if !t.starts_with("shell:")) {
                hints.push((
                    if cfg!(target_os = "macos") {
                        "Cmd+Enter"
                    } else {
                        "Ctrl+Enter"
                    },
                    "打开位置",
                ));
            }
        } else if matches!(self.files, Files::Failed(_)) {
            hints.push(("Enter", "重试"));
        }
        let escape = match self.view {
            View::Files if self.panel.can_return() => "返回操作",
            View::Selection if self.panel.editing && !self.panel.text.is_empty() => "收起编辑",
            View::Selection if !self.query.is_empty() => "清除筛选",
            View::Files | View::Selection => "返回应用",
            _ if self.query.is_empty() => "隐藏",
            _ => "清空",
        };
        hints.push(("Esc", escape));

        let status = if let Some((msg, _)) = &self.notice {
            (msg.clone(), p.accent, None)
        } else if self.view == View::Selection && !self.panel.editing {
            ("选择操作".into(), p.subtext, None)
        } else if self.view == View::Selection {
            Default::default()
        } else if self.view == View::Files {
            let dot = match self.files {
                Files::Failed(_) => Some(Color32::from_rgb(234, 164, 68)),
                Files::Ready(_) => Some(Color32::from_rgb(72, 199, 142)),
                _ => None,
            };
            (everything::ENGINE_NAME.into(), p.faint, dot)
        } else {
            match results::parse_mode(&self.query) {
                Mode::Translate(_) => (
                    format!("{}  划词翻译", self.translate_label),
                    p.subtext,
                    None,
                ),
                Mode::Apps(_) if selected.is_none_or(|i| i.kind == Kind::App) => {
                    let apps = match &self.index {
                        Some(i) => format!("{} 个应用", i.len()),
                        None => "正在索引应用…".into(),
                    };
                    (apps, p.faint, None)
                }
                _ => Default::default(),
            }
        };
        footer(ui, p, &hints, status);
    }
}

// ---------------------------------------------------------------------------------------------
// Translate view

impl App {
    fn translate_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = self.palette;
        let none = egui::Modifiers::NONE;
        let (esc, enter, back) = ctx.input_mut(|i| {
            (
                i.consume_key(none, egui::Key::Escape),
                i.consume_key(none, egui::Key::Enter),
                i.consume_key(none, egui::Key::Backspace),
            )
        });
        if esc {
            self.hide(ctx);
            return;
        }
        if back {
            self.back_to_search(ctx);
            return;
        }
        if enter {
            match &self.tr_state {
                TrState::Done(t) => {
                    ctx.copy_text(t.text.clone());
                    self.hide(ctx);
                    return;
                }
                TrState::Failed(_) => {
                    let src = self.tr_source.clone();
                    self.start_translation(ctx, src);
                }
                TrState::Loading => {}
            }
        }

        // Header.
        let w = ui.available_width();
        let (hdr, _) = ui.allocate_exact_size(vec2(w, 52.0), Sense::hover());
        panel_drag(
            ui,
            "translation",
            Rect::from_min_max(hdr.min + vec2(48., 0.), hdr.max - vec2(120., 0.)),
        );
        let painter = ui.painter().clone();
        let back_rect =
            Rect::from_center_size(pos2(hdr.left() + 28.0, hdr.center().y), vec2(32.0, 32.0));
        let back_resp = ui
            .interact(
                back_rect,
                egui::Id::unique("translate_back"),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let back_label = if self.panel.can_return() {
            "返回操作"
        } else {
            "编辑原文"
        };
        back_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, back_label));
        if back_resp.hovered() {
            painter.rect_filled(back_rect, 8.0, p.hover);
        }
        painter.text(
            back_rect.center(),
            Align2::CENTER_CENTER,
            glyph::BACK,
            theme::icon_font(14.0),
            p.subtext,
        );
        let title = painter.text(
            pos2(hdr.left() + 54.0, hdr.center().y),
            Align2::LEFT_CENTER,
            "翻译",
            theme::bold(16.0),
            p.text,
        );
        let direction = match &self.tr_state {
            TrState::Done(t) => t.direction.clone(),
            _ if translate::is_chinese(&self.tr_source) => "中 → 英".into(),
            _ => "英 → 中".into(),
        };
        chip(
            &painter,
            pos2(title.right() + 10.0, hdr.center().y),
            Align2::LEFT_CENTER,
            &direction,
            p.chip,
            p.subtext,
            12.0,
        );
        if let TrState::Done(t) = &self.tr_state {
            let r =
                Rect::from_center_size(pos2(hdr.right() - 67.0, hdr.center().y), vec2(98.0, 32.0));
            let copy = ui
                .interact(r, egui::Id::unique("copy_translation"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            copy.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "复制译文"));
            painter.rect_filled(
                r,
                8.0,
                if copy.hovered() {
                    p.accent.gamma_multiply(0.3)
                } else {
                    p.selected
                },
            );
            painter.text(
                pos2(r.left() + 19.0, r.center().y),
                Align2::CENTER_CENTER,
                glyph::COPY,
                theme::icon_font(14.),
                p.accent,
            );
            painter.text(
                pos2(r.left() + 34.0, r.center().y),
                Align2::LEFT_CENTER,
                "复制译文",
                theme::bold(13.),
                p.accent,
            );
            if copy.clicked() {
                ctx.copy_text(t.text.clone());
                self.notify("已复制译文");
                ctx.request_repaint();
            }
        }
        divider(ui, &p);

        // Body.
        egui::Frame::NONE
            .inner_margin(egui::Margin {
                left: 24,
                right: 24,
                top: 14,
                bottom: 16,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                egui::ScrollArea::vertical()
                    .id_salt("translation_source")
                    .max_height(80.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let source = egui::RichText::new(&self.tr_source)
                            .size(15.)
                            .color(p.subtext);
                        ui.add(egui::Label::new(source).selectable(true).wrap());
                    });
                ui.add_space(6.0);
                match &self.tr_state {
                    TrState::Loading => {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(16.0).color(p.accent));
                            ui.label(egui::RichText::new("翻译中…").size(14.0).color(p.subtext));
                        });
                    }
                    TrState::Failed(e) => {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                egui::RichText::new(glyph::WARNING.to_string())
                                    .font(theme::icon_font(15.0))
                                    .color(Color32::from_rgb(240, 160, 70)),
                            );
                            ui.label(egui::RichText::new(e).size(14.0).color(p.text));
                        });
                    }
                    TrState::Done(t) => {
                        egui::ScrollArea::vertical()
                            .id_salt("translation")
                            .max_height(318.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                if let Some(ph) = &t.phonetic {
                                    ui.label(egui::RichText::new(ph).size(13.0).color(p.faint));
                                }
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&t.text).size(21.0).color(p.text),
                                    )
                                    .selectable(true)
                                    .wrap(),
                                );
                                if !t.definitions.is_empty() {
                                    ui.add_space(4.0);
                                    for (pos, meaning) in &t.definitions {
                                        let mut job = LayoutJob::default();
                                        if !pos.is_empty() {
                                            job.append(
                                                pos,
                                                0.0,
                                                TextFormat::simple(theme::bold(13.0), p.accent),
                                            );
                                            job.append(
                                                "  ",
                                                0.0,
                                                TextFormat::simple(
                                                    FontId::proportional(13.0),
                                                    p.text,
                                                ),
                                            );
                                        }
                                        job.append(
                                            meaning,
                                            0.0,
                                            TextFormat::simple(FontId::proportional(13.5), p.text),
                                        );
                                        ui.add(egui::Label::new(job).wrap());
                                    }
                                }
                            });
                    }
                }
            });

        let enter_hint = match self.tr_state {
            TrState::Done(_) => "复制译文",
            TrState::Failed(_) => "重试",
            TrState::Loading => "",
        };
        let mut hints = Vec::new();
        if !enter_hint.is_empty() {
            hints.push(("Enter", enter_hint));
        }
        hints.push(("Backspace", back_label));
        hints.push(("Esc", "关闭"));
        let status = match (&self.notice, &self.tr_state) {
            (Some((msg, _)), _) => (msg.clone(), p.accent, None),
            (_, TrState::Done(t)) => {
                let engine = if t.definitions.is_empty() || t.engine == "有道词典" {
                    t.engine.to_owned()
                } else {
                    format!("{}  ·  有道词典", t.engine)
                };
                (engine, p.faint, None)
            }
            _ => Default::default(),
        };
        footer(ui, &p, &hints, status);

        if back_resp.clicked() {
            self.back_to_search(ctx);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Drawing helpers

fn text_galley(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    color: Color32,
    max_w: f32,
) -> Arc<egui::Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = TextWrapping::truncate_at_width(max_w);
    painter.layout_job(job)
}

/// A rounded label. Returns its width.
fn chip(
    painter: &egui::Painter,
    at: egui::Pos2,
    anchor: Align2,
    text: &str,
    bg: Color32,
    fg: Color32,
    size: f32,
) -> f32 {
    let g = text_galley(painter, text, FontId::proportional(size), fg, 300.0);
    let rect = anchor.anchor_size(at, g.size() + vec2(16.0, 8.0));
    painter.rect_filled(rect, 6.0, bg);
    painter.galley(rect.center() - g.size() / 2.0, g, fg);
    rect.width()
}

/// Delegate moving the borderless panel to Windows on the initial primary press.
fn panel_drag(ui: &egui::Ui, area: &str, rect: Rect) {
    if !rect.is_positive() || ui.input(|i| !i.raw.hovered_files.is_empty()) {
        return;
    }
    let handle = ui
        .interact(
            rect,
            ui.make_persistent_id(("panel_drag", area)),
            Sense::DRAG,
        )
        .on_hover_cursor(egui::CursorIcon::Grab);
    if handle.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
}

fn divider(ui: &mut egui::Ui, p: &Palette) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, p.divider);
}

fn footer(
    ui: &mut egui::Ui,
    p: &Palette,
    hints: &[(&str, &str)],
    status: (String, Color32, Option<Color32>),
) {
    divider(ui, p);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), FOOTER_H), Sense::hover());
    panel_drag(ui, "footer", r);
    let painter = ui.painter();
    let cy = r.center().y;
    let mut x = r.left() + 20.0;
    for (key, desc) in hints {
        let g = text_galley(painter, key, theme::bold(11.5), p.subtext, 200.0);
        let gw = g.size().x;
        painter.galley(pos2(x, cy - g.size().y / 2.0), g, p.subtext);
        x += gw + 5.0;
        let g = text_galley(painter, desc, FontId::proportional(11.5), p.faint, 200.0);
        let gw = g.size().x;
        painter.galley(pos2(x, cy - g.size().y / 2.0), g, p.faint);
        x += gw + 16.0;
    }
    let (text, color, dot) = status;
    if !text.is_empty() {
        let max_w = (r.right() - 20.0 - x - 16.0).max(40.0);
        let g = text_galley(painter, &text, FontId::proportional(11.5), color, max_w);
        let left = r.right() - 20.0 - g.size().x;
        painter.galley(pos2(left, cy - g.size().y / 2.0), g, color);
        if let Some(dot) = dot {
            painter.circle_filled(pos2(left - 9.0, cy), 3.5, dot);
        }
    }
}

fn kind_color(kind: Kind) -> Color32 {
    match kind {
        Kind::App => Color32::from_rgb(99, 132, 255),
        Kind::File => Color32::from_rgb(120, 150, 180),
        Kind::Folder => Color32::from_rgb(240, 180, 70),
        Kind::Calc => Color32::from_rgb(72, 199, 142),
        Kind::Web => Color32::from_rgb(56, 189, 220),
        Kind::Translate => Color32::from_rgb(168, 120, 255),
        Kind::Plugin => Color32::from_rgb(30, 174, 151),
        Kind::Command => Color32::from_rgb(150, 155, 170),
    }
}

fn draw_row(
    ui: &mut egui::Ui,
    p: &Palette,
    item: &Item,
    i: usize,
    selected: bool,
    icons: &mut Icons,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &item.title));
    let resp = if matches!(item.kind, Kind::File | Kind::Folder) {
        resp.on_hover_text(&item.subtitle)
    } else {
        resp
    };
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let icon = item.icon_path.as_deref().and_then(|path| icons.get(path));
    let painter = ui.painter();
    let r = rect.shrink2(vec2(8.0, 1.0));
    if selected {
        painter.rect_filled(r, 10.0, p.selected);
    } else if resp.hovered() {
        painter.rect_filled(r, 10.0, p.hover);
    }

    // Icon: the real shell icon if we have one, otherwise a tinted glyph tile.
    let icon_rect = Rect::from_center_size(pos2(r.left() + 30.0, r.center().y), vec2(34.0, 34.0));
    if let Some(tex) = icon {
        let img = Rect::from_center_size(icon_rect.center(), vec2(32.0, 32.0));
        painter.image(
            tex.id(),
            img,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        let c = kind_color(item.kind);
        painter.rect_filled(
            icon_rect,
            9.0,
            c.gamma_multiply(if p.dark { 0.2 } else { 0.14 }),
        );
        let g = item.glyph.unwrap_or(item.kind.glyph());
        painter.text(
            icon_rect.center(),
            Align2::CENTER_CENTER,
            g,
            theme::icon_font(16.0),
            c,
        );
    }

    let right = r.right() - 14.0;
    let left = icon_rect.right() + 14.0;
    if item.kind == Kind::Calc {
        // The expression is already in the input. Show just its value and the Enter action.
        let hint = painter.text(
            pos2(right, r.center().y),
            Align2::RIGHT_CENTER,
            "回车继续计算",
            FontId::proportional(13.0),
            p.subtext,
        );
        let value = text_galley(
            painter,
            &item.title,
            theme::bold(22.0),
            p.text,
            hint.left() - left - 20.0,
        );
        painter.galley(
            pos2(left, r.center().y - value.size().y / 2.0),
            value,
            p.text,
        );
        return resp;
    }

    // Right side: kind chip and shortcut.
    let shortcut_w = 52.0;
    if selected {
        painter.text(
            pos2(right, r.center().y),
            Align2::RIGHT_CENTER,
            glyph::RETURN,
            theme::icon_font(13.0),
            p.accent,
        );
    } else if i < 9 {
        #[cfg(target_os = "macos")]
        let shortcut = format!("Cmd+{}", i + 1);
        #[cfg(not(target_os = "macos"))]
        let shortcut = format!("Alt+{}", i + 1);
        painter.text(
            pos2(right, r.center().y),
            Align2::RIGHT_CENTER,
            shortcut,
            FontId::proportional(11.0),
            p.faint,
        );
    }
    let chip_w = chip(
        painter,
        pos2(right - shortcut_w, r.center().y),
        Align2::RIGHT_CENTER,
        item.kind.label(),
        p.chip,
        p.subtext,
        11.0,
    );

    // Title and subtitle.
    let max_w = (right - shortcut_w - chip_w - 16.0 - left).max(40.0);
    let title = text_galley(painter, &item.title, theme::bold(15.0), p.text, max_w);
    if item.subtitle.is_empty() {
        painter.galley(
            pos2(left, r.center().y - title.size().y / 2.0),
            title,
            p.text,
        );
    } else {
        let sub = text_galley(
            painter,
            &item.subtitle,
            FontId::proportional(12.0),
            p.subtext,
            max_w,
        );
        let th = title.size().y;
        let top = r.center().y - (th + 2.0 + sub.size().y) / 2.0;
        painter.galley(pos2(left, top), title, p.text);
        painter.galley(pos2(left, top + th + 2.0), sub, p.subtext);
    }
    resp
}

fn main() -> eframe::Result {
    let background = std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == platform::startup::ARG);
    let Ok(instance) = platform::instance::claim(background) else {
        return Ok(());
    };
    let _com = shell::init_com();
    let viewport = egui::ViewportBuilder::default()
        .with_title("rtools")
        .with_icon(
            eframe::icon_data::from_png_bytes(include_bytes!("../assets/rtools.png"))
                .expect("invalid rtools window icon"),
        )
        .with_visible(!background)
        .with_active(!background)
        .with_decorations(false)
        .with_resizable(false)
        .with_drag_and_drop(true)
        .with_always_on_top()
        .with_taskbar(false);
    #[cfg(all(target_os = "macos", not(test)))]
    let viewport = viewport
        .with_transparent(true)
        .with_inner_size([WIDTH + CARD_PAD * 2.0, MACOS_WINDOW_H + CARD_PAD * 2.0]);
    #[cfg(not(all(target_os = "macos", not(test))))]
    let viewport = viewport.with_inner_size([WIDTH, INPUT_H]);
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "rtools",
        options,
        Box::new(move |cc| {
            let mut app = App::new(cc);
            if background {
                app.conceal(&cc.egui_ctx);
            }
            if let Some(event) = instance {
                let tx = app.sender.clone();
                let ctx = cc.egui_ctx.clone();
                platform::instance::listen(event, move || {
                    let _ = tx.send(Signal::Activate);
                    ctx.request_repaint();
                });
            }
            Ok(Box::new(app))
        }),
    )
}

#[cfg(test)]
mod interaction_tests;
