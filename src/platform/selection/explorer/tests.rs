use super::*;

#[test]
#[ignore = "embeds an Explorer folder view in a hidden window with temporary files"]
fn live_explorer_selection() {
    use std::{
        ptr::{null, null_mut},
        time::{Duration, Instant},
    };
    use windows::{
        Win32::{
            Foundation::{HWND, RECT},
            System::Com::CLSCTX_INPROC_SERVER,
            UI::Shell::{
                EBO_NOPERSISTVIEWSTATE, ExplorerBrowser, IExplorerBrowser, IShellItem,
                SHCreateItemFromParsingName, SVGIO_ALLVIEW, SVSI_SELECT,
            },
        },
        core::PCWSTR,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let folder = tempfile::tempdir().unwrap();
    let image = folder.path().join("图 1.png");
    let sub = folder.path().join("文件夹");
    std::fs::write(&image, include_bytes!("../../../../assets/rtools.png")).unwrap();
    std::fs::create_dir(&sub).unwrap();
    let _com = crate::platform::shell::init_com().unwrap();
    unsafe {
        let parent = CreateWindowExW(
            0,
            windows_sys::w!("STATIC"),
            null(),
            WS_POPUP,
            0,
            0,
            400,
            300,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        assert!(!parent.is_null());
        let browser: IExplorerBrowser =
            CoCreateInstance(&ExplorerBrowser, None, CLSCTX_INPROC_SERVER).unwrap();
        browser
            .Initialize(
                HWND(parent),
                &RECT {
                    right: 400,
                    bottom: 300,
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        browser.SetOptions(EBO_NOPERSISTVIEWSTATE).unwrap();
        let name = crate::platform::wide(folder.path().to_str().unwrap());
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None).unwrap();
        browser.BrowseToObject(&item, 0).unwrap();
        let start = Instant::now();
        let view = loop {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if let Ok(view) = browser.GetCurrentView::<IFolderView2>()
                && view.ItemCount(SVGIO_ALLVIEW).ok() == Some(2)
            {
                break view;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(Explorer::selected_paths(&view).is_none());
        view.SelectItem(0, SVSI_SELECT.0 as u32).unwrap();
        assert_eq!(Explorer::selected_paths(&view).unwrap().len(), 1);
        view.SelectItem(1, SVSI_SELECT.0 as u32).unwrap();
        let paths = Explorer::selected_paths(&view).unwrap();
        drop(view);
        browser.Destroy().unwrap();
        DestroyWindow(parent);
        assert_eq!(paths.len(), 2);
        for expected in [image, sub] {
            assert!(paths.iter().any(|p| std::path::Path::new(p) == expected));
        }
    }
}

#[test]
#[ignore = "requires the Windows desktop shell, does not change or read selected items"]
fn live_desktop_view() {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowExW;
    let _com = crate::platform::shell::init_com().unwrap();
    unsafe {
        let mut host = null_mut();
        loop {
            host = FindWindowExW(null_mut(), host, null(), null());
            assert!(!host.is_null(), "desktop view missing");
            if !matches!(
                window_class(host as isize).as_deref(),
                Some("Progman" | "WorkerW")
            ) {
                continue;
            }
            let view = FindWindowExW(
                host,
                null_mut(),
                windows_sys::w!("SHELLDLL_DefView"),
                null(),
            );
            if view.is_null() {
                continue;
            }
            let control = FindWindowExW(view, null_mut(), windows_sys::w!("SysListView32"), null());
            assert!(!control.is_null());
            let focus = Focus {
                window: host as isize,
                control: control as isize,
                pid: 0,
            };
            assert!(Explorer::focused(focus).unwrap().folder_view().is_some());
            break;
        }
    }
}
