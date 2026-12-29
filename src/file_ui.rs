//! One compact, always visible toolbar in file mode (no popup clipped by the window).
use crate::{
    divider,
    files::{Category, Options},
    platform::everything::Sort,
    theme::Palette,
};
use eframe::egui::{self, Align2, FontId, Rect, Sense, pos2, vec2};

pub fn toolbar(ui: &mut egui::Ui, p: &Palette, options: &mut Options) -> bool {
    let previous = *options;
    divider(ui, p);
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 42.), Sense::hover());
    let mut x = row.left() + 18.;
    #[cfg(target_os = "macos")]
    const EXE_LABEL: &str = "应用";
    #[cfg(not(target_os = "macos"))]
    const EXE_LABEL: &str = "EXE";
    for (category, label, width) in [
        (Category::All, "全部", 42.),
        (Category::Exe, EXE_LABEL, 44.),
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
    *options != previous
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
