//! Scheduling for the shared, zero-latency x264 encoder.

use crate::webrtc::media_track::VideoPlan;
use std::time::{Duration, Instant};

/// A commit can be a clock tick, a caret blink or even identical pixels.
/// Sample BGR (ignore the padding byte), with an odd stride to avoid always
/// sampling the same columns. This only controls optional work and IDRs.
/// Every committed picture still goes to the encoder.
pub fn substantial_change(previous: &[u8], current: &[u8]) -> bool {
    if previous.len() != current.len() {
        return true;
    }
    let pixels = current.len() / 4;
    let stride = (pixels / 2048) | 1;
    let threshold = pixels.div_ceil(stride).div_ceil(20);
    previous
        .chunks_exact(4)
        .zip(current.chunks_exact(4))
        .step_by(stride)
        .filter(|(a, b)| a[..3] != b[..3])
        .nth(threshold.saturating_sub(1))
        .is_some()
}

/// Changes closer together than this are one movement. A sharpening pass in a
/// gap of a scroll would take the frame and VBV room of the next real picture.
const MOTION_GAP: Duration = Duration::from_millis(120);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Picture {
    Motion,
    Update,
    Repeat,
}

pub struct Submission {
    pub at: Instant,
    pub picture: Picture,
    pub kbps: u32,
}

#[derive(Default)]
pub struct Schedule {
    motion_frames: u32,
    last_motion: Option<Instant>,
    keyframe_pending: bool,
    refinement: Option<Refinement>,
}

pub struct Encoding {
    pub keyframe: bool,
    pub wide_vbv: bool,
    pub kbps: u32,
}

impl Schedule {
    pub fn render(
        &mut self,
        at: Instant,
        picture: Picture,
        force: bool,
        plan: &VideoPlan,
        interval: u32,
    ) -> Encoding {
        // Even a recent fast echo may have come from a repeat. Spend the
        // wide VBV only on sustained motion, never the first change at rest.
        let moving = picture == Picture::Motion
            && self.last_motion.is_some_and(|last| at - last < MOTION_GAP);
        if picture == Picture::Motion {
            self.last_motion = Some(at);
            self.motion_frames = self.motion_frames.saturating_add(1);
        }
        let periodic = moving
            && plan.fast
            && !plan.small_keyframes
            && !self.keyframe_pending
            && self.motion_frames >= interval;
        let keyframe = force || periodic;
        self.keyframe_pending |= keyframe;
        Encoding {
            keyframe,
            // After a shared IDR even a clock tick can carry tens of KB
            // of corrections. Keep it small enough for a recovering viewer
            // without making a real update wait for the repeat timer.
            kbps: if picture == Picture::Update && !keyframe && plan.small_keyframes {
                plan.still_kbps
            } else {
                plan.kbps
            },
            wide_vbv: moving && plan.fast && !(plan.small_keyframes && self.keyframe_pending),
        }
    }

    /// Only a complete encoded picture can confirm an IDR or tell us how
    /// many bytes a pass cost. A timer refresh cannot restart the burst.
    pub fn output(&mut self, frame: Submission, keyframe: bool, bytes: usize) {
        if keyframe {
            self.keyframe_pending = false;
            self.motion_frames = 0;
        }
        if frame.picture == Picture::Motion || (keyframe && frame.picture != Picture::Repeat) {
            self.refinement = Some(Refinement::new(frame.at));
        }
        if let Some(run) = &mut self.refinement {
            run.charge(frame, bytes);
        }
    }

    pub fn repeat_due(&self, now: Instant) -> bool {
        !self.keyframe_pending && self.refinement.as_ref().is_some_and(|run| run.due(now))
    }
}

struct Refinement {
    started: Instant,
    next: Instant,
    passes: u8,
    tiny: u8,
}

impl Refinement {
    fn new(at: Instant) -> Self {
        Self {
            started: at,
            next: at,
            passes: 0,
            tiny: 0,
        }
    }

    fn charge(&mut self, frame: Submission, bytes: usize) {
        if frame.picture == Picture::Repeat {
            self.passes = self.passes.saturating_add(1);
            // x264 can interleave almost empty P frames with useful ones
            // while the VBV refills. Require a short run of empty deltas.
            self.tiny = if bytes < 768 { self.tiny + 1 } else { 0 };
        }
        // Pace by actual RTP bytes, including intervening clock updates.
        // Leave room for framing/audio and carry at most one tick of credit
        // across a stall. This deadline never applies to a real render.
        let cost = Duration::from_secs_f64(bytes as f64 * 8.0 / (frame.kbps.max(1) as f64 * 900.0));
        self.next = self.next.max(frame.at - Duration::from_millis(16)) + cost;
    }

    fn due(&self, now: Instant) -> bool {
        self.passes < 48
            && self.tiny < 3
            && now >= self.next
            && (MOTION_GAP..Duration::from_secs(4)).contains(&(now - self.started))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> VideoPlan {
        VideoPlan {
            kbps: 8000,
            fast: true,
            small_keyframes: false,
            blocked: false,
            recover: false,
            still_kbps: 8000,
            can_refine: true,
        }
    }

    fn sent(at: Instant, picture: Picture) -> Submission {
        Submission {
            at,
            picture,
            kbps: 8000,
        }
    }

    #[test]
    fn clock_and_padding_are_not_motion() {
        let blank = vec![0u8; 320 * 240 * 4];
        let mut current = blank.clone();
        for pixel in current.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        current[..32 * 240 * 4 / 5].fill(255);
        assert!(!substantial_change(&blank, &current));
        current[..32 * 240 * 4].fill(255);
        assert!(substantial_change(&blank, &current));
    }

    #[test]
    fn periodic_idr_counts_only_changed_pictures_and_waits_for_wide_vbv() {
        let mut schedule = Schedule::default();
        let mut plan = plan();
        let start = Instant::now();
        let at = |i: u64| start + Duration::from_millis(i * 20);
        for i in 0..2 {
            let encoding = schedule.render(at(i), Picture::Motion, false, &plan, 3);
            assert!(!encoding.keyframe);
            assert_eq!(encoding.wide_vbv, i == 1);
        }
        for i in 2..302 {
            let encoding = schedule.render(at(i), Picture::Update, false, &plan, 3);
            assert!(!encoding.keyframe && !encoding.wide_vbv);
        }
        // A stale fast indication must not buy a large first scroll.
        let first = schedule.render(at(302), Picture::Motion, false, &plan, 3);
        assert!(!first.keyframe && !first.wide_vbv);
        plan.fast = false;
        let slow = schedule.render(at(303), Picture::Motion, false, &plan, 3);
        assert!(!slow.keyframe && !slow.wide_vbv);
        plan.fast = true;
        plan.small_keyframes = true;
        let spectator = schedule.render(at(304), Picture::Motion, false, &plan, 3);
        assert!(!spectator.keyframe && spectator.wide_vbv);
        plan.small_keyframes = false;
        let due = schedule.render(at(305), Picture::Motion, false, &plan, 3);
        assert!(due.keyframe && due.wide_vbv);
        assert!(
            !schedule
                .render(at(306), Picture::Motion, false, &plan, 3)
                .keyframe
        );
        schedule.output(sent(at(306), Picture::Motion), true, 60_000);
        for i in 307..=309 {
            let encoding = schedule.render(at(i), Picture::Motion, false, &plan, 3);
            assert_eq!(encoding.keyframe, i == 309);
        }
    }

    #[test]
    fn requested_idr_stays_small_until_output_and_restarts_refinement() {
        let mut schedule = Schedule::default();
        let mut plan = plan();
        plan.small_keyframes = true;
        plan.still_kbps = 1000;
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let forced = schedule.render(start, Picture::Update, true, &plan, 60);
        assert!(forced.keyframe && !forced.wide_vbv);
        for ms in [20, 40] {
            let pending = schedule.render(at(ms), Picture::Motion, false, &plan, 60);
            assert!(!pending.keyframe && !pending.wide_vbv);
        }
        schedule.output(sent(at(40), Picture::Motion), true, 60_000);
        assert!(
            schedule
                .render(at(60), Picture::Motion, false, &plan, 60)
                .wide_vbv
        );
        let clock = schedule.render(at(140), Picture::Update, false, &plan, 60);
        assert_eq!(clock.kbps, 1000);
        let motion = schedule.render(at(160), Picture::Motion, false, &plan, 60);
        assert_eq!(motion.kbps, 8000);
        assert!(!schedule.repeat_due(at(5000)));
        plan.fast = false;
        let forced = schedule.render(at(5000), Picture::Update, true, &plan, 60);
        assert!(forced.keyframe && !forced.wide_vbv);
        schedule.output(sent(at(5000), Picture::Update), true, 60_000);
        assert!(!schedule.repeat_due(at(5110)));
        assert!(schedule.repeat_due(at(5120)));
    }

    #[test]
    fn repeated_pictures_pay_for_real_updates_and_stop_after_small_deltas() {
        let mut schedule = Schedule::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        schedule.output(sent(start, Picture::Motion), false, 1000);
        assert!(!schedule.repeat_due(at(119)));
        assert!(schedule.repeat_due(at(120)));
        let mut repeat = sent(at(120), Picture::Repeat);
        repeat.kbps = 1000;
        schedule.output(repeat, false, 11_250); // 100 ms at 90% of 1 Mbit/s
        schedule.output(sent(at(140), Picture::Update), false, 18_000); // another 20 ms
        assert!(!schedule.repeat_due(at(220)));
        assert!(schedule.repeat_due(at(240)));
        for (i, size) in [160, 200, 5000, 180, 160, 200].into_iter().enumerate() {
            let now = at(240 + i as u64 * 30);
            assert!(schedule.repeat_due(now));
            schedule.output(sent(now, Picture::Repeat), false, size);
        }
        for ms in (400..10_000).step_by(100) {
            schedule.output(sent(at(ms), Picture::Update), false, 4000);
            assert!(!schedule.repeat_due(at(ms + 50)));
        }
    }

    #[test]
    fn refinement_has_both_a_pass_limit_and_an_expiry_even_when_stalled() {
        let mut schedule = Schedule::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        schedule.output(sent(start, Picture::Motion), false, 1000);
        for i in 1..=48 {
            let now = at(80 + i * 40);
            assert!(schedule.repeat_due(now));
            schedule.output(sent(now, Picture::Repeat), false, 5000);
        }
        assert!(!schedule.repeat_due(at(2080)));
        schedule.output(sent(at(2100), Picture::Update), false, 5000);
        assert!(!schedule.repeat_due(at(2200)));
        schedule.output(sent(at(2300), Picture::Motion), false, 5000);
        assert!(schedule.repeat_due(at(2420)));
        assert!(!schedule.repeat_due(at(6300)));
    }
}
