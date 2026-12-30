use image::{DynamicImage, GrayImage};

const TOOLBAR_BOTTOM: f64 = 84.0;

#[derive(Debug, PartialEq, Eq)]
enum Button {
    Loading,
    Ready,
    Unknown,
}

fn reload_button(image: &GrayImage, scale: f64) -> Button {
    // Sample logical pixel centres around Chrome's reload button at (95, 63).
    let px = |n: i32| ((f64::from(n) + 0.5) * scale) as u32;
    if scale < 0.5 || px(105) >= image.width() || px(73) >= image.height() {
        return Button::Unknown;
    }
    let luma = |x, y| image.get_pixel(px(95 + x), px(63 + y))[0];
    let background = luma(-10, -10);
    let ink = |x, y| luma(x, y).abs_diff(background) > 55;
    if [-10, 0, 9]
        .into_iter()
        .any(|i| ink(-10, i) || ink(9, i) || ink(i, -10) || ink(i, 9))
    {
        return Button::Unknown;
    }

    // Allow a pixel of rounding. The cross has a centre and four diagonal
    // arms. The arrow has a clear centre and ink along the rim instead.
    let mark = |x, y| (x - 1..=x + 1).any(|i| (y - 1..=y + 1).any(|j| ink(i, j)));
    let centre = mark(0, 0);
    let rim = [mark(-6, 0), mark(0, -6), mark(5, 1), mark(0, 5)];
    if centre && !rim.contains(&true) && mark(-4, -4) && mark(3, -4) && mark(-4, 3) && mark(3, 3) {
        Button::Loading
    } else if !centre && !rim.contains(&false) && mark(5, -5) {
        Button::Ready
    } else {
        Button::Unknown
    }
}

#[derive(Debug)]
pub(super) struct Page {
    button: Button,
    columns: usize,
    means: Vec<f32>,
    pub(super) blank: bool,
}

impl Page {
    pub(super) fn read(image: &DynamicImage, scale: f64) -> Self {
        // Match the observer's luminance weights. Chrome screenshots are RGB8.
        let gray = if let Some(rgb) = image.as_rgb8() {
            let pixels = rgb
                .as_raw()
                .as_chunks::<3>()
                .0
                .iter()
                .map(|&[r, g, b]| {
                    ((77 * u16::from(r) + 150 * u16::from(g) + 29 * u16::from(b)) >> 8) as u8
                })
                .collect();
            GrayImage::from_raw(rgb.width(), rgb.height(), pixels).unwrap()
        } else {
            image.to_luma8()
        };
        let button = reload_button(&gray, scale);
        let width = gray.width() as usize;
        let height = gray.height() as usize;
        let top = (TOOLBAR_BOTTOM * scale).round() as usize;
        let cell = (16.0 * scale).max(1.0);
        let cells = |start: usize, end: usize| {
            let edge = move |i: usize| start + (i as f64 * cell).round() as usize;
            (0..)
                .map(move |i| edge(i)..edge(i + 1).min(end))
                .take_while(|range| !range.is_empty())
        };
        let columns: Vec<_> = cells(0, width).collect();
        let mut means = Vec::new();
        let mut contrast = 0;
        for rows in cells(top, height) {
            for col in &columns {
                let mut sum = 0u32;
                let (mut low, mut high) = (255, 0);
                for y in rows.clone() {
                    for &v in &gray.as_raw()[y * width + col.start..y * width + col.end] {
                        low = low.min(v);
                        high = high.max(v);
                        sum += u32::from(v);
                    }
                }
                contrast += usize::from(high - low > 40);
                means.push(sum as f32 / (rows.len() * col.len()) as f32);
            }
        }
        Self {
            button,
            columns: columns.len(),
            blank: contrast * 100 < means.len() * 4,
            means,
        }
    }

    pub(super) fn loading_or_blank(&self) -> bool {
        self.blank || self.button == Button::Loading
    }

    pub(super) fn still_loading(&self, before: Option<&Self>) -> bool {
        self.button == Button::Loading
            && (self.blank || before.is_some_and(|page| self.unchanged(page)))
    }

    fn unchanged(&self, before: &Self) -> bool {
        if self.columns != before.columns || self.means.len() != before.means.len() {
            return false;
        }
        let changed = self
            .means
            .iter()
            .zip(&before.means)
            .filter(|(a, b)| (*a - *b).abs() > 4.0)
            .count();
        changed * 100 < self.means.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{imageops, Luma};

    #[test]
    fn chrome_buttons_in_light_and_dark_toolbars_at_picture_scale() {
        for (bytes, expected) in [
            (
                include_bytes!("fixtures/loading.png").as_slice(),
                Button::Loading,
            ),
            (
                include_bytes!("fixtures/ready.png").as_slice(),
                Button::Ready,
            ),
        ] {
            let icon = image::load_from_memory(bytes).unwrap().into_luma8();
            let mut toolbar = GrayImage::from_pixel(160, 84, Luma([255]));
            imageops::replace(&mut toolbar, &icon, 82, 50);
            for scale in [0.5, 1.0, 1.25, 2.0] {
                let px = |n: f64| (n * scale).round() as u32;
                let mut image = imageops::resize(&toolbar, px(160.0), px(84.0), imageops::Triangle);
                assert_eq!(reload_button(&image, scale), expected, "{scale}");
                imageops::invert(&mut image);
                assert_eq!(reload_button(&image, scale), expected, "dark {scale}");
            }
        }
        let full_screen = GrayImage::from_fn(300, 200, |x, y| {
            Luma([if x % 5 + y % 20 < 4 { 0 } else { 255 }])
        });
        assert_eq!(reload_button(&full_screen, 1.0), Button::Unknown);
        assert_eq!(
            reload_button(&GrayImage::new(100, 60), 1.0),
            Button::Unknown
        );
    }

    #[test]
    fn page_thresholds_are_strict_and_ignore_the_toolbar() {
        // 100 cells. Each marked cell has equal areas of two shades.
        let page = |count, delta, contrast| {
            let image = GrayImage::from_fn(160, 84 + 160, |x, y| {
                if y < 84 {
                    return Luma([delta]);
                }
                let marked = (y - 84) / 16 * 10 + x / 16 < count;
                let shade = if marked && x % 16 < 8 { contrast } else { 0 };
                Luma([100 + delta + shade])
            });
            Page::read(&image.into(), 1.0)
        };
        let before = page(0, 0, 0);
        assert!(page(0, 4, 0).unchanged(&before));
        assert!(!page(1, 0, 9).unchanged(&before));
        assert!(page(4, 0, 40).blank);
        assert!(page(3, 0, 41).blank);
        assert!(!page(4, 0, 41).blank);
    }
}
