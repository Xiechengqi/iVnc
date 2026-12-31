//! Answer illustrations are crops of a specific model turn. No image address
//! or path is accepted from the model.
use crate::compositor::observer::{NormalizedRect, Picture};
use image::{codecs::jpeg::JpegEncoder, imageops, RgbImage};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub(super) const LIMIT: usize = 12;
const MIN_SIDE: u32 = 40;
const MAX_SIDE: u32 = 1600;
pub(super) const MAX_BYTES: usize = 400_000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    pub number: u8,
    pub caption: String,
    pub width: u32,
    pub height: u32,
    pub page: Option<String>,
    pub app: String,
    #[serde(skip)]
    pub jpeg: Arc<[u8]>,
}

fn marker(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("[picture ")?;
    let n = rest.bytes().take_while(u8::is_ascii_digit).count();
    if n == 0 {
        return None;
    }
    Some((&rest[..n], rest[n..].strip_prefix(']')?))
}

fn strip_marker_brackets<'a>(before: &'a str, mut after: &'a str) -> Option<(&'a str, &'a str)> {
    let before = before.trim_end_matches(' ');
    let (open, close) = [('(', ')'), ('（', '）'), ('[', ']'), ('【', '】')]
        .into_iter()
        .find(|(open, _)| before.ends_with(*open))?;
    while let Some((_, rest)) = marker(after.trim_start_matches([' ', ',', '，', '、'])) {
        after = rest;
    }
    let after = after.trim_start_matches(' ').strip_prefix(close)?;
    Some((before.strip_suffix(open)?.trim_end_matches(' '), after))
}

// Offsets index the plain summary in JavaScript UTF-16 code units. Keep the
// occurrence order even for repeated or adjacent markers at the same offset.
pub(super) fn marked(text: &str, kept: &[Kept]) -> (String, Vec<(usize, u8)>) {
    let mut out = String::new();
    let mut positions = Vec::new();
    let mut offset = 0;
    let mut start = 0;
    for (i, _) in text.match_indices('[') {
        let Some((digits, after)) = marker(&text[i..]) else {
            continue;
        };
        // A bracketed group shares one offset, even when some numbers are missing.
        if i >= start {
            let before = &text[start..i];
            let (before, after) = strip_marker_brackets(before, after).unwrap_or((before, after));
            out.push_str(before);
            offset += before.encode_utf16().count();
            start = text.len() - after.len();
        }
        if let Ok(number) = digits.parse::<u8>() {
            if kept.iter().any(|p| p.number == number) {
                positions.push((offset, number));
            }
        }
    }
    out.push_str(&text[start..]);
    (out, positions)
}

pub(super) fn plain(text: &str, kept: &[Kept]) -> (String, Vec<(usize, u8)>) {
    let (out, mut positions) = marked(text, kept);
    if positions.is_empty() && !kept.is_empty() {
        // With no usable marker, place the last crop of each caption at the
        // end, in the order those crops were kept.
        let offset = out.encode_utf16().count();
        let mut captions = std::collections::HashSet::new();
        for picture in kept.iter().rev() {
            if captions.insert(super::command::compact_text(&picture.caption)) {
                positions.push((offset, picture.number));
            }
        }
        positions.reverse();
    }
    (out, positions)
}

pub(super) fn with_markers(text: &str, kept: &[Kept], positions: &[(usize, u8)]) -> String {
    let available = |number| kept.iter().any(|p| p.number == number);
    let mut out = String::new();
    // An answer stored with inline markers already has its own placement.
    let mut start = 0;
    for (i, _) in text.match_indices("[picture ") {
        if let Some((digits, after)) = marker(&text[i..]) {
            out.push_str(&text[start..i]);
            start = text.len() - after.len();
            if digits.parse::<u8>().is_ok_and(available) {
                out.push_str(&text[i..start]);
            }
        }
    }
    if start != 0 {
        out.push_str(&text[start..]);
        return out;
    }

    let mut chars = text.chars();
    let mut offset = 0;
    for &(at, number) in positions {
        while offset < at {
            let Some(c) = chars.next() else { break };
            out.push(c);
            offset += c.len_utf16();
        }
        if offset == at && available(number) {
            out.push_str(&format!("[picture {number}]"));
        }
    }
    out.push_str(chars.as_str());
    out
}

fn bounds(extent: u32, start: u16, end: u16) -> (u32, u32) {
    let at = |n| ((u64::from(extent) * u64::from(n) + 500) / 1000) as u32;
    (at(start), at(end))
}

pub(super) fn pixel_bounds(sent: &Picture, rect: NormalizedRect) -> [u32; 4] {
    let (x, right) = bounds(sent.image_width, rect.x1, rect.x2);
    let (y, bottom) = bounds(sent.image_height, rect.y1, rect.y2);
    [x, y, right, bottom]
}

pub(super) fn check_size(sent: &Picture, rect: NormalizedRect) -> Result<(), String> {
    let [x, y, right, bottom] = pixel_bounds(sent, rect);
    if right - x < MIN_SIDE || bottom - y < MIN_SIDE {
        return Err("picture must be at least 40 pixels on each side".into());
    }
    Ok(())
}

// Ignore corners that may themselves be borders. A line with very little
// variation in every channel can be background, including JPEG noise.
fn uniform(pixels: impl Iterator<Item = [u8; 3]>) -> Option<[i32; 3]> {
    let mut sums = [0; 3];
    let mut squares = [0; 3];
    let mut n = 0;
    for pixel in pixels {
        for (i, v) in pixel.map(i64::from).into_iter().enumerate() {
            sums[i] += v;
            squares[i] += v * v;
        }
        n += 1;
    }
    (0..3)
        .all(|i| n * squares[i] - sums[i] * sums[i] <= 36 * n * n)
        .then(|| sums.map(|s| (s / n) as i32))
}

fn adjust(
    image: &RgbImage,
    vertical: bool,
    (a, b): (u32, u32),
    (lo, hi): (u32, u32),
) -> (u32, u32) {
    let size = if vertical {
        image.width()
    } else {
        image.height()
    };
    let line = |position: i32| {
        let p = position as u32;
        let margin = (hi - lo) / 16;
        uniform((lo + margin..hi - margin).map(|i| {
            if vertical {
                image.get_pixel(p, i).0
            } else {
                image.get_pixel(i, p).0
            }
        }))
    };
    let edge = |at: i32, step: i32| {
        let span = (b - a) as i32;
        if let Some(color) = line(at) {
            // Only trim a band that ends abruptly inside the allowed margin.
            for d in 1..=span * 3 / 100 {
                let pos = at + step * d;
                match line(pos) {
                    Some(c) if (0..3).all(|i| (color[i] - c[i]).abs() <= 12) => continue,
                    Some(c) if (0..3).all(|i| (color[i] - c[i]).abs() <= 32) => break,
                    _ => return pos,
                }
            }
        } else if line(at + step).is_none() {
            // The texture continues across the cut. Stop before the first
            // uniform line, or leave the original edge if we never find one.
            for d in 1..=span * 4 / 100 + 1 {
                let pos = at - step * d;
                if !(0..size as i32).contains(&pos) {
                    break;
                }
                if line(pos).is_some() {
                    return pos + step;
                }
            }
        }
        at
    };
    let start = edge(a as i32, 1) as u32;
    let end = edge(b as i32 - 1, -1) as u32 + 1;
    if end - start >= MIN_SIDE {
        (start, end)
    } else {
        (a, b)
    }
}

fn tidy(image: &RgbImage, x: (u32, u32), y: (u32, u32)) -> RgbImage {
    let (left, right) = adjust(image, true, x, y);
    let (top, bottom) = adjust(image, false, y, x);
    imageops::crop_imm(image, left, top, right - left, bottom - top).to_image()
}

pub(super) fn crop(
    sent: &Picture,
    full: Option<&Picture>,
    rect: NormalizedRect,
) -> Result<Kept, String> {
    check_size(sent, rect)?;
    let decode = |p: &Picture| {
        image::load_from_memory_with_format(&p.jpeg, image::ImageFormat::Jpeg)
            .ok()
            .filter(|i| (i.width(), i.height()) == (p.image_width, p.image_height))
    };
    let image = full
        .filter(|p| {
            p.frame == sent.frame && (p.image_width, p.image_height) == (sent.width, sent.height)
        })
        .and_then(decode)
        .or_else(|| decode(sent))
        .ok_or("no picture available")?
        .into_rgb8();
    let mut image = tidy(
        &image,
        bounds(image.width(), rect.x1, rect.x2),
        bounds(image.height(), rect.y1, rect.y2),
    );
    let mut quality = 86;
    loop {
        let side = image.width().max(image.height());
        if side > MAX_SIDE || quality < 50 {
            let limit = if side > MAX_SIDE {
                MAX_SIDE
            } else {
                side * 3 / 4
            };
            let (w, h, _) = crate::web::window_preview::fit(
                image.width() as i32,
                image.height() as i32,
                limit,
                limit,
            )
            .ok_or("invalid picture size")?;
            image = imageops::resize(&image, w, h, imageops::FilterType::Triangle);
            quality = 80;
        }
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, quality)
            .encode_image(&image)
            .map_err(|_| "cannot encode picture")?;
        if jpeg.len() <= MAX_BYTES {
            return Ok(Kept {
                width: image.width(),
                height: image.height(),
                jpeg: jpeg.into(),
                ..Default::default()
            });
        }
        quality -= 16;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn tidies_both_axes_only_within_the_margins() {
        let image = RgbImage::from_fn(300, 240, |x, y| {
            if (50..250).contains(&x) && (40..200).contains(&y) {
                Rgb([if (x + y) % 2 == 0 { 22 } else { 160 }, 72, 93])
            } else {
                Rgb([249 + ((x + y) % 6) as u8; 3])
            }
        });
        let exact = tidy(&image, (50, 250), (40, 200));
        assert_eq!(exact.dimensions(), (200, 160));
        for (x, y) in [
            ((44, 256), (36, 204)),
            ((57, 243), (45, 195)),
            ((46, 246), (44, 203)),
        ] {
            assert_eq!(tidy(&image, x, y), exact);
        }
        assert_eq!(tidy(&image, (42, 258), (32, 208)).dimensions(), (216, 176));
        assert_eq!(tidy(&image, (60, 240), (50, 190)).dimensions(), (180, 140));
        let solid = RgbImage::from_pixel(300, 240, Rgb([30; 3]));
        assert_eq!(tidy(&solid, (0, 270), (0, 240)).dimensions(), (270, 240));
    }

    fn sample(image: RgbImage, frame: u64) -> Picture {
        let mut bytes = Vec::new();
        JpegEncoder::new(&mut bytes).encode_image(&image).unwrap();
        Picture {
            jpeg: bytes.into(),
            frame,
            width: image.width(),
            height: image.height(),
            image_width: image.width(),
            image_height: image.height(),
            ..crate::agent::run::tests::picture(frame)
        }
    }

    #[test]
    fn full_resolution_only_for_the_same_frame_and_at_least_forty_pixels() {
        let mut sent = sample(RgbImage::from_pixel(160, 100, Rgb([20; 3])), 1);
        sent.width = 320;
        sent.height = 200;
        let mut full = sample(RgbImage::from_pixel(320, 200, Rgb([240; 3])), 1);
        let rect = NormalizedRect {
            x1: 0,
            y1: 100,
            x2: 500,
            y2: 500,
        };
        let a = crop(&sent, Some(&full), rect).unwrap();
        assert_eq!((a.width, a.height), (160, 80));
        full.frame += 1;
        let b = crop(&sent, Some(&full), rect).unwrap();
        assert_eq!((b.width, b.height), (80, 40));
        assert_eq!(b, crop(&sent, None, rect).unwrap());
        assert!(crop(&sent, Some(&full), NormalizedRect { y2: 490, ..rect })
            .unwrap_err()
            .contains("40"));
    }

    #[test]
    fn noisy_large_crop_stays_within_both_limits() {
        let mut value = 314159u32;
        let image = RgbImage::from_fn(1800, 1200, |_, _| {
            value = value.wrapping_mul(1664525).wrapping_add(1013904223);
            let [_, r, g, b] = value.to_le_bytes();
            Rgb([r, g, b])
        });
        let kept = crop(
            &sample(image, 7),
            None,
            NormalizedRect {
                x1: 0,
                y1: 0,
                x2: 1000,
                y2: 1000,
            },
        )
        .unwrap();
        assert!(kept.jpeg.len() <= MAX_BYTES && kept.width <= MAX_SIDE);
        let decoded =
            image::load_from_memory_with_format(&kept.jpeg, image::ImageFormat::Jpeg).unwrap();
        assert_eq!(
            (decoded.width(), decoded.height()),
            (kept.width, kept.height)
        );
    }

    #[test]
    fn markers_use_task_numbers_and_utf16_positions() {
        let kept = [
            Kept {
                number: 1,
                ..Default::default()
            },
            Kept {
                number: 3,
                ..Default::default()
            },
        ];
        let text = "图😀[picture 3][picture 1]和[picture 2][picture 99999][picture 3]";
        assert_eq!(
            plain(text, &kept),
            ("图😀和".into(), vec![(3, 3), (3, 1), (4, 3)])
        );
        assert_eq!(plain(text, &[]), ("图😀和".into(), vec![]));
        assert_eq!(plain("[picture x]", &kept).0, "[picture x]");
    }

    #[test]
    fn only_a_valid_picture_marker_prevents_automatic_placement() {
        let kept = ["Giant Panda", "树", " GIANT\u{3000}panDa ", "Cub"]
            .into_iter()
            .enumerate()
            .map(|(i, caption)| Kept {
                number: (i + 1) as u8,
                caption: caption.into(),
                ..Default::default()
            })
            .collect::<Vec<_>>();
        for text in ["🐼[1]", "🐼 ([picture 0], [picture 99999])[1]"] {
            assert_eq!(
                plain(text, &kept),
                ("🐼[1]".into(), vec![(5, 2), (5, 3), (5, 4)])
            );
        }
        assert_eq!(
            plain("🐼[picture 1][picture 1][picture 5]!", &kept),
            ("🐼!".into(), vec![(2, 1), (2, 1)])
        );
    }

    #[test]
    fn brackets_around_only_markers_disappear_before_counting_positions() {
        let kept = [Kept {
            number: 1,
            ..Default::default()
        }];
        let text = "已保留（[picture 1]）。😀 ( [picture 2], [picture 1]、[picture 1] )\
                    甲 [[picture 99999]]乙【[picture 1][picture 2]】[picture 1]";
        assert_eq!(
            plain(text, &kept),
            (
                "已保留。😀甲乙".into(),
                vec![(3, 1), (6, 1), (6, 1), (8, 1), (8, 1)]
            )
        );
        assert_eq!(plain(text, &[]), ("已保留。😀甲乙".into(), vec![]));
        assert_eq!(
            plain("A ([picture 1], text) [] 【[picture 1])", &kept),
            ("A (, text) [] 【)".into(), vec![(3, 1), (15, 1)])
        );
    }
}
