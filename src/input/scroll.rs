//! High precision scroll input in logical pixels.

use smithay::{
    backend::input::{Axis, AxisSource},
    input::pointer::AxisFrame,
};

pub const MAX_SCROLL_PIXELS: f64 = 32768.0;
// The conventional Wayland wheel notch is 10 units, or 120 Chromium pixels.
const PIXELS_PER_AXIS_UNIT: f64 = 12.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollDelta {
    x: f64,
    y: f64,
}

impl ScrollDelta {
    /// The agent measures distances on the physical desktop image. Viewers
    /// already send CSS pixels and use `from_pixels` directly.
    pub fn from_agent_pixels(x: f64, y: f64, output_scale: f64) -> Option<Self> {
        Self::from_pixels(x / output_scale, y / output_scale)
    }

    pub fn from_pixels(x: f64, y: f64) -> Option<Self> {
        [x, y]
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_SCROLL_PIXELS)
            .then_some(Self { x, y })
    }

    pub fn axis_frame(self, time: u32) -> AxisFrame {
        // WheelEvent cannot reliably distinguish a wheel from a touchpad.
        // Continuous supplies smooth axis values without Finger's stop/inertia
        // requirements, or inventing discrete notches from sample magnitude.
        AxisFrame::new(time)
            .source(AxisSource::Continuous)
            .value(Axis::Horizontal, self.x / PIXELS_PER_AXIS_UNIT)
            .value(Axis::Vertical, self.y / PIXELS_PER_AXIS_UNIT)
    }

    pub fn agent_axis_frame(self, time: u32) -> AxisFrame {
        if self.x == 0.0 || self.y != 0.0 {
            return self.axis_frame(time);
        }
        // Chromium can interpret a continuous horizontal scroll as a history
        // swipe. One wheel notch is 120 pixels, so one pixel is one v120 unit.
        let units = self.x.signum() * self.x.abs().round().max(1.0);
        AxisFrame::new(time)
            .source(AxisSource::Wheel)
            .value(Axis::Horizontal, self.x / PIXELS_PER_AXIS_UNIT)
            .v120(Axis::Horizontal, units as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_scroll_is_continuous_and_uses_the_wheel_calibration() {
        let frame = ScrollDelta::from_pixels(0.25, -120.0)
            .unwrap()
            .axis_frame(42);
        assert_eq!(frame.source, Some(AxisSource::Continuous));
        assert_eq!(frame.axis.0, 0.25 / 12.0);
        assert_eq!(frame.axis.1, -10.0);
        assert_eq!(frame.v120, None);
        assert_eq!(frame.time, 42);
    }

    #[test]
    fn agent_distances_scale_before_axis_and_wheel_conversion() {
        let frame = |x, y, scale| {
            ScrollDelta::from_agent_pixels(x, y, scale)
                .unwrap()
                .agent_axis_frame(42)
        };
        for (x, y) in [(120., 0.), (0., -120.), (-120., 120.)] {
            let normal = frame(x, y, 1.);
            let scaled = frame(x * 2., y * 2., 2.);
            assert_eq!(scaled.source, normal.source);
            assert_eq!(scaled.axis, normal.axis);
            assert_eq!(scaled.v120, normal.v120);
        }
        assert_eq!(frame(240., 0., 2.).v120, Some((120, 0)));
        for sign in [-1, 1] {
            assert_eq!(frame(f64::from(sign), 0., 2.75).v120, Some((sign, 0)));
        }
    }

    #[test]
    fn only_agent_horizontal_scroll_is_a_wheel() {
        for (x, units) in [(-120.0, -120), (120.0, 120), (25.0, 25), (-0.25, -1)] {
            let delta = ScrollDelta::from_pixels(x, 0.0).unwrap();
            let frame = delta.agent_axis_frame(42);
            assert_eq!(frame.source, Some(AxisSource::Wheel));
            assert_eq!(frame.axis, (x / 12.0, 0.0));
            assert_eq!(frame.v120, Some((units, 0)));
            assert_eq!(frame.time, 42);
            assert_eq!(delta.axis_frame(42).source, Some(AxisSource::Continuous));
            assert_eq!(delta.axis_frame(42).v120, None);
        }
        let delta = ScrollDelta::from_pixels(0.0, -100.25).unwrap();
        let vertical = delta.agent_axis_frame(43);
        assert_eq!(vertical.source, Some(AxisSource::Continuous));
        assert_eq!(vertical.axis, (0.0, -100.25 / 12.0));
        assert_eq!(vertical.v120, None);
    }

    #[test]
    fn rejects_non_finite_and_excessive_deltas() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 32768.01] {
            assert!(ScrollDelta::from_pixels(value, 0.0).is_none());
            assert!(ScrollDelta::from_pixels(0.0, -value).is_none());
        }
        assert!(ScrollDelta::from_pixels(-MAX_SCROLL_PIXELS, MAX_SCROLL_PIXELS).is_some());
    }
}
