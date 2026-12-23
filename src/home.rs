//! Optional icon grid for the empty launcher. Search results keep their own selection.
use super::{
    Action, App, AppRecord, Icons, Item, Kind, Palette, divider, egui, glyph, settings,
    text_galley, theme,
};
use egui::{Align2, Color32, FontId, Rect, Sense, pos2, vec2};

const COLUMNS: usize = 8;
const PREVIEW: usize = COLUMNS * 2;

enum Edit {
    TogglePin(AppRecord),
    Forget(String),
}

impl App {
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
                                launch = Some(record.clone());
                            }
                            response.context_menu(|ui| {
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
        if let Some(record) = launch {
            self.run(
                ctx,
                Item::new(Kind::App, record.name, "", Action::Launch(record.target)),
                false,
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
