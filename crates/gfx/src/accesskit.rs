//! Carries the window's AccessKit adapter from the app loop, which has to create it before the
//! window is shown, to the overlay that describes its widgets to screen readers.

use std::sync::mpsc::{Receiver, Sender, channel};

use accesskit::{ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, TreeUpdate};
use accesskit_winit::{Adapter, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;

use crate::Graphics;

/// A window's AccessKit adapter and what assistive technology asks of it. The app loop makes one
/// per window; `game_toolkit_ui::Ui` takes it with [`Graphics::take_accesskit`].
pub struct AccessKit {
    /// Takes the tree of widgets, and the window's events.
    pub adapter: Adapter,
    /// Requests for a tree, actions on its nodes, and word that nobody listens any more. Read
    /// them once per frame: they don't wake the event loop.
    pub events: Receiver<WindowEvent>,
}

impl AccessKit {
    /// Connect `window` to the platform's accessibility service.
    ///
    /// # Panics
    ///
    /// If `window` has already been shown.
    pub fn new(event_loop: &ActiveEventLoop, window: &Window) -> Self {
        let (sender, events) = channel();
        // Plain handlers rather than the event loop's proxy: that would need a public event
        // type, and the loop runs all the time anyway.
        let forward = Forward(sender);
        let adapter = Adapter::with_direct_handlers(
            event_loop,
            window,
            forward.clone(),
            forward.clone(),
            forward,
        );
        Self { adapter, events }
    }
}

/// Queues what the platform's accessibility service calls, possibly from another thread. Nobody
/// may be listening, e.g. in a game that never creates a `Ui`.
#[derive(Clone)]
struct Forward(Sender<WindowEvent>);

impl ActivationHandler for Forward {
    /// The tree follows with the next frame.
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        self.0.send(WindowEvent::InitialTreeRequested).ok();
        None
    }
}

impl ActionHandler for Forward {
    fn do_action(&mut self, request: ActionRequest) {
        self.0.send(WindowEvent::ActionRequested(request)).ok();
    }
}

impl DeactivationHandler for Forward {
    fn deactivate_accessibility(&mut self) {
        self.0.send(WindowEvent::AccessibilityDeactivated).ok();
    }
}

impl Graphics {
    /// Keep the window's AccessKit adapter until an overlay takes it. The app loop calls this.
    pub fn set_accesskit(&self, accesskit: AccessKit) {
        self.accesskit.set(Some(accesskit));
    }

    /// Take the window's AccessKit adapter; `None` if it is already taken. There is one tree of
    /// widgets per window, so only the first `Ui` is announced.
    pub fn take_accesskit(&self) -> Option<AccessKit> {
        self.accesskit.take()
    }
}
