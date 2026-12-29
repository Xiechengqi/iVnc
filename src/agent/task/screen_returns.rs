use super::{
    click_point, logical_click_point, similar_pixels, Command, CoordinateSpace, Modifiers,
    MouseButton, Picture, TAB_STRIP_HEIGHT,
};
use std::{
    collections::VecDeque,
    sync::{Arc, OnceLock},
};

const MAX_ATTEMPTS: usize = 8;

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
                a == b && x.abs_diff(*u) <= 6 && y.abs_diff(*v) <= 6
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
    pub(super) fn observe(&mut self, picture: &Picture) -> Option<usize> {
        let now = Arc::new(Screen {
            picture: picture.clone(),
            sample: OnceLock::new(),
        });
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
        let Some(before) = self.current.take() else {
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
