//! Some views expose a selected row but no text range. Never treat a row's
//! accessible name as an exact selection. It can include other fields.
use super::*;
use windows::Win32::UI::{
    Accessibility::{
        IUIAutomationLegacyIAccessiblePattern, UIA_BoundingRectanglePropertyId,
        UIA_ControlTypePropertyId, UIA_CustomControlTypeId, UIA_DataGridControlTypeId,
        UIA_DataItemControlTypeId, UIA_IsOffscreenPropertyId, UIA_LegacyIAccessiblePatternId,
        UIA_ListControlTypeId, UIA_ListItemControlTypeId, UIA_TableControlTypeId,
    },
    WindowsAndMessaging::{STATE_SYSTEM_PROTECTED, STATE_SYSTEM_SELECTED},
};

fn row(
    automation: &IUIAutomation,
    focus: Focus,
    mut element: IUIAutomationElement,
) -> Option<IUIAutomationElement> {
    unsafe {
        let walker = automation.RawViewWalker().ok()?;
        for _ in 0..8 {
            if !safe_control(&element) || element.CurrentProcessId().ok()? != focus.pid as i32 {
                return None;
            }
            let kind = element.CurrentControlType().ok()?;
            if [UIA_ListItemControlTypeId, UIA_DataItemControlTypeId].contains(&kind) {
                return Some(element);
            }
            // Don't turn an edit, button, or other interactive descendant into
            // a request for the containing item's name.
            if ![
                UIA_TextControlTypeId,
                UIA_GroupControlTypeId,
                UIA_CustomControlTypeId,
                UIA_PaneControlTypeId,
            ]
            .contains(&kind)
            {
                return None;
            }
            element = walker.GetParentElement(&element).ok()?;
        }
        None
    }
}

pub(super) fn dragged(
    automation: &IUIAutomation,
    drag: Drag,
    first: IUIAutomationElement,
    last: IUIAutomationElement,
    same: bool,
) -> Option<IUIAutomationElement> {
    if same && is_list(&first)? {
        return selected_row(&first, drag.from, drag.to)
            .or_else(|| visible_row(automation, &first, drag));
    }
    let first = row(automation, drag.focus, first)?;
    if same {
        return Some(first);
    }
    let last = row(automation, drag.focus, last)?;
    unsafe { automation.CompareElements(&first, &last) }
        .ok()?
        .as_bool()
        .then_some(first)
}

fn is_list(element: &IUIAutomationElement) -> Option<bool> {
    Some(
        [
            UIA_ListControlTypeId,
            UIA_DataGridControlTypeId,
            UIA_TableControlTypeId,
        ]
        .contains(&unsafe { element.CurrentControlType() }.ok()?),
    )
}

// Some providers return the list for ElementFromPoint. A pointer alone
// requires evidence of a selected child, even if only one row is visible.
fn selected_row(
    list: &IUIAutomationElement,
    from: Point,
    to: Point,
) -> Option<IUIAutomationElement> {
    let (items, count) = selection_children(list)?;
    let mut matched = None;
    for i in 0..count {
        let item = unsafe { items.GetElement(i) }.ok()?;
        if contains(&item, from, to)? {
            if matched.is_some() {
                return None;
            }
            matched = Some(item);
        }
    }
    matched
}

// Highlighting part of a message doesn't necessarily select its row. Only
// after an explicit capture, check visible direct children in one request.
// Do not fetch any names until both drag points identify a unique item.
fn visible_row(
    automation: &IUIAutomation,
    list: &IUIAutomationElement,
    drag: Drag,
) -> Option<IUIAutomationElement> {
    unsafe {
        let visible = automation
            .CreatePropertyCondition(UIA_IsOffscreenPropertyId, &false.into())
            .ok()?;
        let cache = automation.CreateCacheRequest().ok()?;
        cache.AddProperty(UIA_ControlTypePropertyId).ok()?;
        cache.AddProperty(UIA_BoundingRectanglePropertyId).ok()?;
        let children = list
            .FindAllBuildCache(TreeScope_Children, &visible, &cache)
            .ok()?;
        let count = children.Length().ok()?;
        if !(1..=64).contains(&count) {
            return None;
        }
        let mut matched = None;
        for i in 0..count {
            let item = children.GetElement(i).ok()?;
            if ![UIA_ListItemControlTypeId, UIA_DataItemControlTypeId]
                .contains(&item.CachedControlType().ok()?)
            {
                continue;
            }
            if inside(item.CachedBoundingRectangle().ok()?, drag.from, drag.to) {
                if matched.is_some() {
                    return None;
                }
                matched = Some(item);
            }
        }
        matched
    }
}

pub(super) fn selected(
    automation: &IUIAutomation,
    focus: Focus,
    element: IUIAutomationElement,
    point: Point,
) -> Option<String> {
    if is_list(&element)? {
        return name(&selected_row(&element, point, point)?, focus, point, point);
    }
    let item = row(automation, focus, element)?;
    let selected = unsafe {
        if let Ok(pattern) = item
            .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
        {
            pattern.CurrentIsSelected().ok()?.as_bool()
        } else {
            let legacy: IUIAutomationLegacyIAccessiblePattern = item
                .GetCurrentPatternAs(UIA_LegacyIAccessiblePatternId)
                .ok()?;
            legacy.CurrentState().ok()? & (STATE_SYSTEM_PROTECTED | STATE_SYSTEM_SELECTED)
                == STATE_SYSTEM_SELECTED
        }
    };
    selected.then(|| name(&item, focus, point, point))?
}

fn contains(item: &IUIAutomationElement, from: Point, to: Point) -> Option<bool> {
    let rect = unsafe { item.CurrentBoundingRectangle() }.ok()?;
    Some(inside(rect, from, to))
}

fn inside(rect: windows::Win32::Foundation::RECT, from: Point, to: Point) -> bool {
    [from, to]
        .into_iter()
        .all(|(x, y)| (rect.left..rect.right).contains(&x) && (rect.top..rect.bottom).contains(&y))
}

pub(super) fn name(
    item: &IUIAutomationElement,
    focus: Focus,
    from: Point,
    to: Point,
) -> Option<String> {
    unsafe {
        if !safe_control(item)
            || item.CurrentProcessId().ok()? != focus.pid as i32
            || item.CurrentIsOffscreen().ok()?.as_bool()
        {
            return None;
        }
        if !contains(item, from, to)? {
            return None;
        }
        let name = item.CurrentName().ok()?;
        if name.len() > 2 * MAX_CHARS {
            return None;
        }
        captured_text(String::from_utf16(&name).ok()?)
    }
}
