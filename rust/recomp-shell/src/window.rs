//! The game's window, and the keyboard while it has the focus.
//!
//! winit wants to run the program's main loop, but ultramodern has its own, which calls
//! [`poll`] about every millisecond; winit's `pump_events` is made for that.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::PhysicalKey;
use winit::platform::pump_events::{EventLoopExtPumpEvents, PumpStatus};
use winit::platform::{wayland, x11};
use winit::window::{Window, WindowAttributes, WindowId};

use crate::keys::{self, Keys};

/// How long the desktop may take to give us a window.
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);

/// Which window system to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    /// Wayland if there is one, else X11; or what `RECOMP_WINDOW_SYSTEM` says.
    Any,
    Wayland,
    X11,
}

impl System {
    fn parse(name: &str) -> Result<Self, String> {
        match name {
            "" => Ok(Self::Any),
            "wayland" => Ok(Self::Wayland),
            "x11" => Ok(Self::X11),
            other => Err(format!(
                "RECOMP_WINDOW_SYSTEM is wayland or x11, not {other:?}"
            )),
        }
    }
}

/// What other threads can see of the window.
struct Shared {
    window: OnceLock<Arc<Window>>,
    focused: AtomicBool,
    /// Width in the upper half, height in the lower.
    size: AtomicU64,
    keys: Keys,
}

static SHARED: Shared = Shared {
    window: OnceLock::new(),
    focused: AtomicBool::new(false),
    size: AtomicU64::new(0),
    keys: Keys::new(),
};

/// The window, once it is open.
pub fn window() -> Option<&'static Arc<Window>> {
    SHARED.window.get()
}

pub fn focused() -> bool {
    SHARED.focused.load(Ordering::Relaxed)
}

/// Whether a key is held (see [`keys::usage`]). Without the focus, none are.
pub fn key_held(usage: u8) -> bool {
    SHARED.keys.held(usage)
}

/// The window's size in pixels.
pub fn size() -> (u32, u32) {
    let size = SHARED.size.load(Ordering::Relaxed);
    ((size >> 32) as u32, size as u32)
}

fn set_size(size: PhysicalSize<u32>) {
    let packed = u64::from(size.width) << 32 | u64::from(size.height);
    SHARED.size.store(packed, Ordering::Relaxed);
}

struct App {
    attributes: WindowAttributes,
    error: Option<String>,
    closed: bool,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if SHARED.window.get().is_some() {
            return;
        }
        match event_loop.create_window(self.attributes.clone()) {
            Ok(window) => {
                set_size(window.inner_size());
                let _ = SHARED.window.set(Arc::new(window));
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.closed = true,
            WindowEvent::Resized(size) => set_size(size),
            WindowEvent::Focused(focused) => {
                SHARED.focused.store(focused, Ordering::Relaxed);
                if !focused {
                    // Their releases go to another window.
                    SHARED.keys.release_all();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key
                    && let Some(usage) = keys::usage(code)
                {
                    SHARED.keys.set(usage, event.state == ElementState::Pressed);
                }
            }
            _ => {}
        }
    }
}

struct Main {
    event_loop: EventLoop<()>,
    app: App,
}

impl Main {
    fn pump(&mut self) {
        let status = self
            .event_loop
            .pump_app_events(Some(Duration::ZERO), &mut self.app);
        if let PumpStatus::Exit(_) = status {
            self.app.closed = true;
        }
    }
}

thread_local! {
    static MAIN: RefCell<Option<Main>> = const { RefCell::new(None) };
}

/// Opens the window, of this size in the desktop's units. Once per program, from the main
/// thread. `app_id` is the name the desktop knows the program by.
pub fn open(
    title: &str,
    app_id: &str,
    width: u32,
    height: u32,
    system: System,
) -> Result<(), String> {
    let system = match system {
        System::Any => System::parse(&std::env::var("RECOMP_WINDOW_SYSTEM").unwrap_or_default())?,
        chosen => chosen,
    };
    let mut builder = EventLoop::builder();
    match system {
        System::Any => {}
        System::Wayland => {
            wayland::EventLoopBuilderExtWayland::with_wayland(&mut builder);
        }
        System::X11 => {
            x11::EventLoopBuilderExtX11::with_x11(&mut builder);
        }
    }
    let event_loop = builder.build().map_err(|e| e.to_string())?;

    let attributes = Window::default_attributes()
        .with_title(title)
        .with_inner_size(LogicalSize::new(width, height));
    let attributes =
        wayland::WindowAttributesExtWayland::with_name(attributes, app_id, String::new());
    let attributes = x11::WindowAttributesExtX11::with_name(attributes, app_id, app_id);

    let mut main = Main {
        event_loop,
        app: App {
            attributes,
            error: None,
            closed: false,
        },
    };
    let start = Instant::now();
    while window().is_none() {
        main.pump();
        if let Some(error) = main.app.error.take() {
            return Err(error);
        }
        if start.elapsed() > OPEN_TIMEOUT {
            return Err("the desktop didn't open the window".to_owned());
        }
    }
    MAIN.set(Some(main));
    Ok(())
}

/// Takes in window and keyboard events. `false` once the player closed the window.
pub fn poll() -> bool {
    MAIN.with_borrow_mut(|main| {
        let Some(main) = main else {
            return true;
        };
        main.pump();
        !main.app.closed
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_is_kept_whole() {
        set_size(PhysicalSize::new(1280, 960));
        assert_eq!(size(), (1280, 960));
    }

    #[test]
    fn window_systems_have_names() {
        assert_eq!(System::parse(""), Ok(System::Any));
        assert_eq!(System::parse("x11"), Ok(System::X11));
        assert_eq!(System::parse("wayland"), Ok(System::Wayland));
        assert!(System::parse("X").is_err());
    }
}
