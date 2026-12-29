//! Keep external text separate from the action filter and the home command parser.
use super::{App, View, egui, input_id, selection, settings, text_galley, theme};
use egui::{Align2, FontId, Rect, Sense, pos2, vec2};
use std::sync::mpsc;

#[derive(Default)]
pub(super) struct Panel {
    pub text: String,
    pub editing: bool,
    pub from_clipboard: bool,
    pub clipboard: Option<mpsc::Receiver<Option<String>>>,
    return_filter: Option<String>,
}

fn editor_id() -> egui::Id {
    egui::Id::unique("selection_source")
}

impl Panel {
    pub fn reset(&mut self, ctx: &egui::Context) {
        *self = Self::default();
        // A new selection must not share undo history with the previous one.
        egui::TextEdit::store_state(ctx, editor_id(), Default::default());
    }

    pub fn remember_filter(&mut self, filter: &str) {
        self.editing = false;
        self.return_filter = Some(filter.into());
    }

    pub fn can_return(&self) -> bool {
        self.return_filter.is_some()
    }
}

impl App {
    pub(super) fn preview_clipboard(&mut self, ctx: &egui::Context) {
        if self.panel.clipboard.is_some() {
            return;
        }
        // Delayed clipboard rendering can block. Dropping the receiver on edit,
        // blur or navigation prevents a late read replacing newer input.
        let (tx, rx) = mpsc::channel();
        self.panel.clipboard = Some(rx);
        self.items.clear();
        self.notice = None;
        let owner = self.hwnd;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if tx.send(selection::clipboard_text(owner)).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    pub(super) fn poll_clipboard(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.panel.clipboard else {
            return;
        };
        let text = match rx.try_recv() {
            Ok(text) => text,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => None,
        };
        if let Some(text) = text {
            self.panel.reset(ctx);
            self.panel.text = text;
            self.panel.from_clipboard = true;
            self.focus_input = true;
            self.notify("已载入剪贴板，请核对后执行");
        } else {
            if self.panel.text.is_empty() {
                self.panel.editing = true;
            }
            self.notify("未读到可用的剪贴板文字，上限 16,384 字符");
        }
        self.refresh_actions();
        ctx.request_repaint();
    }

    pub(super) fn return_to_panel(&mut self, ctx: &egui::Context) -> bool {
        let Some(filter) = self.panel.return_filter.take() else {
            return false;
        };
        self.notice = None;
        self.set_query(ctx, View::Selection, filter);
        true
    }

    pub(super) fn selection_source(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = self.palette;
        let header = settings::row(ui, 50.);
        let editing = self.panel.editing;
        let bg = header.expand2(vec2(6., -2.));
        ui.painter().rect_filled(bg, 9., p.chip);
        let label = ui.painter().text(
            header.left_center() + vec2(8., 0.),
            Align2::LEFT_CENTER,
            "备选区",
            theme::bold(13.),
            p.accent,
        );
        let edit = settings::right(header, 60., 70.).shrink2(vec2(0., 3.));
        let clear = settings::right(header, 0., 54.).shrink2(vec2(0., 3.));
        let paste = settings::right(header, 136., 92.).shrink2(vec2(0., 3.));
        let caption = if self.panel.clipboard.is_some() {
            "读取中…"
        } else {
            "用剪贴板"
        };
        if settings::button(ui, paste, caption, p.card, p.accent)
            .on_hover_text("用剪贴板文字替换备选区，核对后再执行")
            .clicked()
        {
            self.preview_clipboard(ctx);
        }
        if editing
            && let Some(range) = egui::TextEdit::load_state(ctx, editor_id())
                .and_then(|state| state.cursor.char_range())
                .filter(|range| !range.is_empty())
        {
            let keep = settings::right(header, 234., 98.).shrink2(vec2(0., 3.));
            if settings::button(ui, keep, "仅保留选中", p.selected, p.accent).clicked() {
                self.panel.text = range.slice_str(&self.panel.text).to_owned();
                self.panel.from_clipboard = false;
                self.panel.editing = false;
                self.notice = None;
                self.refresh_actions();
                ctx.memory_mut(|m| m.request_focus(input_id()));
                ctx.request_repaint();
            }
        }
        let preview = Rect::from_min_max(
            pos2(label.right() + 14., header.top()),
            pos2(paste.left() - 12., header.bottom()),
        );
        let display = if editing {
            format!("{} 字符", self.panel.text.chars().count())
        } else if self.panel.text.is_empty() {
            "点击输入或粘贴原文".into()
        } else {
            self.panel
                .text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        };
        let color = if editing || self.panel.text.is_empty() {
            p.subtext
        } else {
            p.text
        };
        let line = text_galley(
            ui.painter(),
            &display,
            FontId::proportional(15.),
            color,
            preview.width(),
        );
        let long = line.elided || self.panel.text.contains(['\r', '\n']);
        ui.painter().galley(
            preview.left_center() - vec2(0., line.size().y / 2.),
            line,
            color,
        );
        let title = if editing {
            "完成"
        } else if long {
            "展开编辑"
        } else {
            "编辑"
        };
        let toggle = settings::button(ui, edit, title, p.selected, p.accent).clicked()
            || (!editing
                && ui
                    .interact(
                        preview,
                        ui.make_persistent_id("edit_source"),
                        Sense::click(),
                    )
                    .on_hover_cursor(egui::CursorIcon::Text)
                    .clicked());
        if settings::button(ui, clear, "清空", p.card, p.subtext).clicked() {
            self.panel.reset(ctx);
            self.panel.editing = true;
            self.notice = None;
            self.refresh_actions();
        } else if toggle {
            self.panel.editing = !editing;
        }
        if self.panel.editing {
            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(26, 10))
                .show(ui, |ui| {
                    let response = egui::ScrollArea::vertical()
                        .id_salt("selection_editor")
                        .max_height(112.)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut self.panel.text)
                                    .id(editor_id())
                                    .char_limit(selection::MAX_CHARS)
                                    .font(FontId::proportional(16.))
                                    .text_color(p.text)
                                    .frame(egui::Frame::NONE)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(2)
                                    .hint_text("输入或粘贴要处理的内容"),
                            )
                        })
                        .inner;
                    response.request_focus();
                    if response.changed() {
                        self.panel.from_clipboard = false;
                        self.notice = None;
                        self.refresh_actions();
                        ctx.request_repaint();
                    }
                });
        } else if toggle {
            ctx.memory_mut(|m| m.request_focus(input_id()));
        }
        ui.add_space(8.);
    }
}
