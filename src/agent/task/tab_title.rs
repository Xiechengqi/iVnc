use super::Picture;
use image::{DynamicImage, GenericImageView, Pixel};

// One bit per logical row, so sliding a title across the strip only compares columns.
pub(super) fn marks(image: &DynamicImage, picture: &Picture, scale: f64) -> Vec<u32> {
    let rows: [u32; 24] = std::array::from_fn(|i| ((8.5 + i as f64) * scale) as u32);
    let width = picture.width as f64 / picture.scale;
    if width < 1.0 || image.width() == 0 || rows[23] >= image.height() {
        return Vec::new();
    }
    let scale_x = image.width() as f64 / width;
    (0..width as u32)
        .map(|x| {
            let x = ((x as f64 + 0.5) * scale_x) as u32;
            let column = rows.map(|y| image.get_pixel(x, y).to_luma()[0]);
            // The blank edges follow the background even across a change of active tab.
            let mut edges = [column[0], column[1], column[22], column[23]];
            edges.sort_unstable();
            let background = edges[1].midpoint(edges[2]);
            let mut bits = 0;
            for (i, value) in column.into_iter().enumerate() {
                if value.abs_diff(background) > 60 {
                    bits |= 1 << (8 + i);
                }
            }
            bits
        })
        .collect()
}

pub(super) fn close_buttons(strip: &[u32]) -> impl DoubleEndedIterator<Item = usize> + '_ {
    (60..strip.len().saturating_sub(50)).filter_map(|left| {
        if strip[left] == 0 || strip[left - 8..left].iter().any(|&c| c != 0) {
            return None;
        }
        let width = strip[left..].iter().position(|&c| c == 0)?;
        let end = left + width;
        if !(6..=12).contains(&width) || strip[end..end + 8].iter().any(|&c| c != 0) {
            return None;
        }
        let icon = &strip[left..end];
        // A faded last letter such as N can also look isolated, but has a tall stem.
        if icon.iter().any(|c| c.count_ones() > 8) {
            return None;
        }
        // An isolated × has ink above and below the centre on both sides, unlike +.
        let middle = icon[(width - 1) / 2] | icon[width / 2];
        let arms = (icon[0] | icon[1]) & (icon[width - 2] | icon[width - 1]) & !middle;
        let rows = |top: u32, bottom: u32| (1u32 << bottom) - (1u32 << top);
        (arms & rows(14, 18) != 0 && middle & rows(18, 22) != 0 && arms & rows(22, 26) != 0)
            .then_some(left + (width - 1) / 2)
    })
}

pub(super) fn count(strip: &[u32]) -> Option<usize> {
    // The first × is one tab width from x=17, even when Chrome shrinks the tabs.
    let mut last = 17;
    let mut widths = Vec::new();
    for x in close_buttons(strip) {
        widths.push(x - last);
        last = x;
    }
    widths.sort_unstable();
    let widest = *widths.last()?;
    // One tab can still be growing. A tab without an × would leave a wider gap.
    if !(60..=242).contains(&widest) || widths.get(1).is_some_and(|w| widest - w > 4) {
        return None;
    }

    // Only the + should remain between the last × and the window controls.
    let tail = strip.get(last + 12..strip.len().checked_sub(42)?)?;
    let left = tail.iter().position(|&c| c != 0)?;
    let right = tail.iter().rposition(|&c| c != 0)?;
    let center = 12.0 + (left + right) as f64 / 2.0;
    (right - left < 22 && (center - 36.0).abs() <= 4.0 && !tail[left..=right].contains(&0))
        .then_some(widths.len())
}

// With a single empty tab at the start, all pages can go. If the rightmost
// tab still looks like the empty one, close its neighbour instead.
pub(super) fn rightmost_page(start: &[u32], now: &[u32]) -> Option<usize> {
    let mut buttons = close_buttons(now).rev();
    let last = buttons.next()?;
    if best_match(start, now, last, false).is_some_and(|(_, score)| score >= 0.70) {
        buttons.next()
    } else {
        Some(last)
    }
}

// Both strips must already have a count confirmed by the + button.
pub(super) fn rightmost_extra(start: &[u32], now: &[u32]) -> Option<usize> {
    let mut original = close_buttons(start);
    let mut left = 0;
    let mut extra = None;
    for x in close_buttons(now) {
        let (position, score) = best_match(start, now, x, false)?;
        if score >= 0.70 {
            // Each match must fall in the next original tab, even if a title shifted.
            let right = original.next()?;
            if !(left..right).contains(&position) {
                return None;
            }
            left = right;
        } else if score < 0.66 {
            extra = Some(x);
        } else {
            return None;
        }
    }
    if original.next().is_some() {
        return None;
    }
    extra
}

fn clicked_title(strip: &[u32], x: usize, middle: bool) -> Option<&[u32]> {
    let mut left = 66;
    for close in close_buttons(strip) {
        if x > close + 18 {
            left = close + 34;
            continue;
        }
        if x < 40 || x + 220 < close || (!middle && x.abs_diff(close) > 8) {
            return None;
        }
        let title = strip.get(left.max(close.saturating_sub(186))..close - 14)?;
        return (title.len() >= 30 && title.iter().map(|c| c.count_ones()).sum::<u32>() >= 32)
            .then_some(title);
    }
    None
}

pub(super) fn best_match(
    start: &[u32],
    now: &[u32],
    x: usize,
    middle: bool,
) -> Option<(usize, f32)> {
    if start.len() != now.len() {
        return None;
    }
    let title = clicked_title(now, x, middle)?;
    start
        .get(40..start.len().checked_sub(60)?)?
        .windows(title.len())
        .enumerate()
        .map(|(offset, area)| {
            let mut common = 0;
            let mut all = 0;
            for (a, b) in area.iter().zip(title) {
                common += (a & b).count_ones();
                all += (a | b).count_ones();
            }
            (offset + 40, common as f32 / all as f32)
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
}
