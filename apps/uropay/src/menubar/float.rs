//! Makes the voice panel an overlay: it appears above every window — including a full-screen
//! browser — on the **current** desktop, without activating UroPay, switching Spaces or taking
//! keyboard focus from the app the user is in.
//!
//! The window is taken from `NSApplication.windows` (the panel is the only window of its
//! process), so no raw `NSView` pointer is dereferenced: every call here is safe
//! (`unsafe_code = forbid` holds).

use eframe::EventLoopBuilderHook;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSStatusWindowLevel, NSWindowCollectionBehavior};
use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};

/// No Dock icon, and launching does not bring UroPay to the front.
pub fn event_loop_hook() -> Option<EventLoopBuilderHook> {
    Some(Box::new(|builder| {
        builder
            .with_activation_policy(ActivationPolicy::Accessory)
            .with_activate_ignoring_other_apps(false);
    }))
}

/// Call from the eframe app creator (main thread): joins all Spaces, floats over full-screen
/// apps and shows the window without activating the app. Off the main thread it does nothing.
pub fn float_over_everything() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    for window in app.windows().iter() {
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        window.setLevel(NSStatusWindowLevel);
        window.setHidesOnDeactivate(false);
        window.orderFrontRegardless();
    }
}
