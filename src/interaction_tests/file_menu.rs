use super::*;

fn find_results(dir: &std::path::Path, entries: &[(&str, bool)]) -> Launcher {
    let mut ui = Launcher::new();
    ui.type_text("find");
    ui.press(Key::Enter);
    ui.app.set_search_directory(dir);
    ui.type_text("demo");
    ui.app.files = Files::Ready(
        entries
            .iter()
            .map(|&(name, is_folder)| everything::Hit {
                name: name.into(),
                path: dir.to_str().unwrap().into(),
                is_folder,
                ..Default::default()
            })
            .collect(),
    );
    ui.app.refresh();
    ui
}

fn label_position(ui: &mut Launcher, name: &str) -> egui::Pos2 {
    rendered_text(ui)
        .into_iter()
        .find(|(text, _)| text == name)
        .unwrap()
        .1
}

fn right_click(ui: &mut Launcher, name: &str) {
    let pos = label_position(ui, name);
    ui.click_button(pos, egui::PointerButton::Secondary);
}

fn drag_result(ui: &mut Launcher, name: &str, end: egui::Pos2, cancel: bool) {
    let bar_y = label_position(ui, "选择目录").y;
    let is_folder = ui
        .app
        .items
        .iter()
        .any(|item| item.title == name && item.kind == Kind::Folder);
    let start = label_position(ui, name);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    ui.frame(vec![Event::PointerMoved(start)]);
    ui.frame(vec![button(start, true)]);
    ui.frame(vec![Event::PointerMoved(start.lerp(end, 0.5))]);
    ui.frame(vec![Event::PointerMoved(end)]);
    assert_eq!(egui::DragAndDrop::has_any_payload(&ui.ctx), is_folder);
    if is_folder {
        let expected = if end.y == bar_y {
            "松开鼠标设置搜索目录"
        } else {
            "拖到这里设置搜索目录"
        };
        assert!(rendered_text(ui).iter().any(|(text, _)| text == expected));
    }
    if cancel {
        ui.press(Key::Escape);
    }
    ui.frame(vec![button(end, false)]);
    ui.frame(vec![]);
    assert!(!egui::DragAndDrop::has_any_payload(&ui.ctx));
    ui.assert_input("demo");
    assert_eq!(ui.app.view, View::Files);
    assert!(ui.app.store.app_dirs.is_empty());
}

#[test]
fn find_drag_result_folder_to_choose_directory_preserves_search_options() {
    let root = tempfile::tempdir().unwrap();
    let name = "demo 项目";
    let dir = root.path().join(name);
    std::fs::create_dir(&dir).unwrap();
    for scoped in [false, true] {
        let mut ui = find_results(root.path(), &[("demo.txt", false), (name, true)]);
        if scoped {
            ui.app
                .file_options
                .directory
                .as_mut()
                .unwrap()
                .include_subdirs = true;
        } else {
            ui.app.file_options.directory = None;
        }
        ui.app.file_options.select_sort(everything::Sort::Modified);
        ui.app.file_options.category = files::Category::Folder;
        let button = label_position(&mut ui, "选择目录");
        let end = if scoped {
            button + vec2(160., 0.)
        } else {
            button
        };
        drag_result(&mut ui, name, end, false);
        let Files::Waiting { options, text, .. } = &ui.app.files else {
            panic!("dropping a result folder should restart the search");
        };
        let scope = options.directory.as_ref().unwrap();
        assert_eq!(scope.path(), dir.to_str().unwrap());
        assert_eq!(scope.include_subdirs, scoped);
        assert_eq!(options.category, files::Category::Folder);
        assert_eq!(options.sort, everything::Sort::Modified);
        assert!(options.descending);
        assert_eq!(text, "demo");
        assert!(ui.app.items.is_empty());
        assert!(dir.is_dir());
    }
}

#[test]
fn find_drag_ignores_files_cancel_and_release_outside_directory_bar() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("demo folder")).unwrap();
    let mut ui = find_results(root.path(), &[("demo folder", true), ("demo.txt", false)]);
    let options = ui.app.file_options.clone();
    let button = label_position(&mut ui, "选择目录");
    for (name, end, cancel) in [
        ("demo.txt", button, false),
        ("demo folder", pos2(300., 32.), false),
        ("demo folder", button, true),
    ] {
        drag_result(&mut ui, name, end, cancel);
        assert_eq!(ui.app.file_options, options);
        assert_eq!(ui.app.items.len(), 2);
        assert!(ui.app.notice.is_none());
    }
}

#[test]
fn find_drag_missing_folder_keeps_the_previous_scope() {
    let root = tempfile::tempdir().unwrap();
    let mut ui = find_results(root.path(), &[("demo missing", true)]);
    let options = ui.app.file_options.clone();
    let button = label_position(&mut ui, "选择目录");
    drag_result(&mut ui, "demo missing", button, false);
    assert_eq!(ui.app.file_options, options);
    assert_eq!(ui.app.items.len(), 1);
    assert!(
        ui.app
            .notice
            .as_ref()
            .unwrap()
            .0
            .contains("有效的本地文件夹")
    );
}

#[test]
fn find_menu_only_offers_elevation_for_programs_and_scripts() {
    let root = tempfile::tempdir().unwrap();
    let entries = [
        ("demo.txt", false),
        ("demo.EXE", false),
        ("demo.bat", false),
        ("demo.Cmd", false),
        ("demo.lnk", false),
        ("demo-folder.exe", true),
    ];
    let mut ui = find_results(root.path(), &entries);
    for (name, _) in entries {
        right_click(&mut ui, name);
        let labels = rendered_text(&mut ui);
        let has = |label| labels.iter().any(|(text, _)| text == label);
        assert!(has("打开所在目录") && has("删除"), "{name}: {labels:?}");
        assert_eq!(
            has("以管理员身份运行"),
            matches!(name, "demo.EXE" | "demo.bat" | "demo.Cmd"),
            "{name}"
        );
        assert!(!has("打开数据目录") && !has("打开原始位置"));
        ui.press(Key::Escape);
        assert!(!egui::Popup::is_any_open(&ui.ctx));
        ui.assert_input("demo");
        assert_eq!(ui.app.view, View::Files);
    }
}

#[test]
fn find_menu_actions_keep_the_query_and_do_not_record_app_launches() {
    let root = tempfile::tempdir().unwrap();
    for (label, error) in [
        ("打开所在目录", "文件可能已经移动或删除"),
        ("以管理员身份运行", "程序可能已经移动或删除"),
    ] {
        let mut ui = find_results(root.path(), &[("demo.txt", false), ("demo.exe", false)]);
        let options = ui.app.file_options.clone();
        let usage = ui.app.store.usage.clone();
        right_click(&mut ui, "demo.exe");
        ui.click_label(label);
        assert!(!ui.app.visible && ui.app.resume_until.is_some());
        let signal = ui.app.signals.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(&signal, Signal::Opened(Err(e)) if e.contains(error)));
        ui.app.sender.send(signal).unwrap();
        ui.app.handle_signals(&ui.ctx);
        ui.frame(vec![]);
        ui.assert_input("demo");
        assert_eq!(ui.app.selected, 1);
        assert_eq!(ui.app.view, View::Files);
        assert_eq!(ui.app.file_options, options);
        assert_eq!(ui.app.store.usage, usage);
        assert!(ui.app.store.recent_apps.is_empty());
    }
}

#[test]
fn find_delete_rejects_a_file_replaced_by_a_directory_and_stays_in_search() {
    let root = tempfile::tempdir().unwrap();
    let replaced = root.path().join("demo.txt");
    std::fs::create_dir(&replaced).unwrap();
    let mut ui = find_results(root.path(), &[("demo.txt", false)]);
    let options = ui.app.file_options.clone();
    right_click(&mut ui, "demo.txt");
    ui.click_label("删除");
    assert!(replaced.is_dir());
    assert!(ui.app.notice.as_ref().unwrap().0.contains("类型已改变"));
    assert!(!egui::Popup::is_any_open(&ui.ctx));
    ui.assert_input("demo");
    assert_eq!(ui.app.file_options, options);
    assert_eq!(ui.app.items.len(), 1);
}

fn wait_for_results(ui: &mut Launcher) {
    let start = Instant::now();
    while ui.app.files.pending() {
        assert!(start.elapsed() < Duration::from_secs(8));
        ui.app.poll_workers(&ui.ctx);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(matches!(ui.app.files, Files::Ready(_)));
}

fn indexed_results(root: &std::path::Path, name: &str) -> Launcher {
    let dir = root.join(name);
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("demo child.txt"), b"child").unwrap();
    std::fs::write(root.join("demo.txt"), b"keep").unwrap();
    let mut ui = Launcher::new();
    ui.type_text("find");
    ui.press(Key::Enter);
    ui.app.set_search_directory(root);
    ui.app.file_options.select_sort(everything::Sort::Name);
    ui.type_text("demo");
    let start = Instant::now();
    loop {
        wait_for_results(&mut ui);
        if ui.app.items.len() == 2 {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "fixture not indexed"
        );
        ui.app.on_query_changed();
    }
    assert!(ui.app.files.hits().iter().any(|hit| {
        hit.is_folder && hit.name == name && std::path::Path::new(&hit.full_path()) == dir
    }));
    ui
}

#[test]
#[ignore = "uses a running Everything index and a temporary directory tree"]
fn live_find_drag_folder_shows_only_matches_inside_it() {
    let root = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let name = "demo 测试, 目录";
    let mut ui = indexed_results(root.path(), name);
    let button = label_position(&mut ui, "选择目录");
    drag_result(&mut ui, name, button, false);
    wait_for_results(&mut ui);
    assert_eq!(ui.app.items.len(), 1);
    assert_eq!(ui.app.items[0].title, "demo child.txt");
    assert_eq!(ui.app.file_options.sort, everything::Sort::Name);
    assert!(root.path().join("demo.txt").is_file());
}

#[test]
#[ignore = "uses Everything and native confirmation dialogs to recycle a temporary fixture"]
fn live_find_delete_cancel_then_confirm() {
    use windows_sys::Win32::UI::{
        Input::KeyboardAndMouse::GetActiveWindow,
        WindowsAndMessaging::{
            GetWindowTextW, IDCANCEL, IDOK, KillTimer, PostMessageW, SetTimer, WM_COMMAND,
        },
    };
    // Only answer the launcher's own modal dialog on this test thread.
    unsafe extern "system" fn answer<const BUTTON: i32>(_: HWND, _: u32, id: usize, _: u32) {
        unsafe {
            let dialog = GetActiveWindow();
            let mut title = [0u16; 32];
            let len = GetWindowTextW(dialog, title.as_mut_ptr(), title.len() as i32);
            if String::from_utf16_lossy(&title[..len as usize]) == "确认删除" {
                KillTimer(std::ptr::null_mut(), id);
                PostMessageW(dialog, WM_COMMAND, BUTTON as usize, 0);
            }
        }
    }

    let _com = shell::init_com().unwrap();
    let root = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let name = "demo 测试, 目录";
    let dir = root.path().join(name);
    let sibling = root.path().join("demo.txt");
    let mut ui = indexed_results(root.path(), name);
    let options = ui.app.file_options.clone();
    for confirm in [false, true] {
        right_click(&mut ui, name);
        let callback = if confirm {
            answer::<IDOK>
        } else {
            answer::<IDCANCEL>
        };
        let timer = unsafe { SetTimer(std::ptr::null_mut(), 0, 50, Some(callback)) };
        assert_ne!(timer, 0);
        ui.click_label("删除");
        unsafe { KillTimer(std::ptr::null_mut(), timer) };
        ui.assert_input("demo");
        assert_eq!(ui.app.file_options, options);
        assert!(!ui.app.files.pending());
        assert_eq!(
            ui.app.items.len(),
            if confirm { 1 } else { 2 },
            "{:?}",
            ui.app.notice
        );
        assert_eq!(
            ui.app.items[ui.app.selected].title,
            if confirm { "demo.txt" } else { name }
        );
        assert_eq!(dir.exists(), !confirm);
        assert_eq!(std::fs::read(&sibling).unwrap(), b"keep");
    }
}
