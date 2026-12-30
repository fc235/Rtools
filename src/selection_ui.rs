//! Keep external content separate from the action filter and home command parser.
mod attachments;
use super::{App, View, egui, input_id, selection, settings, text_galley, theme};
use egui::{Align2, FontId, Rect, Sense, pos2, vec2};
use selection::{Clipboard, Explorer, Selection};
use std::sync::mpsc;

pub(super) struct Preview {
    pub content: Selection,
    pub from_clipboard: bool,
}

#[derive(Default)]
pub(super) struct Panel {
    pub text: String,
    pub attachment: Option<selection::Attachment>,
    texture: Option<egui::TextureHandle>,
    next_frame: usize,
    next_frame_at: f64,
    pub editing: bool,
    pub from_clipboard: bool,
    pub clipboard: Option<mpsc::Receiver<Option<Preview>>>,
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
    // The normal show hotkey must never send a copy chord or displace an
    // in-progress search. A home preview leaves keyboard focus in app search.
    pub(super) fn preview_home(&mut self, ctx: &egui::Context, explorer: Option<Explorer>) {
        if self.hwnd == 0 || self.view != View::Apps || !self.query.is_empty() {
            return;
        }
        self.panel.reset(ctx);
        self.request_preview(ctx, Clipboard::Attachments, explorer);
    }

    pub(super) fn request_preview(
        &mut self,
        ctx: &egui::Context,
        mode: Clipboard,
        explorer: Option<Explorer>,
    ) {
        if self.panel.clipboard.is_some() {
            return;
        }
        if mode != Clipboard::Attachments {
            self.notice = None;
        }
        let owner = self.hwnd;
        self.start_preview(ctx, move || {
            if let Some(files) = explorer.and_then(Explorer::selected) {
                Some(Preview {
                    content: Selection::Attachment(files),
                    from_clipboard: false,
                })
            } else {
                mode.read(owner).map(|content| Preview {
                    content,
                    from_clipboard: true,
                })
            }
        });
    }

    fn start_preview(
        &mut self,
        ctx: &egui::Context,
        read: impl FnOnce() -> Option<Preview> + Send + 'static,
    ) {
        // Dropping the receiver on edit, blur or navigation prevents a late
        // read or decode from replacing newer input.
        let (tx, rx) = mpsc::channel();
        self.panel.clipboard = Some(rx);
        if self.view == View::Selection {
            self.items.clear();
        }
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if tx.send(read()).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    pub(super) fn poll_clipboard(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.panel.clipboard else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => None,
        };
        self.panel.clipboard = None;
        if let Some(preview) = result {
            let was_attachment = self.panel.attachment.is_some();
            self.panel.reset(ctx);
            match preview.content {
                Selection::Attachment(attachment) => self.panel.attachment = Some(attachment),
                Selection::Live(text) | Selection::Item(text) | Selection::Preview(text) => {
                    self.panel.text = text
                }
            }
            self.panel.from_clipboard = preview.from_clipboard;
            if was_attachment || self.panel.attachment.is_some() {
                self.selected = 0;
            }
            self.focus_input = true;
            if self.view == View::Selection {
                self.notify("已载入剪贴板，请核对后执行");
            }
        } else if self.view == View::Selection {
            if self.panel.text.is_empty() && self.panel.attachment.is_none() {
                self.panel.editing = true;
            }
            if self.notice.is_none() {
                self.notify("未读到可用的剪贴板内容，文字上限 16,384 字符");
            }
        }
        if self.view == View::Selection {
            self.refresh_actions();
        }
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
        if self.panel.attachment.is_some() {
            self.attachment_source(ui, ctx);
            return;
        }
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
            .on_hover_text("用剪贴板中的文字、图片或文件替换备选区")
            .clicked()
        {
            self.request_preview(ctx, Clipboard::All, None);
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
