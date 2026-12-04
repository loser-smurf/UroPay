//! The menu-bar process: an icon next to the input-source indicator, a menu, nothing else.
//!
//! - No Dock icon and no app switcher entry: the event loop runs with the `Accessory`
//!   activation policy (set through winit, no `unsafe`).
//! - One instance per user: an exclusive lock on `menubar.lock` in the data directory.
//!   A second launch exits quietly instead of adding a second icon.
//! - "Settings and keys…" spawns `uropay menubar --window`; while that window is open, a
//!   second click does not open another one.
//! - "Listen for «Uro»" (on by default when the model is installed) keeps a wake-word
//!   listener running; «Уро» opens the panel (`super::wake`, ADR 0017).
//!
//! This process holds no secret and reads no key.

use std::fs::{File, OpenOptions};
use std::process::{Child, Command};
use std::sync::Mutex;

use fs2::FileExt;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
use winit::application::ApplicationHandler;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
use winit::window::WindowId;

use uropay_core::{config, Config, Locale};

use super::icon;
use super::text::{labels, Labels};
use super::wake;

/// Lock file name inside the UroPay data directory.
const LOCK_FILE: &str = "menubar.lock";

/// Runs the menu-bar item until "Quit".
///
/// # Errors
///
/// A message when the event loop cannot start; another running instance is not an error.
pub fn run() -> Result<(), String> {
    let Some(lock) = acquire_single_instance()? else {
        tracing::info!("another menu-bar instance is running; exiting");
        return Ok(());
    };

    let event_loop = EventLoop::<MenuEvent>::with_user_event()
        .with_activation_policy(ActivationPolicy::Accessory)
        .with_default_menu(false)
        .build()
        .map_err(|error| format!("event loop: {error}"))?;
    event_loop.set_control_flow(ControlFlow::Wait);

    // Menu clicks arrive on a tray-icon thread; forward them into the event loop.
    let proxy = Mutex::new(event_loop.create_proxy());
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        if let Ok(proxy) = proxy.lock() {
            // The loop is gone only while quitting; a lost click then is harmless.
            let _ = proxy.send_event(event);
        }
    }));

    let loaded = Config::load_or_default(&config::default_path().map_err(|e| e.to_string())?).ok();
    let ru = loaded
        .as_ref()
        .is_some_and(|config| config.locale == Locale::Ru);
    let device = loaded.and_then(|config| config.voice_device);
    let model = wake::model_dir().filter(|dir| wake::model_present(dir));

    let mut app = TrayApp {
        labels: labels(ru),
        tray: None,
        open_id: None,
        quit_id: None,
        wake_item: None,
        window: None,
        wake: model.map(|model| wake::Supervisor::start(model, device)),
        _lock: lock,
    };
    event_loop
        .run_app(&mut app)
        .map_err(|error| format!("event loop: {error}"))
}

/// Holds the single-instance lock for the life of the process. `None` if another instance
/// already holds it.
fn acquire_single_instance() -> Result<Option<File>, String> {
    let dir = config::default_data_dir().map_err(|error| error.to_string())?;
    uropay_core::secure_fs::ensure_private_dir(&dir)
        .map_err(|error| format!("data directory: {error}"))?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK_FILE))
        .map_err(|error| format!("lock file: {error}"))?;
    match file.try_lock_exclusive() {
        Ok(()) => Ok(Some(file)),
        Err(_) => Ok(None),
    }
}

struct TrayApp {
    labels: &'static Labels,
    /// Kept alive: dropping it removes the icon.
    tray: Option<TrayIcon>,
    open_id: Option<MenuId>,
    quit_id: Option<MenuId>,
    /// "Listen for «Uro»" check item.
    wake_item: Option<CheckMenuItem>,
    /// The settings window process, if one was started.
    window: Option<Child>,
    /// The wake-word listener; `None` when the model is not installed.
    wake: Option<wake::Supervisor>,
    _lock: File,
}

impl TrayApp {
    /// Creates the icon. macOS wants this on the main thread once the loop is running.
    fn create_tray(&mut self) -> Result<(), String> {
        let header = MenuItem::new(self.labels.menu_header, false, None);
        let open = MenuItem::new(self.labels.menu_open, true, None);
        let quit = MenuItem::new(self.labels.menu_quit, true, None);
        let listen = if self.wake.is_some() {
            CheckMenuItem::new(self.labels.menu_wake, true, true, None)
        } else {
            CheckMenuItem::new(self.labels.menu_wake_missing, false, false, None)
        };
        let menu = Menu::new();
        menu.append_items(&[
            &header,
            &PredefinedMenuItem::separator(),
            &listen,
            &open,
            &PredefinedMenuItem::separator(),
            &quit,
        ])
        .map_err(|error| format!("menu: {error}"))?;

        let icon = Icon::from_rgba(icon::rgba(), icon::SIZE, icon::SIZE)
            .map_err(|error| format!("icon: {error}"))?;
        let tray = TrayIconBuilder::new()
            .with_icon(icon)
            .with_icon_as_template(true)
            .with_tooltip("UroPay")
            .with_menu(Box::new(menu))
            .build()
            .map_err(|error| format!("tray icon: {error}"))?;

        self.open_id = Some(open.id().clone());
        self.quit_id = Some(quit.id().clone());
        self.wake_item = Some(listen);
        self.tray = Some(tray);
        Ok(())
    }

    fn open_window(&mut self) {
        if let Some(child) = self.window.as_mut() {
            if matches!(child.try_wait(), Ok(None)) {
                tracing::info!("settings window is already open");
                return;
            }
        }
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                tracing::error!(%error, "cannot locate own executable");
                return;
            }
        };
        match Command::new(exe).args(["menubar", "--window"]).spawn() {
            Ok(child) => self.window = Some(child),
            Err(error) => tracing::error!(%error, "cannot start the settings window"),
        }
    }
}

impl ApplicationHandler<MenuEvent> for TrayApp {
    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        if cause == StartCause::Init {
            if let Err(message) = self.create_tray() {
                tracing::error!(%message, "menu-bar item could not be created");
                event_loop.exit();
            }
        }
    }

    fn resumed(&mut self, _event_loop: &ActiveEventLoop) {}

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: MenuEvent) {
        if self.open_id.as_ref() == Some(&event.id) {
            self.open_window();
        } else if let Some(item) = self
            .wake_item
            .as_ref()
            .filter(|item| item.id() == &event.id)
        {
            if let Some(wake) = &self.wake {
                wake.set_enabled(item.is_checked());
            }
        } else if self.quit_id.as_ref() == Some(&event.id) {
            // The settings window is a separate process and is left alone: it may be in the
            // middle of a Keychain write.
            self.wake = None; // stops the listener and releases the microphone
            self.tray = None;
            event_loop.exit();
        }
    }
}
