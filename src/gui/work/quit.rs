//! Quitting on macOS: Cmd+Q, the menu, the Dock or the end of the session.
//!
//! All of them send `terminate:` to the application. winit does not answer the question that
//! comes first, so that the windows would close at once: the edits are still saved, by
//! `on_exit` and the end of the threads, but an import would be cut and settings that cannot be
//! saved would be lost without a word. The missing answer is added here: not now, and the
//! window is asked to close as with its button. When the session ends, macOS says that Chambre
//! noire interrupted it if the application takes a moment to close; it is enough to ask again.
use eframe::egui::{Context, ViewportCommand, ViewportId};
use objc2::ffi::class_addMethod;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::sel;
use std::sync::OnceLock;

static WINDOW: OnceLock<Context> = OnceLock::new();

/// Values of `NSApplicationTerminateReply`.
const CANCEL: usize = 0;
const NOW: usize = 1;

extern "C-unwind" fn should_terminate(_: *mut AnyObject, _: Sel, _: *mut AnyObject) -> usize {
    match WINDOW.get() {
        Some(ctx) => {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
            CANCEL
        }
        None => NOW,
    }
}

/// To call once the event loop runs: the class of winit then exists.
pub fn like_the_window_button(ctx: &Context) {
    let added = AnyClass::get(c"WinitApplicationDelegate").is_some_and(|class| {
        let _ = WINDOW.set(ctx.clone());
        type Answer = extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize;
        // SAFETY: the signature is the one described: an unsigned integer (Q) from the object
        // (@), the selector (:) and the application (@). Does nothing if there is one already.
        unsafe {
            let answer = std::mem::transmute::<Answer, Imp>(should_terminate);
            class_addMethod(std::ptr::from_ref(class).cast_mut(), sel!(applicationShouldTerminate:), answer, c"Q@:@".as_ptr()).as_bool()
        }
    });
    if !added {
        eprintln!("quitting from the menu does not ask before closing");
    }
}
