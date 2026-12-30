//! Accept local applications and search directories by reference. Never read their contents, run them,
//! move them, or implicitly add the whole directory containing a dropped file.
use crate::{App, Mode, View, results, search, settings, theme};
use eframe::egui::{self, Align2, FontId, Stroke, StrokeKind, vec2};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

fn normalize(input: &str) -> Option<PathBuf> {
    let path = std::path::absolute(search::local_path(input)?).ok()?;
    let normalized: PathBuf = path.components().collect();
    normalized.parent()?; // Do not add a whole drive, even via D:\foo\..
    Some(normalized)
}

fn insert(paths: &mut Vec<PathBuf>, path: PathBuf) -> bool {
    if paths
        .iter()
        .any(|p| p.as_os_str().eq_ignore_ascii_case(&path))
    {
        return false;
    }
    paths.push(path);
    true
}

#[test]
fn local_directories_are_validated_and_deduplicated() {
    for path in [r"not-a-path", r"C:\", r"C:\Windows\..", r"\\server\share"] {
        assert!(normalize(path).is_none());
    }
    let dir = std::env::temp_dir();
    let mut dirs = Vec::new();
    assert!(insert(
        &mut dirs,
        normalize(&dir.to_string_lossy()).unwrap()
    ));
    assert!(!insert(
        &mut dirs,
        normalize(&dir.to_string_lossy().to_uppercase()).unwrap()
    ));
    assert_eq!(dirs, [dir]);
}

fn collect(
    dropped: Vec<egui::DroppedFileHandle>,
    dirs: &mut Vec<PathBuf>,
    files: &mut Vec<PathBuf>,
) -> Result<String, String> {
    let mut added = 0;
    let mut duplicate = 0;
    let mut invalid = 0;
    for item in dropped {
        let Some(path) = item.path().to_str().and_then(normalize) else {
            invalid += 1;
            continue;
        };
        let inserted = if path.is_dir() {
            insert(dirs, path)
        } else if search::app_file(&path) && path.is_file() {
            insert(files, path)
        } else {
            invalid += 1;
            continue;
        };
        if inserted {
            added += 1;
        } else {
            duplicate += 1;
        }
    }
    if added == 0 {
        return Err(if invalid > 0 {
            "请拖入本地 EXE、BAT、CMD、快捷方式或文件夹"
        } else {
            "已添加过这些项目"
        }
        .into());
    }
    let mut status = format!("已添加 {added} 项");
    if duplicate > 0 {
        status.push_str(&format!("，重复 {duplicate} 项"));
    }
    if invalid > 0 {
        status.push_str(&format!("，不支持 {invalid} 项"));
    }
    Ok(status)
}

impl App {
    fn accepts_drop(&self) -> bool {
        self.visible
            && match self.view {
                View::Apps => matches!(results::parse_mode(&self.query), Mode::Apps(_)),
                View::Settings => self.settings.page == settings::Page::General,
                View::Files => true,
                _ => false,
            }
    }

    pub(super) fn on_focus_lost(&mut self, ctx: &egui::Context, dragging: bool) {
        if self.accepts_drop() {
            // Explorer takes focus before sending DragEnter. Stay visible while
            // the button is held, and allow Drop to arrive just after release.
            let now = Instant::now();
            if dragging {
                self.drop_grace = Some(now + Duration::from_millis(140));
            }
            if self.drop_grace.is_some_and(|until| until > now) {
                ctx.request_repaint_after(Duration::from_millis(20));
                return;
            }
        }
        self.hide_on_blur(ctx);
    }

    pub(super) fn handle_drops(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
        if dropped.is_empty() || !self.accepts_drop() {
            return;
        }
        if self.view == View::Files {
            match dropped.as_slice() {
                [item] => self.set_search_directory(item.path()),
                _ => self.notify("请一次拖入一个文件夹"),
            }
        } else if self.view == View::Settings {
            let draft = &mut self.settings;
            draft.recording = None;
            draft.error = None;
            draft.drop_note = None;
            match collect(dropped, &mut draft.dirs, &mut draft.app_files) {
                Ok(note) => draft.drop_note = Some(format!("{note}，保存后生效")),
                Err(error) => draft.error = Some(error),
            }
        } else {
            let mut next = self.store.clone();
            match collect(dropped, &mut next.app_dirs, &mut next.app_files) {
                Err(error) => self.notify(error),
                Ok(note) => match next.save() {
                    Err(error) => self.notify(error),
                    Ok(()) => {
                        if self.apply_store(ctx, next) {
                            self.notify(format!("{note}，正在更新目录索引…"));
                        } else {
                            self.notify(format!("{note}，输入名称即可打开"));
                        }
                    }
                },
            }
        }
        self.show(ctx);
    }

    pub(super) fn paint_drop_target(&self, ui: &egui::Ui) {
        if !ui.input(|i| !i.raw.hovered_files.is_empty()) || !self.accepts_drop() {
            return;
        }
        let p = self.palette;
        let painter = ui.ctx().layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("drop_apps"),
        ));
        let r = ui.max_rect().shrink(4.);
        painter.rect_filled(r, 9., p.card);
        painter.rect_filled(r, 9., p.selected);
        painter.rect_stroke(r, 9., Stroke::new(1.5, p.accent), StrokeKind::Inside);
        let center = r.center();
        let (title, hint) = match self.view {
            View::Files => (
                "松开鼠标设置搜索目录",
                "请拖入一个本地文件夹，仅用于本次搜索",
            ),
            View::Settings => ("松开鼠标添加本地应用", "只添加到列表，保存后生效"),
            _ => (
                "松开鼠标添加本地应用",
                "支持 EXE、BAT、CMD、快捷方式和文件夹，不会自动运行",
            ),
        };
        painter.text(
            center - vec2(0., 10.),
            Align2::CENTER_CENTER,
            title,
            theme::bold(15.),
            p.accent,
        );
        painter.text(
            center + vec2(0., 11.),
            Align2::CENTER_CENTER,
            hint,
            FontId::proportional(12.),
            p.subtext,
        );
    }
}
