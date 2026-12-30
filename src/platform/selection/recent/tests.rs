use super::*;

mod native;

fn point_selection(automation: &IUIAutomation, drag: Drag) -> Option<String> {
    match candidate_at(automation, drag)?.resolve(automation, drag)? {
        Recovery::Fallback(Selection::Preview(text)) => Some(text),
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
        window::force_foreground(hwnd);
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
    let capture = Capture::begin(window, SelectionTarget::Panel).expect("test window not active");
    let element = unsafe { automation.GetFocusedElement() }.unwrap();
    assert!(matches!(
        capture.copy_selection(window, &automation, &element, true),
        Some(Selection::Live(text)) if text == "Hello"
    ));
    stop.send(()).unwrap();
    fixture.join().unwrap();
}

pub(in crate::platform::selection) fn check_browser_image(
    focus: Focus,
    animated: bool,
) -> Result<(), &'static str> {
    use windows::Win32::UI::Accessibility::{UIA_ImageControlTypeId, UIA_NamePropertyId};
    use windows_sys::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
    let _com = crate::platform::shell::init_automation().ok_or("COM")?;
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
            .map_err(|_| "automation")?;
    let start = Instant::now();
    let (focus, rect) = loop {
        let found = unsafe {
            let root = automation
                .ElementFromHandle(HWND(focus.window as _))
                .map_err(|_| "window")?;
            let condition = automation
                .CreatePropertyCondition(UIA_NamePropertyId, &"fixture picture".into())
                .map_err(|_| "condition")?;
            root.FindFirst(TreeScope_Descendants, &condition).ok()
        };
        if let Some(current) = Focus::current().filter(|f| f.window == focus.window)
            && let Some(image) = found
            && let Ok(rect) = unsafe { image.CurrentBoundingRectangle() }
            && let Some(hit) = hit(&automation, current, (rect.left + 10, rect.top + 10))
            && unsafe { hit.CurrentControlType() }.ok() == Some(UIA_ImageControlTypeId)
            && unsafe {
                automation
                    .GetFocusedElement()
                    .and_then(|e| e.CurrentControlType())
            }
            .ok()
                == Some(UIA_EditControlTypeId)
        {
            // Chromium publishes the accessibility tree before the first
            // composed frame. Wait for a red corner, then check the center
            // independently in the attachment returned by Capture.
            let painted = unsafe {
                let dc = GetDC(std::ptr::null_mut());
                let color = GetPixel(dc, rect.left + 10, rect.top + 10);
                ReleaseDC(std::ptr::null_mut(), dc);
                color == 0xff
            };
            if painted {
                break (current, rect);
            }
        }
        if start.elapsed() > Duration::from_secs(3) {
            return Err("expected a visible image and focused editor");
        }
        std::thread::sleep(Duration::from_millis(40));
    };
    let recent = Recent::start();
    let drag = Drag {
        focus,
        from: (rect.left + 10, rect.top + 10),
        to: (rect.right - 10, rect.bottom - 10),
        at: Instant::now(),
    };
    if animated {
        let mut capture =
            Capture::begin(focus.window, SelectionTarget::Panel).ok_or("lost focus")?;
        capture.point = Some(drag.from);
        if !matches!(
            capture.read(0, None),
            Some(Selection::Attachment(Attachment {
                content: Content::Gif(_),
                ..
            }))
        ) {
            return Err("direct middle press missed the playing image");
        }
        drop(capture);
        recent
            .0
            .send(Command::Remember(drag))
            .map_err(|_| "worker")?;
        return crate::interaction_tests::check_middle_picture(focus.window, recent, true);
    }
    let mut capture =
        Capture::begin(focus.window, SelectionTarget::Panel).ok_or("lost foreground")?;
    // Simulate a middle press at a fixed point without moving the user's mouse.
    capture.point = Some(drag.from);
    if !matches!(capture.read(0, None), Some(Selection::Attachment(_))) {
        return Err("direct image press returned a draft or an empty panel");
    }
    capture.point = None;
    recent
        .0
        .send(Command::Remember(drag))
        .map_err(|_| "worker")?;
    let Some(Selection::Attachment(attachment)) = capture.read(0, Some(&recent)) else {
        return Err("no image after dragging outside the composer");
    };
    let image = attachment.thumbnail.ok_or("missing preview")?;
    if image.width() != (rect.right - rect.left) as u32
        || image.height() != (rect.bottom - rect.top) as u32
    {
        return Err("wrong image bounds");
    }
    if image.get_pixel(image.width() / 2, image.height() / 2).0 != [255, 0, 0, 255] {
        return Err("incorrect image pixels");
    }
    if !matches!(attachment.content, Content::VisibleImage(_)) {
        return Err("display pixels labelled as original image");
    }
    drop(capture);
    recent
        .0
        .send(Command::Remember(drag))
        .map_err(|_| "worker")?;
    crate::interaction_tests::check_middle_picture(focus.window, recent.clone(), false)?;
    // A small overlapping window between the center and corners is not
    // part of the requested picture. It must not leak into the preview.
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let cover = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            windows_sys::w!("STATIC"),
            std::ptr::null(),
            WS_POPUP | WS_VISIBLE,
            rect.left + 40,
            rect.top + 35,
            15,
            15,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        );
        if cover.is_null() {
            return Err("could not create fixture overlay");
        }
        let mut covered =
            Capture::begin(focus.window, SelectionTarget::Panel).ok_or("lost foreground")?;
        covered.point = Some(drag.from);
        let leaked = covered.read(0, None).is_some();
        DestroyWindow(cover);
        if leaked {
            return Err("covered image should not return pixels or the selected draft");
        }
    }
    let mut translate =
        Capture::begin(focus.window, SelectionTarget::Translate).ok_or("lost foreground")?;
    translate.point = Some(drag.from);
    recent
        .0
        .send(Command::Remember(drag))
        .map_err(|_| "worker")?;
    if translate.read(0, Some(&recent)).is_some() {
        return Err("translation shortcut recovered pixels or a draft");
    }
    Ok(())
}

// Return errors so the parent test can always close its own browser window.
pub(in crate::platform::selection) fn check_browser_drag(focus: Focus) -> Result<(), &'static str> {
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
    let capture = Capture::begin(focus.window, SelectionTarget::Panel).ok_or("lost foreground")?;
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
