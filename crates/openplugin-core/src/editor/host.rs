//! Editor-to-host gesture and request handle.

use std::rc::Rc;

use super::SizeRange;

/// One editor gesture on one parameter, by descriptor index, in plain units.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Gesture {
    /// The user grabbed the control: the host starts an automation touch.
    Begin(u32),
    /// A new plain value while the control is held.
    Perform(u32, f32),
    /// The user let go: the host ends the touch.
    End(u32),
}

type ContextMenuFn = Rc<dyn Fn(u32, i32, i32) -> bool>;

/// Where an editor sends its gestures. Created by the format bridge; cheap to
/// clone, main thread only (it is `!Send`).
///
/// ```
/// use openplugin_core::{EditorHost, Gesture};
/// use std::{cell::RefCell, rc::Rc};
/// let seen = Rc::new(RefCell::new(Vec::new()));
/// let sink = seen.clone();
/// let host = EditorHost::new(move |g| sink.borrow_mut().push(g));
/// host.set(2, 0.5);
/// host.perform(2, f32::NAN); // dropped: not finite
/// assert_eq!(*seen.borrow(), [Gesture::Begin(2), Gesture::Perform(2, 0.5), Gesture::End(2)]);
/// ```
#[derive(Clone)]
pub struct EditorHost {
    sink: Rc<dyn Fn(Gesture)>,
    resize: Option<Rc<dyn Fn(u32, u32) -> bool>>,
    context_menu: Option<ContextMenuFn>,
}

impl EditorHost {
    /// A host that hands every gesture to `sink`, with no resize or context
    /// menu handler. Format bridges make these; a test or a standalone app
    /// can too.
    pub fn new(sink: impl Fn(Gesture) + 'static) -> Self {
        Self { sink: Rc::new(sink), resize: None, context_menu: None }
    }

    /// The same host, with a way to ask the format's host for a new editor
    /// size. The handler returns whether the host agreed; the host then
    /// resizes the editor through its own calls (`set_size`, `ui:resize`).
    pub fn with_resize(mut self, request: impl Fn(u32, u32) -> bool + 'static) -> Self {
        self.resize = Some(Rc::new(request));
        self
    }

    /// The same host, with a way to ask the format's host for its context
    /// menu on a parameter (automation, MIDI learn). The handler gets the
    /// descriptor index and the position in editor points, origin top left,
    /// and returns whether the host showed a menu.
    pub fn with_context_menu(mut self, show: impl Fn(u32, i32, i32) -> bool + 'static) -> Self {
        self.context_menu = Some(Rc::new(show));
        self
    }

    /// Ask the host to show its context menu for parameter `param_index` at
    /// (`x`, `y`) points in the editor. True when the host showed one; false
    /// when the format or host has none (the editor then shows the SDK's own
    /// small menu, see [`super::Editor::take_param_menu`]).
    pub fn context_menu(&self, param_index: usize, x: f32, y: f32) -> bool {
        if !x.is_finite() || !y.is_finite() || param_index > u32::MAX as usize {
            return false;
        }
        match &self.context_menu {
            Some(show) => show(param_index as u32, x.round() as i32, y.round() as i32),
            None => false,
        }
    }

    /// Ask the host to give the editor `width` x `height` points. The size is
    /// brought into the editor's [`SizeRange`] first. Returns whether the host
    /// agreed; a `false` leaves the editor as it is. The editor is resized
    /// later, through [`super::Editor::resize`], and not inside this call.
    pub fn request_resize(&self, range: &SizeRange, width: u32, height: u32) -> bool {
        let (w, h) = range.clamp(width, height);
        match &self.resize {
            Some(request) => request(w, h),
            None => false,
        }
    }

    /// A host that drops every gesture (previews, tests, a standalone window
    /// that applies values itself).
    pub fn detached() -> Self {
        Self::new(|_| {})
    }

    /// Send one gesture as is. [`Self::begin`], [`Self::perform`],
    /// [`Self::end`] and [`Self::set`] are the usual forms; this one does not
    /// drop a non-finite value.
    pub fn send(&self, gesture: Gesture) {
        (self.sink)(gesture);
    }

    /// The user grabbed a control.
    pub fn begin(&self, index: usize) {
        self.send(Gesture::Begin(index as u32));
    }

    /// A new plain value while the control is held.
    pub fn perform(&self, index: usize, plain: f32) {
        if plain.is_finite() {
            self.send(Gesture::Perform(index as u32, plain));
        }
    }

    /// The user let go.
    pub fn end(&self, index: usize) {
        self.send(Gesture::End(index as u32));
    }

    /// A complete change in one call: begin, perform, end. For clicks, steps
    /// and preset loads, where there is no drag to hold the gesture open.
    pub fn set(&self, index: usize, plain: f32) {
        self.begin(index);
        self.perform(index, plain);
        self.end(index);
    }
}
