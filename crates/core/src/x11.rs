//! What an X11 window shows before the first frame.

use anyhow::{Context as _, Result};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;
use x11rb::protocol::xproto::{ChangeWindowAttributesAux, ConnectionExt, Window as WindowId};
use x11rb::rust_connection::RustConnection;

/// A black background for a window that has nothing to show yet.
///
/// winit creates X11 windows without a background. The server then leaves in a new window what
/// was on the screen before, until the first frame covers it: for as long as the GPU setup and
/// [`Game::init`](crate::Game::init) take.
pub(crate) struct Backdrop {
    /// winit doesn't share its connection as safe code, so this is another one.
    connection: RustConnection,
    window: WindowId,
}

impl Backdrop {
    /// Give `window` the background. Call it before the window is shown: the server paints the
    /// background as the window appears. `None` if this is not an X11 window, or if the server
    /// refuses, which only costs the background.
    pub(crate) fn new(window: &Window) -> Option<Self> {
        let window = match window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Xlib(handle) => WindowId::try_from(handle.window).ok()?,
            RawWindowHandle::Xcb(handle) => handle.window.get(),
            _ => return None,
        };
        Self::connect(window)
            .inspect_err(|e| log::debug!("no background for the window: {e:?}"))
            .ok()
    }

    fn connect(window: WindowId) -> Result<Self> {
        let (connection, _) = x11rb::connect(None).context("connecting to the X server")?;
        let black = ChangeWindowAttributesAux::new().background_pixel(0);
        // `check` waits for the server, so the background is there before winit's connection
        // asks to show the window.
        connection
            .change_window_attributes(window, &black)?
            .check()?;
        Ok(Self { connection, window })
    }

    /// Take the background away once a frame covers the window: with one, the server would
    /// paint the window black on every resize, before the game draws it anew.
    pub(crate) fn remove(self) {
        if let Err(e) = self.try_remove() {
            log::debug!("the window keeps its background: {e:?}");
        }
    }

    fn try_remove(&self) -> Result<()> {
        let none = ChangeWindowAttributesAux::new().background_pixmap(x11rb::NONE);
        // Wait for the server: a request still under way is lost when the connection closes.
        self.connection
            .change_window_attributes(self.window, &none)?
            .check()?;
        Ok(())
    }
}
