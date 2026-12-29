//! Management is a settings subpage; results stay below the editable search bar.
use crate::{
    App, Kind, View, divider, footer, plugins,
    settings::{Page, button, right, row},
    shell, text_galley,
    theme::{self, Palette, glyph},
};
use eframe::egui::{self, Align2, Color32, FontId, Rect, RichText, Sense, pos2, vec2};

fn warn(p: &Palette) -> Color32 {
    if p.dark {
        Color32::from_rgb(255, 178, 116)
    } else {
        Color32::from_rgb(175, 73, 23)
    }
}

fn line(ui: &egui::Ui, r: Rect, text: &str, font: FontId, color: Color32) {
    let g = text_galley(ui.painter(), text, font, color, r.width());
    ui.painter()
        .galley(pos2(r.left(), r.center().y - g.size().y / 2.), g, color);
}

fn plugin_row(
    ui: &mut egui::Ui,
    p: &Palette,
    plugin: &plugins::Plugin,
    approved: &plugins::Approvals,
    conflicts: &std::collections::HashSet<&str>,
) -> bool {
    let r = row(ui, 90.);
    let meta = &plugin.meta;
    let enabled = plugin.enabled(approved);
    let changed = !enabled && approved.contains_key(&meta.id);
    let text = Rect::from_min_max(r.min, r.max - vec2(140., 0.));
    let commands = meta
        .commands
        .iter()
        .map(|c| format!("/{}", c.keyword))
        .collect::<Vec<_>>()
        .join("    ");
    let conflict = meta
        .commands
        .iter()
        .find(|c| enabled && conflicts.contains(c.keyword.as_str()))
        .map(|c| {
            format!(
                "/{} 被多个插件占用，暂不可用。请停用其中一个插件。",
                c.keyword
            )
        });
    let description = if let Some(message) = &conflict {
        message
    } else if meta.description.is_empty() {
        &meta.id
    } else {
        &meta.description
    };
    let title = text_galley(
        ui.painter(),
        &format!("{}   v{}", meta.name, meta.version),
        theme::bold(15.),
        p.text,
        text.width() - 190.,
    );
    let heading = text.translate(vec2(0., -23.));
    let offset = title.size().x + 14.;
    ui.painter().galley(
        heading.left_center() - vec2(0., title.size().y / 2.),
        title,
        p.text,
    );
    let engine = plugins::engine_label(&meta.entry);
    line(
        ui,
        Rect::from_min_max(heading.min + vec2(offset, 0.), heading.max),
        &format!("{}  ·  {engine}", meta.id),
        FontId::proportional(12.),
        p.faint,
    );
    line(
        ui,
        text,
        description,
        FontId::proportional(13.),
        if conflict.is_some() {
            warn(p)
        } else {
            p.subtext
        },
    );
    line(
        ui,
        text.translate(vec2(0., 22.)),
        &commands,
        FontId::proportional(13.),
        p.accent,
    );
    let status = if changed {
        "已更改"
    } else if enabled {
        "已启用"
    } else {
        "已停用"
    };
    ui.painter().text(
        right(r, 82., 50.).center(),
        Align2::CENTER_CENTER,
        status,
        FontId::proportional(12.),
        if changed {
            warn(p)
        } else if enabled {
            p.accent
        } else {
            p.faint
        },
    );
    ui.interact(
        text,
        ui.make_persistent_id(("plugin_info", &meta.id)),
        Sense::hover(),
    )
    .on_hover_ui(|ui| {
        ui.set_max_width(480.);
        ui.label(format!("{}  ·  {}", meta.name, meta.id));
        ui.label(plugin.dir.join(&meta.entry).to_string_lossy());
        ui.label(description);
        ui.label(commands);
    });
    let action = right(r, 0., 72.);
    if enabled {
        button(ui, action, "停用", p.chip, p.subtext)
            .on_hover_text("停用后保留插件文件")
            .clicked()
    } else {
        button(ui, action, "启用", p.selected, p.accent)
            .on_hover_text(format!(
                "信任并启用 {}",
                plugin.dir.join(&meta.entry).display()
            ))
            .clicked()
    }
}

impl App {
    fn toggle_plugin(&mut self, id: &str) -> Result<String, String> {
        let enabled_plugins = self
            .plugins
            .catalog
            .toggle(id, &self.store.enabled_plugins)?;
        let enable = enabled_plugins.contains_key(id);
        let next = crate::store::Store {
            enabled_plugins,
            ..self.store.clone()
        };
        next.save()?;
        self.store = next;
        Ok(if enable {
            "已启用，选中文字后长按中键，或在首页输入 / 查看命令"
        } else {
            "插件已停用"
        }
        .to_owned())
    }

    fn plugin_directory(&mut self, ctx: &egui::Context, example: bool) -> Result<String, String> {
        // Explorer takes focus and the launcher normally discards edits on blur.
        if !example && self.settings.modified(&self.store) {
            return Err("打开目录会隐藏启动器，请先返回设置保存或取消修改".into());
        }
        let root = self.plugins.root.as_deref().ok_or("无法获取插件目录")?;
        if example {
            plugins::install_example(root)?;
            self.plugins.reload(ctx);
            Ok("已添加示例，启用「文本工具」后试试选中文字并长按中键".into())
        } else {
            plugins::ensure_directory(root)?;
            shell::open(root.to_str().ok_or("无效的插件目录")?)?;
            Ok("将插件文件夹放入目录后，请重新加载".into())
        }
    }

    pub(super) fn plugin_manager(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = self.palette;
        let direct = self.settings.page == Page::PluginsOnly;
        let back_hint = if direct {
            "返回应用搜索"
        } else {
            "返回设置"
        };
        let header = row(ui, 54.);
        super::panel_drag(
            ui,
            "plugins",
            Rect::from_min_max(header.min + vec2(26., 0.), header.max - vec2(316., 0.)),
        );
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
            .on_hover_text(back_hint);
        if back.clicked()
            || ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            if direct {
                self.close_settings(ctx);
            } else {
                self.settings.page = Page::General;
            }
            ctx.request_repaint();
            return;
        }
        ui.painter().text(
            header.left_center() + vec2(32., 0.),
            Align2::LEFT_CENTER,
            "插件管理",
            theme::bold(17.),
            p.text,
        );
        let loading = self.plugins.loading();
        let root = self
            .plugins
            .root
            .as_ref()
            .map_or_else(String::new, |p| p.display().to_string());
        let example = !self
            .plugins
            .catalog
            .plugins
            .iter()
            .any(|p| p.meta.id == "text-tools")
            && !loading
            && button(
                ui,
                right(header, 220., 92.),
                "添加示例",
                p.selected,
                p.accent,
            )
            .on_hover_text("添加可编辑的文本工具示例，不自动启用")
            .clicked();
        let open = button(ui, right(header, 96., 114.), "打开插件目录", p.chip, p.text)
            .on_hover_text(&root)
            .clicked();
        let reload = button(
            ui,
            right(header, 0., 86.),
            if loading {
                "加载中…"
            } else {
                "重新加载"
            },
            p.chip,
            p.text,
        )
        .clicked();
        if open || example {
            self.settings.plugin_message = Some(self.plugin_directory(ctx, example));
        } else if !loading && reload {
            self.settings.plugin_message = Some(Ok("已重新扫描插件目录".into()));
            self.plugins.reload(ctx);
        }
        divider(ui, &p);
        let info = row(ui, 64.);
        line(
            ui,
            info.translate(vec2(0., -11.)),
            "选中文字后长按中键，或在首页输入 / 查看命令。支持剪贴板预览的命令可省略参数。",
            theme::bold(14.),
            p.text,
        );
        line(
            ui,
            info.translate(vec2(0., 11.)),
            "插件以当前用户权限运行，可读写文件和联网。请只启用可信插件，启用和停用立即生效。",
            FontId::proportional(12.5),
            p.subtext,
        );
        divider(ui, &p);
        let catalog = &self.plugins.catalog;
        let mut toggle = None;
        if self.plugins.loading() || (catalog.plugins.is_empty() && catalog.problems.is_empty()) {
            let area = row(ui, 155.);
            let (title, hint) = if self.plugins.loading() {
                ("正在加载插件…", "")
            } else {
                (
                    "还没有安装插件",
                    "点击「添加示例」试用，或把含 plugin.json 的文件夹放入插件目录后重新加载。",
                )
            };
            ui.painter().text(
                area.center() - vec2(0., 14.),
                Align2::CENTER_CENTER,
                title,
                theme::bold(16.),
                p.text,
            );
            ui.painter().text(
                area.center() + vec2(0., 14.),
                Align2::CENTER_CENTER,
                hint,
                FontId::proportional(13.),
                p.subtext,
            );
        } else {
            let conflicts = catalog.conflicts(&self.store.enabled_plugins);
            egui::ScrollArea::vertical()
                .id_salt("plugin_list")
                .max_height(320.)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for plugin in &catalog.plugins {
                        if plugin_row(ui, &p, plugin, &self.store.enabled_plugins, &conflicts) {
                            toggle = Some(&plugin.meta.id);
                        }
                        divider(ui, &p);
                    }
                    for (index, (name, reason)) in catalog.problems.iter().enumerate() {
                        let r = row(ui, 64.);
                        line(
                            ui,
                            r.translate(vec2(0., -11.)),
                            &format!("{name}   ·   加载失败"),
                            theme::bold(14.),
                            warn(&p),
                        );
                        line(
                            ui,
                            r.translate(vec2(0., 11.)),
                            reason,
                            FontId::proportional(13.),
                            p.subtext,
                        );
                        ui.interact(
                            r,
                            ui.make_persistent_id(("plugin_error", index)),
                            Sense::hover(),
                        )
                        .on_hover_text(reason);
                        divider(ui, &p);
                    }
                });
        }
        if let Some(id) = toggle.cloned() {
            self.settings.plugin_message = Some(self.toggle_plugin(&id));
            ctx.request_repaint();
        }
        let (msg, color) = match &self.settings.plugin_message {
            Some(Err(error)) => (error.clone(), warn(&p)),
            Some(Ok(message)) if !self.plugins.loading() => (message.clone(), p.accent),
            _ => (root, p.faint),
        };
        footer(ui, &p, &[("Esc", back_hint)], (msg, color, None));
    }

    pub(super) fn plugin_output(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        enter: bool,
        ctrl_enter: bool,
    ) {
        let Some(task) = &self.plugin_task else {
            return;
        };
        let p = self.palette;
        divider(ui, &p);
        let header = row(ui, 48.);
        let title = Rect::from_min_max(header.min, header.max - vec2(230., 0.));
        line(ui, title, &task.label, theme::bold(14.), p.subtext);
        let mut hints = Vec::new();
        let mut copy = None;
        let mut fill = None;
        match &task.result {
            None => {
                egui::Spinner::new().color(p.accent).paint_at(
                    ui,
                    Rect::from_center_size(header.right_center() - vec2(12., 0.), vec2(17., 17.)),
                );
                hints.push(("Esc", "取消运行"));
            }
            Some(result) => {
                let (text, color) = match result {
                    Ok(text) => {
                        if !text.contains(['\n', '\r'])
                            && text.chars().count() <= crate::translate::MAX_CHARS + 4
                        {
                            hints.push(("Enter", "放回输入框"));
                            if button(
                                ui,
                                right(header, 94., 110.),
                                "放回输入框",
                                p.selected,
                                p.accent,
                            )
                            .clicked()
                                || (enter && !ctrl_enter)
                            {
                                fill = Some(text.clone());
                            }
                        }
                        hints.push((
                            if cfg!(target_os = "macos") {
                                "Cmd+Enter"
                            } else {
                                "Ctrl+Enter"
                            },
                            "复制",
                        ));
                        if button(ui, right(header, 0., 84.), "复制结果", p.chip, p.text).clicked()
                            || ctrl_enter
                        {
                            copy = Some(text.clone());
                        }
                        (text, p.text)
                    }
                    Err(error) => (error, warn(&p)),
                };
                egui::Frame::NONE
                    .inner_margin(egui::Margin {
                        left: 24,
                        right: 24,
                        top: 0,
                        bottom: 16,
                    })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .id_salt("plugin_output")
                            .max_height(285.)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(text)
                                            .size(if result.is_ok() { 20. } else { 14. })
                                            .color(color),
                                    )
                                    .selectable(true)
                                    .wrap(),
                                );
                            });
                    });
                hints.push(("Esc", "返回命令"));
            }
        }
        if let Some(text) = copy {
            ctx.copy_text(text);
            self.notify("已复制插件结果");
        }
        let msg = self
            .notice
            .as_ref()
            .map(|(s, _)| s.clone())
            .unwrap_or_default();
        footer(ui, &p, &hints, (msg, p.accent, None));
        if let Some(text) = fill {
            self.notice = None;
            self.set_query(ctx, View::Result(Kind::Plugin), text);
        }
    }
}
