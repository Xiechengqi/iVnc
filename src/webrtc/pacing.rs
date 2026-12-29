//! End-to-end feedback for ICE-TCP, including any intervening relays.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

const PROBE_INTERVAL: Duration = Duration::from_millis(32);
const PROBE_RETRY: Duration = Duration::from_millis(250);
const FEEDBACK_TIMEOUT: Duration = Duration::from_secs(2);
const BASELINE_WINDOW: Duration = Duration::from_secs(8);
const RECEIVE_WINDOW: u64 = 64 * 1024;
const INITIAL_WINDOW: u64 = 48 * 1024;
const IDLE_GAP: Duration = Duration::from_millis(300);
const BURST_BYTES: u64 = 24 * 1024;
const FAST_WINDOW: Duration = Duration::from_millis(400);

/// No video backlog while the peer is still opening SCTP. A media-only
/// offer never enters this state.
pub(super) enum Startup {
    Local,
    WaitingForChannel,
    Opened(Instant),
}

impl Startup {
    pub fn waiting(&self, now: Instant) -> bool {
        match self {
            Self::Local => false,
            Self::WaitingForChannel => true,
            Self::Opened(at) => now - *at < Duration::from_millis(500),
        }
    }
}

fn kbps(bytes: u64, span: Duration) -> u32 {
    (bytes as f64 * 0.008 / span.as_secs_f64()) as u32
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoRate {
    /// User target after configuration and negotiated level limits.
    pub target: u32,
    pub kbps: u32,
}

#[derive(Clone, Copy)]
struct Probe {
    seq: u32,
    sent: Instant,
    bytes: u64,
    video: u64,
    burst: u64,
}

#[derive(Clone, Copy)]
struct Sample {
    probe: Probe,
    received: Instant,
}

impl Sample {
    fn rtt(self) -> Duration {
        self.received - self.probe.sent
    }
}

#[derive(Default)]
pub(super) struct Pacer {
    seq: u32,
    pending: VecDeque<Probe>,
    acked: u64,
    acked_video: u64,
    recovery_end: u64,
    samples: VecDeque<Sample>,
    minima: VecDeque<(Instant, Duration)>,
    burst: Option<Sample>,
    jitter: Duration,
    bandwidth: u32,
    last_fast: Option<Instant>,
    limit: Option<u32>,
    last_change: Option<Instant>,
    timed_out: bool,
}

impl Pacer {
    fn last_probe(&self) -> Option<&Probe> {
        self.pending
            .back()
            .or_else(|| self.samples.back().map(|s| &s.probe))
    }

    pub fn next_probe(&self, now: Instant, after_frame: bool) -> Option<u32> {
        let last = self.last_probe();
        let interval = if after_frame && !self.timed_out {
            // Measure the first IDR and recovery IDRs even after a recent probe.
            if last.is_some_and(|p| p.video == 0 || p.bytes < self.recovery_end) {
                Duration::ZERO
            } else {
                PROBE_INTERVAL
            }
        } else {
            // Probe at channel open for a baseline, then retry lost echoes
            // even if the desktop is still.
            if !after_frame && self.pending.is_empty() && !self.starting() {
                return None;
            }
            PROBE_RETRY
        };
        if last.is_some_and(|p| now - p.sent < interval) {
            return None;
        }
        Some(self.seq)
    }

    pub fn sent(&mut self, now: Instant, bytes: u64, video: u64) {
        let previous = self.last_probe();
        let delta = video - previous.map_or(0, |p| p.video);
        let isolated =
            !self.timed_out && previous.is_none_or(|p| p.video - self.acked_video <= 4096);
        if self.pending.is_empty()
            && self
                .samples
                .back()
                .is_some_and(|s| now - s.probe.sent >= IDLE_GAP)
        {
            // Don't divide by the idle interval, but keep the path estimate.
            self.samples.clear();
        }
        if self.pending.len() == 128 {
            self.pending.pop_front();
        }
        self.pending.push_back(Probe {
            seq: self.seq,
            sent: now,
            bytes,
            video,
            burst: if isolated && delta >= BURST_BYTES {
                delta
            } else {
                0
            },
        });
        self.seq = self.seq.wrapping_add(1);
    }

    pub fn expire(&mut self, now: Instant) {
        // A quiet page gives no assurance that the next burst can go at LAN speed.
        if self.last_fast.is_some_and(|t| now - t >= FAST_WINDOW) {
            self.last_fast = None;
        }
        if self.feedback_gap(now) >= FEEDBACK_TIMEOUT {
            self.timed_out = true;
        }
    }

    fn feedback_gap(&self, now: Instant) -> Duration {
        self.pending.front().map_or(Duration::ZERO, |p| {
            let progress = self
                .samples
                .back()
                .map_or(p.sent, |s| s.received.max(p.sent));
            now - progress
        })
    }

    pub fn audio_stalled(&self, now: Instant) -> bool {
        // A full video window is normal on a slow link. Stop feeding audio to
        // a stalled relay only after a round trip and two retries with no echo.
        self.timed_out || self.feedback_gap(now) >= self.min_rtt() + 2 * PROBE_RETRY
    }

    pub fn recovered(&mut self, bytes: u64) {
        // Allow small dependent frames behind one IDR. A second IDR can't
        // extend that allowance until the first one has been acknowledged.
        if !self.starting() && self.recovery_end <= self.acked {
            self.recovery_end = bytes;
        }
    }

    pub fn starting(&self) -> bool {
        self.acked_video == 0
    }

    pub fn limit(&self) -> Option<u32> {
        self.limit
    }

    pub fn fast(&self) -> bool {
        self.last_fast.is_some() && self.limit.is_none()
    }

    pub fn bandwidth(&self) -> u32 {
        self.bandwidth
    }

    pub fn flight(&self, bytes: u64) -> u64 {
        bytes.saturating_sub(self.acked)
    }

    pub fn last_rtt(&self) -> Option<Duration> {
        self.minima.back().map(|&(_, rtt)| rtt)
    }

    pub fn min_rtt(&self) -> Duration {
        self.minima.front().map_or(Duration::ZERO, |&(_, rtt)| rtt)
    }

    fn tolerance(&self) -> Duration {
        Duration::from_millis(120) + (self.jitter * 6).min(Duration::from_millis(240))
    }

    pub fn blocked(&self, bytes: u64, kbps: u32) -> bool {
        if self.timed_out {
            return true;
        }
        if self.starting() {
            // Include the picture sent before the announcement even if the
            // channel isn't writable yet, or only the empty probe returned.
            return self.flight(bytes) >= (u64::from(kbps) * 120 / 8).clamp(4096, INITIAL_WINDOW);
        }
        if self.pending.is_empty() {
            return false;
        }
        let kbps = self.limit.unwrap_or(kbps).min(kbps);
        let flight = bytes.saturating_sub(self.acked.max(self.recovery_end));
        if self.fast() {
            // Keep LAN bursts independent of app-limited delivery samples.
            return flight > (u64::from(kbps) * 96 / 8).max(4096);
        }
        // A burst after a quiet period may be the first thing sent on a
        // different link. Don't spend the old bandwidth estimate on its tail.
        if self.bandwidth == 0 {
            return flight > (u64::from(kbps) * 120 / 8).clamp(4096, INITIAL_WINDOW);
        }
        if flight > INITIAL_WINDOW
            && self
                .pending
                .iter()
                .any(|p| p.burst > 0 && p.bytes > self.recovery_end)
        {
            return true;
        }
        let bandwidth = self
            .bandwidth
            .clamp(kbps.min(1000), kbps.saturating_add(kbps / 4));
        // A standing queue can outlive the minimum RTT window. Limit the
        // propagation allowance to Chrome's observed ICE-TCP receive window.
        let bytes_for = |d: Duration| d.as_millis() as u64 * u64::from(bandwidth) / 8;
        let budget = bytes_for(self.min_rtt()).min(RECEIVE_WINDOW) + bytes_for(self.tolerance());
        flight > budget.max(4096)
    }

    pub fn picture_delay(&self, now: Instant) -> Option<Duration> {
        // The newest RTT survives an idle reset of the delivery samples.
        let last_rtt = self.last_rtt()?;
        // Subtract the estimated return leg. A still outstanding probe also
        // gives a lower bound during a sudden stall.
        let age = self
            .pending
            .front()
            .map_or(Duration::ZERO, |p| now - p.sent);
        Some(age.max(last_rtt).saturating_sub(self.min_rtt() / 2))
    }

    fn burst_capacity(&mut self, sample: Sample, target: u32) -> Option<u32> {
        // At connect the first IDR can itself be the minimum RTT. Keep it
        // until a small probe reveals the propagation time.
        if self
            .burst
            .is_some_and(|b| sample.received - b.received >= FEEDBACK_TIMEOUT)
        {
            self.burst = None;
        }
        if sample.probe.burst > 0
            && sample.rtt() > Duration::from_millis(250)
            && self.burst.is_none_or(|b| b.rtt() < sample.rtt())
        {
            self.burst = Some(sample);
        }
        let burst = self.burst?;
        let serial = burst.rtt().saturating_sub(self.min_rtt());
        // Allow both transmission at the target rate and a single large
        // change in propagation delay before inferring a bottleneck.
        let normal = Duration::from_millis(burst.probe.burst * 8 / u64::from(target.max(1)));
        if serial <= normal + Duration::from_millis(250) {
            return None;
        }
        self.burst = None;
        Some(kbps(burst.probe.burst, serial))
    }

    pub fn echo(&mut self, seq: u32, now: Instant, rate: VideoRate, minimum: u32) {
        self.expire(now);
        // Only our outstanding records carry times and byte counts. Sequence
        // numbers themselves have no ordering, including across wrap.
        let Some(index) = self.pending.iter().position(|p| p.seq == seq) else {
            return;
        };
        let probe = self.pending[index];
        self.pending.drain(..=index);
        self.timed_out = false;
        self.acked = probe.bytes;
        let video_delta = probe.video - self.acked_video;
        self.acked_video = probe.video;
        let sample = Sample {
            probe,
            received: now,
        };
        let rtt = sample.rtt();
        while self
            .minima
            .front()
            .is_some_and(|&(at, _)| now - at > BASELINE_WINDOW)
        {
            self.minima.pop_front();
        }
        while self
            .minima
            .back()
            .is_some_and(|&(_, previous)| previous >= rtt)
        {
            self.minima.pop_back();
        }
        self.minima.push_back((now, rtt));

        let ceiling = self.limit.unwrap_or(rate.target).min(rate.target);
        let floor = minimum.max(1).min(rate.target);
        let since_change = self.last_change.map_or(Duration::MAX, |t| now - t);
        let can_cut =
            since_change >= rtt.clamp(Duration::from_millis(200), Duration::from_millis(500));
        if let Some(last) = self.samples.back() {
            self.jitter = (self.jitter * 7 + rtt.abs_diff(last.rtt())) / 8;
        }
        self.samples.push_back(sample);
        while self.samples.len() > 4 && now - self.samples[1].received >= Duration::from_millis(800)
        {
            self.samples.pop_front();
        }
        if rtt <= Duration::from_millis(20)
            && (probe.burst > 0 || (self.fast() && video_delta >= 8 * 1024))
        {
            self.last_fast = Some(now);
        } else if self.last_fast.is_some() {
            // A single Wi-Fi delay can hold several echoes in the same TCP read.
            let slow = self
                .samples
                .iter()
                .rev()
                .take_while(|s| s.rtt() >= Duration::from_millis(50));
            if slow
                .skip(2)
                .any(|s| now - s.received >= Duration::from_millis(120))
            {
                self.last_fast = None;
            }
        }
        if let Some(capacity) = self.burst_capacity(sample, ceiling) {
            if can_cut && capacity < ceiling {
                self.bandwidth = capacity;
                self.limit = Some(((u64::from(capacity) * 85 / 100) as u32).max(floor));
                self.last_change = Some(now);
                return;
            }
        }

        let first = self.samples[0];
        let elapsed = now - first.received;
        let sending = probe.sent - first.probe.sent;
        let recent = self
            .samples
            .iter()
            .rev()
            .find(|s| now - s.received >= Duration::from_millis(200))
            .unwrap_or(&first);
        if now - recent.received < PROBE_INTERVAL {
            return;
        }
        let delivery = kbps(probe.bytes - recent.probe.bytes, now - recent.received);
        let queue = rtt.saturating_sub(self.min_rtt());
        if self.last_fast.is_some()
            && queue >= Duration::from_millis(120)
            && delivery < rate.kbps / 2
            && kbps(
                probe.video - recent.probe.video,
                probe.sent - recent.probe.sent,
            ) >= rate.kbps - rate.kbps / 4
        {
            self.last_fast = None;
        }
        // Sparse updates can't disprove a higher delivery rate. Decay the
        // peak only under load, and prefer recent delivery with a deep queue.
        if queue > Duration::from_millis(250) {
            self.bandwidth = delivery;
        } else if delivery >= self.bandwidth || queue >= self.tolerance() / 2 {
            self.bandwidth = (self.bandwidth - self.bandwidth / 16)
                .max(delivery.min(rate.kbps.saturating_mul(2)));
        }
        if self.samples.len() < 4 || elapsed < Duration::from_millis(100) {
            return;
        }
        let delivered = kbps(probe.bytes - first.probe.bytes, elapsed);
        let sent = kbps(probe.bytes - first.probe.bytes, sending);
        let video = kbps(probe.video - first.probe.video, sending);
        if queue >= self.tolerance() / 2
            && delivered < sent - sent / 10
            && delivery < sent
            && can_cut
        {
            // A step in propagation delay can stretch one ACK interval on an
            // otherwise fast path. Require queue growth even without that step.
            let jump = self
                .samples
                .iter()
                .zip(self.samples.iter().skip(1))
                .map(|(a, b)| b.rtt().saturating_sub(a.rtt()))
                .max()
                .unwrap_or_default();
            let sustained = sending >= Duration::from_millis(600)
                && self
                    .samples
                    .iter()
                    .rev()
                    .take_while(|s| probe.sent - s.probe.sent < Duration::from_millis(600))
                    .all(|s| {
                        s.rtt() > self.min_rtt() + self.tolerance() / 2
                            && s.rtt() <= rtt + Duration::from_millis(20)
                    });
            if (queue > Duration::from_millis(250) || sustained)
                && elapsed.saturating_sub(sending + jump) > Duration::from_millis(50)
            {
                let cut = ((u64::from(delivery) * 85 / 100) as u32).max(floor);
                if cut < ceiling {
                    self.limit = Some(cut);
                    self.last_change = Some(now);
                }
            }
        } else if ceiling < rate.target
            && queue < self.tolerance() / 3
            && since_change >= Duration::from_millis(800)
            && sending >= Duration::from_millis(200)
            && u64::from(video.min(delivered)) * 10 >= u64::from(ceiling) * 7
        {
            let raised = ceiling.saturating_add((ceiling / 7).max(1));
            self.limit = (raised < rate.target).then_some(raised);
            self.last_change = Some(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A work-conserving FIFO path. The encoder uses the caps' frame rate even
    // when backpressure skips frames, as x264 does.
    struct Link {
        now: Instant,
        free: Instant,
        echoes: VecDeque<(Instant, u32)>,
        bytes: u64,
        pacer: Pacer,
    }

    impl Link {
        fn new() -> Self {
            let now = Instant::now();
            Self {
                now,
                free: now,
                echoes: VecDeque::new(),
                bytes: 0,
                pacer: Pacer::default(),
            }
        }

        fn rate(&self) -> VideoRate {
            VideoRate {
                target: 8000,
                kbps: self.pacer.limit().unwrap_or(8000),
            }
        }

        fn receive(&mut self, rate: VideoRate) {
            while self.echoes.front().is_some_and(|&(at, _)| at <= self.now) {
                let (at, seq) = self.echoes.pop_front().unwrap();
                self.pacer.echo(seq, at, rate, 1000);
            }
            self.pacer.expire(self.now);
        }

        fn send(&mut self, bandwidth: u32, rtt: u64, size: u64, recovery: bool) {
            if size > 0 {
                self.bytes += size;
                self.free =
                    self.free.max(self.now) + Duration::from_micros(size * 8000 / bandwidth as u64);
                if recovery {
                    self.pacer.recovered(self.bytes);
                }
            }
            if let Some(seq) = self.pacer.next_probe(self.now, size > 0) {
                self.pacer.sent(self.now, self.bytes, self.bytes);
                let arrival = self.free.max(self.now) + Duration::from_millis(rtt);
                let ordered = self
                    .echoes
                    .back()
                    .map_or(arrival, |&(last, _)| arrival.max(last));
                self.echoes.push_back((ordered, seq));
            }
            self.now += Duration::from_micros(16667);
        }

        fn step(&mut self, bandwidth: u32, rtt: u64, frame_size: Option<u64>) {
            self.receive(self.rate());
            let rate = self.rate().kbps;
            let size = if self.pacer.blocked(self.bytes, rate) {
                0
            } else {
                frame_size.unwrap_or(rate as u64 * 1000 / 8 / 60)
            };
            self.send(bandwidth, rtt, size, false);
        }

        fn run(&mut self, seconds: u32, bandwidth: u32, rtt: impl Fn(u32) -> u64) -> u32 {
            let start = self.bytes;
            for frame in 0..seconds * 60 {
                self.step(bandwidth, rtt(frame), None);
            }
            ((self.bytes - start) * 8 / 1000 / seconds as u64) as u32
        }
    }

    #[test]
    fn steady_fast_path() {
        let mut link = Link::new();
        assert!(link.run(10, 20000, |_| 60) >= 7900);
        assert_eq!(link.rate().kbps, 8000);
    }

    #[test]
    fn upload_queue_on_the_echo_path_does_not_cut_video() {
        let mut link = Link::new();
        link.run(2, 10_000, |_| 60);
        // 32 KiB in flight at 1.74 Mbit/s payload. Each 8 KiB chunk
        // replaces one that was acknowledged after a 60 ms round trip.
        let chunk_us = 8 * 1024 * 8000 / 1740;
        let delivered = link.run(60, 10_000, |frame| {
            let phase_us = frame * 16_667 % chunk_us;
            u64::from((4 * chunk_us - phase_us) / 1000)
        });
        assert_eq!(link.rate().kbps, 8000);
        assert!(delivered >= 7600, "{delivered} kbit/s");
    }

    #[test]
    fn steady_lan_frames_renew_but_do_not_establish_fast_mode() {
        let mut link = Link::new();
        // One frame per echo, so no individual delta qualifies as a burst.
        for i in 0..600 {
            let video = if i == 1 { 32_000 } else { 17_000 };
            link.bytes += video;
            let seq = link.pacer.seq;
            link.pacer.sent(link.now, link.bytes, link.bytes);
            link.pacer
                .echo(seq, link.now + Duration::from_millis(5), link.rate(), 1000);
            assert_eq!(link.pacer.fast(), i >= 1, "frame {i}");
            link.now += Duration::from_micros(16667);
        }
        // The next echoes are slow, even though delivery continues.
        for _ in 0..24 {
            link.step(100_000, 40, Some(17_000));
        }
        link.receive(link.rate());
        assert!(!link.pacer.fast());
    }

    #[test]
    fn lan_to_one_mbit_before_the_first_scroll() {
        for delay in [0, 30, 120] {
            let mut link = Link::new();
            link.run(1, 100_000, |_| 3);
            assert!(link.pacer.fast());
            // A clock keeps painting while the traffic shaper changes.
            for i in 0..120 {
                let (capacity, rtt) = if i + delay >= 120 {
                    (1000, 100)
                } else {
                    (100_000, 3)
                };
                link.step(capacity, rtt, Some(if i % 6 == 0 { 1000 } else { 0 }));
            }
            assert!(!link.pacer.fast(), "delay {delay}");
            link.step(1000, 100, Some(64_000));
            let mut peak = Duration::ZERO;
            for _ in 0..180 {
                peak = peak.max(link.free.saturating_duration_since(link.now));
                link.step(1000, 100, None);
            }
            assert!(
                peak < Duration::from_millis(900),
                "delay {delay}, peak {peak:?}"
            );
            assert_eq!(link.rate().kbps, 1000);
        }
    }

    #[test]
    fn slow_delivery_under_load_revokes_lan_before_the_idle_timeout() {
        let mut link = Link::new();
        link.run(1, 100_000, |_| 3);
        assert!(link.pacer.fast());
        for _ in 0..12 {
            link.step(1000, 3, None);
        }
        assert!(!link.pacer.fast());
    }

    #[test]
    fn recent_rtt_disproves_lan_but_occasional_wifi_spikes_do_not() {
        let mut link = Link::new();
        link.run(1, 100_000, |_| 3);
        for i in 0..600 {
            let rtt = match i % 60 {
                0 => 100,
                30 => 30,
                _ => 3,
            };
            link.step(100_000, rtt, None);
            assert!(link.pacer.fast(), "frame {i}");
        }
        for _ in 0..21 {
            link.step(100_000, 100, None);
        }
        assert!(!link.pacer.fast());
        assert!(link.pacer.min_rtt() < Duration::from_millis(10));
        for _ in 0..12 {
            link.step(100_000, 3, None);
        }
        assert!(link.pacer.fast());
    }

    #[test]
    fn isolated_idr_can_precede_the_first_small_rtt_sample() {
        for first in [true, false] {
            let mut link = Link::new();
            let rate = link.rate();
            let t = link.now;
            let ms = Duration::from_millis;
            if !first {
                assert_eq!(link.pacer.next_probe(t, false), Some(0));
                link.pacer.sent(t, 200, 0);
                link.pacer.echo(0, t + ms(60), rate, 1000);
            }
            let seq = link.pacer.next_probe(t + ms(100), true).unwrap();
            link.pacer.sent(t + ms(100), 140_200, 140_000);
            link.pacer.echo(seq, t + ms(860), rate, 1000);
            if first {
                assert_eq!(link.pacer.limit(), None);
                link.pacer.sent(t + ms(900), 140_400, 140_100);
                link.pacer.echo(seq + 1, t + ms(960), rate, 1000);
            }
            assert_eq!(link.pacer.bandwidth(), 1600);
            assert_eq!(link.pacer.limit(), Some(1360));

            // A clock ticking ten times per second is not a capacity sample.
            for i in 10..50 {
                let now = t + ms(i * 100);
                let seq = link.pacer.next_probe(now, true).unwrap();
                link.pacer.sent(now, 140_400 + i * 500, 140_100 + i * 500);
                link.pacer.echo(seq, now + ms(60), link.rate(), 1000);
            }
            link.pacer.sent(t + ms(9000), 170_000, 169_000);
            assert_eq!(link.pacer.bandwidth(), 1600);
            assert_eq!(link.pacer.limit(), Some(1360));
            assert!(link.pacer.blocked(250_000, 8000));
        }
    }

    #[test]
    fn a_single_rtt_swing_during_the_first_burst_does_not_cut_the_rate() {
        let mut link = Link::new();
        link.step(20000, 60, Some(0));
        link.step(20000, 300, Some(60_000));
        assert_eq!(link.echoes.len(), 2);
        link.run(3, 20000, |_| 60);
        assert!(link.pacer.last_change.is_none());
    }

    #[test]
    fn lan_burst_relaxes_vbv_but_keeps_a_short_flight_budget() {
        let mut link = Link::new();
        assert!(!link.pacer.fast());
        link.pacer.sent(link.now, 40_000, 40_000);
        link.pacer
            .echo(0, link.now + Duration::from_millis(10), link.rate(), 1000);
        assert!(link.pacer.fast());
        link.pacer
            .sent(link.now + Duration::from_secs(1), 90_000, 90_000);
        assert!(!link.pacer.blocked(90_000, 8000));
        assert!(link.pacer.blocked(150_000, 8000));
    }

    #[test]
    fn a_large_first_scroll_after_clock_updates_does_not_build_a_backlog() {
        for (bandwidth, rtt) in [(1000, 100), (2000, 60), (2621, 200), (5000, 60)] {
            let mut link = Link::new();
            for frame in 0..240 {
                link.step(bandwidth, rtt, Some(if frame % 6 == 0 { 1000 } else { 0 }));
            }
            link.step(bandwidth, rtt, Some(60_000));
            let mut queue = Vec::new();
            for _ in 0..180 {
                queue.push(link.free.saturating_duration_since(link.now).as_millis());
                link.step(bandwidth, rtt, None);
            }
            queue.sort_unstable();
            let p95 = queue[queue.len() * 95 / 100];
            assert!(
                p95 < if bandwidth == 1000 { 800 } else { 400 },
                "{bandwidth} kbps, p95 {p95} ms"
            );
            let used = link.run(10, bandwidth, |_| rtt);
            assert!(used >= bandwidth * 6 / 10, "{bandwidth}: {used}");
        }
    }

    #[test]
    fn cold_start_with_a_large_keyframe_keeps_making_progress() {
        for bandwidth in [1000, 2000, 5000] {
            let mut link = Link::new();
            link.step(bandwidth, 100, Some(64 * 1024));
            link.run(3, bandwidth, |_| 100);
            assert!(!link.pacer.timed_out);
            let used = link.run(10, bandwidth, |_| 100);
            assert!(used >= bandwidth * 6 / 10, "{bandwidth}: {used}");
            assert!(link.free.saturating_duration_since(link.now) < Duration::from_millis(700));
        }
    }

    #[test]
    fn distant_viewer_limited_by_ice_tcp_receive_window() {
        let bandwidth = (RECEIVE_WINDOW * 8 / 200) as u32;
        for after_idle in [false, true] {
            let mut link = Link::new();
            if after_idle {
                link.run(2, 20000, |_| 60);
                link.now += Duration::from_secs(10);
            }
            let used = link.run(15, bandwidth, |_| 200);
            assert!(used >= bandwidth * 6 / 10, "{used}");
            assert!(link.rate().kbps < 4000, "{:?}", link.rate());
            assert!(link.free.saturating_duration_since(link.now) < Duration::from_millis(400));
        }
    }

    #[test]
    fn bandwidth_drop_and_recovery() {
        for bandwidth in [1000, 2000, 5000] {
            let mut link = Link::new();
            link.run(3, 20000, |_| 60);
            link.run(3, bandwidth, |_| 60);
            assert!(link.free.saturating_duration_since(link.now) < Duration::from_millis(400));
            assert!(
                (1000..=bandwidth * 12 / 10).contains(&link.rate().kbps),
                "{bandwidth}: {:?}",
                link.rate()
            );
            let used = link.run(10, bandwidth, |_| 60);
            assert!(used >= bandwidth * 6 / 10, "{bandwidth}: {used}");
            link.run(15, 20000, |_| 60);
            assert!(link.rate().kbps >= 6000, "{bandwidth}: {:?}", link.rate());
        }
    }

    #[test]
    fn fluctuating_rtt_is_not_a_bandwidth_drop() {
        let rtts: [fn(u32) -> u64; 5] = [
            |i| if i % 60 < 30 { 60 } else { 300 },
            |i| 60 + u64::from((i * 173) % 241),
            |i| 60 + ((i as f64 / 12.).sin() * 120. + 120.) as u64,
            |i| 60 + u64::from(i % 15 * 16),
            |i| 60 + u64::from((i / 6) % 3 * 120),
        ];
        for (index, rtt) in rtts.into_iter().enumerate() {
            let mut link = Link::new();
            let used = link.run(20, 20000, rtt);
            assert!(link.pacer.last_change.is_none(), "{index}");
            assert!(used >= 5600, "{index} {used}");
        }
    }

    #[test]
    fn idle_does_not_raise_or_poison_the_rate() {
        let mut link = Link::new();
        link.pacer.limit = Some(2000);
        for i in 0..40 {
            link.bytes += 1000;
            let seq = link.pacer.next_probe(link.now, true).unwrap();
            link.pacer.sent(link.now, link.bytes, link.bytes);
            if i > 0 {
                assert_eq!(
                    link.pacer.picture_delay(link.now),
                    Some(Duration::from_millis(30))
                );
            }
            link.pacer
                .echo(seq, link.now + Duration::from_millis(60), link.rate(), 1000);
            link.now += Duration::from_secs(1);
        }
        assert_eq!(link.rate().kbps, 2000);
        assert!(link.run(2, 5000, |_| 60) >= 1900);
        assert!(link.rate().kbps > 2000);
    }

    #[test]
    fn recovery_cannot_exempt_a_second_unacknowledged_keyframe() {
        let mut link = Link::new();
        link.step(1000, 100, Some(1000));
        link.now += Duration::from_millis(150);
        link.receive(link.rate());
        link.send(1000, 100, 64_000, true);
        assert!(!link.pacer.blocked(link.bytes, 1000));
        link.send(1000, 100, 64_000, true);
        assert_eq!(link.pacer.flight(link.bytes), 128_000);
        assert!(link.pacer.blocked(link.bytes, 1000));
    }

    #[test]
    fn spectator_recovers_once_on_a_still_page_and_keeps_up_with_scroll_keyframes() {
        use crate::webrtc::media_track::{
            video_plan, Feedback, VideoFrame, VideoSender, RECOVERY_INTERVAL,
        };
        use tokio::sync::mpsc;

        for (scrolling, idr_bytes) in [(false, 200_000), (false, 64_000), (true, 64_000)] {
            let mut link = Link::new();
            link.pacer.limit = Some(1000);
            link.step(1000, 100, Some(1000));
            for _ in 0..12 {
                link.step(1000, 100, Some(0));
            }
            let (tx, mut rx) = mpsc::channel(2);
            let mut spectator = VideoSender::new(tx);
            let (tx, _driver_rx) = mpsc::channel(2);
            let mut driver = VideoSender::new(tx);
            driver.feedback.fast = true;
            let frame: VideoFrame = vec![vec![1]].into();
            spectator.feedback.blocked = true;
            spectator.send(&frame, false, true);

            let rate = VideoRate {
                target: 8000,
                kbps: 8000,
            };
            let mut next_recovery = link.now;
            let mut keyframes = 0;
            let mut arrivals = VecDeque::new();
            let mut displayed = link.now;
            let mut ages = Vec::new();
            for i in 0..600 {
                link.receive(rate);
                spectator.feedback = Feedback {
                    blocked: link.pacer.blocked(link.bytes, rate.kbps),
                    queued: false,
                    limit: link.pacer.limit(),
                    fast: link.pacer.fast(),
                };
                let viewers = [(&spectator, false, 1000), (&driver, false, 10_000)];
                let plan = video_plan(viewers.into_iter(), 8000, 10_000);
                assert!(!plan.blocked);
                assert_eq!(plan.kbps, 8000);
                let now = link.now;
                let keyframe = plan.recover && now >= next_recovery;
                assert!(plan.fast);
                if keyframe {
                    assert!(plan.small_keyframes);
                    keyframes += 1;
                    next_recovery = now + RECOVERY_INTERVAL;
                }
                if keyframe || scrolling || i % 6 == 0 {
                    spectator.send(&frame, keyframe, true);
                    if !scrolling {
                        assert_eq!(rx.len(), 1, "lost clock update at frame {i}");
                    }
                }
                if let Ok(queued) = rx.try_recv() {
                    let size = if keyframe {
                        idr_bytes
                    } else if scrolling {
                        16_667
                    } else {
                        1000
                    };
                    link.send(1000, 100, size, queued.recovery);
                    arrivals.push_back((link.free + Duration::from_millis(50), now));
                } else {
                    link.send(1000, 100, 0, false);
                }
                while arrivals.front().is_some_and(|&(at, _)| at <= now) {
                    displayed = arrivals.pop_front().unwrap().1;
                }
                ages.push((now - displayed).as_millis());
            }
            ages.sort_unstable();
            assert!(ages[570] < 2000, "p95 {} ms", ages[570]);
            if scrolling {
                assert!((8..=10).contains(&keyframes), "{keyframes} IDRs");
            } else {
                assert_eq!(keyframes, 1);
            }
        }
    }

    #[test]
    fn audio_survives_a_full_video_window_but_stops_during_an_echo_stall() {
        let mut link = Link::new();
        let at = |ms| link.now + Duration::from_millis(ms);
        link.pacer.sent(at(0), 1000, 900);
        link.pacer.echo(0, at(100), link.rate(), 1000);
        assert!(!link.pacer.audio_stalled(at(5000))); // quiet, no outstanding probe
        link.pacer.sent(at(5000), 65_000, 64_000);
        assert!(link.pacer.blocked(65_000, 1000));
        assert!(!link.pacer.audio_stalled(at(5599)));
        assert!(link.pacer.audio_stalled(at(5600)));
        link.pacer.sent(at(5700), 65_100, 64_000);
        assert!(link.pacer.audio_stalled(at(5700))); // retry is not progress
        link.pacer.echo(1, at(5800), link.rate(), 1000);
        assert!(!link.pacer.audio_stalled(at(5800)));
        link.pacer.expire(at(10_800));
        assert!(link.pacer.audio_stalled(at(10_800)));
        link.pacer.echo(2, at(10_800), link.rate(), 1000);
        assert!(!link.pacer.audio_stalled(at(10_800)));
    }

    #[test]
    fn a_late_echo_keeps_the_limit_delay_and_gate_until_a_cumulative_reply() {
        let mut link = Link::new();
        link.run(1, 100_000, |_| 3);
        link.receive(link.rate());
        link.pacer.limit = Some(1000);
        link.pacer.bandwidth = 1000;
        let now = link.now;
        let bytes = link.bytes + 60_000;
        let seq = link.pacer.seq;
        link.pacer.sent(now, bytes, bytes);
        let later = now + Duration::from_millis(2500);
        link.pacer.expire(later);
        assert!(link.pacer.blocked(bytes, 8000));
        assert_eq!(link.pacer.limit(), Some(1000));
        assert_eq!(link.pacer.bandwidth(), 1000);
        assert!(link.pacer.picture_delay(later).unwrap() > Duration::from_millis(2400));
        link.pacer.echo(seq, later, link.rate(), 1000);
        assert_eq!(link.pacer.last_rtt(), Some(Duration::from_millis(2500)));
        assert_eq!(link.pacer.flight(bytes), 0);
        assert_eq!(link.pacer.limit(), Some(1000));

        // Lose the next final echo. A retry on a motionless desktop covers it.
        link.pacer.sent(later, bytes * 2, bytes * 2);
        let retry_at = later + FEEDBACK_TIMEOUT;
        link.pacer.expire(retry_at);
        assert!(link.pacer.blocked(bytes * 2, 8000));
        let retry = link.pacer.next_probe(retry_at, false).unwrap();
        link.pacer.sent(retry_at, bytes * 2 + 100, bytes * 2);
        link.pacer.echo(
            retry,
            retry_at + Duration::from_millis(100),
            link.rate(),
            1000,
        );
        assert!(!link.pacer.blocked(bytes * 2 + 100, 8000));
    }

    #[test]
    fn five_seconds_without_a_first_echo_never_reopens_the_gate() {
        for frame in [17_000, 64_000] {
            let mut link = Link::new();
            let start = link.now;
            // Include video sent before _probe,1 and before the first probe write.
            link.bytes = frame;
            link.pacer.recovered(frame);
            assert_eq!(link.pacer.blocked(frame, 8000), frame >= INITIAL_WINDOW);
            let mut blocked = false;
            for _ in 0..300 {
                link.receive(link.rate());
                let stop = link.pacer.blocked(link.bytes, 8000);
                assert!(!blocked || stop);
                blocked = stop;
                link.send(100_000, 5000, if stop { 0 } else { frame }, false);
                assert!(link.bytes <= INITIAL_WINDOW + frame);
                assert_eq!(link.pacer.flight(link.bytes), link.bytes);
            }
            assert!(blocked && link.pacer.timed_out);
            assert!(link.pacer.pending.len() > 10);
            link.pacer
                .echo(0, start + Duration::from_secs(5), link.rate(), 1000);
            assert_eq!(link.pacer.last_rtt(), Some(Duration::from_secs(5)));
            assert!(!link.pacer.blocked(link.bytes, 8000));
        }
    }

    #[test]
    fn echo_must_match_an_outstanding_probe_even_at_wrap() {
        let mut pacer = Pacer {
            seq: u32::MAX,
            ..Pacer::default()
        };
        let now = Instant::now();
        pacer.sent(now, 123, 100);
        pacer.sent(now + PROBE_INTERVAL, 456, 400);
        let later = now + Duration::from_millis(100);
        let rate = VideoRate {
            target: 8000,
            kbps: 8000,
        };
        pacer.echo(1, later, rate, 1000);
        assert_eq!(pacer.acked, 0);
        pacer.echo(0, later, rate, 1000);
        pacer.echo(u32::MAX, later, rate, 1000);
        pacer.echo(0, later, rate, 1000);
        assert_eq!(pacer.acked, 456);
        assert_eq!(pacer.samples.len(), 1);
    }
}
