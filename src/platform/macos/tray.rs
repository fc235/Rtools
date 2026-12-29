//! Native macOS menu bar status item (`NSStatusItem`) with left-click show and
//! right-click / Ctrl+click context menu.

use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSApplication, NSEventMask, NSEventModifierFlags, NSEventType, NSImage, NSMenu, NSMenuDelegate,
    NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSData, NSObject, NSObjectProtocol, NSSize, NSString, ns_string};

const ICON_PNG: &[u8] = include_bytes!("../../../assets/rtools.png");

pub enum Command {
    Show,
    Settings,
    CheckUpdate,
    Quit,
    #[allow(dead_code)]
    TaskbarCreated,
}

struct Ivars {
    emit: Rc<dyn Fn(Command)>,
    status_item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
}

define_class!(
    // SAFETY:
    // - `NSObject` has no special subclassing requirements.
    // - `TrayTarget` is strictly `MainThreadOnly` and does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct TrayTarget;

    impl TrayTarget {
        #[unsafe(method(onStatusClick:))]
        fn on_status_click(&self, _sender: Option<&AnyObject>) {
            let mtm = self.mtm();
            let ivars = self.ivars();
            let open_menu = NSApplication::sharedApplication(mtm)
                .currentEvent()
                .is_some_and(|event| {
                    let ty = event.r#type();
                    ty == NSEventType::RightMouseUp
                        || ty == NSEventType::RightMouseDown
                        || (ty == NSEventType::LeftMouseUp
                            && event.modifierFlags().contains(NSEventModifierFlags::Control))
                });

            if open_menu {
                ivars.status_item.setMenu(Some(&ivars.menu));
                if let Some(button) = ivars.status_item.button(mtm) {
                    // SAFETY: `performClick:` displays the temporarily attached status item menu.
                    unsafe { button.performClick(None) };
                }
                ivars.status_item.setMenu(None);
            } else {
                let emit = ivars.emit.clone();
                emit(Command::Show);
            }
        }

        #[unsafe(method(onShow:))]
        fn on_show(&self, _sender: Option<&AnyObject>) {
            let emit = self.ivars().emit.clone();
            emit(Command::Show);
        }

        #[unsafe(method(onSettings:))]
        fn on_settings(&self, _sender: Option<&AnyObject>) {
            let emit = self.ivars().emit.clone();
            emit(Command::Settings);
        }

        #[unsafe(method(onCheckUpdate:))]
        fn on_check_update(&self, _sender: Option<&AnyObject>) {
            let emit = self.ivars().emit.clone();
            emit(Command::CheckUpdate);
        }

        #[unsafe(method(onQuit:))]
        fn on_quit(&self, _sender: Option<&AnyObject>) {
            let emit = self.ivars().emit.clone();
            emit(Command::Quit);
        }
    }

    unsafe impl NSObjectProtocol for TrayTarget {}

    unsafe impl NSMenuDelegate for TrayTarget {
        #[unsafe(method(menuDidClose:))]
        fn menu_did_close(&self, _menu: &NSMenu) {
            self.ivars().status_item.setMenu(None);
        }
    }
);

impl TrayTarget {
    fn new(
        mtm: MainThreadMarker,
        emit: Rc<dyn Fn(Command)>,
        status_item: Retained<NSStatusItem>,
        menu: Retained<NSMenu>,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            emit,
            status_item,
            menu,
        });
        // SAFETY: `NSObject::init` is the designated initializer for `NSObject`.
        unsafe { msg_send![super(this), init] }
    }
}

fn add_menu_item(
    menu: &NSMenu,
    title: &NSString,
    target: &AnyObject,
    action: Sel,
    mtm: MainThreadMarker,
) {
    // SAFETY: `action` matches an Objective-C method defined on `TrayTarget`, which lives
    // as long as `Tray` (and items are removed in `Tray::drop`).
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            title,
            Some(action),
            ns_string!(""),
        )
    };
    unsafe { item.setTarget(Some(target)) };
    menu.addItem(&item);
}

pub struct Tray {
    handler: Retained<TrayTarget>,
}

impl Tray {
    pub fn show(_hwnd: isize, emit: impl Fn(Command) + 'static) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;

        let data = NSData::with_bytes(ICON_PNG);
        let image = NSImage::initWithData(NSImage::alloc(), &data)?;
        image.setSize(NSSize::new(18.0, 18.0));

        let status_bar = NSStatusBar::systemStatusBar();
        let status_item = status_bar.statusItemWithLength(NSVariableStatusItemLength);
        let Some(button) = status_item.button(mtm) else {
            status_bar.removeStatusItem(&status_item);
            return None;
        };

        let menu = NSMenu::new(mtm);
        let handler = TrayTarget::new(mtm, Rc::new(emit), status_item, menu);
        let target: &AnyObject = &handler;

        let ivars = handler.ivars();
        add_menu_item(
            &ivars.menu,
            ns_string!("打开 rtools"),
            target,
            sel!(onShow:),
            mtm,
        );
        add_menu_item(
            &ivars.menu,
            ns_string!("设置"),
            target,
            sel!(onSettings:),
            mtm,
        );
        add_menu_item(
            &ivars.menu,
            ns_string!("检查更新"),
            target,
            sel!(onCheckUpdate:),
            mtm,
        );
        ivars.menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_menu_item(
            &ivars.menu,
            ns_string!("退出 rtools"),
            target,
            sel!(onQuit:),
            mtm,
        );
        ivars
            .menu
            .setDelegate(Some(ProtocolObject::from_ref(&*handler)));

        button.setImage(Some(&image));
        button.setToolTip(Some(ns_string!("rtools · 左键打开，右键查看菜单")));
        button.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
        // SAFETY: `target` stays alive for the lifetime of `Tray` and is cleared in `Drop`.
        unsafe {
            button.setTarget(Some(target));
            button.setAction(Some(sel!(onStatusClick:)));
        }

        Some(Self { handler })
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let mtm = self.handler.mtm();
        let ivars = self.handler.ivars();
        if let Some(button) = ivars.status_item.button(mtm) {
            unsafe {
                button.setTarget(None);
                button.setAction(None);
            }
        }
        ivars.menu.setDelegate(None);
        ivars.menu.removeAllItems();
        ivars.status_item.setMenu(None);
        NSStatusBar::systemStatusBar().removeStatusItem(&ivars.status_item);
    }
}
