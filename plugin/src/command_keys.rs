//! Gives the editor the shortcuts with Cmd before the host can take them.
//!
//! REAPER handles these for the FX chain in `sendEvent:` of its application, whatever has the focus: Cmd+X in the editor
//! cut the whole plugin. Views and event monitors only see an event after that, so this has to go before `sendEvent:`.

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{msg_send, sel, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSView};
use std::cell::RefCell;
use std::sync::OnceLock;

type SendEvent = unsafe extern "C-unwind" fn(&AnyObject, Sel, &NSEvent);

/// What `sendEvent:` was before.
static HOST_SEND_EVENT: OnceLock<SendEvent> = OnceLock::new();

thread_local! {
    /// The open editors. AppKit only runs on the main thread.
    static EDITORS: RefCell<Vec<Weak<NSView>>> = const { RefCell::new(Vec::new()) };
}

/// The editor gets the shortcuts as long as this exists.
pub struct CommandKeys(Retained<NSView>);

impl CommandKeys {
    pub fn new(editor: &NSView) -> Self {
        install();
        EDITORS.with_borrow_mut(|editors| editors.push(Weak::new(editor)));
        // SAFETY: the pointer comes from a reference.
        Self(unsafe { Retained::retain(std::ptr::from_ref(editor).cast_mut()) }.expect("a reference is not null"))
    }
}

impl Drop for CommandKeys {
    fn drop(&mut self) {
        EDITORS.with_borrow_mut(|editors| {
            editors.retain(|editor| editor.load().is_some_and(|editor| editor != self.0));
        });
    }
}

/// Stays for the life of the process: others can have replaced the method after us, and would still call ours.
fn install() {
    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    if HOST_SEND_EVENT.get().is_some() || !keep_loaded() {
        return;
    }
    let app = NSApplication::sharedApplication(main_thread);
    // SAFETY: `sendEvent:` returns nothing and takes one event, as `SendEvent` and the encoding `v@:@` say.
    unsafe {
        let class: &AnyClass = msg_send![&*app, class];
        let Some(before) = class.instance_method(sel!(sendEvent:)) else {
            return;
        };
        let _ = HOST_SEND_EVENT.set(std::mem::transmute::<Imp, SendEvent>(before.implementation()));
        let class = std::ptr::from_ref(class).cast_mut();
        let ours = std::mem::transmute::<SendEvent, Imp>(send_event);
        objc2::ffi::class_replaceMethod(class, sel!(sendEvent:), ours, c"v@:@".as_ptr());
    }
}

/// The host must not unload the code that its application now calls.
fn keep_loaded() -> bool {
    // SAFETY: `info` is valid for the call, and the name in it stays valid while this library is loaded.
    unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        libc::dladdr(install as fn() as *const libc::c_void, &mut info) != 0
            && !libc::dlopen(info.dli_fname, libc::RTLD_LAZY | libc::RTLD_NODELETE).is_null()
    }
}

unsafe extern "C-unwind" fn send_event(app: &AnyObject, selector: Sel, event: &NSEvent) {
    if editor_takes(event) {
        return;
    }
    if let Some(host_send_event) = HOST_SEND_EVENT.get() {
        // SAFETY: these are the arguments that AppKit gave us for the same method.
        unsafe { host_send_event(app, selector, event) };
    }
}

fn editor_takes(event: &NSEvent) -> bool {
    if event.r#type() != NSEventType::KeyDown {
        return false;
    }
    // Caps lock does not change what the shortcuts do.
    let modifiers = event.modifierFlags()
        & (NSEventModifierFlags::Command
            | NSEventModifierFlags::Shift
            | NSEventModifierFlags::Option
            | NSEventModifierFlags::Control);
    if !modifiers.contains(NSEventModifierFlags::Command) {
        return false;
    }
    let Some(editor) = focused_editor(event) else {
        return false;
    };

    // Without an Edit menu for text, the text fields of the page could not do these.
    if modifiers == NSEventModifierFlags::Command {
        let action = match event.characters().map(|text| text.to_string().to_lowercase()).as_deref() {
            Some("c") => Some(sel!(copy:)),
            Some("x") => Some(sel!(cut:)),
            Some("v") => Some(sel!(paste:)),
            _ => None,
        };
        if let Some(action) = action {
            // SAFETY: `WKWebView` has these actions, which take the sender or nil.
            return unsafe { msg_send![&*editor, tryToPerform: action, with: std::ptr::null::<AnyObject>()] };
        }
    }
    // WebKit sends the event again if the page has no use for it, and then refuses it here. So the host gets it.
    editor.performKeyEquivalent(event)
}

fn focused_editor(event: &NSEvent) -> Option<Retained<NSView>> {
    EDITORS.with_borrow(|editors| {
        editors.iter().filter_map(Weak::load).find(|editor| {
            editor.window().is_some_and(|window| {
                let focused = window.firstResponder();
                window.windowNumber() == event.windowNumber()
                    && focused.is_some_and(|focused| std::ptr::addr_eq(&*focused, &**editor))
            })
        })
    })
}
