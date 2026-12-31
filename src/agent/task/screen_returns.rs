use super::{
    click_point, decode_picture, logical_click_point, similar_pixels, web_address, Command,
    CommandOutcome, CoordinateSpace, KEY_Return, Modifiers, MouseButton, Picture, Round, TextFocus,
    CTRL_L, SPOT_RADIUS, TAB_STRIP_HEIGHT,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{Arc, OnceLock},
};
use xkbcommon::xkb::keysyms::{KEY_Shift_L as SHIFT_L, KEY_r as LOWER_R, KEY_F5, KEY_R};
use xxhash_rust::xxh64::xxh64;

const MAX_ATTEMPTS: usize = 8;
const FIRM: usize = 4;

pub(super) fn reload(keys: &[u32]) -> bool {
    matches!(
        keys,
        [CTRL_L, LOWER_R | KEY_R | KEY_F5]
            | [CTRL_L, SHIFT_L, LOWER_R | KEY_R]
            | [KEY_F5]
            | [SHIFT_L, KEY_F5]
    )
}

fn same_point((x, y): (u32, u32), (u, v): (u32, u32)) -> bool {
    x.abs_diff(u) <= 6 && y.abs_diff(v) <= 6
}

pub(super) fn address(command: &Command) -> Option<u64> {
    let text = match command {
        Command::Open { address } => address,
        Command::Type { text } => text.trim(),
        _ => return None,
    };
    let url = web_address(text)?;
    Some(xxh64(url.as_str().as_bytes(), 0))
}

pub(super) fn fingerprint(picture: &Picture) -> u64 {
    let size = (u64::from(picture.image_width) << 32) | u64::from(picture.image_height);
    let title = picture
        .scene
        .focused_window_title
        .as_deref()
        .unwrap_or_default();
    xxh64(&picture.jpeg, xxh64(title.as_bytes(), size))
}

// A return to a settled picture counts once per reply, even across different
// actions. Save fingerprints, never pictures, including while awaiting a fetch.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct SameScreen {
    recent: Vec<u64>,
    pending: bool,
    pub(super) rounds: usize,
    points: Vec<(u32, u32)>,
    addresses: Vec<u64>,
    submitted: Option<u64>,
}

impl SameScreen {
    pub(super) fn acted(&mut self, round: &Round, space: CoordinateSpace, picture: &Picture) {
        // A refusal is still a try, even though it sends no input.
        self.pending = round
            .records
            .iter()
            .any(|r| r.outcome == CommandOutcome::SameScreen);
        let mut typed = None;
        for record in round.successful_inputs() {
            let command = &record.command;
            let url = address(command);
            match command {
                Command::Click { .. } => {
                    self.points.extend(click_point(command, space, picture));
                    self.pending = true;
                }
                Command::Key { keysyms } if keysyms.as_slice() == [KEY_Return] => {
                    self.submitted = typed;
                    self.pending = true;
                }
                Command::Key { keysyms } if reload(keysyms) => self.pending = true,
                Command::Open { .. } => {
                    self.submitted = url;
                    self.pending = true;
                }
                Command::Type { text } if text.ends_with('\n') => {
                    self.submitted = url;
                    self.pending |= url.is_some();
                }
                _ => {}
            }
            typed = url;
        }
        if self.pending {
            // Remember only pictures acted on. A look or an unrelated key
            // cannot add a page to a cycle of two errors and a blank page.
            let id = fingerprint(picture);
            self.recent.retain(|old| *old != id);
            self.recent.push(id);
            if self.recent.len() > 3 {
                self.recent.remove(0);
            }
        }
    }

    pub(super) fn firm(&self) -> bool {
        self.rounds >= FIRM
    }

    pub(super) fn blocks_address(&self, command: &Command) -> bool {
        self.firm() && address(command).is_some_and(|url| self.addresses.contains(&url))
    }

    pub(super) fn blocks(&self, command: &Command, space: CoordinateSpace, round: &Round) -> bool {
        if !self.firm() {
            return false;
        }
        match command {
            Command::Click { .. } => round
                .picture
                .as_ref()
                .and_then(|p| click_point(command, space, p))
                .is_some_and(|point| self.points.iter().any(|&old| same_point(old, point))),
            Command::Key { keysyms } => {
                reload(keysyms) || (keysyms.as_slice() == [KEY_Return] && round.input_started == 0)
            }
            _ => self.blocks_address(command),
        }
    }

    fn observe(&mut self, before: Option<&Picture>, now: &Picture) {
        if self.recent.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        if before.is_some_and(|p| p.scene.focused_window_key != now.scene.focused_window_key) {
            *self = Self::default();
            return;
        }
        if !pending
            && before.is_some_and(|p| {
                p.jpeg == now.jpeg && p.scene.focused_window_title == now.scene.focused_window_title
            })
        {
            return;
        }
        let mut known = self.recent.contains(&fingerprint(now));
        if let Some(previous) = before.filter(|p| p.jpeg != now.jpeg) {
            let click = self.points.last().copied().filter(|_| known);
            match difference(previous, now, click) {
                Difference::Caret => known = true,
                Difference::Control => {
                    // A checkbox is progress even if it has only two states.
                    self.recent.clear();
                    known = false;
                }
                Difference::Other => {}
            }
        }
        if !known {
            self.rounds = 0;
            self.points.clear();
            self.addresses.clear();
        } else if pending {
            self.rounds += 1;
        }
        // The address that first opened an error page also leads back to it.
        self.addresses.extend(self.submitted.take());
    }

    pub(super) fn notice(&self, other_site: Option<&str>) -> Option<String> {
        let n = self.rounds;
        if n < 2 {
            return None;
        }
        let unreachable =
            "If the page says the site cannot be reached, it cannot be reached from here";
        let elsewhere = if other_site.is_some() {
            ", in no other app or browser either"
        } else {
            ""
        };
        if self.firm() {
            let warning =
                other_site.map_or_else(String::new, |_| format!(" {unreachable}{elsewhere}."));
            let alternative = other_site.map_or_else(
                || "another site's address".to_owned(),
                |action| format!("{action} for another site"),
            );
            Some(format!("The same screen is back after {n} tries.{warning} Your reply must be {alternative}, a different action elsewhere, or done saying what is missing. Clicks in the same place, reloads and the same address will be skipped."))
        } else {
            let how = other_site.map_or_else(String::new, |action| format!("{action} to "));
            Some(format!("The screen is exactly the same as before your last {n} tries. Trying again will not help. {unreachable}{elsewhere}. If another site can answer the request, {how}open it and name it in your answer. Otherwise write done now and tell the user what the page says. On any other screen, use a different control."))
        }
    }
}

enum Difference {
    Caret,
    Control,
    Other,
}

fn difference(a: &Picture, b: &Picture, click: Option<(u32, u32)>) -> Difference {
    // The encoder is deterministic. A different JPEG is a change unless
    // it is just a blinking caret. Only a possible caret or a return to a
    // previously clicked screen needs a decode.
    let caret = a.scene.text_focus != TextFocus::None && b.scene.text_focus != TextFocus::None;
    if (!caret && click.is_none())
        || (a.image_width, a.image_height) != (b.image_width, b.image_height)
        || a.scene.focused_window_title != b.scene.focused_window_title
        || a.jpeg.len().abs_diff(b.jpeg.len()) > 2048
    {
        return Difference::Other;
    }
    let (Some(a), Some(b)) = (decode_picture(a), decode_picture(b)) else {
        return Difference::Other;
    };
    let (a, b) = (a.into_rgb8(), b.into_rgb8());
    if a.dimensions() != b.dimensions() {
        return Difference::Other;
    }
    // Check every channel without sampling or an area allowance. All
    // differences must fit around one continuous 1–2 px stroke, allowing
    // only low-contrast JPEG ringing in the surrounding 16 px blocks.
    let (mut left, mut top, mut right, mut bottom) = (a.width(), a.height(), 0, 0);
    let (mut x0, mut y0, mut x1, mut y1) = (a.width(), a.height(), 0, 0);
    let mut rows = 0;
    for ((x, y, a), b) in a.enumerate_pixels().zip(b.pixels()) {
        if a == b {
            continue;
        }
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
        if x1 - x0 > 2 * SPOT_RADIUS || y1 - y0 > 64 {
            return Difference::Other;
        }
        if a.0.iter().zip(b.0).any(|(a, b)| a.abs_diff(b) > 32) {
            rows += u32::from(left > right || y != bottom);
            left = left.min(x);
            top = top.min(y);
            right = right.max(x);
            bottom = bottom.max(y);
        }
    }
    if caret
        && (6..=32).contains(&rows)
        && rows == bottom - top + 1
        && right - left <= 1
        && left - x0 <= 16
        && x1 - right <= 16
        && top - y0 <= 16
        && y1 - bottom <= 16
    {
        Difference::Caret
    } else if click.is_some_and(|(x, y)| {
        x0.abs_diff(x).max(x1.abs_diff(x)) <= SPOT_RADIUS
            && y0.abs_diff(y).max(y1.abs_diff(y)) <= SPOT_RADIUS
    }) {
        Difference::Control
    } else {
        Difference::Other
    }
}

enum Action {
    Click(u32, u32, MouseButton),
    Key(u32),
}

impl Action {
    fn new(command: &Command, space: CoordinateSpace, picture: &Picture) -> Option<Self> {
        match command {
            Command::Click {
                x,
                y,
                button,
                count: 1,
                modifiers,
                ..
            } if *modifiers == Modifiers::default() => {
                // Tab-strip clicks and shortcuts belong to the navigation reminders.
                if (logical_click_point(*x, *y, space, picture)?.1 as f64) < TAB_STRIP_HEIGHT {
                    return None;
                }
                let (x, y) = click_point(command, space, picture)?;
                Some(Self::Click(x, y, *button))
            }
            Command::Key { keysyms } if keysyms.len() == 1 => Some(Self::Key(keysyms[0])),
            _ => None,
        }
    }

    fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Click(x, y, a), Self::Click(u, v, b)) => {
                a == b && same_point((*x, *y), (*u, *v))
            }
            (Self::Key(a), Self::Key(b)) => a == b,
            _ => false,
        }
    }
}

// Share the existing JPEG. Only a repeated action needs a comparison, and a
// picture can be both the result of one action and the source of the next.
struct Screen {
    picture: Picture,
    sample: OnceLock<Option<image::RgbImage>>,
}

impl Screen {
    fn pixels(&self) -> Option<&image::RgbImage> {
        self.sample
            .get_or_init(|| {
                let image = super::decode_picture(&self.picture)?.into_rgb8();
                let (w, h) = image.dimensions();
                let step = w.max(h).div_ceil(256);
                Some(image::RgbImage::from_fn(
                    w.div_ceil(step),
                    h.div_ceil(step),
                    |x, y| *image.get_pixel(x * step, y * step),
                ))
            })
            .as_ref()
    }

    fn same(&self, other: &Self) -> Option<bool> {
        let a = &self.picture;
        let b = &other.picture;
        if (a.image_width, a.image_height) != (b.image_width, b.image_height) {
            return None;
        }
        if a.jpeg == b.jpeg {
            return Some(true);
        }
        let (a, b) = (self.pixels()?, other.pixels()?);
        if a.dimensions() != b.dimensions() {
            return None;
        }
        // A caret, checkbox or counter can change a few pixels in several places.
        if similar_pixels(a, b) {
            return Some(true);
        }
        // Allow a moving banner in one narrow band. Changes spread down the
        // screen (e.g. a different list behind the same dialog) still count.
        let width = a.width() as usize * 3;
        let mut rows = a
            .chunks_exact(width)
            .zip(b.chunks_exact(width))
            .enumerate()
            .filter(|(_, (a, b))| !similar_pixels(a, b));
        let first = rows.next();
        Some(match (first, rows.next_back()) {
            (Some((top, _)), Some((bottom, _))) => (bottom - top) * 8 < a.height() as usize,
            _ => true,
        })
    }
}

struct Attempt {
    action: Action,
    before: Arc<Screen>,
    after: Option<Arc<Screen>>,
    changed_twice: bool,
    times: usize,
    notified: bool,
}

impl Attempt {
    fn returned(&self, now: &Arc<Screen>) -> bool {
        let Some(after) = &self.after else {
            return false;
        };
        // The screen can disappear and come back during settling. Otherwise
        // require a visibly different picture in between, even for a successful click.
        (self.changed_twice || !Arc::ptr_eq(after, now))
            && self.before.same(now) == Some(true)
            && (self.changed_twice || self.before.same(after) == Some(false))
    }
}

#[derive(Default)]
pub(super) struct ScreenReturns {
    recent: VecDeque<Attempt>,
    current: Option<Arc<Screen>>,
}

impl ScreenReturns {
    pub(super) fn observe(
        &mut self,
        picture: &Picture,
        same_screen: &mut SameScreen,
        after_read: bool,
    ) -> Option<usize> {
        let now = Arc::new(Screen {
            picture: picture.clone(),
            sample: OnceLock::new(),
        });
        let before = self.current.as_ref().map(|s| &s.picture);
        // Ctrl+Shift+Home can change every pixel. Use the new picture for
        // the next click without counting a return or forgetting prior tries.
        if after_read
            && before.is_some_and(|p| {
                p.scene.focused_window_key == picture.scene.focused_window_key
                    && p.scene.focused_window_title == picture.scene.focused_window_title
            })
        {
            self.current = Some(now);
            return None;
        }
        same_screen.observe(before, picture);
        self.current = Some(Arc::clone(&now));
        if let Some(last) = self.recent.back_mut().filter(|last| last.after.is_none()) {
            // A click can switch between existing windows on a shared desktop.
            let before = &last.before.picture.scene;
            if before.window_count == picture.scene.window_count
                && before.focused_window_key != picture.scene.focused_window_key
            {
                self.recent.pop_back();
            } else {
                last.after = Some(Arc::clone(&now));
            }
        }
        let attempt = self
            .recent
            .iter_mut()
            .rev()
            .find(|a| a.times >= 2 && !a.notified && a.returned(&now))?;
        attempt.notified = true;
        Some(attempt.times)
    }

    pub(super) fn acted(&mut self, command: &Command, space: CoordinateSpace, changed_twice: bool) {
        let Some(before) = self.current.clone() else {
            return;
        };
        let Some(action) = Action::new(command, space, &before.picture) else {
            return;
        };
        let previous = self
            .recent
            .iter()
            .rposition(|a| a.action.matches(&action) && a.returned(&before));
        let times = previous
            .and_then(|i| self.recent.remove(i))
            .map_or(1, |a| a.times + 1);
        if self.recent.len() == MAX_ATTEMPTS {
            self.recent.pop_front();
        }
        self.recent.push_back(Attempt {
            action,
            before,
            after: None,
            changed_twice,
            times,
            notified: false,
        });
    }
}
