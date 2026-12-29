//! Last resort for static text with no usable text range. Only the endpoints
//! and consecutive text siblings are eligible, never a pane or window title.
use super::*;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;
use windows::Win32::Foundation::RECT;

fn label(element: &IUIAutomationElement, focus: Focus) -> Option<(RECT, String)> {
    unsafe {
        if element.CurrentControlType().ok()? != UIA_TextControlTypeId
            || !safe_control(element)
            || element.CurrentProcessId().ok()? != focus.pid as i32
            || element.CurrentIsOffscreen().ok()?.as_bool()
        {
            return None;
        }
        let rect = element.CurrentBoundingRectangle().ok()?;
        let text = element.CurrentName().ok()?;
        if text.is_empty() || text.len() > 2 * MAX_CHARS {
            return None;
        }
        Some((rect, String::from_utf16(&text).ok()?))
    }
}

pub(super) fn between(
    automation: &IUIAutomation,
    drag: Drag,
    mut first: IUIAutomationElement,
    mut last: IUIAutomationElement,
) -> Option<Selection> {
    unsafe {
        if first.CurrentControlType().ok()? != UIA_TextControlTypeId {
            return None;
        }
        let walker = automation.RawViewWalker().ok()?;
        let parent = walker.GetParentElement(&first).ok()?;
        if !safe_control(&parent)
            || parent.CurrentControlType().ok()? == UIA_EditControlTypeId
            || parent.CurrentProcessId().ok()? != drag.focus.pid as i32
            || !automation
                .CompareElements(&parent, &walker.GetParentElement(&last).ok()?)
                .ok()?
                .as_bool()
        {
            return None;
        }
        let (mut a, mut left) = label(&first, drag.focus)?;
        if automation.CompareElements(&first, &last).ok()?.as_bool() {
            if left.contains(['\r', '\n'])
                && [drag.from, drag.to]
                    .into_iter()
                    .all(|(x, y)| (a.left..a.right).contains(&x) && (a.top..a.bottom).contains(&y))
            {
                return captured_text(left).map(Selection::Item);
            }
            let start = boundary(&left, a, drag.from)?;
            let end = boundary(&left, a, drag.to)?;
            return captured_text(left[start.min(end)..start.max(end)].to_owned())
                .map(Selection::Preview);
        }
        let mut start = boundary(&left, a, drag.from)?;
        let (mut b, mut right) = label(&last, drag.focus)?;
        let mut end = boundary(&right, b, drag.to)?;
        if b.bottom <= a.top || (b.top < a.bottom && b.right <= a.left) {
            std::mem::swap(&mut first, &mut last);
            std::mem::swap(&mut a, &mut b);
            std::mem::swap(&mut left, &mut right);
            std::mem::swap(&mut start, &mut end);
        }
        let mut text = left[start..].to_owned();
        for _ in 0..16 {
            first = walker.GetNextSiblingElement(&first).ok()?;
            let done = automation.CompareElements(&first, &last).ok()?.as_bool();
            let (next, run) = if done {
                (b, right[..end].to_owned())
            } else {
                label(&first, drag.focus)?
            };
            let height = a.bottom.checked_sub(a.top)?;
            // Require adjacent runs in reading order. A gap, overlapping label,
            // intervening button, or different column invalidates the estimate.
            if next.top >= a.bottom
                && next.top.saturating_sub(a.bottom) <= height
                && next.right > a.left
                && next.left < a.right
            {
                text.push('\n');
            } else if next.left >= a.right
                && next.left.saturating_sub(a.right) <= height
                && next.bottom > a.top
                && next.top < a.bottom
            {
                if next.left - a.right > height / 5 {
                    text.push(' ');
                }
            } else {
                return None;
            }
            text.push_str(&run);
            if done {
                return captured_text(text).map(Selection::Preview);
            }
            if text.len() > MAX_CHARS * 4 {
                break;
            }
            a = next;
        }
        None
    }
}

// Estimate a byte offset only for a reasonably tight, single-line box.
// Round to a whole grapheme, accounting for double-width CJK and emoji.
fn boundary(text: &str, rect: RECT, (x, y): Point) -> Option<usize> {
    if !(rect.left..rect.right).contains(&x)
        || !(rect.top..rect.bottom).contains(&y)
        || text.contains(char::is_control)
    {
        return None;
    }
    let w = f64::from(rect.right) - f64::from(rect.left);
    let h = f64::from(rect.bottom) - f64::from(rect.top);
    let units = text.width() as f64;
    if !(0.15..=1.1).contains(&(w / h / units)) {
        return None;
    }
    let target = (f64::from(x) - f64::from(rect.left)) * units / w;
    let mut pos = 0.;
    for (offset, cluster) in text.grapheme_indices(true) {
        let width = cluster.width() as f64;
        if target < pos + width / 2. {
            return Some(offset);
        }
        pos += width;
    }
    Some(text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundaries_preserve_combining_marks_emoji_and_full_width_characters() {
        let text = "A中👩‍💻e\u{301}";
        let rect = RECT {
            left: -80,
            top: -30,
            right: -20,
            bottom: -10,
        };
        for (x, prefix) in [
            (-80, ""),
            (-70, "A"),
            (-50, "A中"),
            (-30, "A中👩‍💻"),
            (-21, text),
        ] {
            let idx = boundary(text, rect, (x, -20)).unwrap();
            assert_eq!(&text[..idx], prefix);
        }
        assert_eq!(boundary(text, rect, (-70, 1)), None);
        assert_eq!(boundary(text, rect, (-100, -16)), None);
        assert_eq!(boundary("a", rect, (-75, -16)), None);
    }
}
