//! Pictures the user sends along with a request or a correction.
use super::pictures::{self, MAX_BYTES};
use crate::apps::error::ApiError;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PER_MESSAGE: usize = 4;
/// Up to four from earlier tasks, the request's own, and as many for corrections.
pub(super) const PER_TASK: usize = 12;
/// Answer pictures use the numbers below in the same folder.
pub(super) const FIRST: u8 = 101;
const MAX_DIMENSION: u32 = 4096;
const WAITING: usize = 16;
const EXPIRES: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sent {
    pub number: u8,
    /// 0 came with the request, n with the nth correction.
    pub at: usize,
    /// Sent in an earlier task of the same conversation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub earlier: bool,
    pub width: u32,
    pub height: u32,
    #[serde(skip)]
    pub jpeg: Arc<[u8]>,
}

/// What the user wrote, with its pictures.
#[derive(Debug, Default)]
pub(super) struct Said {
    pub text: String,
    pub images: Vec<Sent>,
}

impl<T: Into<String>> From<T> for Said {
    fn from(text: T) -> Self {
        Self {
            text: text.into(),
            images: Vec::new(),
        }
    }
}

fn read(bytes: &[u8]) -> Option<Sent> {
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    reader.limits(limits);
    let image = reader.decode().ok()?.into_rgb8();
    let (width, height) = image.dimensions();
    if bytes.len() <= MAX_BYTES && width.max(height) <= pictures::MAX_SIDE {
        return Some(Sent {
            width,
            height,
            jpeg: bytes.into(),
            ..Default::default()
        });
    }
    let small = pictures::encode(image).ok()?;
    Some(Sent {
        width: small.width,
        height: small.height,
        jpeg: small.jpeg,
        ..Default::default()
    })
}

/// Uploaded pictures wait here for the message that names them.
#[derive(Default)]
pub(super) struct Uploads(Vec<(String, Instant, Sent)>);

impl Uploads {
    pub(super) fn add(&mut self, image: Sent, now: Instant) -> String {
        self.0
            .retain(|(_, at, _)| now.saturating_duration_since(*at) < EXPIRES);
        if self.0.len() >= WAITING {
            self.0.remove(0);
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.0.push((id.clone(), now, image));
        id
    }

    pub(super) fn get(&self, ids: &[String]) -> Result<Vec<Sent>, ApiError> {
        if ids.len() > PER_MESSAGE {
            return Err(limit());
        }
        ids.iter()
            .map(|id| {
                self.0
                    .iter()
                    .find(|(known, ..)| known == id)
                    .map(|(.., image)| image.clone())
                    .ok_or_else(|| ApiError::new("image_missing", "The picture is not uploaded"))
            })
            .collect()
    }
}

pub(super) fn limit() -> ApiError {
    ApiError::new("image_limit", "Too many pictures")
}

pub(super) fn parse(bytes: &[u8]) -> Result<Sent, ApiError> {
    read(bytes).ok_or_else(|| ApiError::new("image_invalid", "The picture cannot be read"))
}

/// The latest pictures of the previous task, for a task that continues it.
pub(super) fn inherit(mut images: Vec<Sent>) -> Vec<Sent> {
    images.drain(..images.len().saturating_sub(PER_MESSAGE));
    for image in &mut images {
        image.earlier = true;
    }
    images
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use image::{codecs::jpeg::JpegEncoder, Rgb, RgbImage};

    pub(crate) fn jpeg(width: u32, height: u32, shade: u8) -> Vec<u8> {
        let mut bytes = Vec::new();
        JpegEncoder::new(&mut bytes)
            .encode_image(&RgbImage::from_pixel(width, height, Rgb([shade; 3])))
            .unwrap();
        bytes
    }

    #[test]
    fn uploads_are_checked_made_smaller_and_wait_for_two_minutes() {
        let small = jpeg(300, 200, 10);
        assert_eq!(&*parse(&small).unwrap().jpeg, &small);
        let big = parse(&jpeg(3200, 800, 10)).unwrap();
        assert_eq!((big.width, big.height), (1600, 400));
        for bad in [&b"hello"[..], &small[..40], &jpeg(4100, 10, 10)] {
            assert_eq!(parse(bad).unwrap_err().code, "image_invalid");
        }

        let mut uploads = Uploads::default();
        let now = Instant::now();
        let ids: Vec<_> = (0..WAITING)
            .map(|_| uploads.add(Sent::default(), now))
            .collect();
        assert_eq!(uploads.get(&ids[..4]).unwrap().len(), 4);
        assert_eq!(uploads.get(&ids[..5]).unwrap_err().code, "image_limit");
        uploads.add(Sent::default(), now);
        assert_eq!(uploads.get(&ids[..1]).unwrap_err().code, "image_missing");
        uploads.add(Sent::default(), now + EXPIRES);
        assert_eq!(uploads.0.len(), 1);
    }
}
