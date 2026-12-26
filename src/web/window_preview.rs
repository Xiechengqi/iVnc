//! Live thumbnails of single desktop windows for toolbar hover previews.
//!
//! HTTP handlers enqueue requests; the compositor loop renders the window
//! off-screen and replies with raw XRGB pixels, which are JPEG-encoded off the
//! compositor thread.

use std::collections::VecDeque;
use std::sync::Mutex;
use tokio::sync::oneshot;

pub const MAX_WIDTH: u32 = 640;
pub const MAX_HEIGHT: u32 = 400;
const MIN_SIDE: u32 = 32;
const QUEUE_CAPACITY: usize = 4;

pub struct WindowPreviewRequest {
    pub key: uuid::Uuid,
    pub width: u32,
    pub height: u32,
    /// Content sequence the client already shows.
    pub since: Option<u64>,
    pub reply: oneshot::Sender<WindowPreviewReply>,
}

#[derive(Debug)]
pub enum WindowPreviewReply {
    Frame {
        width: u32,
        height: u32,
        /// Little-endian XRGB8888, tightly packed.
        pixels: Vec<u8>,
        seq: u64,
        minimized: bool,
    },
    Unchanged {
        seq: u64,
        minimized: bool,
    },
    NotFound,
    Failed,
    /// A newer request for the same window replaced this one.
    Superseded,
}

#[derive(Default)]
pub struct WindowPreviewQueue {
    pending: Mutex<VecDeque<WindowPreviewRequest>>,
}

impl WindowPreviewQueue {
    /// Returns the request back when the queue is full.
    pub fn push(&self, request: WindowPreviewRequest) -> Result<(), WindowPreviewRequest> {
        let mut pending = self.pending.lock().unwrap();
        if let Some(index) = pending.iter().position(|r| r.key == request.key) {
            let old = std::mem::replace(&mut pending[index], request);
            let _ = old.reply.send(WindowPreviewReply::Superseded);
            return Ok(());
        }
        pending.retain(|r| !r.reply.is_closed());
        if pending.len() >= QUEUE_CAPACITY {
            return Err(request);
        }
        pending.push_back(request);
        Ok(())
    }

    pub fn take(&self) -> Option<WindowPreviewRequest> {
        let mut pending = self.pending.lock().unwrap();
        while let Some(request) = pending.pop_front() {
            if !request.reply.is_closed() {
                return Some(request);
            }
        }
        None
    }
}

/// Clamps a requested bounding box; missing or invalid values use the maximum.
pub fn bounds(width: Option<u32>, height: Option<u32>) -> (u32, u32) {
    let clamp = |value: Option<u32>, max: u32| value.unwrap_or(max).clamp(MIN_SIDE, max);
    (clamp(width, MAX_WIDTH), clamp(height, MAX_HEIGHT))
}

/// Size of a window scaled to fit `(max_w, max_h)` without upscaling.
pub fn fit(width: i32, height: i32, max_w: u32, max_h: u32) -> Option<(u32, u32, f64)> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let scale = (max_w as f64 / width as f64)
        .min(max_h as f64 / height as f64)
        .min(1.0);
    let w = ((width as f64 * scale).round() as u32).max(1);
    let h = ((height as f64 * scale).round() as u32).max(1);
    Some((w, h, scale))
}

pub fn encode_jpeg(width: u32, height: u32, xrgb: &[u8]) -> Result<Vec<u8>, String> {
    encode_jpeg_with_quality(width, height, xrgb, 78)
}

pub fn encode_jpeg_with_quality(
    width: u32,
    height: u32,
    xrgb: &[u8],
    quality: u8,
) -> Result<Vec<u8>, String> {
    let pixels = (width as usize) * (height as usize);
    if width == 0 || height == 0 || xrgb.len() != pixels * 4 {
        return Err("unexpected frame size".into());
    }
    let mut rgb = Vec::with_capacity(pixels * 3);
    for px in xrgb.as_chunks::<4>().0 {
        rgb.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode(&rgb, width, height, image::ExtendedColorType::Rgb8)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(key: u128) -> (WindowPreviewRequest, oneshot::Receiver<WindowPreviewReply>) {
        let (reply, rx) = oneshot::channel();
        (
            WindowPreviewRequest {
                key: uuid::Uuid::from_u128(key),
                width: 320,
                height: 200,
                since: None,
                reply,
            },
            rx,
        )
    }

    #[test]
    fn newer_request_for_a_window_supersedes_the_queued_one() {
        let queue = WindowPreviewQueue::default();
        let (first, mut first_rx) = request(1);
        let (second, _second_rx) = request(1);
        assert!(queue.push(first).is_ok());
        assert!(queue.push(second).is_ok());
        assert!(matches!(
            first_rx.try_recv(),
            Ok(WindowPreviewReply::Superseded)
        ));
        assert!(queue.take().is_some());
        assert!(queue.take().is_none());
    }

    #[test]
    fn queue_is_bounded_and_skips_abandoned_requests() {
        let queue = WindowPreviewQueue::default();
        let mut receivers = Vec::new();
        for key in 0..QUEUE_CAPACITY as u128 {
            let (r, rx) = request(key);
            assert!(queue.push(r).is_ok());
            receivers.push(rx);
        }
        let (extra, _extra_rx) = request(99);
        let extra = queue.push(extra).expect_err("full queue rejects");
        drop(receivers.remove(0));
        assert!(queue.push(extra).is_ok());
        let mut keys = Vec::new();
        while let Some(r) = queue.take() {
            keys.push(r.key.as_u128());
        }
        assert_eq!(keys, vec![1, 2, 3, 99]);
    }

    #[test]
    fn bounds_and_fit_never_exceed_limits_or_upscale() {
        assert_eq!(bounds(None, None), (MAX_WIDTH, MAX_HEIGHT));
        assert_eq!(bounds(Some(10_000), Some(1)), (MAX_WIDTH, MIN_SIDE));
        assert_eq!(
            fit(1920, 1080, 320, 200).map(|f| (f.0, f.1)),
            Some((320, 180))
        );
        assert_eq!(
            fit(200, 100, 640, 400).map(|f| (f.0, f.1)),
            Some((200, 100))
        );
        assert_eq!(fit(0, 100, 640, 400), None);
    }

    #[test]
    fn jpeg_encoding_converts_xrgb_and_rejects_wrong_sizes() {
        let frame = [0u8, 0, 255, 0].repeat(4);
        let jpeg = encode_jpeg(2, 2, &frame).unwrap();
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        let decoded = image::load_from_memory(&jpeg).unwrap().to_rgb8();
        assert!(decoded.get_pixel(0, 0)[0] > 200);
        assert!(encode_jpeg(3, 2, &frame).is_err());
    }
}
