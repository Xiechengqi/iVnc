//! A fitted window keeps its normal coordinates in Space. Only the boundary
//! between the scene and the output changes, including for its popup tree.
use super::Compositor;
use smithay::{
    desktop::{Window, WindowSurfaceType},
    reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State,
    utils::{Logical, Point, Rectangle},
};

type Position = Point<f64, Logical>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowView {
    location: Position,
    pub drawn: Rectangle<f64, Logical>,
    pub scale: f64,
}

impl WindowView {
    fn fit(
        window: Rectangle<i32, Logical>,
        output: Rectangle<f64, Logical>,
        output_scale: f64,
        top_aligned: bool,
    ) -> Option<Self> {
        // Space configures the outward-rounded logical size. Don't scale a
        // client that has filled it exactly, even at a fractional output scale.
        let available = output.size.to_i32_ceil::<i32>();
        let size = window.size;
        if size.is_empty() || (size.w <= available.w && size.h <= available.h) {
            return None;
        }
        let size = size.to_f64();
        let scale = (output.size.w / size.w).min(output.size.h / size.h);
        let drawn = size.upscale(scale);
        let center = |space: f64| (space * output_scale / 2.).round() / output_scale;
        let x = center(output.size.w - drawn.w);
        let y = if top_aligned {
            0.
        } else {
            center(output.size.h - drawn.h)
        };
        Some(Self {
            location: window.loc.to_f64(),
            drawn: Rectangle::new(output.loc + Point::from((x, y)), drawn),
            scale,
        })
    }

    fn scene(self, output: Position) -> Position {
        self.location + (output - self.drawn.loc).downscale(self.scale)
    }

    pub fn output(self, scene: Position) -> Position {
        self.drawn.loc + (scene - self.location).upscale(self.scale)
    }

    fn popup_target(self, output: Rectangle<f64, Logical>) -> Rectangle<i32, Logical> {
        Rectangle::new(self.scene(output.loc), output.size.downscale(self.scale)).to_i32_down()
    }

    pub fn caret(self, rect: [i32; 4], origin: Point<i32, Logical>, scale: f64) -> [i32; 4] {
        let corner = |x, y| {
            self.output(origin.to_f64() + Point::from((x, y)))
                .to_physical(scale)
                .to_i32_round::<i32>()
        };
        let [x, y, w, h] = rect.map(f64::from);
        let start = corner(x, y);
        let end = corner(x + w, y + h);
        [
            start.x,
            start.y,
            end.x.saturating_sub(start.x),
            end.y.saturating_sub(start.y),
        ]
    }
}

impl Compositor {
    fn visible_output(&self) -> Option<Rectangle<f64, Logical>> {
        let output = self.space.outputs().next()?;
        let location = self.space.output_geometry(output)?.loc;
        let size = output
            .current_mode()?
            .size
            .to_f64()
            .to_logical(self.output_scale());
        Some(Rectangle::new(location.to_f64(), size))
    }

    pub fn window_view(&self, window: &Window) -> Option<WindowView> {
        if !self.device_fit {
            return None;
        }
        let geometry = self.space.element_geometry(window)?;
        let top_aligned = window.toplevel()?.with_committed_state(|state| {
            state.is_some_and(|s| {
                s.states.contains(State::Maximized) || s.states.contains(State::Fullscreen)
            })
        });
        WindowView::fit(
            geometry,
            self.visible_output()?,
            self.output_scale(),
            top_aligned,
        )
    }

    pub(super) fn dialog_location(&self, window: &Window) -> Option<Point<i32, Logical>> {
        let size = window.geometry().size;
        if size.is_empty() {
            return None;
        }
        let area = window
            .toplevel()?
            .parent()
            .and_then(|s| self.window_for_surface(&s))
            .and_then(|parent| {
                self.window_view(&parent)
                    .map(|view| view.drawn.to_i32_round())
                    .or_else(|| self.space.element_geometry(&parent))
            })
            .or_else(|| self.space.output_geometry(self.space.outputs().next()?))?;
        let center = |space: i32| {
            if self.device_fit {
                space / 2
            } else {
                space.max(0) / 2
            }
        };
        let location =
            area.loc + Point::from((center(area.size.w - size.w), center(area.size.h - size.h)));
        Some(if self.device_fit {
            self.reachable_window_location(window, location)
        } else {
            location
        })
    }

    pub(super) fn popup_target(&self, window: &Window) -> Option<Rectangle<i32, Logical>> {
        let view = self.window_view(window)?;
        Some(view.popup_target(self.visible_output()?))
    }

    pub fn pointer_output(&self, scene: Position) -> Position {
        self.pointer_view
            .as_ref()
            .map_or(scene, |(_, view)| view.output(scene))
    }

    // Click grabs keep the starting surface, popup grabs supply their root.
    // A grab on an unscaled window also keeps its identity transform.
    fn view_under(&self, output: Position) -> Option<(Window, WindowView)> {
        self.view_under_impl(output, true)
    }

    /// Hit-test a view as if no pointer grab were active. Ending a popup grab
    /// removes its root-window bias, while the physical pointer position must
    /// remain unchanged.
    pub(super) fn ungrabbed_view_under(&self, output: Position) -> Option<(Window, WindowView)> {
        self.view_under_impl(output, false)
    }

    fn view_under_impl(&self, output: Position, use_grab: bool) -> Option<(Window, WindowView)> {
        if !self.device_fit {
            return None;
        }
        if use_grab {
            if let Some(grab) = self.seat.get_pointer()?.grab_start_data() {
                let root = self.toplevel_surface(&grab.focus?.0);
                let window = self.window_for_surface(&root)?;
                let view = self.window_view(&window)?;
                return Some((window, view));
            }
        }
        let (window, view) = self.window_at_output(output)?;
        Some((window.clone(), view?))
    }

    pub(super) fn window_at_output(
        &self,
        output: Position,
    ) -> Option<(&Window, Option<WindowView>)> {
        self.space.elements().rev().find_map(|window| {
            let view = self.window_view(window);
            let scene = view.map_or(output, |v| v.scene(output));
            self.hit(window, scene, view.is_some())
                .map(|_| (window, view))
        })
    }

    // Decorations can extend beyond the window geometry. Only popups can
    // receive input outside the fitted rectangle.
    fn hit(&self, window: &Window, scene: Position, scaled: bool) -> Option<Point<i32, Logical>> {
        let geometry = window.geometry();
        let origin = self.space.element_location(window)? - geometry.loc;
        let local = scene - origin.to_f64();
        let types = if scaled && !geometry.to_f64().contains(local) {
            WindowSurfaceType::POPUP | WindowSurfaceType::SUBSURFACE
        } else {
            WindowSurfaceType::ALL
        };
        window.surface_under(local, types).map(|_| origin)
    }

    pub fn window_under(&self, scene: Position) -> Option<(&Window, Point<i32, Logical>)> {
        if !self.device_fit {
            return self.space.element_under(scene);
        }
        if let Some((window, _)) = &self.pointer_view {
            return self.hit(window, scene, true).map(|origin| (window, origin));
        }
        self.space
            .elements()
            .rev()
            .filter(|window| self.window_view(window).is_none())
            .find_map(|window| {
                self.hit(window, scene, false)
                    .map(|origin| (window, origin))
            })
    }

    pub fn pointer_scale(&self) -> f64 {
        self.pointer_view
            .as_ref()
            .map_or(1., |(_, view)| view.scale)
    }

    pub fn pointer_scene(&mut self, output: Position) -> (Position, bool) {
        let view = self.view_under(output);
        let scene = view.as_ref().map_or(output, |(_, v)| v.scene(output));
        if let Some(locked) = self.constrained_pointer_position(scene, self.pointer_view == view) {
            return (locked, locked != scene || self.pointer_view != view);
        }
        self.pointer_view = view;
        (scene, false)
    }

    /// Rebase a stationary pointer at an output position. The position is
    /// passed explicitly because ending a grab can change which view describes
    /// the pointer's current logical location.
    pub(super) fn rebase_pointer_at_output(&mut self, output: Position) {
        self.rebase_pointer_at_output_impl(output, false);
    }

    fn rebase_pointer_at_output_impl(&mut self, output: Position, force: bool) {
        let pointer = self.seat.get_pointer().unwrap();
        let view = self.view_under(output);
        if self.pointer_view == view && !force {
            return;
        }
        self.release_pointer_constraint();
        let location = view.as_ref().map_or(output, |(_, v)| v.scene(output));
        self.pointer_view = view;
        pointer.motion(
            self,
            self.surface_under(location),
            &smithay::input::pointer::MotionEvent {
                location,
                serial: smithay::utils::SERIAL_COUNTER.next_serial(),
                time: self.start_time.elapsed().as_millis() as u32,
            },
        );
        pointer.frame(self);
    }

    /// Rebase a stationary pointer when its window changes size or a grab
    /// ends. A change in output scale also needs the original physical pixel.
    pub fn refresh_pointer(&mut self, physical: Option<(f64, f64)>) {
        let pointer = self.seat.get_pointer().unwrap();
        if self.pointer_view.is_none() && (!self.device_fit || pointer.current_focus().is_none()) {
            return;
        }
        let output = match physical {
            Some(pixel) => Position::from(pixel).downscale(self.output_scale()),
            None => self.pointer_output(pointer.current_location()),
        };
        self.rebase_pointer_at_output_impl(output, physical.is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_pixels_round_trip_even_beyond_the_grabbed_window() {
        for output_scale in [1., 1.5, 2.625, 3.] {
            for scale in [1., 0.66, 0.31] {
                let view = WindowView {
                    location: (27., -9.).into(),
                    drawn: Rectangle::new((0., 120.5).into(), (640., 300.).into()),
                    scale,
                };
                for (x, y) in [(0., 0.), (1., 1.), (103., 407.), (639., 1100.)] {
                    let point = Position::from((x, y)).downscale(output_scale);
                    let back = view.output(view.scene(point)).upscale(output_scale);
                    assert!((back.x - x).abs() < 1e-9 && (back.y - y).abs() < 1e-9);
                }
            }
        }
    }

    #[test]
    fn exact_fit_and_fractional_last_pixel_need_no_view() {
        for width in [400., 399.01] {
            let output = Rectangle::from_size((width, 799.9).into());
            let window = |w| Rectangle::from_size((w, 800).into());
            assert!(WindowView::fit(window(400), output, 2.625, false).is_none());
            let view = WindowView::fit(window(401), output, 2.625, false).unwrap();
            assert_eq!(view.scale, width / 401.);
            assert!((view.drawn.size.w - width).abs() < 1e-9);
        }
    }

    #[test]
    fn centered_edges_and_grabs_use_the_same_transform() {
        let output = Rectangle::from_size((400., 800.).into());
        let window = Rectangle::new((0, 100).into(), (800, 600).into());
        let view = WindowView::fit(window, output, 1.5, false).unwrap();
        assert_eq!(view.drawn.loc, (0., 250.).into());
        assert_eq!(view.scene(view.drawn.loc), window.loc.to_f64());
        assert!(view.drawn.contains((399.99, 549.99)));
        assert!(!view.drawn.contains((400., 550.)));
        let below = Position::from((150., 590.));
        assert!(window.to_f64().contains(below));
        assert!(!view.drawn.contains(below));
        // During a grab we still convert the point outside the drawn area.
        assert_eq!(view.scene(below), (300., 780.).into());
        let top = WindowView::fit(window, output, 1.5, true).unwrap();
        assert_eq!(top.drawn.loc, (0., 0.).into());
        assert_eq!(
            view.popup_target(output),
            Rectangle::new((0, -400).into(), (800, 1600).into())
        );
        assert_eq!(view.caret([3, 4, 1, 20], window.loc, 1.5), [2, 378, 1, 15]);
    }
}
