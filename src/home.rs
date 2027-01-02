//! Optional icon grid for the empty launcher. Search results keep their own selection.
use super::{
    Action, App, AppRecord, Icons, Item, Kind, LaunchMode, Palette, divider, egui, glyph, search,
    settings, text_galley, theme,
};
use egui::{Align2, Color32, FontId, Rect, Sense, pos2, vec2};

const COLUMNS: usize = 8;
const PREVIEW: usize = COLUMNS * 2;

enum Edit {
    TogglePin(AppRecord),
    Forget(String),
}

/// Shared by application results and both groups on the full home screen.
pub(super) fn app_menu(
    ui: &mut egui::Ui,
    target: &str,
    store: &crate::store::Store,
) -> Option<LaunchMode> {
    let path = search::local_path(target);
    ui.set_min_width(152.);
    ui.spacing_mut().interact_size.y = 26.;
    let reveal = ui
        .add_enabled(path.is_some(), egui::Button::new("打开原始位置"))
        .on_disabled_hover_text("此应用没有可定位的本地文件")
        .clicked();
    let saved = store.app_data_dir(target);
    let choose = ui.input(|i| i.modifiers.shift);
    let data = ui
        .button(if choose {
            "指定数据目录…"
        } else {
            "打开数据目录"
        })
        .on_hover_ui(|ui| {
            if let Some(dir) = saved {
                ui.label(dir.display().to_string());
            }
            ui.label("按住 Shift 点击可指定并记住数据目录");
        })
        .clicked();
    let reset = saved.is_some() && ui.button("恢复自动定位数据目录").clicked();
    let admin = ui
        .add_enabled(
            path.is_some_and(search::app_file),
            egui::Button::new("以管理员身份运行"),
        )
        .on_disabled_hover_text("仅支持本地程序、脚本及其快捷方式")
        .clicked();
    let mode = if reveal {
        LaunchMode::RevealOriginal
    } else if data {
        LaunchMode::DataDirectory { choose }
    } else if reset {
        LaunchMode::ResetDataDirectory
    } else if admin {
        LaunchMode::RunAsAdmin
    } else {
        return None;
    };
    ui.close();
    Some(mode)
}

impl App {
    pub(super) fn choose_data_directory(
        &mut self,
        ctx: &egui::Context,
        target: &str,
        title: &str,
    ) -> bool {
        let current = self.store.app_data_dir(target).and_then(|p| p.to_str());
        let title = format!("为「{title}」指定数据目录");
        let selected = crate::shell::pick_directory(self.hwnd, &title, current);
        self.show(ctx);
        let path = match selected {
            Ok(Some(path)) if path.to_str().and_then(search::local_path).is_some() => path,
            Ok(None) => return false,
            _ => {
                self.notify("请选择有效的本地数据目录");
                return false;
            }
        };
        if let Err(e) = self.store.save_app_data_dir(target, Some(path)) {
            self.notify(e);
            return false;
        }
        true
    }

    pub(super) fn aggregate_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = self.palette;
        divider(ui, &p);
        let mut launch = None;
        let mut edit = None;
        let recent: Vec<_> = self
            .store
            .recent_apps
            .iter()
            .filter(|a| !self.store.is_pinned(&a.target))
            .collect();
        let pinned: Vec<_> = self.store.pinned_apps.iter().collect();
        egui::ScrollArea::vertical()
            .id_salt("home_apps")
            .max_height(438.)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (title, apps, fixed) in [("已固定", pinned, true), ("最近使用", recent, false)]
                {
                    if apps.is_empty() && (fixed || !self.store.pinned_apps.is_empty()) {
                        continue;
                    }
                    let header = settings::row(ui, 40.);
                    ui.painter().text(
                        header.left_center(),
                        Align2::LEFT_CENTER,
                        title,
                        theme::bold(14.),
                        p.subtext,
                    );
                    if !fixed && apps.len() > PREVIEW {
                        let label = if self.aggregate_expanded {
                            "收起"
                        } else {
                            "展开"
                        };
                        if settings::button(
                            ui,
                            settings::right(header, 0., 58.).shrink2(vec2(0., 4.)),
                            label,
                            p.chip,
                            p.accent,
                        )
                        .clicked()
                        {
                            self.aggregate_expanded = !self.aggregate_expanded;
                        }
                    }
                    if apps.is_empty() {
                        let hint = settings::row(ui, 46.);
                        ui.painter().text(
                            hint.left_center() - vec2(0., 6.),
                            Align2::LEFT_CENTER,
                            "搜索应用并从这里启动，最近使用的应用就会出现在这里。",
                            FontId::proportional(14.),
                            p.faint,
                        );
                    }
                    let count = if fixed || self.aggregate_expanded {
                        apps.len()
                    } else {
                        apps.len().min(PREVIEW)
                    };
                    for row in apps[..count].chunks(COLUMNS) {
                        let area = ui
                            .allocate_exact_size(vec2(ui.available_width(), 80.), Sense::hover())
                            .0
                            .shrink2(vec2(12., 0.));
                        let width = area.width() / COLUMNS as f32;
                        for (i, &record) in row.iter().enumerate() {
                            let rect = Rect::from_min_size(
                                area.min + vec2(i as f32 * width, 0.),
                                vec2(width, area.height()),
                            )
                            .shrink(2.);
                            let response = tile(ui, rect, record, &mut self.icons, &p);
                            if response.clicked() {
                                launch = Some((record.clone(), LaunchMode::Open));
                            }
                            response.context_menu(|ui| {
                                if let Some(mode) = app_menu(ui, &record.target, &self.store) {
                                    launch = Some((record.clone(), mode));
                                }
                                ui.separator();
                                if ui
                                    .button(if fixed {
                                        "取消固定"
                                    } else {
                                        "固定到首页"
                                    })
                                    .clicked()
                                {
                                    edit = Some(Edit::TogglePin(record.clone()));
                                    ui.close();
                                }
                                if !fixed && ui.button("移除最近记录").clicked() {
                                    edit = Some(Edit::Forget(record.target.clone()));
                                    ui.close();
                                }
                            });
                        }
                    }
                }
                ui.add_space(8.);
            });
        if let Some(change) = edit {
            let mut next = self.store.clone();
            match change {
                Edit::TogglePin(record) => next.toggle_pin(&record),
                Edit::Forget(target) => next.forget_recent(&target),
            }
            match next.save() {
                Ok(()) => self.store = next,
                Err(reason) => self.notify(reason),
            }
            ctx.request_repaint();
        }
        self.draw_search_footer(ui);
        if let Some((record, mode)) = launch {
            self.run(
                ctx,
                Item::new(Kind::App, record.name, "", Action::Launch(record.target)),
                mode,
            );
        }
    }
}

fn tile(
    ui: &mut egui::Ui,
    rect: Rect,
    app: &AppRecord,
    icons: &mut Icons,
    p: &Palette,
) -> egui::Response {
    let resp = ui
        .interact(
            rect,
            ui.make_persistent_id(("home_app", &app.target)),
            Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!("{}\n{}", app.name, app.target));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &app.name));
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let paint = ui.painter();
    if resp.hovered() || resp.has_focus() {
        paint.rect_filled(rect, 10., p.selected);
    }
    let center = pos2(rect.center().x, rect.top() + 26.);
    let icon = Rect::from_center_size(center, vec2(36., 36.));
    if let Some(texture) = icons.get(&app.target) {
        paint.image(
            texture.id(),
            icon,
            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            Color32::WHITE,
        );
    } else {
        paint.rect_filled(icon, 9., p.selected);
        paint.text(
            center,
            Align2::CENTER_CENTER,
            glyph::APP,
            theme::icon_font(19.),
            p.accent,
        );
    }
    let label = text_galley(
        paint,
        &app.name,
        FontId::proportional(13.),
        p.text,
        rect.width() - 6.,
    );
    paint.galley(center + vec2(0., 33.) - label.size() / 2., label, p.text);
    resp
}
