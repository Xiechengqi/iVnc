use crate::agent::task::TaskPicture;
use image::{codecs::jpeg::JpegEncoder, imageops, Rgb, RgbImage};

/// The longest side of a picture that comes unasked, often and while working.
pub(super) const PROGRESS: u32 = 1280;
/// The same for one somebody waits for and may want to read.
pub(super) const ASKED: u32 = 2560;

/// The picture as the chat shows it, with a ring where the AI last acted.
pub(super) fn render(picture: &TaskPicture, side: u32) -> Vec<u8> {
    draw(picture, side).unwrap_or_else(|| picture.best().to_vec())
}

fn draw(picture: &TaskPicture, side: u32) -> Option<Vec<u8>> {
    let mut image = image::load_from_memory(picture.best()).ok()?.into_rgb8();
    let (width, height) = image.dimensions();
    let longest = width.max(height);
    if picture.mark.is_none() && longest <= side {
        return None;
    }
    if longest > side {
        let [width, height] = [width, height].map(|n| (n * side / longest).max(1));
        image = imageops::resize(&image, width, height, imageops::FilterType::Triangle);
    }
    if let Some(mark) = &picture.mark {
        let radius = (image.width().max(image.height()) as f64 / 40.0).max(8.0);
        // A drag begins at the small ring.
        if let Some(from) = mark.from {
            ring(&mut image, from, radius / 2.0);
        }
        ring(&mut image, mark.to, radius);
    }
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 80)
        .encode_image(&image)
        .ok()?;
    Some(jpeg)
}

fn ring(image: &mut RgbImage, (x, y): (f64, f64), radius: f64) {
    let (width, height) = image.dimensions();
    let (x, y) = (x * width as f64, y * height as f64);
    let line = (radius / 8.0).max(2.0);
    let outside = radius + 2.0 * line;
    let range = |center: f64, size: u32| {
        (center - outside).max(0.0) as u32..((center + outside).ceil() as u32).min(size)
    };
    for py in range(y, height) {
        for px in range(x, width) {
            let away = ((px as f64 + 0.5 - x).hypot(py as f64 + 0.5 - y) - radius).abs();
            // The white edge keeps the ring visible on red and on dark pages.
            if away <= line {
                image.put_pixel(px, py, Rgb([230, 30, 30]));
            } else if away <= 2.0 * line {
                image.put_pixel(px, py, Rgb([255, 255, 255]));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::task::Mark;

    fn picture(width: u32, height: u32, mark: Option<Mark>) -> TaskPicture {
        let mut jpeg = Vec::new();
        JpegEncoder::new(&mut jpeg)
            .encode_image(&RgbImage::new(width, height))
            .unwrap();
        TaskPicture {
            number: 1,
            jpeg: jpeg.into(),
            native: None,
            private: false,
            mark,
        }
    }

    #[test]
    fn a_large_picture_is_reduced_and_a_drag_shows_both_ends() {
        let plain = picture(640, 400, None);
        assert_eq!(render(&plain, PROGRESS), plain.jpeg.to_vec());
        let broken = TaskPicture {
            jpeg: vec![1].into(),
            ..plain
        };
        assert_eq!(render(&broken, ASKED), [1]);
        let marked = picture(
            2560,
            1600,
            Some(Mark {
                from: Some((0.25, 0.5)),
                to: (1.0, 0.5),
                ..Default::default()
            }),
        );
        let image = image::load_from_memory(&render(&marked, PROGRESS))
            .unwrap()
            .into_rgb8();
        assert_eq!(image.dimensions(), (1280, 800));
        let red = |x, y| {
            let Rgb([r, g, _]) = *image.get_pixel(x, y);
            r > 150 && g < 100
        };
        assert!(red(320, 400 - 16) && red(320 + 16, 400));
        assert!(red(1279, 400 - 32) && red(1280 - 32, 400));
        assert!(!red(320, 400) && !red(1279, 400) && !red(640, 400));
    }

    #[test]
    fn all_pixels_of_a_larger_desktop_are_used() {
        let mark = Mark {
            to: (0.5, 0.5),
            ..Default::default()
        };
        let size = |jpeg: &[u8]| {
            image::load_from_memory(jpeg)
                .unwrap()
                .into_rgb8()
                .dimensions()
        };
        for (width, height, progress, asked) in [
            (1920, 1080, (1280, 720), (1920, 1080)),
            (3840, 2160, (1280, 720), (2560, 1440)),
            (1080, 2400, (576, 1280), (1080, 2400)),
        ] {
            let native = picture(width, height, None).jpeg;
            let mut shown = TaskPicture {
                jpeg: vec![1].into(),
                native: Some(native.clone()),
                ..picture(8, 8, Some(mark.clone()))
            };
            assert_eq!(size(&render(&shown, PROGRESS)), progress);
            assert_eq!(size(&render(&shown, ASKED)), asked);
            shown.mark = None;
            let untouched = render(&shown, ASKED) == native.to_vec();
            assert_eq!(untouched, asked == (width, height));
        }
    }
}
