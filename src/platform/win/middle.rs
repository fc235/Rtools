//! Sample button state without hooking or suppressing mouse input.
use super::selection::{Recent, Tracker};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::POINT,
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_CONTROL, VK_LBUTTON, VK_MBUTTON, VK_MENU, VK_RBUTTON, VK_SHIFT,
        },
        WindowsAndMessaging::{
            GA_ROOT, GetAncestor, GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId,
            WindowFromPoint,
        },
    },
};

#[derive(Default)]
enum Gesture {
    #[default]
    Ready,
    Holding {
        since: Instant,
        window: isize,
        x: i32,
        y: i32,
    },
    ReleasedOnly,
}

impl Gesture {
    /// None means released, a null foreground window means an ineligible press.
    fn sample(
        &mut self,
        now: Instant,
        delay: Duration,
        pressed: Option<(isize, i32, i32)>,
    ) -> Option<isize> {
        let Some((window, x, y)) = pressed else {
            *self = Self::Ready;
            return None;
        };
        match *self {
            Self::Ready if window != 0 => {
                *self = Self::Holding {
                    since: now,
                    window,
                    x,
                    y,
                }
            }
            Self::Holding {
                since,
                window: original,
                x: x0,
                y: y0,
            } if window == original && x0.abs_diff(x) <= 8 && y0.abs_diff(y) <= 8 => {
                if now.duration_since(since) >= delay {
                    *self = Self::ReleasedOnly;
                    return Some(window);
                }
            }
            _ => *self = Self::ReleasedOnly,
        }
        None
    }

    fn button(&self) -> Option<(isize, i32, i32)> {
        let down = |key: u16| unsafe { GetAsyncKeyState(key as i32) < 0 };
        if !down(VK_MBUTTON) {
            return None;
        }
        const CANCEL: Option<(isize, i32, i32)> = Some((0, 0, 0));
        if matches!(self, Self::ReleasedOnly)
            || [VK_LBUTTON, VK_RBUTTON, VK_CONTROL, VK_MENU, VK_SHIFT]
                .into_iter()
                .any(down)
        {
            return CANCEL;
        }
        unsafe {
            let mut point = POINT::default();
            let window = GetForegroundWindow();
            if window.is_null() || GetCursorPos(&mut point) == 0 {
                return CANCEL;
            }
            // Check the initial target only: browsers may create a scroll overlay.
            if matches!(self, Self::Ready) {
                let mut pid = 0;
                GetWindowThreadProcessId(window, &mut pid);
                if pid == 0
                    || pid == std::process::id()
                    || GetAncestor(WindowFromPoint(point), GA_ROOT) != window
                {
                    return CANCEL;
                }
            }
            Some((window as isize, point.x, point.y))
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Config {
    pub delay: Option<u32>,
    pub translate: bool,
}

/// The thread sleeps when both selection actions are disabled.
pub fn listen(
    initial: Config,
    recent: Recent,
    fire: impl Fn(isize) + Send + 'static,
) -> mpsc::Sender<Config> {
    listen_with(initial, Some(Tracker::new(recent)), Gesture::button, fire)
}

fn listen_with(
    initial: Config,
    mut tracker: Option<Tracker>,
    button: impl Fn(&Gesture) -> Option<(isize, i32, i32)> + Send + 'static,
    fire: impl Fn(isize) + Send + 'static,
) -> mpsc::Sender<Config> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut config = initial;
        let mut gesture = Gesture::ReleasedOnly;
        loop {
            if config.delay.is_none() && !config.translate {
                let Ok(new) = rx.recv() else { break };
                config = new;
                continue;
            }
            match rx.recv_timeout(Duration::from_millis(16)) {
                Ok(new) => {
                    if let Some(t) = &mut tracker {
                        t.reset();
                    }
                    config = new;
                    gesture = Gesture::ReleasedOnly;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(t) = &mut tracker {
                        t.sample();
                    }
                    if let Some(ms) = config.delay
                        && let Some(window) = gesture.sample(
                            Instant::now(),
                            Duration::from_millis(ms as u64),
                            button(&gesture),
                        )
                    {
                        fire(window);
                    }
                }
            }
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;
    const DELAY: Duration = Duration::from_millis(500);
    const POINT: Option<(isize, i32, i32)> = Some((101, 35, 78));

    #[test]
    fn worker_honors_settings_and_emits_only_one_event_for_a_real_time_hold() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let held = Arc::new(AtomicBool::new(false));
        let button = Arc::clone(&held);
        let (events, received) = mpsc::channel();
        let (sampling, observed) = mpsc::channel();
        let settings = listen_with(
            Config::default(),
            None,
            move |_| {
                let down = button.load(Ordering::SeqCst);
                let _ = sampling.send(down);
                if down { POINT } else { None }
            },
            move |window| {
                let _ = events.send(window);
            },
        );
        assert!(observed.recv_timeout(Duration::from_millis(60)).is_err());
        settings
            .send(Config {
                delay: Some(500),
                translate: false,
            })
            .unwrap();
        assert!(!observed.recv_timeout(Duration::from_secs(2)).unwrap());
        let started = Instant::now();
        held.store(true, Ordering::SeqCst);
        assert_eq!(received.recv_timeout(Duration::from_secs(3)).unwrap(), 101);
        assert!(started.elapsed() >= DELAY);
        assert!(received.recv_timeout(Duration::from_millis(100)).is_err());
        settings.send(Config::default()).unwrap();
        drop(settings);
        assert_eq!(
            received.recv_timeout(Duration::from_secs(2)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn short_click_is_ignored_and_a_hold_fires_once_until_released() {
        let mut g = Gesture::default();
        let t = Instant::now();
        let mut sample = |ms, pt| g.sample(t + Duration::from_millis(ms), DELAY, pt);
        assert_eq!(sample(0, POINT), None);
        assert_eq!(sample(350, None), None);
        assert_eq!(sample(351, POINT), None);
        assert_eq!(sample(850, POINT), None);
        assert_eq!(sample(851, Some((101, 37, 79))), Some(101));
        assert_eq!(sample(2000, POINT), None);
        assert_eq!(sample(2050, None), None);
        assert_eq!(sample(2100, POINT), None);
        assert_eq!(sample(2600, POINT), Some(101));
    }

    #[test]
    fn dragging_focus_change_and_invalid_windows_cancel_the_entire_press() {
        for changed in [(101, 50, 91), (201, 35, 78), (0, 35, 78)] {
            let mut g = Gesture::default();
            let t = Instant::now();
            assert_eq!(g.sample(t, DELAY, POINT), None);
            assert_eq!(g.sample(t + DELAY, DELAY, Some(changed)), None);
            assert_eq!(g.sample(t + DELAY * 3, DELAY, POINT), None);
        }
    }

    #[test]
    fn enabling_mid_press_waits_for_release_then_uses_the_new_delay() {
        let mut g = Gesture::ReleasedOnly;
        let t = Instant::now();
        let delay = Duration::from_millis(750);
        assert_eq!(g.sample(t, delay, POINT), None);
        assert_eq!(g.sample(t + delay, delay, POINT), None);
        g.sample(t + delay, delay, None);
        g.sample(t + delay, delay, POINT);
        assert_eq!(g.sample(t + delay + DELAY, delay, POINT), None);
        assert_eq!(g.sample(t + delay * 2, delay, POINT), Some(101));
    }
}
