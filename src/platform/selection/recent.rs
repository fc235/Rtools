//! Only remember the latest drag. The worker owns all UIA references and never
//! sends input, reads the clipboard, or runs a translation.
use super::*;
mod items;
mod labels;
use std::sync::mpsc;
use windows::Win32::{
    Foundation::POINT,
    UI::Accessibility::{
        IUIAutomationTextRange, TextPatternRangeEndpoint_End as END,
        TextPatternRangeEndpoint_Start as START,
    },
};
use windows_sys::Win32::UI::{
    Input::KeyboardAndMouse::{VK_LBUTTON, VK_RBUTTON},
    WindowsAndMessaging::{GetCursorPos, WindowFromPoint},
};

const LIFETIME: Duration = Duration::from_secs(3);
#[cfg(test)]
pub(super) mod tests;
pub(super) type Point = (i32, i32);

#[derive(Clone, Copy)]
struct Drag {
    focus: Focus,
    from: Point,
    to: Point,
    at: Instant,
}

impl Drag {
    fn valid(&self, now: Instant, focus: Option<Focus>) -> bool {
        Some(self.focus) == focus && now.saturating_duration_since(self.at) < LIFETIME
    }
}

enum Command {
    Remember(Drag),
    Clear,
    Take(Focus, mpsc::Sender<Option<Recovery>>),
}

pub(super) enum Recovery {
    OutsideEditor(Option<Selection>),
    Fallback(Selection),
    Picture(Point),
}

struct Pending {
    drag: Drag,
    focused: IUIAutomationElement,
    outside_editor: bool,
    candidate: Option<Candidate>,
}

enum Candidate {
    Text(String),
    Picture(IUIAutomationElement),
    // Only fetch names when the user actually requests a capture.
    Labels(IUIAutomationElement, IUIAutomationElement),
    Rows(IUIAutomationElement, IUIAutomationElement, bool),
}

impl Candidate {
    fn resolve(self, automation: &IUIAutomation, drag: Drag) -> Option<Recovery> {
        let selection = match self {
            Self::Picture(original) => {
                // Keep only an element reference while tracking. A scroll may
                // have put an entirely different image under the drag.
                let now = hit(automation, drag.focus, drag.from)?;
                return unsafe { automation.CompareElements(&original, &now) }
                    .ok()?
                    .as_bool()
                    .then_some(Recovery::Picture(drag.from));
            }
            Self::Text(text) => Some(Selection::Preview(text)),
            Self::Labels(first, last) => labels::between(automation, drag, first, last),
            Self::Rows(first, last, same) => {
                // A drag over one row must not collapse an existing
                // multi-selection into that row alone.
                if let Some(Selection::Preview(text)) = super::selected_items(&first) {
                    return Some(Recovery::Fallback(Selection::Preview(text)));
                }
                let item = items::dragged(automation, drag, first, last, same)?;
                items::name(&item, drag.focus, drag.from, drag.to).map(Selection::Item)
            }
        };
        selection.map(Recovery::Fallback)
    }
}

#[derive(Clone)]
pub struct Recent(mpsc::Sender<Command>);

impl Recent {
    pub fn start() -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let Some(_com) = super::super::shell::init_automation() else {
                return;
            };
            let Ok(automation) = (unsafe {
                CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            }) else {
                return;
            };
            let mut saved: Option<Pending> = None;
            loop {
                let message = match &saved {
                    Some(Pending { drag, .. }) => {
                        match rx.recv_timeout(LIFETIME.saturating_sub(drag.at.elapsed())) {
                            Ok(message) => message,
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                saved = None;
                                continue;
                            }
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                    None => match rx.recv() {
                        Ok(message) => message,
                        Err(_) => break,
                    },
                };
                match message {
                    Command::Remember(drag) => saved = preview(&automation, drag),
                    Command::Clear => saved = None,
                    Command::Take(focus, reply) => {
                        let text = saved.take().and_then(|pending| {
                            let drag = pending.drag;
                            if drag.focus != focus || !current(&automation, &pending.focused, drag)
                            {
                                return None;
                            }
                            let result =
                                pending.candidate.and_then(|c| c.resolve(&automation, drag));
                            if !drag.valid(Instant::now(), Focus::current()) {
                                return None;
                            }
                            match (pending.outside_editor, result) {
                                (true, Some(Recovery::Fallback(s))) => {
                                    Some(Recovery::OutsideEditor(Some(s)))
                                }
                                (true, None) => Some(Recovery::OutsideEditor(None)),
                                (_, result) => result,
                            }
                        });
                        let _ = reply.send(text);
                    }
                }
            }
        });
        Self(tx)
    }

    pub(super) fn take(&self, focus: Focus) -> mpsc::Receiver<Option<Recovery>> {
        let (tx, rx) = mpsc::channel();
        let _ = self.0.send(Command::Take(focus, tx));
        rx
    }
}

pub(in crate::platform) struct Tracker {
    recent: Recent,
    start: Option<(Focus, Point)>,
    down: bool,
    pending: Option<Drag>,
}

impl Tracker {
    pub(in crate::platform) fn new(recent: Recent) -> Self {
        Self {
            recent,
            start: None,
            down: false,
            pending: None,
        }
    }

    pub(in crate::platform) fn reset(&mut self) {
        self.down = false;
        self.start = None;
        if self.pending.take().is_some() {
            let _ = self.recent.0.send(Command::Clear);
        }
    }

    pub(in crate::platform) fn sample(&mut self) {
        let left = unsafe { GetAsyncKeyState(VK_LBUTTON as i32) < 0 };
        if !left && !self.down && self.pending.is_none() {
            return;
        }
        let now = Instant::now();
        let focus = Focus::current().filter(|f| f.pid != std::process::id() && f.control != 0);
        let right = unsafe { GetAsyncKeyState(VK_RBUTTON as i32) < 0 };
        let point = if left != self.down { cursor() } else { None };
        self.update(now, focus, left, right, point);
    }

    fn update(
        &mut self,
        now: Instant,
        focus: Option<Focus>,
        left: bool,
        right: bool,
        point: Option<Point>,
    ) {
        if self
            .pending
            .is_some_and(|d| left || right || !d.valid(now, focus))
        {
            self.pending = None;
            let _ = self.recent.0.send(Command::Clear);
        }
        if right || self.start.is_some_and(|(f, _)| Some(f) != focus) {
            self.start = None;
        } else if left && !self.down {
            self.start = focus.zip(point);
        } else if !left
            && self.down
            && let Some(((focus, from), to)) = self.start.take().zip(point)
            && (from.0.abs_diff(to.0) >= 5 || from.1.abs_diff(to.1) >= 5)
        {
            let drag = Drag {
                focus,
                from,
                to,
                at: now,
            };
            self.pending = Some(drag);
            let _ = self.recent.0.send(Command::Remember(drag));
        }
        self.down = left;
    }
}

pub(super) fn cursor() -> Option<Point> {
    let mut point = windows_sys::Win32::Foundation::POINT::default();
    (unsafe { GetCursorPos(&mut point) } != 0).then_some((point.x, point.y))
}

fn current(automation: &IUIAutomation, original: &IUIAutomationElement, drag: Drag) -> bool {
    unsafe {
        automation.GetFocusedElement().is_ok_and(|now| {
            safe_control(&now)
                && automation
                    .CompareElements(original, &now)
                    .is_ok_and(|v| v.as_bool())
        }) && drag.valid(Instant::now(), Focus::current())
    }
}

fn preview(automation: &IUIAutomation, drag: Drag) -> Option<Pending> {
    if !drag.valid(Instant::now(), Focus::current()) {
        return None;
    }
    let focused = unsafe { automation.GetFocusedElement() }.ok()?;
    if !safe_control(&focused)
        || unsafe { focused.CurrentProcessId() }.ok()? != drag.focus.pid as i32
    {
        return None;
    }
    let kind = unsafe { focused.CurrentControlType() }.ok()?;
    // A compose box may keep its own selection while the user drags over
    // another view. Never treat that draft as the result of this gesture.
    let outside_editor = kind == UIA_EditControlTypeId && outside(&focused, [drag.from, drag.to]);
    let candidate = if outside_editor {
        candidate_at(automation, drag)
    } else {
        let selected = document_selection(
            automation,
            &focused,
            drag.focus.pid,
            kind,
            accessible_selection(&focused),
        )?;
        match selected {
            Some(text) if !text.trim().is_empty() && !objects_only(&text) => {
                Some(Candidate::Text(captured_text(text)?))
            }
            _ => candidate_at(automation, drag),
        }
    };
    current(automation, &focused, drag).then_some(Pending {
        drag,
        focused,
        outside_editor,
        candidate,
    })
}

pub(super) fn hit(
    automation: &IUIAutomation,
    focus: Focus,
    (x, y): Point,
) -> Option<IUIAutomationElement> {
    unsafe {
        let hwnd = WindowFromPoint(windows_sys::Win32::Foundation::POINT { x, y });
        if GetAncestor(hwnd, GA_ROOT) as isize != focus.window {
            return None;
        }
        let element = automation.ElementFromPoint(POINT { x, y }).ok()?;
        (safe_control(&element) && element.CurrentProcessId().ok()? == focus.pid as i32)
            .then_some(element)
    }
}

/// A pointer alone is never evidence that a label or a word was selected.
pub(super) fn selection_at(
    automation: &IUIAutomation,
    focus: Focus,
    point: Point,
) -> Option<Selection> {
    let element = hit(automation, focus, point)?;
    edit_text(&element, focus)
        .or_else(|| accessible_selection(&provider_for(automation, focus, element.clone())?))
        .and_then(captured_text)
        .map(Selection::Preview)
        .or_else(|| items::selected(automation, focus, element, point).map(Selection::Item))
}

// Only join endpoints belonging to the same text provider in the foreground
// window. A provider may expose text ranges even when selection is disabled.
pub(super) fn provider_for(
    automation: &IUIAutomation,
    focus: Focus,
    mut element: IUIAutomationElement,
) -> Option<IUIAutomationElement> {
    unsafe {
        let walker = automation.RawViewWalker().ok()?;
        let mut provider = None;
        for _ in 0..24 {
            if !safe_control(&element) || element.CurrentProcessId().ok()? != focus.pid as i32 {
                return None;
            }
            let kind = element.CurrentControlType().ok()?;
            if element
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .is_ok()
            {
                if kind == UIA_EditControlTypeId || kind == UIA_DocumentControlTypeId {
                    return Some(element);
                }
                provider.get_or_insert_with(|| element.clone());
            }
            if kind == UIA_EditControlTypeId || kind == UIA_DocumentControlTypeId {
                break;
            }
            let Ok(parent) = walker.GetParentElement(&element) else {
                break;
            };
            element = parent;
        }
        provider
    }
}

fn single_line(range: &IUIAutomationTextRange) -> Option<(f64, f64, f64, f64)> {
    use windows::Win32::System::{
        Ole::{
            SafeArrayDestroy, SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetLBound,
            SafeArrayGetUBound, SafeArrayGetVartype,
        },
        Variant::VT_R8,
    };
    unsafe {
        let array = range.GetBoundingRectangles().ok()?;
        if array.is_null() {
            return None;
        }
        let bounds = (|| {
            if SafeArrayGetDim(array) != 1
                || SafeArrayGetVartype(array).ok()? != VT_R8
                || SafeArrayGetLBound(array, 1).ok()? != 0
                || SafeArrayGetUBound(array, 1).ok()? != 3
            {
                return None;
            }
            let mut rect = [0.0f64; 4];
            for (i, value) in rect.iter_mut().enumerate() {
                SafeArrayGetElement(array, &(i as i32), std::ptr::from_mut(value).cast()).ok()?;
            }
            let [x, y, w, h] = rect;
            (w > 0. && h > 0.).then_some((x, y, x + w, y + h))
        })();
        let _ = SafeArrayDestroy(array);
        bounds
    }
}

// For a single line, locate the nearest character boundary by measuring
// prefixes. No text is fetched during this search. Reject non-monotonic runs.
fn line_endpoint(
    node: IUIAutomationTextRange,
    left: f64,
    right: f64,
    x: f64,
) -> Option<IUIAutomationTextRange> {
    use windows::Win32::UI::Accessibility::TextUnit_Character;
    unsafe {
        if x < left - 3. || x > right + 3. {
            return None;
        }
        if x >= right - 3. {
            node.MoveEndpointByRange(START, &node, END).ok()?;
            return Some(node);
        }
        let mut best = node.Clone().ok()?;
        best.MoveEndpointByRange(END, &node, START).ok()?;
        let mut distance = (x - left).abs();
        let (mut low, mut high) = (1, MAX_CHARS as i32);
        // Grow the search window from the left instead of making UIA walk
        // thousands of characters for short runs in a large document.
        let mut probe = 8;
        while low <= high && distance > 1. {
            let n = if probe <= high {
                probe
            } else {
                low + (high - low) / 2
            };
            let prefix = node.Clone().ok()?;
            prefix.MoveEndpointByRange(END, &node, START).ok()?;
            if prefix.MoveEndpointByUnit(END, TextUnit_Character, n).ok()? != n
                || prefix.CompareEndpoints(END, &node, END).ok()? > 0
            {
                high = n - 1;
                continue;
            }
            let (l, _, r, _) = single_line(&prefix)?;
            if (l - left).abs() > 2. || r > right + 2. {
                return None;
            }
            if (r - x).abs() < distance {
                distance = (r - x).abs();
                best = prefix;
            }
            if r < x {
                low = n + 1;
                probe = (probe * 2).min(MAX_CHARS as i32 + 1);
            } else {
                high = n - 1;
            }
        }
        if distance > 32. {
            return None;
        }
        best.MoveEndpointByRange(START, &best, END).ok()?;
        Some(best)
    }
}

// Some providers report a nearby paragraph for RangeFromPoint. Constrain each
// endpoint to the text node under the pointer.
fn endpoint(
    automation: &IUIAutomation,
    pattern: &IUIAutomationTextPattern,
    (x, y): Point,
) -> Option<IUIAutomationTextRange> {
    unsafe {
        let point = POINT { x, y };
        let leaf = automation.ElementFromPoint(point).ok()?;
        if !safe_control(&leaf) {
            return None;
        }
        if leaf.CurrentControlType().ok()? == UIA_TextControlTypeId {
            let node = pattern.RangeFromChild(&leaf).ok()?;
            if let Some((left, top, right, bottom)) = single_line(&node)
                && (top..=bottom).contains(&(y as f64))
            {
                return line_endpoint(node, left, right, x as f64);
            }
            let hit = pattern.RangeFromPoint(point).ok()?;
            if hit.CompareEndpoints(START, &node, START).ok()? < 0
                || hit.CompareEndpoints(START, &node, END).ok()? > 0
            {
                return None;
            }
            return Some(hit);
        }
        pattern.RangeFromPoint(point).ok()
    }
}

fn candidate_at(automation: &IUIAutomation, drag: Drag) -> Option<Candidate> {
    let first = hit(automation, drag.focus, drag.from)?;
    let last = hit(automation, drag.focus, drag.to)?;
    let same = unsafe { automation.CompareElements(&first, &last) }
        .ok()?
        .as_bool();
    if same && unsafe { first.CurrentControlType() }.ok()? == UIA_ImageControlTypeId {
        return Some(Candidate::Picture(first));
    }
    if same && let Some(text) = edit_text(&first, drag.focus) {
        return captured_text(text).map(Candidate::Text);
    }
    if let Some(text) = range_selection(automation, drag, first.clone(), last.clone(), same) {
        return Some(Candidate::Text(text));
    }
    if unsafe { first.CurrentControlType() }.ok()? == UIA_TextControlTypeId
        && unsafe { last.CurrentControlType() }.ok()? == UIA_TextControlTypeId
    {
        return Some(Candidate::Labels(first, last));
    }
    Some(Candidate::Rows(first, last, same))
}

fn range_selection(
    automation: &IUIAutomation,
    drag: Drag,
    first: IUIAutomationElement,
    last: IUIAutomationElement,
    same: bool,
) -> Option<String> {
    let first = provider_for(automation, drag.focus, first)?;
    unsafe {
        if !same
            && !automation
                .CompareElements(&first, &provider_for(automation, drag.focus, last)?)
                .ok()?
                .as_bool()
        {
            return None;
        }
        if let Some(text) = accessible_selection(&first).filter(|t| !t.is_empty()) {
            return captured_text(text);
        }
        let pattern: IUIAutomationTextPattern =
            first.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
        let mut a = endpoint(automation, &pattern, drag.from)?;
        let mut b = endpoint(automation, &pattern, drag.to)?;
        match a.CompareEndpoints(START, &b, START).ok()?.cmp(&0) {
            std::cmp::Ordering::Equal => return None,
            std::cmp::Ordering::Greater => std::mem::swap(&mut a, &mut b),
            std::cmp::Ordering::Less => {}
        }
        a.MoveEndpointByRange(END, &b, START).ok()?;
        if !safe_control(&a.GetEnclosingElement().ok()?) {
            return None;
        }
        captured_text(a.GetText((2 * MAX_CHARS + 1) as i32).ok()?.to_string())
    }
}
