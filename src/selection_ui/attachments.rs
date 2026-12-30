use super::{App, Clipboard, Preview, View, egui, settings, text_galley, theme};
use crate::{
    Action, glyph,
    selection::{Attachment, Content, GifSource, Selection},
};
use egui::{Align2, Color32, FontId, Rect, Sense, pos2, vec2};
use std::path::Path;

fn filename(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
}

fn color_image(image: &image::RgbaImage) -> egui::ColorImage {
    egui::ColorImage::from_rgba_unmultiplied(
        [image.width() as usize, image.height() as usize],
        image.as_raw(),
    )
}

impl App {
    pub(crate) fn paste_image(
        &mut self,
        ctx: &egui::Context,
        image: std::sync::Arc<egui::ColorImage>,
    ) {
        if !Attachment::fits(image.width(), image.height()) {
            self.notify("图片过大，已保留原内容");
            return;
        }
        self.notice = None;
        let gif = Clipboard::gif_paste(self.hwnd);
        self.start_preview(ctx, move || {
            if let Some(content) = gif() {
                return Some(Preview {
                    content,
                    from_clipboard: true,
                });
            }
            let pixels = image
                .pixels()
                .iter()
                .flat_map(|p| p.to_srgba_unmultiplied())
                .collect();
            let raw =
                image::RgbaImage::from_raw(image.width() as u32, image.height() as u32, pixels)?;
            Some(Preview {
                content: Selection::Attachment(Attachment::image(raw.into())),
                from_clipboard: true,
            })
        });
    }

    pub(crate) fn copy_attachment(&mut self, ctx: &egui::Context, action: Action) {
        let Some(attachment) = &self.panel.attachment else {
            return;
        };
        let message = match (&attachment.content, action) {
            (Content::Image(image) | Content::VisibleImage(image), Action::CopyImage) => {
                ctx.copy_image(color_image(image));
                "已复制图片"
            }
            (Content::Gif(gif), Action::CopyImage) => {
                if let Some(path) = Clipboard::copy_gif(self.hwnd, &gif.bytes) {
                    self.copied_gif = Some(path);
                    "已复制 GIF 动图"
                } else {
                    "复制 GIF 失败，请重试"
                }
            }
            (content, Action::CopyPaths) if let Some(paths) = content.paths() => {
                ctx.copy_text(paths.join("\r\n"));
                "已复制路径"
            }
            (content, Action::CopyNames) if let Some(paths) = content.paths() => {
                ctx.copy_text(
                    paths
                        .iter()
                        .map(|p| filename(p))
                        .collect::<Vec<_>>()
                        .join("\r\n"),
                );
                "已复制文件名"
            }
            _ => return,
        };
        self.notify(message);
    }

    pub(crate) fn attachment_source(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(attachment) = &mut self.panel.attachment else {
            return;
        };
        let home = self.view == View::Apps;
        let p = self.palette;
        let header = settings::row(ui, 50.);
        ui.painter()
            .rect_filled(header.expand2(vec2(6., -2.)), 9., p.chip);
        let source = if home {
            if self.panel.from_clipboard {
                "剪贴板"
            } else {
                "选中内容"
            }
        } else {
            "备选区"
        };
        let label = ui.painter().text(
            header.left_center() + vec2(8., 0.),
            Align2::LEFT_CENTER,
            source,
            theme::bold(13.),
            p.accent,
        );
        let caption = match &attachment.content {
            Content::Image(image) => {
                format!("图片  ·  {} × {} 像素", image.width(), image.height())
            }
            Content::VisibleImage(image) => {
                format!("图片截取  ·  {} × {} 像素", image.width(), image.height())
            }
            Content::Gif(gif) => {
                let kind = match gif.source {
                    GifSource::Display => "GIF 动图截取",
                    GifSource::File(_) => "GIF 动图文件",
                    GifSource::Clipboard => "GIF 动图",
                };
                let (w, h) = gif.size;
                let note = if gif.partial_preview {
                    "  ·  预览节选"
                } else {
                    ""
                };
                format!("{kind}  ·  {w} × {h} 像素{note}")
            }
            Content::Files(paths) => format!("文件和文件夹  ·  {} 项", paths.len()),
        };
        ui.painter().text(
            label.right_center() + vec2(18., 0.),
            Align2::LEFT_CENTER,
            caption,
            theme::bold(14.),
            p.text,
        );
        let button = if home {
            "查看操作"
        } else if self.panel.clipboard.is_some() {
            "读取中…"
        } else {
            "用剪贴板"
        };
        let switch = settings::button(
            ui,
            settings::right(header, 60., 92.).shrink2(vec2(0., 3.)),
            button,
            p.selected,
            p.accent,
        )
        .clicked();
        let clear = settings::button(
            ui,
            settings::right(header, 0., 54.).shrink2(vec2(0., 3.)),
            "清空",
            p.card,
            p.subtext,
        )
        .on_hover_text("仅清空预览，保留系统剪贴板内容")
        .clicked();

        let pixels = if let Content::Gif(gif) = &attachment.content {
            let now = ctx.input(|i| i.time);
            let frame = if self.panel.texture.is_none() || now >= self.panel.next_frame_at {
                let (delay, image) = &gif.frames[self.panel.next_frame];
                self.panel.next_frame = (self.panel.next_frame + 1) % gif.frames.len();
                self.panel.next_frame_at = now + delay.as_secs_f64();
                Some(color_image(image))
            } else {
                None
            };
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                self.panel.next_frame_at - now,
            ));
            frame
        } else {
            attachment.thumbnail.take().as_ref().map(color_image)
        };
        if let Some(pixels) = pixels {
            let options = egui::TextureOptions::LINEAR;
            if let Some(texture) = &mut self.panel.texture {
                texture.set(pixels, options);
            } else {
                self.panel.texture = Some(ctx.load_texture("selection_preview", pixels, options));
            }
        }
        if let Some(texture) = &self.panel.texture {
            let size = texture.resolution_vec2();
            let height = if home { 120. } else { 180. };
            let scale = (height / size.y)
                .min((ui.available_width() - 64.) / size.x)
                .min(4.);
            let size = size * scale;
            let row = settings::row(ui, size.y.max(48.) + 16.);
            ui.painter().image(
                texture.id(),
                Rect::from_center_size(row.center(), size),
                Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
                Color32::WHITE,
            );
        }
        if let Some(paths) = attachment.content.paths() {
            egui::ScrollArea::vertical()
                .id_salt("attachment_files")
                .max_height(if home { 144. } else { 240. })
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for path in paths {
                        let row = settings::row(ui, 48.);
                        if !ui.is_rect_visible(row) {
                            continue;
                        }
                        ui.painter().text(
                            row.left_center() + vec2(16., 0.),
                            Align2::CENTER_CENTER,
                            glyph::FILE,
                            theme::icon_font(18.),
                            p.accent,
                        );
                        for (text, font, color, dy) in [
                            (filename(path), theme::bold(14.), p.text, -10.),
                            (path.as_str(), FontId::proportional(12.), p.subtext, 10.),
                        ] {
                            let line =
                                text_galley(ui.painter(), text, font, color, row.width() - 50.);
                            ui.painter().galley(
                                row.left_center() + vec2(38., dy - line.size().y / 2.),
                                line,
                                color,
                            );
                        }
                        ui.interact(row, ui.next_auto_id(), Sense::hover())
                            .on_hover_text(path);
                    }
                });
        }
        ui.add_space(8.);
        if clear {
            self.panel.reset(ctx);
            self.panel.editing = !home;
            self.notice = None;
            self.on_query_changed();
            ctx.request_repaint();
        } else if switch {
            if home {
                self.set_query(ctx, View::Selection, String::new());
            } else {
                self.request_preview(ctx, Clipboard::All, None);
            }
        }
    }
}
