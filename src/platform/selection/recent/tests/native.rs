//! A read-only message and separate, focused compose box. No clipboard owner
//! is provided, so these tests can't pass by synthesizing a copy.
use super::super::*;
use super::point_selection;
use crate::platform::{wide, window};
use std::ptr::{null, null_mut};
use windows_sys::Win32::UI::{
    Controls::EM_SETSEL, Input::KeyboardAndMouse::SetFocus, WindowsAndMessaging::*,
};

fn with_messages(check: impl FnOnce(&IUIAutomation, &Capture, Point)) {
    let (tx, rx) = mpsc::channel();
    let (stop, quit) = mpsc::channel();
    let fixture = std::thread::spawn(move || unsafe {
        let (x, y) = cursor().unwrap();
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            wide("STATIC").as_ptr(),
            null(),
            WS_POPUP | WS_VISIBLE,
            x - 40,
            y - 10,
            300,
            300,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        assert!(!hwnd.is_null());
        let child = |class: &str, text: &str, style: i32, top, width| {
            let control = CreateWindowExW(
                0,
                wide(class).as_ptr(),
                wide(text).as_ptr(),
                WS_CHILD | WS_VISIBLE | style as u32,
                0,
                top,
                width,
                20,
                hwnd,
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(!control.is_null());
            control
        };
        let message = child(
            "EDIT",
            "one testing two",
            ES_NOHIDESEL | ES_READONLY,
            0,
            240,
        );
        let password = child(
            "EDIT",
            "must never appear",
            ES_PASSWORD | ES_NOHIDESEL,
            30,
            240,
        );
        const SS_NOTIFY: i32 = 0x100;
        child("STATIC", "abcd", SS_NOTIFY, 60, 40);
        child("STATIC", "中文测试", SS_NOTIFY, 80, 80);
        child("BUTTON", "not text", 0, 100, 80);
        child("STATIC", "skip button", SS_NOTIFY, 110, 110);
        let compose = child("EDIT", "unrelated draft", 0, 130, 240);
        let list = child("LISTBOX", "", LBS_MULTIPLESEL, 160, 240);
        MoveWindow(list, 0, 160, 240, 75, 1);
        let paragraph = child("STATIC", "第一行\r\n第二行", SS_NOTIFY, 240, 160);
        MoveWindow(paragraph, 0, 240, 160, 48, 1);
        for s in ["other", "sender\n正文 message\n10:24", "last"] {
            SendMessageW(list, LB_ADDSTRING, 0, wide(s).as_ptr() as isize);
        }
        SendMessageW(list, LB_SETSEL, 1, 1);
        window::force_foreground(hwnd);
        SetFocus(compose);
        SendMessageW(message, EM_SETSEL, 4, 11);
        SendMessageW(password, EM_SETSEL, 0, -1);
        let mut rect = Default::default();
        assert_ne!(GetWindowRect(message, &mut rect), 0);
        tx.send((hwnd as isize, (rect.left, rect.top + 10)))
            .unwrap();
        while matches!(quit.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            MsgWaitForMultipleObjectsEx(0, null(), 10, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
        DestroyWindow(hwnd);
    });
    let (hwnd, origin) = rx.recv_timeout(Duration::from_secs(4)).unwrap();
    let _com = crate::platform::shell::init_automation().unwrap();
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.unwrap();
    // Windows can still be activating the previous window when the fixture
    // starts. Wait for the compose box before testing selection behavior.
    let start = Instant::now();
    let capture = loop {
        if let Some(capture) = Capture::begin(hwnd, SelectionTarget::Panel)
            && capture.focus.control != 0
        {
            break capture;
        }
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "test window not active"
        );
        std::thread::sleep(Duration::from_millis(40));
        window::force_foreground(hwnd as _);
    };
    check(&automation, &capture, origin);
    stop.send(()).unwrap();
    fixture.join().unwrap();
}

#[test]
#[ignore = "briefly places a native test window under the pointer"]
fn live_native_unfocused_selection() {
    with_messages(|automation, capture, (x, y)| {
        let message = unsafe { automation.ElementFromPoint(POINT { x: x + 40, y }) }.unwrap();
        let hwnd = unsafe { message.CurrentNativeWindowHandle() }.unwrap().0 as isize;
        assert_eq!(native_selection(hwnd, "Edit"), Some(true));
        let result = capture.read(0, None);
        assert!(matches!(result, Some(Selection::Preview(text)) if text == "testing"));
    });
}

#[test]
#[ignore = "briefly places a native test window under the pointer"]
fn live_native_focused_selection_without_copy() {
    with_messages(|automation, capture, (x, y)| {
        let edit = capture.focus.control;
        unsafe {
            SendMessageW(edit as _, EM_SETSEL, 2, 7);
        }
        let result = capture.read(0, None);
        assert!(matches!(result, Some(Selection::Live(text)) if text == "relat"));
        let password = unsafe {
            automation.ElementFromPoint(POINT {
                x: x + 40,
                y: y + 30,
            })
        }
        .unwrap();
        assert!(!safe_control(&password));
    });
}

#[test]
#[ignore = "briefly places a native test window under the pointer"]
fn live_native_text_only_drag() {
    with_messages(|automation, capture, (x, y)| {
        let select = |from: Point, to: Point| {
            let drag = Drag {
                focus: capture.focus,
                from: (x + from.0, y + from.1),
                to: (x + to.0, y + to.1),
                at: Instant::now(),
            };
            point_selection(automation, drag)
        };
        assert_eq!(select((1, 30), (65, 30)), None);
        assert_eq!(select((1, 60), (65, 95)), None);
        assert_eq!(select((1, 60), (65, 110)), None);
        assert!(selection_at(automation, capture.focus, (x + 5, y + 60)).is_none());
        assert_eq!(select((1, 60), (39, 60)).as_deref(), Some("abcd"));
        assert_eq!(select((30, 60), (10, 60)).as_deref(), Some("bc"));
        assert_eq!(select((10, 60), (40, 80)).as_deref(), Some("bcd\n中文"));
        assert_eq!(select((40, 80), (10, 60)).as_deref(), Some("bcd\n中文"));
        let recent = Recent::start();
        recent
            .0
            .send(Command::Remember(Drag {
                focus: capture.focus,
                from: (x + 6, y + 240),
                to: (x + 51, y + 260),
                at: Instant::now(),
            }))
            .unwrap();
        assert!(
            matches!(capture.read(0,Some(&recent)), Some(Selection::Item(text)) if text.lines().eq(["第一行","第二行"]))
        );
    });
}

#[test]
#[ignore = "briefly places a native test window under the pointer"]
fn live_native_drag_keeps_unfocused_edit_selection() {
    with_messages(|automation, capture, (x, y)| {
        let drag = Drag {
            focus: capture.focus,
            from: (x + 40, y),
            to: (x + 80, y),
            at: Instant::now(),
        };
        assert_eq!(
            point_selection(automation, drag).as_deref(),
            Some("testing")
        );
    });
}

#[test]
#[ignore = "briefly focuses a native test window"]
fn live_native_drag_outside_composer_does_not_translate_a_selected_draft() {
    with_messages(|_, capture, (x, y)| {
        let compose = capture.focus.control;
        unsafe { SendMessageW(compose as _, EM_SETSEL, 0, -1) };
        let recent = Recent::start();
        let drag = Drag {
            focus: capture.focus,
            from: (x + 40, y),
            to: (x + 80, y),
            at: Instant::now(),
        };
        recent.0.send(Command::Remember(drag)).unwrap();
        let result = capture.read(0, Some(&recent));
        assert!(matches!(result, Some(Selection::Preview(text)) if text == "testing"));

        // A drag inside the compose box still has a precise, live selection.
        recent
            .0
            .send(Command::Remember(Drag {
                from: (x + 40, y + 130),
                to: (x + 80, y + 130),
                ..drag
            }))
            .unwrap();
        let result = capture.read(0, Some(&recent));
        assert!(matches!(result, Some(Selection::Live(text)) if text == "unrelated draft"));
    });
}

#[test]
#[ignore = "briefly focuses a native test window"]
fn live_native_drag_takes_precedence_over_an_unrelated_pointer() {
    with_messages(|_, capture, (x, y)| {
        let recent = Recent::start();
        let drag = Drag {
            focus: capture.focus,
            from: (x + 10, y + 60),
            to: (x + 40, y + 80),
            at: Instant::now(),
        };
        recent.0.send(Command::Remember(drag)).unwrap();
        let result = capture.read(0, Some(&recent));
        assert!(matches!(result, Some(Selection::Preview(text)) if text == "bcd\n中文"));
        assert!(recent.take(capture.focus).recv().unwrap().is_none());
    });
}

#[test]
#[ignore = "briefly focuses a native test window"]
fn live_native_slow_drag_does_not_read_the_previous_selection() {
    with_messages(|_, capture, (x, y)| {
        let worker = Recent::start();
        worker
            .0
            .send(Command::Remember(Drag {
                focus: capture.focus,
                from: (x + 10, y + 60),
                to: (x + 40, y + 80),
                at: Instant::now(),
            }))
            .unwrap();
        // Queue the request behind a slow provider. The mouse is still over
        // the unrelated read-only edit, which has a non-empty selection.
        let (tx, rx) = mpsc::channel();
        let delayed = std::thread::spawn(move || {
            let take = rx.recv().unwrap();
            std::thread::sleep(Duration::from_millis(550));
            worker.0.send(take).unwrap();
        });
        let result = capture.read(0, Some(&Recent(tx)));
        delayed.join().unwrap();
        assert!(matches!(result, Some(Selection::Preview(text)) if text == "bcd\n中文"));

        // Even if the provider does not reply at all, do not use the edit.
        let (tx, _pending) = mpsc::channel();
        assert!(capture.read(0, Some(&Recent(tx))).is_none());
    });
}

#[test]
#[ignore = "briefly focuses a native test window"]
fn live_native_unfocused_message_item() {
    with_messages(|automation, capture, (x, y)| {
        let list = unsafe {
            automation.ElementFromPoint(POINT {
                x: x + 20,
                y: y + 155,
            })
        }
        .unwrap();
        let walker = unsafe { automation.RawViewWalker() }.unwrap();
        let list = if unsafe { list.CurrentControlType() }.unwrap()
            == windows::Win32::UI::Accessibility::UIA_ListItemControlTypeId
        {
            unsafe { walker.GetParentElement(&list) }.unwrap()
        } else {
            list
        };
        let selection: IUIAutomationSelectionPattern =
            unsafe { list.GetCurrentPatternAs(UIA_SelectionPatternId) }.unwrap();
        let row = unsafe { selection.GetCurrentSelection().unwrap().GetElement(0) }.unwrap();
        let rect = unsafe { row.CurrentBoundingRectangle() }.unwrap();
        let y = (rect.top + rect.bottom) / 2;
        let drag = Drag {
            focus: capture.focus,
            from: (rect.left + 12, y),
            to: (rect.left + 70, y),
            at: Instant::now(),
        };
        let recent = Recent::start();
        recent.0.send(Command::Remember(drag)).unwrap();
        let result = capture.read(0, Some(&recent));
        assert!(
            matches!(result, Some(Selection::Item(text)) if text == "sender\n正文 message\n10:24")
        );
        assert!(
            matches!(selection_at(automation, capture.focus, drag.from), Some(Selection::Item(text)) if text == "sender\n正文 message\n10:24")
        );
        let other = (rect.left + 15, rect.top - 4);
        assert!(selection_at(automation, capture.focus, other).is_none());
        let across = Drag { to: other, ..drag };
        assert!(
            candidate_at(automation, across)
                .and_then(|candidate| candidate.resolve(automation, across))
                .is_none()
        );
        assert_eq!(
            items::selected(automation, capture.focus, list.clone(), drag.from).as_deref(),
            Some("sender\n正文 message\n10:24")
        );
        assert!(items::dragged(automation, drag, list.clone(), list.clone(), true).is_some());
        assert!(
            items::dragged(
                automation,
                Drag { to: other, ..drag },
                list.clone(),
                list.clone(),
                true
            )
            .is_none()
        );
        assert!(items::selected(automation, capture.focus, list.clone(), other).is_none());
        assert!(matches!(selected_items(&list), Some(Selection::Item(_))));
        let hwnd = unsafe { list.CurrentNativeWindowHandle() }.unwrap().0;
        unsafe { SendMessageW(hwnd, LB_SETSEL, 1, 2) };
        assert!(
            matches!(selected_items(&list), Some(Selection::Preview(text)) if text == "sender\n正文 message\n10:24\nlast")
        );
        recent.0.send(Command::Remember(drag)).unwrap();
        let result = capture.read(0, Some(&recent));
        assert!(
            matches!(result, Some(Selection::Preview(text)) if text == "sender\n正文 message\n10:24\nlast")
        );
        // Some views only expose the list for hit testing and don't select a
        // whole row when the user highlights a few words in a message.
        unsafe { SendMessageW(hwnd, LB_SETSEL, 0, -1) };
        assert!(items::selected(automation, capture.focus, list.clone(), drag.from).is_none());
        let found = items::dragged(automation, drag, list.clone(), list.clone(), true)
            .expect("both drag endpoints are in a single visible row");
        assert_eq!(
            items::name(&found, capture.focus, drag.from, drag.to).as_deref(),
            Some("sender\n正文 message\n10:24")
        );
        assert!(
            items::dragged(
                automation,
                Drag { to: other, ..drag },
                list.clone(),
                list,
                true
            )
            .is_none()
        );
    });
}
