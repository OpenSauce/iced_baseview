use baseview::WindowSize;
use baseview::dpi::LogicalSize;
use iced_core::keyboard::Modifiers;
use iced_core::theme;
use iced_program::Program;
use std::marker::PhantomData;

use crate::core::mouse;
use crate::core::{Color, Size};
use crate::graphics::Viewport;
use crate::program;
use crate::shell::SharedWindowSize;
use crate::shell::conversion::cursor_position;
use crate::shell::window::WindowQueue;
use crate::window;

/// The state of a windowed [`Application`].
pub struct State<P: Program> {
    _title: String,
    viewport: Viewport,
    surface_version: u64,
    cursor_position: Option<iced_runtime::core::Point>,
    theme: Option<P::Theme>,
    theme_mode: theme::Mode,
    default_theme: P::Theme,
    style: theme::Style,
    shared_window_size: SharedWindowSize,
    pub system_scale_factor: f64,
    pub modifiers: Modifiers,
    window_queue: WindowQueue,
    /// SauceEQ patch (PATCHES.md #2): the logical size of a zoom change `synchronize` applied
    /// that `run_instance` has not yet turned into a `Resized`.
    rescaled: Option<Size<f32>>,
    program: PhantomData<P>,
}

/// SauceEQ patch (PATCHES.md #2): applies a new zoom to the viewport at once.
///
/// Upstream rebuilt the viewport with a new zoom only on a `Resized`, so a host that keeps the
/// frame (Ardour's `GtkSocket` swallows the resize) went on drawing the old scale while the
/// pointer already used the new zoom. With an unchanged zoom nothing is touched and `None` is
/// returned. Otherwise the new logical size is returned, after, in this order:
/// 1. the shared zoom is stored and a `ResizeWindow` with the **old** logical size is queued
///    (`drain_window_commands` multiplies it by the new zoom; queued after the rebuild it would
///    ask for the current size);
/// 2. the viewport is rebuilt at the current physical size with `system × new zoom`;
/// 3. `surface_version` goes up by one;
/// 4. the shared `WindowSize` is written (physical unchanged, scale = total, logical =
///    physical ÷ total), before the synthetic `Resized` can reach the program, so a program
///    that derives the system scale from it (shared scale ÷ zoom) still gets the system's.
fn apply_zoom(
    viewport: &mut Viewport,
    surface_version: &mut u64,
    system_scale_factor: f64,
    new_zoom_factor: f32,
    shared_window_size: &SharedWindowSize,
    window_queue: &mut WindowQueue,
) -> Option<Size<f32>> {
    if shared_window_size.user_scale_factor() == new_zoom_factor {
        return None;
    }
    shared_window_size.set_user_scale_factor(new_zoom_factor);

    // 1.
    window_queue.send(super::WindowCommand::ResizeWindow {
        size: viewport.logical_size(),
    });

    // 2.
    let physical = viewport.physical_size();
    let total_scale_factor = system_scale_factor * f64::from(new_zoom_factor);
    *viewport = Viewport::with_physical_size(physical, total_scale_factor as f32);

    // 3.
    *surface_version += 1;

    // 4.
    let physical = baseview::dpi::PhysicalSize::new(physical.width, physical.height);
    let logical: LogicalSize<f64> = physical.to_logical(total_scale_factor);
    shared_window_size.set(WindowSize {
        logical,
        physical,
        scale_factor: total_scale_factor,
    });

    Some(Size::new(logical.width as f32, logical.height as f32))
}

impl<P: Program> State<P> {
    /// Creates a new [`State`] for the provided [`Program`] and window.
    pub fn new(
        program: &program::Instance<P>,
        window_id: window::Id,
        window_physical_size: Size<u32>,
        system_scale_factor: f64,
        system_theme: theme::Mode,
        window_queue: WindowQueue,
        shared_window_size: SharedWindowSize,
    ) -> Self {
        let title = program.title(window_id);
        let zoom_factor = program.scale_factor(window_id);
        let theme = program.theme(window_id);
        let theme_mode = theme.as_ref().map(theme::Base::mode).unwrap_or_default();
        let default_theme = <P::Theme as theme::Base>::default(system_theme);
        let style = program.style(theme.as_ref().unwrap_or(&default_theme));

        let viewport = Viewport::with_physical_size(
            window_physical_size,
            system_scale_factor as f32 * zoom_factor,
        );

        shared_window_size.set_user_scale_factor(zoom_factor);

        Self {
            _title: title,
            viewport,
            surface_version: 0,
            cursor_position: None,
            theme,
            theme_mode,
            default_theme,
            style,
            shared_window_size,
            system_scale_factor,
            modifiers: Default::default(),
            window_queue,
            rescaled: None,
            program: PhantomData,
        }
    }

    /// Returns the current [`Viewport`] of the [`State`].
    pub fn viewport(&self) -> &Viewport {
        &self.viewport
    }

    pub fn surface_version(&self) -> u64 {
        self.surface_version
    }

    /// Returns the physical [`Size`] of the [`Viewport`] of the [`State`].
    pub fn physical_size(&self) -> Size<u32> {
        self.viewport.physical_size()
    }

    /// Returns the logical [`Size`] of the [`Viewport`] of the [`State`].
    pub fn logical_size(&self) -> Size<f32> {
        self.viewport.logical_size()
    }

    pub fn system_scale_factor(&self) -> f32 {
        self.system_scale_factor as f32
    }

    /// Returns the current cursor position of the [`State`].
    pub fn cursor(&self) -> mouse::Cursor {
        self.cursor_position
            .map(mouse::Cursor::Available)
            .unwrap_or(mouse::Cursor::Unavailable)
    }

    /// Returns the current theme of the [`State`].
    pub fn theme(&self) -> &P::Theme {
        self.theme.as_ref().unwrap_or(&self.default_theme)
    }

    /// Returns the current background [`Color`] of the [`State`].
    pub fn background_color(&self) -> Color {
        self.style.background_color
    }

    /// Returns the current text [`Color`] of the [`State`].
    pub fn text_color(&self) -> Color {
        self.style.text_color
    }

    pub fn update_cursor_position(&mut self, event: &baseview::Event) {
        match event {
            baseview::Event::Mouse(baseview::MouseEvent::CursorMoved {
                position,
                modifiers: _,
            }) => {
                let zoom_factor = self.shared_window_size.user_scale_factor();

                self.cursor_position = Some(cursor_position(
                    *position,
                    self.system_scale_factor,
                    zoom_factor,
                ));
            }
            baseview::Event::Mouse(baseview::MouseEvent::CursorLeft) => {
                self.cursor_position = None;
            }
            _ => {}
        }
    }

    pub fn resized(&mut self, new_size: WindowSize) {
        let zoom_factor = self.shared_window_size.user_scale_factor();
        let total_scale_factor = new_size.scale_factor * zoom_factor as f64;

        if self.system_scale_factor != new_size.scale_factor {
            self.system_scale_factor = new_size.scale_factor;

            // Resize the window with the previous logical size if the scale
            // factor changed.
            self.window_queue.send(super::WindowCommand::ResizeWindow {
                size: self.viewport.logical_size(),
            });
        }

        self.viewport = Viewport::with_physical_size(
            Size::new(new_size.physical.width, new_size.physical.height),
            total_scale_factor as f32,
        );

        self.surface_version += 1;
    }

    /// SauceEQ patch (PATCHES.md #2): takes the zoom change the last `synchronize` applied, if
    /// `run_instance` has not taken it yet.
    pub(crate) fn take_rescaled(&mut self) -> Option<Size<f32>> {
        self.rescaled.take()
    }

    /// Synchronizes the [`State`] with its [`Program`] and its respective window.
    pub fn synchronize(&mut self, program: &program::Instance<P>, window_id: window::Id) {
        // Update window title
        let new_title = program.title(window_id);
        if self._title != new_title {
            // TODO
            self._title = new_title;
        }

        // Update scale factor (SauceEQ patch, PATCHES.md #2: the viewport follows at once)
        if let Some(logical) = apply_zoom(
            &mut self.viewport,
            &mut self.surface_version,
            self.system_scale_factor,
            program.scale_factor(window_id),
            &self.shared_window_size,
            &mut self.window_queue,
        ) {
            self.rescaled = Some(logical);
        }

        // Update theme and appearance
        self.theme = program.theme(window_id);
        self.style = program.style(self.theme());

        let new_mode = self
            .theme
            .as_ref()
            .map(theme::Base::mode)
            .unwrap_or_default();

        if self.theme_mode != new_mode {
            self.theme_mode = if new_mode == theme::Mode::None {
                theme::Base::mode(&self.default_theme)
            } else {
                new_mode
            };
        }
    }

    pub fn set_system_theme(
        &mut self,
        window_id: window::Id,
        system_theme: theme::Mode,
        program: &program::Instance<P>,
    ) {
        let theme = program.theme(window_id);
        self.theme_mode = theme.as_ref().map(theme::Base::mode).unwrap_or_default();
        self.default_theme = <P::Theme as theme::Base>::default(system_theme);
        self.style = program.style(theme.as_ref().unwrap_or(&self.default_theme));
    }
}

/// SauceEQ patch (PATCHES.md #2): `apply_zoom`. The literals
/// are worked by hand from the inputs (system 2, zoom 1.25 → 1.5, a 2000 × 1200 px window).
#[cfg(test)]
mod tests {
    use super::apply_zoom;
    use crate::core::Size;
    use crate::graphics::Viewport;
    use crate::shell::window::{WindowCommand, WindowQueue};
    use crate::shell::{SharedWindowSize, SharedWindowSizeInner};
    use baseview::WindowSize;
    use baseview::dpi::{LogicalSize, PhysicalSize};
    use crossbeam_utils::atomic::AtomicCell;
    use std::sync::{Arc, Mutex};

    const SYSTEM: f64 = 2.0;
    const OLD_ZOOM: f32 = 1.25;
    const NEW_ZOOM: f32 = 1.5;
    const PHYSICAL: Size<u32> = Size::new(2000, 1200);

    /// A window open at `zoom`: the viewport and shared size as the `Resized` arm leaves them.
    fn open_at(zoom: f32) -> (Viewport, SharedWindowSize) {
        let total = SYSTEM * f64::from(zoom);
        let viewport = Viewport::with_physical_size(PHYSICAL, total as f32);
        let physical = PhysicalSize::new(PHYSICAL.width, PHYSICAL.height);
        let shared = SharedWindowSize {
            inner: Arc::new(SharedWindowSizeInner {
                size: Mutex::new(WindowSize {
                    logical: physical.to_logical(total),
                    physical,
                    scale_factor: total,
                }),
                user_scale_factor: AtomicCell::new(zoom),
                requested_resize: AtomicCell::new(LogicalSize::default()),
            }),
        };
        (viewport, shared)
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn a_new_zoom_queues_the_old_logical_size() {
        let (mut viewport, shared) = open_at(OLD_ZOOM);
        let (mut queue, mut rx) = WindowQueue::new();
        let mut version = 7;
        let _ = apply_zoom(
            &mut viewport,
            &mut version,
            SYSTEM,
            NEW_ZOOM,
            &shared,
            &mut queue,
        );

        // 2000 × 1200 px ÷ (2 × 1.25) = 800 × 480: the size before the rebuild, which
        // `drain_window_commands` multiplies by the new zoom (800 × 1.5 = 1200 logical px).
        match rx.try_recv() {
            Ok(WindowCommand::ResizeWindow { size }) => {
                assert!(close(f64::from(size.width), 800.0), "{size:?}");
                assert!(close(f64::from(size.height), 480.0), "{size:?}");
            }
            _ => panic!("expected one ResizeWindow"),
        }
        assert!(rx.try_recv().is_err(), "exactly one command is queued");
        assert_eq!(shared.user_scale_factor(), NEW_ZOOM);
    }

    #[test]
    fn a_new_zoom_rebuilds_the_viewport_at_the_same_physical_size() {
        let (mut viewport, shared) = open_at(OLD_ZOOM);
        let (mut queue, _rx) = WindowQueue::new();
        let mut version = 7;
        let logical = apply_zoom(
            &mut viewport,
            &mut version,
            SYSTEM,
            NEW_ZOOM,
            &shared,
            &mut queue,
        );

        assert_eq!(viewport.physical_size(), Size::new(2000, 1200));
        // system × new zoom = 2 × 1.5 = 3; 2000 × 1200 ÷ 3 = 666.667 × 400.
        assert!(close(f64::from(viewport.scale_factor()), 3.0));
        assert!(close(f64::from(viewport.logical_size().width), 666.667));
        assert!(close(f64::from(viewport.logical_size().height), 400.0));
        let logical = logical.expect("a new zoom returns the new logical size");
        assert!(close(f64::from(logical.width), 666.667), "{logical:?}");
        assert!(close(f64::from(logical.height), 400.0), "{logical:?}");
        assert_eq!(version, 8, "surface_version goes up by one");
    }

    #[test]
    fn a_new_zoom_writes_the_shared_window_size() {
        let (mut viewport, shared) = open_at(OLD_ZOOM);
        let (mut queue, _rx) = WindowQueue::new();
        let mut version = 0;
        let _ = apply_zoom(
            &mut viewport,
            &mut version,
            SYSTEM,
            NEW_ZOOM,
            &shared,
            &mut queue,
        );

        let size = shared.get();
        assert_eq!((size.physical.width, size.physical.height), (2000, 1200));
        assert!(close(size.scale_factor, 3.0), "{size:?}");
        assert!(close(size.logical.width, 666.667), "{size:?}");
        assert!(close(size.logical.height, 400.0), "{size:?}");
        // What `PluginApp` derives as the system scale from it: shared scale ÷ zoom = 2.
        assert!(close(size.scale_factor / f64::from(NEW_ZOOM), 2.0));
    }

    #[test]
    fn an_unchanged_zoom_leaves_everything_alone() {
        let (mut viewport, shared) = open_at(OLD_ZOOM);
        let (mut queue, mut rx) = WindowQueue::new();
        let mut version = 7;
        let logical = apply_zoom(
            &mut viewport,
            &mut version,
            SYSTEM,
            OLD_ZOOM,
            &shared,
            &mut queue,
        );

        assert_eq!(logical, None);
        assert!(rx.try_recv().is_err(), "nothing is queued");
        assert_eq!(version, 7);
        assert_eq!(viewport.physical_size(), Size::new(2000, 1200));
        assert!(close(f64::from(viewport.scale_factor()), 2.5));
        let size = shared.get();
        assert!(close(size.scale_factor, 2.5), "{size:?}");
        assert!(close(size.logical.width, 800.0), "{size:?}");
        assert!(close(size.logical.height, 480.0), "{size:?}");
        assert_eq!(shared.user_scale_factor(), OLD_ZOOM);
    }
}
