//! Desktop observation reusing frames already rendered for the video encoder.
//!
//! The compositor owns frame production. This module only receives ownership of
//! those pixels while a guard is live; analysis, encoding and history stay off
//! the compositor thread.

use smithay::{
    input::pointer::CursorImageStatus,
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource, Weak as WeakResource},
};
use std::{
    collections::{HashMap, VecDeque},
    ops::Range,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Condvar, Mutex, RwLock, Weak,
    },
    thread,
    time::{Duration, Instant},
};
use tokio::sync::watch;

use super::sharp::SharpPicture;

pub const GRID_WIDTH: usize = 96;
pub const GRID_HEIGHT: usize = 60;
const GRID_CELLS: usize = GRID_WIDTH * GRID_HEIGHT;
/// Mean luminance units in a 20x18 cell at 1920x1080. A normal-width typed
/// character changes that mean by several times this value.
const CELL_LUMINANCE_THRESHOLD: f32 = 4.0;
const SMALL_CHANGE_CELLS: usize = 2;
const NOISY_WINDOW: Duration = Duration::from_millis(500);
const NOISY_WINDOWS: u8 = 4;
const NOISY_QUIET: Duration = Duration::from_secs(2);
const BUSY_HISTORY: Duration = Duration::from_secs(3);
const PROCESS_INTERVAL: Duration = Duration::from_millis(33);
const REMEMBERED_FRAMES: usize = 8;
const REMEMBERED_WIDTH: usize = 960;
const FETCH_CACHE_ENTRIES: usize = 8;
/// Three bytes each have to fit in one message of a worker, even as noise.
const EXACT_PIXELS: f64 = 4_000_000.0;
/// Squares of a redrawn desktop, and how much one may differ on average while it
/// still shows the same. Text moved by one pixel differs by about 30.
const REDRAWN_BLOCK: usize = 8;
const REDRAWN_LIMIT: u32 = 16;
const STALENESS_RADIUS: f32 = 24.0;
/// Grey levels a remembered pixel must move before it counts as different.
const STALENESS_PIXEL_DIFF: u8 = 16;
/// Differences covering less than this many square logical pixels are ignored.
const STALENESS_MIN_AREA: f32 = 24.0;
/// A blinking caret differs only within a strip this wide, in logical pixels.
/// Shape is what tells it from a target: the outline of a checkbox covers no
/// more pixels than a caret does, and an average would hide both.
const STALENESS_CARET_WIDTH: f32 = 3.0;
const STALENESS_STRONG_EDGE: i16 = 30;
const STALENESS_MATCH_EDGE: i16 = 10;
/// Three isolated specks give at most 12 edges. Even the sparsest observed
/// tab label had 48, leaving room for smaller targets.
const STALENESS_MIN_EDGES: usize = 16;
/// A dark dialog backdrop can preserve every edge of the covered target.
const STALENESS_MAX_FADE: u8 = 48;

pub(crate) mod uuid_option_serde {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(value: &Option<uuid::Uuid>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(uuid) => serializer.serialize_some(&uuid.to_string()),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<uuid::Uuid>, D::Error>
    where
        D: Deserializer<'de>,
    {
        Option::<String>::deserialize(deserializer)?
            .map(|value| uuid::Uuid::parse_str(&value).map_err(serde::de::Error::custom))
            .transpose()
    }
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub enum TextFocus {
    Unknown,
    #[default]
    None,
    Text,
    Password,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct SceneState {
    pub focused_window_title: Option<String>,
    #[serde(default, with = "uuid_option_serde")]
    pub focused_window_key: Option<uuid::Uuid>,
    pub window_count: usize,
    pub text_focus: TextFocus,
    /// Only advertise a page read for a known, non-terminal app and safe text focus.
    #[serde(default)]
    pub can_read_page: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_shape: Option<String>,
    /// The whole picture has one colour, as before an application first draws.
    #[serde(default)]
    pub blank: bool,
}

impl SceneState {
    pub(crate) fn can_auto_read(&self, close_find: bool) -> bool {
        if !self.can_read_page || self.focused_window_key.is_none() || self.blank {
            return false;
        }
        if close_find {
            self.window_count == 1 && matches!(self.text_focus, TextFocus::Text | TextFocus::None)
        } else {
            self.window_count > 0
                && !matches!(self.text_focus, TextFocus::Text | TextFocus::Password)
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct NormalizedRect {
    pub x1: u16,
    pub y1: u16,
    pub x2: u16,
    pub y2: u16,
}

impl NormalizedRect {
    pub(crate) fn valid(self) -> bool {
        self.x1 < self.x2 && self.y1 < self.y2 && self.x2 <= 1000 && self.y2 <= 1000
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ObserverUpdate {
    pub frame: u64,
    pub width: u32,
    pub height: u32,
    pub scene: SceneState,
    pub last_change_at: Option<Instant>,
    /// Last change outside cells already moving before agent input, even one cell.
    pub last_click_reaction_at: Option<Instant>,
    /// Last such change large enough for the repetition and pause limits.
    pub last_click_effect_at: Option<Instant>,
    pub last_change_small: bool,
    pub last_change_share: f32,
    pub changed_since_fetch: Option<NormalizedRect>,
}

#[derive(Clone, Debug)]
pub struct Picture {
    pub jpeg: Arc<[u8]>,
    pub frame: u64,
    /// Desktop dimensions of the frame the JPEG belongs to.
    pub width: u32,
    pub height: u32,
    /// Desktop pixels per logical pixel.
    pub scale: f64,
    /// Dimensions of the encoded JPEG after cropping and scaling.
    pub image_width: u32,
    pub image_height: u32,
    pub scene: SceneState,
}

pub(crate) fn frame_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale >= 1.0 {
        scale
    } else {
        1.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Staleness {
    Same,
    Changed,
    Unknown,
}

#[derive(Clone, PartialEq)]
struct Grid {
    width: u32,
    height: u32,
    cells: Vec<f32>,
}

impl Grid {
    fn uniform(&self) -> bool {
        let (low, high) = self
            .cells
            .iter()
            .fold((f32::MAX, f32::MIN), |(low, high), cell| {
                (low.min(*cell), high.max(*cell))
            });
        high - low < 1.0
    }
}

#[derive(Clone, Copy, Default)]
struct NoiseState {
    last_window: Option<u64>,
    changed_windows: u8,
    noisy: bool,
    changes: [Option<Instant>; 3],
    busy_before_input: bool,
}

#[derive(Clone, Copy, Default)]
struct CellBounds {
    x1: usize,
    y1: usize,
    x2: usize,
    y2: usize,
    set: bool,
}

impl CellBounds {
    fn add(&mut self, x: usize, y: usize) {
        if self.set {
            self.x1 = self.x1.min(x);
            self.y1 = self.y1.min(y);
            self.x2 = self.x2.max(x);
            self.y2 = self.y2.max(y);
        } else {
            *self = Self {
                x1: x,
                y1: y,
                x2: x,
                y2: y,
                set: true,
            };
        }
    }

    fn full() -> Self {
        Self {
            x1: 0,
            y1: 0,
            x2: GRID_WIDTH - 1,
            y2: GRID_HEIGHT - 1,
            set: true,
        }
    }

    fn normalized(self) -> Option<NormalizedRect> {
        if !self.set {
            return None;
        }
        let edge_start = |cell: usize, cells: usize| (cell * 1000 / cells) as u16;
        let edge_end = |cell: usize, cells: usize| ((cell + 1) * 1000).div_ceil(cells) as u16;
        Some(NormalizedRect {
            x1: edge_start(self.x1, GRID_WIDTH),
            y1: edge_start(self.y1, GRID_HEIGHT),
            x2: edge_end(self.x2, GRID_WIDTH),
            y2: edge_end(self.y2, GRID_HEIGHT),
        })
    }
}

struct FrameAnalysis {
    frame: u64,
    grid: Grid,
    changed_cells: usize,
    changed_since_fetch: Option<NormalizedRect>,
}

struct ChangeDetector {
    next_frame: u64,
    current_frame: u64,
    previous: Option<Grid>,
    previous_pixels: Option<(Arc<Vec<u8>>, f64)>,
    epoch: Option<Instant>,
    noise: Vec<NoiseState>,
    last_change_at: Option<Instant>,
    last_click_reaction_at: Option<Instant>,
    last_click_effect_at: Option<Instant>,
    last_change_small: bool,
    last_change_share: f32,
}

impl ChangeDetector {
    fn new(next_frame: u64) -> Self {
        Self {
            next_frame: next_frame.max(1),
            current_frame: 0,
            previous: None,
            previous_pixels: None,
            epoch: None,
            noise: vec![NoiseState::default(); GRID_CELLS],
            last_change_at: None,
            last_click_reaction_at: None,
            last_click_effect_at: None,
            last_change_small: false,
            last_change_share: 0.0,
        }
    }

    // Freeze the mask before each action. An animation started by the action
    // itself must still be able to register a response.
    fn before_input(&mut self, at: Instant) {
        for cell in &mut self.noise {
            cell.busy_before_input = cell.changes[0]
                .is_some_and(|oldest| at.saturating_duration_since(oldest) <= BUSY_HISTORY);
        }
    }

    fn process(
        &mut self,
        pixels: &Arc<Vec<u8>>,
        width: u32,
        height: u32,
        scale: f64,
        at: Instant,
        reference: Option<&Grid>,
    ) -> Result<FrameAnalysis, String> {
        let grid = reduce_grid(pixels, width, height)?;
        // Numbers follow the exact pixels: something moving inside one cell
        // keeps the cell's mean, but must not be served from the JPEG cache.
        // A remembered frame also fixes the logical size of the click target.
        let mut new_frame = self
            .previous_pixels
            .as_ref()
            .is_none_or(|(old, old_scale)| *old_scale != scale || old != pixels);
        let mut full_change = false;
        let mut changed_cells = 0;
        let mut effect_cells = 0;

        match self.previous.take() {
            None => {
                self.epoch = Some(at);
                self.noise = vec![NoiseState::default(); GRID_CELLS];
                full_change = true;
                new_frame = true;
            }
            Some(previous) if previous.width != width || previous.height != height => {
                self.noise = vec![NoiseState::default(); GRID_CELLS];
                full_change = true;
                new_frame = true;
            }
            Some(previous) => {
                for index in 0..GRID_CELLS {
                    let changed = (grid.cells[index] - previous.cells[index]).abs()
                        > CELL_LUMINANCE_THRESHOLD;
                    if self.note_cell(index, changed, at) {
                        changed_cells += 1;
                        if !self.noise[index].busy_before_input {
                            effect_cells += 1;
                        }
                    }
                }
            }
        }

        if full_change || effect_cells > 0 {
            self.last_click_reaction_at = Some(at);
        }
        if full_change || effect_cells > SMALL_CHANGE_CELLS {
            self.last_click_effect_at = Some(at);
        }
        if full_change {
            changed_cells = GRID_CELLS;
            self.last_change_at = Some(at);
            self.last_change_small = false;
            self.last_change_share = 1.0;
        } else if changed_cells > 0 {
            self.last_change_at = Some(at);
            self.last_change_small = changed_cells <= SMALL_CHANGE_CELLS;
            self.last_change_share = changed_cells as f32 / GRID_CELLS as f32;
        }

        if new_frame {
            self.current_frame = self.next_frame;
            self.next_frame += 1;
        }
        self.previous = Some(grid.clone());
        self.previous_pixels = Some((Arc::clone(pixels), scale));

        let changed_since_fetch = if full_change {
            CellBounds::full().normalized()
        } else {
            bbox_since_reference(&grid, reference, &self.noise)
        };

        Ok(FrameAnalysis {
            frame: self.current_frame,
            grid,
            changed_cells,
            changed_since_fetch,
        })
    }

    fn note_cell(&mut self, index: usize, changed: bool, at: Instant) -> bool {
        let state = &mut self.noise[index];
        if state.noisy
            && state.changes[2]
                .is_some_and(|last| at.saturating_duration_since(last) >= NOISY_QUIET)
        {
            state.noisy = false;
            state.last_window = None;
            state.changed_windows = 0;
        }
        if !changed {
            return false;
        }
        state.changes.rotate_left(1);
        state.changes[2] = Some(at);
        if state.noisy {
            return false;
        }

        let epoch = self.epoch.unwrap_or(at);
        let window =
            (at.saturating_duration_since(epoch).as_millis() / NOISY_WINDOW.as_millis()) as u64;
        match state.last_window {
            Some(last) if last == window => {}
            Some(last) if window == last + 1 => {
                state.changed_windows = state.changed_windows.saturating_add(1)
            }
            _ => state.changed_windows = 1,
        }
        state.last_window = Some(window);
        if state.changed_windows >= NOISY_WINDOWS {
            state.noisy = true;
            return false;
        }
        true
    }
}

fn bbox_since_reference(
    grid: &Grid,
    reference: Option<&Grid>,
    noise: &[NoiseState],
) -> Option<NormalizedRect> {
    let Some(reference) = reference else {
        return CellBounds::full().normalized();
    };
    if reference.width != grid.width || reference.height != grid.height {
        return CellBounds::full().normalized();
    }
    let mut bounds = CellBounds::default();
    for index in 0..GRID_CELLS {
        if noise[index].noisy {
            continue;
        }
        if (grid.cells[index] - reference.cells[index]).abs() > CELL_LUMINANCE_THRESHOLD {
            bounds.add(index % GRID_WIDTH, index / GRID_WIDTH);
        }
    }
    bounds.normalized()
}

fn luminance(xrgb: &[u8]) -> u64 {
    u64::from(xrgb[0]) * 29 + u64::from(xrgb[1]) * 150 + u64::from(xrgb[2]) * 77
}

fn reduce_grid(pixels: &[u8], width: u32, height: u32) -> Result<Grid, String> {
    let width_len = width as usize;
    let height_len = height as usize;
    let expected = width_len
        .checked_mul(height_len)
        .and_then(|pixels_len| pixels_len.checked_mul(4))
        .ok_or_else(|| "frame dimensions overflow".to_string())?;
    if width == 0 || height == 0 || pixels.len() != expected {
        return Err("unexpected frame size".into());
    }

    let x_cells: Vec<usize> = (0..width_len).map(|x| x * GRID_WIDTH / width_len).collect();
    let mut sums = vec![0u64; GRID_CELLS];
    let mut counts = vec![0u32; GRID_CELLS];
    for y in 0..height_len {
        let gy = y * GRID_HEIGHT / height_len;
        let row = &pixels[y * width_len * 4..(y + 1) * width_len * 4];
        for (x, pixel) in row.as_chunks::<4>().0.iter().enumerate() {
            let index = gy * GRID_WIDTH + x_cells[x];
            // The coefficients sum to 256; division happens with the mean, so
            // unchanged input produces exactly the same grid every time.
            sums[index] += luminance(pixel);
            counts[index] += 1;
        }
    }
    let cells = sums
        .iter()
        .zip(&counts)
        .map(|(sum, count)| {
            if *count == 0 {
                0.0
            } else {
                (*sum as f32) / (*count as f32 * 256.0)
            }
        })
        .collect();
    Ok(Grid {
        width,
        height,
        cells,
    })
}

struct FrameInput {
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    scale: f64,
    scene: SceneState,
    at: Instant,
}

#[derive(Clone)]
struct FrameSnapshot {
    frame: u64,
    width: u32,
    height: u32,
    scale: f64,
    scene: SceneState,
    pixels: Arc<Vec<u8>>,
    grid: Arc<Grid>,
}

struct Control {
    slot: Option<FrameInput>,
    input_at: Option<Instant>,
    /// What the next frame is compared with instead of the previous one.
    redrawn: Option<Grid>,
    detector: Option<ChangeDetector>,
    shutdown: bool,
    running: bool,
    taken_generation: u64,
    processed_generation: u64,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            slot: None,
            input_at: None,
            redrawn: None,
            detector: None,
            shutdown: true,
            running: false,
            taken_generation: 0,
            processed_generation: 0,
        }
    }
}

#[derive(Default)]
struct FetchCache {
    entries: HashMap<FetchKey, Arc<[u8]>>,
    order: VecDeque<FetchKey>,
}

impl FetchCache {
    fn get(&mut self, key: FetchKey) -> Option<Arc<[u8]>> {
        let bytes = self.entries.get(&key).cloned()?;
        if let Some(index) = self.order.iter().position(|entry| *entry == key) {
            if let Some(key) = self.order.remove(index) {
                self.order.push_back(key);
            }
        }
        Some(bytes)
    }

    fn insert(&mut self, key: FetchKey, bytes: Arc<[u8]>) {
        if self.entries.insert(key, bytes).is_some() {
            if let Some(index) = self.order.iter().position(|entry| *entry == key) {
                self.order.remove(index);
            }
        }
        self.order.push_back(key);
        while self.order.len() > FETCH_CACHE_ENTRIES {
            if let Some(old) = self.order.pop_front() {
                self.entries.remove(&old);
            }
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct FetchKey {
    frame: u64,
    max_side: u32,
    region: Option<NormalizedRect>,
}

#[derive(Clone)]
struct RememberedFrame {
    width: u32,
    height: u32,
    scale: f64,
    copy_width: usize,
    copy_height: usize,
    pixels: Vec<u8>,
}

#[derive(Default)]
struct RememberedFrames {
    frames: HashMap<u64, Arc<RememberedFrame>>,
    order: VecDeque<u64>,
}

impl RememberedFrames {
    fn get(&self, frame: u64) -> Option<Arc<RememberedFrame>> {
        self.frames.get(&frame).cloned()
    }

    fn insert(&mut self, frame: u64, remembered: RememberedFrame) {
        if self.frames.contains_key(&frame) {
            return;
        }
        self.frames.insert(frame, Arc::new(remembered));
        self.order.push_back(frame);
        while self.order.len() > REMEMBERED_FRAMES {
            if let Some(old) = self.order.pop_front() {
                self.frames.remove(&old);
            }
        }
    }

    /// What looked like `before` now looks like `after`.
    fn redrawn(&mut self, before: &FrameSnapshot, after: &[u8]) {
        for frame in self.frames.values_mut() {
            if (frame.width, frame.height) != (before.width, before.height) {
                continue;
            }
            let frame = Arc::make_mut(frame);
            let sample = |pixels, cx, cy| {
                sample_gray_cell(
                    pixels,
                    before.width as usize,
                    before.height as usize,
                    frame.copy_width,
                    frame.copy_height,
                    cx,
                    cy,
                )
            };
            for (i, pixel) in frame.pixels.iter_mut().enumerate() {
                let (cx, cy) = (i % frame.copy_width, i / frame.copy_width);
                let old = sample(&before.pixels, cx, cy);
                if pixel.abs_diff(old) <= STALENESS_PIXEL_DIFF {
                    let new = sample(after, cx, cy);
                    if new != old {
                        *pixel = new;
                    }
                }
            }
        }
    }

    fn clear(&mut self) {
        self.frames.clear();
        self.order.clear();
    }
}

pub struct Observer {
    active: AtomicUsize,
    app_window: Mutex<Option<WeakResource<WlSurface>>>,
    control: Mutex<Control>,
    frame_cv: Condvar,
    stop_cv: Condvar,
    processed_cv: Condvar,
    latest: RwLock<Option<FrameSnapshot>>,
    updates: watch::Sender<ObserverUpdate>,
    reference_grid: Mutex<Option<Grid>>,
    fetch_cache: Mutex<FetchCache>,
    remembered: Mutex<RememberedFrames>,
}

impl Default for Observer {
    fn default() -> Self {
        Self::new()
    }
}

impl Observer {
    pub fn new() -> Self {
        let (updates, _) = watch::channel(ObserverUpdate::default());
        Self {
            active: AtomicUsize::new(0),
            app_window: Mutex::default(),
            control: Mutex::new(Control::default()),
            frame_cv: Condvar::new(),
            stop_cv: Condvar::new(),
            processed_cv: Condvar::new(),
            latest: RwLock::new(None),
            updates,
            reference_grid: Mutex::new(None),
            fetch_cache: Mutex::new(FetchCache::default()),
            remembered: Mutex::new(RememberedFrames::default()),
        }
    }

    pub fn observe(self: &Arc<Self>) -> ObserverGuard {
        // The count and the worker's shutdown flag change together under the
        // lock; otherwise a guard being dropped could stop the worker that a
        // concurrent `observe` has just started.
        let mut control = self.control.lock().unwrap();
        if self.active.fetch_add(1, Ordering::AcqRel) == 0 {
            self.start_worker(&mut control);
        }
        drop(control);
        ObserverGuard {
            observer: Arc::clone(self),
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire) != 0
    }

    // The taskbar has a stable order, not the stacking order. Keep only a weak
    // reference so title changes are visible even without a new frame.
    pub fn update_app_window(&self, compositor: &super::Compositor, focus: Option<&WlSurface>) {
        let window = focus
            .map(|surface| compositor.toplevel_surface(surface).downgrade())
            .or_else(|| {
                let top = compositor.space.elements().next_back()?.toplevel()?;
                Some(top.wl_surface().downgrade())
            });
        *self.app_window.lock().unwrap() = window;
    }

    pub fn app_window_title(&self) -> Option<String> {
        let window = self.app_window.lock().ok()?.clone()?;
        window_info(&window.upgrade().ok()?)?.0
    }

    pub fn subscribe(&self) -> watch::Receiver<ObserverUpdate> {
        self.updates.subscribe()
    }

    pub(super) fn before_input(&self, at: Instant) {
        self.control.lock().unwrap().input_at = Some(at);
    }

    pub fn push(
        &self,
        pixels: Vec<u8>,
        width: u32,
        height: u32,
        scale: f64,
        scene: SceneState,
        at: Instant,
    ) {
        if !self.is_active() {
            return;
        }
        let input = FrameInput {
            pixels,
            width,
            height,
            scale: frame_scale(scale),
            scene,
            at,
        };
        let replaced = {
            let mut control = self.control.lock().unwrap();
            std::mem::replace(&mut control.slot, Some(input))
        };
        drop(replaced);
        self.frame_cv.notify_one();
    }

    /// The window drew its content anew for another density and back. Some images
    /// may come from another file now. What still looks the same must count
    /// neither as a change nor as a reason to refuse a click.
    pub fn redrawn(&self, pixels: &[u8]) {
        let Some(before) = self.latest.read().unwrap().clone() else {
            return;
        };
        if pixels.len() != before.pixels.len() {
            return;
        }
        let (width, height) = (before.width as usize, before.height as usize);
        let mut after = Vec::new();
        for top in (0..height).step_by(REDRAWN_BLOCK) {
            for left in (0..width).step_by(REDRAWN_BLOCK) {
                let side = REDRAWN_BLOCK.min(width - left);
                let rows = (top..height.min(top + REDRAWN_BLOCK)).map(|y| {
                    let start = (y * width + left) * 4;
                    start..start + side * 4
                });
                let differ: u32 = rows
                    .clone()
                    .flatten()
                    .map(|i| u32::from(before.pixels[i].abs_diff(pixels[i])))
                    .sum();
                // Three of four bytes are colours.
                if differ > 0 && differ <= REDRAWN_LIMIT * 3 * (side * rows.len()) as u32 {
                    if after.is_empty() {
                        after.clone_from(&before.pixels);
                    }
                    rows.for_each(|row| after[row.clone()].copy_from_slice(&pixels[row]));
                }
            }
        }
        if after.is_empty() {
            return;
        }
        let Ok(grid) = reduce_grid(&after, before.width, before.height) else {
            return;
        };
        self.remembered.lock().unwrap().redrawn(&before, &after);
        if let Some(reference) = &mut *self.reference_grid.lock().unwrap() {
            if (reference.width, reference.height) == (grid.width, grid.height) {
                for (i, cell) in reference.cells.iter_mut().enumerate() {
                    *cell += grid.cells[i] - before.grid.cells[i];
                }
            }
        }
        if let Some(latest) = &mut *self.latest.write().unwrap() {
            latest.pixels = Arc::new(after);
            latest.grid = Arc::new(grid.clone());
        }
        self.control.lock().unwrap().redrawn = Some(grid);
    }

    /// CPU-bound encoding; callers on async threads must use a blocking thread.
    pub fn fetch(&self, max_side: u32, region: Option<NormalizedRect>) -> Result<Picture, String> {
        if max_side == 0 {
            return Err("max_side must be positive".into());
        }
        if region.is_some_and(|region| !region.valid()) {
            return Err("invalid region".into());
        }
        let frame = self
            .latest
            .read()
            .unwrap()
            .clone()
            .ok_or_else(|| "no observed frame".to_string())?;
        let key = FetchKey {
            frame: frame.frame,
            max_side,
            region,
        };
        if let Some(jpeg) = self.fetch_cache.lock().unwrap().get(key) {
            return self.picture(frame, jpeg, max_side, region);
        }

        // Before the slow part, so that `redrawn` can't come in between.
        if region.is_none() {
            self.remember_full_frame(&frame);
            *self.reference_grid.lock().unwrap() = Some((*frame.grid).clone());
        }
        let (jpeg, image_width, image_height) =
            encode_picture(&frame.pixels, frame.width, frame.height, max_side, region)?;
        let jpeg: Arc<[u8]> = Arc::from(jpeg);
        self.fetch_cache
            .lock()
            .unwrap()
            .insert(key, Arc::clone(&jpeg));
        Ok(Picture {
            jpeg,
            frame: frame.frame,
            width: frame.width,
            height: frame.height,
            scale: frame.scale,
            image_width,
            image_height,
            scene: frame.scene,
        })
    }

    /// A region without encoding loss, for a kept picture: from `sharp` at its
    /// higher density, otherwise as the desktop shows it. The `jpeg` field
    /// holds a PNG. Costs CPU time like `fetch`.
    pub fn exact(
        &self,
        region: NormalizedRect,
        sharp: Option<&SharpPicture>,
    ) -> Result<Picture, String> {
        let frame = self
            .latest
            .read()
            .unwrap()
            .clone()
            .ok_or_else(|| "no observed frame".to_string())?;
        let (pixels, width, height, factor) = match sharp {
            Some(s) => (&s.pixels, s.width, s.height, super::sharp::FACTOR),
            None => (&*frame.pixels, frame.width, frame.height, 1),
        };
        let (x, y, w, h) = pixel_region(width, height, Some(region))?;
        let f = factor as usize;
        let mut image = crop_rgb(
            pixels,
            width as usize * f,
            x * f,
            y * f,
            w as usize * f,
            h as usize * f,
        );
        let size = f64::from(image.width()) * f64::from(image.height());
        if size > EXACT_PIXELS {
            let fit = (EXACT_PIXELS / size).sqrt();
            let side = |n: u32| ((f64::from(n) * fit) as u32).max(1);
            image = resize_rgb_smooth(&image, side(image.width()), side(image.height()));
        }
        let mut png = Vec::new();
        image
            .write_with_encoder(image::codecs::png::PngEncoder::new(&mut png))
            .map_err(|e| e.to_string())?;
        Ok(Picture {
            jpeg: png.into(),
            frame: frame.frame,
            width,
            height,
            scale: frame.scale,
            image_width: image.width(),
            image_height: image.height(),
            scene: frame.scene,
        })
    }

    pub fn changed_near(
        &self,
        frame: u64,
        x: u32,
        y: u32,
        current: &[u8],
        (width, height): (u32, u32),
        allow_line_change: bool,
    ) -> Staleness {
        let Some(remembered) = self.remembered.lock().unwrap().get(frame) else {
            return Staleness::Unknown;
        };
        if remembered.width != width || remembered.height != height || x >= width || y >= height {
            return Staleness::Unknown;
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4));
        if expected != Some(current.len()) {
            return Staleness::Unknown;
        }

        let scale = remembered.scale as f32;
        let radius = (STALENESS_RADIUS * scale).round() as u32;
        let diameter = radius.saturating_mul(2);
        let left = if width <= diameter {
            0
        } else {
            x.saturating_sub(radius).min(width - diameter)
        } as usize;
        let right = (left + diameter as usize).min(width as usize);
        let top = if height <= diameter {
            0
        } else {
            y.saturating_sub(radius).min(height - diameter)
        } as usize;
        let bottom = (top + diameter as usize).min(height as usize);
        if left >= right || top >= bottom {
            return Staleness::Unknown;
        }

        let copy_width = remembered.copy_width;
        let copy_height = remembered.copy_height;
        let x1 = copy_axis_start(left, width as usize, copy_width);
        let x2 = copy_axis_end(right, width as usize, copy_width);
        let y1 = copy_axis_start(top, height as usize, copy_height);
        let y2 = copy_axis_end(bottom, height as usize, copy_height);
        if x1 >= x2 || y1 >= y2 {
            return Staleness::Unknown;
        }
        let sample = |cx, cy| {
            let before = remembered.pixels[cy * copy_width + cx];
            let now = sample_gray_cell(
                current,
                width as usize,
                height as usize,
                copy_width,
                copy_height,
                cx,
                cy,
            );
            (before, now)
        };
        let differs = |cx, cy| {
            let (before, now) = sample(cx, cy);
            before.abs_diff(now) > STALENESS_PIXEL_DIFF
        };
        let mut changed = 0u32;
        let (mut first_x, mut last_x) = (usize::MAX, 0);
        for cy in y1..y2 {
            for cx in x1..x2 {
                if differs(cx, cy) {
                    changed += 1;
                    first_x = first_x.min(cx);
                    last_x = last_x.max(cx);
                }
            }
        }
        if changed == 0 {
            return Staleness::Same;
        }
        let sample_width = width as f32 / copy_width as f32;
        let sample_height = height as f32 / copy_height as f32;
        let area = changed as f32 * sample_width * sample_height;
        let strip = (last_x - first_x + 1) as f32 * sample_width;
        // Unaligned, a strip touches up to one extra sample on each side.
        let caret_strip = STALENESS_CARET_WIDTH * scale + 2.0 * sample_width;
        if area < STALENESS_MIN_AREA * scale * scale
            || strip <= caret_strip
            || is_hover_fade(x1..x2, y1..y2, sample)
            || (allow_line_change && stable_surroundings(&remembered, x, y, differs))
        {
            Staleness::Same
        } else {
            Staleness::Changed
        }
    }

    fn picture(
        &self,
        frame: FrameSnapshot,
        jpeg: Arc<[u8]>,
        max_side: u32,
        region: Option<NormalizedRect>,
    ) -> Result<Picture, String> {
        let (_, _, crop_width, crop_height) = pixel_region(frame.width, frame.height, region)?;
        let (image_width, image_height) = encoded_size(
            frame.width,
            frame.height,
            crop_width,
            crop_height,
            max_side,
            region,
        )
        .ok_or_else(|| "invalid frame size".to_string())?;
        Ok(Picture {
            jpeg,
            frame: frame.frame,
            width: frame.width,
            height: frame.height,
            scale: frame.scale,
            image_width,
            image_height,
            scene: frame.scene,
        })
    }

    fn remember_full_frame(&self, frame: &FrameSnapshot) {
        if self
            .remembered
            .lock()
            .unwrap()
            .frames
            .contains_key(&frame.frame)
        {
            return;
        }
        let copy_width = REMEMBERED_WIDTH;
        let copy_height = ((frame.height as u64 * copy_width as u64 + frame.width as u64 / 2)
            / frame.width as u64)
            .max(1) as usize;
        let mut copy = Vec::with_capacity(copy_width * copy_height);
        for cy in 0..copy_height {
            for cx in 0..copy_width {
                copy.push(sample_gray_cell(
                    &frame.pixels,
                    frame.width as usize,
                    frame.height as usize,
                    copy_width,
                    copy_height,
                    cx,
                    cy,
                ));
            }
        }
        self.remembered.lock().unwrap().insert(
            frame.frame,
            RememberedFrame {
                width: frame.width,
                height: frame.height,
                scale: frame.scale,
                copy_width,
                copy_height,
                pixels: copy,
            },
        );
    }

    fn start_worker(self: &Arc<Self>, control: &mut Control) {
        control.shutdown = false;
        if control.running {
            self.frame_cv.notify_all();
            self.stop_cv.notify_all();
            return;
        }
        control.running = true;
        let weak = Arc::downgrade(self);
        if let Err(error) = thread::Builder::new()
            .name("desktop-observer".into())
            .spawn(move || worker_main(weak))
        {
            control.running = false;
            control.shutdown = true;
            log::warn!("Failed to start desktop observer: {error}");
        }
    }

    fn process_input(&self, detector: &mut ChangeDetector, input: FrameInput) {
        let FrameInput {
            pixels,
            width,
            height,
            scale,
            mut scene,
            at,
        } = input;
        let pixels = Arc::new(pixels);
        let reference = self.reference_grid.lock().unwrap().clone();
        let analysis = match detector.process(&pixels, width, height, scale, at, reference.as_ref())
        {
            Ok(analysis) => analysis,
            Err(error) => {
                log::warn!("Dropping invalid observed frame: {error}");
                return;
            }
        };
        if reference.is_none() {
            *self.reference_grid.lock().unwrap() = Some(analysis.grid.clone());
        }
        let (last_change_at, last_change_small, last_change_share) = if analysis.changed_cells > 0 {
            (
                Some(at),
                analysis.changed_cells <= SMALL_CHANGE_CELLS,
                analysis.changed_cells as f32 / GRID_CELLS as f32,
            )
        } else {
            (
                detector.last_change_at,
                detector.last_change_small,
                detector.last_change_share,
            )
        };
        scene.blank = analysis.grid.uniform();
        let grid = Arc::new(analysis.grid);
        let snapshot = FrameSnapshot {
            frame: analysis.frame,
            width,
            height,
            scale,
            scene,
            pixels,
            grid,
        };
        let update = ObserverUpdate {
            frame: analysis.frame,
            width,
            height,
            scene: snapshot.scene.clone(),
            last_change_at,
            last_click_reaction_at: detector.last_click_reaction_at,
            last_click_effect_at: detector.last_click_effect_at,
            last_change_small,
            last_change_share,
            changed_since_fetch: analysis.changed_since_fetch,
        };
        let old = self.latest.write().unwrap().replace(snapshot);
        drop(old);
        self.updates.send_replace(update);
        let mut control = self.control.lock().unwrap();
        control.processed_generation += 1;
        self.processed_cv.notify_all();
    }

    fn stop_inside_control_lock(&self, control: &mut Control) {
        control.slot = None;
        control.input_at = None;
        control.redrawn = None;
        self.latest.write().unwrap().take();
        self.reference_grid.lock().unwrap().take();
        self.fetch_cache.lock().unwrap().clear();
        self.remembered.lock().unwrap().clear();
        self.updates.send_replace(ObserverUpdate::default());
        control.running = false;
        self.frame_cv.notify_all();
        self.stop_cv.notify_all();
        self.processed_cv.notify_all();
    }

    #[cfg(test)]
    fn wait_taken(&self, generation: u64) {
        let mut control = self.control.lock().unwrap();
        while control.taken_generation < generation {
            control = self.frame_cv.wait(control).unwrap();
        }
    }

    #[cfg(test)]
    pub(super) fn wait_processed(&self, generation: u64) {
        let mut control = self.control.lock().unwrap();
        while control.processed_generation < generation {
            control = self.processed_cv.wait(control).unwrap();
        }
    }

    #[cfg(test)]
    fn wait_worker_stopped(&self) {
        let mut control = self.control.lock().unwrap();
        while control.running {
            control = self.stop_cv.wait(control).unwrap();
        }
    }
}

pub struct ObserverGuard {
    observer: Arc<Observer>,
}

impl Drop for ObserverGuard {
    fn drop(&mut self) {
        let mut control = self.observer.control.lock().unwrap();
        if self.observer.active.fetch_sub(1, Ordering::AcqRel) == 1 {
            control.shutdown = true;
            self.observer.frame_cv.notify_all();
            self.observer.stop_cv.notify_all();
        }
    }
}

fn worker_main(weak: Weak<Observer>) {
    let Some(observer) = weak.upgrade() else {
        return;
    };
    let mut detector = observer
        .control
        .lock()
        .unwrap()
        .detector
        .take()
        .unwrap_or_else(|| ChangeDetector::new(1));
    loop {
        let (input, input_at, redrawn) = {
            let mut control = observer.control.lock().unwrap();
            loop {
                if control.shutdown {
                    // Drop the frame but keep the comparison grid and motion
                    // history. Reacquiring the lease is not itself a reaction.
                    if let Some(at) = control.input_at.take() {
                        detector.before_input(at);
                    }
                    detector.previous_pixels = None;
                    control.detector = Some(detector);
                    observer.stop_inside_control_lock(&mut control);
                    return;
                }
                if let Some(input) = control.slot.take() {
                    control.taken_generation += 1;
                    observer.frame_cv.notify_all();
                    let input_at = control.input_at.take_if(|at| *at <= input.at);
                    break (input, input_at, control.redrawn.take());
                }
                control = observer.frame_cv.wait(control).unwrap();
            }
        };
        let started = Instant::now();
        if let Some(at) = input_at {
            detector.before_input(at);
        }
        if redrawn.is_some() {
            detector.previous = redrawn;
        }
        observer.process_input(&mut detector, input);
        if let Some(remaining) = PROCESS_INTERVAL.checked_sub(started.elapsed()) {
            let control = observer.control.lock().unwrap();
            if !control.shutdown {
                let _ = observer.stop_cv.wait_timeout(control, remaining).unwrap();
            }
        }
    }
}

fn window_info(surface: &WlSurface) -> Option<(Option<String>, bool)> {
    smithay::wayland::compositor::with_states(surface, |states| {
        let data = states
            .data_map
            .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()?
            .lock()
            .ok()?;
        Some((
            data.title.clone(),
            super::agent_seat::readall_app(data.app_id.as_deref()),
        ))
    })
}

fn cursor_shape(status: &CursorImageStatus) -> Option<String> {
    match status {
        CursorImageStatus::Named(icon) => Some(icon.name().into()),
        _ => None,
    }
}

impl super::Compositor {
    pub fn observer_scene(&self) -> SceneState {
        let focused = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus());
        let focused_window = focused
            .as_ref()
            .map(|surface| self.toplevel_surface(surface));
        let focused_window_key = focused_window
            .as_ref()
            .and_then(|surface| self.window_keys.get(&surface.id()).copied());
        let (focused_window_title, readable_app) = focused_window
            .as_ref()
            .and_then(window_info)
            .unwrap_or_default();
        let window_count = self
            .window_registry
            .iter()
            .filter(|surface| self.window_for_surface(surface).is_some())
            .count();
        let text_focus = self.text_input.focus_state();
        let readable_focus = match self.text_input.read_focus() {
            super::text_input::ReadFocus::Blocked => false,
            // A newly enabled field can still be waiting for its first commit.
            super::text_input::ReadFocus::Field(_) => text_focus == TextFocus::Text,
            super::text_input::ReadFocus::Page => true,
        };
        SceneState {
            focused_window_title,
            focused_window_key,
            window_count,
            text_focus,
            can_read_page: readable_app
                && readable_focus
                && !focused_window.is_some_and(|s| self.dialog_surfaces.contains(&s.id())),
            cursor_shape: cursor_shape(&self.cursor_status),
            blank: false,
        }
    }
}

fn normalized_axis(start: u16, end: u16, extent: u32) -> (usize, usize) {
    let extent = u64::from(extent);
    let first = u64::from(start) * extent / 1000;
    let last = (u64::from(end) * extent).div_ceil(1000);
    (first as usize, last.max(first + 1).min(extent) as usize)
}

pub(crate) fn pixel_region(
    width: u32,
    height: u32,
    region: Option<NormalizedRect>,
) -> Result<(usize, usize, u32, u32), String> {
    let Some(region) = region else {
        return Ok((0, 0, width, height));
    };
    if !region.valid() {
        return Err("invalid region".into());
    }
    let (x1, x2) = normalized_axis(region.x1, region.x2, width);
    let (y1, y2) = normalized_axis(region.y1, region.y2, height);
    Ok((x1, y1, (x2 - x1) as u32, (y2 - y1) as u32))
}

fn encoded_size(
    frame_width: u32,
    frame_height: u32,
    crop_width: u32,
    crop_height: u32,
    max_side: u32,
    region: Option<NormalizedRect>,
) -> Option<(u32, u32)> {
    if region.is_none() {
        let (width, height, _) = crate::web::window_preview::fit(
            crop_width as i32,
            crop_height as i32,
            max_side,
            max_side,
        )?;
        return Some((width, height));
    }
    zoom_size(frame_width, frame_height, crop_width, crop_height, max_side)
}

/// Output size of a zoom crop. The size of the crop in the full picture is the
/// base of the at-most-four-times enlargement; the physical crop is the input,
/// so interface scaling and the full-picture reduction contribute real pixels
/// before interpolation. The result stays within the full picture's longest
/// side and pixel count unless those limits are already exceeded today.
fn zoom_size(
    frame_width: u32,
    frame_height: u32,
    crop_width: u32,
    crop_height: u32,
    max_side: u32,
) -> Option<(u32, u32)> {
    let (full_width, full_height, full_scale) = crate::web::window_preview::fit(
        frame_width as i32,
        frame_height as i32,
        max_side,
        max_side,
    )?;
    let (today_width, today_height, today_scale) =
        crate::web::window_preview::fit(crop_width as i32, crop_height as i32, max_side, max_side)?;
    let shown_width = crop_width as f64 * full_scale;
    let shown_height = crop_height as f64 * full_scale;
    if shown_width <= 0.0 || shown_height <= 0.0 {
        return None;
    }
    let full_pixels = f64::from(full_width) * f64::from(full_height);
    let magnification = 4.0_f64
        .min(max_side as f64 / shown_width.max(shown_height))
        .min((full_pixels / (shown_width * shown_height)).sqrt());
    let output_scale = magnification * full_scale;
    if output_scale <= today_scale {
        return Some((today_width, today_height));
    }
    let width = (crop_width as f64 * output_scale + 1e-9).floor() as u32;
    let height = (crop_height as f64 * output_scale + 1e-9).floor() as u32;
    Some((width.max(1), height.max(1)))
}

fn encode_picture(
    pixels: &[u8],
    width: u32,
    height: u32,
    max_side: u32,
    region: Option<NormalizedRect>,
) -> Result<(Vec<u8>, u32, u32), String> {
    let (crop_x, crop_y, crop_width, crop_height) = pixel_region(width, height, region)?;
    let (out_width, out_height) =
        encoded_size(width, height, crop_width, crop_height, max_side, region)
            .ok_or_else(|| "invalid frame size".to_string())?;
    if region.is_some() && (out_width, out_height) != (crop_width, crop_height) {
        let input = crop_rgb(
            pixels,
            width as usize,
            crop_x,
            crop_y,
            crop_width as usize,
            crop_height as usize,
        );
        let resized = resize_rgb_smooth(&input, out_width, out_height);
        let jpeg = encode_rgb_jpeg(out_width, out_height, resized.as_raw(), 80)?;
        return Ok((jpeg, out_width, out_height));
    }
    let scaled;
    let encoded_input = if crop_x == 0
        && crop_y == 0
        && crop_width == width
        && crop_height == height
        && out_width == width
        && out_height == height
    {
        pixels
    } else {
        scaled = resize_xrgb_box(
            pixels,
            width as usize,
            crop_x,
            crop_y,
            crop_width as usize,
            crop_height as usize,
            out_width as usize,
            out_height as usize,
        );
        &scaled
    };
    let jpeg = crate::web::window_preview::encode_jpeg_with_quality(
        out_width,
        out_height,
        encoded_input,
        80,
    )?;
    Ok((jpeg, out_width, out_height))
}

fn crop_rgb(
    pixels: &[u8],
    source_stride: usize,
    crop_x: usize,
    crop_y: usize,
    crop_width: usize,
    crop_height: usize,
) -> image::RgbImage {
    let mut out = Vec::with_capacity(crop_width * crop_height * 3);
    for y in crop_y..crop_y + crop_height {
        let row = y * source_stride * 4;
        for x in crop_x..crop_x + crop_width {
            let offset = row + x * 4;
            out.extend_from_slice(&[pixels[offset + 2], pixels[offset + 1], pixels[offset]]);
        }
    }
    image::RgbImage::from_raw(crop_width as u32, crop_height as u32, out)
        .expect("crop dimensions match the buffer")
}

fn encode_rgb_jpeg(width: u32, height: u32, rgb: &[u8], quality: u8) -> Result<Vec<u8>, String> {
    let pixels = (width as usize) * (height as usize);
    if width == 0 || height == 0 || rgb.len() != pixels * 3 {
        return Err("unexpected frame size".into());
    }
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode(rgb, width, height, image::ExtendedColorType::Rgb8)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

// Leave room in i16 for an exact 1.0 and for edge taps that exceed 1.0.
const RESIZE_COEFFICIENT_BITS: u32 = 14;
const RESIZE_COEFFICIENT_ONE: i32 = 1 << RESIZE_COEFFICIENT_BITS;
const RESIZE_INTERMEDIATE_BITS: u32 = 6;
const RESIZE_TAPS: usize = 4;

#[derive(Clone, Copy)]
struct ResizeTapSet {
    indices: [usize; RESIZE_TAPS],
    coefficients: [i16; RESIZE_TAPS],
}

fn catmullrom_kernel(x: f32) -> f32 {
    let x = x.abs();
    if x < 1.0 {
        (1.5 * x - 2.5) * x * x + 1.0
    } else if x < 2.0 {
        ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0
    } else {
        0.0
    }
}

/// Coefficients of the Catmull-Rom filter used by `image` for enlargement.
/// Taps outside the picture are omitted, as they are in that implementation;
/// zero coefficients are kept only to make the inner loops fixed-width.
fn resize_axis_weights(input_len: u32, output_len: u32) -> Vec<ResizeTapSet> {
    debug_assert!(input_len > 0);
    debug_assert!(output_len >= input_len);
    let ratio = input_len as f32 / output_len as f32;
    let mut out = Vec::with_capacity(output_len as usize);
    for output_position in 0..output_len {
        let input_position = (output_position as f32 + 0.5) * ratio;
        let left = (input_position - 2.0).floor().max(0.0) as u32;
        let right = (input_position + 2.0).ceil().min(input_len as f32) as u32;
        let center = input_position - 0.5;
        let mut indices = [0usize; RESIZE_TAPS];
        let mut weights = [0.0f32; RESIZE_TAPS];
        let mut count = 0usize;
        let mut sum = 0.0f32;
        for source in left..right.max(left + 1).min(input_len) {
            let weight = catmullrom_kernel(source as f32 - center);
            if weight == 0.0 {
                continue;
            }
            assert!(
                count < RESIZE_TAPS,
                "Catmull-Rom enlargement uses at most four nonzero taps"
            );
            indices[count] = source as usize;
            weights[count] = weight;
            sum += weight;
            count += 1;
        }
        assert!(count > 0, "resize filter has no source pixels");
        let mut coefficients = [0i32; RESIZE_TAPS];
        let mut coefficient_sum = 0i32;
        let mut largest = 0usize;
        for index in 0..count {
            let coefficient = (weights[index] / sum * RESIZE_COEFFICIENT_ONE as f32).round() as i32;
            coefficients[index] = coefficient;
            coefficient_sum += coefficient;
            if weights[index].abs() > weights[largest].abs() {
                largest = index;
            }
        }
        coefficients[largest] += RESIZE_COEFFICIENT_ONE - coefficient_sum;
        // Even at the edge the nearest tap is >= 9/16. Each of the two
        // negative lobes has magnitude <= 2/27, so after normalisation their
        // combined magnitude is <= (4/27)/(9/16 - 4/27) < 0.36. The absolute
        // sum is thus < 1.72 before quantisation. Rounding four taps and
        // correcting their sum adds at most four units, still below 2.0.
        debug_assert!(
            coefficients.iter().map(|c| c.abs()).sum::<i32>() < 2 * RESIZE_COEFFICIENT_ONE
        );
        out.push(ResizeTapSet {
            indices,
            coefficients: coefficients.map(|c| i16::try_from(c).expect("Catmull-Rom tap fits i16")),
        });
    }
    out
}

#[inline]
fn rounded_shift(value: i32, shift: u32) -> i32 {
    let half = 1i32 << (shift - 1);
    // A signed shift rounds down. For negative ties round away from zero.
    (value + half - i32::from(value < 0)) >> shift
}

/// Enlarge RGB pixels with a separable fixed-point Catmull-Rom filter.
///
/// The horizontal pass keeps six fractional bits in `i16`; the vertical pass
/// rounds once at the end. Each axis' coefficients sum exactly to one in
/// fixed point, so a flat input stays bit-exact.
///
/// The absolute coefficient sum is below 2 * 16384 on each axis. Hence the
/// horizontal sum is bounded by 255 * 32768 = 8,355,840, or 32,640 after the
/// 8-bit shift (fits i16). Even including the final rounding bias, the vertical
/// sum is bounded by 32,640 * 32,768 + 2^19 = 1,070,071,808 < i32::MAX.
fn resize_rgb_catmullrom_fast(
    input: &image::RgbImage,
    out_width: u32,
    out_height: u32,
) -> image::RgbImage {
    let in_width = input.width() as usize;
    let in_height = input.height() as usize;
    let out_width_usize = out_width as usize;
    let out_height_usize = out_height as usize;
    assert!(out_width_usize >= in_width && out_height_usize >= in_height);

    let x_weights = resize_axis_weights(input.width(), out_width);
    let y_weights = resize_axis_weights(input.height(), out_height);
    let input_row_len = in_width * 3;
    let row_len = out_width_usize * 3;
    let mut horizontal = vec![0i16; row_len * in_height];

    for y in 0..in_height {
        let source = &input.as_raw()[y * input_row_len..(y + 1) * input_row_len];
        let target = &mut horizontal[y * row_len..(y + 1) * row_len];
        for (out_x, taps) in x_weights.iter().enumerate() {
            let i0 = taps.indices[0] * 3;
            let i1 = taps.indices[1] * 3;
            let i2 = taps.indices[2] * 3;
            let i3 = taps.indices[3] * 3;
            let [c0, c1, c2, c3] = taps.coefficients.map(i32::from);
            let out = out_x * 3;
            for channel in 0..3 {
                let value = i32::from(source[i0 + channel]) * c0
                    + i32::from(source[i1 + channel]) * c1
                    + i32::from(source[i2 + channel]) * c2
                    + i32::from(source[i3 + channel]) * c3;
                target[out + channel] =
                    rounded_shift(value, RESIZE_COEFFICIENT_BITS - RESIZE_INTERMEDIATE_BITS) as i16;
            }
        }
    }

    let mut output = vec![0u8; row_len * out_height_usize];
    let final_shift = RESIZE_COEFFICIENT_BITS + RESIZE_INTERMEDIATE_BITS;
    for out_y in 0..out_height_usize {
        let taps = y_weights[out_y];
        let r0 = taps.indices[0] * row_len;
        let r1 = taps.indices[1] * row_len;
        let r2 = taps.indices[2] * row_len;
        let r3 = taps.indices[3] * row_len;
        let row0 = &horizontal[r0..r0 + row_len];
        let row1 = &horizontal[r1..r1 + row_len];
        let row2 = &horizontal[r2..r2 + row_len];
        let row3 = &horizontal[r3..r3 + row_len];
        let [c0, c1, c2, c3] = taps.coefficients.map(i32::from);
        let target = &mut output[out_y * row_len..(out_y + 1) * row_len];
        for x in 0..row_len {
            let value = i32::from(row0[x]) * c0
                + i32::from(row1[x]) * c1
                + i32::from(row2[x]) * c2
                + i32::from(row3[x]) * c3;
            target[x] = rounded_shift(value, final_shift).clamp(0, 255) as u8;
        }
    }
    image::RgbImage::from_raw(out_width, out_height, output)
        .expect("resize dimensions match the buffer")
}

fn resize_rgb_smooth(input: &image::RgbImage, out_width: u32, out_height: u32) -> image::RgbImage {
    if out_width >= input.width() && out_height >= input.height() {
        resize_rgb_catmullrom_fast(input, out_width, out_height)
    } else {
        image::imageops::resize(
            input,
            out_width,
            out_height,
            image::imageops::FilterType::CatmullRom,
        )
    }
}

fn resize_xrgb_box(
    pixels: &[u8],
    source_stride: usize,
    crop_x: usize,
    crop_y: usize,
    source_width: usize,
    source_height: usize,
    out_width: usize,
    out_height: usize,
) -> Vec<u8> {
    let mut out = vec![0u8; out_width * out_height * 4];
    for ty in 0..out_height {
        let sy1 = crop_y + ty * source_height / out_height;
        let sy2 = crop_y + (ty + 1) * source_height / out_height;
        for tx in 0..out_width {
            let sx1 = crop_x + tx * source_width / out_width;
            let sx2 = crop_x + (tx + 1) * source_width / out_width;
            let mut sums = [0u64; 3];
            let mut count = 0u64;
            for sy in sy1..sy2 {
                let row = sy * source_stride * 4;
                for sx in sx1..sx2 {
                    let offset = row + sx * 4;
                    sums[0] += u64::from(pixels[offset]);
                    sums[1] += u64::from(pixels[offset + 1]);
                    sums[2] += u64::from(pixels[offset + 2]);
                    count += 1;
                }
            }
            let out_offset = (ty * out_width + tx) * 4;
            for channel in 0..3 {
                out[out_offset + channel] = ((sums[channel] + count / 2) / count) as u8;
            }
            out[out_offset + 3] = 255;
        }
    }
    out
}

fn axis_range(position: usize, source: usize, copy: usize) -> (usize, usize) {
    let start = position * source / copy;
    let end = (position + 1) * source / copy;
    if end > start {
        (start, end)
    } else {
        let nearest = ((2 * position + 1) * source / (2 * copy)).min(source - 1);
        (nearest, nearest + 1)
    }
}

fn sample_gray_cell(
    pixels: &[u8],
    width: usize,
    height: usize,
    copy_width: usize,
    copy_height: usize,
    cx: usize,
    cy: usize,
) -> u8 {
    let (x1, x2) = axis_range(cx, width, copy_width);
    let (y1, y2) = axis_range(cy, height, copy_height);
    let mut sum = 0u64;
    let mut count = 0u64;
    for y in y1..y2 {
        let row = y * width * 4;
        for x in x1..x2 {
            sum += luminance(&pixels[row + x * 4..row + x * 4 + 4]);
            count += 1;
        }
    }
    ((sum + count * 128) / (count * 256)) as u8
}

fn copy_axis_start(source_start: usize, source: usize, copy: usize) -> usize {
    (source_start * copy / source).min(copy.saturating_sub(1))
}

fn copy_axis_end(source_end: usize, source: usize, copy: usize) -> usize {
    (source_end * copy).div_ceil(source).min(copy)
}

fn stable_surroundings(
    frame: &RememberedFrame,
    x: u32,
    y: u32,
    differs: impl Fn(usize, usize) -> bool,
) -> bool {
    // Clip both bands at the picture edge without shifting the excluded line.
    let span = |center: u32, radius: f32, size: u32, copy: usize| {
        let radius = (radius * frame.scale as f32).round() as u32;
        let start = center.saturating_sub(radius);
        let end = center.saturating_add(radius).min(size);
        copy_axis_start(start as usize, size as usize, copy)
            ..copy_axis_end(end as usize, size as usize, copy)
    };
    let xs = span(x, 160.0, frame.width, frame.copy_width);
    let ys = span(y, 80.0, frame.height, frame.copy_height);
    let line = span(y, STALENESS_RADIUS, frame.height, frame.copy_height);
    let cells = xs.len() * (ys.len() - line.len());
    let mut changed = 0;
    for cy in (ys.start..line.start).chain(line.end..ys.end) {
        for cx in xs.clone() {
            if differs(cx, cy) {
                changed += 1;
                if changed * 100 > cells * 2 {
                    return false;
                }
            }
        }
    }
    cells > 0
}

fn is_hover_fade(
    xs: Range<usize>,
    ys: Range<usize>,
    sample: impl Fn(usize, usize) -> (u8, u8),
) -> bool {
    let mut strong_edges = 0;
    let mut edge_matches = |(old_a, new_a): (u8, u8), (old_b, new_b): (u8, u8)| {
        let before = i16::from(old_b) - i16::from(old_a);
        let now = i16::from(new_b) - i16::from(new_a);
        if before.abs().max(now.abs()) <= STALENESS_STRONG_EDGE {
            return true;
        }
        strong_edges += 1;
        before.signum() == now.signum() && before.abs().min(now.abs()) > STALENESS_MATCH_EDGE
    };

    // Check each pair at its right or bottom end. The previous row is
    // overwritten as we go, so each cell is sampled just once in this pass.
    let mut row = [(0, 0); REMEMBERED_WIDTH];
    for y in ys.clone() {
        for x in xs.clone() {
            let here = sample(x, y);
            if here.0.abs_diff(here.1) > STALENESS_MAX_FADE
                || (x > xs.start && !edge_matches(row[x - 1], here))
                || (y > ys.start && !edge_matches(row[x], here))
            {
                return false;
            }
            row[x] = here;
        }
    }
    strong_edges >= STALENESS_MIN_EDGES
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLACK: [u8; 4] = [0, 0, 0, 255];
    const WHITE: [u8; 4] = [255, 255, 255, 255];
    const RED: [u8; 4] = [0, 0, 255, 255];

    fn solid_frame(width: usize, height: usize, color: [u8; 4]) -> Vec<u8> {
        color.repeat(width * height)
    }

    fn fill_rect(
        frame: &mut [u8],
        width: usize,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        color: [u8; 4],
    ) {
        for row in y..y + h {
            for col in x..x + w {
                let offset = (row * width + col) * 4;
                frame[offset..offset + 4].copy_from_slice(&color);
            }
        }
    }

    fn patterned_frame(width: usize, height: usize) -> Vec<u8> {
        let mut frame = vec![0u8; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let offset = (y * width + x) * 4;
                frame[offset] = ((x * 3 + y * 5) % 251) as u8;
                frame[offset + 1] = ((x * 7 + y * 11) % 241) as u8;
                frame[offset + 2] = ((x * 13 + y * 17) % 239) as u8;
                frame[offset + 3] = 255;
            }
        }
        frame
    }

    fn analyze(
        detector: &mut ChangeDetector,
        pixels: &[u8],
        width: usize,
        height: usize,
        at: Instant,
        reference: Option<&Grid>,
    ) -> FrameAnalysis {
        detector
            .process(
                &Arc::new(pixels.to_vec()),
                width as u32,
                height as u32,
                1.0,
                at,
                reference,
            )
            .unwrap()
    }

    fn snapshot(pixels: Vec<u8>, width: u32, height: u32, frame: u64) -> FrameSnapshot {
        let grid = reduce_grid(&pixels, width, height).unwrap();
        FrameSnapshot {
            frame,
            width,
            height,
            scale: 1.0,
            scene: SceneState::default(),
            pixels: Arc::new(pixels),
            grid: Arc::new(grid),
        }
    }

    fn install(observer: &Observer, pixels: Vec<u8>, width: u32, height: u32, frame: u64) {
        observer
            .latest
            .write()
            .unwrap()
            .replace(snapshot(pixels, width, height, frame));
    }

    #[test]
    fn identical_frames_keep_their_number_and_a_typed_character_is_small() {
        let width = 1920;
        let height = 1080;
        let base = solid_frame(width, height, WHITE);
        let mut detector = ChangeDetector::new(1);
        let t0 = Instant::now();
        let first = analyze(&mut detector, &base, width, height, t0, None);
        assert_eq!(first.frame, 1);
        assert_eq!(first.changed_cells, GRID_CELLS);
        let baseline = first.grid.clone();

        let identical = analyze(
            &mut detector,
            &base,
            width,
            height,
            t0 + Duration::from_secs(1),
            Some(&baseline),
        );
        assert_eq!(identical.frame, 1);
        assert_eq!(identical.changed_cells, 0);
        assert_eq!(detector.last_change_at, Some(t0));
        assert_eq!(identical.changed_since_fetch, None);

        let mut typed = base.clone();
        // A sparse 4x12 black glyph on white in a 20x18 cell at 1080p.
        fill_rect(&mut typed, width, 20 * 20 + 3, 10 * 18 + 2, 4, 12, BLACK);
        let typed = analyze(
            &mut detector,
            &typed,
            width,
            height,
            t0 + Duration::from_secs(2),
            Some(&baseline),
        );
        assert_eq!(typed.frame, 2);
        assert_eq!(typed.changed_cells, 1);
        assert!(detector.last_change_small);
        assert_eq!(
            typed.changed_since_fetch,
            Some(NormalizedRect {
                x1: 208,
                y1: 166,
                x2: 219,
                y2: 184,
            })
        );
    }

    #[test]
    fn large_area_is_not_small_and_has_the_cell_bounding_box() {
        let width = 960;
        let height = 600;
        let base = solid_frame(width, height, BLACK);
        let mut detector = ChangeDetector::new(1);
        let t0 = Instant::now();
        let first = analyze(&mut detector, &base, width, height, t0, None);
        let baseline = first.grid.clone();

        let mut large = base.clone();
        fill_rect(&mut large, width, 100, 50, 200, 200, WHITE);
        let large = analyze(
            &mut detector,
            &large,
            width,
            height,
            t0 + Duration::from_millis(100),
            Some(&baseline),
        );
        assert_eq!(large.frame, 2);
        assert_eq!(large.changed_cells, 400);
        assert!(!detector.last_change_small);
        assert_eq!(
            large.changed_since_fetch,
            Some(NormalizedRect {
                x1: 104,
                y1: 83,
                x2: 313,
                y2: 417,
            })
        );
    }

    #[test]
    fn size_changes_are_always_full_changes() {
        let mut detector = ChangeDetector::new(1);
        let t0 = Instant::now();
        let first_frame = solid_frame(960, 600, BLACK);
        analyze(&mut detector, &first_frame, 960, 600, t0, None);
        let resized = solid_frame(480, 300, BLACK);
        let resized = analyze(
            &mut detector,
            &resized,
            480,
            300,
            t0 + Duration::from_millis(10),
            None,
        );
        assert_eq!(resized.frame, 2);
        assert_eq!(resized.changed_cells, GRID_CELLS);
        assert!(!detector.last_change_small);
        assert_eq!(
            resized.changed_since_fetch,
            Some(NormalizedRect {
                x1: 0,
                y1: 0,
                x2: 1000,
                y2: 1000,
            })
        );
    }

    #[test]
    fn rapid_toggling_becomes_noisy_and_recovers_after_stillness() {
        let width = 960;
        let height = 600;
        let base = solid_frame(width, height, BLACK);
        let mut detector = ChangeDetector::new(1);
        let t0 = Instant::now();
        let first = analyze(&mut detector, &base, width, height, t0, None);
        let baseline = first.grid.clone();
        let mut current = base.clone();
        let noisy_x = 100;
        let noisy_y = 100;
        let mut noisy_became_inactive = None;

        for step in 1..=8u64 {
            let at = t0 + Duration::from_millis(step * 250);
            let color = if step % 2 == 1 { WHITE } else { BLACK };
            fill_rect(&mut current, width, noisy_x, noisy_y, 10, 10, color);
            let analysis = analyze(&mut detector, &current, width, height, at, Some(&baseline));
            if analysis.changed_cells == 0 && noisy_became_inactive.is_none() {
                noisy_became_inactive = Some(at);
            }
        }
        let noisy_at = noisy_became_inactive.expect("toggle becomes noisy");
        assert!(noisy_at <= t0 + Duration::from_millis(1750));

        fill_rect(&mut current, width, 500, 300, 10, 10, WHITE);
        let elsewhere_at = t0 + Duration::from_millis(2250);
        let elsewhere = analyze(
            &mut detector,
            &current,
            width,
            height,
            elsewhere_at,
            Some(&baseline),
        );
        assert_eq!(elsewhere.changed_cells, 1);
        assert!(detector.last_change_small);

        let still_at = t0 + Duration::from_millis(3900);
        analyze(
            &mut detector,
            &current,
            width,
            height,
            still_at,
            Some(&baseline),
        );
        let recovered_still_at = t0 + Duration::from_millis(4100);
        analyze(
            &mut detector,
            &current,
            width,
            height,
            recovered_still_at,
            Some(&baseline),
        );
        fill_rect(&mut current, width, noisy_x, noisy_y, 10, 10, WHITE);
        let recovered_at = t0 + Duration::from_millis(4200);
        let recovered = analyze(
            &mut detector,
            &current,
            width,
            height,
            recovered_at,
            Some(&baseline),
        );
        assert_eq!(recovered.changed_cells, 1);
        assert_eq!(detector.last_change_at, Some(recovered_at));
    }

    #[test]
    fn a_busy_banner_still_changes_the_screen_but_only_a_new_reaction_counts_for_clicks() {
        let observer = Arc::new(Observer::new());
        let _guard = observer.observe();
        let updates = observer.subscribe();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let push = |generation, ms, banner, reaction| {
            let mut pixels = solid_frame(96, 60, BLACK);
            fill_rect(&mut pixels, 96, 0, 0, 96, 20, banner);
            fill_rect(&mut pixels, 96, 30, 40, reaction, 1, WHITE);
            observer.push(pixels, 96, 60, 1.0, SceneState::default(), at(ms));
            observer.wait_processed(generation);
            updates.borrow().clone()
        };
        push(1, 0, BLACK, 0);
        // Irregular changes skip half-second windows in the ordinary noise filter.
        push(2, 200, WHITE, 0);
        push(3, 950, BLACK, 0);
        push(4, 1800, WHITE, 0);
        observer.before_input(at(2000));
        let banner = push(5, 2200, BLACK, 0);
        assert_eq!(banner.last_change_at, Some(at(2200)));
        assert!(banner.last_change_share > 0.3);
        assert_eq!(banner.last_click_reaction_at, Some(at(1800)));
        assert_eq!(banner.last_click_effect_at, Some(at(1800)));
        let small = push(6, 2300, WHITE, 2);
        assert_eq!(small.last_click_reaction_at, Some(at(2300)));
        assert_eq!(small.last_click_effect_at, Some(at(1800)));
        let large = push(7, 2400, BLACK, 5);
        assert_eq!(large.last_click_reaction_at, Some(at(2400)));
        assert_eq!(large.last_click_effect_at, Some(at(2400)));
        let banner = push(8, 2500, WHITE, 5);
        assert_eq!(banner.last_click_reaction_at, Some(at(2400)));
        assert_eq!(banner.last_click_effect_at, Some(at(2400)));

        observer.before_input(at(5600));
        assert_eq!(push(9, 5700, BLACK, 5).last_click_effect_at, Some(at(5700)));
    }

    #[test]
    fn a_single_cell_counts_as_a_reaction_until_it_is_already_blinking_before_input() {
        let mut detector = ChangeDetector::new(1);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let off = solid_frame(960, 600, WHITE);
        let mut on = off.clone();
        fill_rect(&mut on, 960, 100, 100, 1, 8, BLACK);
        analyze(&mut detector, &off, 960, 600, start, None);
        detector.before_input(at(100));
        // A 700 ms blink skips a window in the ordinary noise filter.
        for (ms, pixels) in [(700, &on), (1400, &off), (2100, &on)] {
            let change = analyze(&mut detector, pixels, 960, 600, at(ms), None);
            assert_eq!(change.changed_cells, 1);
            assert_eq!(detector.last_click_reaction_at, Some(at(ms)));
            assert_eq!(detector.last_click_effect_at, Some(start));
        }
        detector.before_input(at(2400));
        analyze(&mut detector, &off, 960, 600, at(2800), None);
        assert_eq!(detector.last_change_at, Some(at(2800)));
        assert_eq!(detector.last_click_reaction_at, Some(at(2100)));
        assert_eq!(detector.last_click_effect_at, Some(start));
    }

    #[test]
    fn changes_after_input_do_not_make_the_reaction_itself_busy() {
        let mut detector = ChangeDetector::new(1);
        let start = Instant::now();
        for i in 0..6 {
            let at = start + Duration::from_millis(i * 100);
            if i == 3 {
                // Only two prior changes, even though the next few frames keep moving.
                detector.before_input(at);
            }
            let pixels = solid_frame(96, 60, if i % 2 == 0 { BLACK } else { WHITE });
            analyze(&mut detector, &pixels, 96, 60, at, None);
            assert_eq!(detector.last_click_effect_at, Some(at));
        }
        detector.before_input(start + Duration::from_millis(600));
        let resized = start + Duration::from_millis(700);
        analyze(
            &mut detector,
            &solid_frame(192, 60, BLACK),
            192,
            60,
            resized,
            None,
        );
        assert_eq!(detector.last_click_effect_at, Some(resized));
    }

    #[test]
    fn push_replaces_an_unprocessed_frame_and_the_newest_is_processed() {
        let observer = Arc::new(Observer::new());
        let _guard = observer.observe();
        let write_block = observer.latest.write().unwrap();
        let make = |value| solid_frame(96, 60, [value, value, value, 255]);

        observer.push(make(20), 96, 60, 1.0, SceneState::default(), Instant::now());
        observer.wait_taken(1);
        observer.push(make(40), 96, 60, 1.0, SceneState::default(), Instant::now());
        observer.push(make(80), 96, 60, 1.0, SceneState::default(), Instant::now());
        {
            let control = observer.control.lock().unwrap();
            assert_eq!(control.slot.as_ref().unwrap().pixels[0], 80);
        }
        drop(write_block);

        observer.wait_processed(2);
        let latest = observer.latest.read().unwrap();
        let latest = latest.as_ref().unwrap();
        assert_eq!(latest.pixels[0], 80);
        assert_eq!(latest.frame, 2);
    }

    #[test]
    fn fetch_scales_crops_reuses_bytes_and_reports_the_source_frame() {
        let observer = Observer::new();
        let width = 1600usize;
        let height = 900usize;
        let mut pixels = solid_frame(width, height, RED);
        fill_rect(&mut pixels, width, 800, 0, 800, 900, [255, 0, 0, 255]);
        install(&observer, pixels, width as u32, height as u32, 7);

        let full = observer.fetch(1280, None).unwrap();
        assert_eq!(full.frame, 7);
        assert_eq!((full.width, full.height), (1600, 900));
        assert_eq!((full.image_width, full.image_height), (1280, 720));
        assert_eq!(&full.jpeg[..2], &[0xff, 0xd8]);
        let decoded = image::load_from_memory(&full.jpeg).unwrap();
        assert_eq!(decoded.width(), 1280);
        assert_eq!(decoded.height(), 720);

        let repeat = observer.fetch(1280, None).unwrap();
        assert!(Arc::ptr_eq(&full.jpeg, &repeat.jpeg));

        let left_half = observer
            .fetch(
                1000,
                Some(NormalizedRect {
                    x1: 0,
                    y1: 0,
                    x2: 500,
                    y2: 1000,
                }),
            )
            .unwrap();
        assert_eq!((left_half.image_width, left_half.image_height), (800, 900));
        let decoded = image::load_from_memory(&left_half.jpeg).unwrap().to_rgb8();
        let pixel = decoded.get_pixel(400, 450);
        assert!(pixel[0] > 180 && pixel[1] < 80 && pixel[2] < 80);

        install(&observer, solid_frame(320, 180, BLACK), 320, 180, 8);
        let small = observer.fetch(1280, None).unwrap();
        assert_eq!(small.frame, 8);
        assert_eq!((small.image_width, small.image_height), (320, 180));
    }

    #[test]
    fn zoom_size_enlarges_small_wide_tall_and_limited_crops() {
        assert_eq!(zoom_size(1000, 1000, 240, 106, 1000), Some((960, 424)));
        assert_eq!(zoom_size(1000, 1000, 500, 100, 1000), Some((1000, 200)));
        assert_eq!(zoom_size(1000, 1000, 100, 500, 1000), Some((200, 1000)));
        // A crop closer to square than the screen is limited to the full picture's pixels.
        assert_eq!(zoom_size(1600, 900, 400, 400, 1280), Some((960, 960)));
        // A crop of the whole screen cannot grow beyond the full picture.
        assert_eq!(zoom_size(1600, 900, 1600, 900, 1280), Some((1280, 720)));
    }

    #[test]
    fn zoom_size_uses_real_high_resolution_pixels_before_interpolating() {
        // The high-resolution crop is twice as large, but both are enlarged to
        // four times the size the crop has in the scaled full picture.
        assert_eq!(zoom_size(1280, 720, 240, 120, 1280), Some((960, 480)));
        assert_eq!(zoom_size(2560, 1440, 480, 240, 1280), Some((960, 480)));
    }

    #[test]
    fn zoom_filter_rounds_negative_lobes_symmetrically() {
        for (value, rounded) in [(0, 0), (3, 0), (4, 1), (8, 1), (11, 1), (12, 2)] {
            assert_eq!(rounded_shift(value, 3), rounded);
            assert_eq!(rounded_shift(-value, 3), -rounded);
        }
    }

    #[test]
    fn zoom_filter_preserves_flat_colours_exactly() {
        for (w, h, out_w, out_h) in [
            (100, 7, 300, 21),
            (100, 7, 400, 28),
            (240, 3, 960, 12),
            (100, 5, 100, 20),
            (5, 100, 20, 100),
            (1, 7, 3, 21),
            (7, 1, 21, 3),
            (1, 1, 4, 4),
        ] {
            for colour in [
                [0; 3],
                [255; 3],
                [255, 0, 0],
                [0, 255, 0],
                [0, 0, 255],
                [37, 128, 219],
            ] {
                let input = image::RgbImage::from_pixel(w, h, image::Rgb(colour));
                let output = resize_rgb_catmullrom_fast(&input, out_w, out_h);
                assert_eq!(output.dimensions(), (out_w, out_h));
                for (x, y, pixel) in output.enumerate_pixels() {
                    assert_eq!(pixel.0, colour, "{w}x{h} -> {out_w}x{out_h} at ({x}, {y})");
                }
            }
        }
    }

    #[test]
    fn zoom_filter_keeps_edge_and_corner_pixels_on_their_own_side() {
        // Isolated saturated pixels should reach the outside of the enlarged
        // picture without picking up colour from the opposite edge.
        let mut input = image::RgbImage::new(5, 5);
        for (x, y, colour) in [
            (0, 0, [255, 0, 0]),
            (4, 0, [0, 255, 0]),
            (0, 4, [0, 0, 255]),
            (4, 4, [255; 3]),
            (2, 0, [0, 255, 255]),
            (2, 4, [255, 0, 255]),
            (0, 2, [255, 255, 0]),
        ] {
            input.put_pixel(x, y, image::Rgb(colour));
        }
        let output = resize_rgb_catmullrom_fast(&input, 15, 15);
        for (src_y, y) in [(0, 0), (2, 7), (4, 14)] {
            for (src_x, x) in [(0, 0), (2, 7), (4, 14)] {
                assert_eq!(output.get_pixel(x, y), input.get_pixel(src_x, src_y));
            }
        }
    }

    #[test]
    fn zoom_filter_matches_image_catmullrom_across_glyphs_and_borders() {
        let glyphs = [
            b"#...#.#####",
            b"#...#...#..",
            b"#...#...#..",
            b"#####...#..",
            b"#...#...#..",
            b"#...#...#..",
            b"#...#.#####",
        ];
        let input = image::RgbImage::from_fn(11, 7, |x, y| {
            if glyphs[y as usize][x as usize] == b'#' {
                image::Rgb([0, 42, 255])
            } else {
                image::Rgb([255, 238, 0])
            }
        });
        for (w, h) in [(33, 21), (44, 28), (28, 18), (11, 21), (33, 7)] {
            let expected =
                image::imageops::resize(&input, w, h, image::imageops::FilterType::CatmullRom);
            let output = resize_rgb_catmullrom_fast(&input, w, h);
            for (x, y, pixel) in expected.enumerate_pixels() {
                let actual = output.get_pixel(x, y);
                for channel in 0..3 {
                    assert!(
                        actual[channel].abs_diff(pixel[channel]) <= 1,
                        "{w}x{h} at ({x}, {y}): {actual:?} vs {pixel:?}"
                    );
                }
            }
        }
    }

    fn noise_frame(width: usize, height: usize) -> Vec<u8> {
        let mut seed = 0x1234_5678u32;
        (0..width * height)
            .flat_map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                [0, seed as u8, (seed >> 8) as u8, (seed >> 16) as u8]
            })
            .collect()
    }

    fn screen_like_frame(width: usize, height: usize) -> Vec<u8> {
        let mut frame = solid_frame(width, height, [238, 238, 238, 255]);
        fill_rect(&mut frame, width, 0, 0, width, 36, [226, 226, 226, 255]);
        fill_rect(
            &mut frame,
            width,
            0,
            36,
            128,
            height - 36,
            [232, 232, 232, 255],
        );
        fill_rect(&mut frame, width, 0, 35, width, 1, [180, 180, 180, 255]);
        fill_rect(
            &mut frame,
            width,
            127,
            36,
            1,
            height - 36,
            [190, 190, 190, 255],
        );
        fill_rect(
            &mut frame,
            width,
            150,
            58,
            width - 180,
            height - 88,
            [248, 248, 248, 255],
        );
        fill_rect(
            &mut frame,
            width,
            150,
            58,
            width - 180,
            1,
            [190, 190, 190, 255],
        );
        fill_rect(
            &mut frame,
            width,
            150,
            height - 31,
            width - 180,
            1,
            [190, 190, 190, 255],
        );
        for y in (82..height.saturating_sub(48)).step_by(18) {
            fill_rect(
                &mut frame,
                width,
                166,
                y + 14,
                width - 196,
                1,
                [224, 224, 224, 255],
            );
            let mut x = 174 + (y * 7) % 29;
            while x + 12 < width - 30 {
                let glyph_width = 4 + (x / 3 + y) % 6;
                for column in 0..glyph_width {
                    if (column * 5 + x + y / 18) % 4 != 0 {
                        fill_rect(
                            &mut frame,
                            width,
                            x + column,
                            y + 2 + (column + x) % 3,
                            1,
                            8,
                            [42, 42, 42, 255],
                        );
                    }
                }
                x += glyph_width + 8 + (x + y) % 5;
            }
        }
        frame
    }

    fn time_mean<R>(iterations: u32, mut run: impl FnMut() -> R) -> Duration {
        let started = Instant::now();
        for _ in 0..iterations {
            std::hint::black_box(run());
        }
        started.elapsed() / iterations
    }

    #[test]
    #[ignore]
    fn measure_largest_zoom_encode_performance() {
        const ITERATIONS: u32 = 10;
        for kind in ["noise", "screen-like"] {
            for (frame_width, frame_height, crop_width, crop_height) in
                [(2048, 1152, 512, 288), (2048, 2048, 512, 512)]
            {
                let pixels = if kind == "noise" {
                    noise_frame(frame_width as usize, frame_height as usize)
                } else {
                    screen_like_frame(frame_width as usize, frame_height as usize)
                };
                let region = Some(NormalizedRect {
                    x1: (crop_width * 1000 / frame_width) as u16,
                    y1: (crop_height * 1000 / frame_height) as u16,
                    x2: (crop_width * 2000 / frame_width) as u16,
                    y2: (crop_height * 2000 / frame_height) as u16,
                });
                let (crop_x, crop_y, region_width, region_height) =
                    pixel_region(frame_width, frame_height, region).unwrap();
                assert_eq!((region_width, region_height), (crop_width, crop_height));
                for max_side in [1280, 2048] {
                    let (out_width, out_height) = encoded_size(
                        frame_width,
                        frame_height,
                        crop_width,
                        crop_height,
                        max_side,
                        region,
                    )
                    .unwrap();
                    let crop = || {
                        crop_rgb(
                            &pixels,
                            frame_width as usize,
                            crop_x,
                            crop_y,
                            crop_width as usize,
                            crop_height as usize,
                        )
                    };
                    let jpeg = |image: &image::RgbImage| {
                        encode_rgb_jpeg(out_width, out_height, image.as_raw(), 80).unwrap()
                    };
                    let cropped = crop();
                    let resized = resize_rgb_smooth(&cropped, out_width, out_height);
                    let first_zoom =
                        encode_picture(&pixels, frame_width, frame_height, max_side, region)
                            .unwrap();
                    let first_full =
                        encode_picture(&pixels, frame_width, frame_height, max_side, None).unwrap();
                    assert_eq!((first_zoom.1, first_zoom.2), (out_width, out_height));

                    let crop_time = time_mean(ITERATIONS, crop);
                    let resize_time = time_mean(ITERATIONS, || {
                        resize_rgb_smooth(&cropped, out_width, out_height)
                    });
                    let jpeg_time = time_mean(ITERATIONS, || jpeg(&resized));
                    let zoom_total = time_mean(ITERATIONS, || {
                        encode_picture(&pixels, frame_width, frame_height, max_side, region)
                            .unwrap()
                    });
                    let full_total = time_mean(ITERATIONS, || {
                        encode_picture(&pixels, frame_width, frame_height, max_side, None).unwrap()
                    });
                    println!(
                        "{kind} max {max_side}: frame {frame_width}x{frame_height}, crop {crop_width}x{crop_height} -> {out_width}x{out_height}; crop {crop_time:?}, resize {resize_time:?}, jpeg {jpeg_time:?}, parts {:?}, zoom total {zoom_total:?}; full {}x{} total {full_total:?}",
                        crop_time + resize_time + jpeg_time,
                        first_full.1,
                        first_full.2,
                    );

                    // Compare with the original crop, image Catmull-Rom and JPEG pipeline
                    // on the same pixels in the same release build.
                    let reference_resize = |input: &image::RgbImage| {
                        image::imageops::resize(
                            input,
                            out_width,
                            out_height,
                            image::imageops::FilterType::CatmullRom,
                        )
                    };
                    let reference = reference_resize(&cropped);
                    let resize_time = time_mean(ITERATIONS, || reference_resize(&cropped));
                    let jpeg_time = time_mean(ITERATIONS, || jpeg(&reference));
                    let total = time_mean(ITERATIONS, || jpeg(&reference_resize(&crop())));
                    println!(
                        "  image Catmull-Rom: crop {crop_time:?}, resize {resize_time:?}, jpeg {jpeg_time:?}, total {total:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn fetch_enlarges_a_small_zoom_crop() {
        let observer = Observer::new();
        install(&observer, solid_frame(1000, 1000, RED), 1000, 1000, 3);
        let zoom = observer
            .fetch(
                1000,
                Some(NormalizedRect {
                    x1: 100,
                    y1: 100,
                    x2: 340,
                    y2: 206,
                }),
            )
            .unwrap();
        assert_eq!((zoom.image_width, zoom.image_height), (960, 424));
        let decoded = image::load_from_memory(&zoom.jpeg).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (960, 424));
    }

    #[test]
    fn a_redrawn_picture_is_no_change_but_moved_text_is() {
        let size = (960, 600);
        // Every other pixel of a square is `by` darker.
        let dotted = |by: u8, at: usize| {
            let mut frame = solid_frame(960, 600, WHITE);
            for y in at..at + 64 {
                for x in (100..164).filter(|x| (x + y) % 2 == 0) {
                    let i = (y * 960 + x) * 4;
                    frame[i..i + 3].fill(255 - by);
                }
            }
            frame
        };
        for (before, after, told, same) in [
            (dotted(8, 200), dotted(38, 200), true, true),
            (dotted(8, 200), dotted(38, 200), false, false),
            (dotted(100, 200), dotted(100, 220), true, false),
        ] {
            let observer = Arc::new(Observer::new());
            let _guard = observer.observe();
            let push = |pixels, at| {
                observer.push(pixels, size.0, size.1, 1.0, SceneState::default(), at);
            };
            let now = Instant::now();
            push(before, now);
            observer.wait_processed(1);
            let sent = observer.fetch(640, None).unwrap().frame;
            observer.before_input(now + Duration::from_secs(1));
            if told {
                observer.redrawn(&after);
            }
            // The model can get its next picture before the next frame arrives.
            let current = after.clone();
            push(after, now + Duration::from_secs(2));
            observer.wait_processed(2);
            let update = observer.subscribe().borrow().clone();
            assert_eq!(update.changed_since_fetch.is_none(), same);
            assert_eq!(update.last_change_at == Some(now), same);
            assert_eq!(update.last_click_effect_at == Some(now), same);
            let near = observer.changed_near(sent, 132, 232, &current, size, false);
            assert_eq!(near == Staleness::Same, same);
            assert!(update.frame > sent);
        }
    }

    #[test]
    fn unchanged_odd_sizes_and_corners_are_same() {
        for (width, height) in [(1366usize, 768usize), (1919, 1079)] {
            let observer = Observer::new();
            let current = patterned_frame(width, height);
            let snap = snapshot(current.clone(), width as u32, height as u32, 3);
            observer.remember_full_frame(&snap);
            for (x, y) in [
                (0, 0),
                (width as u32 - 1, 0),
                (0, height as u32 - 1),
                (width as u32 - 1, height as u32 - 1),
                (width as u32 / 2, height as u32 / 2),
            ] {
                assert_eq!(
                    observer.changed_near(3, x, y, &current, (width as u32, height as u32), false),
                    Staleness::Same,
                    "{width}x{height} at {x},{y}"
                );
            }
        }
    }

    #[test]
    fn moved_buttons_are_stale_but_caret_sized_differences_are_not() {
        let width = 1366usize;
        let height = 768usize;
        let observer = Observer::new();
        let base = solid_frame(width, height, BLACK);
        let snap = snapshot(base.clone(), width as u32, height as u32, 4);
        observer.remember_full_frame(&snap);

        let mut button = base.clone();
        fill_rect(&mut button, width, 100, 100, 40, 20, WHITE);
        assert_eq!(
            observer.changed_near(4, 120, 110, &button, (width as u32, height as u32), false),
            Staleness::Changed
        );

        let mut caret = base;
        fill_rect(&mut caret, width, 100, 100, 2, 16, WHITE);
        for retry in [false, true] {
            assert_eq!(
                observer.changed_near(4, 101, 108, &caret, (width as u32, height as u32), retry),
                Staleness::Same
            );
        }
    }

    #[test]
    fn a_retry_allows_a_new_hint_but_not_a_popup_or_a_dimmed_page() {
        let observer = Observer::new();
        let before = hover_box(false, &LABEL_HI, 0);
        observer.remember_full_frame(&snapshot(before, 1920, 120, 1));
        let check =
            |pixels: &[u8], retry| observer.changed_near(1, 100, 60, pixels, (1920, 120), retry);
        let label_go = ["###.###", "#...#.#", "#.#.#.#", "#.#.#.#", "###.###"];
        let mut hint = hover_box(false, &label_go, 0);
        assert_eq!(check(&hint, false), Staleness::Changed);
        assert_eq!(check(&hint, true), Staleness::Same);
        fill_rect(&mut hint, 1920, 190, 8, 40, 20, BLACK);
        assert_eq!(check(&hint, true), Staleness::Changed);
        let dimmed = solid_frame(1920, 120, [140, 140, 140, 255]);
        assert_eq!(check(&dimmed, true), Staleness::Changed);
    }

    #[test]
    fn a_retry_scales_both_the_excluded_line_and_the_surroundings() {
        let observer = Observer::new();
        for (frame, scale) in [(1, 1.5), (2, 2.0)] {
            let mut pixels = solid_frame(1920, 400, WHITE);
            let mut snap = snapshot(pixels.clone(), 1920, 400, frame);
            snap.scale = scale;
            observer.remember_full_frame(&snap);
            let check =
                |pixels: &[u8]| observer.changed_near(frame, 960, 200, pixels, (1920, 400), true);
            let px = |n: f64| (n * scale) as usize;
            fill_rect(&mut pixels, 1920, 640, 200 - px(24.0), 640, px(48.0), BLACK);
            fill_rect(&mut pixels, 1920, 960 + px(160.0), 0, 64, 400, BLACK);
            fill_rect(&mut pixels, 1920, 640, 200 + px(80.0), 640, 32, BLACK);
            assert_eq!(check(&pixels), Staleness::Same);
            // This change is inside the scaled area but beyond the unscaled one.
            fill_rect(
                &mut pixels,
                1920,
                960 + px(120.0),
                200 - px(76.0),
                px(32.0),
                px(32.0),
                BLACK,
            );
            assert_eq!(check(&pixels), Staleness::Changed);
        }
    }

    #[test]
    fn a_corner_retry_allows_exactly_two_percent_of_the_visible_surroundings() {
        let observer = Observer::new();
        observer.remember_full_frame(&snapshot(solid_frame(960, 74, WHITE), 960, 74, 1));
        let check = |pixels: &[u8]| observer.changed_near(1, 0, 0, pixels, (960, 74), true);
        let mut now = solid_frame(960, 74, [239, 239, 239, 255]);
        fill_rect(&mut now, 960, 0, 0, 20, 20, BLACK);
        // 160 x 50 cells remain. A difference of 16 doesn't count, 17 does.
        fill_rect(&mut now, 960, 0, 24, 160, 1, [238, 238, 238, 255]);
        assert_eq!(check(&now), Staleness::Same);
        fill_rect(&mut now, 960, 0, 25, 1, 1, BLACK);
        assert_eq!(check(&now), Staleness::Changed);
    }

    #[test]
    fn a_retry_needs_some_surroundings_to_compare() {
        let observer = Observer::new();
        observer.remember_full_frame(&snapshot(solid_frame(960, 48, WHITE), 960, 48, 1));
        let now = solid_frame(960, 48, BLACK);
        assert_eq!(
            observer.changed_near(1, 480, 24, &now, (960, 48), true),
            Staleness::Changed
        );
    }

    #[test]
    fn staleness_uses_the_scale_of_each_fetched_frame_even_with_identical_pixels() {
        let observer = Arc::new(Observer::new());
        let _guard = observer.observe();
        let base = solid_frame(960, 144, WHITE);
        let at = Instant::now();
        let fetch = |generation, scale| {
            observer.push(base.clone(), 960, 144, scale, SceneState::default(), at);
            observer.wait_processed(generation);
            let picture = observer.fetch(480, None).unwrap();
            assert_eq!(observer.fetch(480, None).unwrap().scale, picture.scale);
            picture
        };
        let first = fetch(1, 0.5);
        assert_eq!(first.scale, 1.0);
        assert_eq!(fetch(2, f64::NAN).frame, first.frame);
        assert_eq!(fetch(3, f64::INFINITY).frame, first.frame);
        let mut small = base.clone();
        fill_rect(&mut small, 960, 300, 70, 10, 4, BLACK);
        for (generation, scale) in [(4, 1.5), (5, 2.0)] {
            let picture = fetch(generation, scale);
            assert_eq!(picture.scale, scale);
            let near = |pixels: &[u8]| {
                observer.changed_near(picture.frame, 300, 72, pixels, (960, 144), false)
            };
            assert_eq!(near(&small), Staleness::Same);

            let px = |n: f64| (n * scale).round() as usize;
            let mut caret = base.clone();
            fill_rect(&mut caret, 960, 300, 60, px(3.0), px(20.0), BLACK);
            assert_eq!(near(&caret), Staleness::Same);

            // The top edge is just beyond the unscaled radius.
            let mut checkbox = base.clone();
            let side = px(16.0);
            let line = px(1.0);
            fill_rect(&mut checkbox, 960, 288, 97, side, side, BLACK);
            fill_rect(
                &mut checkbox,
                960,
                288 + line,
                97 + line,
                side - 2 * line,
                side - 2 * line,
                WHITE,
            );
            assert_eq!(near(&checkbox), Staleness::Changed);
        }
        assert_eq!(
            observer.changed_near(first.frame, 300, 72, &small, (960, 144), false),
            Staleness::Changed
        );
    }

    #[test]
    fn thin_or_pale_targets_that_move_are_stale() {
        for (width, height) in [(1280usize, 720usize), (1920, 1080), (2560, 1440)] {
            let observer = Observer::new();
            let outline = |x: usize, y: usize| {
                let mut frame = solid_frame(width, height, WHITE);
                let grey = [150, 150, 150, 255];
                fill_rect(&mut frame, width, x, y, 16, 1, grey);
                fill_rect(&mut frame, width, x, y + 15, 16, 1, grey);
                fill_rect(&mut frame, width, x, y, 1, 16, grey);
                fill_rect(&mut frame, width, x + 15, y, 1, 16, grey);
                frame
            };
            let base = outline(300, 300);
            observer.remember_full_frame(&snapshot(base, width as u32, height as u32, 1));
            let near = |current: &[u8]| {
                observer.changed_near(1, 308, 308, current, (width as u32, height as u32), false)
            };
            assert_eq!(near(&outline(300, 300)), Staleness::Same);
            assert_eq!(near(&outline(300, 325)), Staleness::Changed, "{width}");
            assert_eq!(near(&outline(300, 500)), Staleness::Changed, "{width}");

            // A widest-case caret next to an unmoved target is not a change,
            // wherever it falls relative to the remembered samples.
            for offset in 0..4 {
                let mut caret = outline(300, 300);
                fill_rect(&mut caret, width, 288 + offset, 298 + offset, 3, 20, BLACK);
                assert_eq!(near(&caret), Staleness::Same, "{width} +{offset}");
            }
        }
    }

    const LABEL_HI: [&str; 5] = ["#.#.###", "#.#..#.", "###..#.", "#.#..#.", "#.#.###"];

    // Each sample covers 2x2 desktop pixels. The label's contrast changes
    // from 14 to 44, so even a moved stroke stays within the 48-level limit.
    fn hover_box(highlighted: bool, label: &[&str], dx: usize) -> Vec<u8> {
        let mut pixels = solid_frame(1920, 120, [240, 240, 240, 255]);
        if highlighted {
            fill_rect(&mut pixels, 1920, 80, 44, 40, 32, [210, 210, 210, 255]);
        }
        for (row, line) in label.iter().enumerate() {
            for (col, mark) in line.bytes().enumerate() {
                if mark == b'#' {
                    fill_rect(
                        &mut pixels,
                        1920,
                        86 + dx + 4 * col,
                        50 + 4 * row,
                        4,
                        4,
                        [196, 196, 196, 255],
                    );
                }
            }
        }
        pixels
    }

    fn hover_staleness(before: Vec<u8>, now: &[u8]) -> Staleness {
        let observer = Observer::new();
        observer.remember_full_frame(&snapshot(before, 1920, 120, 1));
        observer.changed_near(1, 100, 60, now, (1920, 120), false)
    }

    #[test]
    fn hover_highlight_can_appear_or_disappear_around_a_label() {
        for highlighted in [true, false] {
            let before = hover_box(highlighted, &LABEL_HI, 0);
            let now = hover_box(!highlighted, &LABEL_HI, 0);
            assert_eq!(hover_staleness(before, &now), Staleness::Same);
        }
    }

    #[test]
    fn hover_fade_does_not_hide_a_replaced_or_moved_label() {
        let label_ui = ["#.#.###", "#.#..#.", "#.#..#.", "#.#..#.", "###.###"];
        for highlighted in [true, false] {
            let before = hover_box(highlighted, &LABEL_HI, 0);
            let replaced = hover_box(!highlighted, &label_ui, 0);
            let moved = hover_box(!highlighted, &LABEL_HI, 4);
            assert_eq!(
                hover_staleness(before.clone(), &replaced),
                Staleness::Changed
            );
            assert_eq!(hover_staleness(before, &moved), Staleness::Changed);
        }
    }

    #[test]
    fn hover_fade_does_not_hide_a_new_check_mark() {
        let unchecked = ["#######", "#.....#", "#.....#", "#.....#", "#######"];
        let checked = ["#######", "#....##", "#.#.#.#", "#..#..#", "#######"];
        let before = hover_box(true, &unchecked, 0);
        let now = hover_box(false, &checked, 0);
        assert_eq!(hover_staleness(before, &now), Staleness::Changed);
    }

    #[test]
    fn hover_fade_needs_visible_detail() {
        let before = hover_box(true, &[], 0);
        let now = hover_box(false, &[], 0);
        assert_eq!(hover_staleness(before, &now), Staleness::Changed);
    }

    #[test]
    fn hover_fade_requires_every_strong_edge_to_match() {
        // Each downward step fades from +31 to +11. Vary just the last sample.
        let fade = |width, last| {
            is_hover_fade(0..width, 0..2, |x, y| match y {
                0 => (100, 100),
                _ if x + 1 == width => last,
                _ => (131, 111),
            })
        };
        assert!(!fade(15, (131, 111)));
        assert!(fade(16, (131, 111)));
        assert!(!fade(17, (131, 110))); // too weak
        assert!(!fade(17, (131, 89))); // reversed
        assert!(fade(17, (159, 111))); // exactly 48 levels
        assert!(!fade(17, (160, 111)));
    }

    #[test]
    fn a_dark_backdrop_is_stale_even_when_the_label_edges_survive() {
        let before = hover_box(false, &LABEL_HI, 0);
        let mut now = before.clone();
        for pixel in now.chunks_exact_mut(4) {
            for channel in &mut pixel[..3] {
                *channel = (u16::from(*channel) * 60 / 100) as u8;
            }
        }
        assert_eq!(hover_staleness(before, &now), Staleness::Changed);
    }

    #[test]
    fn movement_inside_one_cell_gets_a_new_number() {
        let (width, height) = (1920usize, 1080usize);
        let mut detector = ChangeDetector::new(1);
        let t0 = Instant::now();
        let caret_at = |x| {
            let mut frame = solid_frame(width, height, WHITE);
            fill_rect(&mut frame, width, x, 182, 2, 12, BLACK);
            frame
        };
        let first = analyze(&mut detector, &caret_at(402), width, height, t0, None);
        let moved = analyze(&mut detector, &caret_at(410), width, height, t0, None);
        assert_eq!(moved.changed_cells, 0);
        assert_eq!((first.frame, moved.frame), (1, 2));
    }

    #[test]
    fn overlapping_guards_never_leave_the_observer_without_a_worker() {
        let observer = Arc::new(Observer::new());
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let observer = Arc::clone(&observer);
                thread::spawn(move || {
                    for _ in 0..500 {
                        drop(observer.observe());
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let _guard = observer.observe();
        for _ in 0..500 {
            let other = observer.observe();
            drop(other);
        }
        let control = observer.control.lock().unwrap();
        assert!(control.running && !control.shutdown);
    }

    #[test]
    fn evicted_or_differently_sized_frames_are_unknown() {
        let observer = Observer::new();
        let width = 320u32;
        let height = 200u32;
        let pixels = solid_frame(width as usize, height as usize, BLACK);
        for frame in 1..=9 {
            observer.remember_full_frame(&snapshot(pixels.clone(), width, height, frame));
        }
        assert_eq!(
            observer.changed_near(1, 10, 10, &pixels, (width, height), true),
            Staleness::Unknown
        );
        assert_eq!(
            observer.changed_near(9, 10, 10, &pixels, (width + 2, height), true),
            Staleness::Unknown
        );
        assert_eq!(
            observer.changed_near(9, 10, 10, &pixels, (width, height), true),
            Staleness::Same
        );
    }

    #[test]
    fn only_named_cursors_have_a_shape() {
        use smithay::{
            input::pointer::CursorIcon,
            reexports::wayland_server::{backend::ObjectId, Display},
        };
        for (icon, name) in [
            (CursorIcon::ZoomIn, "zoom-in"),
            (CursorIcon::ZoomOut, "zoom-out"),
            (CursorIcon::Pointer, "pointer"),
            (CursorIcon::NwseResize, "nwse-resize"),
        ] {
            assert_eq!(
                cursor_shape(&CursorImageStatus::Named(icon)).as_deref(),
                Some(name)
            );
        }
        assert_eq!(cursor_shape(&CursorImageStatus::Hidden), None);
        let display = Display::<()>::new().unwrap();
        let surface = WlSurface::from_id(&display.handle(), ObjectId::null()).unwrap();
        assert_eq!(cursor_shape(&CursorImageStatus::Surface(surface)), None);
    }

    #[test]
    fn watch_updates_carry_scene_change_and_bbox_until_a_full_fetch() {
        let observer = Arc::new(Observer::new());
        let _guard = observer.observe();
        let receiver = observer.subscribe();
        let key = uuid::Uuid::from_u128(42);
        let scene = |windows, focus| SceneState {
            focused_window_title: Some("editor".into()),
            focused_window_key: Some(key),
            window_count: windows,
            text_focus: focus,
            can_read_page: true,
            cursor_shape: Some("zoom-in".into()),
            blank: false,
        };
        let width = 960usize;
        let height = 600usize;
        let base = solid_frame(width, height, BLACK);
        observer.push(
            base.clone(),
            width as u32,
            height as u32,
            1.0,
            scene(1, TextFocus::Text),
            Instant::now(),
        );
        observer.wait_processed(1);
        assert!(receiver.borrow().scene.blank);

        let mut changed = base;
        fill_rect(&mut changed, width, 100, 100, 10, 10, WHITE);
        observer.push(
            changed.clone(),
            width as u32,
            height as u32,
            1.0,
            scene(2, TextFocus::Password),
            Instant::now(),
        );
        observer.wait_processed(2);
        let update = receiver.borrow().clone();
        assert_eq!(update.frame, 2);
        assert_eq!((update.width, update.height), (960, 600));
        assert_eq!(update.scene, scene(2, TextFocus::Password));
        assert!(update.last_change_at.is_some());
        assert!(update.last_change_small);
        assert!(update.changed_since_fetch.is_some());
        let reaction = update.last_click_reaction_at;
        assert_eq!(reaction, update.last_change_at);

        let picture = observer.fetch(960, None).unwrap();
        assert_eq!(picture.scene, scene(2, TextFocus::Password));
        let mut next = picture.scene;
        next.cursor_shape = Some("zoom-out".into());
        observer.push(
            changed,
            width as u32,
            height as u32,
            1.0,
            next.clone(),
            Instant::now(),
        );
        observer.wait_processed(3);
        let update = receiver.borrow().clone();
        assert_eq!(update.frame, 2);
        assert_eq!(update.scene, next);
        assert_eq!(update.last_click_reaction_at, reaction);
        assert_eq!(observer.fetch(960, None).unwrap().scene, next);
        assert_eq!(update.changed_since_fetch, None);
    }

    #[test]
    fn guard_drop_stops_the_worker_clears_frames_and_numbers_continue() {
        let observer = Arc::new(Observer::new());
        let guard = observer.observe();
        let pixels = solid_frame(320, 200, BLACK);
        observer.push(pixels, 320, 200, 1.0, SceneState::default(), Instant::now());
        observer.wait_processed(1);
        assert!(observer.fetch(320, None).is_ok());
        let first_frame = observer.latest.read().unwrap().as_ref().unwrap().frame;
        drop(guard);
        observer.wait_worker_stopped();

        assert!(!observer.is_active());
        assert!(observer.latest.read().unwrap().is_none());
        assert!(observer.control.lock().unwrap().slot.is_none());
        assert!(observer.fetch_cache.lock().unwrap().entries.is_empty());
        assert!(observer.remembered.lock().unwrap().frames.is_empty());

        let guard = observer.observe();
        observer.push(
            solid_frame(320, 200, BLACK),
            320,
            200,
            1.0,
            SceneState::default(),
            Instant::now(),
        );
        observer.wait_processed(2);
        let restarted_frame = observer.latest.read().unwrap().as_ref().unwrap().frame;
        assert!(restarted_frame > first_frame);
        drop(guard);
        observer.wait_worker_stopped();
    }

    #[test]
    fn reacquiring_the_same_picture_is_not_a_reaction_to_a_pending_close() {
        let observer = Arc::new(Observer::new());
        let updates = observer.subscribe();
        let start = Instant::now();
        let push = |n, color| {
            let pixels = solid_frame(96, 60, color);
            let at = start + Duration::from_secs(n);
            observer.push(pixels, 96, 60, 1.0, SceneState::default(), at);
            observer.wait_processed(n);
            updates.borrow().last_click_reaction_at
        };
        let guard = observer.observe();
        push(1, BLACK);
        let close = start + Duration::from_millis(1500);
        observer.before_input(close);
        drop(guard);
        observer.wait_worker_stopped();

        let _guard = observer.observe();
        assert!(push(2, BLACK).is_none_or(|at| at < close));
        assert!(push(3, WHITE).is_some_and(|at| at >= close));
    }

    #[test]
    fn a_pause_before_the_first_post_input_frame_keeps_the_busy_mask() {
        let observer = Arc::new(Observer::new());
        let updates = observer.subscribe();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let push = |n, ms, banner| {
            let mut pixels = solid_frame(96, 60, BLACK);
            fill_rect(&mut pixels, 96, 0, 0, 96, 20, banner);
            observer.push(pixels, 96, 60, 1.0, SceneState::default(), at(ms));
            observer.wait_processed(n);
        };
        let guard = observer.observe();
        push(1, 0, BLACK);
        push(2, 200, WHITE);
        push(3, 950, BLACK);
        push(4, 1800, WHITE);
        observer.before_input(at(2000));
        drop(guard);
        observer.wait_worker_stopped();
        let _guard = observer.observe();
        push(5, 6000, BLACK);
        assert_eq!(updates.borrow().last_click_reaction_at, Some(at(1800)));
    }

    #[test]
    fn change_share_is_full_for_full_changes_and_cell_based_otherwise() {
        let width = 960;
        let height = 600;
        let base = solid_frame(width, height, BLACK);
        let mut detector = ChangeDetector::new(1);
        let t0 = Instant::now();
        analyze(&mut detector, &base, width, height, t0, None);
        assert_eq!(detector.last_change_share, 1.0);

        let mut one_cell = base.clone();
        fill_rect(&mut one_cell, width, 0, 0, 10, 10, WHITE);
        let analysis = analyze(
            &mut detector,
            &one_cell,
            width,
            height,
            t0 + Duration::from_millis(20),
            None,
        );
        assert_eq!(analysis.changed_cells, 1);
        assert_eq!(detector.last_change_share, 1.0 / GRID_CELLS as f32);
    }
}
