use super::*;

mod native;

fn point_selection(automation: &IUIAutomation, drag: Drag) -> Option<String> {
    match candidate_at(automation, drag)?.resolve(automation, drag)? {
        Selection::Preview(text) => Some(text),
        _ => None,
    }
}

const FOCUS: Focus = Focus {
    window: 1,
    control: 2,
    pid: 3,
};

#[test]
fn only_a_drag_inside_one_control_is_remembered() {
    let (tx, rx) = mpsc::channel();
    let mut tracker = Tracker::new(Recent(tx));
    let now = Instant::now();
    for (end, point) in [
        (Some(FOCUS), (11, 12)),
        (None, (25, 30)),
        (
            Some(Focus {
                control: 12,
                ..FOCUS
            }),
            (25, 30),
        ),
    ] {
        tracker.update(now, Some(FOCUS), true, false, Some((10, 10)));
        tracker.update(now, end, false, false, Some(point));
        assert!(rx.try_recv().is_err());
    }
    tracker.update(now, Some(FOCUS), true, false, Some((25, 30)));
    tracker.update(now, Some(FOCUS), false, false, Some((10, 10)));
    assert!(matches!(
        rx.try_recv(),
        Ok(Command::Remember(Drag {
            from: (25, 30),
            to: (10, 10),
            ..
        }))
    ));
}

#[test]
fn expire_on_timeout_another_click_focus_change_or_disable() {
    for event in 0..5 {
        let (tx, rx) = mpsc::channel();
        let mut tracker = Tracker::new(Recent(tx));
        let now = Instant::now();
        tracker.update(now, Some(FOCUS), true, false, Some((10, 10)));
        tracker.update(now, Some(FOCUS), false, false, Some((100, 10)));
        assert!(matches!(rx.try_recv(), Ok(Command::Remember(_))));
        tracker.update(
            now + LIFETIME - Duration::from_millis(1),
            Some(FOCUS),
            false,
            false,
            None,
        );
        assert!(rx.try_recv().is_err());
        match event {
            0 => tracker.update(now + LIFETIME, Some(FOCUS), false, false, None),
            1 => tracker.update(now, Some(FOCUS), true, false, Some((5, 5))),
            2 => tracker.update(now, Some(FOCUS), false, true, None),
            3 => tracker.update(now, Some(Focus { window: 4, ..FOCUS }), false, false, None),
            _ => tracker.reset(),
        }
        assert!(matches!(rx.try_recv(), Ok(Command::Clear)));
        assert!(tracker.pending.is_none());
    }
}

#[test]
#[ignore = "temporarily focuses a native test editor and restores the clipboard"]
fn live_native_copy() {
    use crate::platform::{wide, window};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::UI::{
        Controls::EM_SETSEL, Input::KeyboardAndMouse::SetFocus, WindowsAndMessaging::*,
    };
    let (tx, rx) = mpsc::channel();
    let (stop, quit) = mpsc::channel();
    let fixture = std::thread::spawn(move || unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            wide("STATIC").as_ptr(),
            null(),
            WS_POPUP | WS_VISIBLE,
            220,
            180,
            380,
            50,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        let edit = CreateWindowExW(
            0,
            wide("EDIT").as_ptr(),
            wide("Hello world").as_ptr(),
            WS_CHILD | WS_VISIBLE,
            0,
            0,
            380,
            50,
            hwnd,
            null_mut(),
            null_mut(),
            null(),
        );
        assert!(!edit.is_null());
        window::force_foreground(hwnd as isize);
        SetFocus(edit);
        SendMessageW(edit, EM_SETSEL, 0, 5);
        tx.send(hwnd as isize).unwrap();
        while matches!(quit.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        DestroyWindow(hwnd);
    });
    let window = rx.recv_timeout(Duration::from_secs(4)).unwrap();
    let _com = crate::platform::shell::init_automation().unwrap();
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.unwrap();
    let capture = Capture::begin(window).expect("test window not active");
    let element = unsafe { automation.GetFocusedElement() }.unwrap();
    assert_eq!(
        capture
            .copy_selection(window, &automation, &element, true)
            .as_deref(),
        Some("Hello")
    );
    stop.send(()).unwrap();
    fixture.join().unwrap();
}

// Return errors so the parent test can always close its own browser window.
pub(in crate::platform::win::selection) fn check_browser_drag(
    focus: Focus,
) -> Result<(), &'static str> {
    use windows::Win32::UI::Accessibility::UIA_NamePropertyId;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW;
    let _com = crate::platform::shell::init_automation().ok_or("COM")?;
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
            .map_err(|_| "automation")?;
    let rect = unsafe {
        let root = automation
            .ElementFromHandle(HWND(focus.window as _))
            .map_err(|_| "window")?;
        let condition = automation
            .CreatePropertyCondition(UIA_NamePropertyId, &"rtools 测试".into())
            .map_err(|_| "condition")?;
        let start = Instant::now();
        loop {
            if Focus::current().is_none_or(|f| f.window != focus.window) {
                crate::platform::window::force_foreground(focus.window as _);
            }
            if let Ok(span) = root.FindFirst(TreeScope_Descendants, &condition) {
                break span.CurrentBoundingRectangle().map_err(|_| "rectangle")?;
            }
            if start.elapsed() > Duration::from_millis(600) {
                return Err("span");
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    };
    let focus = Focus::current()
        .filter(|f| f.window == focus.window)
        .ok_or("lost before drag")?;
    let y = (rect.top + rect.bottom) / 2;
    let from = (rect.left + 1, y);
    let to = (rect.right - 1, y);
    let recent = Recent::start();
    let drag = Drag {
        focus,
        from,
        to,
        at: Instant::now(),
    };
    recent
        .0
        .send(Command::Remember(drag))
        .map_err(|_| "worker")?;
    let prefix_width = loop {
        let mut title = [0; 256];
        let n = unsafe { GetWindowTextW(focus.window as _, title.as_mut_ptr(), 256) };
        if let Some((_, ratio)) =
            String::from_utf16_lossy(&title[..n as usize]).split_once("-cleared-")
        {
            break ratio
                .split_terminator(|c: char| !c.is_ascii_digit())
                .next()
                .and_then(|v| v.parse::<i32>().ok())
                .ok_or("prefix width")?;
        }
        if drag.at.elapsed() > Duration::from_millis(2300) {
            return Err("selection did not clear");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let start = Instant::now();
    while Focus::current().is_none_or(|f| f.window != focus.window)
        && start.elapsed() < Duration::from_millis(450)
    {
        crate::platform::window::force_foreground(focus.window as _);
        std::thread::sleep(Duration::from_millis(40));
    }
    let capture = Capture::begin(focus.window).ok_or("lost foreground")?;
    if !matches!(capture.read(0,Some(&recent)),Some(Selection::Preview(text)) if text=="rtools 测试")
    {
        return Err("cached selection");
    }
    if capture.read(0, Some(&recent)).is_some() {
        return Err("reused cache");
    }
    let forward = point_selection(&automation, drag).ok_or("no point range")?;
    if forward != "rtools 测试" {
        return Err("incorrect drag text");
    }
    let partial = Drag {
        to: (
            rect.left + (rect.right - rect.left) * prefix_width / 1000,
            y,
        ),
        ..drag
    };
    if point_selection(&automation, partial).as_deref() != Some("rtools") {
        return Err("partial drag");
    }
    if point_selection(
        &automation,
        Drag {
            from: to,
            to: from,
            ..drag
        },
    ) != Some(forward)
    {
        return Err("reverse selection");
    }
    Ok(())
}
