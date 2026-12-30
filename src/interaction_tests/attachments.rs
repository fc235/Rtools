use super::*;
use egui::OutputCommand;
use selection::{Attachment, Selection};

// The Chromium fixture is still in the foreground. Run the real middle
// signal and worker without registering hotkeys or moving the system mouse.
pub(crate) fn check_middle_picture(
    window: isize,
    recent: selection::Recent,
    animated: bool,
) -> Result<(), &'static str> {
    let mut ui = Launcher::new();
    ui.app.recent = Some(recent);
    ui.app.store.shortcuts.middle_panel = true;
    ui.app.hide(&ui.ctx);
    ui.app
        .sender
        .send(Signal::Middle(window))
        .map_err(|_| "middle signal")?;
    let start = Instant::now();
    while !ui.app.visible {
        if start.elapsed() > Duration::from_secs(6) {
            return Err("middle panel did not appear");
        }
        ui.app.handle_signals(&ui.ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    ui.frame(vec![]);
    if ui.app.view != View::Selection
        || !ui.app.panel.text.is_empty()
        || ui.app.panel.editing
        || ui.app.panel.from_clipboard
    {
        return Err("middle panel did not show the image");
    }
    if animated {
        if !rendered_text(&mut ui)
            .iter()
            .any(|(s, _)| s.contains("动图截取"))
            || !ui
                .app
                .items
                .first()
                .is_some_and(|item| item.title.contains("GIF"))
        {
            return Err("playing GIF was flattened into a single image");
        }
        let Some(selection::Content::Gif(gif)) =
            ui.app.panel.attachment.as_ref().map(|a| &a.content)
        else {
            return Err("missing animation");
        };
        // Verify the encoded export independently of the preview and labels.
        use image::{AnimationDecoder, codecs::gif::GifDecoder};
        let decoder =
            GifDecoder::new(std::io::Cursor::new(&gif.bytes)).map_err(|_| "invalid GIF")?;
        let mut colors = Vec::new();
        for frame in decoder.into_frames() {
            let frame = frame.map_err(|_| "invalid GIF frame")?;
            let pixels = frame.buffer();
            colors.push(pixels.get_pixel(pixels.width() / 2, pixels.height() / 2).0);
        }
        if !colors.contains(&[255, 0, 0, 255]) || !colors.contains(&[0, 0, 255, 255]) {
            return Err("the exported chat GIF lost its red or blue frame");
        }
        return Ok(());
    }
    if !rendered_text(&mut ui)
        .iter()
        .any(|(s, _)| s.contains("图片截取"))
    {
        return Err("expected a still image");
    }
    let commands = ui.frame_commands(keystroke(Key::Enter).into());
    if !matches!(commands.as_slice(), [OutputCommand::CopyImage(image)]
        if image.pixels()[image.width() / 2 + image.width() * (image.height() / 2)] == Color32::RED)
    {
        return Err("middle panel did not retain the red image");
    }
    Ok(())
}

pub(super) fn two_frame_gif() -> Vec<u8> {
    use image::{Delay, Frame, Rgba, RgbaImage, codecs::gif::GifEncoder};
    let mut bytes = Vec::new();
    let frames = [[255, 0, 0, 255], [0, 0, 255, 255]].map(|color| {
        Frame::from_parts(
            RgbaImage::from_pixel(32, 16, Rgba(color)),
            0,
            0,
            Delay::from_numer_denom_ms(100, 1),
        )
    });
    GifEncoder::new(&mut bytes).encode_frames(frames).unwrap();
    bytes
}

#[test]
fn gif_file_offers_animation_and_preserves_file_actions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("表情.GIF");
    std::fs::write(&path, two_frame_gif()).unwrap();
    let files = Attachment::files(vec![path.to_str().unwrap().to_owned()]);
    let mut ui = Launcher::new();
    ui.app.show_capture(
        &ui.ctx,
        SelectionTarget::Panel,
        Some(Selection::Attachment(files)),
    );
    ui.frame(vec![]);
    assert_eq!(ui.app.items[0].title, "复制 GIF 动图");
    assert_eq!(ui.app.items[1].action, Action::CopyPaths);
    assert_eq!(ui.app.items[2].action, Action::CopyNames);
    assert!(rendered_text(&mut ui).iter().any(|(s, _)| s == "表情.GIF"));
    ui.type_text("gif");
    assert_eq!(ui.app.items.len(), 1);
    assert_eq!(ui.app.items[0].title, "复制 GIF 动图");
}

#[test]
fn gif_preview_advances_and_loops_on_the_same_texture() {
    let mut ui = Launcher::new();
    let gif = Attachment::gif(two_frame_gif(), selection::GifSource::Clipboard).unwrap();
    ui.app.show_capture(
        &ui.ctx,
        SelectionTarget::Panel,
        Some(Selection::Attachment(gif)),
    );
    let mut render = |time| {
        let mut frame = eframe::Frame::_new_kittest();
        let output = ui.ctx.run_ui(
            egui::RawInput {
                time: Some(time),
                ..Default::default()
            },
            |root| eframe::App::ui(&mut ui.app, root, &mut frame),
        );
        let update = output.textures_delta.set.iter().find_map(|(id, deltas)| {
            let egui::ImageData::Color(image) = &deltas.last()?.image;
            (image.resolution() == [32, 16]).then(|| (*id, image.pixels()[0]))
        });
        output.drop_without_applying_deltas();
        update
    };
    let (id, first) = render(1.).unwrap();
    assert_eq!(first, Color32::RED);
    assert_eq!(render(1.05), None);
    assert_eq!(render(1.11), Some((id, Color32::BLUE)));
    assert_eq!(render(1.22), Some((id, Color32::RED)));
}

fn files() -> Selection {
    Selection::Attachment(Attachment::files(vec![
        r"C:\下载\quit.exe".into(),
        r"D:\项目 文件\计划.txt".into(),
    ]))
}

#[test]
fn selected_files_stay_out_of_translation_and_commands() {
    for target in [SelectionTarget::Panel, SelectionTarget::Translate] {
        let mut ui = Launcher::new();
        ui.app.show_capture(&ui.ctx, target, Some(files()));
        ui.frame(vec![]);
        ui.assert_input("");
        assert_eq!(ui.app.view, View::Selection);
        assert!(!ui.app.panel.editing && !ui.app.panel.from_clipboard);
        assert!(ui.app.panel.text.is_empty());
        ui.app.translate_own(&ui.ctx);
        assert!(ui.app.tr_rx.is_none() && ui.app.plugin_task.is_none());
        assert_eq!(ui.app.items.len(), 2);
        assert_eq!(ui.app.items[0].action, Action::CopyPaths);
        let commands = ui.frame_commands(keystroke(Key::Enter).into());
        assert!(
            matches!(commands.as_slice(), [OutputCommand::CopyText(s)] if s == "C:\\下载\\quit.exe\r\nD:\\项目 文件\\计划.txt")
        );
        ui.type_text("name");
        assert_eq!(ui.app.items.len(), 1);
        let commands = ui.frame_commands(keystroke(Key::Enter).into());
        assert!(
            matches!(commands.as_slice(), [OutputCommand::CopyText(s)] if s == "quit.exe\r\n计划.txt")
        );
        ui.press(Key::Escape);
        ui.click_label("用剪贴板");
        ui.wait_for_preview(); // invalid owner, keep the previous selection
        assert!(ui.app.panel.attachment.is_some() && !ui.app.panel.editing);
        ui.click_label("清空");
        assert!(ui.app.panel.attachment.is_none() && ui.app.panel.editing);
        ui.type_text("hello");
        ui.press(Key::Enter);
        assert_eq!(ui.app.items[0].action, Action::Translate("hello".into()));
    }
}

#[test]
fn displayed_image_is_labelled_and_copied_only_on_request() {
    let mut ui = Launcher::new();
    let pixels = image::RgbaImage::from_pixel(140, 100, image::Rgba([50, 60, 70, 255]));
    let selection = Selection::Attachment(Attachment {
        content: selection::Content::VisibleImage(pixels.clone()),
        thumbnail: Some(pixels),
    });
    ui.app
        .show_capture(&ui.ctx, SelectionTarget::Panel, Some(selection));
    ui.frame(vec![]);
    assert!(
        rendered_text(&mut ui)
            .iter()
            .any(|(s, _)| s.contains("图片截取") && s.contains("140 × 100"))
    );
    assert!(ui.app.panel.text.is_empty() && !ui.app.panel.editing);
    assert!(!ui.app.panel.from_clipboard && ui.app.tr_rx.is_none() && ui.app.plugin_task.is_none());
    assert_eq!(ui.app.items.len(), 1);
    assert!(ui.app.items[0].subtitle.contains("屏幕显示尺寸"));
    let commands = ui.frame_commands(keystroke(Key::Enter).into());
    assert!(
        matches!(commands.as_slice(), [OutputCommand::CopyImage(image)]
        if image.resolution() == [140, 100] && image.pixels()[0] == Color32::from_rgb(50,60,70))
    );
}

#[test]
fn image_paste_shows_a_thumbnail_and_only_copies_full_pixels_on_request() {
    let mut ui = Launcher::new();
    ui.frame(vec![Event::PasteImage(Arc::new(egui::ColorImage::filled(
        [1200, 400],
        Color32::from_rgb(37, 58, 221),
    )))]);
    ui.wait_for_preview_in(View::Apps);
    assert!(ui.app.panel.from_clipboard);
    ui.assert_input("");
    let mut frame = eframe::Frame::_new_kittest();
    let output = ui.ctx.run_ui(egui::RawInput::default(), |root| {
        eframe::App::ui(&mut ui.app, root, &mut frame);
    });
    assert!(output.shapes.iter().any(|s| matches!(&s.shape,
        egui::Shape::Mesh(mesh) if mesh.texture_id != egui::TextureId::default()
            && mesh.calc_bounds().size() == vec2(360., 120.))));
    output.drop_without_applying_deltas();
    ui.click_label("查看操作");
    assert_eq!(ui.app.view, View::Selection);
    assert_eq!(ui.app.items.len(), 1);
    assert_eq!(ui.app.items[0].action, Action::CopyImage);
    let commands = ui.frame_commands(keystroke(Key::Enter).into());
    assert!(
        matches!(commands.as_slice(), [OutputCommand::CopyImage(image)]
        if image.resolution() == [1200, 400] && image.pixels()[0] == Color32::from_rgb(37, 58, 221))
    );
    ui.press(Key::Escape);
    assert_eq!(ui.app.view, View::Apps);
    assert!(ui.app.panel.attachment.is_none());
}

#[test]
fn home_preview_does_not_displace_a_query_or_survive_a_cancelled_read() {
    let mut ui = Launcher::new();
    let late = ui.pending_clipboard();
    ui.type_text("wx");
    assert!(
        late.send(Some(selection_ui::Preview {
            content: files(),
            from_clipboard: false
        }))
        .is_err()
    );
    ui.assert_input("wx");
    ui.press(Key::Escape);
    ui.pending_clipboard()
        .send(Some(selection_ui::Preview {
            content: files(),
            from_clipboard: false,
        }))
        .unwrap();
    ui.wait_for_preview_in(View::Apps);
    assert!(rendered_text(&mut ui).iter().any(|(s, _)| s == "选中内容"));
    ui.type_text("wx");
    ui.assert_input("wx");
    assert_eq!(ui.app.items[0].title, "微信");
    assert!(ui.app.panel.attachment.is_none());
}
