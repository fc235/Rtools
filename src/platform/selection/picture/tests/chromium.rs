use super::super::super::*;
use windows::Win32::UI::Accessibility::UIA_NamePropertyId;

#[test]
#[ignore = "opens local pictures in an isolated Chrome profile"]
fn live_chromium_image_behind_container_hit() {
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetProcessDPIAware() };
    let result = tests::with_chromium(
        r#"<!doctype html><meta charset=utf-8>
        <style>
        main { position:relative; display:flex; gap:24px; padding:20px }
        img { width:160px; height:120px }
        img + img { width:100px; height:90px }
        .surface { position:absolute; inset:0 }
        </style>
        <main role="group" aria-label="photo container">
          <img tabindex="0" alt="focused photo" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='160' height='120'%3E%3Crect width='160' height='120' fill='red'/%3E%3C/svg%3E">
          <img alt="second photo" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='160' height='120'%3E%3Crect width='160' height='120' fill='blue'/%3E%3C/svg%3E">
          <div class="surface" role="group" aria-label="container"></div>
        </main>
        <script>
        window.onload = () => {
            document.querySelector('img').focus();
            document.title = 'rtools-selection-fixture';
        };
        </script>"#,
        check_container_hit,
    );
    assert_eq!(result, Ok(()));
}

fn check_container_hit(focus: Focus) -> Result<(), &'static str> {
    let _com = crate::platform::shell::init_automation().ok_or("COM")?;
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
            .map_err(|_| "automation")?;
    let start = Instant::now();
    let focused = loop {
        if let Ok(element) = unsafe { automation.GetFocusedElement() }
            && unsafe { element.CurrentControlType() }.ok() == Some(UIA_ImageControlTypeId)
            && unsafe { element.CurrentProcessId() }.ok() == Some(focus.pid as i32)
        {
            break element;
        }
        if start.elapsed() > Duration::from_secs(2) {
            return Err("fixture did not focus the image");
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    let first = unsafe { focused.CurrentBoundingRectangle() }.map_err(|_| "focused image")?;
    let second = unsafe {
        let root = automation
            .ElementFromHandle(HWND(focus.window as _))
            .map_err(|_| "root")?;
        let name = automation
            .CreatePropertyCondition(UIA_NamePropertyId, &"second photo".into())
            .map_err(|_| "name")?;
        root.FindFirst(TreeScope_Descendants, &name)
            .and_then(|i| i.CurrentBoundingRectangle())
            .map_err(|_| "second image")?
    };
    let mut capture = Capture::begin(focus.window, SelectionTarget::Panel).ok_or("foreground")?;
    for (rect, error) in [
        (first, "focused image lost on container hit"),
        (second, "nonfocused image lost on container hit"),
    ] {
        let point = (
            rect.left.midpoint(rect.right),
            rect.top.midpoint(rect.bottom),
        );
        let hit = recent::hit(&automation, capture.focus, point).ok_or("no hit")?;
        if unsafe { hit.CurrentControlType() }.ok() != Some(UIA_GroupControlTypeId) {
            return Err("fixture expected a container hit");
        }
        capture.point = Some(point);
        let Some(Selection::Attachment(attachment)) = capture.read(0, None) else {
            return Err(error);
        };
        let Content::VisibleImage(image) = attachment.content else {
            return Err("unexpected attachment");
        };
        if image.dimensions()
            != (
                (rect.right - rect.left) as u32,
                (rect.bottom - rect.top) as u32,
            )
        {
            return Err("image belongs to another control");
        }
    }
    capture.point = Some((first.right.midpoint(second.left), first.top + 20));
    if matches!(capture.read(0, None), Some(Selection::Attachment(_))) {
        return Err("blank space incorrectly picked the focused image");
    }
    Ok(())
}
