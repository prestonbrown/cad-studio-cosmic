//! The permission to bring one of the app's own windows forward on Wayland. A
//! compositor gives it to a sandboxed app only for the serial of the press
//! that asked for it. The toolkit's token request leaves out a mouse press while the
//! window has the keyboard, so this listens for the presses itself, beside
//! the toolkit and on the same connection.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use cosmic::cctk::wayland_client::backend::{Backend, ObjectId};
use cosmic::cctk::wayland_client::globals::{GlobalListContents, registry_queue_init};
use cosmic::cctk::wayland_client::protocol::{
    wl_keyboard::{self, WlKeyboard},
    wl_pointer::{self, WlPointer},
    wl_registry::{self, WlRegistry},
    wl_seat::{self, WlSeat},
    wl_surface::WlSurface,
};
use cosmic::cctk::wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop,
};
use cosmic::cctk::wayland_protocols::xdg::activation::v1::client::{
    xdg_activation_token_v1::{self, XdgActivationTokenV1},
    xdg_activation_v1::XdgActivationV1,
};
use cosmic::iced::window::Window;
use cosmic::iced::window::raw_window_handle::{RawDisplayHandle, RawWindowHandle};

/// The serial of the last key or button pressed in any of the app's windows.
/// 0: none yet.
static LAST_PRESS: AtomicU32 = AtomicU32::new(0);

static LISTENER: OnceLock<Option<Listener>> = OnceLock::new();

struct Listener {
    connection: Connection,
    seat: WlSeat,
    activation: XdgActivationV1,
}

/// Start listening on the connection `window` is on. Off Wayland, and with a
/// compositor that has no activation, nothing listens.
pub fn listen(window: &dyn Window) {
    LISTENER.get_or_init(|| Listener::start(window));
}

/// A token for the last press, made in `window`, the one in use.
pub fn token(window: &dyn Window) -> Option<String> {
    let listener = LISTENER.get()?.as_ref()?;
    let Ok(RawWindowHandle::Wayland(handle)) = window.window_handle().map(|h| h.as_raw()) else {
        return None;
    };
    // SAFETY: the pointer is the live surface of a window borrowed here, and
    // the proxy made from it is only used to name the surface.
    let surface =
        unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()) }
            .and_then(|id| WlSurface::from_id(&listener.connection, id))
            .ok()?;
    // the answer is waited for here, while the window cannot close
    let mut events = listener.connection.new_event_queue::<Granted>();
    let token = listener
        .activation
        .get_activation_token(&events.handle(), ());
    token.set_surface(&surface);
    let press = LAST_PRESS.load(Ordering::Relaxed);
    if press != 0 {
        token.set_serial(press, &listener.seat);
    }
    token.commit();
    let mut granted = Granted::default();
    let answered = events.roundtrip(&mut granted);
    token.destroy();
    answered.ok()?;
    granted.0
}

impl Listener {
    fn start(window: &dyn Window) -> Option<Self> {
        let Ok(RawDisplayHandle::Wayland(handle)) = window.display_handle().map(|h| h.as_raw())
        else {
            return None;
        };
        // SAFETY: the display is the toolkit's, which keeps it until the
        // process ends.
        let backend = unsafe { Backend::from_foreign_display(handle.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        let (globals, mut events) = registry_queue_init::<Presses>(&connection).ok()?;
        let queue = events.handle();
        let activation = globals.bind(&queue, 1..=1, ()).ok()?;
        let seat = globals.bind(&queue, 1..=1, ()).ok()?;
        std::thread::Builder::new()
            .name("presses".to_string())
            .spawn(move || {
                let mut presses = Presses::default();
                while events.blocking_dispatch(&mut presses).is_ok() {}
            })
            .ok()?;
        Some(Listener {
            connection,
            seat,
            activation,
        })
    }
}

/// The devices listened to, held while the seat has them.
#[derive(Default)]
struct Presses {
    pointer: Option<WlPointer>,
    keyboard: Option<WlKeyboard>,
}

impl Dispatch<WlSeat, ()> for Presses {
    fn event(
        presses: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(has),
        } = event
        else {
            return;
        };
        presses.pointer = has.contains(wl_seat::Capability::Pointer).then(|| {
            presses
                .pointer
                .take()
                .unwrap_or_else(|| seat.get_pointer(queue, ()))
        });
        presses.keyboard = has.contains(wl_seat::Capability::Keyboard).then(|| {
            presses
                .keyboard
                .take()
                .unwrap_or_else(|| seat.get_keyboard(queue, ()))
        });
    }
}

impl Dispatch<WlPointer, ()> for Presses {
    fn event(
        _: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Button { serial, .. } = event {
            LAST_PRESS.store(serial, Ordering::Relaxed);
        }
    }
}

impl Dispatch<WlKeyboard, ()> for Presses {
    fn event(
        _: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Key { serial, .. } = event {
            LAST_PRESS.store(serial, Ordering::Relaxed);
        }
    }
}

/// The token given.
#[derive(Default)]
struct Granted(Option<String>);

impl Dispatch<XdgActivationTokenV1, ()> for Granted {
    fn event(
        granted: &mut Self,
        _: &XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            granted.0 = Some(token);
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Presses {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Presses: XdgActivationV1);
