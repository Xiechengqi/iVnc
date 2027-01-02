//! Pictures the user sends along with a request or a correction.
use super::pictures::{self, MAX_BYTES};
use crate::apps::error::ApiError;
use image::ImageDecoder;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) const PER_MESSAGE: usize = 4;
/// Up to four from earlier tasks, the request's own, and as many for corrections.
pub(super) const PER_TASK: usize = 12;
/// Answer pictures use the numbers below in the same folder.
pub(super) const FIRST: u8 = 101;
const MAX_DIMENSION: u32 = 4096;
const MAX_UNPACKED: u64 = 128 * 1024 * 1024;
const WAITING: usize = 16;
/// Long enough to write the words after a picture in a chat.
pub(super) const EXPIRES: Duration = Duration::from_secs(600);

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
    let format = image::guess_format(bytes).ok()?;
    let mut decoder = image::ImageReader::with_format(std::io::Cursor::new(bytes), format)
        .into_decoder()
        .ok()?;
    // A small file can unpack to a huge picture.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_UNPACKED);
    limits.reserve(decoder.total_bytes()).ok()?;
    decoder.set_limits(limits).ok()?;
    let orientation = decoder.orientation().ok()?;
    // May say where the picture was taken, which neither the model nor the disk needs.
    let bare = matches!(decoder.exif_metadata(), Ok(None))
        && matches!(decoder.xmp_metadata(), Ok(None))
        && matches!(decoder.iptc_metadata(), Ok(None));
    let mut image = image::DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    let image = image.into_rgb8();
    let (width, height) = image.dimensions();
    if format == image::ImageFormat::Jpeg
        && bare
        && bytes.len() <= MAX_BYTES
        && width.max(height) <= pictures::MAX_SIDE
    {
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
    fn uploads_are_checked_made_smaller_and_wait_for_ten_minutes() {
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

    #[test]
    fn pictures_from_phones_are_upright_and_other_formats_become_jpeg() {
        let small = jpeg(300, 200, 10);
        let with = |segment: u8, data: &[u8]| {
            let mut photo = small[..2].to_vec();
            photo.extend([0xff, segment, 0, data.len() as u8 + 2]);
            photo.extend(data);
            photo.extend(&small[2..]);
            photo
        };
        // Exif with nothing but "turn right by 90 degrees".
        let mut exif =
            *b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let upright = parse(&with(0xe1, &exif)).unwrap();
        assert_eq!((upright.width, upright.height), (200, 300));
        // Upright already, but the details must still not be kept.
        exif[25] = 1;
        let xmp = b"http://ns.adobe.com/xap/1.0/\0<x/>";
        let iptc = b"Photoshop 3.0\08BIM\x04\x04\0\0\0\0\0\x02ab";
        for (segment, data, name) in [
            (0xe1, &exif[..], &b"Exif"[..]),
            (0xe1, xmp, b"adobe"),
            (0xed, iptc, b"8BIM"),
        ] {
            let photo = with(segment, data);
            let found = |bytes: &[u8]| bytes.windows(name.len()).any(|part| part == name);
            let kept = parse(&photo).unwrap();
            assert_eq!((kept.width, kept.height), (300, 200));
            assert!(found(&photo) && !found(&kept.jpeg));
        }

        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(300, 200, image::Rgba([9, 9, 9, 0]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        assert!(parse(&png).unwrap().jpeg.starts_with(&[0xff, 0xd8]));
        // A tiny file that claims to hold a huge picture.
        let mut huge = png;
        huge[16..24].copy_from_slice(&[0, 0, 0xff, 0xff, 0, 0, 0xff, 0xff]);
        assert_eq!(parse(&huge).unwrap_err().code, "image_invalid");
    }
}
