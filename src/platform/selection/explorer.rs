//! Resolve the focused Explorer tab (or desktop) without synthesizing Ctrl+C.
use super::{Attachment, Focus, attachment::MAX_FILES, edit_class, window_class};
use windows::{
    Win32::{
        System::{
            Com::{
                CLSCTX_LOCAL_SERVER, CoCreateInstance, CoTaskMemFree, IDispatch, IServiceProvider,
            },
            Variant::VARIANT,
        },
        UI::Shell::{
            IFolderView2, IShellBrowser, IShellWindows, SID_STopLevelBrowser, SIGDN_FILESYSPATH,
            SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
        },
    },
    core::Interface,
};
use windows_sys::Win32::UI::WindowsAndMessaging::IsChild;

/// Remember the focused HWND before the launcher takes foreground focus.
/// The COM calls run on the worker and match the view, not just the frame
/// shared by all tabs in a Windows 11 Explorer window.
pub struct Explorer {
    control: isize,
    desktop: bool,
}

impl Explorer {
    pub fn current(foreground: isize) -> Option<Self> {
        let focus = Focus::current()?;
        if focus.window != foreground {
            return None;
        }
        Self::focused(focus)
    }

    pub(super) fn focused(focus: Focus) -> Option<Self> {
        let desktop = match window_class(focus.window)?.as_str() {
            "CabinetWClass" | "ExploreWClass" => false,
            "Progman" | "WorkerW" => true,
            _ => return None,
        };
        if focus.control == 0 || edit_class(&window_class(focus.control)?) {
            return None;
        }
        Some(Self {
            control: focus.control,
            desktop,
        })
    }

    fn folder_view(self) -> Option<IFolderView2> {
        unsafe {
            let windows: IShellWindows =
                CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER).ok()?;
            if self.desktop {
                let mut hwnd = 0;
                let desktop = windows
                    .FindWindowSW(
                        &VARIANT::from(0i32),
                        &VARIANT::default(),
                        SWC_DESKTOP,
                        &mut hwnd,
                        SWFO_NEEDDISPATCH,
                    )
                    .ok()?;
                self.match_view(desktop)
            } else {
                (0..windows.Count().ok()?)
                    .find_map(|i| self.match_view(windows.Item(&i.into()).ok()?))
            }
        }
    }

    pub fn selected(self) -> Option<Attachment> {
        // IShellView::GetWindow is an input-synchronous COM call and needs an STA.
        let _com = crate::platform::shell::init_com()?;
        let paths = Self::selected_paths(&self.folder_view()?)?;
        drop(_com);
        Some(Attachment::files(paths))
    }

    fn selected_paths(view: &IFolderView2) -> Option<Vec<String>> {
        unsafe {
            let items = view.GetSelection(false).ok()?;
            let count = items.GetCount().ok()?;
            if !(1..=MAX_FILES).contains(&count) {
                return None;
            }
            let mut paths = Vec::with_capacity(count as usize);
            for i in 0..count {
                let path = items
                    .GetItemAt(i)
                    .ok()?
                    .GetDisplayName(SIGDN_FILESYSPATH)
                    .ok()?;
                let text = path.to_string();
                CoTaskMemFree(Some(path.0.cast()));
                paths.push(text.ok()?);
            }
            Some(paths)
        }
    }

    fn match_view(&self, dispatch: IDispatch) -> Option<IFolderView2> {
        unsafe {
            let provider = dispatch.cast::<IServiceProvider>().ok()?;
            let browser: IShellBrowser = provider.QueryService(&SID_STopLevelBrowser).ok()?;
            let view = browser.QueryActiveShellView().ok()?;
            let hwnd = view.GetWindow().ok()?.0;
            if hwnd as isize != self.control && IsChild(hwnd, self.control as _) == 0 {
                return None;
            }
            view.cast().ok()
        }
    }
}

#[cfg(test)]
mod tests;
