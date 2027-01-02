//! Answer illustrations are crops of a specific model turn. No image address
//! or path is accepted from the model.
use super::protocol::WHOLE;
use crate::compositor::observer::{pixel_region, NormalizedRect, Picture};
use image::{codecs::jpeg::JpegEncoder, imageops, RgbImage};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub(super) const LIMIT: usize = 12;
const MIN_SIDE: u32 = 40;
pub(super) const MAX_SIDE: u32 = 1600;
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

/// Pictures are compared in squares.
const BLOCK: u32 = 8;
/// Mean difference of a square that only encoding explains.
const NATIVE_LIMIT: f32 = 20.0;
/// The same between the desktop's own pixels and a sharper picture, after
/// smoothing both: text is drawn anew and images may come from another file.
const SHARP_LIMIT: f32 = 24.0;

/// Desktop pixels of at least the region around a crop.
struct Pixels {
    image: RgbImage,
    /// First desktop pixel, and picture pixels per desktop pixel.
    origin: [u32; 2],
    density: [f64; 2],
}

impl Pixels {
    fn new(sent: &Picture, got: &Picture, region: NormalizedRect) -> Option<Self> {
        if (got.width, got.height) != (sent.width, sent.height) {
            return None;
        }
        // An older worker sends the whole desktop as a JPEG.
        let lossless = got.jpeg.starts_with(b"\x89PNG");
        let region = if lossless { region } else { WHOLE };
        let (x, y, w, h) = pixel_region(got.width, got.height, Some(region)).ok()?;
        let image = image::load_from_memory(&got.jpeg).ok()?.into_rgb8();
        (lossless || image.dimensions() == (w, h)).then(|| Self {
            origin: [x as u32, y as u32],
            density: [
                f64::from(image.width()) / f64::from(w),
                f64::from(image.height()) / f64::from(h),
            ],
            image,
        })
    }

    /// The same reduction as for the model's picture, limited to `area` of it.
    fn reduced(&self, sent: &Picture, [left, top, right, bottom]: [u32; 4]) -> RgbImage {
        let range = |at: u32, axis: usize| {
            let (desktop, sent, size) = [
                (sent.width, sent.image_width, self.image.width()),
                (sent.height, sent.image_height, self.image.height()),
            ][axis];
            let edge = |n: u32| {
                let pixel = u64::from(n) * u64::from(desktop) / u64::from(sent);
                let pixel = (pixel as f64 - f64::from(self.origin[axis])) * self.density[axis];
                pixel.round().clamp(0.0, f64::from(size)) as u32
            };
            let start = edge(at).min(size - 1);
            start..edge(at + 1).max(start + 1)
        };
        let columns: Vec<_> = (left..right).map(|x| range(x, 0)).collect();
        let rows: Vec<_> = (top..bottom).map(|y| range(y, 1)).collect();
        RgbImage::from_fn(right - left, bottom - top, |x, y| {
            let (xs, ys) = (&columns[x as usize], &rows[y as usize]);
            let mut sums = [0u32; 3];
            for y in ys.clone() {
                for x in xs.clone() {
                    for (sum, v) in sums.iter_mut().zip(self.image.get_pixel(x, y).0) {
                        *sum += u32::from(v);
                    }
                }
            }
            let n = (xs.len() * ys.len()) as u32;
            image::Rgb(sums.map(|s| ((s + n / 2) / n) as u8))
        })
    }
}

/// The largest difference of any square of `area` between what the model saw
/// and `now`, which starts at `origin`. Each square may have moved by `shift`.
fn difference(
    seen: &RgbImage,
    now: &RgbImage,
    [ox, oy]: [u32; 2],
    [left, top, right, bottom]: [u32; 4],
    shift: i32,
) -> f32 {
    let side = |from: u32, to: u32| BLOCK.min(to - from);
    let starts = |from: u32, to: u32| {
        // The last square ends at the edge.
        let last = to - side(from, to);
        (from..last).step_by(BLOCK as usize).chain([last])
    };
    let (w, h) = (side(left, right), side(top, bottom));
    let block = |x: u32, y: u32, dx: i32, dy: i32| {
        let nx = i64::from(x) + i64::from(dx) - i64::from(ox);
        let ny = i64::from(y) + i64::from(dy) - i64::from(oy);
        if nx < 0
            || ny < 0
            || nx + i64::from(w) > i64::from(now.width())
            || ny + i64::from(h) > i64::from(now.height())
        {
            return f32::MAX;
        }
        let mut sum = 0u32;
        for by in 0..h {
            for bx in 0..w {
                let a = seen.get_pixel(x + bx, y + by).0;
                let b = now.get_pixel(nx as u32 + bx, ny as u32 + by).0;
                sum += (0..3).map(|i| u32::from(a[i].abs_diff(b[i]))).sum::<u32>();
            }
        }
        sum as f32 / (w * h * 3) as f32
    };
    let mut worst = 0f32;
    for y in starts(top, bottom) {
        for x in starts(left, right) {
            let mut best = block(x, y, 0, 0);
            // No need to look for a better place below the current maximum.
            for dy in -shift..=shift {
                for dx in -shift..=shift {
                    if best > worst {
                        best = best.min(block(x, y, dx, dy));
                    }
                }
            }
            worst = worst.max(best);
        }
    }
    worst
}

/// A crop of a picture the model saw, taken from the best pixels that still
/// show the same.
pub(super) struct Crop {
    sent: Picture,
    seen: RgbImage,
    rect: NormalizedRect,
    best: Option<Pixels>,
}

impl Crop {
    pub(super) fn new(sent: Picture, rect: NormalizedRect) -> Result<Self, String> {
        check_size(&sent, rect)?;
        let seen = image::load_from_memory_with_format(&sent.jpeg, image::ImageFormat::Jpeg)
            .ok()
            .map(image::DynamicImage::into_rgb8)
            .filter(|i| i.dimensions() == (sent.image_width, sent.image_height))
            .ok_or("no picture available")?;
        Ok(Self {
            sent,
            seen,
            rect,
            best: None,
        })
    }

    /// How far, in pixels of the desktop, redrawn text may move.
    fn shift(&self) -> u32 {
        (2.0 * self.sent.scale).ceil() as u32 + 1
    }

    /// What to fetch: room for `tidy` and for moved text.
    pub(super) fn region(&self) -> NormalizedRect {
        let pad = |start: u16, end: u16, extent: u32| {
            let pad = u32::from(end - start) / 20 + (self.shift() + 3) * 1000 / extent + 1;
            (
                start.saturating_sub(pad as u16),
                (end + pad as u16).min(1000),
            )
        };
        let (x1, x2) = pad(self.rect.x1, self.rect.x2, self.sent.width);
        let (y1, y2) = pad(self.rect.y1, self.rect.y2, self.sent.height);
        NormalizedRect { x1, y1, x2, y2 }
    }

    /// Takes these pixels if they still show what the model saw. Sharp ones
    /// are compared with the desktop's own, which have to come first.
    pub(super) fn offer(&mut self, got: &Picture, sharp: bool) -> bool {
        let Some(pixels) = Pixels::new(&self.sent, got, self.region()) else {
            return false;
        };
        let same =
            self.difference(&pixels, sharp) <= if sharp { SHARP_LIMIT } else { NATIVE_LIMIT };
        if same {
            self.best = Some(pixels);
        }
        same
    }

    fn difference(&self, pixels: &Pixels, sharp: bool) -> f32 {
        if !sharp {
            let area = pixel_bounds(&self.sent, self.rect);
            let now = pixels.reduced(&self.sent, area);
            return difference(&self.seen, &now, [area[0], area[1]], area, 0);
        }
        let Some(native) = &self.best else {
            return f32::MAX;
        };
        let desktop = Picture {
            image_width: self.sent.width,
            image_height: self.sent.height,
            ..self.sent.clone()
        };
        let [left, top, right, bottom] = pixel_bounds(&desktop, self.rect);
        // Three more pixels on each side for the smoothing.
        let pad = self.shift() + 3;
        let (x, y) = (left.saturating_sub(pad), top.saturating_sub(pad));
        let around = [
            x,
            y,
            (right + pad).min(desktop.width),
            (bottom + pad).min(desktop.height),
        ];
        let smooth = |pixels: &Pixels| {
            (0..3).fold(pixels.reduced(&desktop, around), |image, _| {
                imageops::filter3x3(&image, &[1.0 / 9.0; 9])
            })
        };
        let area = [left - x, top - y, right - x, bottom - y];
        let shift = self.shift() as i32;
        difference(&smooth(native), &smooth(pixels), [0, 0], area, shift)
    }

    pub(super) fn finish(self) -> Result<Kept, String> {
        let axis = |extent: u32, start: u16, end: u16, axis: usize| {
            let (a, b) = bounds(extent, start, end);
            let Some(pixels) = &self.best else {
                return (a, b);
            };
            let size = [pixels.image.width(), pixels.image.height()][axis];
            let at = |n: u32| {
                let n = f64::from(n.saturating_sub(pixels.origin[axis])) * pixels.density[axis];
                (n.round() as u32).min(size)
            };
            (at(a), at(b))
        };
        let (width, height) = match &self.best {
            Some(_) => (self.sent.width, self.sent.height),
            None => self.seen.dimensions(),
        };
        let x = axis(width, self.rect.x1, self.rect.x2, 0);
        let y = axis(height, self.rect.y1, self.rect.y2, 1);
        encode(tidy(
            self.best.as_ref().map_or(&self.seen, |p| &p.image),
            x,
            y,
        ))
    }
}

pub(super) fn encode(mut image: RgbImage) -> Result<Kept, String> {
    let mut quality = 88;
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
            image = imageops::resize(&image, w, h, imageops::FilterType::CatmullRom);
            quality = quality.max(80);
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
    use crate::compositor::{
        observer::{Observer, ObserverGuard},
        sharp::SharpPicture,
    };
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

    /// Loads a part of a desktop captured from Chrome, at its normal density
    /// and while the window was told twice that.
    fn capture(name: &str) -> [RgbImage; 2] {
        [1, 2].map(|density| {
            let file = format!("src/agent/assets/keep-{name}-{density}x.webp");
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file);
            image::open(path).unwrap().into_rgb8()
        })
    }

    fn xrgb(image: &RgbImage) -> Vec<u8> {
        image
            .pixels()
            .flat_map(|p| [p[2], p[1], p[0], 255])
            .collect()
    }

    /// What the model gets of this desktop, and what a later fetch returns.
    struct Desktop(
        Arc<Observer>,
        #[allow(dead_code)] ObserverGuard,
        SharpPicture,
    );

    impl Desktop {
        fn new(native: &RgbImage, sharp: &RgbImage, scale: f64) -> Self {
            let observer = Arc::new(Observer::new());
            let guard = observer.observe();
            let (width, height) = native.dimensions();
            observer.push(
                xrgb(native),
                width,
                height,
                scale,
                Default::default(),
                std::time::Instant::now(),
            );
            while observer.subscribe().borrow().frame == 0 {
                std::thread::yield_now();
            }
            let sharp = SharpPicture {
                pixels: xrgb(sharp),
                width,
                height,
            };
            Self(observer, guard, sharp)
        }

        fn sent(&self) -> Picture {
            let side = self.2.width.max(self.2.height) * 2 / 3;
            self.0.fetch(side, None).unwrap()
        }

        fn exact(&self, crop: &Crop, sharp: bool) -> Picture {
            self.0
                .exact(crop.region(), sharp.then_some(&self.2))
                .unwrap()
        }

        fn difference(&self, crop: &Crop, sharp: bool) -> f32 {
            let got = self.exact(crop, sharp);
            let pixels = Pixels::new(&crop.sent, &got, crop.region()).unwrap();
            crop.difference(&pixels, sharp)
        }
    }

    const fn rect(x1: u16, y1: u16, x2: u16, y2: u16) -> NormalizedRect {
        NormalizedRect { x1, y1, x2, y2 }
    }

    fn moved(image: &RgbImage, x: u32, y: u32) -> RgbImage {
        let (w, h) = image.dimensions();
        RgbImage::from_fn(w, h, |a, b| *image.get_pixel((a + x) % w, (b + y) % h))
    }

    /// Two cards of a public page, a test shop, a paragraph of small text, and
    /// text at an interface scale of 1.5.
    const CAPTURES: [(&str, f64, NormalizedRect); 5] = [
        ("books", 1.0, rect(0, 0, 440, 1000)),
        ("books", 1.0, rect(500, 0, 1000, 1000)),
        ("shop", 1.0, rect(0, 0, 490, 1000)),
        ("text", 1.0, rect(0, 0, 1000, 700)),
        ("scaled", 1.5, rect(0, 550, 1000, 1000)),
    ];

    #[test]
    fn redrawn_content_passes_and_moved_content_does_not() {
        for (name, scale, area) in CAPTURES {
            let [native, sharp] = capture(name);
            let now = Desktop::new(&native, &sharp, scale);
            let mut crop = Crop::new(now.sent(), area).unwrap();
            assert!(crop.offer(&now.exact(&crop, false), false));
            // A quarter away from the limits on both sides.
            let measured = [false, true].map(|sharp| now.difference(&crop, sharp));
            assert!(measured[0] < NATIVE_LIMIT * 0.75, "{name} {measured:?}");
            assert!(measured[1] < SHARP_LIMIT * 0.75, "{name} {measured:?}");
            // Scrolled by a few pixels or by more, and another card in its place.
            for (x, y) in [(0, 8), (0, 100), (225, 0)] {
                let later =
                    Desktop::new(&moved(&native, x, y), &moved(&sharp, x * 2, y * 2), scale);
                let measured = [false, true].map(|sharp| later.difference(&crop, sharp));
                assert!(
                    measured[0] > NATIVE_LIMIT * 1.25,
                    "{name} {x} {y} {measured:?}"
                );
                assert!(
                    measured[1] > SHARP_LIMIT * 1.25,
                    "{name} {x} {y} {measured:?}"
                );
            }
        }
    }

    #[test]
    fn a_changed_digit_keeps_the_pixels_the_model_saw() {
        let [native, sharp] = capture("books");
        let now = Desktop::new(&native, &sharp, 1.0);
        let mut later = native.clone();
        // The 7 of 17.46 becomes the 2 of 52.29.
        let digit = imageops::crop_imm(&native, 304, 270, 10, 24).to_image();
        imageops::replace(&mut later, &digit, 92, 270);
        assert_ne!(later, native);
        let later = Desktop::new(&later, &sharp, 1.0);
        let mut crop = Crop::new(now.sent(), rect(0, 0, 440, 1000)).unwrap();
        assert!(!crop.offer(&later.exact(&crop, false), false));
        let kept = crop.finish().unwrap();
        assert_eq!((kept.width, kept.height), (132, 256));
    }

    #[test]
    fn the_best_pixels_of_the_same_content_are_encoded_once() {
        let [native, sharp] = capture("books");
        let now = Desktop::new(&native, &sharp, 1.0);
        let new = || Crop::new(now.sent(), rect(50, 50, 400, 500)).unwrap();
        let size = |crop: Crop| {
            let kept = crop.finish().unwrap();
            (kept.width, kept.height)
        };
        let mut crop = new();
        let (w, h) = size(new());
        assert!(crop.offer(&now.exact(&crop, false), false));
        let native_size = size(crop);
        assert!(native_size.0 > w * 5 / 4 && native_size.1 > h * 5 / 4);

        let mut crop = new();
        assert!(crop.offer(&now.exact(&crop, false), false));
        assert!(crop.offer(&now.exact(&crop, true), true));
        // Another part of the page afterwards does not replace the good pixels.
        let later = Desktop::new(&moved(&native, 0, 40), &moved(&sharp, 0, 80), 1.0);
        assert!(!crop.offer(&later.exact(&crop, true), true));
        let kept = crop.finish().unwrap();
        assert!(kept.width >= native_size.0 * 2 - 4 && kept.height >= native_size.1 * 2 - 4);
        // Every pixel close to the capture: no reduction, one encoding.
        let image = image::load_from_memory(&kept.jpeg).unwrap().into_rgb8();
        let error = |x, y| {
            image
                .enumerate_pixels()
                .map(|(a, b, p)| {
                    let q = sharp.get_pixel(x + a, y + b).0;
                    (0..3).map(|i| u64::from(p[i].abs_diff(q[i]))).sum::<u64>()
                })
                .sum::<u64>() as f64
                / f64::from(image.width() * image.height() * 3)
        };
        let best = (40..52)
            .flat_map(|x| (32..46).map(move |y| (x, y)))
            .map(|(x, y)| error(x, y))
            .fold(f64::MAX, f64::min);
        assert!(best < 3.0, "{best}");
    }

    #[test]
    fn an_older_workers_whole_desktop_is_used_and_another_size_is_not() {
        let [native, sharp] = capture("shop");
        let now = Desktop::new(&native, &sharp, 1.0);
        let mut crop = Crop::new(now.sent(), rect(0, 0, 490, 1000)).unwrap();
        let mut whole = now.0.fetch(native.width(), Some(WHOLE)).unwrap();
        assert!(crop.offer(&whole, false));
        whole.width -= 1;
        assert!(!crop.offer(&whole, false));
        // `tidy` may trim an edge; the model's picture has two thirds of this.
        assert!(crop.finish().unwrap().height > native.height() * 9 / 10);
    }

    #[test]
    fn noisy_large_crop_stays_within_both_limits() {
        let mut value = 314159u32;
        let image = RgbImage::from_fn(1800, 1200, |_, _| {
            value = value.wrapping_mul(1664525).wrapping_add(1013904223);
            let [_, r, g, b] = value.to_le_bytes();
            Rgb([r, g, b])
        });
        let kept = encode(image).unwrap();
        assert!(kept.jpeg.len() <= MAX_BYTES && kept.width <= MAX_SIDE);
        let decoded =
            image::load_from_memory_with_format(&kept.jpeg, image::ImageFormat::Jpeg).unwrap();
        assert_eq!(
            (decoded.width(), decoded.height()),
            (kept.width, kept.height)
        );
    }

    #[test]
    fn a_crop_needs_forty_pixels_on_each_side() {
        let image = RgbImage::from_pixel(160, 100, Rgb([20; 3]));
        let sent = Desktop::new(&image, &image, 1.0);
        let sent = sent.0.fetch(160, None).unwrap();
        assert!(Crop::new(sent.clone(), rect(0, 100, 500, 500)).is_ok());
        let small = Crop::new(sent, rect(0, 100, 500, 490));
        assert!(small.err().unwrap().contains("40"));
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
