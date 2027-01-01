//! Physical desktop pixels at the protocol boundary, logical pixels within Smithay.
use smithay::utils::{Logical, Point};

/// Keep the absolute position in desktop pixels. In particular, three one-pixel
/// movements at 3x must reach the next logical pixel even under confinement.
pub struct PointerPosition {
    physical: (f64, f64),
    remainder: (f64, f64),
}

impl PointerPosition {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            physical: (width as f64 / 2.0, height as f64 / 2.0),
            remainder: (0.0, 0.0),
        }
    }

    pub fn motion(
        &mut self,
        input: (i32, i32),
        relative: bool,
        desktop: (u32, u32),
        scale: f64,
        old: Point<f64, Logical>,
        view_scale: f64,
    ) -> (Point<f64, Logical>, Point<f64, Logical>) {
        let (x, y) = (f64::from(input.0), f64::from(input.1));
        let (base_x, base_y) = if relative { self.physical } else { (0., 0.) };
        self.physical = (
            (base_x + x).clamp(0., f64::from(desktop.0 - 1)),
            (base_y + y).clamp(0., f64::from(desktop.1 - 1)),
        );
        let next = Point::from((self.physical.0 / scale, self.physical.1 / scale));
        // Relative events keep moving at a locked pointer or an output edge.
        // Wayland transmits 24.8 fixed point. Carry its quantization error
        // across samples independently of the absolute cursor.
        let delta = if relative {
            let axis = |value: f64, carry: &mut f64| {
                let exact = value / (scale * view_scale) + *carry;
                let sent = (exact * 256.).round() / 256.;
                *carry = exact - sent;
                sent
            };
            (
                axis(x, &mut self.remainder.0),
                axis(y, &mut self.remainder.1),
            )
                .into()
        } else {
            self.reset_remainder();
            (next - old).downscale(view_scale)
        };
        (next, delta)
    }

    pub fn reset_remainder(&mut self) {
        self.remainder = (0., 0.);
    }

    pub fn constrained(&mut self, position: Point<f64, Logical>, scale: f64) {
        self.physical = (position.x * scale, position.y * scale);
    }

    pub fn physical(&self) -> (f64, f64) {
        self.physical
    }
}

/// Translate a surface-local caret before rounding its two edges, so adjacent
/// logical rectangles share exactly the same physical boundary.
pub fn desktop_rect(rect: [i32; 4], origin: Point<i32, Logical>, scale: f64) -> [i32; 4] {
    let pixel = |v: i32| (f64::from(v) * scale).round() as i32;
    let x = rect[0].saturating_add(origin.x);
    let y = rect[1].saturating_add(origin.y);
    [
        pixel(x),
        pixel(y),
        pixel(x.saturating_add(rect[2])).saturating_sub(pixel(x)),
        pixel(y.saturating_add(rect[3])).saturating_sub(pixel(y)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_are_clamped_before_fractional_conversion() {
        let mut p = PointerPosition::new(1080, 2000);
        for scale in [1., 1.5, 2., 2.75, 3.] {
            let (pos, _) = p.motion((-1, 5000), false, (1080, 2000), scale, Point::default(), 1.);
            assert_eq!(pos.x, 0.);
            assert_eq!(pos.y, 1999. / scale);
            let (pos, _) = p.motion((1080, -1), false, (1080, 2000), scale, pos, 1.);
            assert_eq!(pos.x, 1079. / scale);
            assert!(pos.x < (1080. / scale).ceil());
            assert_eq!(pos.y, 0.);
            assert_eq!(p.physical(), (1079., 0.));
        }
    }

    #[test]
    fn relative_deltas_keep_fixed_point_remainder_even_when_locked() {
        let mut p = PointerPosition::new(1200, 600);
        let locked = Point::from((399., 0.));
        p.constrained(locked, 3.);
        let mut sum = Point::default();
        for _ in 0..3 {
            let (next, delta) = p.motion((1, -1), true, (1200, 600), 3., locked, 1.);
            assert_eq!(next.y, 0.);
            assert_eq!(next.x, 1198. / 3.);
            sum += delta;
            p.constrained(locked, 3.);
        }
        assert_eq!(sum, (1., -1.).into());
    }

    #[test]
    fn caret_uses_desktop_origin_and_physical_edges() {
        assert_eq!(
            desktop_rect([2, 5, 1, 14], (3, 2).into(), 1.),
            [5, 7, 1, 14]
        );
        assert_eq!(
            desktop_rect([2, 5, 1, 14], (3, 2).into(), 1.5),
            [8, 11, 1, 21]
        );
        assert_eq!(
            desktop_rect([2, 5, 0, 14], (3, 2).into(), 2.75),
            [14, 19, 0, 39]
        );
    }
}
