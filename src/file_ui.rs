//! File result actions, filters and the directory scope for the current search session.
use crate::{
    App, Kind, LaunchMode, divider,
    files::{Category, Directory, Options},
    platform::{everything::Sort, shell},
    search, settings, text_galley,
    theme::Palette,
};
use eframe::egui::{self, Align2, FontId, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use std::path::Path;

/// Capture the exact result path when the drag starts, independent of row selection.
pub(super) struct FolderDrag(pub String);

pub(super) fn file_menu(ui: &mut egui::Ui, target: &str, kind: Kind) -> Option<LaunchMode> {
    ui.set_min_width(152.);
    ui.spacing_mut().interact_size.y = 26.;
    let reveal = ui.button("打开所在目录").clicked();
    let admin = kind == Kind::File
        && search::local_path(target).is_some_and(search::executable)
        && ui.button("以管理员身份运行").clicked();
    ui.separator();
    let delete = ui
        .add_enabled(shell::can_delete(target), egui::Button::new("删除"))
        .on_disabled_hover_text("仅支持删除本地文件和文件夹，不能删除驱动器")
        .clicked();
    let mode = if reveal {
        LaunchMode::Reveal
    } else if admin {
        LaunchMode::RunAsAdmin
    } else if delete {
        LaunchMode::Delete
    } else {
        return None;
    };
    ui.close();
    Some(mode)
}

impl App {
    pub(super) fn delete_file_result(&mut self, ctx: &egui::Context, target: &str, folder: bool) {
        let selected = self.selected;
        match shell::delete(self.hwnd, target, folder) {
            Ok(true) => {
                self.files.remove_deleted(target);
                self.notify("已删除");
            }
            Ok(false) => {}
            Err(e) => self.notify(e),
        }
        self.show(ctx);
        self.selected = selected.min(self.items.len().saturating_sub(1));
    }

    pub(super) fn set_search_directory(&mut self, path: &Path) {
        let Some(mut directory) = Directory::new(path) else {
            self.notify("请选择一个有效的本地文件夹");
            return;
        };
        if let Some(previous) = &self.file_options.directory {
            directory.include_subdirs = previous.include_subdirs;
        }
        self.file_options.directory = Some(directory);
        self.notice = None;
        self.on_query_changed();
    }

    pub(super) fn file_toolbar(&mut self, ui: &mut egui::Ui) {
        let p = self.palette;
        let mut changed = filters(ui, &p, &mut self.file_options);
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.), Sense::hover());
        let row = row.shrink2(vec2(18., 0.)).translate(vec2(0., -3.));
        if let Some(folder) = egui::DragAndDrop::payload::<FolderDrag>(ui.ctx()) {
            let over = directory_drop_zone(ui, &p, row, &folder.0);
            if over && ui.input(|i| i.pointer.primary_released()) {
                self.set_search_directory(Path::new(&folder.0));
                ui.ctx().memory_mut(|m| m.request_focus(crate::input_id()));
                ui.ctx().request_repaint();
            }
            return;
        }
        let choose = Rect::from_center_size(row.left_center() + vec2(42., 0.), vec2(84., 28.));
        if settings::button(ui, choose, "选择目录", p.chip, p.accent).clicked() {
            let current = self.file_options.directory.as_ref().map(Directory::path);
            match shell::pick_directory(self.hwnd, "选择搜索目录", current) {
                Ok(Some(path)) => self.set_search_directory(&path),
                Ok(None) => {}
                Err(_) => self.notify("无法打开目录选择器，可直接拖入文件夹"),
            }
            // Reset blur and idle timers after the modal dialog returns.
            self.show(ui.ctx());
        }

        let left = choose.right_center() + vec2(12., 0.);
        if let Some(dir) = &mut self.file_options.directory {
            let clear = settings::right(row, 0., 70.).shrink2(vec2(0., 3.));
            let recursive = settings::right(row, 82., 100.);
            let path = text_galley(
                ui.painter(),
                dir.path(),
                FontId::proportional(13.),
                p.text,
                (recursive.left() - left.x - 10.).max(0.),
            );
            let rect = Align2::LEFT_CENTER.anchor_size(left, path.size());
            ui.painter().galley(rect.min, path, p.text);
            ui.interact(
                rect,
                ui.make_persistent_id("search_directory"),
                Sense::hover(),
            )
            .on_hover_text(dir.path());
            changed |= ui
                .place(
                    recursive,
                    egui::Checkbox::new(
                        &mut dir.include_subdirs,
                        egui::RichText::new("包含子目录").size(13.).color(p.subtext),
                    ),
                )
                .changed();
            if tab(ui, &p, clear, "清除范围", false, "").clicked() {
                self.file_options.directory = None;
                changed = true;
            }
        } else {
            ui.painter().text(
                left,
                Align2::LEFT_CENTER,
                "全部位置  ·  可将搜索结果或资源管理器中的文件夹拖到这里",
                FontId::proportional(13.),
                p.faint,
            );
        }
        if changed {
            self.notice = None;
            self.on_query_changed();
            ui.ctx().memory_mut(|m| m.request_focus(crate::input_id()));
            ui.ctx().request_repaint();
        }
    }
}

fn directory_drop_zone(ui: &egui::Ui, p: &Palette, row: Rect, target: &str) -> bool {
    let zone = row.shrink2(vec2(0., 3.));
    let over = ui.rect_contains_pointer(zone);
    let painter = ui.painter();
    painter.rect_filled(zone, 7., if over { p.selected } else { p.chip });
    painter.rect_stroke(
        zone,
        7.,
        Stroke::new(if over { 1.5 } else { 1. }, p.accent),
        StrokeKind::Inside,
    );
    let hint = if over {
        "松开鼠标设置搜索目录"
    } else {
        "拖到这里设置搜索目录"
    };
    let label = painter.text(
        zone.left_center() + vec2(12., 0.),
        Align2::LEFT_CENTER,
        hint,
        crate::theme::bold(13.),
        p.accent,
    );
    let path = text_galley(
        painter,
        target,
        FontId::proportional(13.),
        p.text,
        (zone.right() - label.right() - 24.).max(0.),
    );
    let rect = Align2::LEFT_CENTER.anchor_size(label.right_center() + vec2(12., 0.), path.size());
    painter.galley(rect.min, path, p.text);
    over
}

fn filters(ui: &mut egui::Ui, p: &Palette, options: &mut Options) -> bool {
    let previous = (options.category, options.sort, options.descending);
    divider(ui, p);
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 42.), Sense::hover());
    let mut x = row.left() + 18.;
    for (category, label, width) in [
        (Category::All, "全部", 42.),
        (Category::Exe, "EXE", 44.),
        (Category::Document, "文档", 42.),
        (Category::Image, "图片", 42.),
        (Category::Video, "视频", 42.),
        (Category::Audio, "音频", 42.),
        (Category::Archive, "压缩包", 56.),
        (Category::Script, "脚本", 42.),
        (Category::Folder, "文件夹", 56.),
    ] {
        let rect =
            Rect::from_center_size(pos2(x + width / 2., row.center().y), vec2(width - 2., 28.));
        if tab(ui, p, rect, label, options.category == category, "").clicked() {
            options.category = category;
        }
        x += width;
    }
    ui.painter().rect_filled(
        Rect::from_center_size(pos2(x + 7., row.center().y), vec2(1., 18.)),
        0.,
        p.divider,
    );
    x += 14.;
    for (sort, label, width) in [
        (Sort::Relevance, "相关", 46.),
        (Sort::Name, "名称", 52.),
        (Sort::Size, "大小", 52.),
        (Sort::Created, "创建时间", 76.),
        (Sort::Modified, "修改时间", 76.),
    ] {
        let rect =
            Rect::from_center_size(pos2(x + width / 2., row.center().y), vec2(width - 2., 28.));
        let selected = options.sort == sort;
        let arrow = if !selected || sort == Sort::Relevance {
            ""
        } else if options.descending {
            " ↓"
        } else {
            " ↑"
        };
        let response = tab(ui, p, rect, label, selected, arrow);
        if response.clicked() {
            options.select_sort(sort);
        }
        if sort != Sort::Relevance {
            response.on_hover_text(format!("按{label}排序，再点一次切换升降序"));
        }
        x += width;
    }
    (options.category, options.sort, options.descending) != previous
}

fn tab(
    ui: &mut egui::Ui,
    p: &Palette,
    rect: Rect,
    label: &str,
    selected: bool,
    arrow: &str,
) -> egui::Response {
    let response = ui
        .interact(
            rect,
            ui.make_persistent_id(("file_filter", label)),
            Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
    if selected || response.hovered() {
        ui.painter()
            .rect_filled(rect, 7., if selected { p.selected } else { p.hover });
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        format!("{label}{arrow}"),
        FontId::proportional(12.5),
        if selected { p.accent } else { p.subtext },
    );
    response
}
