//! Measure a real borderless HWND without displaying it or moving the pointer.
use super::*;
use std::ptr::{null, null_mut};
use windows_sys::{
    Win32::{
        Foundation::RECT,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetWindowRect, IsWindowVisible, SWP_NOACTIVATE,
            SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, WS_POPUP,
        },
    },
    w,
};

struct HiddenWindow(HWND);

impl HiddenWindow {
    fn new() -> Self {
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                w!("STATIC"),
                null(),
                WS_POPUP,
                0,
                0,
                100,
                100,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            )
        };
        assert!(!hwnd.is_null());
        Self(hwnd)
    }

    fn bounds(&self) -> (i32, i32, i32, i32) {
        let mut rect = RECT::default();
        unsafe {
            assert_eq!(IsWindowVisible(self.0), 0);
            assert_ne!(GetWindowRect(self.0, &mut rect), 0);
        }
        (
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
        )
    }

    fn move_to(&self, x: i32, y: i32) {
        unsafe {
            assert_ne!(
                SetWindowPos(
                    self.0,
                    null_mut(),
                    x,
                    y,
                    0,
                    0,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE
                ),
                0
            );
        }
    }
}

impl Drop for HiddenWindow {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.0);
        }
    }
}

#[test]
fn visible_idle_repositions_a_dragged_window_and_reopen_uses_fresh_bounds() {
    let window = HiddenWindow::new();
    let mut ui = Launcher::new();
    ui.app.store.show_tray_icon = false;
    ui.app.hwnd = window.0 as isize;
    ui.at(1., vec![]);
    let home = window.bounds();
    assert!(home.2 > 100);
    window.move_to(home.0, home.1 - 10);
    ui.at(2., vec![Event::Text("example".into())]);
    ui.at(31., vec![]);
    assert_eq!(window.bounds().1, home.1 - 10);
    ui.at(32., vec![]);
    ui.assert_input("");
    assert_eq!(window.bounds(), home);

    ui.app.hide_on_blur(&ui.ctx);
    window.move_to(home.0, home.1 + 10);
    ui.app.sender.send(Signal::Activate).unwrap();
    ui.at(100., vec![]);
    assert_eq!(window.bounds(), home);
}

#[test]
fn a_drag_is_not_clamped_until_the_button_is_released() {
    let window = HiddenWindow::new();
    let mut ui = Launcher::new();
    ui.app.store.show_tray_icon = false;
    ui.app.hwnd = window.0 as isize;
    ui.at(1., vec![]);
    let home = window.bounds();
    let press = |pressed| Event::PointerButton {
        pos: pos2(31., 32.),
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    ui.at(2., vec![press(true)]);
    window.move_to(-30000, -30000);
    let moving = window.bounds();
    ui.at(35., vec![]);
    assert_eq!(window.bounds(), moving);
    ui.at(36., vec![press(false)]);
    assert_ne!(window.bounds(), moving);
    ui.at(66., vec![]);
    assert_eq!(window.bounds(), home);
}

#[test]
fn reopening_home_on_a_shorter_display_ignores_the_previous_page_height() {
    let window = HiddenWindow::new();
    let mut ui = Launcher::new();
    ui.app.store.show_tray_icon = false;
    ui.app.hwnd = window.0 as isize;
    ui.at(1., vec![]);
    let home = window.bounds();
    ui.app.hide(&ui.ctx);
    // The cached height can exceed the new work area after undocking.
    ui.app.last_height = 10_000.;
    ui.app.sender.send(Signal::Activate).unwrap();
    ui.at(50., vec![]);
    ui.at(51., vec![]);
    ui.at(52., vec![]);
    assert_eq!(window.bounds(), home);
    ui.assert_input("");
}

#[test]
fn dpi_change_while_visible_refits_settings_then_restores_the_preferred_zoom() {
    let window = HiddenWindow::new();
    let mut ui = Launcher::new();
    ui.app.store.show_tray_icon = false;
    ui.app.hwnd = window.0 as isize;
    ui.app.open_settings(&ui.ctx);
    ui.app.settings.shortcuts.hold_ms = 950;
    let mut draw = |scale: f32| {
        let (_, _, w, h) = window.bounds();
        let points = vec2(w as f32, h as f32) / (scale * ui.ctx.zoom_factor());
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, points)),
            ..Default::default()
        };
        let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
        viewport.native_pixels_per_point = Some(scale);
        viewport.focused = Some(true);
        ui.raw_frame(input, true);
        let (_, _, w, h) = window.bounds();
        (w, h, ui.ctx.zoom_factor(), ui.app.last_height)
    };
    let mut original = draw(1.);
    for _ in 0..4 {
        original = draw(1.);
    }
    let mut fitted = draw(5.);
    for _ in 0..6 {
        fitted = draw(5.);
    }
    assert_eq!(draw(5.), fitted);
    assert!((fitted.0 as f32 - WIDTH * 5. * fitted.2).abs() <= 1.);
    assert!((fitted.1 as f32 - fitted.3 * 5. * fitted.2).abs() <= 1.);
    for _ in 0..6 {
        draw(1.);
    }
    assert_eq!(draw(1.), original);
    assert_eq!(ui.app.view, View::Settings);
    assert_eq!(ui.app.settings.shortcuts.hold_ms, 950);
}
