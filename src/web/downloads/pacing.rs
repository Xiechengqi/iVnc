//! Meter each HTTP sender independently. In particular the loopback worker
//! hop has no knowledge of congestion on either external link.
use std::{
    io,
    net::SocketAddr,
    os::fd::{AsFd, AsRawFd, OwnedFd},
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Clone)]
pub(crate) struct Connection {
    fd: Arc<OwnedFd>,
    loopback: bool,
}

impl Connection {
    pub fn new(socket: &impl AsFd, peer: SocketAddr) -> io::Result<Self> {
        Ok(Self {
            fd: Arc::new(socket.as_fd().try_clone_to_owned()?),
            loopback: peer.ip().to_canonical().is_loopback(),
        })
    }

    pub(super) fn abort(&self) {
        // A receiver can stop reading indefinitely, in which case hyper
        // will not poll the body again to observe a revoked lease.
        unsafe {
            libc::shutdown(self.fd.as_raw_fd(), libc::SHUT_RDWR);
        }
    }

    fn configure(&self, fast: bool) {
        // Bound bytes queued on a loopback relay as well. TCP_USER_TIMEOUT
        // applies only while outstanding data makes no progress.
        for (option, value) in [
            (
                libc::TCP_NOTSENT_LOWAT,
                if fast { 128 * 1024u32 } else { 8192 },
            ),
            (libc::TCP_USER_TIMEOUT, 60_000),
            (libc::TCP_NODELAY, 1),
        ] {
            // SAFETY: the owned socket and the u32 are live through the call.
            unsafe {
                libc::setsockopt(
                    self.fd.as_raw_fd(),
                    libc::IPPROTO_TCP,
                    option,
                    (&value as *const u32).cast(),
                    std::mem::size_of_val(&value) as libc::socklen_t,
                );
            }
        }
    }

    fn info(&self) -> Option<Sample> {
        // Linux uapi tcp_info up to tcpi_min_rtt. libc's definition in
        // this build stops at tcpi_total_retrans.
        let mut raw = [0u32; 38];
        let mut len = std::mem::size_of_val(&raw) as libc::socklen_t;
        // SAFETY: getsockopt is limited to the size of raw.
        let rc = unsafe {
            libc::getsockopt(
                self.fd.as_raw_fd(),
                libc::IPPROTO_TCP,
                libc::TCP_INFO,
                raw.as_mut_ptr().cast(),
                &mut len,
            )
        };
        if rc != 0 || len < 152 {
            return None;
        }
        Some(Sample {
            rtt: raw[17],
            // Before the first data ACK some kernels expose only the
            // handshake RTT. Never classify an unknown link as a fast LAN.
            min: match raw[37] {
                0 | u32::MAX => raw[17],
                rtt => rtt,
            },
            unsent: raw[36],
        })
    }
}

struct Sample {
    rtt: u32,
    min: u32,
    unsent: u32,
}

const INITIAL: usize = 180_000;
const FLOOR: usize = 58_000;
const FAST: usize = 128 * 1024;

struct Rate {
    bytes_per_sec: usize,
    next: Instant,
}

impl Rate {
    fn adjust(&mut self, now: Instant, info: &Sample, using_budget: bool) {
        if now < self.next {
            return;
        }
        self.next = now + Duration::from_micros(info.rtt.clamp(40_000, 300_000) as u64);
        let queue = info.rtt.saturating_sub(info.min);
        let rate = self.bytes_per_sec;
        self.bytes_per_sec = match queue {
            // A slow upstream or a closed receive window cannot tell us
            // whether this hop has room for a higher rate.
            0..=18_000 if !using_budget => rate,
            0..=8_000 => rate * 5 / 4,
            8_001..=18_000 => rate * 108 / 100,
            18_001..=36_000 => rate,
            36_001..=65_000 => rate * 84 / 100,
            _ => rate * 2 / 3,
        }
        .clamp(FLOOR, 512 * 1024 * 1024);
    }
}

pub(super) struct Pacer {
    socket: Connection,
    rate: Rate,
    due: Instant,
    fast: bool,
}

impl Pacer {
    pub fn new(socket: Connection) -> Self {
        let now = Instant::now();
        let fast = socket.loopback || socket.info().is_some_and(|s| (1..3000).contains(&s.min));
        socket.configure(fast);
        Self {
            socket,
            fast,
            rate: Rate {
                bytes_per_sec: INITIAL,
                next: now + Duration::from_millis(100),
            },
            due: now,
        }
    }

    pub async fn allowance(&mut self) -> usize {
        if self.fast {
            return FAST;
        }
        loop {
            if self.due > Instant::now() {
                tokio::time::sleep_until(self.due.into()).await;
            }
            let Some(sample) = self.socket.info() else {
                return FAST;
            };
            if (1..3000).contains(&sample.min) {
                self.fast = true;
                self.socket.configure(true);
                return FAST;
            }
            let now = Instant::now();
            let using_budget = now <= self.due + Duration::from_millis(4) && sample.unsent < 8192;
            self.rate.adjust(now, &sample, using_budget);
            // Do not fill the kernel send buffer when the window closes.
            let chunk = (self.rate.bytes_per_sec / 80).clamp(1440, FAST);
            if sample.unsent as usize <= 2 * chunk {
                return chunk;
            }
            self.due = now + Duration::from_millis(10);
        }
    }

    pub fn sent(&mut self, bytes: usize) {
        if !self.fast {
            // Allow for timer granularity, but don't bank unused credit.
            let now = Instant::now();
            self.due = self.due.max(now - Duration::from_millis(2))
                + Duration::from_secs_f64(bytes as f64 / self.rate.bytes_per_sec as f64);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn responds_once_per_rtt_and_recovers() {
        let now = Instant::now();
        let mut rate = Rate {
            bytes_per_sec: INITIAL,
            next: now,
        };
        let mut sample = Sample {
            min: 60_000,
            rtt: 150_000,
            unsent: 0,
        };
        rate.adjust(now, &sample, true);
        let reduced = rate.bytes_per_sec;
        assert!(reduced < INITIAL);
        rate.adjust(now + Duration::from_millis(100), &sample, true);
        assert_eq!(rate.bytes_per_sec, reduced);
        sample.rtt = 60_000;
        rate.adjust(now + Duration::from_millis(151), &sample, false);
        assert_eq!(rate.bytes_per_sec, reduced);
        rate.adjust(now + Duration::from_millis(215), &sample, true);
        assert!(rate.bytes_per_sec > reduced);
    }
}
