//! Edits live in a draft until the settings file and global registrations both succeed.
use super::{
    App, View, divider, egui, hotkeys,
    platform::startup,
    store::{HomeMode, Shortcuts, Store},
    theme::{self, Palette, glyph},
    update::{self, Check},
};
use egui::{Align2, Color32, FontId, Rect, RichText, Sense, pos2, vec2};
use global_hotkey::hotkey::HotKey;
use std::path::PathBuf;

#[derive(PartialEq, Eq, Clone, Copy)]
pub(crate) enum Slot {
    Show,
    Translate,
}

#[derive(Default, PartialEq, Eq, Clone, Copy, Debug)]
pub(super) enum Page {
    #[default]
    General,
    Plugins,
    PluginsOnly,
}

#[derive(Default)]
pub(crate) struct Draft {
    pub page: Page,
    pub plugin_message: Option<Result<String, String>>,
    pub shortcuts: Shortcuts,
    pub startup: bool,
    pub show_tray_icon: bool,
    saved_startup: Option<bool>,
    pub dirs: Vec<PathBuf>,
    pub app_files: Vec<PathBuf>,
    pub home_mode: HomeMode,
    pub drop_note: Option<String>,
    pub recording: Option<Slot>,
    pub error: Option<String>,
}

impl Draft {
    pub fn modified(&self, store: &Store) -> bool {
        self.shortcuts != store.shortcuts
            || self.show_tray_icon != store.show_tray_icon
            || self
                .saved_startup
                .is_some_and(|saved| saved != self.startup)
            || self.dirs != store.app_dirs
            || self.app_files != store.app_files
            || self.home_mode != store.home_mode
    }

    pub fn record(&mut self, result: Result<HotKey, String>) {
        let Some(slot) = self.recording else { return };
        match result {
            Ok(key) => {
                let destination = match slot {
                    Slot::Show => &mut self.shortcuts.show,
                    Slot::Translate => &mut self.shortcuts.translate,
                };
                *destination = Some(key.to_string());
                self.recording = None;
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    pub fn handle_keys(&mut self, input: &mut egui::RawInput) {
        if self.recording.is_none() {
            return;
        }
        use egui::{Event, Key};
        // Do not let the captured key activate a button or dismiss the panel.
        input.events.retain(|event| {
            match event {
                Event::Key {
                    key,
                    physical_key,
                    modifiers,
                    pressed: true,
                    repeat: false,
                    ..
                } if self.recording.is_some() => {
                    let key = physical_key.unwrap_or(*key);
                    // Physical left/right modifiers are separate events on Windows.
                    // Only commit when the main key arrives with its modifier mask.
                    if matches!(
                        key,
                        Key::ControlLeft
                            | Key::ControlRight
                            | Key::ShiftLeft
                            | Key::ShiftRight
                            | Key::AltLeft
                            | Key::AltRight
                            | Key::SuperLeft
                            | Key::SuperRight
                    ) {
                        return false;
                    }
                    if key == Key::Escape {
                        self.recording = None;
                        self.error = None;
                    } else {
                        let mut spec = String::new();
                        if modifiers.ctrl {
                            spec.push_str("ctrl+");
                        }
                        if modifiers.alt {
                            spec.push_str("alt+");
                        }
                        if modifiers.shift {
                            spec.push_str("shift+");
                        }
                        #[cfg(target_os = "macos")]
                        if modifiers.mac_cmd {
                            spec.push_str("meta+");
                        }
                        spec.push_str(match key {
                            Key::OpenBracket => "[",
                            Key::CloseBracket => "]",
                            Key::Backtick => "Backquote",
                            Key::Equals | Key::Plus => "Equal",
                            _ => key.name(),
                        });
                        self.record(hotkeys::parse(&spec));
                    }
                }
                Event::Key { .. }
                | Event::Text(_)
                | Event::Ime(_)
                | Event::Paste(_)
                | Event::Cut
                | Event::Copy => (),
                _ => return true,
            }
            false
        });
    }
}

impl App {
    pub(super) fn open_settings(&mut self, ctx: &egui::Context) {
        self.tr_rx = None;
        self.deferred_input.clear();
        self.notice = None;
        let saved_startup = startup::enabled().ok();
        self.settings = Draft {
            startup: saved_startup.unwrap_or_default(),
            saved_startup,
            show_tray_icon: self.store.show_tray_icon,
            shortcuts: self.store.shortcuts.clone(),
            dirs: self.store.app_dirs.clone(),
            app_files: self.store.app_files.clone(),
            home_mode: self.store.home_mode,
            ..Default::default()
        };
        self.set_query(ctx, View::Settings, String::new());
        ctx.memory_mut(|m| m.surrender_focus(super::input_id()));
    }

    pub(super) fn update_labels(&mut self) {
        let active = self.hotkeys.active;
        self.show_label = active
            .show
            .map(hotkeys::label)
            .unwrap_or_else(|| "未设置".into());
        self.translate_label = active
            .translate
            .map(hotkeys::label)
            .unwrap_or_else(|| "未启用".into());
    }

    fn save_settings(&mut self, ctx: &egui::Context) -> Result<(), String> {
        if self.settings.recording.is_some() {
            return Err("请先录制组合键，或按 Esc 取消录制".into());
        }
        let next = Store {
            shortcuts: self.settings.shortcuts.clone(),
            app_dirs: self.settings.dirs.clone(),
            app_files: self.settings.app_files.clone(),
            home_mode: self.settings.home_mode,
            show_tray_icon: self.settings.show_tray_icon,
            ..self.store.clone()
        };
        let previous = &self.store.shortcuts;
        let save = || {
            if let Some(saved) = self.settings.saved_startup
                && saved != self.settings.startup
            {
                startup::change(self.settings.startup, || next.save())
            } else {
                next.save()
            }
        };
        // Changing a folder or mouse preference must not switch a fallback key
        // that's already in use or depend on a global hotkey being available.
        if previous.show == next.shortcuts.show
            && previous.translate == next.shortcuts.translate
            && previous.keyboard_translation == next.shortcuts.keyboard_translation
        {
            save()?;
        } else {
            self.hotkeys.apply(&next.shortcuts, save)?;
        }
        if let Some(middle) = &self.middle {
            let _ = middle.send(crate::platform::middle::Config {
                delay: next.shortcuts.middle_delay(),
                translate: self.hotkeys.active.translate.is_some(),
            });
        }
        let reindex = self.apply_store(ctx, next);
        self.sync_tray(ctx);
        self.update_labels();
        if self.store.show_tray_icon && self.hwnd != 0 && self.tray.is_none() {
            self.notify("设置已保存，暂时无法显示托盘图标，将自动重试");
        } else if reindex {
            self.notify("已保存，正在更新应用索引…");
        } else {
            self.notify("设置已生效");
        }
        self.close_settings(ctx);
        Ok(())
    }

    pub(super) fn close_settings(&mut self, ctx: &egui::Context) {
        self.settings = Draft::default();
        self.set_query(ctx, View::Apps, String::new());
    }

    pub(super) fn settings_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.settings.page != Page::General {
            self.plugin_manager(ui, ctx);
            return;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.close_settings(ctx);
            return;
        }
        let p = self.palette;
        let header = row(ui, 54.);
        let back = ui
            .place(
                Rect::from_center_size(header.left_center() + vec2(6., 0.), vec2(32., 32.)),
                egui::Button::new(
                    RichText::new(glyph::BACK.to_string())
                        .font(theme::icon_font(15.))
                        .color(p.subtext),
                )
                .frame(false),
            )
            .on_hover_text("返回应用搜索");
        ui.painter().text(
            header.left_center() + vec2(32., 0.),
            Align2::LEFT_CENTER,
            "设置",
            theme::bold(17.),
            p.text,
        );
        self.update_header(ui, header);
        ui.painter().text(
            header.right_center(),
            Align2::RIGHT_CENTER,
            "Esc  返回",
            FontId::proportional(12.),
            p.faint,
        );
        if button(
            ui,
            right(header, 86., 104.),
            "插件管理",
            p.selected,
            p.accent,
        )
        .clicked()
        {
            self.settings.recording = None;
            self.settings.page = Page::Plugins;
            self.settings.plugin_message = None;
            ctx.request_repaint();
            return;
        }
        divider(ui, &p);
        let draft = &mut self.settings;
        let keys = self.hotkeys.active;
        ui.add_space(6.);
        let hint = if draft.recording.is_some() {
            "按下组合键，Esc 取消录制"
        } else {
            "点击右侧按键框修改"
        };
        heading(ui, &p, "全局快捷键", hint);
        draft.key_row(ui, &p, Slot::Show, keys.show, &self.store.shortcuts.show);
        draft.key_row(
            ui,
            &p,
            Slot::Translate,
            keys.translate,
            &self.store.shortcuts.translate,
        );
        ui.add_space(10.);
        divider(ui, &p);

        let r = row(ui, 74.);
        ui.painter().text(
            r.left_center() - vec2(0., 11.),
            Align2::LEFT_CENTER,
            "长按鼠标中键打开面板",
            theme::bold(15.),
            p.text,
        );
        ui.painter().text(
            r.left_center() + vec2(0., 13.),
            Align2::LEFT_CENTER,
            "选中内容后按住滚轮，选择翻译、搜索本地文件或插件",
            FontId::proportional(12.5),
            p.faint,
        );
        toggle(
            ui,
            &p,
            r,
            "长按鼠标中键打开面板",
            &mut draft.shortcuts.middle_panel,
        );
        let enabled = draft.shortcuts.middle_panel;
        let slider = right(r, 149., 168.);
        let mut track = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(slider)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        track.spacing_mut().slider_width = slider.width();
        track.visuals_mut().selection.bg_fill = p.accent;
        track.visuals_mut().widgets.inactive.bg_fill = p.subtext;
        track
            .add_enabled(
                enabled,
                egui::Slider::new(
                    &mut draft.shortcuts.hold_ms,
                    Shortcuts::MIN_MS..=Shortcuts::MAX_MS,
                )
                .step_by(50.)
                .show_value(false)
                .trailing_fill(true),
            )
            .on_hover_text("长按时长：250 至 1500 毫秒");
        ui.painter().text(
            right(r, 59., 84.).center(),
            Align2::CENTER_CENTER,
            format!("{} ms", draft.shortcuts.hold_ms),
            theme::bold(13.),
            if enabled { p.accent } else { p.faint },
        );
        divider(ui, &p);

        ui.add_space(6.);
        heading(ui, &p, "本地应用", "");
        draft.local_apps(ui, &p);
        ui.add_space(10.);
        divider(ui, &p);
        ui.add_space(8.);
        let mode = heading(ui, &p, "首页显示模式", "完整模式显示固定和最近使用的应用");
        for (value, label, inset) in [
            (HomeMode::List, "简洁模式", 100.),
            (HomeMode::Aggregate, "完整模式", 0.),
        ] {
            let (bg, fg) = if draft.home_mode == value {
                (p.selected, p.accent)
            } else {
                (p.chip, p.subtext)
            };
            if button(ui, right(mode, inset, 92.), label, bg, fg).clicked() {
                draft.home_mode = value;
            }
        }
        ui.add_space(8.);
        divider(ui, &p);
        ui.add_space(8.);
        #[cfg(target_os = "macos")]
        const TRAY_LABEL: &str = "显示菜单栏图标";
        #[cfg(not(target_os = "macos"))]
        const TRAY_LABEL: &str = "显示系统托盘图标";
        let r = heading(
            ui,
            &p,
            TRAY_LABEL,
            "左键打开面板，右键可进入设置或退出",
        );
        toggle(ui, &p, r, TRAY_LABEL, &mut draft.show_tray_icon);
        if draft.saved_startup.is_some() {
            #[cfg(target_os = "macos")]
            const STARTUP_NOTE: &str = "登录 macOS 后在后台运行，不弹出面板";
            #[cfg(not(target_os = "macos"))]
            const STARTUP_NOTE: &str = "登录 Windows 后在后台运行，不弹出面板";
            let r = heading(ui, &p, "开机启动", STARTUP_NOTE);
            toggle(ui, &p, r, "开机启动", &mut draft.startup);
        } else {
            #[cfg(target_os = "macos")]
            const STARTUP_ERR: &str = "无法读取启动项或存在同名项，请检查登录项设置";
            #[cfg(not(target_os = "macos"))]
            const STARTUP_ERR: &str = "无法读取启动项或存在同名项，请检查 Windows 启动设置";
            heading(ui, &p, "开机启动", STARTUP_ERR);
        }
        ui.add_space(8.);
        divider(ui, &p);

        let actions = row(ui, 62.);
        let reset = Rect::from_center_size(actions.left_center() + vec2(58., 0.), vec2(116., 34.));
        if button(ui, reset, "恢复默认按键", Color32::TRANSPARENT, p.subtext)
            .on_hover_text("重置键盘和鼠标设置，保留应用目录")
            .clicked()
        {
            draft.shortcuts = Shortcuts::default();
            draft.error = None;
            draft.recording = None;
        }
        if let Some(message) = draft.error.as_ref().or(draft.drop_note.as_ref()) {
            let red = if p.dark {
                Color32::from_rgb(255, 153, 125)
            } else {
                Color32::from_rgb(177, 58, 37)
            };
            let color = if draft.error.is_some() { red } else { p.accent };
            let g = super::text_galley(
                ui.painter(),
                message,
                FontId::proportional(12.5),
                color,
                actions.width() - 350.,
            );
            ui.painter().galley(
                pos2(reset.right() + 10., actions.center().y - g.size().y / 2.),
                g,
                color,
            );
        }
        let cancel = button(ui, right(actions, 126., 72.), "取消", p.chip, p.subtext);
        let save = button(
            ui,
            right(actions, 0., 116.),
            "保存并生效",
            p.accent,
            if p.dark { p.card } else { Color32::WHITE },
        );
        if back.clicked() || cancel.clicked() {
            self.close_settings(ctx);
        } else if (save.clicked()
            || ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)))
            && let Err(err) = self.save_settings(ctx)
        {
            self.settings.error = Some(err);
            ctx.request_repaint();
        }
    }

    fn update_header(&mut self, ui: &mut egui::Ui, header: Rect) {
        let p = self.palette;
        let check = right(header, 198., 96.);
        let (status, link) = match &self.update {
            Check::Idle | Check::Checking(_) => (String::new(), None),
            Check::Current => ("已是最新版本".into(), None),
            Check::Ahead(v) => (format!("高于最新正式版 v{v}"), None),
            Check::Available(v) => (format!("发现新版 v{v}"), Some("前往下载")),
            Check::Failed(message) => (message.to_string(), Some("查看发布页")),
        };
        let end = if let Some(title) = link {
            let rect = right(header, 302., 94.);
            if button(ui, rect, title, p.selected, p.accent)
                .on_hover_text("在浏览器打开 rtools 的 GitHub 发布页")
                .clicked()
            {
                ui.ctx().open_url(egui::OpenUrl::new_tab(update::RELEASES));
            }
            rect.left()
        } else {
            check.left()
        };
        super::panel_drag(
            ui,
            "settings",
            Rect::from_min_max(header.min + vec2(26., 0.), pos2(end - 4., header.bottom())),
        );
        let version = ui.painter().text(
            header.left_center() + vec2(80., 0.),
            Align2::LEFT_CENTER,
            concat!("v", env!("CARGO_PKG_VERSION")),
            FontId::proportional(13.),
            p.subtext,
        );
        if !status.is_empty() {
            let start = version.right_center() + vec2(16., 0.);
            let color = if matches!(self.update, Check::Available(_)) {
                p.accent
            } else {
                p.subtext
            };
            let line = super::text_galley(
                ui.painter(),
                &status,
                FontId::proportional(13.),
                color,
                (end - start.x - 8.).max(0.),
            );
            ui.painter()
                .galley(start - vec2(0., line.size().y / 2.), line, color);
        }
        if matches!(self.update, Check::Checking(_)) {
            egui::Spinner::new().color(p.accent).paint_at(
                ui,
                Rect::from_center_size(check.left_center() + vec2(13., 0.), vec2(14., 14.)),
            );
            ui.painter().text(
                check.center() + vec2(8., 0.),
                Align2::CENTER_CENTER,
                "检查中…",
                theme::bold(13.),
                p.subtext,
            );
        } else if button(ui, check, "检查更新", p.chip, p.text)
            .on_hover_text("在 GitHub 检查 rtools 最新正式版，不会自动下载或安装")
            .clicked()
        {
            self.update.start(ui.ctx());
        }
    }
}

impl Draft {
    fn key_row(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        slot: Slot,
        active: Option<HotKey>,
        saved: &Option<String>,
    ) {
        let r = row(ui, 44.);
        let (title, binding) = match slot {
            Slot::Show => ("唤起 / 隐藏启动器", &self.shortcuts.show),
            Slot::Translate => ("键盘划词翻译", &self.shortcuts.translate),
        };
        ui.painter().text(
            r.left_center(),
            Align2::LEFT_CENTER,
            title,
            FontId::proportional(14.),
            p.text,
        );
        if slot == Slot::Translate
            && toggle(ui, p, r, title, &mut self.shortcuts.keyboard_translation)
        {
            self.recording = None;
            self.error = None;
        }
        let enabled = slot == Slot::Show || self.shortcuts.keyboard_translation;
        let recording = self.recording == Some(slot);
        let key = binding.as_deref().and_then(|s| hotkeys::parse(s).ok());
        let label = if recording {
            "请按下组合键…".into()
        } else if !enabled {
            "已关闭".into()
        } else if let Some(key) = key {
            hotkeys::label(key)
        } else if let Some(key) = active
            && binding == saved
        {
            format!("自动  ·  {}", hotkeys::label(key))
        } else {
            "自动选择".into()
        };
        let rect = right(r, 62., 190.);
        if enabled && !recording && binding == saved && binding.is_some() && key != active {
            let actual = active
                .map(hotkeys::label)
                .unwrap_or_else(|| "未注册".into());
            ui.painter().text(
                rect.left_center() - vec2(14., 0.),
                Align2::RIGHT_CENTER,
                format!("原组合不可用，当前：{actual}"),
                FontId::proportional(12.),
                p.faint,
            );
        }
        if !enabled {
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(13.),
                p.faint,
            );
            return;
        }
        let (bg, fg) = if recording {
            (p.selected, p.accent)
        } else {
            (p.chip, p.text)
        };
        #[cfg(target_os = "macos")]
        const KEY_HOVER: &str = "按 Cmd、Option 或 Ctrl 加其他键，或单独使用功能键";
        #[cfg(not(target_os = "macos"))]
        const KEY_HOVER: &str = "按 Ctrl 或 Alt 加其他键，或单独使用功能键";
        let response = button(ui, rect, &label, bg, fg).on_hover_text(KEY_HOVER);
        if response.clicked() {
            self.recording = (!recording).then_some(slot);
            self.error = None;
            response.surrender_focus();
            ui.ctx().request_repaint();
        }
    }

    fn local_apps(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if !self.dirs.is_empty() || !self.app_files.is_empty() {
            let mut remove = None;
            egui::ScrollArea::vertical()
                .id_salt("app_directories")
                .max_height(96.)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (idx, path) in self.dirs.iter().chain(&self.app_files).enumerate() {
                        let r = row(ui, 32.);
                        let folder = idx < self.dirs.len();
                        super::chip(
                            ui.painter(),
                            r.left_center(),
                            Align2::LEFT_CENTER,
                            if folder { "文件夹" } else { "应用" },
                            p.chip,
                            p.subtext,
                            11.,
                        );
                        let text = path.to_string_lossy();
                        let g = super::text_galley(
                            ui.painter(),
                            &text,
                            FontId::proportional(13.),
                            p.subtext,
                            r.width() - 138.,
                        );
                        let pos = pos2(r.left() + 62., r.center().y - g.size().y / 2.);
                        ui.interact(
                            Rect::from_min_size(pos, g.size()),
                            ui.make_persistent_id(("app_source", idx)),
                            Sense::hover(),
                        )
                        .on_hover_text(text);
                        ui.painter().galley(pos, g, p.subtext);
                        if button(
                            ui,
                            right(r, 0., 64.).shrink2(vec2(0., 4.)),
                            "移除",
                            Color32::TRANSPARENT,
                            p.subtext,
                        )
                        .clicked()
                        {
                            remove = Some(idx);
                        }
                    }
                });
            if let Some(idx) = remove {
                if idx < self.dirs.len() {
                    self.dirs.remove(idx);
                } else {
                    self.app_files.remove(idx - self.dirs.len());
                }
                self.drop_note = None;
                self.error = None;
            }
        }
    }
}

pub(super) fn row(ui: &mut egui::Ui, h: f32) -> Rect {
    ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover())
        .0
        .shrink2(vec2(24., 0.))
}

pub(super) fn right(r: Rect, inset: f32, w: f32) -> Rect {
    Rect::from_center_size(r.right_center() - vec2(inset + w / 2., 0.), vec2(w, 34.))
}

fn heading(ui: &mut egui::Ui, p: &Palette, title: &str, note: &str) -> Rect {
    let r = row(ui, 36.);
    let title = ui.painter().text(
        r.left_center(),
        Align2::LEFT_CENTER,
        title,
        theme::bold(15.),
        p.text,
    );
    ui.painter().text(
        title.right_center() + vec2(14., 0.),
        Align2::LEFT_CENTER,
        note,
        FontId::proportional(12.5),
        p.faint,
    );
    r
}

pub(super) fn button(
    ui: &mut egui::Ui,
    rect: Rect,
    title: &str,
    bg: Color32,
    fg: Color32,
) -> egui::Response {
    let style = egui::Button::new(RichText::new(title).font(theme::bold(13.)).color(fg))
        .fill(bg)
        .corner_radius(7.);
    let response = ui
        .place(rect, style)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(rect, 7., ui.visuals().selection.bg_fill.gamma_multiply(0.2));
    }
    response
}

fn toggle(ui: &mut egui::Ui, p: &Palette, r: Rect, name: &str, value: &mut bool) -> bool {
    let rect = right(r, 0., 40.).shrink2(vec2(0., 6.));
    let response = ui
        .interact(rect.expand(4.), ui.make_persistent_id(name), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.clicked() {
        *value = !*value;
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *value, name));
    let bg = if *value { p.accent } else { p.faint };
    if response.has_focus() || response.hovered() {
        ui.painter().rect_filled(rect.expand(3.), 14., p.selected);
    }
    ui.painter().rect_filled(rect, 11., bg);
    let x = if *value {
        rect.right() - 11.
    } else {
        rect.left() + 11.
    };
    ui.painter()
        .circle_filled(pos2(x, rect.center().y), 8., Color32::WHITE);
    response.clicked()
}
