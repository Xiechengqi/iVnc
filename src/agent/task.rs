use super::{
    command::{
        point_to_desktop, to_agent_action, CloseKey, Command, CoordinateSpace, Drawing, Line,
        LineParser, Modifiers, MouseButton, ScrollDirection, Shape,
    },
    context::{
        sanitize_title, History, InvalidLine as ContextInvalidLine, RoundRecord, RoundResult,
        TaskContext,
    },
    engine::{EngineError, EngineErrorKind, EngineEvent, TurnTiming, Usage},
    port::AgentPortEvent,
};
use crate::compositor::{
    agent_seat::{ActionResult, AgentAction, LeaseEndReason},
    observer::{NormalizedRect, Picture, SceneState, TextFocus},
};
use serde::{Deserialize, Serialize};
use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, OnceLock,
    },
    time::{Duration, Instant},
};
use xkbcommon::xkb::keysyms::{
    KEY_Alt_L as ALT_L, KEY_Control_L as CTRL_L, KEY_Escape, KEY_Return, KEY_d as LOWER_D,
    KEY_f as LOWER_F, KEY_l as LOWER_L, KEY_t as LOWER_T, KEY_F6,
};

mod page_loading;
mod screen_returns;
mod tab_title;

// Until the lease is held, a person's Escape still goes to the application.
const ACQUIRE_RETRY: Duration = Duration::from_millis(100);
const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);
const APP_TIMEOUT: Duration = Duration::from_secs(100);
const WINDOW_TIMEOUT: Duration = Duration::from_secs(15);
const FIRST_WINDOW_LIMIT: u64 = 60;
const FIRST_DRAWING_TIMEOUT: Duration = Duration::from_secs(5);
const WATCH_AFTER_INPUT: Duration = Duration::from_millis(120);
const CLOSE_RETRY: Duration = Duration::from_secs(5);
const TAB_CLOSE_RETRY: Duration = Duration::from_secs(10);
const TAB_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const TAB_CLOSE_SETTLE: Duration = Duration::from_secs(1);
const LARGE_CHANGE_SHARE: f32 = 0.3;
const SETTLE_QUIET: Duration = Duration::from_millis(80);
const EXTENDED_SETTLE_QUIET: Duration = Duration::from_millis(250);
const SETTLE_NO_CHANGE: Duration = Duration::from_millis(400);
const SETTLE_MAX: Duration = Duration::from_millis(600);
const STALE_SETTLE_MAX: Duration = Duration::from_millis(300);
const CHANGE_RESTART_QUIET: Duration = Duration::from_millis(80);
const CHANGE_RESTART_MAX: Duration = Duration::from_millis(600);
const LOADING_FRAMES_PER_SECOND: u64 = 10;
const LOADING_WAIT: Duration = Duration::from_secs(20);
const SLOW_PAGE_LIMIT: Duration = Duration::from_secs(120);
const USAGE_DRAIN: Duration = Duration::from_secs(5);
const VIEW_STEPS: usize = 200;
const RESTART_NOTICE: &str = "iVnc was restarted, so applications may have been closed.";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Running,
    Paused,
    Done,
    Stopped,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    Takeover,
    User,
    Question,
    Limit,
    Stuck,
    Error,
    #[serde(alias = "disconnected")]
    Restarted,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskError {
    AppClosed,
    #[serde(untagged)]
    Model {
        kind: EngineErrorKind,
        #[serde(skip_serializing_if = "Option::is_none")]
        status: Option<u16>,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskMode {
    Careful,
    Balanced,
    Fast,
}

impl TaskMode {
    pub fn command_limit(self) -> usize {
        match self {
            Self::Careful => 1,
            Self::Balanced => 6,
            Self::Fast => 12,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskSettings {
    pub max_side: u32,
    pub coordinate_space: CoordinateSpace,
    pub mode: TaskMode,
    pub custom_instructions: Option<String>,
    pub effort: Option<String>,
    pub step_limit: usize,
    pub running_limit: Duration,
}

impl TaskSettings {
    fn context(&self, apps: bool) -> TaskContext {
        TaskContext::new(
            self.coordinate_space,
            self.mode.command_limit(),
            self.custom_instructions.as_deref(),
            apps,
        )
    }
}

impl Default for TaskSettings {
    fn default() -> Self {
        Self {
            max_side: 1280,
            coordinate_space: CoordinateSpace::ImagePixels,
            mode: TaskMode::Balanced,
            custom_instructions: None,
            effort: None,
            step_limit: 100,
            running_limit: Duration::from_secs(30 * 60),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    Acquire,
    Fetch,
    App,
    Model,
    Command,
    Wait,
    Settle,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActivityView {
    pub kind: ActivityKind,
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StepResult {
    Ok,
    Rejected(String),
    Stale,
    Preempted { partial: bool },
    Unknown,
    Skipped,
    Interrupted,
    Completed,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StepView {
    pub number: u64,
    pub kind: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<String>,
    pub result: StepResult,
    pub time_offset: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct RoundTimingView {
    pub picture_ready: Option<f64>,
    pub request_sent: Option<f64>,
    pub response_headers: Option<f64>,
    pub first_text: Option<f64>,
    pub first_command_complete: Option<f64>,
    pub first_command_result: Option<f64>,
    pub next_change: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Target {
    #[default]
    Desktop,
    None,
    App {
        id: String,
        name: String,
    },
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(transparent)]
pub(super) struct TaskPicture {
    pub number: u64,
    #[serde(skip)]
    pub jpeg: Arc<[u8]>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TaskView {
    #[serde(skip)]
    pub(super) target: Target,
    pub id: u64,
    #[serde(default)]
    pub conversation: u64,
    pub revision: u64,
    pub state: TaskState,
    pub reason: Option<PauseReason>,
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<TaskError>,
    pub request: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub corrections: Vec<String>,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub(super) picture: Option<TaskPicture>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<String>,
    pub question: Option<String>,
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tidying: bool,
    pub activity: Option<ActivityView>,
    pub steps: Vec<StepView>,
    pub usage: Usage,
    pub elapsed_running: f64,
    #[serde(default)]
    pub started_at: u64,
    pub ended_at: Option<u64>,
    pub last_round: RoundTimingView,
}

impl TaskView {
    pub(super) fn step_count(&self) -> u64 {
        self.steps.last().map_or(0, |step| step.number)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskRecord {
    pub(super) view: TaskView,
    #[serde(skip_serializing_if = "Option::is_none")]
    continuation: Option<Continuation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) utc_offset: Option<i16>,
    #[serde(default)]
    pub(super) corrections: Vec<String>,
    #[serde(default)]
    pub(super) notes: Vec<String>,
    #[serde(default)]
    pub(super) end_question: Option<String>,
    #[serde(default)]
    pub(super) started_apps: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Continuation {
    history: History,
    next_round: u64,
    next_turn: u64,
    next_command: u64,
    #[serde(default)]
    address_bar_possible: bool,
    steps_in_quota: usize,
    limit_running: Duration,
    no_valid_rounds: usize,
    repetition: Repetition,
    #[serde(flatten)]
    done_check: DoneCheck,
    #[serde(default)]
    cleanup: Option<AppCleanup>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct AppCleanup {
    pub original: Target,
    pub started: BTreeMap<String, String>,
    #[serde(default)]
    pub inherited: BTreeMap<String, String>,
}

impl AppCleanup {
    fn owns_windows(&self, id: &str) -> bool {
        self.started.contains_key(id)
            || (self.original.app_id() != id && self.inherited.contains_key(id))
    }
}

#[derive(Clone, Debug)]
pub struct RemainingApp {
    pub label: String,
    pub close_by: String,
}

pub(super) struct ListedApp {
    pub id: String,
    pub label: String,
    pub state: &'static str,
}

fn browser_suffix(title: &str) -> Option<&'static str> {
    [" - Google Chrome", " - Chromium", " — Mozilla Firefox"]
        .into_iter()
        .find(|suffix| title.ends_with(suffix))
}

fn address_line<'a>(scene: &SceneState, command: &'a Command) -> Option<&'a str> {
    let Command::Type { text } = command else {
        return None;
    };
    let title = page_title(scene)?;
    browser_suffix(title)?;
    let line = text
        .strip_suffix('\n')
        .map_or(text.as_str(), |s| s.trim_end_matches(' '));
    if line.trim_end_matches(' ').is_empty() || line.contains(char::is_control) {
        return None;
    }
    // An empty tab only takes an address or a search.
    if blank_tab(title) {
        Some(line)
    } else {
        web_address(line).map(|_| line)
    }
}

fn web_address(address: &str) -> Option<reqwest::Url> {
    if address.contains(char::is_whitespace) {
        return None;
    }
    let (http, rest) = match address.split_once("://") {
        Some((scheme, rest))
            if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") =>
        {
            (true, rest)
        }
        _ => (false, address),
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains(['@', '\\']) || authority.ends_with(':') {
        return None;
    }
    let url = reqwest::Url::parse(&format!("http://{rest}")).ok()?;
    let host = url.host_str()?;
    if http || host == "localhost" {
        return Some(url);
    }
    let endings = [
        "com", "cn", "org", "net", "io", "gov", "edu", "co", "uk", "jp", "de", "ai", "dev",
    ];
    let (_, suffix) = host.rsplit_once('.')?;
    if !host.starts_with("www.") && !endings.contains(&suffix) {
        return None;
    }
    let valid = host.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    });
    valid.then_some(url)
}

fn blank_tab(title: &str) -> bool {
    matches!(
        browser_suffix(title).and_then(|suffix| title.strip_suffix(suffix)),
        Some("New Tab" | "新标签页" | "新分頁")
    )
}

fn without_unread_count(title: &str) -> &str {
    let Some((count, rest)) = title.strip_prefix('(').and_then(|s| s.split_once(") ")) else {
        return title;
    };
    let digits = count.strip_suffix('+').unwrap_or(count);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        rest
    } else {
        title
    }
}

// Return the name and the full descriptor without Firefox's variable zoom scale.
fn image_file(title: &str) -> Option<(&str, &str)> {
    let title = without_unread_count(title);
    // Chrome leaves its own name out of the title in application windows.
    let suffix = browser_suffix(title).unwrap_or_default();
    let firefox = suffix == " — Mozilla Firefox";
    let mut descriptor = title.strip_suffix(suffix)?;
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if firefox {
        if let Some((base, scale)) = descriptor
            .strip_suffix("%)")
            .and_then(|s| s.rsplit_once(" — Scaled ("))
        {
            if !number(scale) {
                return None;
            }
            descriptor = base;
        }
    }
    let (name, details) = descriptor.strip_suffix(')')?.rsplit_once(" (")?;
    if name.trim().is_empty() {
        return None;
    }
    let dimensions = if firefox {
        let (kind, size) = details.split_once(" Image, ")?;
        if kind.trim().is_empty() {
            return None;
        }
        size.strip_suffix(" pixels")?
    } else {
        let (stem, extension) = name.rsplit_once('.')?;
        if stem.is_empty()
            || !matches!(
                extension.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "avif" | "ico"
            )
        {
            return None;
        }
        details
    };
    let (width, height) = dimensions.split_once(['×', 'x'])?;
    (number(width.trim()) && number(height.trim())).then_some((name, descriptor))
}

fn same_image(a: Option<&str>, b: Option<&str>) -> bool {
    let Some((a, b)) = a.zip(b) else {
        return false;
    };
    browser_suffix(a) == browser_suffix(b)
        && image_file(a)
            .zip(image_file(b))
            .is_some_and(|((_, a), (_, b))| a == b)
}

#[derive(Clone, Debug)]
struct TabStrip {
    suffix: &'static str,
    window: Option<uuid::Uuid>,
    width: u32,
    scale: f64,
    layout: TabLayout,
    single_blank: bool,
    jpeg: Arc<[u8]>,
    title_marks: Vec<u32>,
    kept_tabs: Vec<usize>,
    kept_clicks: Vec<usize>,
}

enum TabCleanup {
    NoExtra,
    FilledBlank,
    CloseTabs(&'static str),
    Compare(Arc<[u8]>),
    ExtraBehind(Arc<[u8]>),
}

const TAB_STRIP_HEIGHT: f64 = 44.0;
const TAB_TOLERANCE: f64 = 40.0;
const FINISH_CLOSE_TABS: &str = r#"You opened extra tabs in this browser. When you have everything the user asked for, reply closetabs and then done "answer" in the same reply. Until then, do not use closetabs. If the user asked for a page to stay open, write only done. Do not say in the answer that a page was left open."#;
const FINISH_REPLACE_TAB: &str = r#"You opened a page in the only tab of this browser. When you have everything the user asked for, reply replacetab and then done "answer" in the same reply. Until then, do not use replacetab. If the user asked for a page to stay open, write only done. Do not say in the answer that a page was left open."#;
const CLOSE_TABS_NOTICE: &str = "Reply closetabs now to close all the tabs you opened and keep the user's tabs. Only if one should stay open for the user, close the others one at a time.";
const CLOSE_ALL_TABS_NOTICE: &str = "This browser started with one empty tab, and you opened all the tabs it shows now. If the user only wanted information, reply closetabs now: it closes them all and brings the empty tab back. Only if the user wants a page left open, or one holds unsaved work, close the others one at a time and repeat done with the same answer.";
const UNCLEAR_TABS: &str =
    "Cannot identify all the user's tabs. Close extra tabs one at a time with key ctrl+w or the x.";
const KEEP_TABS: &str = "The user may want a tab left open. Close only unneeded tabs one at a time with key ctrl+w or the x.";
const NO_EXTRA_TABS: &str = "This window has no extra tabs. Leave its tabs open.";
const FILLED_BLANK: &str = "This browser started with one empty tab, and you opened a page in it. If the user only wanted information from this page, reply replacetab now: it brings the empty tab back. Only if the user wants the page itself left open, or it holds unsaved work, repeat done with the same answer.";

fn decode_picture(picture: &Picture) -> Option<image::DynamicImage> {
    image::load_from_memory_with_format(&picture.jpeg, image::ImageFormat::Jpeg).ok()
}

fn decode_chrome(picture: &Picture) -> Option<image::DynamicImage> {
    let title = picture.scene.focused_window_title.as_deref()?;
    if !matches!(
        browser_suffix(title),
        Some(" - Google Chrome" | " - Chromium")
    ) || picture.height == 0
    {
        return None;
    }
    decode_picture(picture).filter(|image| image.width() == picture.image_width)
}

fn image_pixels_per_logical_pixel(image: &image::DynamicImage, picture: &Picture) -> f64 {
    image.height() as f64 / picture.height as f64 * picture.scale
}

fn logical_click_point(
    x: f64,
    y: f64,
    space: CoordinateSpace,
    picture: &Picture,
) -> Option<(u32, u32)> {
    let (x, y) = point_to_desktop(
        x,
        y,
        space,
        (picture.image_width, picture.image_height),
        (picture.width, picture.height),
    )
    .ok()?;
    Some((
        (x as f64 / picture.scale) as u32,
        (y as f64 / picture.scale) as u32,
    ))
}

#[derive(Clone, Copy, Debug, Default)]
struct TabLayout {
    plus_x: Option<f64>,
    count: Option<usize>,
}

impl TabLayout {
    fn readable(self) -> bool {
        self.count.is_some() || self.plus_x.is_some()
    }

    fn extra_tabs(self, now: Self) -> Option<bool> {
        // After a mouse close, Chrome can keep the tabs narrow until the pointer leaves.
        if let Some((before, after)) = self.count.zip(now.count) {
            return Some(after > before);
        }
        Some(now.plus_x? > self.plus_x? + TAB_TOLERANCE)
    }

    fn decreased_to(self, now: Self) -> bool {
        if let Some((before, after)) = self.plus_x.zip(now.plus_x) {
            return after + TAB_TOLERANCE < before;
        }
        self.count
            .zip(now.count)
            .is_some_and(|(before, after)| after < before)
    }
}

#[derive(Debug, Default)]
struct TabMeasurement {
    layout: TabLayout,
    marks: Vec<u32>,
    // A hint for the prompt only. The command always finds its own target on a fresh picture.
    can_close_extra: OnceLock<bool>,
}

impl TabMeasurement {
    fn read(picture: &Picture) -> Self {
        let Some(image) = decode_chrome(picture) else {
            return Self::default();
        };
        let scale = image_pixels_per_logical_pixel(&image, picture);
        Self::measure(&image, picture, scale)
    }

    fn measure(image: &image::DynamicImage, picture: &Picture, scale: f64) -> Self {
        let marks = tab_title::marks(image, picture, scale);
        Self {
            layout: TabLayout {
                plus_x: TabStrip::plus_x(image, scale),
                count: tab_title::count(&marks),
            },
            marks,
            can_close_extra: OnceLock::new(),
        }
    }
}

impl TabStrip {
    // In Chrome and Chromium the last mark before the window controls is the
    // new-tab button. Return logical pixels, independent of screenshot scale.
    fn plus_x(image: &image::DynamicImage, scale: f64) -> Option<f64> {
        use image::{GenericImageView, Pixel};

        let px = |n: f64| (n * scale).round() as u32;
        let rows = px(10.0)..px(30.0);
        let end = image.width().checked_sub(px(50.0))?;
        if rows.is_empty() || rows.end > image.height() || end <= px(50.0) {
            return None;
        }
        let luma = |x, y| image.get_pixel(x, y).to_luma()[0];
        let background = luma(end - 1, rows.start);
        let x = (0..end)
            .rev()
            .find(|&x| rows.clone().any(|y| luma(x, y).abs_diff(background) > 60))?;
        // Once the row fills up, adding a tab can shrink the others in place.
        (end - x > px(50.0)).then_some(x as f64 / scale)
    }

    fn capture(picture: &Picture) -> Option<Self> {
        let title = picture.scene.focused_window_title.as_deref()?;
        browser_suffix(title)?;
        if picture.scene.window_count != 1 || picture.height == 0 {
            return None;
        }
        let image = decode_picture(picture)?;
        let scale = image_pixels_per_logical_pixel(&image, picture);
        Self::from_image(picture, &image, scale)
    }

    fn from_image(picture: &Picture, image: &image::DynamicImage, scale: f64) -> Option<Self> {
        let title = picture.scene.focused_window_title.as_deref()?;
        let suffix = browser_suffix(title)?;
        let height = ((TAB_STRIP_HEIGHT * scale).round() as u32).clamp(1, image.height());
        let strip = image.crop_imm(0, 0, image.width(), height);
        let tabs = match suffix {
            " - Google Chrome" | " - Chromium" => TabMeasurement::measure(&strip, picture, scale),
            _ => TabMeasurement::default(),
        };
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80)
            .encode_image(&strip)
            .ok()?;
        Some(Self {
            suffix,
            window: picture.scene.focused_window_key,
            width: image.width(),
            scale: picture.scale,
            layout: tabs.layout,
            // Chrome's first full-width tab puts the + near 292, the second near 530.
            single_blank: blank_tab(title)
                && tabs
                    .layout
                    .plus_x
                    .is_some_and(|x| (x - 292.0).abs() <= TAB_TOLERANCE),
            jpeg: jpeg.into(),
            title_marks: tabs.marks,
            kept_tabs: Vec::new(),
            kept_clicks: Vec::new(),
        })
    }

    fn matches(&self, picture: &Picture) -> bool {
        picture.image_width == self.width
            && picture.scale == self.scale
            && picture.scene.window_count == 1
            && self
                .window
                .zip(picture.scene.focused_window_key)
                .is_none_or(|(a, b)| a == b)
            && picture
                .scene
                .focused_window_title
                .as_deref()
                .is_some_and(|title| title.ends_with(self.suffix))
    }

    fn started_empty(&self) -> bool {
        self.single_blank && self.layout.count == Some(1)
    }

    fn close_target(&self, now: &TabMeasurement) -> Option<usize> {
        if now.layout.count? <= self.layout.count? {
            return None;
        }
        if self.started_empty() {
            tab_title::rightmost_page(&self.title_marks, &now.marks)
        } else {
            tab_title::rightmost_extra(&self.title_marks, &now.marks)
        }
    }

    fn can_close_extra(&self, now: &TabMeasurement) -> bool {
        *now.can_close_extra
            .get_or_init(|| self.close_target(now).is_some())
    }

    fn extra_tabs(
        &self,
        picture: &Picture,
        measurement: &OnceCell<TabMeasurement>,
    ) -> Option<bool> {
        if !self.matches(picture) || !self.layout.readable() {
            return None;
        }
        let now = measurement
            .get_or_init(|| TabMeasurement::read(picture))
            .layout;
        self.layout.extra_tabs(now)
    }

    fn filled_blank_tab(&self, picture: &Picture) -> bool {
        self.single_blank
            && !picture
                .scene
                .focused_window_title
                .as_deref()
                .is_some_and(blank_tab)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WindowHistory(Option<String>, usize, #[serde(skip)] Option<uuid::Uuid>);

impl From<&SceneState> for WindowHistory {
    fn from(scene: &SceneState) -> Self {
        Self(
            scene.focused_window_title.clone(),
            scene.window_count,
            scene.focused_window_key,
        )
    }
}

impl WindowHistory {
    fn protects_window(&self, focus: Option<uuid::Uuid>, count: usize) -> bool {
        let Self(_, first_count, first_key) = self;
        // Window keys do not survive a restart. Only an extra window can then be closed.
        first_key
            .zip(focus)
            .map_or(count <= *first_count, |(a, b)| a == b)
    }
}

enum CloseWatch {
    AnyChangeSince(Instant),
    // A hover on the x can repaint the strip before the tab actually closes.
    Tab { layout: TabLayout, scale: f64 },
}

struct PendingClose {
    command: u64,
    watch: CloseWatch,
    returned: Option<Duration>,
    window: WindowHistory,
}

impl PendingClose {
    fn expired(&self, elapsed: Duration) -> bool {
        let retry = match self.watch {
            CloseWatch::AnyChangeSince(_) => CLOSE_RETRY,
            CloseWatch::Tab { .. } => TAB_CLOSE_RETRY,
        };
        self.returned
            .is_some_and(|at| elapsed.saturating_sub(at) >= retry)
    }

    fn waiting(&self, elapsed: Duration) -> bool {
        self.returned.is_some() && !self.expired(elapsed)
    }

    fn window_changed(&self, scene: &SceneState) -> bool {
        let WindowHistory(title, count, key) = &self.window;
        *key != scene.focused_window_key
            || *count != scene.window_count
            || match self.watch {
                CloseWatch::Tab { .. } => {
                    title.as_deref().map(without_unread_count) != page_title(scene)
                }
                CloseWatch::AnyChangeSince(_) => *title != scene.focused_window_title,
            }
    }
}

// Kept outside DoneCheck because a saved continuation copies it.
#[derive(Default)]
struct AnswerPicture {
    kept: Option<TaskPicture>,
    // Picture preceding the last successful input, cleared by closing.
    last_work: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct DoneCheck {
    #[serde(rename = "done_check_used")]
    used: bool,
    rechecks: u8,
    #[serde(skip)]
    retried_cleanup: bool,
    #[serde(skip)]
    cleanup_failed: bool,
    input_since_check: bool,
    next_command_at_check: u64,
    answer: Option<String>,
    shown: bool,
    // A trailing done can be visible before a close yields control back
    // to the model. Keep it separate from the model's cleanup checks.
    #[serde(skip_serializing_if = "Option::is_none")]
    closing_answer: Option<String>,
    progress: CleanupProgress,
    closed_window: bool,
    changed_app: bool,
    strips_rejected: bool,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    kept_apps: BTreeSet<String>,
    first_windows: BTreeMap<String, WindowHistory>,
    /// Applications whose windows no longer look as at first.
    changed_windows: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CleanupProgress {
    rounds: usize,
    stalled: usize,
    blocked: usize,
    #[serde(skip)]
    previous: Option<(usize, TabLayout)>,
}

impl CleanupProgress {
    fn observe(&mut self, windows: usize, tabs: TabLayout) {
        if let Some((previous, layout)) = self.previous.replace((windows, tabs)) {
            if windows < previous || layout.decreased_to(tabs) {
                self.stalled = 0;
            }
        }
    }

    fn count(&mut self, round: &Round) {
        if round.input_started == 0
            && round.records.iter().any(|r| {
                matches!(
                    r.outcome,
                    CommandOutcome::KeptOpen | CommandOutcome::KeptTab
                )
            })
        {
            return;
        }
        self.rounds += 1;
        if round
            .records
            .iter()
            .any(|r| matches!(r.outcome, CommandOutcome::Painted(_)))
        {
            self.blocked += 1;
        }
        if round.records.iter().any(|r| {
            r.outcome == CommandOutcome::Ok
                && matches!(r.command, Command::ReplaceTab | Command::Close { .. })
        }) {
            self.stalled = 0;
        } else if !round.waiting_for_tab_close() && !(round.pending_tab && round.wait_only()) {
            self.stalled += 1;
        }
    }

    fn exhausted(&self, awaiting_picture: bool) -> bool {
        self.rounds >= 20 || self.blocked >= 3 || (!awaiting_picture && self.stalled >= 8)
    }
}

impl Target {
    fn app_id(&self) -> &str {
        match self {
            Target::Desktop | Target::None => "",
            Target::App { id, .. } => id,
        }
    }
}

impl DoneCheck {
    fn observe(&mut self, id: &str, picture: &Picture) -> bool {
        if self.changed_windows.contains(id) {
            return false;
        }
        let scene = &picture.scene;
        if let Some(WindowHistory(title, count, _)) = self.first_windows.get(id) {
            (title != &scene.focused_window_title || *count != scene.window_count)
                && self.changed_windows.insert(id.to_owned())
        } else {
            self.first_windows.insert(id.to_owned(), scene.into());
            true
        }
    }

    fn protects_page(&self, id: &str, title: Option<&str>, focus: Option<uuid::Uuid>) -> bool {
        // Window keys are session-local. After a restart only the title survives.
        matches!(self.first_windows.get(id), Some(WindowHistory(Some(first), _, key))
            if browser_suffix(first).is_some()
                && title.map(without_unread_count) == Some(without_unread_count(first))
                && key.zip(focus).is_none_or(|(a, b)| a == b))
    }

    /// A stopped application leaves no windows to clean up.
    fn forget_app(&mut self, id: &str) {
        self.kept_apps.remove(id);
        self.first_windows.remove(id);
        self.changed_windows.remove(id);
    }

    fn can_check_cleanup(&self) -> bool {
        !self.used || (self.input_since_check && self.rechecks < 2)
    }

    fn needs_cleanup(&self, remaining: &[RemainingApp], next_command: u64) -> bool {
        self.can_check_cleanup()
            && (!remaining.is_empty() || (next_command > 1 && !self.changed_windows.is_empty()))
    }

    fn cleaning_up(&self) -> bool {
        // Command numbers start at one. Even a bare `done` can start cleanup.
        self.next_command_at_check != 0
    }

    fn has_kept_answer(&self) -> bool {
        self.cleaning_up() && self.answer.is_some()
    }

    fn shown_answer(&self) -> Option<&String> {
        self.closing_answer
            .as_ref()
            .or(self.answer.as_ref())
            .filter(|_| self.shown)
    }

    fn keep_answer(
        &mut self,
        text: Option<&str>,
        picture: Option<&TaskPicture>,
        answer_picture: &mut AnswerPicture,
        pages: &mut WebPages,
        reply: Option<&Round>,
    ) -> bool {
        let text = text.filter(|answer| !answer.trim().is_empty());
        let kept = self.answer.is_some() || self.closing_answer.is_some();
        // Only the original reply can confirm a held answer. Automatic
        // closetabs clicks and their timeout belong to that same reply.
        if let Some(round) = reply {
            self.shown |= kept
                || (text.is_some()
                    && !round.records.iter().any(|r| {
                        r.outcome != CommandOutcome::ScrollBlocked && real_input(&r.command)
                    }));
        }
        // An input in the same reply as done acts on that very picture.
        let replace = if !kept {
            text.is_some()
        } else {
            answer_picture
                .last_work
                .is_some_and(|n| answer_picture.kept.as_ref().is_none_or(|p| n >= p.number))
        };
        if replace {
            answer_picture.kept = picture.cloned();
            // A confirming done can replace a tentative answer's picture.
            pages.frozen = false;
        }
        pages.visit();
        pages.frozen = kept || text.is_some();
        if let Some(answer) = text {
            if reply.is_some_and(|r| r.seed.closing_tabs.is_some() || r.app.is_some()) {
                self.closing_answer = Some(answer.to_owned());
            } else {
                self.closing_answer = None;
                self.answer = Some(answer.to_owned());
            }
            return true;
        }
        false
    }

    fn can_retry_cleanup(&self, round: &Round) -> bool {
        self.cleaning_up()
            && !self.retried_cleanup
            && (!round.invalid.is_empty() || (self.cleanup_failed && round.input_started == 0))
    }

    fn given(&mut self, next_command: u64) {
        if self.used {
            self.rechecks += 1;
        }
        self.used = true;
        self.retried_cleanup = false;
        self.cleanup_failed = false;
        self.input_since_check = false;
        self.next_command_at_check = next_command;
        self.changed_app = false;
    }

    fn can_finish_after_close(&self, next_command: u64) -> bool {
        // Closing shortcuts and stale input also advance the command number.
        self.used
            && self.answer.is_some()
            && self.next_command_at_check == next_command
            && self.changed_windows.is_empty()
    }

    fn reminds_answer(&self) -> bool {
        self.closed_window || self.changed_app
    }

    fn answer_notice(&self, tabs: Option<&TabCleanup>) -> Option<String> {
        let answer: String = self.answer.as_ref()?.chars().take(600).collect();
        if matches!(tabs, Some(TabCleanup::NoExtra)) {
            return Some(format!(
                "Your answer {answer:?} is kept for the user. There is nothing left to close in this window. After any other cleanup, write done with this answer and do not open a page again."
            ));
        }
        if let Some(TabCleanup::CloseTabs(notice)) = tabs {
            return Some(format!(
                "Your answer {answer:?} is kept for the user. {notice}"
            ));
        }
        if matches!(tabs, Some(TabCleanup::ExtraBehind(_))) {
            return Some(format!(
                "Your answer {answer:?} is kept for the user. It is final: do not check or compare anything again and do not open any page. The page shown was open before the task and stays. The tab strip still has extra tabs that you opened; the narrow extra picture shows the strip when the task began. Reply with one click on the x of an extra tab."
            ));
        }
        let with_strip = matches!(tabs, Some(TabCleanup::Compare(_)));
        if !with_strip && !self.reminds_answer() {
            return None;
        }
        if with_strip {
            return Some(format!(
                "Your answer {answer:?} is kept for the user. The narrow extra picture shows the tab strip of this window when the task began; the other picture shows it now. If there are more tabs now than then, close an extra one: key ctrl+w if it is the tab shown, otherwise click the x on it. If there are as many tabs as then, everything you opened is closed: write done with this answer and do not open a page again to check it. Go on with the task only if this answer does not yet give what the user asked for."
            ));
        }
        Some(format!(
            "Your answer {answer:?} is kept for the user; you need not see it again. If the task is complete, only close what is left of what you opened, then write done with this answer."
        ))
    }
}

#[derive(Clone, Debug)]
struct CleanupCheck {
    remaining: Vec<RemainingApp>,
    had_input: bool,
    recheck_tabs: bool,
    given: bool,
}

fn mentions(request: &str, english: &[&str], chinese: &[&str]) -> bool {
    request
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|word| english.iter().any(|w| word.eq_ignore_ascii_case(w)))
        || chinese.iter().any(|word| request.contains(word))
}

fn may_want_app_open(request: &str) -> bool {
    let english = [
        "open", "opened", "start", "launch", "run", "running", "keep", "leave",
    ];
    let chinese = [
        "打开",
        "开着",
        "启动",
        "运行",
        "开启",
        "保留",
        "留着",
        "别关",
        "不要关",
        "不关",
    ];
    mentions(request, &english, &chinese)
}

// A page can be a means to an answer. Skip cleanup only if opening it is
// the whole request. The broader keep-open guard above still applies.
fn asks_to_open(request: &str) -> bool {
    let request = request.to_ascii_lowercase();
    let mut rest = request.trim_start();
    while let Some(next) = ["请", "帮我", "麻烦", "给我", "你", "能不能", "可以", "能"]
        .iter()
        .find_map(|prefix| rest.strip_prefix(prefix))
    {
        rest = next.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '，'));
    }
    if let Some(object) = rest.strip_prefix("打开") {
        return plain_open_object(object);
    }
    let Some((prefix, object)) = request.split_once("open") else {
        return false;
    };
    let word_char = |c: char| c.is_alphanumeric() || c == '_';
    if prefix.ends_with(word_char) || object.starts_with(word_char) {
        return false;
    }
    let mut words = prefix
        .split(|c| !word_char(c))
        .filter(|word| !word.is_empty());
    while let Some(word) = words.next() {
        match word {
            "please" | "just" | "now" | "hey" | "hi" => {}
            "can" | "could" | "would" if words.next() == Some("you") => {}
            _ => return false,
        }
    }
    plain_open_object(object)
}

fn plain_open_object(object: &str) -> bool {
    let english = [
        "and", "then", "to", "so", "but", "or", "after", "before", "until", "tell", "find",
        "check", "see", "show", "read", "look", "search", "click", "log", "sign", "buy", "play",
        "what", "when", "how", "which", "who", "where", "why", "if", "whether",
    ];
    let chinese = [
        "并",
        "然后",
        "再",
        "后",
        "看",
        "查",
        "找",
        "搜",
        "告诉",
        "说",
        "读",
        "点",
        "登录",
        "买",
        "播放",
        "多少",
        "几",
        "什么",
        "哪",
        "怎么",
        "是否",
        "有没有",
        "和",
        "与",
        "及",
    ];
    let punctuation = |c: char| ",;:?!.，；：？！。、".contains(c);
    let object = object.trim_end_matches(|c: char| c.is_whitespace() || punctuation(c));
    if object.contains(['\n', '\r', '，', '；', '：', '？', '！', '。', '、']) {
        return false;
    }
    let mut has_name = false;
    let mut has_url = false;
    for word in object.split_whitespace() {
        let word = word.trim_matches(['"', '\'', '<', '>', '“', '”']);
        // Ignore words and punctuation inside the URL, but not a sentence
        // break between the URL and another instruction.
        if let Some(address) = ["https://", "http://", "www."]
            .iter()
            .find_map(|prefix| word.strip_prefix(prefix))
        {
            if has_url || !address.contains(char::is_alphanumeric) || word.ends_with(punctuation) {
                return false;
            }
            has_url = true;
            continue;
        }
        if word == "&" || mentions(word, &english, &chinese) {
            return false;
        }
        if word.char_indices().any(|(i, c)| {
            punctuation(c)
                && !(c == '.'
                    && word[..i].ends_with(char::is_alphanumeric)
                    && word[i + 1..].starts_with(char::is_alphanumeric))
        }) {
            return false;
        }
        has_name |= word.contains(char::is_alphanumeric)
            && !matches!(word, "please" | "for" | "me" | "吗" | "吧");
    }
    has_name || has_url
}

fn mentions_closing(request: &str) -> bool {
    let request = request.to_ascii_lowercase();
    let word_char = |c: char| c.is_alphanumeric() || c == '_';
    let english = [
        "close", "closed", "closing", "quit", "quitting", "exit", "exiting",
    ];
    english.iter().any(|word| {
        request.match_indices(word).any(|(i, _)| {
            let before = &request[..i];
            let previous = before
                .trim_end()
                .rsplit(|c| !word_char(c) && c != '\'' && c != '’')
                .next()
                .unwrap_or_default();
            !before.ends_with(word_char)
                && !request[i + word.len()..].starts_with(word_char)
                && !previous.ends_with("n't")
                && !previous.ends_with("n’t")
                && !matches!(
                    previous,
                    "not" | "dont" | "never" | "without" | "no" | "avoid"
                )
        })
    }) || ["关闭", "关掉", "关上", "退出"].iter().any(|word| {
        request.match_indices(word).any(|(i, _)| {
            let before = request[..i].trim_end();
            ![
                "不", "不要", "别", "勿", "不用", "无需", "禁止", "不得", "不能", "不可", "避免",
            ]
            .iter()
            .any(|negation| before.ends_with(negation))
        })
    })
}

fn current_requests<'a>(request: &'a str, history: &'a History) -> impl Iterator<Item = &'a str> {
    // The first text in the history may also hold the earlier tasks of the conversation.
    std::iter::once(request).chain(history.user_texts().skip(1))
}

fn names_app(request: &str, name: &str) -> bool {
    // Chinese text can border a name directly, as in 打开Mail.
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let name = name.to_lowercase();
    !name.is_empty()
        && request.match_indices(&name).any(|(i, _)| {
            (!name.starts_with(word) || !request[..i].ends_with(word))
                && (!name.ends_with(word) || !request[i + name.len()..].starts_with(word))
        })
}

fn app_cleanup_notice(
    request: &str,
    history: &History,
    remaining: &[RemainingApp],
    had_input: bool,
) -> String {
    let mut text = String::new();
    if had_input {
        text.push_str("Check the result in this new picture first. ");
    }
    text.push_str("Before the user gets this answer, clean up.");
    if !remaining.is_empty() {
        let request = current_requests(request, history)
            .collect::<Vec<_>>()
            .join("\n");
        let may_want_open = may_want_app_open(&request);
        let request: String = request.chars().take(600).collect();
        text.push_str(&format!(" The request was: {request:?}"));
        for app in remaining {
            if may_want_open {
                text.push_str(&format!(
                    " You started {}; it still runs. If the request says to open or start it, the user wants it open: leave it. Otherwise close it: close {:?}.",
                    app.label, app.close_by
                ));
            } else {
                text.push_str(&format!(
                    " You started {} for this task and it still runs. Reply close {:?} now, unless the request itself says to open it or leave it open.",
                    app.label, app.close_by
                ));
            }
        }
    }
    text
}

fn cleanup_notice(
    request: &str,
    history: &History,
    remaining: &[RemainingApp],
    had_input: bool,
    tabs: Option<&TabCleanup>,
) -> String {
    let mut text = app_cleanup_notice(request, history, remaining, had_input);
    if let Some(TabCleanup::FilledBlank) = tabs {
        text.push(' ');
        text.push_str(FILLED_BLANK);
        return text;
    }
    if let Some(TabCleanup::NoExtra) = tabs {
        text.push_str(&format!(
            " {NO_EXTRA_TABS} If nothing else is left to close, repeat done with the same answer."
        ));
        return text;
    }
    if let Some(TabCleanup::CloseTabs(notice)) = tabs {
        text.push(' ');
        text.push_str(notice);
        return text;
    }
    if let Some(TabCleanup::Compare(_)) = tabs {
        text.push_str(" The narrow extra picture shows the tab strip of this window when the task began; the other picture shows it now. Compare the two. A tab that was already there belongs to the user and stays, even if it shows another page now. If there are more tabs now than then, you opened the extra ones: close one now, with key ctrl+w if it is the tab shown, otherwise click the x on it. If there are as many tabs as then, repeat done with the same answer.");
        return text;
    }
    text.push_str(" Close temporary tabs, windows and dialogs you opened");
    if !remaining.is_empty() {
        text.push_str(" too");
    }
    text.push_str(", one per reply (key ctrl+w closes the current tab; if a page you opened is in the only tab of a browser that was already open, use replacetab instead). Leave what was open before, what the user asked to have open and anything unsaved. If nothing is left to close, repeat done with the same answer.");
    text
}

impl TaskRecord {
    pub(super) fn valid(&self, id: u64, ended: bool) -> bool {
        self.view.id == id
            && terminal(self.view.state) == ended
            && self.view.ended_at.is_some() == ended
            && self.continuation.is_none() == ended
            && Duration::try_from_secs_f64(self.view.elapsed_running).is_ok()
    }

    pub(super) fn restart(&mut self) {
        let view = &mut self.view;
        if let Some(saved) = &self.continuation {
            view.corrections = saved
                .history
                .user_texts()
                .skip(1)
                .map(str::to_owned)
                .collect();
            if saved.done_check.shown_answer().is_some() {
                self.stop(super::service::timestamp());
                return;
            }
        }
        if view.reason == Some(PauseReason::Limit) {
            if let Some(saved) = &mut self.continuation {
                saved.steps_in_quota = 0;
                saved.limit_running = Duration::ZERO;
            }
        }
        view.revision += 1;
        view.state = TaskState::Paused;
        view.reason = Some(PauseReason::Restarted);
        view.detail = None;
        view.error = None;
        view.activity = None;
        if view.summary.is_none() {
            let action = view.steps.iter().rev().find(|step| step.kind != "round");
            view.summary = Some(action.map_or(&view.request, |step| &step.text).clone());
        }
    }

    fn remember(&mut self, history: &History, cleanup: Option<&AppCleanup>) {
        self.utc_offset = history.utc_offset;
        self.corrections = history.user_texts().skip(1).map(str::to_owned).collect();
        self.notes = history.notes().to_vec();
        if let Some(cleanup) = cleanup {
            self.started_apps.clone_from(&cleanup.started);
        }
    }

    pub(super) fn stop(&mut self, timestamp: u64) {
        self.view.state = TaskState::Stopped;
        if let Some(saved) = self.continuation.take() {
            if let Some(answer) = saved.done_check.shown_answer() {
                self.view.state = TaskState::Done;
                self.view.summary = Some(answer.clone());
            }
            self.remember(&saved.history, saved.cleanup.as_ref());
        }
        self.end_question = self.view.question.take();
        self.view.revision += 1;
        self.view.tidying = false;
        self.view.reason = None;
        self.view.detail = None;
        self.view.error = None;
        self.view.activity = None;
        self.view.ended_at = Some(timestamp);
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CursorKind {
    Moving,
    Click,
}

#[derive(Clone, Debug)]
pub struct Annotation {
    pub task_id: u64,
    pub target: Target,
    pub drawing: Drawing,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AcquireInput {
    Acquired { lease: u64 },
    Busy,
    Unavailable(String),
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct Retarget {
    pub target: Target,
    pub wait_for_window: bool,
    pub(crate) skills: crate::apps::skills::Snapshot,
}

#[derive(Clone, Debug)]
pub struct CloseApp {
    pub(super) id: String,
    pub(super) generation: String,
}

#[derive(Clone, Debug, Default)]
pub struct RunningApps {
    pub others: Vec<String>,
    pub with_windows: Vec<String>,
    pub current_running: bool,
    pub launch_error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct FetchSuccess {
    pub picture: Picture,
    pub zoom: Option<Picture>,
    pub running_apps: Option<Result<RunningApps, String>>,
}

#[derive(Clone, Debug)]
pub enum Input {
    Start {
        text: String,
    },
    Say {
        text: String,
    },
    Pause,
    Resume,
    Stop,
    Port(AgentPortEvent),
    Listed {
        epoch: u64,
        result: Result<String, String>,
    },
    AppStarted {
        id: String,
        generation: String,
    },
    ReturningForClose {
        epoch: u64,
        replacement: Retarget,
        app: CloseApp,
    },
    Closed {
        epoch: u64,
        result: Result<String, String>,
    },
    AppsChecked {
        turn: u64,
        text: Option<String>,
        remaining: Vec<RemainingApp>,
    },
    NoteReturnChecked {
        epoch: u64,
        same_running_app: bool,
    },
    Retargeted {
        epoch: u64,
        result: Result<Option<Retarget>, String>,
    },
    Acquire {
        epoch: u64,
        result: AcquireInput,
    },
    Fetch {
        epoch: u64,
        round: u64,
        result: Result<FetchSuccess, String>,
    },
    RunningApps {
        epoch: u64,
        round: u64,
        result: Result<RunningApps, String>,
        remaining: Option<Vec<RemainingApp>>,
    },
    ActSend {
        epoch: u64,
        turn: u64,
        command: u64,
        result: Result<(), String>,
    },
    Engine {
        epoch: u64,
        turn: u64,
        event: EngineEvent,
        timing: TurnTiming,
    },
    Tick,
}

#[derive(Clone, Debug)]
pub enum Effect {
    List {
        epoch: u64,
    },
    Close {
        epoch: u64,
        name: String,
    },
    CheckApps {
        turn: u64,
        text: Option<String>,
    },
    CheckNoteReturn {
        epoch: u64,
        name: String,
        id: String,
    },
    Retarget {
        epoch: u64,
        name: String,
    },
    ReplacePort {
        epoch: u64,
    },
    Acquire {
        epoch: u64,
    },
    Release {
        lease: u64,
    },
    Fetch {
        epoch: u64,
        round: u64,
        max_side: u32,
        zoom: Option<NormalizedRect>,
    },
    RunningApps {
        epoch: u64,
        round: u64,
    },
    StartTurn {
        epoch: u64,
        turn: u64,
        request: super::engine::TurnRequest,
    },
    CancelTurn {
        epoch: u64,
        turn: u64,
    },
    Act {
        epoch: u64,
        turn: u64,
        command: u64,
        frame: u64,
        focus: Option<uuid::Uuid>,
        action: AgentAction,
    },
    Save(Box<TaskRecord>),
    PublishView(TaskView),
    Annotate(Annotation),
    PublishCursor {
        x: f64,
        y: f64,
        kind: CursorKind,
    },
}

#[derive(Clone, Copy, Debug)]
enum TabCloseStep {
    Find,
    Click { expected: usize },
    RestoreBlank,
    // A standalone replacetab should leave the tab count unchanged.
    Replace(TabLayout),
}

#[derive(Clone, Debug)]
struct ClosingTabs {
    step: TabCloseStep,
    clicks: usize,
    deadline: Instant,
    done: Option<Option<String>>,
    picture: Option<TaskPicture>,
}

#[derive(Clone, Debug)]
struct RoundSeed {
    logical: u64,
    notices: Vec<String>,
    done_check: Option<CleanupCheck>,
    closing_tabs: Option<ClosingTabs>,
    click_y: Option<f64>,
    only_tidied: bool,
    zoom: Option<NormalizedRect>,
    zoom_counted_in_reply: bool,
    after_submit: bool,
    change_restart_used: bool,
}

fn navigation_reminder(notice: &str) -> bool {
    matches!(
        notice,
        BACK_AND_FORTH_NOTICE
            | BACK_AND_FORTH_NOTES_NOTICE
            | SWITCHING_NOTICE
            | SWITCHING_NOTES_NOTICE
    )
}

fn screen_return_notice(n: usize, notes: &[String]) -> String {
    if notes.is_empty() {
        return format!("This screen came back {n} times after the same action. Look at what it shows. A login, a verification code or a captcha: only the user can do that, your reply must be ask, telling the user what to do on this screen; the task goes on after that. A value the task needs that is not under Remembered notes: your reply must start with note \"that value\". A field for a value you already noted: click it and type the value now. The task is already finished here: done.");
    }

    const NOTE_CHARS: usize = 120;
    let notes = notes[notes.len().saturating_sub(3)..]
        .iter()
        .map(|note| {
            let line = note.replace("\r\n", " ").replace(['\r', '\n'], " ");
            if line.chars().count() > NOTE_CHARS {
                format!("{}…", line.chars().take(NOTE_CHARS - 1).collect::<String>())
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("; ");
    let notes = notes.trim_end();
    let stop = if notes.ends_with(['.', '。']) {
        ""
    } else {
        "."
    };
    format!("You keep switching between the same screens and came back to this one {n} times. You already noted: {notes}{stop} Going back shows nothing new. Your reply must not switch again: if this screen has an empty field for that value, click the field and type it now; otherwise do the next step of the task here, or done. Only if this screen asks for a login, a verification code or a captcha: reply ask and tell the user what to do on it.")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreflightStage {
    Acquire,
    AcquireWait,
    Fetch,
    WindowWait,
    RunningApps,
}

#[derive(Debug, Default)]
struct PreparedPicture {
    strip: Option<TabStrip>,
    tabs: Option<TabMeasurement>,
    page: Option<page_loading::Page>,
}

#[derive(Clone, Debug)]
struct Preflight {
    seed: RoundSeed,
    prepared: Option<Arc<OnceLock<PreparedPicture>>>,
    stage: PreflightStage,
    acquire_started: Instant,
    next_acquire: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Preflight,
    Round,
    Loading,
    Settling,
    ChangeSettling,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CommandOutcome {
    Ok,
    Listed(String),
    Rejected(String),
    ProtectedClose(&'static str),
    KeptOpen,
    KeptTab,
    WaitingForTabClose,
    Painted(usize),
    ScrollBlocked,
    WaitedForClicks(Duration),
    Stale,
    Preempted { partial: bool },
    Unknown,
    Skipped,
    Interrupted,
}

impl CommandOutcome {
    fn withheld(&self) -> bool {
        matches!(
            self,
            Self::ProtectedClose(_)
                | Self::KeptTab
                | Self::WaitingForTabClose
                | Self::Painted(_)
                | Self::ScrollBlocked
                | Self::WaitedForClicks(_)
        )
    }

    fn from_action(result: &ActionResult) -> Self {
        match result {
            ActionResult::Ok => Self::Ok,
            ActionResult::Rejected(reason) => Self::Rejected(reason.clone()),
            ActionResult::Stale => Self::Stale,
            ActionResult::Preempted { partial } => Self::Preempted { partial: *partial },
            ActionResult::Unknown => Self::Unknown,
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Ok => "ok".into(),
            Self::Listed(list) => list.clone(),
            Self::Rejected(reason) => format!("rejected: {reason}"),
            Self::ProtectedClose(reason) => format!("not done: {reason}"),
            Self::KeptOpen => "not closed: the user asked to open it, so leave it open. Go on with the task or write done. Only if the user also asked to close it, repeat the close.".into(),
            Self::KeptTab => "not clicked: this tab was open before the task, so leave it open. Close only tabs you opened. Only if the user asked to close this one, repeat the click.".into(),
            Self::WaitingForTabClose => "not pressed: the screen does not yet show that the last tab was closed. Reply wait 2000 then look.".into(),
            Self::Painted(_) => "not clicked: this spot did not react before and still looks the same, so scroll past the picture, open another page, or write done.".into(),
            Self::ScrollBlocked => "not run, see the notice above".into(),
            Self::WaitedForClicks(_) => "not clicked: waited instead, an earlier click may still be working".into(),
            Self::Stale => "stale".into(),
            Self::Preempted { partial } => {
                if *partial {
                    "preempted after partial input".into()
                } else {
                    "preempted".into()
                }
            }
            Self::Unknown => "unknown".into(),
            Self::Skipped => "skipped".into(),
            Self::Interrupted => "interrupted".into(),
        }
    }

    fn step_result(&self) -> StepResult {
        match self {
            Self::Ok | Self::Listed(_) => StepResult::Ok,
            Self::Rejected(reason) => StepResult::Rejected(reason.clone()),
            Self::ProtectedClose(_)
            | Self::KeptOpen
            | Self::KeptTab
            | Self::WaitingForTabClose
            | Self::ScrollBlocked
            | Self::WaitedForClicks(_) => StepResult::Rejected(self.text()),
            Self::Painted(_) => StepResult::Rejected("picture_button".into()),
            Self::Stale => StepResult::Stale,
            Self::Preempted { partial } => StepResult::Preempted { partial: *partial },
            Self::Unknown => StepResult::Unknown,
            Self::Skipped => StepResult::Skipped,
            Self::Interrupted => StepResult::Interrupted,
        }
    }
}

#[derive(Clone, Debug)]
struct CommandRecord {
    sequence: u64,
    command: Command,
    outcome: CommandOutcome,
    started_at: Instant,
    result_at: Instant,
}

#[derive(Clone, Debug)]
struct QueuedInput {
    sequence: u64,
    command: Command,
}

#[derive(Clone, Debug)]
enum QueuedItem {
    Input(QueuedInput),
    Address(QueuedInput),
    AfterWait(Vec<Line>),
    Draw(QueuedInput),
    App(QueuedInput),
    Wait {
        sequence: u64,
        ms: u64,
    },
    Look,
    Zoom {
        rect: NormalizedRect,
        source: String,
    },
    Ask {
        text: String,
    },
    Done {
        text: Option<String>,
    },
}

enum CloseTail {
    Waiting,
    Done(Option<String>),
    Invalid,
}

#[derive(Clone, Debug)]
struct ActiveCommand {
    sequence: u64,
    id: u64,
    command: Command,
    site: Option<String>,
    single_click: Option<ClickPoint>,
    near_stale_click: bool,
    started_at: Instant,
    baseline_focus: Option<uuid::Uuid>,
    baseline_windows: usize,
    focus_changed: bool,
    windows_changed: bool,
    largest_share: f32,
}

#[derive(Clone, Debug)]
struct WatchState {
    until: Instant,
    baseline_focus: Option<uuid::Uuid>,
    baseline_windows: usize,
    focus_changed: bool,
    windows_changed: bool,
    largest_share: f32,
}

impl WatchState {
    fn triggered(&self) -> bool {
        self.focus_changed || self.windows_changed || self.largest_share >= LARGE_CHANGE_SHARE
    }
}

#[derive(Clone, Debug)]
struct WaitState {
    record: CommandRecord,
    deadline: Instant,
    start_frame: u64,
    for_click: bool,
    quiet_since: Option<Instant>,
}

struct FirstWindowWait {
    since: Instant,
    ignored: usize,
}

impl FirstWindowWait {
    fn seconds(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.since).as_secs()
    }

    fn notice(&self, now: Instant, name: &str, fetch: &FetchSuccess) -> Option<String> {
        let seconds = self.seconds(now);
        if seconds < 20 {
            return None;
        }
        let name = sanitize_title(name, 80);
        if seconds < FIRST_WINDOW_LIMIT {
            return Some(format!("{name:?} has been running for {seconds} s and has not opened a window. Wait at most until 60 s; some applications need long for their first start."));
        }
        let mut notice = format!("{name:?} has been running for {seconds} s without opening a window. It will not open one by waiting or by switching to it again. If another application can do the task, use that one. Otherwise reply done and tell the user that {name} started but never showed a window, and that its log is under Settings → Apps.");
        if let Some(error) = fetch
            .running_apps
            .as_ref()
            .and_then(|apps| apps.as_ref().ok())
            .and_then(|apps| apps.launch_error.as_deref())
        {
            let error = sanitize_title(error, 200);
            notice.push_str(&format!(" The launch error reads {error:?}."));
        }
        Some(notice)
    }
}

struct WaitRun {
    since: Instant,
    rounds: usize,
    slow_page: bool,
}

impl WaitRun {
    fn pause_at(&self) -> Option<Instant> {
        if self.rounds >= 12 {
            Some(self.since + Duration::from_secs(60))
        } else if self.slow_page {
            Some(self.since + SLOW_PAGE_LIMIT)
        } else {
            // Something quiet, such as a command in a terminal, may take longer.
            None
        }
    }
}

#[derive(Default)]
struct WaitMotion {
    elapsed: Duration,
    frames: u64,
    recent: VecDeque<(u64, Instant)>,
}

impl WaitMotion {
    fn loading(&self) -> bool {
        self.elapsed >= Duration::from_secs(1)
            && self.frames as f64 >= LOADING_FRAMES_PER_SECOND as f64 * self.elapsed.as_secs_f64()
    }

    fn observe(&mut self, frame: u64, now: Instant) {
        if self.recent.back().is_some_and(|&(last, _)| frame <= last) {
            return;
        }
        self.recent.push_back((frame, now));
        // Updates can be coalesced. Keep the sample containing the tenth
        // newest frame so its expiry also wakes us if updates stop entirely.
        while self
            .recent
            .front()
            .is_some_and(|&(first, _)| frame.saturating_sub(first) >= LOADING_FRAMES_PER_SECOND)
        {
            self.recent.pop_front();
        }
    }

    fn idle_at(&self) -> Instant {
        // A loading wait always has at least one observed frame.
        self.recent[0].1 + Duration::from_secs(1)
    }
}

struct LoadingWait {
    until: Instant,
    motion: WaitMotion,
    next: LoadingNext,
}

enum LoadingNext {
    AfterWait(Vec<String>),
    Recheck(RoundSeed),
}

impl LoadingWait {
    fn ends_at(&self) -> Instant {
        self.until.min(self.motion.idle_at())
    }
}

impl WaitState {
    fn ends_at(&self) -> Instant {
        self.quiet_since
            .map_or(self.deadline, |at| self.deadline.min(at + SETTLE_QUIET))
    }
}

struct Round {
    seed: RoundSeed,
    logical: u64,
    turn: u64,
    epoch: u64,
    picture: Option<Picture>,
    page: Option<page_loading::Page>,
    tab_measurement: OnceCell<TabMeasurement>,
    sent_tab_strip: bool,
    // Applies to this whole reply, even if an earlier command leaves the page.
    block_scroll: bool,
    tab_protection: Option<&'static str>,
    parser: LineParser,
    quiet_at_picture: bool,
    change_restart_used: bool,
    text_started: bool,
    text_done: bool,
    turn_cancelled: bool,
    engine_terminal: bool,
    engine_failure: Option<EngineError>,
    assistant_lines: Vec<String>,
    invalid: Vec<ContextInvalidLine>,
    valid_commands: usize,
    valid_zooms: usize,
    other_valid_commands: usize,
    only_wait: bool,
    first_window_warning: bool,
    unchanged: bool,
    pending_tab: bool,
    non_note_commands: usize,
    input_lines_seen: usize,
    focus_address: Option<u64>,
    skip_next_enter: bool,
    input_started: usize,
    large_changes_after_input: usize,
    items: VecDeque<QueuedItem>,
    records: Vec<CommandRecord>,
    pending_click: Option<(Instant, Duration)>,
    active: Option<ActiveCommand>,
    app: Option<CommandRecord>,
    launched: Option<(String, Instant)>,
    close_after_switch: Option<CloseApp>,
    watch: Option<WatchState>,
    wait: Option<WaitState>,
    wait_motion: WaitMotion,
    after_close: Option<CloseTail>,
    ignore_rest: bool,
    zoom_tail: bool,
    zoom_large_change: bool,
    batch_notice: Option<String>,
    zoom_next: Option<NormalizedRect>,
    checking_apps: bool,
    done_check_pending: Option<CleanupCheck>,
    say_pending: bool,
    say_texts: Vec<(String, u64)>,
    next_sequence: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IdleRound {
    Drawing,
    Apps,
}

impl Round {
    fn blocks_scroll(&self, command: &Command) -> bool {
        self.block_scroll && matches!(command, Command::Scroll { .. })
    }

    fn queue_close_answer(&mut self) {
        if !self.ignore_rest {
            if let Some(CloseTail::Done(text)) = &mut self.after_close {
                self.items.push_back(QueuedItem::Done { text: text.take() });
            }
        }
    }

    fn count_command(&mut self, command: &Command) -> u64 {
        self.valid_commands += 1;
        if !matches!(
            command,
            Command::Wait { .. }
                | Command::Look
                | Command::Zoom { .. }
                | Command::Ask { .. }
                | Command::Done { .. }
        ) {
            self.other_valid_commands += 1;
        }
        if !matches!(command, Command::Note { .. }) {
            self.non_note_commands += 1;
        }
        if input_command(command) && !self.blocks_scroll(command) {
            self.input_lines_seen += 1;
        }
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        sequence
    }

    fn counts_zoom(&self) -> bool {
        self.valid_zooms > 0 && self.other_valid_commands == 0
    }

    fn append_corrections(&self, history: &mut History) {
        for (text, at) in &self.say_texts {
            history.add_user_event(Some(text), *at);
        }
    }

    fn measure_tabs(&self) -> Option<&TabMeasurement> {
        let picture = self.picture.as_ref()?;
        Some(
            self.tab_measurement
                .get_or_init(|| TabMeasurement::read(picture)),
        )
    }

    fn automatic_tab_close(&self) -> bool {
        self.seed
            .closing_tabs
            .as_ref()
            .is_some_and(|run| !matches!(run.step, TabCloseStep::Find))
    }

    fn text_over(&self) -> bool {
        self.text_done || self.turn_cancelled || self.engine_terminal
    }

    fn input_records(&self) -> impl DoubleEndedIterator<Item = &CommandRecord> {
        self.records
            .iter()
            .filter(|record| input_command(&record.command) && !record.outcome.withheld())
    }

    fn successful_inputs(&self) -> impl DoubleEndedIterator<Item = &CommandRecord> {
        self.input_records()
            .filter(|r| r.outcome == CommandOutcome::Ok)
    }

    fn submitted_after_typing(&self) -> bool {
        let mut inputs = self.successful_inputs().rev().map(|r| &r.command);
        let submit = match inputs.next() {
            Some(Command::Click {
                button: MouseButton::Left,
                count: 1,
                ..
            }) => true,
            Some(Command::Key { keysyms }) => keysyms.as_slice() == [KEY_Return],
            _ => false,
        };
        submit && matches!(inputs.next(), Some(Command::Type { .. }))
    }

    // Clicks in this batch are only counted once the round settles.
    fn unanswered_clicks(&self, reaction: Option<Instant>) -> impl Iterator<Item = &CommandRecord> {
        self.successful_inputs().filter(move |r| {
            matches!(r.command, Command::Click { .. })
                && reaction.is_none_or(|at| at < r.started_at)
        })
    }

    fn attempted_input(&self) -> usize {
        self.input_records()
            .filter(|record| !matches!(record.outcome, CommandOutcome::Skipped))
            .count()
    }

    fn waiting_for_tab_close(&self) -> bool {
        self.input_started == 0
            && self
                .records
                .iter()
                .any(|r| r.outcome == CommandOutcome::WaitingForTabClose)
    }

    fn wait_only(&self) -> bool {
        self.only_wait && self.valid_commands > 0 && self.engine_failure.is_none()
    }

    fn waited_for_window(&self) -> bool {
        // A different application ends the round in app_result. Only a successful
        // selection of the current app can reach complete_round with this result.
        self.engine_failure.is_none()
            && self.invalid.is_empty()
            && (self.wait_only()
                || self.other_valid_commands == 1
                    && self.records.iter().any(|record| match record.command {
                        Command::Apps => true,
                        Command::Switch { .. } | Command::Start { .. } => {
                            record.outcome == CommandOutcome::Ok
                        }
                        _ => false,
                    }))
    }

    fn idle_kind(&self) -> Option<IdleRound> {
        if self.input_lines_seen > 0 {
            return None;
        }
        let drawings = self
            .records
            .iter()
            .filter(|record| matches!(record.command, Command::Draw(_)))
            .count();
        if drawings > 0 {
            return (drawings == self.valid_commands).then_some(IdleRound::Drawing);
        }
        // A real switch closes the round separately when it replaces the port.
        self.records
            .iter()
            .any(|record| {
                matches!(
                    record.command,
                    Command::Apps | Command::Switch { .. } | Command::Start { .. }
                ) && record.outcome != CommandOutcome::Skipped
                    || matches!(record.command, Command::Close { .. })
                        && matches!(record.outcome, CommandOutcome::Rejected(_))
            })
            .then_some(IdleRound::Apps)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct TimingInstants {
    picture_ready: Option<Instant>,
    request_sent: Option<Instant>,
    response_headers: Option<Instant>,
    first_text: Option<Instant>,
    first_command_complete: Option<Instant>,
    first_command_result: Option<Instant>,
    next_change: Option<Instant>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct CommandSignature {
    kind: String,
    points: Vec<(i64, i64)>,
    text: Option<String>,
    keys: Option<Vec<u32>>,
    scroll: Option<(String, i64)>,
}

const NO_COMMAND_NOTICE: &str = "Your reply contained no command, so nothing happened and the user did not see it. To give the user an answer, write done \"answer\"; otherwise write a command.";
const LOGIN_CHECK_PREFIX: &str = "Look at what this screen shows. A login window, a captcha or another check for a real person that does not close: only the user can do that, your reply must be ask, telling the user what to do on this screen; the task goes on after that. Anything else: ";
const MAGNIFIER_NOTICE: &str = "The mouse pointer over your last click is a magnifying glass: that is a picture, and clicking only zooms it. The buttons and text in it are painted and cannot be used. Do not click in it again. Look for the real control outside the picture; if there is none, write done and tell the user that this is only a picture.";
const PICTURE_FINISH_NOTICE: &str = "The control you were looking for exists only in the picture. Unless the current picture shows the real control, write done now and tell the user why you cannot use it.";
const PICTURE_SCROLL_NOTICE: &str = "You already clicked a painted button on this page. It is part of a picture: the click did nothing, so there is no result to look for in another page or application. Do not click in the picture again and do not leave to check. Look for the real control outside the picture, and scroll if you have not seen the whole page yet. If there is none, write done now and tell the user that the button is only in a picture.";
const PICTURE_RETURN_NOTICE: &str = "You came back to the picture whose painted button you already clicked. Nothing in it works. The click did nothing: no file, no message and no other result exists, here or in another page or application. Do not click in it and do not switch away again. Unless you can see the real control outside the picture, your reply must be done, telling the user that the button is only in a picture.";
const PICTURE_WORK_RETURN_NOTICE: &str = r#"You came back to the picture whose painted button you already clicked. That click did nothing: no file, no message and no other result of it exists anywhere, and searching longer will not find one. If you came back to read a value the task needs, start your reply with note "that value". Otherwise, unless you can see the real control outside the picture, your reply must be done, telling the user that the button is only in a picture."#;
const BACK_AND_FORTH_NOTICE: &str = "You are alternating between the same two actions. Earlier pictures are gone: if this picture shows a value the task needs, write it down with note now, before you leave.";
const REPEATED_NOTICE: &str =
    "The same action had no visible effect three times; try a different approach.";
const BACK_AND_FORTH_NOTES_NOTICE: &str = "You are going back and forth between the same two places, but the values under Remembered notes are already saved. Do not go back to look at them again. Use them here: do the next step of the task in this picture now, for example type a noted value into its field or open the next page you have not read. If this picture shows a needed value that is not in the notes, write it down with note first.";
const FIRST_VISIT_NOTICE: &str = r#"This is the first picture of this page, and you will not see it again after you leave. If it shows something the task needs, such as a price, number, name or date, put note "that value" in this reply before the command that leaves or closes the page. Otherwise go on without a note."#;
const REVISIT_NOTICE: &str = r#"You were on this page before and left it without a note, so what it showed is lost. Compare this picture with the notes: if it shows a value the task needs that is missing there, your reply must start with note "that value". Do not close or leave this page before that. If the notes already hold everything this page needs, do not write a note: enter the noted value here now."#;
const SWITCHING_NOTICE: &str = "You switched again without doing anything else. If this picture shows a value the task needs, write it down with note in this reply, before any switch.";
const SWITCHING_NOTES_NOTICE: &str = "You switched again without doing anything else. The notes above already hold what you wrote down. Do the next step of the task in this application now, using the notes. Do not go back for something that is already noted.";
const FIRST_NOTE_RETURN_REFUSAL: &str = "not switched: you have done nothing here yet, and the notes hold what you wrote down there. Do the next step here, using the notes. Only if a value you need is missing from the notes, repeat the switch.";
const NOTE_RETURN_AFTER_INPUT: &str = "not switched: the notes hold what you wrote down there, and nothing there has changed since. If this picture shows that the task is finished, write done. If it shows a value the task needs, note it. Otherwise do the next step here. Only if you need something from there that is not in the notes, repeat the switch.";
const NOTE_RETURN_REFUSAL: &str = "not switched: nothing was done since the last visit; the notes already hold the value; do the next step here.";
const DRAWING_NOTICE: &str =
    "You keep drawing. Only the user sees the marks. Finish with done and explain in words.";
/// Replies in a row without a command before the task pauses.
const NO_COMMAND_LIMIT: usize = 3;
/// Rounds in a row that may alternate before the task pauses.
const BACK_AND_FORTH_LIMIT: usize = 8;
/// Ineffective actions in a row before a warning and before the task pauses.
const INEFFECTIVE_WARNING: usize = 4;
const INEFFECTIVE_LIMIT: usize = 12;
const PICTURE_ROUND_WARNING: usize = 8;
const PICTURE_ROUND_LIMIT: usize = 14;
const PICTURE_RETURN_LIMIT: usize = 3;
const PAINTED_CLICK_WAIT: Duration = Duration::from_millis(2500);
const SPOT_RADIUS: u32 = 24;
const MAX_SPOTS: usize = 8;
const MAX_SPOT_PAGES: usize = 4;
const MAX_VISITED_PAGES: usize = 16;
const SCROLL_WARNING_ROUNDS: usize = 6;
const FIRM_SCROLL_ROUNDS: usize = 10;
const PAGE_SCROLL_ROUNDS: usize = 12;
const PAGE_SCROLL_CHANGES: usize = 5;
const MAX_SCROLL_PAGES: usize = 4;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Repetition {
    signature: Option<CommandSignature>,
    count: usize,
    warned: bool,
    /// The newest input commands, oldest first, to notice an A, B, A, B pattern.
    recent: Vec<CommandSignature>,
    /// Rounds in a row that continued such a pattern.
    alternating: usize,
    // Scrolling can change the screen on every input and still cover the same ground.
    #[serde(skip)]
    scrolling: ScrollRun,
    // Zooming never changes the screen, but repeating it cannot reveal more detail.
    #[serde(skip)]
    zooming: ZoomRun,
    /// Actions in a row, of any kind, that changed nothing on the screen.
    ineffective: usize,
    #[serde(default)]
    ineffective_clicks: usize,
}

impl Repetition {
    fn reset_ineffective(&mut self) {
        self.signature = None;
        self.count = 0;
        self.warned = false;
        self.ineffective = 0;
    }
}

#[derive(Clone, Debug, Default)]
struct ScrollRun {
    rounds: usize,
    direction: Option<ScrollDirection>,
    changes: usize,
    blocked_replies: usize,
    // In careful mode Ctrl+F, the query and Escape need separate replies.
    find_open: bool,
    just_searched: bool,
}

struct ScrollPage {
    page: Page,
    firm_changes: usize,
    total: ScrollTotal,
}

#[derive(Default)]
struct ScrollTotal {
    rounds: usize,
    direction: Option<ScrollDirection>,
    changes: usize,
    find_open: bool,
    check_change_since: Option<Instant>,
    allow_return_scroll: bool,
}

fn find_input(open: &mut bool, command: &Command) -> bool {
    match command {
        Command::Key { keysyms } if keysyms.as_slice() == [CTRL_L, LOWER_F] => {
            *open = true;
            true
        }
        Command::Type { .. } => *open,
        Command::Key { keysyms } if keysyms.as_slice() == [KEY_Escape] => std::mem::take(open),
        Command::Key { keysyms } => *open && keysyms.as_slice() == [KEY_Return],
        _ => false,
    }
}

fn scroll_key(keysyms: &[u32]) -> bool {
    use xkbcommon::xkb::keysyms::{
        KEY_Down as DOWN, KEY_End as END, KEY_Home as HOME, KEY_Left as LEFT,
        KEY_Page_Down as PAGE_DOWN, KEY_Page_Up as PAGE_UP, KEY_Right as RIGHT,
        KEY_Shift_L as SHIFT_L, KEY_Up as UP, KEY_space as SPACE,
    };
    matches!(
        keysyms,
        [UP | DOWN | LEFT | RIGHT | PAGE_UP | PAGE_DOWN | HOME | END | SPACE]
            | [SHIFT_L, SPACE]
            | [CTRL_L, HOME | END]
    )
}

impl ScrollTotal {
    fn count(&mut self, round: &Round) {
        let mut scrolled = false;
        let mut vertical = false;
        for input in round.successful_inputs() {
            self.check_change_since = None;
            match &input.command {
                Command::Scroll { direction, .. } => {
                    scrolled = true;
                    if matches!(direction, ScrollDirection::Up | ScrollDirection::Down) {
                        if self.direction.is_some_and(|last| last != *direction) {
                            self.changes += 1;
                        }
                        self.direction = Some(*direction);
                        vertical = true;
                    }
                }
                command if find_input(&mut self.find_open, command) => {}
                Command::Key { keysyms } if scroll_key(keysyms) => {}
                Command::Click { .. }
                | Command::Drag { .. }
                | Command::Key { .. }
                | Command::Type { .. } => {
                    self.find_open = false;
                    // Even after acknowledgement, a scroll earlier in this
                    // reply can still be moving the screen under the click.
                    if !scrolled {
                        self.check_change_since = Some(input.started_at);
                    }
                }
                _ => {}
            }
        }
        if vertical {
            self.rounds += 1;
            self.allow_return_scroll = false;
        }
    }

    fn on_picture(&mut self, last_page_change: Option<Instant>) -> Option<usize> {
        // Only the next picture can confirm that the title stayed the same.
        if self
            .check_change_since
            .take()
            .zip(last_page_change)
            .is_some_and(|(start, at)| at >= start)
        {
            *self = Self::default();
        }
        (!self.allow_return_scroll
            && self.rounds >= PAGE_SCROLL_ROUNDS
            && self.changes >= PAGE_SCROLL_CHANGES)
            .then_some(self.rounds)
    }
}

impl ScrollRun {
    fn count(&mut self, round: &Round, total: &mut ScrollTotal) {
        total.count(round);
        // Notes are applied immediately and have no command record.
        if !round.block_scroll && round.valid_commands != round.non_note_commands {
            *self = Self::default();
            return;
        }
        let mut scrolled = false;
        let mut blocked = false;
        let mut searched = false;
        for record in &round.records {
            match (&record.outcome, &record.command) {
                (CommandOutcome::Skipped, _) | (_, Command::Wait { .. }) => continue,
                (CommandOutcome::ScrollBlocked, _) => blocked = true,
                (CommandOutcome::Ok, Command::Scroll { direction, .. }) => {
                    if self.direction.is_some_and(|last| last != *direction) {
                        self.changes += 1;
                    }
                    self.direction = Some(*direction);
                    scrolled = true;
                }
                (CommandOutcome::Ok, command) if find_input(&mut self.find_open, command) => {
                    searched = true
                }
                _ => {
                    *self = Self::default();
                    return;
                }
            }
        }
        // An interrupted reply with no input is asked again. Count only the
        // completed reply, even if a full scroll line arrived before the error.
        if round.engine_failure.is_some() && !scrolled && !searched {
            return;
        }
        if blocked && !searched {
            self.blocked_replies += 1;
            if self.blocked_replies == 4 {
                *self = Self::default();
                *total = ScrollTotal::default();
                return;
            }
        } else {
            self.blocked_replies = 0;
        }
        if scrolled || blocked || searched {
            self.rounds += 1;
        }
        if round.valid_commands > 0 {
            self.just_searched = searched;
        }
    }

    fn warning_due(&self) -> bool {
        self.rounds >= SCROLL_WARNING_ROUNDS && self.changes >= 3 && !self.just_searched
    }
}

#[derive(Clone, Debug, Default)]
struct ZoomRun {
    rounds: usize,
}

impl ZoomRun {
    fn count(&mut self, round: &Round) {
        if round.other_valid_commands > 0 {
            *self = Self::default();
        } else if round.counts_zoom()
            && !round.zoom_large_change
            && !round.seed.zoom_counted_in_reply
        {
            self.rounds += 1;
        }
    }

    fn warning_due(&self) -> bool {
        self.rounds >= 4
    }
}

struct NoteApp {
    id: String,
    sources: NoteSources,
    state: NoteReturn,
}

#[derive(PartialEq, Eq)]
enum NoteSources {
    Single,
    Multiple,
    // Input clears a mix of sources, but the newest note can still prevent a return.
    Cleared,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NoteReturn {
    RefuseOnce,
    AfterInput,
    Retry { after_input: bool },
    Allowed,
    Returned,
}

impl NoteReturn {
    fn needs_check(self, retried_after_input: bool) -> bool {
        match self {
            Self::RefuseOnce | Self::Returned => true,
            Self::AfterInput => !retried_after_input,
            Self::Retry { .. } | Self::Allowed => false,
        }
    }

    fn refuse(&mut self) -> Option<&'static str> {
        match self {
            Self::RefuseOnce | Self::AfterInput => {
                let after_input = *self == Self::AfterInput;
                *self = Self::Retry { after_input };
                Some(if after_input {
                    NOTE_RETURN_AFTER_INPUT
                } else {
                    FIRST_NOTE_RETURN_REFUSAL
                })
            }
            Self::Returned => Some(NOTE_RETURN_REFUSAL),
            Self::Retry { .. } | Self::Allowed => None,
        }
    }
}

#[derive(PartialEq, Eq)]
struct Page {
    id: String,
    title: Option<String>,
    focus: Option<uuid::Uuid>,
}

fn page_title(scene: &SceneState) -> Option<&str> {
    scene
        .focused_window_title
        .as_deref()
        .map(without_unread_count)
}

fn web_error_title(title: &str) -> bool {
    if ["Privacy error", "隐私设置错误", "Error"]
        .iter()
        .any(|error| title.eq_ignore_ascii_case(error))
    {
        return true;
    }
    let (code, reason) = title.split_once(' ').unwrap_or((title, ""));
    let Ok(status) = code.parse::<reqwest::StatusCode>() else {
        return false;
    };
    (status.is_client_error() || status.is_server_error())
        && (reason.is_empty()
            || status
                .canonical_reason()
                .is_some_and(|text| text.eq_ignore_ascii_case(reason.trim_start())))
}

// Loading tabs can echo an entire typed address, including credentials or a
// query. Exclude those even for hosts we wouldn't auto-submit as web_address.
fn loading_address(title: &str) -> bool {
    let (host, rest) = title
        .split_once(['/', '?', '#'])
        .map_or((title, None), |(host, rest)| (host, Some(rest)));
    if host.contains(char::is_whitespace) {
        return false;
    }
    if host.contains('@') {
        return true;
    }
    if host.contains(char::is_uppercase) {
        return false;
    }
    if host.is_ascii() {
        host.contains(['.', ':']) || host == "localhost" || rest.is_some_and(|s| !s.is_empty())
    } else {
        host.contains('.') && rest.is_some()
    }
}

fn web_page_title(scene: &SceneState) -> Option<String> {
    let title = page_title(scene)?;
    let tab = sanitize_title(title.strip_suffix(browser_suffix(title)?)?, 80);
    let tab = tab.trim();
    if blank_tab(title)
        || matches!(tab, "" | "Untitled" | "about:blank" | "无标题" | "未命名")
        || web_error_title(tab)
        || loading_address(tab)
    {
        return None;
    }
    Some(tab.to_owned())
}

// Separate from PageVisits, which drives reminders sent to the model.
#[derive(Default)]
struct WebPages {
    current: Option<String>,
    titles: Vec<String>,
    frozen: bool,
}

fn without_prices(mut title: &str) -> String {
    fn decimal(s: &str) -> bool {
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        s.split_once('.')
            .is_some_and(|(a, b)| digits(a) && digits(b))
    }

    let mut key = String::new();
    while let Some(start) = title.find(|c: char| c.is_ascii_digit()) {
        let (prefix, number) = title.split_at(start);
        // Read the entire dotted run so a version such as 1.151.1 stays intact.
        title = number.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
        let number = &number[..number.len() - title.len()];
        let sign = prefix.strip_suffix(['+', '-', '−']);
        let percent = title.strip_prefix('%');
        // Stock quotes can omit both signs in "1532.00 4.00(0.26%)".
        let quote = title.split_once('(').is_some_and(|(change, rest)| {
            let change = change.trim().trim_start_matches(['+', '-', '−']);
            (change.is_empty() || decimal(change))
                && rest
                    .split_once("%)")
                    .is_some_and(|(p, _)| decimal(p.trim_start_matches(['+', '-', '−'])))
        });
        if decimal(number) && (sign.is_some() || percent.is_some() || quote) {
            key.push_str(sign.unwrap_or(prefix));
            title = percent.unwrap_or(title);
        } else {
            key.push_str(prefix);
            key.push_str(number);
        }
    }
    key.push_str(title);
    key
}

impl WebPages {
    fn visit(&mut self) {
        let Some(title) = self.current.as_ref().filter(|_| !self.frozen) else {
            return;
        };
        let key = without_prices(title);
        self.titles.retain(|old| without_prices(old) != key);
        self.titles.push(title.clone());
        if self.titles.len() > 8 {
            self.titles.remove(0);
        }
    }
}

impl Page {
    fn new(id: &str, scene: &SceneState) -> Self {
        Self {
            id: id.to_owned(),
            title: page_title(scene).map(str::to_owned),
            focus: scene.focused_window_key,
        }
    }

    fn matches(&self, id: &str, scene: &SceneState) -> bool {
        self.id == id
            && self.focus == scene.focused_window_key
            && (page_title(scene) == self.title.as_deref()
                || same_image(self.title.as_deref(), page_title(scene)))
    }
}

struct VisitedPage {
    page: Page,
    noted: bool,
}

struct PaintedPage {
    page: Page,
    image_name: Option<String>,
    idle_returns: usize,
    visit: PictureVisit,
    // Either a magnifier or a scroll on this page rules out suggesting a scroll.
    suggest_scroll: bool,
}

// Follow the pictured page the model replied to, even if the live window has changed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PictureVisit {
    Here,
    Away,
    WorkedElsewhere,
}

enum VisitReminder {
    First,
    Revisit,
    Picture(String),
    Pause,
}

impl PaintedPage {
    fn away_notice(&self) -> String {
        let title =
            super::context::sanitize_title(self.page.title.as_deref().unwrap_or_default(), 80)
                .replace('"', "\\\"");
        let place = match title.trim() {
            "" => String::new(),
            name => format!(" \"{name}\""),
        };
        format!("You left the picture{place}. The button you clicked there is only painted: the click did nothing, so no file, no message and no other result of it exists, here or anywhere else. Do not look for one and do not go back to that picture. Go on only if this picture is the next step of the task, for example a form for a noted value, or shows the real control or a way to it. Otherwise write done now and tell the user that the button is only in a picture.")
    }

    fn replied(&mut self, id: &str, scene: &SceneState) {
        if self.page.matches(id, scene) {
            match self.visit {
                PictureVisit::Here => return,
                PictureVisit::Away => self.idle_returns += 1,
                PictureVisit::WorkedElsewhere => self.idle_returns = 0,
            }
            self.visit = PictureVisit::Here;
        } else if self.visit == PictureVisit::Here {
            self.visit = PictureVisit::Away;
        }
    }
}

#[derive(Default)]
struct PageVisits {
    recent: VecDeque<VisitedPage>,
    painted: Option<PaintedPage>,
    // First frame of the visit still awaiting a reply. Older pictures can be in flight.
    first_frame: Option<u64>,
}

impl PageVisits {
    fn pending_for(&self, picture: &Picture) -> bool {
        self.first_frame.is_some_and(|frame| picture.frame >= frame)
    }

    fn confirm_picture(&mut self, id: &str, scene: &SceneState, magnifier: bool) -> bool {
        if let Some(painted) = &mut self.painted {
            if painted.page.matches(id, scene) {
                painted.suggest_scroll &= !magnifier;
                return false;
            }
        }
        self.painted = Some(PaintedPage {
            page: Page::new(id, scene),
            image_name: scene
                .focused_window_title
                .as_deref()
                .and_then(image_file)
                .map(|(name, _)| super::context::sanitize_title(name, 80).replace('"', "\\\"")),
            idle_returns: 0,
            visit: PictureVisit::Here,
            suggest_scroll: !magnifier,
        });
        true
    }

    fn reminder(&self, id: &str, picture: &Picture) -> Option<VisitReminder> {
        if !self.pending_for(picture) {
            return None;
        }
        if let Some(painted) = &self.painted {
            match (painted.visit, painted.page.matches(id, &picture.scene)) {
                (PictureVisit::Here, false) => {
                    return Some(VisitReminder::Picture(painted.away_notice()));
                }
                (PictureVisit::WorkedElsewhere, true) => {
                    return Some(VisitReminder::Picture(PICTURE_WORK_RETURN_NOTICE.into()));
                }
                (PictureVisit::Away, true) => {
                    // Count on reply, but stop before sending a third idle return.
                    if painted.idle_returns + 1 >= PICTURE_RETURN_LIMIT {
                        return Some(VisitReminder::Pause);
                    }
                    let notice = if painted.suggest_scroll {
                        PICTURE_SCROLL_NOTICE
                    } else {
                        PICTURE_RETURN_NOTICE
                    };
                    return Some(VisitReminder::Picture(notice.into()));
                }
                _ => {}
            }
        }
        if let Some(visit) = self
            .recent
            .iter()
            .find(|visit| visit.page.matches(id, &picture.scene))
        {
            return (!visit.noted).then_some(VisitReminder::Revisit);
        }
        let title = page_title(&picture.scene)?;
        let tab = title.strip_suffix(browser_suffix(title).unwrap_or_default())?;
        if self.recent.is_empty()
            || tab.trim().is_empty()
            || blank_tab(title)
            || matches!(tab, "Untitled" | "about:blank" | "无标题" | "未命名")
            || image_file(title).is_some()
        {
            return None;
        }
        Some(VisitReminder::First)
    }

    // A reply and its notes belong to the picture sent, even if the live window has changed.
    fn replied(&mut self, id: &str, picture: &Picture) {
        let scene = &picture.scene;
        if self.pending_for(picture) {
            self.first_frame = None;
            if let Some(painted) = &mut self.painted {
                painted.replied(id, scene);
            }
        }
        let Some(title) = page_title(scene) else {
            return;
        };
        if title.trim().is_empty() || blank_tab(title) {
            return;
        }
        let previous = self
            .recent
            .iter()
            .position(|visit| visit.page.matches(id, scene));
        let page = if let Some(index) = previous {
            self.recent.remove(index).unwrap()
        } else {
            if self.recent.len() == MAX_VISITED_PAGES {
                self.recent.pop_front();
            }
            VisitedPage {
                page: Page::new(id, scene),
                noted: false,
            }
        };
        self.recent.push_back(page);
    }

    fn noted(&mut self, id: &str, picture: Option<&Picture>) {
        if let (Some(visit), Some(picture)) = (self.recent.back_mut(), picture) {
            if visit.page.matches(id, &picture.scene) {
                visit.noted = true;
            }
        }
    }
}

fn digit_words(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace()
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|word| word.chars().any(char::is_numeric))
}

fn compact_note(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

fn new_note(notes: &[String], text: &str) -> bool {
    let mut words = digit_words(text).peekable();
    if words.peek().is_some() {
        return words.any(|word| {
            notes
                .iter()
                .flat_map(|note| digit_words(note))
                .all(|old| old != word)
        });
    }
    let compact = compact_note(text);
    notes.iter().all(|note| compact_note(note) != compact)
}

enum ClickNotice {
    Magnifier,
    Ordinary,
    Blocked(usize),
}

#[derive(PartialEq, Eq)]
enum SpotRetry {
    Unused,
    Sent,
    Zoomed,
}

#[derive(Clone, Copy, Debug)]
struct ClickPoint {
    x: u32,
    y: u32,
    scale: f64,
}

impl ClickPoint {
    fn near(self, previous: Self) -> bool {
        // Compare in desktop pixels so fractional scales keep both limits inclusive.
        let ratio = self.scale / previous.scale;
        (self.x as f64 - previous.x as f64 * ratio).abs() <= 120.0 * self.scale
            && (self.y as f64 - previous.y as f64 * ratio).abs() <= 20.0 * self.scale
    }
}

struct DeadSpot {
    point: (u32, u32),
    size: (u32, u32),
    patch: image::RgbImage,
    clicks: usize,
    magnifier: bool,
    // Running time when the last click here returned.
    at: Duration,
    // The page was left after the click, so a confirmed spot may be tried once more.
    left: bool,
    retry: SpotRetry,
}

fn plain_left_click(command: &Command) -> bool {
    matches!(command, Command::Click {
        button: MouseButton::Left, count: 1 | 2, modifiers, ..
    } if *modifiers == Modifiers::default())
}

fn zoom_cursor(shape: Option<&str>) -> bool {
    matches!(shape, Some("zoom-in" | "zoom-out"))
}

fn wants_zoom(command: &Command) -> bool {
    command.label().is_some_and(|label| {
        let label = label.to_ascii_lowercase();
        ["zoom", "enlarge", "magnif", "放大", "缩小"]
            .iter()
            .any(|word| label.contains(word))
    })
}

fn click_point(command: &Command, space: CoordinateSpace, picture: &Picture) -> Option<(u32, u32)> {
    let Command::Click { x, y, .. } = command else {
        return None;
    };
    let size = (picture.image_width, picture.image_height);
    point_to_desktop(*x, *y, space, size, size).ok()
}

fn spot_patch(image: &image::DynamicImage, (x, y): (u32, u32)) -> image::RgbImage {
    let left = x.saturating_sub(SPOT_RADIUS);
    let top = y.saturating_sub(SPOT_RADIUS);
    let width = (x + SPOT_RADIUS).min(image.width()) - left;
    let height = (y + SPOT_RADIUS).min(image.height()) - top;
    image.crop_imm(left, top, width, height).into_rgb8()
}

fn has_detail(patch: &image::RgbImage) -> bool {
    (0..3).any(|channel| {
        let values = patch.pixels().map(|pixel| pixel[channel]);
        let (low, high) = values.fold((u8::MAX, 0), |(low, high), value| {
            (low.min(value), high.max(value))
        });
        high.saturating_sub(low) > 48
    })
}

impl DeadSpot {
    fn capture(image: &image::DynamicImage, point: (u32, u32), at: Duration) -> Option<Self> {
        let size = (image.width(), image.height());
        if point.0 >= size.0 || point.1 >= size.1 {
            return None;
        }
        let patch = spot_patch(image, point);
        // Empty space looks the same as an empty text field after a scroll.
        has_detail(&patch).then_some(Self {
            point,
            size,
            patch,
            clicks: 0,
            magnifier: false,
            at,
            left: false,
            retry: SpotRetry::Unused,
        })
    }

    fn can_retry(&self) -> bool {
        self.left && self.retry == SpotRetry::Unused
    }

    fn nearby(&self, (x, y): (u32, u32)) -> bool {
        let dx = self.point.0.abs_diff(x);
        let dy = self.point.1.abs_diff(y);
        dx * dx + dy * dy <= SPOT_RADIUS * SPOT_RADIUS
    }

    fn matches(&self, image: &image::DynamicImage) -> bool {
        if self.size != (image.width(), image.height()) {
            return false;
        }
        let patch = spot_patch(image, self.point);
        similar_pixels(&self.patch, &patch)
    }
}

// Allow JPEG noise, but also check for small, high-contrast changes like a tick.
fn similar_pixels(a: &[u8], b: &[u8]) -> bool {
    let mut total = 0;
    let mut large = 0;
    for (a, b) in a.iter().zip(b) {
        let diff = a.abs_diff(*b);
        total += diff as usize;
        large += usize::from(diff > 24);
    }
    total <= 4 * a.len() && large * 100 <= a.len()
}

// Clicks put aside while another page or application is on the screen.
struct PageSpots {
    id: String,
    title: Option<String>,
    focus: Option<uuid::Uuid>,
    places: VecDeque<DeadSpot>,
    spots: VecDeque<DeadSpot>,
}

#[derive(Clone, Copy)]
enum PictureInput {
    Click { can_zoom: bool, away: bool },
    TypeElsewhere,
    Other,
}

#[derive(Default)]
struct PictureWatch {
    // Only a firm or magnifier notice starts counting, across applications.
    rounds: Option<usize>,
    warning_due: bool,
    // A reaction can arrive after the input has changed pages.
    input: Option<(Instant, PictureInput)>,
}

#[derive(Default)]
struct ClickWait {
    // Compare the start with observer timestamps and the result with the running clock.
    last: Option<(Instant, Duration)>,
    pending: Option<ClickNotice>,
    firm_sent: bool,
    scroll_stalled: bool,
    // Keep unconfirmed and confirmed patches separately, with one shared limit.
    places: VecDeque<DeadSpot>,
    spots: VecDeque<DeadSpot>,
    // Across applications only confirmed spots are kept. The pause count is task-wide.
    parked: VecDeque<PageSpots>,
    blocked: usize,
    // Where the last input clicked, and when the window or its title last changed.
    clicked: Option<(u32, u32)>,
    turned_at: Option<Instant>,
    visits: PageVisits,
    picture_watch: PictureWatch,
    returns: screen_returns::ScreenReturns,
    // Start of the last input, and whether its reaction keeps confirmed spots.
    watch_reaction_from: Option<(Instant, bool)>,
}

impl ClickWait {
    fn watch_input(&mut self, command: &Command, started_at: Instant) {
        let away = self
            .visits
            .painted
            .as_ref()
            .is_some_and(|page| page.visit != PictureVisit::Here);
        let input = match command {
            Command::Click { .. } => Some(PictureInput::Click {
                can_zoom: plain_left_click(command),
                away,
            }),
            Command::Type { .. } if away => Some(PictureInput::TypeElsewhere),
            // Moving and scrolling can change the view without enabling a button.
            Command::Move { .. } => None,
            Command::Scroll { .. } => {
                if let Some(page) = self.visits.painted.as_mut().filter(|_| !away) {
                    page.suggest_scroll = false;
                }
                None
            }
            _ => Some(PictureInput::Other),
        };
        self.picture_watch.input = input.map(|input| (started_at, input));
        self.watch_reaction_from = Some((started_at, input.is_none()));
    }

    fn leave_app(&mut self, id: &str, title: Option<String>, focus: Option<uuid::Uuid>) {
        self.returns = Default::default();
        // Frame numbers belong to the application we just left.
        self.visits.first_frame = Some(0);
        self.watch_reaction_from = None;
        self.picture_watch.input = None;
        self.clicked = None;
        self.places.clear();
        self.park(id, title, focus);
    }

    fn park(&mut self, id: &str, title: Option<String>, focus: Option<uuid::Uuid>) {
        if self.places.is_empty() && self.spots.is_empty() {
            return;
        }
        if self.parked.len() == MAX_SPOT_PAGES {
            self.parked.pop_front();
        }
        self.parked.push_back(PageSpots {
            id: id.to_owned(),
            title,
            focus,
            places: std::mem::take(&mut self.places),
            spots: std::mem::take(&mut self.spots),
        });
    }

    fn restore(&mut self, id: &str, scene: &SceneState) {
        if let Some(index) = self.parked.iter().position(|page| {
            page.id == id
                && page.title == scene.focused_window_title
                && page.focus == scene.focused_window_key
        }) {
            let page = self.parked.remove(index).unwrap();
            self.places = page.places;
            self.spots = page.spots;
        }
    }

    // Another page of the same application is on the screen.
    fn turn_page(
        &mut self,
        id: &str,
        title: Option<String>,
        focus: Option<uuid::Uuid>,
        scene: &SceneState,
        frame: u64,
        now: Instant,
    ) {
        self.turned_at = Some(now);
        if focus != scene.focused_window_key
            || title.as_deref().map(without_unread_count) != page_title(scene)
        {
            self.visits.first_frame = Some(frame);
        }
        self.firm_sent = false;
        self.scroll_stalled = false;
        let marks = || self.places.iter().chain(&self.spots);
        if self
            .clicked
            .is_some_and(|point| marks().any(|mark| mark.nearby(point)))
        {
            // The last click opened this page after all.
            self.forget_spots();
        }
        self.clicked = None;
        if matches!(self.pending, Some(ClickNotice::Blocked(_))) {
            self.pending = None;
        }
        for mark in self.places.iter_mut().chain(&mut self.spots) {
            mark.left = true;
        }
        self.park(id, title, focus);
        self.restore(id, scene);
    }

    // Clicks from different visits count together only on the same unchanged patch.
    fn confirm_returned(&mut self, picture: &Picture, elapsed: Duration, returned: Duration) {
        if self.places.len() < 2 || !self.places.iter().any(|place| place.left) {
            return;
        }
        let Some(image) = decode_picture(picture) else {
            return;
        };
        let old: Vec<_> = self
            .places
            .iter()
            .map(|p| {
                let waited = |at: Duration| at.saturating_sub(p.at) >= PAINTED_CLICK_WAIT;
                (waited(elapsed) && p.matches(&image)).then_some((
                    p.point,
                    p.left,
                    waited(returned),
                ))
            })
            .collect();
        for (mut place, aged) in std::mem::take(&mut self.places).into_iter().zip(&old) {
            if aged.is_some() {
                let nearby = old
                    .iter()
                    .flatten()
                    .filter(|(point, ..)| place.nearby(*point));
                let clicks = nearby.clone().count();
                if clicks >= 2 && nearby.clone().any(|(_, left, _)| *left) {
                    // A spot first confirmed during this visit gets its try on the next one.
                    place.left = nearby.filter(|(_, _, ready)| *ready).count() >= 2;
                    self.confirm(place, clicks);
                    continue;
                }
            }
            self.places.push_back(place);
        }
    }

    fn forget_app(&mut self, id: &str, current: &Target) {
        self.parked.retain(|app| app.id != id);
        if id == current.app_id() {
            self.forget_spots();
        }
    }

    fn forget_spots(&mut self) {
        self.places.clear();
        self.spots.clear();
        self.blocked = 0;
        if matches!(self.pending, Some(ClickNotice::Blocked(_))) {
            self.pending = None;
        }
        self.watch_reaction_from = None;
    }

    fn retried(&mut self, point: (u32, u32), picture: &Picture, at: Duration, command: &Command) {
        let image = std::cell::LazyCell::new(|| decode_picture(picture));
        for spot in &mut self.spots {
            if spot.can_retry()
                && (!spot.magnifier || !wants_zoom(command))
                && spot.nearby(point)
                && image.as_ref().is_some_and(|image| spot.matches(image))
            {
                spot.retry = SpotRetry::Sent;
                spot.at = at;
            }
        }
    }

    // An input that led to another page says nothing about the buttons on the old one.
    fn turned_since(&self, start: Instant) -> bool {
        self.turned_at.is_some_and(|at| at >= start)
    }

    fn capture_click(
        &mut self,
        picture: &Picture,
        point: (u32, u32),
        at: Duration,
        magnifier_clicks: Option<usize>,
    ) {
        let Some(image) = decode_picture(picture) else {
            return;
        };
        if let Some(spot) = self.spots.iter_mut().find(|spot| {
            (magnifier_clicks.is_none() || spot.magnifier)
                && spot.nearby(point)
                && spot.matches(&image)
        }) {
            if magnifier_clicks.is_some() && spot.retry == SpotRetry::Sent {
                spot.retry = SpotRetry::Zoomed;
            }
            return;
        }
        let Some(mut place) = DeadSpot::capture(&image, point, at) else {
            return;
        };
        if let Some(clicks) = magnifier_clicks {
            place.magnifier = true;
            self.confirm(place, clicks);
        } else {
            self.places.push_back(place);
        }
        if self.places.len() + self.spots.len() > MAX_SPOTS {
            if self
                .spots
                .front()
                .is_some_and(|spot| self.places.front().is_none_or(|place| spot.at <= place.at))
            {
                self.spots.pop_front();
            } else {
                self.places.pop_front();
            }
        }
    }

    fn confirm(&mut self, mut place: DeadSpot, clicks: usize) {
        if self.parked.len() == MAX_SPOT_PAGES {
            self.parked.pop_front();
        }
        place.clicks = clicks;
        self.spots.push_back(place);
    }

    fn remember(&mut self, clicks: usize) {
        // A reminder about the previous page cannot confirm this page's clicks.
        if self.last.is_some_and(|(start, _)| self.turned_since(start)) {
            return;
        }
        for place in std::mem::take(&mut self.places) {
            self.confirm(place, clicks);
        }
    }
}

struct UsageDrain {
    epoch: u64,
    turn: u64,
    since: Instant,
}

pub struct TaskMachine {
    id: u64,
    conversation: u64,
    pub(super) target: Target,
    apps_enabled: bool,
    pub(super) cleanup: AppCleanup,
    pub(super) initial_apps: Option<String>,
    pub(super) listed_apps: Vec<ListedApp>,
    started_names: BTreeMap<String, String>,
    last_running_apps: Option<Vec<String>>,
    target_notice: Option<String>,
    missing: bool,
    window_deadline: Option<Instant>,
    pub(super) windows_seen: BTreeSet<String>,
    first_window: Option<FirstWindowWait>,
    switches: usize,
    note_app: Option<NoteApp>,
    retried_after_input: bool,
    idle_rounds: Option<(IdleRound, usize)>,
    wait_run: Option<WaitRun>,
    loading: Option<LoadingWait>,
    // Page changes wake the wait, but the next picture can still be blank.
    loading_since: Option<Instant>,
    input_pages: BTreeMap<String, Option<page_loading::Page>>,
    has_marks: bool,
    settings: TaskSettings,
    context: TaskContext,
    state: TaskState,
    reason: Option<PauseReason>,
    detail: Option<String>,
    error: Option<TaskError>,
    question: Option<String>,
    summary: Option<String>,
    request_text: String,
    last_picture: Option<TaskPicture>,
    answer_picture: AnswerPicture,
    pages: WebPages,
    prior_context: Option<String>,
    end_question: Option<String>,
    started: bool,
    run_epoch: u64,
    phase: Phase,
    preflight: Option<Preflight>,
    round: Option<Round>,
    settle_since: Option<Instant>,
    change_seed: Option<RoundSeed>,
    lease: Option<u64>,
    released_leases: Vec<u64>,
    next_round: u64,
    next_turn: u64,
    next_command: u64,
    address_bar_possible: bool,
    usage: Usage,
    usage_drains: Vec<UsageDrain>,
    steps: Vec<StepView>,
    step_views_total: u64,
    steps_in_quota: usize,
    started_at: Option<Instant>,
    started_at_ms: u64,
    ended_at_ms: Option<u64>,
    running_since: Option<Instant>,
    running_total: Duration,
    limit_running_total: Duration,
    no_valid_rounds: usize,
    repetition: Repetition,
    // Most recently shown page last. Survives switching applications.
    scroll_pages: Vec<ScrollPage>,
    click_wait: ClickWait,
    stale_clicks: [Option<ClickPoint>; 2],
    pending_scroll: Option<Instant>,
    // A reaction in one application says nothing about a close in another.
    pending_closes: BTreeMap<String, PendingClose>,
    effort_override: Option<String>,
    // Broken replies in a row that sent no input.
    engine_failures: Vec<EngineErrorKind>,
    lease_losses: usize,
    done_check: DoneCheck,
    tab_strips: BTreeMap<String, TabStrip>,
    latest_frame: u64,
    latest_title: Option<String>,
    latest_focus: Option<uuid::Uuid>,
    latest_text_focus: TextFocus,
    latest_windows: usize,
    latest_blank: bool,
    latest_cursor_shape: Option<String>,
    latest_changed_since_fetch: Option<NormalizedRect>,
    last_change_at: Option<Instant>,
    last_click_reaction_at: Option<Instant>,
    last_click_effect_at: Option<Instant>,
    last_non_small_change_at: Option<Instant>,
    last_page_change_at: Option<Instant>,
    timing: TimingInstants,
    last_timing: TimingInstants,
    revision: u64,
    dirty: bool,
    save: bool,
}

impl TaskMachine {
    pub fn new(id: u64, settings: TaskSettings) -> Self {
        Self::for_target(id, settings, Target::Desktop, false, 0)
    }

    pub(super) fn for_target(
        id: u64,
        settings: TaskSettings,
        target: Target,
        apps_enabled: bool,
        started_at_ms: u64,
    ) -> Self {
        let context = settings.context(apps_enabled);
        Self {
            id,
            conversation: id,
            cleanup: AppCleanup {
                original: target.clone(),
                started: BTreeMap::new(),
                inherited: BTreeMap::new(),
            },
            target,
            apps_enabled,
            initial_apps: None,
            listed_apps: Vec::new(),
            started_names: BTreeMap::new(),
            last_running_apps: None,
            target_notice: None,
            missing: false,
            window_deadline: None,
            windows_seen: BTreeSet::new(),
            first_window: None,
            switches: 0,
            note_app: None,
            retried_after_input: false,
            idle_rounds: None,
            wait_run: None,
            loading: None,
            loading_since: None,
            input_pages: BTreeMap::new(),
            has_marks: false,
            settings,
            context,
            state: TaskState::Running,
            reason: None,
            detail: None,
            error: None,
            question: None,
            summary: None,
            request_text: String::new(),
            last_picture: None,
            answer_picture: AnswerPicture::default(),
            pages: WebPages::default(),
            prior_context: None,
            end_question: None,
            started: false,
            run_epoch: 1,
            phase: Phase::Idle,
            preflight: None,
            round: None,
            settle_since: None,
            change_seed: None,
            lease: None,
            released_leases: Vec::new(),
            next_round: 1,
            next_turn: 1,
            next_command: 1,
            address_bar_possible: false,
            usage: Usage::default(),
            usage_drains: Vec::new(),
            steps: Vec::new(),
            step_views_total: 0,
            steps_in_quota: 0,
            started_at: None,
            started_at_ms,
            ended_at_ms: None,
            running_since: None,
            running_total: Duration::ZERO,
            limit_running_total: Duration::ZERO,
            no_valid_rounds: 0,
            repetition: Repetition::default(),
            scroll_pages: Vec::new(),
            click_wait: ClickWait::default(),
            stale_clicks: [None; 2],
            pending_scroll: None,
            pending_closes: BTreeMap::new(),
            effort_override: None,
            engine_failures: Vec::new(),
            lease_losses: 0,
            done_check: DoneCheck::default(),
            tab_strips: BTreeMap::new(),
            latest_frame: 0,
            latest_title: None,
            latest_focus: None,
            latest_text_focus: TextFocus::Unknown,
            latest_windows: 0,
            latest_blank: false,
            latest_cursor_shape: None,
            latest_changed_since_fetch: None,
            last_change_at: None,
            last_click_reaction_at: None,
            last_click_effect_at: None,
            last_non_small_change_at: None,
            last_page_change_at: None,
            timing: TimingInstants::default(),
            last_timing: TimingInstants::default(),
            revision: 0,
            dirty: false,
            save: false,
        }
    }

    pub(super) fn set_skills(&mut self, skills: crate::apps::skills::Snapshot) {
        let (id, name) = match &self.target {
            Target::App { id, name } => (id.as_str(), name.as_str()),
            _ => ("", ""),
        };
        self.context.set_skills(id, name, skills);
    }

    pub(super) fn set_utc_offset(&mut self, offset: Option<i16>) {
        self.context.history.utc_offset = offset;
    }

    pub(super) fn is_paused(&self) -> bool {
        self.state == TaskState::Paused
    }

    pub(super) fn update_settings(&mut self, settings: TaskSettings, new_engine: bool) {
        debug_assert!(self.is_paused());
        if new_engine {
            self.usage_drains.clear();
        }
        if new_engine
            || self.settings.effort != settings.effort
            || self.settings.mode != settings.mode
        {
            self.effort_override = None;
        }
        if settings != self.settings {
            // As on restore, only future commands use the new coordinate space.
            let mut context = settings.context(self.apps_enabled);
            if self.conversation != self.id {
                context.allow_conversation_close();
            }
            context.history = std::mem::take(&mut self.context.history);
            self.context = context;
            self.settings = settings;
        }
    }

    pub(super) fn follow_up(
        &mut self,
        conversation: u64,
        context: Option<String>,
        inherited: BTreeMap<String, String>,
    ) {
        self.context.allow_conversation_close();
        self.conversation = conversation;
        self.prior_context = context;
        self.cleanup.inherited = inherited;
    }

    pub(super) fn restore(
        record: TaskRecord,
        settings: TaskSettings,
        apps_enabled: bool,
        now: Instant,
        timestamp: u64,
    ) -> Option<Self> {
        let saved = record.continuation?;
        let view = record.view;
        let mut task = Self::for_target(
            view.id,
            settings,
            view.target.clone(),
            apps_enabled,
            view.started_at,
        );
        if view.conversation != view.id {
            task.context.allow_conversation_close();
        }
        task.conversation = view.conversation;
        task.started = true;
        task.started_at = Some(
            now.checked_sub(Duration::from_millis(
                timestamp.saturating_sub(view.started_at),
            ))
            .unwrap_or(now),
        );
        task.running_total = Duration::try_from_secs_f64(view.elapsed_running).ok()?;
        task.state = view.state;
        task.reason = view.reason;
        task.revision = view.revision;
        task.step_views_total = view.step_count();
        task.request_text = view.request;
        task.question = view.question;
        task.summary = view.summary;
        task.steps = view.steps;
        task.pages.titles = view.pages;
        task.pages.frozen =
            saved.done_check.answer.is_some() || saved.done_check.closing_answer.is_some();
        task.usage = view.usage;
        task.context.history = saved.history;
        task.next_round = saved.next_round;
        task.next_turn = saved.next_turn;
        task.next_command = saved.next_command;
        task.address_bar_possible = saved.address_bar_possible;
        task.steps_in_quota = saved.steps_in_quota;
        task.limit_running_total = saved.limit_running;
        task.no_valid_rounds = saved.no_valid_rounds;
        task.repetition = saved.repetition;
        task.done_check = saved.done_check;
        if let Some(cleanup) = saved.cleanup {
            task.cleanup = cleanup;
        }
        Some(task)
    }

    fn record(&self, now: Instant) -> TaskRecord {
        let mut record = TaskRecord {
            view: self.view(now),
            continuation: None,
            utc_offset: None,
            corrections: Vec::new(),
            notes: Vec::new(),
            end_question: self.end_question.clone(),
            started_apps: BTreeMap::new(),
        };
        // Pictures only live in memory. The record already retains user text separately.
        record.view.picture = None;
        record.view.page = None;
        record.view.corrections.clear();
        if terminal(self.state) {
            record.remember(&self.context.history, Some(&self.cleanup));
        } else {
            let mut history = self.context.history.clone();
            // A correction may still be waiting for the active command's result.
            if let Some(round) = &self.round {
                round.append_corrections(&mut history);
            }
            record.continuation = Some(Continuation {
                history,
                next_round: self.next_round,
                next_turn: self.next_turn,
                next_command: self.next_command,
                address_bar_possible: self.address_bar_possible,
                steps_in_quota: self.steps_in_quota,
                limit_running: self.limit_running_elapsed(now),
                no_valid_rounds: self.no_valid_rounds,
                repetition: self.repetition.clone(),
                done_check: self.done_check.clone(),
                cleanup: Some(self.cleanup.clone()),
            });
        }
        record
    }

    pub fn handle(&mut self, input: Input, now: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();
        let previous = (self.state, self.reason);
        let times = |timing: TimingInstants| {
            [
                timing.picture_ready,
                timing.request_sent,
                timing.response_headers,
                timing.first_text,
                timing.first_command_complete,
                timing.first_command_result,
            ]
        };
        let before = times(self.timing);
        self.handle_input(input, now, &mut effects);
        self.service(now, &mut effects);
        let after = times(self.timing);
        if (after[0].is_some() || after[1].is_some()) && before != after {
            super::trace::timing(self.id, self.next_turn - 1, after);
        }
        if self.dirty {
            self.revision += 1;
        }
        if self.state != previous.0 && terminal(self.state) {
            self.click_wait.visits.painted = None;
            self.pending_closes.clear();
            self.ended_at_ms = Some(self.timestamp_ms(now));
        }
        if self.save || (self.state, self.reason) != previous {
            self.save = false;
            effects.push(Effect::Save(Box::new(self.record(now))));
        }
        if self.dirty {
            self.dirty = false;
            effects.push(Effect::PublishView(self.view(now)));
        }
        effects
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        if !self.started || terminal(self.state) {
            return self
                .usage_drains
                .iter()
                .map(|drain| drain.since + USAGE_DRAIN)
                .min();
        }
        let mut deadlines = Vec::new();
        if self.phase == Phase::Preflight {
            if let Some(preflight) = &self.preflight {
                if preflight.stage == PreflightStage::AcquireWait {
                    deadlines.push(preflight.next_acquire);
                }
                if preflight.stage == PreflightStage::WindowWait {
                    deadlines.extend(self.window_deadline);
                }
            }
        }
        if let Some(round) = &self.round {
            if let Some(app) = &round.app {
                deadlines.push(app.started_at + APP_TIMEOUT);
            }
            if let Some(watch) = &round.watch {
                deadlines.push(watch.until);
            }
            if let Some(wait) = &round.wait {
                deadlines.push(wait.ends_at());
            }
        }
        if let Some(loading) = &self.loading {
            deadlines.push(loading.ends_at());
            deadlines.extend(self.wait_run.as_ref().and_then(WaitRun::pause_at));
        }
        if let Some((deadline, _)) = self.settle_deadline() {
            deadlines.push(deadline);
        }
        deadlines.extend(self.change_settle_deadline());
        deadlines.extend(
            self.usage_drains
                .iter()
                .map(|drain| drain.since + USAGE_DRAIN),
        );
        if self.state == TaskState::Running {
            if let Some(deadline) = self.running_limit_deadline() {
                deadlines.push(deadline);
            }
        }
        deadlines.into_iter().min()
    }

    pub fn view(&self, now: Instant) -> TaskView {
        let answer = self
            .done_check
            .shown_answer()
            .filter(|_| !terminal(self.state));
        TaskView {
            target: self.target.clone(),
            id: self.id,
            conversation: self.conversation,
            revision: self.revision,
            state: self.state,
            reason: self.reason,
            detail: self.detail.clone(),
            error: self.error,
            request: self.request_text.clone(),
            corrections: self
                .context
                .history
                .user_texts()
                .skip(1)
                .map(str::to_owned)
                .chain(
                    self.round
                        .iter()
                        .flat_map(|round| round.say_texts.iter().map(|(text, _)| text.clone())),
                )
                .collect(),
            picture: if self.state == TaskState::Done || answer.is_some() {
                self.answer_picture.kept.clone()
            } else {
                self.last_picture.clone()
            },
            // The last round's picture still applies while the next one is loading.
            page: if self.state == TaskState::Running && answer.is_none() {
                self.pages.current.clone()
            } else {
                None
            },
            pages: self.pages.titles.clone(),
            question: self.question.clone(),
            summary: answer.or(self.summary.as_ref()).cloned(),
            tidying: answer.is_some(),
            activity: self.activity(),
            steps: self.steps.clone(),
            usage: self.usage.clone(),
            elapsed_running: self.running_elapsed(now).as_secs_f64(),
            started_at: self.started_at_ms,
            ended_at: self.ended_at_ms,
            last_round: self.timing_view(),
        }
    }

    fn handle_input(&mut self, input: Input, now: Instant, effects: &mut Vec<Effect>) {
        if let Input::Engine {
            turn,
            event: EngineEvent::Ended { usage },
            ..
        } = &input
        {
            if self.drain_usage(turn, usage) {
                self.save = true;
                self.touch();
                return;
            }
        }
        if let Input::Engine {
            turn,
            event: EngineEvent::Failed(_),
            ..
        } = &input
        {
            if self.finish_usage_drain(turn) {
                self.touch();
                return;
            }
        }
        if terminal(self.state) {
            self.release_orphaned_acquire(&input, effects);
            return;
        }
        match input {
            Input::Start { text } => self.start(text, now, effects),
            Input::Say { text } => self.say(text, now, effects),
            Input::Pause => {
                if self.started && self.state == TaskState::Running {
                    self.pause(PauseReason::User, "paused by the user".into(), now, effects);
                }
            }
            Input::Resume => self.resume(now, effects),
            Input::Stop => self.stop(now, effects),
            Input::Port(event) => self.port_event(event, now, effects),
            Input::Listed { epoch, result } => {
                if self
                    .pending_app(epoch, now)
                    .is_some_and(|app| matches!(app, Command::Apps))
                {
                    self.app_result(result.map(CommandOutcome::Listed), None, now, effects);
                }
            }
            Input::AppStarted { id, generation } => {
                self.dirty |= self.pages.current.take().is_some();
                if let Some(round) = &mut self.round {
                    round.launched = Some((id.clone(), now));
                }
                self.forget_app(&id);
                if let Some(app) = self.listed_apps.iter_mut().find(|app| app.id == id) {
                    app.state = "running";
                }
                self.cleanup.started.insert(id, generation);
                self.save = true;
            }
            Input::ReturningForClose {
                epoch,
                replacement,
                app,
            } => {
                if matches!(self.pending_app(epoch, now), Some(Command::Close { .. })) {
                    if replacement.target == Target::None && !self.done_check.cleaning_up() {
                        self.app_result(
                            Err(super::service::SWITCH_FIRST.into()),
                            None,
                            now,
                            effects,
                        );
                        return;
                    }
                    // Keep the original command and deadline until the stop finishes.
                    self.round.as_mut().unwrap().close_after_switch = Some(app);
                    self.run_epoch += 1;
                    self.replace_target(replacement, now, effects);
                    self.save = true;
                    self.touch();
                }
            }
            Input::Closed { epoch, result } => {
                if matches!(self.pending_app(epoch, now), Some(Command::Close { .. })) {
                    let outcome = result.map(|id| {
                        self.forget_stopped_app(&id);
                        self.answer_picture.last_work = None;
                        if let Some(round) = self.round.as_ref().filter(|r| !r.ignore_rest) {
                            if let Some(CloseTail::Done(text)) = &round.after_close {
                                self.done_check.keep_answer(
                                    text.as_deref(),
                                    round.picture.as_ref().and(self.last_picture.as_ref()),
                                    &mut self.answer_picture,
                                    &mut self.pages,
                                    Some(round),
                                );
                            }
                        }
                        CommandOutcome::Ok
                    });
                    self.app_result(outcome, None, now, effects);
                }
            }
            Input::AppsChecked {
                turn,
                mut remaining,
                ..
            } => {
                if self
                    .round
                    .as_ref()
                    .is_some_and(|r| r.turn == turn && r.checking_apps)
                {
                    self.omit_kept_apps(&mut remaining);
                    self.check_done(remaining, now, effects);
                }
            }
            Input::NoteReturnChecked {
                epoch,
                same_running_app,
            } => {
                if let Some(Command::Switch { name } | Command::Start { name }) =
                    self.pending_app(epoch, now).cloned()
                {
                    let refusal = match &mut self.note_app {
                        Some(app) if same_running_app => app.state.refuse(),
                        _ => None,
                    };
                    if let Some(reason) = refusal {
                        self.app_result(Err(reason.into()), None, now, effects);
                    } else {
                        effects.push(Effect::Retarget { epoch, name });
                    }
                }
            }
            Input::Retargeted { epoch, result } => {
                if self.pending_app(epoch, now).is_some_and(|app| {
                    matches!(app, Command::Start { .. } | Command::Switch { .. })
                }) {
                    match result {
                        Ok(target) => self.app_result(Ok(CommandOutcome::Ok), target, now, effects),
                        Err(error) => self.app_result(Err(error), None, now, effects),
                    }
                }
            }
            Input::Acquire { epoch, result } => self.acquire_result(epoch, result, now, effects),
            Input::Fetch {
                epoch,
                round,
                result,
            } => self.fetch_result(epoch, round, result, now, effects),
            Input::RunningApps {
                epoch,
                round,
                result,
                remaining,
            } => self.running_apps_result(epoch, round, result, remaining, now, effects),
            Input::ActSend {
                epoch,
                turn,
                command,
                result,
            } => self.act_send_result(epoch, turn, command, result, now, effects),
            Input::Engine {
                epoch,
                turn,
                event,
                timing,
            } => self.engine_event(epoch, turn, event, timing, now, effects),
            Input::Tick => {}
        }
    }

    fn start(&mut self, text: String, now: Instant, effects: &mut Vec<Effect>) {
        if self.started {
            return;
        }
        self.started = true;
        self.save = true;
        self.context.history.add_user_event_with_context(
            Some(&text),
            self.started_at_ms,
            self.prior_context.take().as_deref(),
        );
        self.request_text = text;
        self.started_at = Some(now);
        self.running_since = Some(now);
        self.wait_for_first_window(now);
        self.touch();
        let seed = self.fresh_seed(Vec::new());
        self.begin_seed(seed, now, effects);
    }

    fn say(&mut self, text: String, now: Instant, effects: &mut Vec<Effect>) {
        if !self.started {
            return;
        }
        self.save = true;
        self.done_check.answer = None;
        self.done_check.closing_answer = None;
        self.done_check.shown = false;
        self.answer_picture = AnswerPicture::default();
        self.pages.frozen = false;
        self.done_check.next_command_at_check = 0;
        self.done_check.progress = CleanupProgress::default();
        for strip in self.tab_strips.values_mut() {
            strip.kept_tabs.clear();
            strip.kept_clicks.clear();
        }
        if mentions_closing(&text) {
            self.done_check.kept_apps.clear();
        }
        self.input_pages.clear();
        self.loading_since = None;
        self.wait_run = None;
        if let Some(wait) = &mut self.first_window {
            wait.ignored = 0;
        }
        self.engine_failures.clear();
        self.switches = 0;
        self.note_app = None;
        self.retried_after_input = false;
        self.idle_rounds = None;
        self.repetition.scrolling = ScrollRun::default();
        self.scroll_pages.clear();
        self.repetition.zooming = ZoomRun::default();
        self.stale_clicks = [None; 2];
        self.click_wait.forget_spots();
        self.click_wait.parked.clear();
        self.click_wait.turned_at = Some(now);
        self.click_wait.visits = PageVisits::default();
        self.click_wait.picture_watch = PictureWatch::default();
        self.click_wait.returns = Default::default();
        let at = self.timestamp_ms(now);
        if self.state == TaskState::Paused {
            self.context.history.add_user_event(Some(&text), at);
            self.touch();
            self.resume(now, effects);
            return;
        }
        if self.state != TaskState::Running {
            return;
        }
        match self.phase {
            Phase::Round => {
                let should_restart = {
                    let Some(round) = self.round.as_mut() else {
                        return;
                    };
                    round.say_pending = true;
                    round.say_texts.push((text, at));
                    round.ignore_rest = true;
                    skip_queued(round, now);
                    cancel_turn_effect(round, effects);
                    round.active.is_none()
                };
                if should_restart {
                    self.close_interrupted_round(now, effects);
                    let seed = self.fresh_seed(Vec::new());
                    self.begin_seed(seed, now, effects);
                }
            }
            Phase::Settling => {
                if let Some(round) = self.round.as_mut() {
                    round.say_texts.push((text, at));
                } else {
                    self.context.history.add_user_event(Some(&text), at);
                }
                self.close_interrupted_round(now, effects);
                let seed = self.fresh_seed(Vec::new());
                self.begin_seed(seed, now, effects);
            }
            Phase::Preflight | Phase::ChangeSettling => {
                // The picture has not been submitted yet; the same acquire,
                // fetch, or change restart can serve the correction because it
                // is taken afterwards.
                if let Some(preflight) = self.preflight.as_mut() {
                    preflight.seed.done_check = None;
                    preflight.seed.closing_tabs = None;
                }
                if let Some(seed) = self.change_seed.as_mut() {
                    seed.done_check = None;
                    seed.closing_tabs = None;
                }
                self.context.history.add_user_event(Some(&text), at);
                self.touch();
            }
            Phase::Idle | Phase::Loading => {
                self.loading = None;
                self.context.history.add_user_event(Some(&text), at);
                self.touch();
                let seed = self.fresh_seed(Vec::new());
                self.begin_seed(seed, now, effects);
            }
        }
    }

    fn pause(
        &mut self,
        reason: PauseReason,
        detail: String,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        if terminal(self.state) || self.state == TaskState::Paused {
            return;
        }
        if matches!(
            reason,
            PauseReason::Limit | PauseReason::Stuck | PauseReason::Error
        ) && self.done_check.shown_answer().is_some()
        {
            self.stop(now, effects);
            return;
        }
        if reason == PauseReason::Stuck && self.done_check.answer.is_some() {
            self.finish_done(now, effects);
            return;
        }
        self.cancel_current_turn(effects);
        self.abandon_work(now, effects);
        self.release_lease(effects);
        self.run_epoch += 1;
        self.state = TaskState::Paused;
        self.stale_clicks = [None; 2];
        self.reason = Some(reason);
        if reason == PauseReason::Takeover {
            self.address_bar_possible = false;
        }
        self.detail = Some(detail.clone());
        if reason == PauseReason::Question {
            self.done_check.shown = false;
            self.done_check.closing_answer = None;
            self.pages.frozen = false;
            self.question = Some(detail);
        }
        self.stop_running_clock(now);
        self.phase = Phase::Idle;
        self.touch();
    }

    fn resume(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        if self.state != TaskState::Paused {
            return;
        }
        // A newly lowered limit may already be spent, even after a manual pause.
        let limit = self.reason == Some(PauseReason::Limit);
        if limit || self.steps_in_quota >= self.settings.step_limit {
            self.steps_in_quota = 0;
        }
        if limit || self.limit_running_total >= self.settings.running_limit {
            self.limit_running_total = Duration::ZERO;
        }
        let restarted = self.reason == Some(PauseReason::Restarted);
        self.context
            .history
            .add_user_event(None, self.timestamp_ms(now));
        if restarted {
            self.summary = None;
        }
        self.run_epoch += 1;
        self.switches = 0;
        self.engine_failures.clear();
        self.note_app = None;
        self.retried_after_input = false;
        self.idle_rounds = None;
        self.repetition.scrolling = ScrollRun::default();
        self.scroll_pages.clear();
        self.repetition.zooming = ZoomRun::default();
        self.click_wait.visits.painted = None;
        self.click_wait.picture_watch = PictureWatch::default();
        self.click_wait.returns = Default::default();
        self.wait_run = None;
        if let Some(wait) = &mut self.first_window {
            wait.ignored = 0;
        }
        self.missing = false;
        self.state = TaskState::Running;
        self.reason = None;
        self.detail = None;
        self.error = None;
        self.question = None;
        self.running_since = Some(now);
        self.touch();
        let mut notices = vec![
            "The person may have changed the screen while the task was paused; use this new picture."
                .into(),
        ];
        if restarted {
            notices.push(RESTART_NOTICE.into());
        }
        let seed = self.fresh_seed(notices);
        self.begin_seed(seed, now, effects);
    }

    fn stop(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        if terminal(self.state) {
            return;
        }
        self.cancel_current_turn(effects);
        if self.done_check.shown_answer().is_some() {
            self.run_epoch += 1;
            self.finish_done(now, effects);
            return;
        }
        self.abandon_work(now, effects);
        self.release_lease(effects);
        self.run_epoch += 1;
        self.state = TaskState::Stopped;
        self.answer_picture = AnswerPicture::default();
        self.end_question = self.question.take();
        self.reason = None;
        self.detail = None;
        self.error = None;
        self.stop_running_clock(now);
        self.phase = Phase::Idle;
        self.touch();
    }

    fn finish_done(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        self.abandon_work(now, effects);
        self.release_lease(effects);
        self.state = TaskState::Done;
        self.summary = Some(
            self.done_check
                .closing_answer
                .take()
                .or(self.done_check.answer.take())
                .unwrap_or_else(|| "Task completed".into()),
        );
        self.reason = None;
        self.detail = None;
        self.error = None;
        self.question = None;
        self.stop_running_clock(now);
        self.phase = Phase::Idle;
        self.touch();
    }

    fn fresh_seed(&mut self, notices: Vec<String>) -> RoundSeed {
        let logical = self.next_round;
        self.next_round += 1;
        RoundSeed {
            logical,
            notices,
            done_check: None,
            closing_tabs: None,
            click_y: None,
            only_tidied: false,
            zoom: None,
            zoom_counted_in_reply: false,
            after_submit: false,
            change_restart_used: false,
        }
    }

    fn continued_seed(
        &mut self,
        round: &Round,
        extra_notices: Vec<String>,
        same_logical_round: bool,
    ) -> RoundSeed {
        let logical = if same_logical_round {
            round.logical
        } else {
            let logical = self.next_round;
            self.next_round += 1;
            logical
        };
        let mut notices = round.seed.notices.clone();
        notices.extend(extra_notices);
        RoundSeed {
            logical,
            notices,
            done_check: round.seed.done_check.clone(),
            closing_tabs: None,
            click_y: round.seed.click_y,
            only_tidied: same_logical_round && round.seed.only_tidied,
            zoom: round.zoom_next.or(round.seed.zoom),
            zoom_counted_in_reply: round.seed.zoom_counted_in_reply || round.counts_zoom(),
            after_submit: round.seed.after_submit,
            change_restart_used: round.change_restart_used,
        }
    }

    fn begin_seed(&mut self, seed: RoundSeed, now: Instant, effects: &mut Vec<Effect>) {
        if self.state != TaskState::Running {
            return;
        }
        if self.missing {
            if self.apps_enabled {
                let round = seed.logical;
                self.preflight = Some(Preflight {
                    seed,
                    prepared: None,
                    stage: PreflightStage::RunningApps,
                    acquire_started: now,
                    next_acquire: now,
                });
                self.phase = Phase::Preflight;
                effects.push(Effect::RunningApps {
                    epoch: self.run_epoch,
                    round,
                });
                self.touch();
            } else {
                self.start_round(seed, None, None, PreparedPicture::default(), now, effects);
            }
            return;
        }
        let stage = if self.lease.is_some() {
            PreflightStage::Fetch
        } else {
            effects.push(Effect::Acquire {
                epoch: self.run_epoch,
            });
            PreflightStage::Acquire
        };
        self.preflight = Some(Preflight {
            seed,
            prepared: None,
            stage,
            acquire_started: now,
            next_acquire: now,
        });
        self.phase = Phase::Preflight;
        if self
            .preflight
            .as_ref()
            .is_some_and(|preflight| preflight.stage == PreflightStage::Fetch)
        {
            self.emit_fetch(effects);
        }
        self.touch();
    }

    fn emit_fetch(&mut self, effects: &mut Vec<Effect>) {
        let Some(preflight) = &self.preflight else {
            return;
        };
        effects.push(Effect::Fetch {
            epoch: self.run_epoch,
            round: preflight.seed.logical,
            max_side: self.settings.max_side,
            zoom: preflight.seed.zoom,
        });
    }

    fn acquire_result(
        &mut self,
        epoch: u64,
        result: AcquireInput,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        if epoch != self.run_epoch
            || self.phase != Phase::Preflight
            || self.preflight.as_ref().is_none_or(|preflight| {
                !matches!(
                    preflight.stage,
                    PreflightStage::Acquire | PreflightStage::AcquireWait
                )
            })
        {
            if let AcquireInput::Acquired { lease } = result {
                effects.push(Effect::Release { lease });
            }
            return;
        }
        match result {
            AcquireInput::Acquired { lease } => {
                self.lease = Some(lease);
                if let Some(preflight) = self.preflight.as_mut() {
                    preflight.stage = PreflightStage::Fetch;
                }
                self.emit_fetch(effects);
                self.touch();
            }
            AcquireInput::Busy => {
                let Some(preflight) = self.preflight.as_mut() else {
                    return;
                };
                if now.saturating_duration_since(preflight.acquire_started) >= ACQUIRE_TIMEOUT {
                    self.pause(
                        PauseReason::Error,
                        "the desktop input stayed busy for 5 seconds".into(),
                        now,
                        effects,
                    );
                } else {
                    preflight.stage = PreflightStage::AcquireWait;
                    preflight.next_acquire = now + ACQUIRE_RETRY;
                }
            }
            AcquireInput::Failed(error) => {
                self.pause(PauseReason::Error, error, now, effects);
            }
            AcquireInput::Unavailable(error) => {
                self.first_window = None;
                self.click_wait
                    .forget_app(self.target.app_id(), &self.target);
                if let Some(mut preflight) = self.preflight.take() {
                    self.missing = true;
                    self.detail = Some(error);
                    preflight
                        .seed
                        .notices
                        .retain(|notice| notice == RESTART_NOTICE);
                    if self.apps_enabled {
                        let round = preflight.seed.logical;
                        preflight.stage = PreflightStage::RunningApps;
                        self.preflight = Some(preflight);
                        effects.push(Effect::RunningApps {
                            epoch: self.run_epoch,
                            round,
                        });
                    } else {
                        self.start_round(
                            preflight.seed,
                            None,
                            None,
                            PreparedPicture::default(),
                            now,
                            effects,
                        );
                    }
                }
            }
        }
    }

    fn release_orphaned_acquire(&mut self, input: &Input, effects: &mut Vec<Effect>) {
        if let Input::Acquire {
            result: AcquireInput::Acquired { lease },
            ..
        } = input
        {
            effects.push(Effect::Release { lease: *lease });
        }
    }

    fn wait_for_first_window(&mut self, since: Instant) {
        self.first_window = match &self.target {
            Target::App { id, .. } if !self.windows_seen.contains(id) => {
                Some(FirstWindowWait { since, ignored: 0 })
            }
            _ => None,
        };
    }

    fn running_apps_for_prompt(
        &mut self,
        result: Option<&Result<RunningApps, String>>,
    ) -> Option<Vec<String>> {
        if !self.apps_enabled {
            return None;
        }
        if let Some(Ok(apps)) = result {
            self.last_running_apps = Some(apps.others.clone());
            self.windows_seen.extend(apps.with_windows.iter().cloned());
            if !apps.current_running {
                self.first_window = None;
            }
        }
        if self.windows_seen.contains(self.target.app_id()) {
            self.first_window = None;
        }
        self.last_running_apps.clone()
    }

    fn running_apps_result(
        &mut self,
        epoch: u64,
        round_id: u64,
        result: Result<RunningApps, String>,
        remaining: Option<Vec<RemainingApp>>,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        let valid = epoch == self.run_epoch
            && self.phase == Phase::Preflight
            && self.preflight.as_ref().is_some_and(|preflight| {
                preflight.stage == PreflightStage::RunningApps && preflight.seed.logical == round_id
            });
        if !valid {
            return;
        }
        let Some(mut preflight) = self.preflight.take() else {
            return;
        };
        self.phase = Phase::Idle;
        // A different application may have stopped or restarted while we left
        // the last one. A user correction can also have ended cleanup by now.
        if let Some(mut remaining) = remaining.filter(|_| self.cleaning_up_at_list()) {
            self.omit_kept_apps(&mut remaining);
            if remaining.is_empty() {
                // Window changes from a previous generation no longer count.
                // Windows in pre-existing or deliberately kept apps still do.
                if self.done_check.changed_windows.iter().all(|id| {
                    self.cleanup.started.contains_key(id) && !self.done_check.kept_apps.contains(id)
                }) {
                    self.finish_done(now, effects);
                    return;
                }
            } else {
                preflight.seed.notices.push(app_cleanup_notice(
                    &self.request_text,
                    &self.context.history,
                    &remaining,
                    false,
                ));
            }
        }
        let running_apps = self.running_apps_for_prompt(Some(&result));
        self.start_round(
            preflight.seed,
            None,
            running_apps,
            PreparedPicture::default(),
            now,
            effects,
        );
    }

    fn fetch_result(
        &mut self,
        epoch: u64,
        round_id: u64,
        result: Result<FetchSuccess, String>,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        let valid = epoch == self.run_epoch
            && self.phase == Phase::Preflight
            && self.preflight.as_ref().is_some_and(|preflight| {
                preflight.stage == PreflightStage::Fetch && preflight.seed.logical == round_id
            });
        if !valid {
            return;
        }
        let Some(mut preflight) = self.preflight.take() else {
            return;
        };
        self.phase = Phase::Idle;
        let success = match result {
            Ok(success) => success,
            Err(error) => {
                self.pause(PauseReason::Error, error, now, effects);
                return;
            }
        };
        let running_apps = self.running_apps_for_prompt(success.running_apps.as_ref());
        self.observe_scene(success.picture.frame, &success.picture.scene, now);
        if (success.picture.scene.window_count == 0 || success.picture.scene.blank)
            && self.window_deadline.is_some_and(|deadline| now < deadline)
        {
            preflight.prepared = None;
            preflight.stage = PreflightStage::WindowWait;
            self.preflight = Some(preflight);
            self.phase = Phase::Preflight;
            self.touch();
            return;
        }
        let prepared = preflight
            .prepared
            .and_then(Arc::into_inner)
            .and_then(OnceLock::into_inner)
            .unwrap_or_default();
        if let Some(until) = self.page_wait_deadline(prepared.page.as_ref(), now) {
            let mut motion = WaitMotion::default();
            motion.observe(self.latest_frame, now);
            self.loading = Some(LoadingWait {
                until,
                motion,
                next: LoadingNext::Recheck(preflight.seed),
            });
            self.phase = Phase::Loading;
            self.touch();
            return;
        }
        self.start_round(
            preflight.seed,
            Some(success),
            running_apps,
            prepared,
            now,
            effects,
        );
    }

    fn page_wait_deadline(
        &mut self,
        page: Option<&page_loading::Page>,
        now: Instant,
    ) -> Option<Instant> {
        let before = self.input_pages.get(self.target.app_id());
        if !page
            .zip(before)
            .is_some_and(|(page, before)| page.still_loading(before.as_ref()))
        {
            if self.loading_since.take().is_some() {
                self.wait_run = None;
            }
            return None;
        }
        // Frames can pause while the cross stays. Idle frames only call for a
        // fresh picture, at most once a second.
        if self.loading_since.is_none() {
            self.wait_run = None;
        }
        let since = *self.loading_since.get_or_insert(now);
        let until = since + LOADING_WAIT;
        let run = self.wait_run.get_or_insert(WaitRun {
            since,
            rounds: 0,
            slow_page: false,
        });
        run.slow_page |= now >= until;
        (now < until).then_some(until)
    }

    fn finish_strip(&self, seed: &RoundSeed) -> Option<&TabStrip> {
        let strip = self.tab_strips.get(self.target.app_id())?;
        if self.next_command == 1
            || seed.done_check.is_some()
            || seed.closing_tabs.is_some()
            || self.done_check.cleaning_up()
            || (!strip.single_blank
                && (strip.layout.count.is_none() || self.done_check.strips_rejected))
            || current_requests(&self.request_text, &self.context.history).any(may_want_app_open)
        {
            return None;
        }
        Some(strip)
    }

    // Share one decode on the fetch worker, including the initial tab strip.
    pub(super) fn prepare_picture(&mut self) -> Option<impl FnOnce(Picture) + 'static> {
        let seed = &self.preflight.as_ref()?.seed;
        if seed.done_check.is_some()
            || seed.closing_tabs.is_some()
            || self.done_check.cleaning_up()
            || self.done_check.shown_answer().is_some()
        {
            return None;
        }
        let strip = self.finish_strip(seed).cloned();
        let id = self.target.app_id();
        let changed = self.done_check.changed_windows.contains(id);
        let first = self.done_check.first_windows.get(id);
        let capture = first.is_none();
        let title = first.and_then(|w| w.0.clone());
        let prepared = Arc::new(OnceLock::new());
        self.preflight.as_mut()?.prepared = Some(Arc::clone(&prepared));
        Some(move |picture: Picture| {
            let Some(image) = decode_chrome(&picture) else {
                return;
            };
            let scale = image_pixels_per_logical_pixel(&image, &picture);
            let mut page = page_loading::Page::read(&image, scale);
            // A new tab can still be drawing its logo when the address goes in.
            page.blank |= picture
                .scene
                .focused_window_title
                .as_deref()
                .is_some_and(blank_tab);
            let mut result = PreparedPicture {
                page: Some(page),
                ..Default::default()
            };
            if capture && picture.scene.window_count == 1 {
                result.strip = TabStrip::from_image(&picture, &image, scale);
            } else if let Some(strip) = strip.filter(|strip| {
                (changed || strip.started_empty() || title != picture.scene.focused_window_title)
                    && strip.matches(&picture)
            }) {
                let tabs = TabMeasurement::measure(&image, &picture, scale);
                strip.can_close_extra(&tabs);
                result.tabs = Some(tabs);
            }
            let _ = prepared.set(result);
        })
    }

    fn finish_tabs_notice(
        &self,
        seed: &RoundSeed,
        picture: &Picture,
        measurement: &OnceCell<TabMeasurement>,
        now: Instant,
    ) -> Option<&'static str> {
        // The original empty tab can still be active above new background tabs.
        let id = self.target.app_id();
        let strip = self.finish_strip(seed)?;
        if (!strip.started_empty() && !self.done_check.changed_windows.contains(id))
            || self.stale_tab_picture(picture)
        {
            return None;
        }
        match strip.extra_tabs(picture, measurement)? {
            true if !self.done_check.strips_rejected
                && strip.can_close_extra(measurement.get()?) =>
            {
                Some(FINISH_CLOSE_TABS)
            }
            false if strip.filled_blank_tab(picture) && self.pending_close(now).is_none() => {
                Some(FINISH_REPLACE_TAB)
            }
            _ => None,
        }
    }

    fn observe_tabs(
        &mut self,
        seed: &RoundSeed,
        picture: &Picture,
        measurement: &OnceCell<TabMeasurement>,
        offer_close: bool,
    ) -> Option<TabCleanup> {
        let id = self.target.app_id();
        // Compare this picture with both the last close and the start of the task.
        let measure = || measurement.get_or_init(|| TabMeasurement::read(picture));
        if self.pending_closes.get(id).is_some_and(|close| {
            matches!(close.watch, CloseWatch::Tab { layout, scale }
                if scale == picture.scale && layout.readable() && layout.decreased_to(measure().layout))
        }) {
            self.pending_closes.remove(id);
        }
        let strip = self.tab_strips.get(id);
        if self.done_check.has_kept_answer() {
            let measured = strip
                .filter(|s| s.matches(picture))
                .map(|_| measure().layout)
                .unwrap_or_default();
            self.done_check
                .progress
                .observe(picture.scene.window_count, measured);
        }
        let strip = strip?;
        let extra = self
            .done_check
            .cleaning_up()
            .then(|| strip.extra_tabs(picture, measurement))
            .flatten();
        if extra == Some(false) {
            return Some(if strip.filled_blank_tab(picture) {
                TabCleanup::FilledBlank
            } else {
                TabCleanup::NoExtra
            });
        }
        let behind = seed.done_check.is_none()
            && extra == Some(true)
            && self.done_check.protects_page(
                id,
                picture.scene.focused_window_title.as_deref(),
                picture.scene.focused_window_key,
            );
        if seed.done_check.is_none() {
            self.done_check.answer.as_ref()?;
            // A click can close a background tab without a keyboard shortcut.
            if !behind && !self.done_check.reminds_answer() && seed.click_y.is_none() {
                return None;
            }
        }
        if self.done_check.strips_rejected
            || !strip.matches(picture)
            || current_requests(&self.request_text, &self.context.history).any(may_want_app_open)
        {
            return None;
        }
        if offer_close && extra == Some(true) && strip.can_close_extra(measure()) {
            return Some(TabCleanup::CloseTabs(if strip.started_empty() {
                CLOSE_ALL_TABS_NOTICE
            } else {
                CLOSE_TABS_NOTICE
            }));
        }
        let jpeg = Arc::clone(&strip.jpeg);
        Some(if behind {
            TabCleanup::ExtraBehind(jpeg)
        } else {
            TabCleanup::Compare(jpeg)
        })
    }

    fn start_round(
        &mut self,
        mut seed: RoundSeed,
        fetch: Option<FetchSuccess>,
        running_apps: Option<Vec<String>>,
        prepared: PreparedPicture,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        let measurement = prepared.tabs.map(OnceCell::from).unwrap_or_default();
        self.timing = TimingInstants {
            picture_ready: fetch.as_ref().map(|_| now),
            ..TimingInstants::default()
        };
        let closing_tabs = seed.closing_tabs.is_some();
        let mut close_failed = false;
        if let Some(success) = &fetch {
            static NEXT_PICTURE: AtomicU64 = AtomicU64::new(1);
            self.last_picture = Some(TaskPicture {
                number: NEXT_PICTURE.fetch_add(1, Ordering::Relaxed),
                jpeg: Arc::clone(&success.picture.jpeg),
            });
            let id = self.target.app_id();
            if !self.done_check.first_windows.contains_key(id) {
                if let Some(strip) = prepared
                    .strip
                    .or_else(|| TabStrip::capture(&success.picture))
                {
                    let _ = measurement.set(TabMeasurement {
                        layout: strip.layout,
                        marks: strip.title_marks.clone(),
                        can_close_extra: OnceLock::new(),
                    });
                    self.tab_strips.insert(id.to_owned(), strip);
                }
            }
            self.save |= self.done_check.observe(id, &success.picture);
            if let Some(mut run) = seed.closing_tabs.take() {
                self.check_time_limit(now, effects);
                if self.state != TaskState::Running {
                    return;
                }
                let picture = &success.picture;
                let strip = self
                    .tab_strips
                    .get(self.target.app_id())
                    .filter(|s| s.matches(picture));
                let measure = || measurement.get_or_init(|| TabMeasurement::read(picture));
                let start = strip.and_then(|s| s.layout.count);
                let count = start.and_then(|_| measure().layout.count);
                let confirmed = match run.step {
                    TabCloseStep::Find => true,
                    TabCloseStep::Click { expected } => count == Some(expected),
                    TabCloseStep::RestoreBlank => count == Some(1),
                    // A shrinking tab can lose its x before the + slides back into place.
                    TabCloseStep::Replace(before) => {
                        strip.is_none() || before.extra_tabs(measure().layout) != Some(true)
                    }
                };
                let started_empty = strip.is_some_and(TabStrip::started_empty);
                let replace = started_empty
                    && count == Some(1)
                    && strip.is_some_and(|s| s.filled_blank_tab(picture));
                let standalone = matches!(run.step, TabCloseStep::Replace(_));
                let finished =
                    confirmed && (standalone || count.is_some() && count == start && !replace);
                let mut command = None;
                let mut done = None;
                // When we started empty, only the picture after the last click
                // tells us whether done can run now or must follow a replacement.
                if finished && run.clicks > 0 {
                    done = run.done.take();
                } else if confirmed
                    && matches!(run.step, TabCloseStep::Find | TabCloseStep::Click { .. })
                    && now < run.deadline
                {
                    if replace
                        && self.pending_close(now).is_none()
                        && !self.stale_tab_picture(picture)
                    {
                        command = Some(Command::ReplaceTab);
                        run.step = TabCloseStep::RestoreBlank;
                        done = run.done.take();
                    } else if let Some((x, n)) =
                        strip.and_then(|s| s.close_target(measure())).zip(count)
                    {
                        command = Some(self.tab_click(picture, x, run.clicks == 0));
                        run.clicks += 1;
                        run.step = TabCloseStep::Click { expected: n - 1 };
                        if !started_empty && Some(n - 1) == start {
                            done = run.done.take();
                        }
                    }
                }
                if command.is_some() || done.is_some() {
                    seed.closing_tabs = Some(run);
                    self.prepare_round(seed, Some(picture.clone()), measurement, now);
                    if let Some(round) = self.round.as_mut() {
                        if command.is_some() {
                            round.after_close = Some(CloseTail::Waiting);
                        }
                        if let Some(text) = done {
                            round.items.push_back(QueuedItem::Done { text });
                        }
                    }
                    if let Some(command) = command {
                        self.send_input(1, command, now, effects);
                    }
                    return;
                }
                if !finished && (start.is_some() || standalone) && now < run.deadline {
                    seed.closing_tabs = Some(run);
                    self.change_seed = Some(seed);
                    self.settle_since = Some(now);
                    self.phase = Phase::ChangeSettling;
                    self.touch();
                    return;
                }
                if matches!(run.step, TabCloseStep::Find) {
                    let reason = if finished {
                        NO_EXTRA_TABS
                    } else {
                        UNCLEAR_TABS
                    };
                    let outcome = CommandOutcome::ProtectedClose(reason);
                    seed.notices.push(outcome.text());
                    self.note_command_step(&Command::CloseTabs, &outcome, now, effects);
                    if self.state != TaskState::Running {
                        return;
                    }
                    close_failed = !finished || !self.done_check.has_kept_answer();
                } else if !finished && !standalone {
                    let closed = run.clicks
                        - usize::from(!confirmed && matches!(run.step, TabCloseStep::Click { .. }));
                    let unit = if closed == 1 { "tab" } else { "tabs" };
                    seed.notices.push(format!(
                        "Closed {closed} {unit} so far — close the rest one at a time."
                    ));
                    // A delivered click can time out before the trailing done.
                    if run.done.is_some_and(|text| {
                        self.done_check.keep_answer(
                            text.as_deref(),
                            run.picture.as_ref(),
                            &mut self.answer_picture,
                            &mut self.pages,
                            None,
                        )
                    }) {
                        self.done_check.closed_window = true;
                        if !self.done_check.cleaning_up()
                            && self.done_check.can_check_cleanup()
                            && !self.has_apps_to_close()
                        {
                            self.done_check.given(self.next_command);
                        }
                        self.save = true;
                    }
                    close_failed = true;
                }
            }
            // A retry needs fresh instructions for its picture, but counts as the same check.
            if let Some(check) = seed.done_check.as_mut().filter(|check| !check.given) {
                // A close or a late window change can leave the old strip out of date.
                if check.recheck_tabs && !close_failed {
                    self.check_tab_count(Some((&success.picture, &measurement)));
                    if !self
                        .done_check
                        .needs_cleanup(&check.remaining, self.next_command)
                    {
                        self.finish_done(now, effects);
                        return;
                    }
                }
                self.done_check.given(self.next_command);
                check.given = true;
                self.save = true;
            }
            if let Some(target) = self.target_notice.take() {
                seed.notices.push(target);
                if self.switches > 1 {
                    let reminder = if self.context.history.notes().is_empty() {
                        SWITCHING_NOTICE
                    } else {
                        SWITCHING_NOTES_NOTICE
                    };
                    seed.notices.push(reminder.into());
                }
            }
        }
        let picture = fetch.as_ref().map(|success| &success.picture);
        let mut tabs = picture
            .and_then(|picture| self.observe_tabs(&seed, picture, &measurement, !close_failed));
        if self.done_check.progress.exhausted(false) {
            self.finish_done(now, effects);
            return;
        }
        let tab_protection = match tabs {
            Some(TabCleanup::NoExtra) => Some(NO_EXTRA_TABS),
            Some(TabCleanup::FilledBlank) => {
                Some("Do not close the last tab — use replacetab instead.")
            }
            _ => None,
        };
        if matches!(tabs, Some(TabCleanup::NoExtra)) {
            self.save |= self.done_check.changed_windows.remove(self.target.app_id());
            let only_tabs = match &seed.done_check {
                Some(check) => {
                    !self.done_check.retried_cleanup
                        && !check.had_input
                        && check.remaining.is_empty()
                }
                None => {
                    let tidied = if self.done_check.has_kept_answer() {
                        seed.only_tidied
                    } else {
                        self.done_check.closed_window
                            || seed.click_y.is_some_and(|y| y < TAB_STRIP_HEIGHT)
                    };
                    tidied && !self.has_apps_to_close()
                }
            };
            if only_tabs && !close_failed && self.done_check.changed_windows.is_empty() {
                self.finish_done(now, effects);
                return;
            }
        }
        let mut notices = seed.notices.clone();
        let launched = self.window_deadline.take().is_some();
        let mut first_window_warning = false;
        if let (Some(wait), Target::App { name, .. }, Some(success)) =
            (&self.first_window, &self.target, &fetch)
        {
            if let Some(notice) = wait.notice(now, name, success) {
                notices.push(notice);
            } else if launched {
                notices.push("The application is running but has not opened a window yet.".into());
            }
            first_window_warning = wait.seconds(now) >= FIRST_WINDOW_LIMIT;
        }
        let unchanged = picture.is_some()
            && (self.latest_changed_since_fetch.is_none() || self.loading_since.is_some());
        if !unchanged {
            self.wait_run = None;
        } else if let Some(run) = &self.wait_run {
            let seconds = now.saturating_duration_since(run.since).as_secs();
            if run.slow_page {
                notices.push(format!("The page has been loading for {seconds} seconds and shows nothing new, so this site cannot be reached well from here. Do not enter the same address again and do not reload: that starts from the beginning. If another site can answer the request, open its address now and name that site in your answer. If only this site can, reply wait 10000."));
            } else if !first_window_warning && run.rounds >= 4 && seconds >= 10 {
                notices.push(format!("The picture has not changed for {seconds} s. Waiting longer will not help unless something on the screen says it is still working. Take the next step, or write done and say what is missing."));
            }
        }
        let mut page_scroll_rounds = None;
        if let Some(picture) = picture {
            // The picture can be older than the latest window update.
            if self.done_check.cleaning_up() || !self.same_page(&picture.scene) {
                self.repetition.scrolling = ScrollRun::default();
                self.repetition.zooming = ZoomRun::default();
            } else {
                page_scroll_rounds = self.visit_scroll_page(&picture.scene);
            }
            self.check_picture_reaction();
            self.check_delayed_reaction();
            if self.same_window(&picture.scene) {
                let returned = self
                    .click_wait
                    .turned_at
                    .map(|at| self.running_elapsed(at))
                    .unwrap_or_default();
                self.click_wait
                    .confirm_returned(picture, self.running_elapsed(now), returned);
            }
            let reminder = if self.done_check.cleaning_up() {
                None
            } else {
                self.click_wait
                    .visits
                    .reminder(self.target.app_id(), picture)
            };
            // A title change after look can leave the previous page's clicks unanswered.
            // Don't use them to identify the new page as another picture.
            let visiting_picture = matches!(
                reminder,
                Some(VisitReminder::Picture(_) | VisitReminder::Pause)
            );
            if self.click_wait.pending.is_none() && visiting_picture {
                self.end_click_run();
            }
            // Only suppress the picture's usual advice for a page total
            // if its notice will actually be shown.
            let scrolling = self.repetition.scrolling.warning_due()
                || (page_scroll_rounds.is_some() && !self.repetition.zooming.warning_due());
            if let Some(notice) = self.picture_notice(now, picture, visiting_picture, scrolling) {
                notices.push(notice);
            } else {
                match reminder {
                    Some(VisitReminder::Pause) => {
                        self.pause_picture(now, effects);
                        return;
                    }
                    Some(VisitReminder::Picture(notice)) => {
                        notices.retain(|notice| !navigation_reminder(notice));
                        notices.push(notice);
                    }
                    None => {}
                    _ if self.click_wait.picture_watch.warning_due
                        || notices.iter().any(|notice| navigation_reminder(notice)) => {}
                    Some(VisitReminder::First) => notices.push(FIRST_VISIT_NOTICE.into()),
                    Some(VisitReminder::Revisit) => notices.push(REVISIT_NOTICE.into()),
                }
            }
        }
        if std::mem::take(&mut self.click_wait.picture_watch.warning_due) {
            notices.push(PICTURE_FINISH_NOTICE.into());
        }
        // Keep local tab protections, but don't ask for tab work or send the
        // old strip when closing this application will remove all of its tabs.
        if let Some(check) = &seed.done_check {
            if let Some(app) = self.close_first(&check.remaining) {
                tabs = None;
                let mut notice = app_cleanup_notice(
                    &self.request_text,
                    &self.context.history,
                    std::slice::from_ref(app),
                    check.had_input,
                );
                notice.push_str(" Close this application first. Leave unsaved work open.");
                notices.push(notice);
            } else {
                notices.push(cleanup_notice(
                    &self.request_text,
                    &self.context.history,
                    &check.remaining,
                    check.had_input,
                    tabs.as_ref(),
                ));
            }
        }
        if seed.done_check.is_none() || matches!(tabs, Some(TabCleanup::NoExtra)) {
            notices.extend(self.done_check.answer_notice(tabs.as_ref()));
        }
        if seed.done_check.is_none() {
            if matches!(tabs, Some(TabCleanup::FilledBlank)) {
                // The + alone cannot confirm a close. Keep protecting the last
                // tab, but don't suggest replacing it after an unconfirmed click.
                if !close_failed {
                    notices.push(FILLED_BLANK.into());
                }
            } else if let Some(reason) = tab_protection {
                notices.push(reason.into());
            } else if !closing_tabs {
                if let Some(notice) = picture
                    .and_then(|picture| self.finish_tabs_notice(&seed, picture, &measurement, now))
                {
                    notices.push(notice.into());
                }
            }
        }
        notices.extend(self.initial_apps.take());
        if self.missing {
            notices.extend(self.detail.clone());
        }
        let mut block_scroll = false;
        if let Some(picture) = picture.filter(|_| !self.done_check.cleaning_up()) {
            let returned = self.click_wait.returns.observe(picture);
            let scrolling = self.repetition.scrolling.warning_due();
            let zooming = self.repetition.zooming.warning_due();
            if page_scroll_rounds.is_some() || scrolling || zooming || returned.is_some() {
                notices.retain(|notice| {
                    let notice = notice.strip_prefix(LOGIN_CHECK_PREFIX).unwrap_or(notice);
                    !navigation_reminder(notice)
                        && !matches!(
                            notice,
                            REPEATED_NOTICE | FIRST_VISIT_NOTICE | REVISIT_NOTICE
                        )
                        && !notice.starts_with("Your last ")
                });
            }
            if zooming {
                let n = self.repetition.zooming.rounds;
                notices.push(format!("You have zoomed into this same screen for {n} rounds. The full picture and the zoomed ones show all the detail there is; zooming again will not show more. Read the values now: write note with what you can read, then go on, or done \"answer\" if that is all the user asked for."));
            } else if let Some(n) = page_scroll_rounds {
                block_scroll = true;
                notices.push(format!(r#"You have scrolled this page up and down for {n} rounds, and one value still cannot be read here. More scrolling, zooming or clicking on this page will not show it. Your reply must start with note "what is missing" (for example note "price of X: not readable on this page"), then go on with the next part of the task without it, on another page. If nothing else is left, write done and say what is missing. A scroll in this reply will not run."#));
            } else if scrolling {
                let n = self.repetition.scrolling.rounds;
                if n >= FIRM_SCROLL_ROUNDS {
                    block_scroll = true;
                    if let Some(page) = self.scroll_pages.last_mut() {
                        page.firm_changes = self.repetition.scrolling.changes;
                    }
                    notices.push(format!(r#"You have scrolled this page up and down for {n} rounds. What you look for is not on this page. Your reply must start with note "what is missing" (for example note "price of X: not on this page"), then go on with the next part of the task without it, on another page. If nothing else is left, write done and say what is missing. A scroll in this reply will not run."#));
                } else {
                    notices.push(format!("You have scrolled this page up and down for {n} rounds without noting anything. If what you look for were here, you would have passed it. Do not scroll this page again: use what you have seen, open another page, or finish and say what is missing."));
                }
            } else if let Some(n) = returned {
                notices.push(screen_return_notice(n, self.context.history.notes()));
            }
        }
        let has_full_list = notices
            .iter()
            .any(|notice| notice.starts_with("Local apps ("));
        let other_apps = if has_full_list { None } else { running_apps };
        let prompt = super::context::RoundPrompt {
            picture,
            list_cleanup: self.cleaning_up_at_list(),
            tab_strip: match tabs {
                Some(TabCleanup::Compare(jpeg) | TabCleanup::ExtraBehind(jpeg)) => Some(jpeg),
                _ => None,
            },
            zoom: fetch.as_ref().and_then(|success| success.zoom.as_ref()),
            elapsed: self.running_elapsed(now),
            changed_since_fetch: self.latest_changed_since_fetch,
            notices: &notices,
            other_apps: other_apps.as_deref(),
            effort: self
                .effort_override
                .clone()
                .or_else(|| self.settings.effort.clone()),
        };
        let request = self.context.build_request(prompt);
        self.pages.current = picture.and_then(|p| web_page_title(&p.scene));
        if let Some(scene) = picture.map(|p| &p.scene) {
            // Don't put the user's own tab in history just for passing through it.
            if !self.done_check.protects_page(
                self.target.app_id(),
                scene.focused_window_title.as_deref(),
                scene.focused_window_key,
            ) {
                self.pages.visit();
            }
        }
        let sent_tab_strip = request.has_tab_strip;
        let turn = self.next_turn;
        self.next_turn += 1;
        effects.push(Effect::StartTurn {
            epoch: self.run_epoch,
            turn,
            request,
        });
        self.prepare_round(seed, fetch.map(|success| success.picture), measurement, now);
        if let Some(round) = self.round.as_mut() {
            round.page = prepared.page;
            round.first_window_warning = first_window_warning;
            round.sent_tab_strip = sent_tab_strip;
            round.block_scroll = block_scroll;
            round.tab_protection = tab_protection;
        }
    }

    fn prepare_round(
        &mut self,
        seed: RoundSeed,
        picture: Option<Picture>,
        measurement: OnceCell<TabMeasurement>,
        now: Instant,
    ) {
        let quiet_at_picture = self
            .last_change_at
            .is_none_or(|last| now.saturating_duration_since(last) >= Duration::from_millis(300));
        let unchanged = picture.is_some()
            && (self.latest_changed_since_fetch.is_none() || self.loading_since.is_some());
        self.latest_changed_since_fetch = None;
        let automatic = seed.closing_tabs.is_some();
        self.round = Some(Round {
            logical: seed.logical,
            turn: self.next_turn - 1,
            epoch: self.run_epoch,
            picture,
            page: None,
            tab_measurement: measurement,
            sent_tab_strip: false,
            block_scroll: false,
            tab_protection: None,
            parser: LineParser::default(),
            quiet_at_picture,
            change_restart_used: seed.change_restart_used,
            seed,
            text_started: automatic,
            text_done: automatic,
            turn_cancelled: false,
            engine_terminal: automatic,
            engine_failure: None,
            assistant_lines: Vec::new(),
            invalid: Vec::new(),
            valid_commands: 0,
            valid_zooms: 0,
            other_valid_commands: 0,
            only_wait: true,
            first_window_warning: false,
            unchanged,
            // The close may complete or time out while a requested wait is in progress.
            pending_tab: self
                .pending_closes
                .get(self.target.app_id())
                .is_some_and(|close| {
                    matches!(close.watch, CloseWatch::Tab { .. })
                        && close.waiting(self.running_elapsed(now))
                }),
            non_note_commands: 0,
            input_lines_seen: 0,
            focus_address: None,
            skip_next_enter: false,
            input_started: 0,
            large_changes_after_input: 0,
            items: VecDeque::new(),
            records: Vec::new(),
            pending_click: None,
            active: None,
            app: None,
            launched: None,
            close_after_switch: None,
            watch: None,
            wait: None,
            wait_motion: WaitMotion::default(),
            after_close: None,
            ignore_rest: false,
            zoom_tail: false,
            zoom_large_change: false,
            batch_notice: None,
            zoom_next: None,
            checking_apps: false,
            done_check_pending: None,
            say_pending: false,
            say_texts: Vec::new(),
            next_sequence: 1,
        });
        self.phase = Phase::Round;
        self.touch();
    }

    fn port_event(&mut self, event: AgentPortEvent, now: Instant, effects: &mut Vec<Effect>) {
        match event {
            AgentPortEvent::Changed(update) => self.changed(update, now, effects),
            AgentPortEvent::Result { command, result } => {
                self.action_result(command, result, now, effects)
            }
            AgentPortEvent::Preempted { lease, .. } => {
                let leaving_for_list = self.cleaning_up_at_list()
                    && self.released_leases.last() == Some(&lease)
                    && self
                        .round
                        .as_ref()
                        .is_some_and(|r| r.close_after_switch.is_some());
                if self.lease == Some(lease) || leaving_for_list {
                    self.pause(
                        PauseReason::Takeover,
                        "the person took control".into(),
                        now,
                        effects,
                    );
                }
            }
            AgentPortEvent::StopRequested => self.stop(now, effects),
            AgentPortEvent::LeaseEnded { lease, reason } => {
                self.lease_ended(lease, reason, now, effects)
            }
            AgentPortEvent::Cursor { .. } => {}
            AgentPortEvent::Closed => self.app_closed(now, effects),
        }
    }

    fn app_closed(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        self.first_window = None;
        self.pages.current = None;
        self.forget_app(&self.target.app_id().to_owned());
        if self.state != TaskState::Running {
            return;
        }
        self.error = Some(TaskError::AppClosed);
        let message = match self.target {
            Target::Desktop | Target::None => "the application was closed".into(),
            Target::App { .. } => format!("{} was closed", self.target.label()),
        };
        self.pause(PauseReason::Error, message, now, effects);
    }

    fn lease_ended(
        &mut self,
        lease: u64,
        reason: LeaseEndReason,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        if self.released_leases.contains(&lease) {
            return;
        }
        if self.lease != Some(lease) {
            return;
        }
        self.lease = None;
        match reason {
            LeaseEndReason::Closed => self.app_closed(now, effects),
            // Nobody here asked for this release, so it is a loss like the others.
            LeaseEndReason::Released | LeaseEndReason::Expired | LeaseEndReason::Resized => {
                if self.state != TaskState::Running {
                    return;
                }
                self.lease_losses += 1;
                self.cancel_current_turn(effects);
                self.abandon_work(now, effects);
                if self.lease_losses >= 3 {
                    self.pause(
                        PauseReason::Error,
                        "the input lease ended repeatedly".into(),
                        now,
                        effects,
                    );
                    return;
                }
                let detail = match reason {
                    LeaseEndReason::Resized => {
                        "The desktop size changed; continuing with a new picture."
                    }
                    _ => "The input lease ended; continuing with a new picture.",
                };
                let seed = self.fresh_seed(vec![detail.into()]);
                self.begin_seed(seed, now, effects);
            }
        }
    }

    fn release_lease(&mut self, effects: &mut Vec<Effect>) {
        if let Some(lease) = self.lease.take() {
            self.released_leases.push(lease);
            if self.released_leases.len() > 8 {
                self.released_leases.remove(0);
            }
            effects.push(Effect::Release { lease });
        }
    }

    fn act_send_result(
        &mut self,
        epoch: u64,
        turn: u64,
        command: u64,
        result: Result<(), String>,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        if result.is_ok() || epoch != self.run_epoch {
            return;
        }
        let matches = self
            .round
            .as_ref()
            .is_some_and(|round| round.turn == turn && round.epoch == epoch);
        if matches {
            self.action_result(command, ActionResult::Unknown, now, effects);
        }
    }

    fn action_result(
        &mut self,
        command_id: u64,
        result: ActionResult,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        // Pause can retire the round just before the seat reports success.
        // Only the close guard needs that acknowledgement.
        let elapsed = self.running_elapsed(now);
        let id = self.target.app_id();
        if let Some(close) = self
            .pending_closes
            .get_mut(id)
            .filter(|close| close.command == command_id && close.returned.is_none())
        {
            if result == ActionResult::Ok {
                close.returned = Some(elapsed);
            } else {
                self.pending_closes.remove(id);
            }
        }
        if self.phase != Phase::Round {
            return;
        }
        let Some(round) = self.round.as_mut() else {
            return;
        };
        let Some(active) = round.active.take_if(|active| active.id == command_id) else {
            return;
        };
        let outcome = CommandOutcome::from_action(&result);
        let command = active.command.clone();
        let sequence = active.sequence;
        let focused_address =
            round.focus_address.take() == Some(sequence) && outcome == CommandOutcome::Ok;
        let closing = command.closes_window() || round.automatic_tab_close();
        let needs_watch = matches!(
            command,
            Command::Click { .. } | Command::Drag { .. } | Command::Key { .. }
        ) && outcome == CommandOutcome::Ok
            && !closing;
        if outcome == CommandOutcome::Ok {
            if let Some(focus) = self
                .round
                .as_ref()
                .and_then(|round| self.address_bar_after(&command, round.picture.as_ref()?))
            {
                self.address_bar_possible = focus && !active.focus_changed;
            }
        }
        let mut post: Option<(PauseReason, String)> = None;
        if let Some(round) = self.round.as_mut() {
            if let Some(point) = active.single_click.filter(|_| {
                outcome == CommandOutcome::Stale && !round.say_pending && !active.focus_changed
            }) {
                self.stale_clicks = [self.stale_clicks[1], Some(point)];
            } else if matches!(command, Command::Click { .. })
                && (outcome != CommandOutcome::Ok || active.near_stale_click)
            {
                self.stale_clicks = [None; 2];
            }
            round.records.push(CommandRecord {
                sequence,
                command: command.clone(),
                outcome: outcome.clone(),
                started_at: active.started_at,
                result_at: now,
            });
            if self.timing.first_command_result.is_none() {
                self.timing.first_command_result = Some(now);
            }
            match &outcome {
                CommandOutcome::Ok => {
                    if round.input_started == 1
                        && !round.say_pending
                        && !round.automatic_tab_close()
                    {
                        self.input_pages.insert(id.to_owned(), round.page.take());
                    }
                    // A new address gets its own time to load.
                    if matches!(&command, Command::Key { keysyms } if keysyms.as_slice() == [KEY_Return])
                    {
                        self.loading_since = None;
                    }
                    self.done_check.input_since_check |= !closing;
                    self.click_wait.watch_input(&command, active.started_at);
                    if matches!(command, Command::Scroll { .. }) {
                        self.pending_scroll = Some(active.started_at);
                    }
                    if matches!(command, Command::ReplaceTab) {
                        self.click_wait
                            .forget_app(self.target.app_id(), &self.target);
                    } else if !closing && plain_left_click(&command) {
                        round.pending_click = Some((active.started_at, elapsed));
                        if let (Some(point), Some(picture)) =
                            (self.click_wait.clicked, round.picture.as_ref())
                        {
                            self.click_wait.retried(point, picture, elapsed, &command);
                        }
                    }
                    if needs_watch {
                        let watch = WatchState {
                            until: now + WATCH_AFTER_INPUT,
                            baseline_focus: active.baseline_focus,
                            baseline_windows: active.baseline_windows,
                            focus_changed: active.focus_changed,
                            windows_changed: active.windows_changed,
                            largest_share: active.largest_share,
                        };
                        if watch.triggered() {
                            end_batch(round, now,
                                effects,
                                "The screen changed significantly; later commands in the batch were skipped.",
                            );
                        } else {
                            round.watch = Some(watch);
                        }
                    }
                }
                CommandOutcome::Rejected(reason) => {
                    round.batch_notice = Some(rejection_sentence(reason));
                    end_batch(
                        round,
                        now,
                        effects,
                        "The command was rejected; later commands in the batch were skipped.",
                    );
                }
                CommandOutcome::Stale => {
                    round.batch_notice = Some(
                        "The target changed before the command ran; use the new picture.".into(),
                    );
                    end_batch(
                        round,
                        now,
                        effects,
                        "The command was stale; later commands in the batch were skipped.",
                    );
                }
                CommandOutcome::Unknown => {
                    post = Some((
                        PauseReason::Error,
                        "the command result is unknown; it was not repeated".into(),
                    ));
                }
                CommandOutcome::Preempted { .. } => {
                    post = Some((PauseReason::Takeover, "the person took control".into()));
                }
                CommandOutcome::Skipped
                | CommandOutcome::ProtectedClose(_)
                | CommandOutcome::KeptOpen
                | CommandOutcome::KeptTab
                | CommandOutcome::WaitingForTabClose
                | CommandOutcome::Painted(_)
                | CommandOutcome::ScrollBlocked
                | CommandOutcome::WaitedForClicks(_)
                | CommandOutcome::Interrupted
                | CommandOutcome::Listed(_) => {}
            }
        }
        if let (CommandOutcome::Ok, Some(round)) = (&outcome, &self.round) {
            // A manual click on a tab's x still counts as input for cleanup checks.
            let title = round.picture.as_ref().and_then(|p| page_title(&p.scene));
            let tab_click = self
                .last_click_y(round)
                .is_some_and(|y| y < TAB_STRIP_HEIGHT)
                && title.and_then(browser_suffix).is_some();
            self.answer_picture.last_work = if closing || tab_click {
                None
            } else {
                self.pages.frozen = false;
                if matches!(command, Command::Drag { .. } | Command::Scroll { .. })
                    || (matches!(command, Command::Click { .. } | Command::Type { .. })
                        && !self.address_bar_possible)
                {
                    self.pages.visit();
                }
                self.last_picture.as_ref().map(|p| p.number)
            };
        }
        if focused_address {
            self.touch();
        } else {
            self.record_command_step(&command, &outcome, active.site, now);
            // After a close apply the limit in close_round_ready, giving the
            // rest of the reply a chance to supply its answer.
            if !closing || outcome != CommandOutcome::Ok {
                self.check_step_limit(now, effects);
            }
        }
        if let Some((reason, detail)) = post {
            if self.state == TaskState::Running {
                self.pause(reason, detail, now, effects);
            }
        }
    }

    fn engine_event(
        &mut self,
        epoch: u64,
        turn: u64,
        event: EngineEvent,
        timing: TurnTiming,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        let current = self
            .round
            .as_ref()
            .is_some_and(|round| round.epoch == epoch && round.turn == turn);
        // The reply may end while the round already waits for the picture to
        // settle. Its commands are complete by then, only the usage counts.
        let settled_end =
            self.phase == Phase::Settling && matches!(event, EngineEvent::Ended { .. });
        if !current || (self.phase != Phase::Round && !settled_end) {
            return;
        }
        if self
            .round
            .as_ref()
            .is_some_and(|round| round.engine_terminal)
        {
            return;
        }
        if round_is_cancelled(self.round.as_ref())
            && !matches!(
                event,
                EngineEvent::TextDone { .. } | EngineEvent::Ended { .. } | EngineEvent::Failed(_)
            )
        {
            return;
        }
        if timing.request_sent.is_some() && self.timing.request_sent.is_none() {
            self.timing.request_sent = timing.request_sent;
        }
        if timing.response_headers.is_some() && self.timing.response_headers.is_none() {
            self.timing.response_headers = timing.response_headers;
        }
        if timing.first_text.is_some() && self.timing.first_text.is_none() {
            self.timing.first_text = timing.first_text;
        }

        match event {
            EngineEvent::Retrying { .. } => {}
            EngineEvent::Text(text) => {
                let Some(mut round) = self.round.take() else {
                    return;
                };
                if !round.text_started && text.chars().any(|c| !c.is_whitespace()) {
                    round.text_started = true;
                    self.timing.first_text.get_or_insert(now);
                    if let Some(picture) = &round.picture {
                        self.click_wait
                            .visits
                            .replied(self.target.app_id(), picture);
                    }
                }
                let lines = round.parser.push(&text);
                for line in lines {
                    self.process_model_line(&mut round, line, now, effects);
                }
                let preview_idle = !round.ignore_rest
                    && round.after_close.is_none()
                    && round.active.is_none()
                    && round.items.is_empty();
                if preview_idle {
                    if let Some((x, y)) = round
                        .parser
                        .preview()
                        .and_then(|point| self.normalized_point(point, round.picture.as_ref()?))
                    {
                        effects.push(Effect::PublishCursor {
                            x,
                            y,
                            kind: CursorKind::Moving,
                        });
                    }
                }
                self.round = Some(round);
            }
            EngineEvent::TextDone { truncated } => {
                let Some(mut round) = self.round.take() else {
                    return;
                };
                if !round.turn_cancelled {
                    for line in round.parser.finish(truncated) {
                        self.process_model_line(&mut round, line, now, effects);
                    }
                    // App commands already end their reply. Never dispatch an
                    // extra command or change the history sent to the model.
                    if !round.text_done {
                        round.queue_close_answer();
                    }
                }
                // Only the terminal event distinguishes a length limit from a failed stream.
                round.text_done = !truncated || round.valid_commands > 0;
                self.round = Some(round);
            }
            EngineEvent::Ended { usage } => {
                if let Some(round) = self.round.as_mut() {
                    round.engine_terminal = true;
                }
                add_usage(&mut self.usage, &usage);
                self.save = true;
                self.touch();
            }
            EngineEvent::Failed(error) => {
                let Some(round) = self.round.as_mut() else {
                    return;
                };
                round.engine_terminal = true;
                if !round.text_done {
                    round.engine_failure = Some(error);
                }
            }
        }
    }

    fn address_bar_after(&self, command: &Command, picture: &Picture) -> Option<bool> {
        match command {
            Command::ReplaceTab => Some(true),
            Command::Key { keysyms } => Some(matches!(
                keysyms.as_slice(),
                [CTRL_L, LOWER_L | LOWER_T] | [ALT_L, LOWER_D] | [KEY_F6]
            )),
            Command::Click { x, y, count: 1, .. } if plain_left_click(command) => Some(
                self.normalized_point((*x, *y), picture)
                    .is_some_and(|(_, y)| y < 0.125),
            ),
            Command::Click { .. } | Command::Drag { .. } => Some(false),
            _ => None,
        }
    }

    fn address_to_submit<'a>(&self, round: &Round, command: &'a Command) -> Option<&'a str> {
        if !matches!(command, Command::Type { text } if text.ends_with('\n')) {
            return None;
        }
        let picture = round.picture.as_ref()?;
        let address = address_line(&picture.scene, command)?;
        if page_title(&picture.scene).is_some_and(blank_tab) {
            return Some(address);
        }
        // An earlier input may still be queued or in flight. If it fails, the batch stops.
        round
            .items
            .iter()
            .rev()
            .filter_map(|item| match item {
                QueuedItem::Input(input) => Some(&input.command),
                _ => None,
            })
            .chain(round.active.iter().map(|active| &active.command))
            .find_map(|command| self.address_bar_after(command, picture))
            .unwrap_or(round.focus_address.is_some() || self.address_bar_possible)
            .then_some(address)
    }

    fn typed_site(&self, picture: &Picture, command: &Command) -> Option<String> {
        let scene = &picture.scene;
        let line = address_line(scene, command)?;
        // At dispatch only the results of earlier inputs count. The queue now
        // contains *later* commands, often the Enter that leaves the address bar.
        if !(self.address_bar_possible || page_title(scene).is_some_and(blank_tab))
            || scene.focused_window_key != self.latest_focus
            || scene.text_focus == TextFocus::Password
        {
            return None;
        }
        let url = web_address(line)?;
        let host = url.host_str()?;
        let site = host.strip_prefix("www.").unwrap_or(host);
        (!site.is_empty()).then(|| site.to_owned())
    }

    fn process_model_line(
        &mut self,
        round: &mut Round,
        line: Line,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        if round.ignore_rest {
            return;
        }
        if round.zoom_tail {
            let zoom_line = match &line {
                Line::Command(Command::Zoom { .. }) => true,
                Line::Invalid { line, .. } => line.split_whitespace().next() == Some("zoom"),
                _ => false,
            };
            if !zoom_line {
                round.text_done = true;
                round.ignore_rest = true;
                return;
            }
        }
        if let Some(QueuedItem::AfterWait(lines)) = round.items.back_mut() {
            lines.push(line);
            return;
        }
        if let Some(tail) = &mut round.after_close {
            // Dispatch the shortcut immediately, but only accept a final done
            // once the stream ends. Even look cannot hide intervening input.
            match (&*tail, line) {
                (CloseTail::Waiting, Line::Command(Command::Wait { .. } | Command::Look)) => {}
                (CloseTail::Waiting, Line::Command(Command::Done { text })) => {
                    *tail = CloseTail::Done(text);
                }
                (_, Line::Invalid { line, reason }) => {
                    // Keep reading diagnostics, but don't accept a done across a bad line.
                    round.invalid.push(ContextInvalidLine { line, reason });
                    *tail = CloseTail::Invalid;
                }
                (CloseTail::Invalid, _) => {}
                _ => {
                    round.text_done = true;
                    round.ignore_rest = true;
                }
            }
            return;
        }
        let line = match line {
            Line::Invalid { line, reason } => {
                round.invalid.push(ContextInvalidLine { line, reason });
                return;
            }
            Line::Command(command) => command,
        };
        if input_command(&line)
            && !round.blocks_scroll(&line)
            && std::mem::take(&mut round.skip_next_enter)
            && matches!(&line, Command::Key { keysyms } if keysyms.as_slice() == [KEY_Return])
        {
            return;
        }
        let app_command = matches!(
            line,
            Command::Apps | Command::Switch { .. } | Command::Start { .. } | Command::Close { .. }
        );
        if app_command && !self.apps_enabled {
            round.invalid.push(ContextInvalidLine {
                line: line.source(),
                reason: "unknown command".into(),
            });
            return;
        }
        if round.picture.is_none()
            && !app_command
            && !matches!(
                line,
                Command::Note { .. } | Command::Ask { .. } | Command::Skill { .. }
            )
        {
            round.invalid.push(ContextInvalidLine {
                line: line.describe(),
                reason: "a picture is required".into(),
            });
            return;
        }
        if !matches!(
            line,
            Command::Switch { .. } | Command::Start { .. } | Command::Note { .. }
        ) {
            self.switches = 0;
        }
        if !matches!(line, Command::Wait { .. } | Command::Look) {
            round.only_wait = false;
            self.wait_run = None;
        }
        if self.timing.first_command_complete.is_none() {
            self.timing.first_command_complete = Some(now);
        }
        if let Some(picture) = round.picture.as_ref().filter(|p| {
            round.input_lines_seen == 0
                && p.scene.text_focus == TextFocus::None
                && address_line(&p.scene, &line).is_some()
        }) {
            // A field can gain focus during a leading wait. Defer the decision
            // to split off Enter, including any following duplicate Enter.
            if round.wait.is_some() || !round.items.is_empty() {
                round
                    .items
                    .push_back(QueuedItem::AfterWait(vec![Line::Command(line)]));
                return;
            }
            let browser = self.latest_title.as_deref().and_then(browser_suffix);
            let focus = self.latest_text_focus;
            if self.latest_focus == picture.scene.focused_window_key
                && browser.is_some()
                && !matches!(focus, TextFocus::Text | TextFocus::Password)
            {
                round.focus_address = Some(round.next_sequence);
            }
        }
        let sequence = round.count_command(&line);
        match line {
            Command::Note { text } => {
                self.pages.visit();
                self.remember_note(&text, round.picture.as_ref());
                self.context.add_note(&text);
                round.assistant_lines.push(Command::Note { text }.source());
            }
            Command::Wait { ms } => round.items.push_back(QueuedItem::Wait { sequence, ms }),
            Command::Draw(_) => round.items.push_back(QueuedItem::Draw(QueuedInput {
                sequence,
                command: line,
            })),
            Command::Look => {
                round.text_done = true;
                round.items.push_back(QueuedItem::Look);
                round.ignore_rest = true;
            }
            Command::Apps
            | Command::Skill { .. }
            | Command::Switch { .. }
            | Command::Start { .. }
            | Command::Close { .. } => {
                round.text_done = true;
                // A successful app close can supply a first answer for display.
                // Closing the last app with an existing answer still ends there.
                if matches!(line, Command::Close { .. }) && self.done_check.answer.is_none() {
                    round.after_close = Some(CloseTail::Waiting);
                } else {
                    round.ignore_rest = true;
                }
                round.items.push_back(QueuedItem::App(QueuedInput {
                    sequence,
                    command: line,
                }));
            }
            Command::Zoom { x1, y1, x2, y2 } => {
                let Some(picture) = &round.picture else {
                    return;
                };
                match zoom_rect((x1, y1, x2, y2), self.settings.coordinate_space, picture) {
                    Ok(rect) => {
                        round.zoom_tail = true;
                        round.valid_zooms += 1;
                        round.items.push_back(QueuedItem::Zoom {
                            rect,
                            source: Command::Zoom { x1, y1, x2, y2 }.source(),
                        });
                    }
                    Err(reason) => round.invalid.push(ContextInvalidLine {
                        line: Command::Zoom { x1, y1, x2, y2 }.source(),
                        reason,
                    }),
                }
            }
            Command::Ask { text } => {
                round.text_done = true;
                round.items.push_back(QueuedItem::Ask { text });
                round.ignore_rest = true;
            }
            Command::Done { text } => {
                round.text_done = true;
                round.items.push_back(QueuedItem::Done { text });
                round.ignore_rest = true;
            }
            command if input_command(&command) => {
                if round.input_lines_seen > self.settings.mode.command_limit() {
                    round.records.push(CommandRecord {
                        sequence,
                        command,
                        outcome: CommandOutcome::Skipped,
                        started_at: now,
                        result_at: now,
                    });
                    round.batch_notice = Some(format!(
                        "The batch reached the {} command limit; continue from the new picture.",
                        self.settings.mode.command_limit()
                    ));
                    round.ignore_rest = true;
                    cancel_turn_effect(round, effects);
                } else if let Some(address) = self.address_to_submit(round, &command) {
                    // Admit the pair together even in careful mode, which has one slot.
                    round.items.push_back(QueuedItem::Address(QueuedInput {
                        sequence,
                        command: Command::Type {
                            text: address.into(),
                        },
                    }));
                    let command = Command::Key {
                        keysyms: vec![KEY_Return],
                    };
                    let sequence = round.count_command(&command);
                    round
                        .items
                        .push_back(QueuedItem::Input(QueuedInput { sequence, command }));
                    round.skip_next_enter = true;
                } else {
                    if command.closes_window() || command == Command::CloseTabs {
                        round.after_close = Some(CloseTail::Waiting);
                    }
                    round
                        .items
                        .push_back(QueuedItem::Input(QueuedInput { sequence, command }));
                }
            }
            _ => {}
        }
    }

    fn drain_usage(&mut self, turn: &u64, usage: &Usage) -> bool {
        let Some(index) = self
            .usage_drains
            .iter()
            .position(|drain| drain.turn == *turn)
        else {
            return false;
        };
        self.usage_drains.remove(index);
        add_usage(&mut self.usage, usage);
        true
    }

    fn finish_usage_drain(&mut self, turn: &u64) -> bool {
        let before = self.usage_drains.len();
        self.usage_drains.retain(|drain| drain.turn != *turn);
        before != self.usage_drains.len()
    }

    // Replacing the application already resets Repetition.
    fn same_page(&self, scene: &SceneState) -> bool {
        self.latest_focus == scene.focused_window_key
            && self.latest_title.as_deref().map(without_unread_count) == page_title(scene)
    }

    fn visit_scroll_page(&mut self, scene: &SceneState) -> Option<usize> {
        let page = Page::new(self.target.app_id(), scene);
        if let Some(last) = self
            .scroll_pages
            .last_mut()
            .filter(|last| last.page == page)
        {
            return last.total.on_picture(self.last_page_change_at);
        }
        let entry = if let Some(index) = self.scroll_pages.iter().position(|p| p.page == page) {
            let mut entry = self.scroll_pages.remove(index);
            // On a return, allow one actual scroll before blocking again.
            entry.total.allow_return_scroll = true;
            entry.total.find_open = false;
            entry.total.check_change_since = None;
            entry
        } else {
            if self.scroll_pages.len() == MAX_SCROLL_PAGES {
                self.scroll_pages.remove(0);
            }
            ScrollPage {
                page,
                firm_changes: 0,
                total: ScrollTotal::default(),
            }
        };
        if entry.firm_changes > 0 {
            self.repetition.scrolling = ScrollRun {
                rounds: SCROLL_WARNING_ROUNDS,
                changes: entry.firm_changes,
                ..ScrollRun::default()
            };
        }
        self.scroll_pages.push(entry);
        None
    }

    fn same_window(&self, scene: &SceneState) -> bool {
        self.latest_focus == scene.focused_window_key
            && (self.latest_title == scene.focused_window_title
                || same_image(
                    self.latest_title.as_deref(),
                    scene.focused_window_title.as_deref(),
                ))
    }

    fn observe_scene(&mut self, frame: u64, scene: &SceneState, now: Instant) {
        // Even an older picture or a short-lived window between pictures counts.
        if scene.window_count > 0
            && self.latest_windows == 0
            && matches!(self.target, Target::App { .. })
        {
            self.first_window = None;
            self.windows_seen.insert(self.target.app_id().to_owned());
        }
        if frame < self.latest_frame {
            return;
        }
        let focus_changed = self.latest_focus != scene.focused_window_key;
        if self.latest_frame != 0 && focus_changed {
            self.address_bar_possible = false;
        }
        if self.latest_frame != 0
            && (focus_changed || self.latest_title != scene.focused_window_title)
        {
            if !self.same_page(scene) {
                self.repetition.scrolling = ScrollRun::default();
                self.repetition.zooming = ZoomRun::default();
            }
            self.stale_clicks = [None; 2];
            // A stale result for the previous page must not count on this one.
            if let Some(active) = self.round.as_mut().and_then(|round| round.active.as_mut()) {
                active.single_click = None;
            }
        }
        let same_window = self.same_window(scene);
        if self.latest_frame != 0 && (!same_window || self.latest_windows != scene.window_count) {
            self.reset_wait_run();
        }
        let id = self.target.app_id();
        if self.pending_closes.get(id).is_some_and(|close| {
            close.window_changed(scene) || close.expired(self.running_elapsed(now))
        }) {
            self.pending_closes.remove(id);
        }
        if self.latest_frame == 0 {
            self.click_wait.restore(self.target.app_id(), scene);
        } else if !same_window {
            // A click that opened an image tab was made on the previous page.
            if scene
                .focused_window_title
                .as_deref()
                .and_then(image_file)
                .is_some()
            {
                self.end_click_run();
            }
            self.click_wait.turn_page(
                self.target.app_id(),
                self.latest_title.take(),
                self.latest_focus,
                scene,
                frame,
                now,
            );
        }
        self.latest_frame = frame;
        self.latest_title.clone_from(&scene.focused_window_title);
        self.latest_focus = scene.focused_window_key;
        self.latest_text_focus = scene.text_focus;
        self.latest_windows = scene.window_count;
        self.latest_blank = scene.blank;
        self.latest_cursor_shape.clone_from(&scene.cursor_shape);
    }

    fn changed(
        &mut self,
        update: crate::compositor::observer::ObserverUpdate,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        self.observe_scene(update.frame, &update.scene, now);
        self.last_click_reaction_at = self
            .last_click_reaction_at
            .max(update.last_click_reaction_at);
        let id = self.target.app_id();
        if self.pending_closes.get(id).is_some_and(|close| {
            matches!(close.watch, CloseWatch::AnyChangeSince(start)
                if self.last_click_reaction_at.is_some_and(|at| at >= start))
        }) {
            self.pending_closes.remove(id);
        }
        self.last_click_effect_at = self.last_click_effect_at.max(update.last_click_effect_at);
        self.latest_changed_since_fetch = update.changed_since_fetch;

        let mut new_change = None;
        if let Some(at) = update.last_change_at {
            let is_new = self.last_change_at.is_none_or(|last| at > last);
            if is_new {
                self.last_change_at = Some(at);
                if !update.last_change_small {
                    self.last_non_small_change_at = Some(at);
                    // Keep a majority repaint even if a caret blinks before the fetch.
                    if update.last_change_share > 0.5 && update.last_click_effect_at == Some(at) {
                        self.last_page_change_at = Some(at);
                    }
                }
                new_change = Some((at, update.last_change_small, update.last_change_share));
            }
        }

        if new_change.is_some_and(|(_, _, share)| share >= LARGE_CHANGE_SHARE) {
            self.repetition.zooming = ZoomRun::default();
            if let Some(round) = self.round.as_mut() {
                round.zoom_large_change = true;
            }
        }

        // The observer already excludes continuously moving cells from both
        // the change box and the time of the last visible change.
        if update.changed_since_fetch.is_some()
            || new_change.is_some_and(|(at, _, _)| {
                self.timing.picture_ready.is_some_and(|ready| at >= ready)
                    && update
                        .last_click_reaction_at
                        .is_some_and(|reaction| reaction >= at)
            })
        {
            self.reset_wait_run();
        }
        if let Some(round) = self.round.as_mut() {
            if let Some(active) = round.active.as_mut() {
                if update.scene.focused_window_key != active.baseline_focus {
                    active.focus_changed = true;
                }
                if update.scene.window_count != active.baseline_windows {
                    active.windows_changed = true;
                }
                if let Some((at, _, share)) = new_change {
                    if at >= active.started_at {
                        active.largest_share = active.largest_share.max(share);
                    }
                }
            }
            if let Some(watch) = round.watch.as_mut() {
                if update.scene.focused_window_key != watch.baseline_focus {
                    watch.focus_changed = true;
                }
                if update.scene.window_count != watch.baseline_windows {
                    watch.windows_changed = true;
                }
                if let Some((_, _, share)) = new_change {
                    watch.largest_share = watch.largest_share.max(share);
                }
            }
            if let Some(wait) = round.wait.as_mut() {
                if wait.for_click {
                    wait.quiet_since = self
                        .last_click_reaction_at
                        .filter(|at| *at >= wait.record.started_at);
                } else if let Some((at, small, _)) = new_change {
                    if at >= wait.record.started_at && (!small || wait.quiet_since.is_some()) {
                        wait.quiet_since = Some(at);
                    }
                }
            }
            if let Some((at, _, share)) = new_change {
                if round.input_started == 1
                    && share >= LARGE_CHANGE_SHARE
                    && update.last_click_effect_at == Some(at)
                {
                    round.large_changes_after_input += 1;
                }
                if self.timing.next_change.is_none()
                    && self
                        .timing
                        .first_command_result
                        .is_some_and(|result| at >= result)
                {
                    self.timing.next_change = Some(at);
                    self.touch();
                }
            }
        }

        if let Some(watch_triggered) = self
            .round
            .as_ref()
            .and_then(|round| round.watch.as_ref())
            .map(|watch| watch.triggered())
        {
            if watch_triggered {
                if let Some(round) = self.round.as_mut() {
                    round.watch = None;
                    end_batch(round, now,
                        effects,
                        "The screen changed significantly; later commands in the batch were skipped.",
                    );
                }
            }
        }

        let restart = self.round.as_ref().is_some_and(|round| {
            // A confirmation can be a single line after only 250 ms of quiet.
            // Ignore motion that was already present before the input.
            let submit_effect = round.seed.after_submit
                && update
                    .last_click_effect_at
                    .zip(self.timing.picture_ready)
                    .is_some_and(|(effect, ready)| effect >= ready);
            self.phase == Phase::Round
                && !round.text_started
                && !round.change_restart_used
                && round
                    .picture
                    .as_ref()
                    .is_some_and(|picture| update.frame > picture.frame)
                && new_change.is_some_and(|(_, _, share)| {
                    submit_effect || (round.quiet_at_picture && share >= LARGE_CHANGE_SHARE)
                })
        });
        if restart {
            self.cancel_current_turn(effects);
            if let Some(mut round) = self.round.take() {
                round.change_restart_used = true;
                let mut seed = self.continued_seed(&round, Vec::new(), true);
                seed.change_restart_used = true;
                self.round = None;
                self.change_seed = Some(seed);
                self.settle_since = Some(now);
                self.phase = Phase::ChangeSettling;
            }
        }
    }

    fn reset_wait_run(&mut self) {
        self.wait_run = None;
        if let Some(round) = self.round.as_mut() {
            round.unchanged = false;
        }
    }

    fn service(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        self.expire_usage_drains(now, effects);
        if self.state != TaskState::Running {
            return;
        }
        self.service_acquire(now, effects);
        self.service_round(now, effects);
        if self.state != TaskState::Running {
            return;
        }
        if let Some((deadline, completion)) = self.settle_deadline() {
            if now >= deadline {
                self.complete_round(completion, now, effects);
            }
        }
        // Not while the model answers: it may have found another way.
        if self.phase == Phase::Loading && self.pause_if_still_waiting(now, effects) {
            return;
        }
        self.service_loading(now, effects);
        self.service_change_settling(now, effects);
        self.check_time_limit(now, effects);
    }

    fn service_acquire(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        if self.phase != Phase::Preflight {
            return;
        }
        let Some(preflight) = self.preflight.as_mut() else {
            return;
        };
        if preflight.stage == PreflightStage::WindowWait {
            if self.latest_windows > 0 && self.latest_blank {
                // An application may stay empty on purpose.
                let limit = now + FIRST_DRAWING_TIMEOUT;
                self.window_deadline = self.window_deadline.map(|deadline| deadline.min(limit));
            }
            if (self.latest_windows > 0 && !self.latest_blank)
                || self.window_deadline.is_none_or(|deadline| now >= deadline)
            {
                preflight.stage = PreflightStage::Fetch;
                self.emit_fetch(effects);
                self.touch();
            }
            return;
        }
        if preflight.stage != PreflightStage::AcquireWait {
            return;
        }
        if now.saturating_duration_since(preflight.acquire_started) >= ACQUIRE_TIMEOUT {
            self.pause(
                PauseReason::Error,
                "the desktop input stayed busy for 5 seconds".into(),
                now,
                effects,
            );
            return;
        }
        if now >= preflight.next_acquire {
            preflight.stage = PreflightStage::Acquire;
            preflight.next_acquire = now;
            effects.push(Effect::Acquire {
                epoch: self.run_epoch,
            });
        }
    }

    fn service_round(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        if self.phase != Phase::Round {
            return;
        }
        loop {
            if self.phase != Phase::Round || self.state != TaskState::Running {
                return;
            }
            if self.round.as_ref().is_some_and(|r| r.checking_apps) {
                return;
            }
            if let Some(app) = self.round.as_ref().and_then(|round| round.app.as_ref()) {
                if now < app.started_at + APP_TIMEOUT {
                    return;
                }
                self.app_result(
                    Err("timed out waiting for the application".into()),
                    None,
                    now,
                    effects,
                );
            }
            let mut progressed = false;

            if let Some(round) = self.round.as_mut() {
                if round.wait.as_ref().is_some_and(|wait| !wait.for_click) {
                    round.wait_motion.observe(self.latest_frame, now);
                }
                if let Some(wait) = round.wait.take_if(|wait| now >= wait.ends_at()) {
                    let mut record = wait.record;
                    if !wait.for_click {
                        // Measure the wait commands only, excluding model latency.
                        round.wait_motion.elapsed +=
                            now.saturating_duration_since(record.started_at);
                        round.wait_motion.frames +=
                            self.latest_frame.saturating_sub(wait.start_frame);
                    }
                    record.result_at = now;
                    let waited = matches!(record.outcome, CommandOutcome::WaitedForClicks(_));
                    round.records.push(record.clone());
                    if waited {
                        self.timing.first_command_result.get_or_insert(now);
                        self.note_command_step(&record.command, &record.outcome, now, effects);
                    }
                    progressed = true;
                }
            }

            let watch_state = self
                .round
                .as_ref()
                .and_then(|round| round.watch.as_ref())
                .map(|watch| (watch.triggered(), now >= watch.until));
            if let Some((triggered, expired)) = watch_state {
                if triggered || expired {
                    if let Some(round) = self.round.as_mut() {
                        round.watch = None;
                        if triggered {
                            end_batch(round, now,
                                effects,
                                "The screen changed significantly; later commands in the batch were skipped.",
                            );
                        }
                    }
                    progressed = true;
                }
            }

            if self.phase != Phase::Round {
                continue;
            }
            let can_start = self.round.as_ref().is_some_and(|round| {
                round.active.is_none() && round.watch.is_none() && round.wait.is_none()
            });
            if can_start {
                if self.steps_in_quota + 1 >= self.settings.step_limit
                    && matches!(
                        self.round.as_ref().and_then(|r| r.items.front()),
                        Some(QueuedItem::Address(_))
                    )
                {
                    self.step_limit_reached(now, effects);
                    return;
                }
                // Keep the type queued through the same watch as an explicit Ctrl+L.
                if let Some(sequence) = self.round.as_ref().and_then(|r| r.focus_address) {
                    self.start_input(
                        sequence,
                        Command::Key {
                            keysyms: vec![CTRL_L, LOWER_L],
                        },
                        now,
                        effects,
                    );
                    return;
                }
                let item = self
                    .round
                    .as_mut()
                    .and_then(|round| round.items.pop_front());
                if let Some(item) = item {
                    self.start_queued_item(item, now, effects);
                    progressed = true;
                }
            }

            if self.phase != Phase::Round {
                continue;
            }
            let ready = self.round.as_ref().is_some_and(|round| {
                round.text_over()
                    && !round.checking_apps
                    && round.active.is_none()
                    && round.app.is_none()
                    && round.wait.is_none()
                    && round.items.is_empty()
            });
            if ready {
                let watch_only_blocks = self.round.as_ref().is_some_and(|round| {
                    round.watch.is_some() && round.items.is_empty() && round.text_over()
                });
                if watch_only_blocks {
                    if let Some(round) = self.round.as_mut() {
                        round.watch = None;
                    }
                }
                if self
                    .round
                    .as_ref()
                    .is_some_and(|round| round.watch.is_none())
                {
                    self.close_round_ready(now, effects);
                    progressed = true;
                }
            }

            if !progressed {
                return;
            }
        }
    }

    fn pause_if_still_waiting(&mut self, now: Instant, effects: &mut Vec<Effect>) -> bool {
        let Some(run) = self
            .wait_run
            .as_ref()
            .filter(|run| run.pause_at().is_some_and(|at| now >= at))
        else {
            return false;
        };
        let seconds = now.saturating_duration_since(run.since).as_secs();
        self.pause(
            PauseReason::Stuck,
            format!("kept waiting for {seconds} seconds without a change on the screen"),
            now,
            effects,
        );
        true
    }

    fn service_loading(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        let Some(loading) = self.loading.take_if(|loading| {
            loading.motion.observe(self.latest_frame, now);
            self.wait_run.is_none() || now >= loading.ends_at()
        }) else {
            return;
        };
        let seed = match loading.next {
            LoadingNext::AfterWait(notices) => self.fresh_seed(notices),
            LoadingNext::Recheck(seed) => seed,
        };
        if let Some(run) = &mut self.wait_run {
            run.slow_page |= loading.until <= loading.motion.idle_at();
            self.begin_seed(seed, now, effects);
        } else {
            // A visible change ended the run. Let the new picture settle.
            self.change_seed = Some(seed);
            self.settle_since = Some(now);
            self.phase = Phase::ChangeSettling;
            self.touch();
        }
    }

    fn service_change_settling(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        if self
            .change_settle_deadline()
            .is_some_and(|deadline| now >= deadline)
        {
            if let Some(seed) = self.change_seed.take() {
                self.settle_since = None;
                self.phase = Phase::Idle;
                self.begin_seed(seed, now, effects);
            }
        }
    }

    fn start_queued_item(&mut self, item: QueuedItem, now: Instant, effects: &mut Vec<Effect>) {
        match item {
            QueuedItem::AfterWait(lines) => {
                let Some(mut round) = self.round.take() else {
                    return;
                };
                for line in lines {
                    self.process_model_line(&mut round, line, now, effects);
                }
                // As at the end of the stream, an app command ends its reply.
                let app = round
                    .items
                    .iter()
                    .any(|item| matches!(item, QueuedItem::App(_)));
                if round.text_done && !app {
                    round.queue_close_answer();
                }
                self.round = Some(round);
            }
            QueuedItem::Input(input) | QueuedItem::Address(input) => {
                self.start_input(input.sequence, input.command, now, effects)
            }
            QueuedItem::Draw(input) => self.draw(input, now, effects),
            QueuedItem::App(input) => {
                let Some(round) = self.round.as_mut() else {
                    return;
                };
                round.assistant_lines.push(input.command.source());
                round.app = Some(CommandRecord {
                    sequence: input.sequence,
                    command: input.command.clone(),
                    outcome: CommandOutcome::Interrupted,
                    started_at: now,
                    result_at: now,
                });
                let epoch = self.run_epoch;
                effects.push(match input.command {
                    Command::Apps => Effect::List { epoch },
                    Command::Skill { name } => {
                        let result = self.context.read_skill(&name).map(|added| {
                            if added {
                                CommandOutcome::Ok
                            } else {
                                CommandOutcome::Listed("already shown above".into())
                            }
                        });
                        self.app_result(result, None, now, effects);
                        return;
                    }
                    Command::Close { name } => {
                        if self.keep_open(&name) {
                            self.app_result(Ok(CommandOutcome::KeptOpen), None, now, effects);
                            return;
                        }
                        Effect::Close { epoch, name }
                    }
                    // Models mix up the two. Either one opens the application.
                    Command::Switch { name } | Command::Start { name } => {
                        // Resolve the name first. It might be another app's ID,
                        // or the noted app may need to be started again.
                        match &self.note_app {
                            Some(app)
                                if self.target.app_id() != app.id
                                    && app.state.needs_check(self.retried_after_input) =>
                            {
                                Effect::CheckNoteReturn {
                                    epoch,
                                    name,
                                    id: app.id.clone(),
                                }
                            }
                            _ => Effect::Retarget { epoch, name },
                        }
                    }
                    _ => return,
                });
                self.touch();
            }
            QueuedItem::Wait { sequence, ms } => {
                if let Some(round) = self.round.as_mut() {
                    // A wait needs to know whether a click reacted, not which page it opened.
                    let for_click = self.click_wait.last.is_some_and(|(start, _)| {
                        self.last_click_reaction_at.is_none_or(|at| at < start)
                    }) || round
                        .unanswered_clicks(self.last_click_reaction_at)
                        .next()
                        .is_some();
                    round.assistant_lines.push(Command::Wait { ms }.source());
                    round.wait = Some(WaitState {
                        record: CommandRecord {
                            sequence,
                            command: Command::Wait { ms },
                            outcome: CommandOutcome::Ok,
                            started_at: now,
                            result_at: now,
                        },
                        deadline: now + Duration::from_millis(ms),
                        start_frame: self.latest_frame,
                        for_click,
                        quiet_since: None,
                    });
                }
            }
            QueuedItem::Look => {
                if let Some(round) = self.round.as_mut() {
                    round.assistant_lines.push(Command::Look.source());
                }
            }
            QueuedItem::Zoom { rect, source } => {
                self.pages.visit();
                if let Some(round) = self.round.as_mut() {
                    round.zoom_next = Some(match round.zoom_next {
                        Some(existing) => union_rect(existing, rect),
                        None => rect,
                    });
                    round.assistant_lines.push(source);
                }
            }
            QueuedItem::Ask { text } => {
                if let Some(round) = self.round.as_mut() {
                    round
                        .assistant_lines
                        .push(Command::Ask { text: text.clone() }.source());
                }
                self.pause(PauseReason::Question, text, now, effects);
            }
            QueuedItem::Done { text } => {
                let check_apps = self.has_apps_to_close();
                if let Some(round) = self.round.as_mut() {
                    // Save before waiting for a tab, app check or picture fetch.
                    let picture = match &round.seed.closing_tabs {
                        Some(run) => run.picture.as_ref(),
                        None => round.picture.as_ref().and(self.last_picture.as_ref()),
                    };
                    self.done_check.keep_answer(
                        text.as_deref(),
                        picture,
                        &mut self.answer_picture,
                        &mut self.pages,
                        (!round.automatic_tab_close()).then_some(round),
                    );
                    self.save = true;
                    self.dirty = true;
                    if let Some(closing) = round
                        .seed
                        .closing_tabs
                        .as_mut()
                        .filter(|c| matches!(c.step, TabCloseStep::Find))
                    {
                        closing.done = Some(text);
                        return;
                    }
                    round
                        .assistant_lines
                        .push(Command::Done { text: text.clone() }.source());
                    if check_apps
                        && (self.done_check.can_check_cleanup()
                            || (round.seed.done_check.is_none()
                                && self.done_check.can_retry_cleanup(round)))
                    {
                        round.checking_apps = true;
                        effects.push(Effect::CheckApps {
                            turn: round.turn,
                            text,
                        });
                        return;
                    }
                }
                self.check_done(Vec::new(), now, effects);
            }
        }
    }

    // Use the last picture before done or leaving this app. A background
    // tab can move the + without changing the focused window's title.
    fn check_tab_count(&mut self, fresh: Option<(&Picture, &OnceCell<TabMeasurement>)>) {
        if self.next_command == 1 {
            return;
        }
        let picture = fresh.or_else(|| {
            let round = self.round.as_ref()?;
            if round.input_started > 0 || round.tab_protection.is_some() {
                return None;
            }
            Some((round.picture.as_ref()?, &round.tab_measurement))
        });
        let id = self.target.app_id();
        if let Some((strip, (picture, measurement))) = self.tab_strips.get(id).zip(picture) {
            self.save |= match strip.extra_tabs(picture, measurement) {
                Some(true) => self.done_check.changed_windows.insert(id.to_owned()),
                Some(false) if !strip.filled_blank_tab(picture) => {
                    self.done_check.changed_windows.remove(id)
                }
                _ => false,
            };
        }
    }

    fn stale_tab_picture(&self, picture: &Picture) -> bool {
        let Some(strip) = self.tab_strips.get(self.target.app_id()) else {
            return false;
        };
        let scene = &picture.scene;
        let title = page_title(scene);
        let Some(tab) = title.and_then(|title| title.strip_suffix(strip.suffix)) else {
            return false;
        };
        self.latest_focus != scene.focused_window_key
            || self.latest_windows != scene.window_count
            || self.latest_title.as_deref().map(without_unread_count) != title
            || (self.latest_frame > picture.frame
                && matches!(tab, "Untitled" | "about:blank" | "无标题" | "未命名"))
    }

    fn only_requested_page(&self, round: &Round) -> bool {
        let id = self.target.app_id();
        if round.input_started != 0
            || round.after_close.is_some()
            || !round.say_texts.is_empty()
            || self.context.history.user_texts().nth(1).is_some()
            // The app check omits the original app and apps marked to be kept.
            || self.cleanup.started.contains_key(self.cleanup.original.app_id())
            || !self.done_check.kept_apps.is_empty()
            || self.done_check.changed_windows.iter().any(|app| app != id)
            || !asks_to_open(&self.request_text)
            || mentions_closing(&self.request_text)
        {
            return false;
        }
        let Some((strip, picture)) = self.tab_strips.get(id).zip(round.picture.as_ref()) else {
            return false;
        };
        match strip.extra_tabs(picture, &round.tab_measurement) {
            Some(false) => strip.filled_blank_tab(picture),
            // Movement of the + alone cannot tell us how many pages were opened.
            Some(true) => {
                let count = round
                    .tab_measurement
                    .get()
                    .and_then(|tabs| tabs.layout.count);
                strip
                    .layout
                    .count
                    .zip(count)
                    .is_some_and(|(start, now)| now == start + 1)
                    && !self.done_check.protects_page(
                        id,
                        picture.scene.focused_window_title.as_deref(),
                        picture.scene.focused_window_key,
                    )
            }
            None => false,
        }
    }

    fn check_done(
        &mut self,
        remaining: Vec<RemainingApp>,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        self.check_tab_count(None);
        let Some(round) = self.round.as_ref() else {
            return;
        };
        let stale = round
            .picture
            .as_ref()
            .is_some_and(|p| self.stale_tab_picture(p));
        let needs_cleanup = self.done_check.needs_cleanup(&remaining, self.next_command);
        if needs_cleanup && remaining.is_empty() && !stale && self.only_requested_page(round) {
            self.finish_done(now, effects);
            return;
        }
        let round = self.round.as_mut().unwrap();
        round.checking_apps = false;
        let after_close = round.after_close.is_some();
        if after_close || needs_cleanup || (round.input_started > 0 && !self.done_check.used) {
            round.done_check_pending = Some(CleanupCheck {
                remaining,
                had_input: !after_close && round.input_started > 0,
                recheck_tabs: after_close,
                given: false,
            });
        } else if self.done_check.can_retry_cleanup(round) {
            // Typos and unsuccessful cleanup commands share one retry per check.
            self.done_check.retried_cleanup = true;
            round.done_check_pending = Some(round.seed.done_check.take().unwrap_or(CleanupCheck {
                remaining,
                had_input: round.input_started > 0,
                recheck_tabs: false,
                given: true,
            }));
        } else if stale {
            round.done_check_pending = Some(CleanupCheck {
                remaining,
                had_input: false,
                recheck_tabs: true,
                given: false,
            });
        } else {
            self.finish_done(now, effects);
        }
    }

    fn remember_note(&mut self, text: &str, picture: Option<&Picture>) {
        // Writing down something new is progress. Repeating a note is not.
        if !new_note(self.context.history.notes(), text) {
            return;
        }
        self.click_wait.visits.noted(self.target.app_id(), picture);
        self.switches = 0;
        let Target::App { id: current, .. } = &self.target else {
            self.note_app = None;
            return;
        };
        let sources = match &self.note_app {
            None => NoteSources::Single,
            Some(app) if app.sources == NoteSources::Cleared => NoteSources::Single,
            Some(app) if app.id == *current && app.sources == NoteSources::Single => {
                NoteSources::Single
            }
            _ => NoteSources::Multiple,
        };
        self.note_app = Some(NoteApp {
            id: current.clone(),
            sources,
            state: NoteReturn::RefuseOnce,
        });
    }

    fn note_input_sent(&mut self) {
        if let Some(app) = &mut self.note_app {
            if app.sources == NoteSources::Multiple {
                app.sources = NoteSources::Cleared;
            }
            // Going on with the work after a refusal shows that it was right.
            app.state = if self.target.app_id() != app.id
                && matches!(
                    app.state,
                    NoteReturn::RefuseOnce | NoteReturn::AfterInput | NoteReturn::Retry { .. }
                ) {
                NoteReturn::AfterInput
            } else {
                NoteReturn::Allowed
            };
        }
    }

    // A new connection may be to a worker restarted by the user while we were away.
    pub(super) fn check_app_generation(&mut self, generation: impl FnOnce(&str) -> Option<String>) {
        let id = self.target.app_id();
        let expected = self
            .cleanup
            .started
            .get(id)
            .or_else(|| self.cleanup.inherited.get(id));
        if expected.is_some_and(|saved| generation(id).as_ref() != Some(saved)) {
            self.forget_stopped_app(&id.to_owned());
        }
    }

    fn started_app(&self, name: &str) -> Option<(&str, &str)> {
        let app_name = |id: &str| {
            if let Target::App { id: current, name } = &self.target {
                if current == id {
                    return Some(name.as_str());
                }
            }
            self.started_names.get(id).map(String::as_str).or_else(|| {
                // After a restart only the initial list may still have the name.
                let label = &self.listed_apps.iter().find(|app| app.id == id)?.label;
                label
                    .strip_prefix('"')?
                    .rsplit_once('"')
                    .map(|(name, _)| name)
            })
        };
        let started = &self.cleanup.started;
        if let Some((id, _)) = started.get_key_value(name) {
            return Some((id, app_name(id).unwrap_or(id)));
        }
        if self.listed_apps.iter().any(|app| app.id == name) {
            return None;
        }
        let key = name.to_lowercase();
        let mut matches = started.keys().filter_map(|id| {
            let app = app_name(id).unwrap_or(id);
            (app.to_lowercase() == key || id.to_lowercase() == key).then_some((id.as_str(), app))
        });
        let found = matches.next()?;
        matches.next().is_none().then_some(found)
    }

    fn keep_open(&mut self, name: &str) -> bool {
        let Some((id, app)) = self.started_app(name) else {
            return false;
        };
        if self.done_check.kept_apps.contains(id) {
            return false;
        }
        let mut open = false;
        let mut named = false;
        for text in current_requests(&self.request_text, &self.context.history) {
            if mentions_closing(text) {
                return false;
            }
            open |= may_want_app_open(text);
            let text = text.to_lowercase();
            named |= names_app(&text, id) || names_app(&text, app);
        }
        open && named && self.done_check.kept_apps.insert(id.to_owned())
    }

    fn omit_kept_apps(&self, remaining: &mut Vec<RemainingApp>) {
        if !self.done_check.kept_apps.is_empty() {
            remaining.retain(|app| {
                self.started_app(&app.close_by)
                    .is_none_or(|(id, _)| !self.done_check.kept_apps.contains(id))
            });
        }
    }

    fn has_apps_to_close(&self) -> bool {
        self.cleanup
            .started
            .keys()
            .any(|id| !self.done_check.kept_apps.contains(id))
    }

    fn close_first<'a>(&self, remaining: &'a [RemainingApp]) -> Option<&'a RemainingApp> {
        if self.cleanup.original != Target::None
            || current_requests(&self.request_text, &self.context.history).any(may_want_app_open)
        {
            return None;
        }
        remaining.iter().find(|app| {
            self.started_app(&app.close_by)
                .is_some_and(|(id, _)| id == self.target.app_id())
        })
    }

    pub(super) fn cleaning_up_at_list(&self) -> bool {
        self.target == Target::None && self.done_check.cleaning_up()
    }

    fn finished_after_close(&self, outcome: &CommandOutcome) -> bool {
        // At the list there's no picture to check after the last close.
        // A failed stop stays in the steps and doesn't cost another turn.
        match outcome {
            CommandOutcome::Rejected(_) => self.cleaning_up_at_list(),
            CommandOutcome::Ok if !self.has_apps_to_close() => {
                self.done_check.can_finish_after_close(self.next_command)
                    || (self.cleaning_up_at_list() && self.done_check.changed_windows.is_empty())
            }
            _ => false,
        }
    }

    fn forget_stopped_app(&mut self, id: &str) {
        if let Some(app) = self.listed_apps.iter_mut().find(|app| app.id == id) {
            app.state = "stopped";
        }
        self.cleanup.started.remove(id);
        self.cleanup.inherited.remove(id);
        self.forget_app(id);
    }

    fn forget_app(&mut self, id: &str) {
        self.done_check.forget_app(id);
        self.started_names.remove(id);
        self.pending_closes.remove(id);
        self.click_wait.forget_app(id, &self.target);
        self.tab_strips.remove(id);
        self.input_pages.remove(id);
        if self.note_app.as_ref().is_some_and(|app| app.id == id) {
            self.note_app = None;
        }
    }

    // Return true if the refusal already counted this switch in the current streak.
    fn note_switch(&mut self, target: &Target) -> bool {
        if let Some(app) = &mut self.note_app {
            if self.target.app_id() != app.id && target.app_id() == app.id {
                let retry = app.state;
                app.state = if app.sources == NoteSources::Single {
                    NoteReturn::Returned
                } else {
                    NoteReturn::Allowed
                };
                if let NoteReturn::Retry { after_input } = retry {
                    self.retried_after_input |= after_input;
                    return self.switches > 0;
                }
            } else if matches!(app.state, NoteReturn::Retry { .. }) {
                app.state = NoteReturn::Allowed;
            } else if app.state == NoteReturn::AfterInput {
                app.state = NoteReturn::RefuseOnce;
            }
        }
        false
    }

    fn count_app_switch(&mut self, command: &Command, stayed: bool, alone: bool) {
        if matches!(command, Command::Close { .. }) || stayed {
            self.switches = 0;
        } else if alone && matches!(command, Command::Switch { .. } | Command::Start { .. }) {
            self.switches += 1;
        }
    }

    pub(super) fn is_first_turn(&self) -> bool {
        self.next_turn == 1
    }

    pub(super) fn waiting_for_app(&self) -> bool {
        self.round
            .as_ref()
            .is_some_and(|round| round.app.is_some() || round.checking_apps)
    }

    fn pending_app(&self, epoch: u64, now: Instant) -> Option<&Command> {
        let app = self.round.as_ref()?.app.as_ref()?;
        (epoch == self.run_epoch
            && now < app.started_at + APP_TIMEOUT
            && self.limit_running_elapsed(now) < self.settings.running_limit)
            .then_some(&app.command)
    }

    pub(super) fn close_after_switch(&self, now: Instant) -> Option<(u64, CloseApp)> {
        self.pending_app(self.run_epoch, now)?;
        let app = self.round.as_ref()?.close_after_switch.clone()?;
        Some((self.run_epoch, app))
    }

    fn app_result(
        &mut self,
        result: Result<CommandOutcome, String>,
        replacement: Option<Retarget>,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        let Some(round) = self.round.as_mut() else {
            return;
        };
        let Some(mut app) = round.app.take() else {
            return;
        };
        let launched = round.launched.take();
        self.run_epoch += 1;
        let command = app.command.clone();
        let stayed = result.is_ok() && replacement.is_none();
        let outcome = result.unwrap_or_else(CommandOutcome::Rejected);
        app.outcome = outcome.clone();
        app.result_at = now;
        let switched = replacement.is_some() || round.close_after_switch.is_some();
        let switch_alone = round.non_note_commands == 1
            || matches!(&outcome, CommandOutcome::Rejected(reason)
                if matches!(reason.as_str(), FIRST_NOTE_RETURN_REFUSAL | NOTE_RETURN_AFTER_INPUT | NOTE_RETURN_REFUSAL));
        round.records.push(app);
        if switched && self.done_check.has_kept_answer() {
            self.done_check.progress.count(round);
        }
        let counted = replacement
            .as_ref()
            .is_some_and(|to| self.note_switch(&to.target));
        self.count_app_switch(&command, stayed, switch_alone && !counted);
        self.timing.first_command_result.get_or_insert(now);
        if switched {
            if replacement.is_some() {
                self.check_tab_count(None);
            }
            self.close_interrupted_round(now, effects);
        }
        if let Some(replacement) = replacement {
            self.replace_target(replacement, now, effects);
            if let Some((_, since)) = launched.filter(|(id, _)| self.target.app_id() == id) {
                self.wait_for_first_window(since);
            }
        }
        if matches!(command, Command::Close { .. }) && self.finished_after_close(&outcome) {
            self.record_command_step(&command, &outcome, None, now);
            self.finish_done(now, effects);
            return;
        }
        self.note_command_step(&command, &outcome, now, effects);
        if self.state != TaskState::Running {
            return;
        }
        if switched && self.done_check.progress.exhausted(false) {
            self.finish_done(now, effects);
            return;
        }
        if switched && self.finish_picture_round(now, effects) {
            return;
        }
        if self.switches >= BACK_AND_FORTH_LIMIT {
            self.pause(
                PauseReason::Stuck,
                "kept switching applications without doing anything else".into(),
                now,
                effects,
            );
        } else if switched && self.state == TaskState::Running {
            let seed = self.fresh_seed(Vec::new());
            self.begin_seed(seed, now, effects);
        }
    }

    fn replace_target(&mut self, replacement: Retarget, now: Instant, effects: &mut Vec<Effect>) {
        self.pages.current = None;
        self.loading_since = None;
        self.address_bar_possible = false;
        self.stale_clicks = [None; 2];
        self.idle_rounds = None;
        self.done_check.progress.previous = None;
        self.clear_marks(effects);
        self.release_lease(effects);
        effects.push(Effect::ReplacePort {
            epoch: self.run_epoch,
        });
        let reminder = if self.target == replacement.target {
            "Ignore pictures from the previous session."
        } else {
            self.done_check.changed_app |= self.done_check.answer.is_some();
            "Previous pictures belonged to another application."
        };
        self.check_picture_reaction();
        self.check_delayed_reaction();
        self.end_click_run();
        if replacement.wait_for_window || replacement.target.app_id() == self.target.app_id() {
            self.input_pages.remove(replacement.target.app_id());
            self.click_wait
                .forget_app(replacement.target.app_id(), &self.target);
        }
        self.click_wait.leave_app(
            self.target.app_id(),
            self.latest_title.take(),
            self.latest_focus.take(),
        );
        let changed = self.target.app_id() != replacement.target.app_id();
        self.target = replacement.target;
        if changed || self.missing {
            self.wait_for_first_window(now);
        }
        self.set_skills(replacement.skills);
        if let Target::App { id, name } = &self.target {
            if self.cleanup.started.contains_key(id) {
                self.started_names.insert(id.clone(), name.clone());
            }
        }
        self.missing = self.target == Target::None;
        if self.missing {
            self.last_picture = None;
            self.target_notice = None;
        } else {
            self.target_notice = Some(format!("Now operating {}. {reminder}", self.target.label()));
            self.released_leases.clear();
        }
        self.window_deadline = replacement.wait_for_window.then_some(now + WINDOW_TIMEOUT);
        self.detail = None;
        self.lease_losses = 0;
        self.latest_frame = 0;
        self.latest_text_focus = TextFocus::Unknown;
        self.latest_windows = 0;
        self.latest_blank = false;
        self.latest_cursor_shape = None;
        self.latest_changed_since_fetch = None;
        self.last_change_at = None;
        self.last_click_reaction_at = None;
        self.last_click_effect_at = None;
        self.last_non_small_change_at = None;
        self.last_page_change_at = None;
        self.repetition = Repetition::default();
        self.no_valid_rounds = 0;
        self.engine_failures.clear();
    }

    fn annotate(&mut self, drawing: Drawing, effects: &mut Vec<Effect>) {
        self.has_marks = drawing.shape != Shape::Clear;
        effects.push(Effect::Annotate(Annotation {
            task_id: self.id,
            target: self.target.clone(),
            drawing,
        }));
    }

    fn clear_marks(&mut self, effects: &mut Vec<Effect>) {
        if self.has_marks {
            self.annotate(Drawing::clear(), effects);
        }
    }

    fn draw(&mut self, input: QueuedInput, now: Instant, effects: &mut Vec<Effect>) {
        let Some(round) = self.round.as_mut() else {
            return;
        };
        let (Some(picture), Command::Draw(drawing)) = (&round.picture, &input.command) else {
            return;
        };
        round.assistant_lines.push(input.command.source());
        let size = (picture.image_width, picture.image_height);
        // All coordinates in a reply refer to the picture before its first input.
        let changed = round.input_started > 0 && self.latest_frame != picture.frame;
        let outcome = match drawing.normalized(self.settings.coordinate_space, size) {
            Ok(mark) if changed && mark.shape != Shape::Clear => CommandOutcome::Skipped,
            Ok(mark) => {
                self.annotate(mark, effects);
                self.note_input_sent();
                CommandOutcome::Ok
            }
            Err(reason) => {
                round.batch_notice = Some(rejection_sentence(&reason));
                end_batch(
                    round,
                    now,
                    effects,
                    "The command was rejected; later commands in the batch were skipped.",
                );
                CommandOutcome::Rejected(reason)
            }
        };
        if let Some(round) = self.round.as_mut() {
            round.records.push(CommandRecord {
                sequence: input.sequence,
                command: input.command.clone(),
                outcome: outcome.clone(),
                started_at: now,
                result_at: now,
            });
        }
        self.timing.first_command_result.get_or_insert(now);
        self.note_command_step(&input.command, &outcome, now, effects);
    }

    fn protect_user_window(&self) -> bool {
        !self.cleanup.owns_windows(self.target.app_id())
            && !current_requests(&self.request_text, &self.context.history).any(mentions_closing)
    }

    fn blocked_close(&self, command: &Command, now: Instant) -> Option<CommandOutcome> {
        let round = self.round.as_ref()?;
        let id = self.target.app_id();
        let picture = round.picture.as_ref()?;
        let scene = &picture.scene;
        let key = command.close_key();
        if key == Some(CloseKey::Tab) {
            if let Some(reason) = round.tab_protection {
                return Some(CommandOutcome::ProtectedClose(reason));
            }
            // An unread counter can change while the model is replying. Also
            // check the live title in case the starting tab just came back.
            if self.done_check.protects_page(
                id,
                scene.focused_window_title.as_deref(),
                scene.focused_window_key,
            ) || self.done_check.protects_page(
                id,
                self.latest_title.as_deref(),
                self.latest_focus,
            ) {
                return Some(CommandOutcome::ProtectedClose(
                    if self.done_check.cleaning_up() {
                        "this page was open when the task began. To close another tab, click the x on it."
                    } else {
                        "this page was open when the task began. If the user asked you to close this tab, click the x on it."
                    },
                ));
            }
            // Earlier input in this reply could already have opened another tab.
            if !self.done_check.cleaning_up()
                && round.successful_inputs().next().is_none()
                && self.protect_user_window()
                && self.tab_strips.get(id).is_some_and(|strip| {
                    strip.extra_tabs(picture, &round.tab_measurement) == Some(false)
                })
            {
                return Some(CommandOutcome::ProtectedClose(
                    "no tab was added since the task began, so this would close the user's tab. To go back use key alt+left. If you have what you need, write done.",
                ));
            }
        } else if matches!(key, Some(CloseKey::Window | CloseKey::Quit))
            && self.protect_user_window()
        {
            // Quit can take the user's window with it even from a temporary dialog.
            if key == Some(CloseKey::Quit)
                || self.done_check.first_windows.get(id).is_none_or(|first| {
                    first.protects_window(scene.focused_window_key, scene.window_count)
                        || first.protects_window(self.latest_focus, self.latest_windows)
                })
            {
                return Some(CommandOutcome::ProtectedClose(
                    "this would close the user's window and everything in it. To leave a page or picture use key alt+left. To finish write done.",
                ));
            }
        }
        self.pending_close(now)
    }

    fn pending_close(&self, now: Instant) -> Option<CommandOutcome> {
        let close = self.pending_closes.get(self.target.app_id())?;
        if !close.waiting(self.running_elapsed(now)) {
            return None;
        }
        Some(match close.watch {
            CloseWatch::Tab { .. } => CommandOutcome::WaitingForTabClose,
            CloseWatch::AnyChangeSince(_) => CommandOutcome::ProtectedClose(
                "The last close has had no visible effect yet. Reply wait 2000 then look.",
            ),
        })
    }

    fn blocked_tab_click(&mut self, command: &Command) -> Option<CommandOutcome> {
        let Command::Click { x, y, button, .. } = *command else {
            return None;
        };
        let round = self.round.as_ref()?;
        let picture = round.picture.as_ref()?;
        let (x, y) = logical_click_point(x, y, self.settings.coordinate_space, picture)?;
        let middle = button == MouseButton::Middle;
        if button == MouseButton::Right
            || !(4..36).contains(&y)
            || (!middle && y.abs_diff(20) > 8)
            || !self.protect_user_window()
        {
            return None;
        }
        let strip = self.tab_strips.get_mut(self.target.app_id())?;
        if strip.title_marks.is_empty() || !strip.matches(picture) {
            return None;
        }
        let now = round.measure_tabs()?;
        let (start, score) =
            tab_title::best_match(&strip.title_marks, &now.marks, x as usize, middle)?;
        let (kept, position) = if score >= 0.70 {
            (&mut strip.kept_tabs, start)
        } else if !self.done_check.cleaning_up()
            && round.successful_inputs().next().is_none()
            && strip.extra_tabs(picture, &round.tab_measurement) == Some(false)
        {
            // Unrelated titles can have the same weak match on the starting strip.
            (&mut strip.kept_clicks, x as usize)
        } else {
            return None;
        };
        // Narrowing a tab can shift the left edge of the matched part of its title.
        if kept.iter().any(|&old| old.abs_diff(position) <= 24) {
            return None;
        }
        kept.push(position);
        Some(CommandOutcome::KeptTab)
    }

    fn start_input(
        &mut self,
        sequence: u64,
        command: Command,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        self.check_picture_reaction();
        self.check_delayed_reaction();
        self.capture_pending_click();
        let closes_window = command.closes_window();
        let blocked = if self
            .round
            .as_ref()
            .is_some_and(|r| r.blocks_scroll(&command))
        {
            Some(CommandOutcome::ScrollBlocked)
        } else if command == Command::CloseTabs {
            if current_requests(&self.request_text, &self.context.history).any(may_want_app_open) {
                Some(CommandOutcome::ProtectedClose(KEEP_TABS))
            } else if self.done_check.strips_rejected
                || self
                    .tab_strips
                    .get(self.target.app_id())
                    .and_then(|s| s.layout.count)
                    .is_none()
            {
                Some(CommandOutcome::ProtectedClose(UNCLEAR_TABS))
            } else {
                if let Some(round) = self.round.as_mut() {
                    round.assistant_lines.push(command.source());
                    round.seed.closing_tabs = Some(ClosingTabs {
                        step: TabCloseStep::Find,
                        clicks: 0,
                        deadline: now + TAB_CLOSE_TIMEOUT,
                        done: None,
                        picture: self.last_picture.clone(),
                    });
                }
                return;
            }
        } else if closes_window {
            self.blocked_close(&command, now)
        } else {
            self.blocked_tab_click(&command)
                .or_else(|| self.blocked_click(&command, now))
        };
        if let Some(outcome) = blocked {
            if matches!(command, Command::Click { .. }) {
                self.stale_clicks = [None; 2];
            }
            if let Some(round) = self.round.as_mut() {
                round.assistant_lines.push(command.source());
                let record = CommandRecord {
                    sequence,
                    command: command.clone(),
                    outcome: outcome.clone(),
                    started_at: now,
                    result_at: now,
                };
                if outcome == CommandOutcome::ScrollBlocked {
                    // Nothing was sent, so later commands can still use this picture.
                    self.timing.first_command_result.get_or_insert(now);
                } else if closes_window
                    || command == Command::CloseTabs
                    || outcome == CommandOutcome::KeptTab
                {
                    round.ignore_rest = true;
                    round.text_done = true;
                    skip_queued(round, now);
                } else {
                    end_batch(
                        round,
                        now,
                        effects,
                        "Later commands in the batch were skipped.",
                    );
                    if let CommandOutcome::WaitedForClicks(remaining) = outcome {
                        round.wait = Some(WaitState {
                            record,
                            deadline: now + remaining,
                            start_frame: self.latest_frame,
                            for_click: true,
                            quiet_since: None,
                        });
                        self.touch();
                        return;
                    }
                    self.timing.first_command_result.get_or_insert(now);
                }
                round.records.push(record);
            }
            self.note_command_step(&command, &outcome, now, effects);
            return;
        }
        self.send_input(sequence, command, now, effects);
    }

    fn send_input(
        &mut self,
        sequence: u64,
        command: Command,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        let closes_window = command.closes_window();
        let Some(round) = self.round.as_ref() else {
            return;
        };
        let Some(picture) = round.picture.as_ref() else {
            return;
        };
        let picture_frame = picture.frame;
        let picture_focus = picture.scene.focused_window_key;
        let site = self.typed_site(picture, &command);
        let mut action = match to_agent_action(
            &command,
            self.settings.coordinate_space,
            (picture.image_width, picture.image_height),
            (picture.width, picture.height),
        ) {
            Ok(Some(action)) => action,
            Ok(None) => return,
            Err(reason) => {
                if matches!(command, Command::Click { .. }) {
                    self.stale_clicks = [None; 2];
                }
                if let Some(round) = self.round.as_mut() {
                    round.assistant_lines.push(command.source());
                    round.records.push(CommandRecord {
                        sequence,
                        command: command.clone(),
                        outcome: CommandOutcome::Rejected(reason.clone()),
                        started_at: now,
                        result_at: now,
                    });
                    round.batch_notice = Some(rejection_sentence(&reason));
                    end_batch(round, now,
                        effects,
                        "The command was outside the picture or invalid; later commands were skipped.",
                    );
                }
                return;
            }
        };
        // A scroll can take effect after its acknowledgement. Check up to the
        // next input so a later key or click cannot be mistaken for scrolling.
        if self
            .pending_scroll
            .take()
            .zip(self.last_click_reaction_at)
            .is_some_and(|(start, at)| at >= start)
        {
            self.stale_clicks = [None; 2];
        }
        let mut single_click = None;
        let mut near_stale_click = false;
        if let AgentAction::Click {
            x,
            y,
            button,
            count,
            modifiers,
            allow_line_change,
        } = &mut action
        {
            let point = ClickPoint {
                x: *x,
                y: *y,
                scale: picture.scale,
            };
            let [first, second] = self.stale_clicks.map(|p| p.is_some_and(|p| point.near(p)));
            near_stale_click = first || second;
            if *button == 0
                && *count == 1
                && modifiers.is_empty()
                && !round.automatic_tab_close()
                && picture_focus == self.latest_focus
                && picture.scene.focused_window_title == self.latest_title
            {
                *allow_line_change = first && second;
                single_click = Some(point);
            }
        }
        let id = self.next_command;
        self.next_command += 1;
        if closes_window {
            let elapsed = self.running_elapsed(now);
            self.pending_closes
                .retain(|_, close| close.waiting(elapsed));
            // ReplaceTab ends with Ctrl+W. Another close can shut the last blank tab.
            let (watch, window) = if (command.close_key() == Some(CloseKey::Tab)
                || matches!(command, Command::ReplaceTab))
                && page_title(&picture.scene)
                    .and_then(browser_suffix)
                    .is_some()
            {
                (
                    CloseWatch::Tab {
                        layout: self
                            .round
                            .as_ref()
                            .and_then(Round::measure_tabs)
                            .map(|m| m.layout)
                            .unwrap_or_default(),
                        scale: picture.scale,
                    },
                    WindowHistory::from(&picture.scene),
                )
            } else {
                (
                    CloseWatch::AnyChangeSince(now),
                    WindowHistory(
                        self.latest_title.clone(),
                        self.latest_windows,
                        self.latest_focus,
                    ),
                )
            };
            self.pending_closes.insert(
                self.target.app_id().to_owned(),
                PendingClose {
                    command: id,
                    watch,
                    returned: None,
                    window,
                },
            );
        }
        // An earlier notice can accompany a new picture, but this page's
        // first click must not inherit the other page's confirmation.
        if self
            .click_wait
            .last
            .is_some_and(|(start, _)| self.click_wait.turned_since(start))
        {
            self.end_click_run();
        }
        self.click_wait.turned_at = None;
        let focus = if matches!(
            command,
            Command::Click { .. }
                | Command::Type { .. }
                | Command::Key { .. }
                | Command::ReplaceTab
        ) {
            picture_focus
        } else {
            None
        };
        if !matches!(command, Command::Scroll { .. } | Command::Move { .. }) {
            self.click_wait.clicked = self
                .round
                .as_ref()
                .and_then(|round| round.picture.as_ref())
                .and_then(|picture| click_point(&command, self.settings.coordinate_space, picture));
        }
        self.clear_marks(effects);
        if let Some((x, y, kind)) = self.cursor_for_command(&command) {
            effects.push(Effect::PublishCursor { x, y, kind });
        }
        // A queued address can start on a timer tick with no other view update.
        self.dirty |= site.is_some();
        if let Some(round) = self.round.as_mut() {
            round.input_started += 1;
            // Ctrl+L shares the type's sequence. Keep its result if interrupted
            // before typing, otherwise report just the type.
            if matches!(command, Command::Type { .. }) {
                round.records.retain(|r| r.sequence != sequence);
            }
            if !round.automatic_tab_close() && round.focus_address.is_none() {
                round.assistant_lines.push(command.source());
            }
            round.active = Some(ActiveCommand {
                sequence,
                id,
                command,
                site,
                single_click,
                near_stale_click,
                started_at: now,
                baseline_focus: self.latest_focus,
                baseline_windows: self.latest_windows,
                focus_changed: false,
                windows_changed: false,
                largest_share: 0.0,
            });
        }
        self.note_input_sent();
        effects.push(Effect::Act {
            epoch: self.run_epoch,
            turn: self.round.as_ref().map(|round| round.turn).unwrap_or(0),
            command: id,
            frame: picture_frame,
            focus,
            action,
        });
    }

    fn tab_click(&self, picture: &Picture, x: usize, first: bool) -> Command {
        let (width, height) = match self.settings.coordinate_space {
            CoordinateSpace::Normalized => (1000.0, 1000.0),
            CoordinateSpace::ImagePixels => {
                (picture.image_width as f64, picture.image_height as f64)
            }
        };
        Command::Click {
            x: (x as f64 + 0.5) * picture.scale * width / picture.width as f64,
            y: 20.0 * picture.scale * height / picture.height as f64,
            button: MouseButton::Left,
            count: 1,
            modifiers: Modifiers::default(),
            label: first.then(|| "closetabs".into()),
        }
    }

    fn cursor_for_command(&self, command: &Command) -> Option<(f64, f64, CursorKind)> {
        let picture = self.round.as_ref()?.picture.as_ref()?;
        let (point, kind) = match command {
            Command::Click { x, y, .. } => ((*x, *y), CursorKind::Click),
            Command::Move { x, y, .. } | Command::Scroll { x, y, .. } => {
                ((*x, *y), CursorKind::Moving)
            }
            Command::Drag { x1, y1, .. } => ((*x1, *y1), CursorKind::Click),
            _ => return None,
        };
        let (x, y) = self.normalized_point(point, picture)?;
        Some((x, y, kind))
    }

    fn normalized_point(&self, point: (f64, f64), picture: &Picture) -> Option<(f64, f64)> {
        let (x_range, y_range) = match self.settings.coordinate_space {
            CoordinateSpace::Normalized => (1000.0, 1000.0),
            CoordinateSpace::ImagePixels => {
                (picture.image_width as f64, picture.image_height as f64)
            }
        };
        if x_range <= 0.0 || y_range <= 0.0 {
            return None;
        }
        Some((
            (point.0 / x_range).clamp(0.0, 1.0),
            (point.1 / y_range).clamp(0.0, 1.0),
        ))
    }

    fn last_click_y(&self, round: &Round) -> Option<f64> {
        self.click_y(round, &round.successful_inputs().next_back()?.command)
    }

    fn click_y(&self, round: &Round, command: &Command) -> Option<f64> {
        let Command::Click { x, y, .. } = *command else {
            return None;
        };
        let picture = round.picture.as_ref()?;
        let (_, y) = self.normalized_point((x, y), picture)?;
        Some(y * picture.height as f64 / picture.scale)
    }

    fn only_tidied(&self, round: &Round) -> bool {
        // Refused closes are absent from input_records. Check the whole reply,
        // since a final close can also follow typing or a click on the page.
        let mut inputs = round
            .records
            .iter()
            .filter(|r| !matches!(r.command, Command::Wait { .. }))
            .peekable();
        (round.seed.closing_tabs.is_some() || inputs.peek().is_some())
            && inputs.all(|record| match record.outcome {
                CommandOutcome::KeptTab
                | CommandOutcome::KeptOpen
                | CommandOutcome::ProtectedClose(_)
                | CommandOutcome::WaitingForTabClose => true,
                CommandOutcome::Ok => {
                    record.command.closes_window()
                        || matches!(record.command, Command::Close { .. })
                        || (round.tab_protection.is_none()
                            && self
                                .click_y(round, &record.command)
                                .is_some_and(|y| y < TAB_STRIP_HEIGHT))
                }
                _ => false,
            })
    }

    // A standalone replacetab needs the same check as the last step of
    // closetabs, but its trailing done has already been handled.
    fn replacement_check(&self, round: &Round) -> Option<ClosingTabs> {
        let last = round.successful_inputs().next_back()?;
        if last.command != Command::ReplaceTab {
            return None;
        }
        let strip = self.tab_strips.get(self.target.app_id())?;
        if !strip.matches(round.picture.as_ref()?) {
            return None;
        }
        let before = round.measure_tabs()?.layout;
        Some(ClosingTabs {
            step: TabCloseStep::Replace(before),
            clicks: 0,
            deadline: last.result_at + TAB_CLOSE_SETTLE,
            done: None,
            picture: None,
        })
    }

    fn close_round_ready(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        self.check_step_limit(now, effects);
        if self.state != TaskState::Running {
            return;
        }
        let say_pending = self.round.as_ref().is_some_and(|round| round.say_pending);
        if say_pending {
            self.close_interrupted_round(now, effects);
            let seed = self.fresh_seed(Vec::new());
            self.begin_seed(seed, now, effects);
            return;
        }
        let last_input_result = self.round.as_ref().and_then(|round| {
            round
                .input_records()
                .filter(|record| !matches!(record.outcome, CommandOutcome::Skipped))
                .map(|record| record.result_at)
                .max()
        });
        if let Some(since) = last_input_result {
            self.settle_since = Some(since);
            self.phase = Phase::Settling;
            self.touch();
        } else {
            self.complete_round(SettleCompletion::Effective, now, effects);
        }
    }

    fn close_interrupted_round(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        if let Some(mut round) = self.round.take() {
            if let Some(mut app) = round.app.take() {
                // A correction can abandon a request without releasing the lease.
                self.run_epoch += 1;
                app.result_at = now;
                self.record_command_step(&app.command, &app.outcome, None, now);
                round.records.push(app);
            }
            resolve_unfinished(&mut round, now);
            self.retire_turn(&round, now, effects);
            self.push_round_context(&round);
            round.append_corrections(&mut self.context.history);
            self.last_timing = self.timing;
        }
        self.round = None;
        self.settle_since = None;
        self.phase = Phase::Idle;
        self.touch();
    }

    fn abandon_work(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        self.preflight = None;
        self.change_seed = None;
        self.loading = None;
        self.input_pages.clear();
        if self.loading_since.take().is_some() {
            self.wait_run = None;
        }
        if self.round.is_some() {
            self.close_interrupted_round(now, effects);
        }
        self.phase = Phase::Idle;
    }

    fn complete_round(
        &mut self,
        completion: SettleCompletion,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        self.capture_pending_click();
        let Some(mut round) = self.round.take() else {
            return;
        };
        self.settle_since = None;
        self.phase = Phase::Idle;
        resolve_unfinished(&mut round, now);
        round.records.sort_by_key(|record| record.sequence);
        self.retire_turn(&round, now, effects);
        if round.automatic_tab_close() {
            // Each action has its own step and settling, but no engine turn or cleanup retry.
            if round.done_check_pending.is_some() {
                self.push_round_context(&round);
            }
            let mut seed = self.fresh_seed(Vec::new());
            seed.done_check = round.done_check_pending.take();
            let success = round.successful_inputs().next_back().map(|r| r.result_at);
            if let Some(mut run) = round
                .seed
                .closing_tabs
                .take()
                .filter(|_| round.input_started > 0)
            {
                self.done_check.closed_window = success.is_some()
                    && (matches!(run.step, TabCloseStep::RestoreBlank)
                        || self.done_check.has_kept_answer());
                seed.only_tidied = round.seed.only_tidied && success.is_some();
                if success.is_none() {
                    run.done = None;
                }
                run.deadline = success.map_or(now, |at| at + TAB_CLOSE_TIMEOUT);
                seed.closing_tabs = Some(run);
            }
            self.save = true;
            self.begin_seed(seed, now, effects);
            return;
        }
        if round.sent_tab_strip
            && !round.text_started
            && round
                .engine_failure
                .as_ref()
                .is_some_and(EngineError::request_rejected)
        {
            // The model rejected the extra image. Keep the local measurement for Ctrl+W.
            self.done_check.strips_rejected = true;
            self.save = true;
            self.begin_seed(round.seed, now, effects);
            return;
        }
        let attempted_input = round.attempted_input();
        let valid_commands = round.valid_commands;
        let engine_failure = round.engine_failure.clone();
        let mut notices = Vec::new();
        if let Some(notice) = round.batch_notice.clone() {
            notices.push(notice);
        }
        match completion {
            SettleCompletion::SmallOnly => {
                notices.push("Only a very small change was visible after the last command.".into())
            }
            SettleCompletion::NoChange => {
                notices.push("No change was visible after the last command.".into())
            }
            SettleCompletion::Effective | SettleCompletion::Short => {}
        }
        self.push_round_context(&round);
        round.append_corrections(&mut self.context.history);
        self.last_timing = self.timing;
        self.lease_losses = 0;

        if attempted_input == 0
            && round.seed.closing_tabs.is_none()
            && !round.records.iter().any(|record| {
                record.outcome.withheld()
                    || matches!(
                        record.command,
                        Command::Apps
                            | Command::Skill { .. }
                            | Command::Switch { .. }
                            | Command::Start { .. }
                            | Command::Close { .. }
                            | Command::Draw(_)
                    ) && record.outcome != CommandOutcome::Skipped
            })
        {
            self.note_round_step(now, effects);
            if self.state != TaskState::Running {
                return;
            }
        }

        if self.done_check.has_kept_answer() {
            self.done_check.progress.count(&round);
            // The next picture can still prove a click or shortcut closed a tab.
            if self.done_check.progress.exhausted(
                round.seed.closing_tabs.is_some() || round.successful_inputs().next().is_some(),
            ) {
                self.finish_done(now, effects);
                return;
            }
        }

        // Count replies to the warning, not requests that were retried or a
        // wait that happened to cross the deadline while it was running.
        let mut waiting_for_window = false;
        if let (Some(wait), Target::App { name, .. }) = (&mut self.first_window, &self.target) {
            waiting_for_window =
                wait.seconds(now) >= FIRST_WINDOW_LIMIT && round.waited_for_window();
            if waiting_for_window && round.first_window_warning {
                wait.ignored += 1;
                if wait.ignored >= 3 {
                    self.pause(
                        PauseReason::Stuck,
                        format!("{name} started but never showed a window"),
                        now,
                        effects,
                    );
                    return;
                }
            } else {
                wait.ignored = 0;
            }
        }

        if !waiting_for_window && round.wait_only() && round.unchanged && !round.pending_tab {
            let run = self.wait_run.get_or_insert(WaitRun {
                since: self.timing.picture_ready.unwrap_or(now),
                rounds: 0,
                slow_page: false,
            });
            run.rounds += 1;
            if self.pause_if_still_waiting(now, effects) {
                return;
            }
        } else {
            self.wait_run = None;
        }

        self.idle_rounds = round
            .idle_kind()
            .filter(|_| !waiting_for_window)
            .map(|kind| {
                let count = match self.idle_rounds {
                    Some((previous, count)) if previous == kind => count + 1,
                    _ => 1,
                };
                (kind, count)
            });
        if let Some((kind, count)) = self.idle_rounds {
            if count >= BACK_AND_FORTH_LIMIT {
                let reason = match kind {
                    IdleRound::Drawing => "kept drawing without doing anything else",
                    IdleRound::Apps => "kept checking applications without making progress",
                };
                self.pause(PauseReason::Stuck, reason.into(), now, effects);
                return;
            }
            if count > 1 {
                notices.push(match kind {
                    IdleRound::Drawing => DRAWING_NOTICE.into(),
                    IdleRound::Apps if round.picture.is_none() => {
                        "You already have the application list. Use start or switch to get a picture, or ask for help.".into()
                    }
                    IdleRound::Apps => format!(
                        "You already have the application list and are in {}. Act in this picture, finish with done, or ask for missing information.",
                        self.target.label()
                    ),
                });
            }
        }

        if attempted_input > 0
            || !round
                .records
                .iter()
                .any(|record| matches!(record.command, Command::Skill { .. }))
        {
            self.update_repetition(&round, &mut notices);
        }
        // An accepted done either finished immediately or queued a check for the next picture.
        if round.done_check_pending.is_none()
            && !round.waiting_for_tab_close()
            && self.finish_picture_round(now, effects)
        {
            return;
        }
        if self.repetition.count >= 5 {
            self.pause(
                PauseReason::Stuck,
                "the same action had no visible effect five times".into(),
                now,
                effects,
            );
            return;
        }

        if self.repetition.ineffective >= INEFFECTIVE_LIMIT {
            self.repetition.ineffective = 0;
            self.pause(
                PauseReason::Stuck,
                format!("{INEFFECTIVE_LIMIT} actions in a row changed nothing on the screen"),
                now,
                effects,
            );
            return;
        }
        if self.repetition.alternating >= BACK_AND_FORTH_LIMIT {
            self.repetition.recent.clear();
            self.repetition.alternating = 0;
            self.pause(
                PauseReason::Stuck,
                "went back and forth between the same two actions".into(),
                now,
                effects,
            );
            return;
        }

        if engine_failure.is_none() {
            if valid_commands == 0 {
                self.no_valid_rounds += 1;
                notices.push(NO_COMMAND_NOTICE.into());
                if self.no_valid_rounds == 1 {
                    // Small models sometimes return nothing at the lowest effort.
                    self.raise_effort();
                }
                if self.no_valid_rounds >= NO_COMMAND_LIMIT {
                    self.pause(
                        PauseReason::Stuck,
                        "three replies in a row had no valid command".into(),
                        now,
                        effects,
                    );
                    return;
                }
            } else {
                self.no_valid_rounds = 0;
            }
        }

        let after_submit =
            completion == SettleCompletion::Effective && round.submitted_after_typing();
        if let Some(error) = engine_failure {
            // A reply that already sent input made progress.
            if attempted_input == 0 {
                use EngineErrorKind::{Interrupted, Protocol, Server, Timeout};
                // The engine has already retried HTTP errors. Without a status, the
                // reply had started normally or timed out.
                let retryable = error.status.is_none()
                    && matches!(error.kind, Interrupted | Protocol | Server | Timeout);
                self.engine_failures.push(error.kind);
                if !retryable
                    || self.engine_failures.len() >= 3
                    || self.engine_failures.ends_with(&[Timeout, Timeout])
                {
                    self.error = Some(TaskError::Model {
                        kind: error.kind,
                        status: error.status,
                    });
                    self.pause(PauseReason::Error, error.message, now, effects);
                    return;
                }
            }
            let mut seed = self.continued_seed(&round, notices, false);
            seed.after_submit = after_submit;
            self.begin_seed(seed, now, effects);
            return;
        }
        self.engine_failures.clear();

        // The round is already in history and counted. Defer only the next picture.
        if let Some(run) = self
            .wait_run
            .as_ref()
            .filter(|_| round.wait_motion.loading())
        {
            let until = if run.slow_page { now } else { run.since } + LOADING_WAIT;
            self.loading = Some(LoadingWait {
                until,
                motion: round.wait_motion,
                next: LoadingNext::AfterWait(notices),
            });
            self.phase = Phase::Loading;
            self.touch();
            return;
        }
        let mut seed = self.fresh_seed(notices);
        seed.after_submit = after_submit;
        seed.only_tidied = self.done_check.has_kept_answer() && self.only_tidied(&round);
        if let Some(mut run) = round.seed.closing_tabs.take() {
            run.deadline = now + TAB_CLOSE_TIMEOUT;
            seed.closing_tabs = Some(run);
        } else {
            seed.closing_tabs = self.replacement_check(&round);
        }
        // A tab-strip click cannot have closed an extra tab if there was none.
        if round.tab_protection.is_none() {
            seed.click_y = self.last_click_y(&round);
        }
        seed.done_check = round.done_check_pending;
        seed.zoom = round.zoom_next;
        self.begin_seed(seed, now, effects);
    }

    fn push_round_context(&mut self, round: &Round) {
        self.save = true;
        // Keep checking the last delivered close while the screen catches up.
        if !round.waiting_for_tab_close() {
            self.done_check.closed_window = round
                .successful_inputs()
                .any(|record| record.command.closes_window());
        }
        self.done_check.cleanup_failed = self.done_check.cleaning_up()
            && round.records.iter().any(|record| {
                (input_command(&record.command) || matches!(record.command, Command::Close { .. }))
                    && !matches!(
                        record.outcome,
                        CommandOutcome::WaitingForTabClose | CommandOutcome::KeptTab
                    )
                    && (record.outcome.withheld()
                        || matches!(
                            record.outcome,
                            CommandOutcome::Stale | CommandOutcome::Rejected(_)
                        ))
            });
        if round.assistant_lines.is_empty() && round.records.is_empty() && round.invalid.is_empty()
        {
            return;
        }
        self.context.push_round(RoundRecord {
            assistant_text: round.assistant_lines.join("\n"),
            results: round
                .records
                .iter()
                .map(|record| RoundResult {
                    command: record.command.describe(),
                    outcome: record.outcome.text(),
                })
                .collect(),
            invalid: round.invalid.clone(),
        });
    }

    fn note_command_step(
        &mut self,
        command: &Command,
        outcome: &CommandOutcome,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        self.record_command_step(command, outcome, None, now);
        self.check_step_limit(now, effects);
    }

    fn check_step_limit(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        if self.steps_in_quota >= self.settings.step_limit {
            self.step_limit_reached(now, effects);
        }
    }

    fn step_limit_reached(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        // Visible answers go through the usual cancellation path in pause.
        if self.done_check.answer.is_some() && self.done_check.shown_answer().is_none() {
            self.finish_done(now, effects);
            return;
        }
        self.pause(
            PauseReason::Limit,
            "the step limit was reached".into(),
            now,
            effects,
        );
    }

    fn record_command_step(
        &mut self,
        command: &Command,
        outcome: &CommandOutcome,
        site: Option<String>,
        now: Instant,
    ) {
        self.step_views_total += 1;
        if *outcome != CommandOutcome::WaitingForTabClose {
            self.steps_in_quota += 1;
        }
        self.steps.push(StepView {
            number: self.step_views_total,
            kind: command_kind(command).into(),
            text: command.describe(),
            site,
            result: outcome.step_result(),
            time_offset: self.task_offset(now),
        });
        if self.steps.len() > VIEW_STEPS {
            let extra = self.steps.len() - VIEW_STEPS;
            self.steps.drain(..extra);
        }
        self.touch();
    }

    fn note_round_step(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        self.step_views_total += 1;
        self.steps_in_quota += 1;
        self.steps.push(StepView {
            number: self.step_views_total,
            kind: "round".into(),
            text: "round without an input command".into(),
            site: None,
            result: StepResult::Completed,
            time_offset: self.task_offset(now),
        });
        if self.steps.len() > VIEW_STEPS {
            let extra = self.steps.len() - VIEW_STEPS;
            self.steps.drain(..extra);
        }
        self.touch();
        self.check_step_limit(now, effects);
    }

    fn end_click_run(&mut self) {
        self.repetition.ineffective_clicks = 0;
        self.click_wait.last = None;
        self.click_wait.pending = None;
        self.click_wait.firm_sent = false;
        self.click_wait.scroll_stalled = false;
    }

    // Check before the next input or switch can change the screen, and after settling.
    fn check_picture_reaction(&mut self) {
        let watch = &mut self.click_wait.picture_watch;
        let Some((start, input)) = watch.input else {
            return;
        };
        if matches!(input, PictureInput::Click { can_zoom: true, .. })
            && zoom_cursor(self.latest_cursor_shape.as_deref())
        {
            // Zooming, even intentionally, doesn't make a painted button work.
            self.click_wait.watch_reaction_from = None;
            self.click_wait.clicked = None;
            watch.input = None;
            return;
        }
        let reacted = self.last_click_reaction_at.is_some_and(|at| at >= start);
        if matches!(input, PictureInput::Click { away: false, .. }) && reacted {
            self.click_wait.visits.painted = None;
        } else if let Some(page) = &mut self.click_wait.visits.painted {
            let useful = match input {
                PictureInput::Click { away: true, .. } => reacted,
                PictureInput::TypeElsewhere => self.last_change_at.is_some_and(|at| at >= start),
                _ => false,
            };
            if page.visit == PictureVisit::Away && useful {
                page.visit = PictureVisit::WorkedElsewhere;
            }
        }
        if reacted {
            *watch = PictureWatch::default();
        }
    }

    // A switch that replaces the port finishes its round outside complete_round.
    fn finish_picture_round(&mut self, now: Instant, effects: &mut Vec<Effect>) -> bool {
        if self.done_check.cleaning_up() {
            return false;
        }
        self.check_picture_reaction();
        let watch = &mut self.click_wait.picture_watch;
        if let Some(rounds) = &mut watch.rounds {
            *rounds += 1;
            watch.warning_due = *rounds == PICTURE_ROUND_WARNING;
        }
        if self.click_wait.blocked < 3 && watch.rounds.unwrap_or(0) < PICTURE_ROUND_LIMIT {
            return false;
        }
        self.pause_picture(now, effects);
        true
    }

    fn pause_picture(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        self.click_wait.blocked = 0;
        self.pause(
            PauseReason::Stuck,
            "the button is only in a picture".into(),
            now,
            effects,
        );
    }

    // A reaction can arrive after settling, while waiting for a picture or a reply.
    fn check_delayed_reaction(&mut self) {
        let Some(at) = self.last_click_reaction_at else {
            return;
        };
        if let Some((start, keep)) = self.click_wait.watch_reaction_from {
            if at >= start && !self.click_wait.turned_since(start) {
                if keep {
                    self.click_wait.places.clear();
                    self.click_wait.blocked = 0;
                    self.click_wait.watch_reaction_from = None;
                } else {
                    self.click_wait.forget_spots();
                }
            }
        }
        let Some((started_at, _)) = self.click_wait.last else {
            return;
        };
        if at >= started_at {
            if self.last_click_effect_at.is_some_and(|at| at >= started_at) {
                self.repetition.reset_ineffective();
            }
            if !self.click_wait.turned_since(started_at) {
                self.click_wait.places.clear();
            }
            self.end_click_run();
            self.save = true;
        }
    }

    fn allows_painted_notice(&self) -> bool {
        !self.latest_cursor_shape.as_deref().is_some_and(|shape| {
            matches!(shape, "pointer" | "text" | "grab") || shape.ends_with("-resize")
        })
    }

    fn remaining_click_wait(&self, result_elapsed: Duration, now: Instant) -> Duration {
        PAINTED_CLICK_WAIT.saturating_sub(self.running_elapsed(now).saturating_sub(result_elapsed))
    }

    // Check each click before another input can navigate away or cause a
    // reaction of its own. A click that ends the batch is checked after settling.
    fn capture_pending_click(&mut self) {
        let Some((start, at)) = self.round.as_mut().and_then(|r| r.pending_click.take()) else {
            return;
        };
        let Some(point) = self.click_wait.clicked else {
            return;
        };
        let Some(picture) = self.round.as_ref().and_then(|round| round.picture.as_ref()) else {
            return;
        };
        if !self.same_window(&picture.scene)
            || !self.allows_painted_notice()
            || zoom_cursor(self.latest_cursor_shape.as_deref())
            || self.last_click_reaction_at.is_some_and(|at| at >= start)
        {
            return;
        }
        self.click_wait.capture_click(picture, point, at, None);
    }

    fn blocked_click(&self, command: &Command, now: Instant) -> Option<CommandOutcome> {
        let round = self.round.as_ref()?;
        let picture = round.picture.as_ref()?;
        if !plain_left_click(command)
            || !self.same_window(&picture.scene)
            || !self.allows_painted_notice()
            || picture.scene.cursor_shape.as_deref() == Some("pointer")
        {
            return None;
        }
        let point = click_point(command, self.settings.coordinate_space, picture)?;
        let image = std::cell::LazyCell::new(|| decode_picture(picture));
        let same = |spot: &&DeadSpot| {
            spot.size == (picture.image_width, picture.image_height)
                && spot.nearby(point)
                && image.as_ref().is_some_and(|image| spot.matches(image))
        };
        // A magnifier can still be at the previous click, far from the new target.
        let confirmed = &self.click_wait.spots;
        if !wants_zoom(command) {
            if let Some(spot) = confirmed
                .iter()
                .filter(|spot| spot.magnifier && !spot.can_retry())
                .find(same)
            {
                // A retry on a real control may still be working. Only a new
                // magnifier confirms the spot again without waiting.
                if spot.retry == SpotRetry::Sent {
                    let remaining = self.remaining_click_wait(spot.at, now);
                    if !remaining.is_zero() {
                        return Some(CommandOutcome::WaitedForClicks(remaining));
                    }
                }
                return Some(CommandOutcome::Painted(spot.clicks));
            }
        }
        if zoom_cursor(self.latest_cursor_shape.as_deref())
            || zoom_cursor(picture.scene.cursor_shape.as_deref())
        {
            return None;
        }
        let spots = || {
            confirmed
                .iter()
                .filter(|spot| !spot.magnifier && same(spot))
        };
        if let Some(spot) = spots().next_back() {
            // Something done on another page may have enabled the button: allow one more click.
            if spots().all(|spot| spot.can_retry()) {
                return None;
            }
            let last = spots().map(|spot| spot.at).max()?;
            let remaining = self.remaining_click_wait(last, now);
            return Some(if remaining.is_zero() {
                CommandOutcome::Painted(spot.clicks)
            } else {
                CommandOutcome::WaitedForClicks(remaining)
            });
        }

        // An unconfirmed spot may need a double click. Only singles wait.
        let places = || self.click_wait.places.iter().filter(same);
        let needed = if places().any(|place| place.left) {
            2
        } else {
            3
        };
        let nearby = places().count();
        if nearby < needed {
            return None;
        }
        let remaining = self.remaining_click_wait(places().map(|place| place.at).max()?, now);
        if matches!(command, Command::Click { count: 2, .. })
            && (needed == 3 || !remaining.is_zero())
        {
            return None;
        }
        Some(if remaining.is_zero() {
            CommandOutcome::Painted(nearby.max(self.repetition.ineffective_clicks))
        } else {
            CommandOutcome::WaitedForClicks(remaining)
        })
    }

    fn image_notice(&self, name: &str, first: bool, magnifier: bool) -> String {
        if !first {
            return format!("This tab still shows only an image file ({name}), so there is no working control in it and your click had no result anywhere. If the task only needs something read from this picture, answer from what you see or write it down with note. Otherwise, unless another application or tab is clearly the real one, your reply must be done, telling the user that this is only a picture. Do not click, scroll or wait here to make a button work.");
        }
        let effect = if magnifier {
            "only zoomed it"
        } else {
            "did nothing"
        };
        let mut apps = self
            .listed_apps
            .iter()
            .filter(|app| app.id != self.target.app_id())
            .take(5)
            .map(|app| format!("{} ({})", app.label, app.state))
            .collect::<Vec<_>>()
            .join(", ");
        if !apps.is_empty() {
            apps = format!(" Other applications here: {apps}.");
        }
        format!("This tab shows only an image file ({name}): every button, row and text in it is painted, and there is nothing else on the page. Your click {effect}, so nothing was exported, opened or saved.{apps} If the task only needs something read from this picture, read it. Otherwise, unless another application or tab is clearly the real one, write done now and tell the user that this is only a picture.")
    }

    // Pick one notice for this picture. Retries must not copy a stale one from the seed.
    fn picture_notice(
        &mut self,
        now: Instant,
        picture: &Picture,
        visiting: bool,
        scrolling: bool,
    ) -> Option<String> {
        let pending = self.click_wait.pending.take();
        let magnifier = matches!(pending, Some(ClickNotice::Magnifier));
        let blocked = match pending {
            Some(ClickNotice::Blocked(n)) => Some(n),
            _ => None,
        };
        let n = self.repetition.ineffective_clicks;
        let waiting = self.click_wait.last.filter(|_| {
            !matches!(
                pending,
                Some(ClickNotice::Magnifier | ClickNotice::Ordinary)
            ) && n >= 2
                && self.allows_painted_notice()
        });
        // The deadline can pass while the model is replying to the ordinary notice.
        let waited =
            waiting.is_some_and(|(_, result)| self.remaining_click_wait(result, now).is_zero());
        if waited {
            self.click_wait.remember(n);
        }
        let firm = waited || (waiting.is_some() && self.click_wait.firm_sent) || blocked.is_some();
        let id = self.target.app_id();
        let first = if magnifier || firm {
            self.click_wait.firm_sent |= firm;
            self.click_wait.picture_watch.rounds.get_or_insert(0);
            self.click_wait
                .visits
                .confirm_picture(id, &picture.scene, magnifier)
        } else {
            false
        };
        if let Some(page) = &self.click_wait.visits.painted {
            if let Some(name) = &page.image_name {
                // On a visit the existing leave/return notice or pause wins.
                if visiting {
                    self.click_wait.picture_watch.warning_due = false;
                    return None;
                }
                if page.page.matches(id, &picture.scene) {
                    self.click_wait.picture_watch.warning_due = false;
                    return Some(self.image_notice(name, first, magnifier));
                }
            }
        }
        if magnifier {
            Some(MAGNIFIER_NOTICE.into())
        } else if firm {
            let n = blocked.unwrap_or(n);
            let advice = if scrolling {
                ""
            } else if self.click_wait.scroll_stalled {
                " You also scrolled and the page did not move: there is nothing more to see on this page. Do not scroll again. Nothing inside that picture can be used, not its rows and not its other buttons. Unless a link or menu outside the picture clearly leads to the real control, write done now and tell the user that these buttons are only in a picture."
            } else {
                " The real control is somewhere else: scroll the page now to look for it, or open another page. Only if you have already looked everywhere, write done and tell the user that these buttons are only in a picture."
            };
            Some(format!("{LOGIN_CHECK_PREFIX}You waited after your last {n} clicks and nothing changed: what you clicked is only painted, part of a picture or screenshot shown on the page. It never reacts. Do not click it again and do not wait again.{advice}"))
        } else if waiting.is_some() {
            Some(format!("{LOGIN_CHECK_PREFIX}Your last {n} clicks changed nothing. Either the application is still working, or what you clicked is only painted: part of a picture or screenshot shown on the page, which never reacts. If you have not waited yet, reply wait 3000 then look. If the screen is still the same after that, do not click there again: look for the real control outside the picture (scroll, another page). If there is none, write done and tell the user that these buttons are only in a picture."))
        } else {
            None
        }
    }

    fn update_repetition(&mut self, round: &Round, notices: &mut Vec<String>) {
        let Some(picture) = &round.picture else {
            return;
        };
        if !self.done_check.cleaning_up() && self.same_page(&picture.scene) {
            if let Some(page) = self.scroll_pages.last_mut() {
                self.repetition.scrolling.count(round, &mut page.total);
            }
            self.repetition.zooming.count(round);
        } else {
            self.repetition.zooming = ZoomRun::default();
        }
        // Only the last successful input can be associated with the current cursor.
        let last = round.successful_inputs().next_back();
        let magnifier = last.filter(|r| {
            zoom_cursor(self.latest_cursor_shape.as_deref()) && plain_left_click(&r.command)
        });
        let mut repeated = false;
        for record in round.successful_inputs() {
            let magnifying = magnifier.is_some_and(|click| click.sequence == record.sequence);
            let changed = if magnifying {
                // Intentional zoom breaks the run. Otherwise zooming is ineffective,
                // even when it changes the entire picture.
                wants_zoom(&record.command)
            } else {
                let at = match record.command {
                    Command::Click { .. } => self.last_click_effect_at,
                    Command::Type { .. } | Command::Key { .. } | Command::ReplaceTab => {
                        self.last_change_at
                    }
                    _ => self.last_non_small_change_at,
                };
                at.is_some_and(|at| at >= record.started_at)
            };
            // Even a single checkbox cell rules out a motionless picture.
            let reaction = self
                .last_click_reaction_at
                .is_some_and(|at| at >= record.started_at);
            let reacted = if magnifying { changed } else { reaction };
            if reacted
                || self.click_wait.turned_since(record.started_at)
                || matches!(record.command, Command::ReplaceTab)
            {
                // The next picture can still reveal a different title. Keep the
                // patches and refusal count until check_delayed_reaction sees it.
                self.end_click_run();
            } else if matches!(record.command, Command::Click { .. }) {
                self.repetition.ineffective_clicks += 1;
                // A magnifier has its own notice, and zooming is not a delayed reaction.
                self.click_wait.last = (!magnifying)
                    .then(|| (record.started_at, self.running_elapsed(record.result_at)));
            } else {
                if self.click_wait.firm_sent && matches!(record.command, Command::Scroll { .. }) {
                    self.click_wait.scroll_stalled = true;
                }
                // Keep listening for a delayed reaction after an input that did nothing.
                self.click_wait.watch_reaction_from = Some((record.started_at, false));
            }
            if changed {
                if !magnifying && round.input_started == 1 && !self.done_check.cleaning_up() {
                    self.click_wait.returns.acted(
                        &record.command,
                        self.settings.coordinate_space,
                        round.large_changes_after_input >= 2,
                    );
                }
                self.repetition.reset_ineffective();
                continue;
            }
            self.repetition.ineffective += 1;
            let signature =
                CommandSignature::new(&record.command, self.settings.coordinate_space, picture);
            let same = self
                .repetition
                .signature
                .as_ref()
                .is_some_and(|previous| previous.matches(&signature));
            if same {
                self.repetition.count += 1;
            } else {
                self.repetition.signature = Some(signature);
                self.repetition.count = 1;
                self.repetition.warned = false;
            }
            if self.repetition.count == 3 && !self.repetition.warned {
                self.repetition.warned = true;
                self.raise_effort();
                repeated = true;
            }
        }
        // A switch to the current app finishes normally, without replacing the port.
        if round.records.iter().any(|r| {
            r.outcome == CommandOutcome::Ok
                && matches!(r.command, Command::Switch { .. } | Command::Start { .. })
        }) {
            self.end_click_run();
        }
        if let Some(n) = round.records.iter().find_map(|r| match r.outcome {
            CommandOutcome::Painted(n) => Some(n),
            _ => None,
        }) {
            self.repetition.ineffective += 1;
            self.click_wait.blocked += 1;
            self.click_wait.pending = Some(ClickNotice::Blocked(n));
            return;
        }
        if last.is_none() {
            return;
        }
        let alternating = self.going_back_and_forth(round);
        let n = self.repetition.ineffective_clicks;
        if let Some(click) = magnifier {
            if n == 0 {
                return;
            }
            self.click_wait.pending = Some(ClickNotice::Magnifier);
            if self.same_window(&picture.scene) {
                if let Some(point) =
                    click_point(&click.command, self.settings.coordinate_space, picture)
                {
                    let at = self.running_elapsed(click.result_at);
                    self.click_wait.capture_click(picture, point, at, Some(n));
                }
            }
            return;
        }
        if n >= 2 {
            if self.allows_painted_notice() {
                return;
            }
            self.click_wait.pending = Some(ClickNotice::Ordinary);
        }
        if repeated {
            notices.push(REPEATED_NOTICE.into());
        }
        if alternating {
            // Remind in every round: the value is only on one of the two pages.
            let notice = if self.context.history.notes().is_empty() {
                BACK_AND_FORTH_NOTICE
            } else {
                BACK_AND_FORTH_NOTES_NOTICE
            };
            notices.push(notice.into());
        }
        if self.repetition.ineffective >= INEFFECTIVE_WARNING {
            let hint = if self.apps_enabled {
                "What you need may be in another application: use apps, then switch. Otherwise finish"
            } else {
                "Use a completely different way, or finish"
            };
            notices.push(format!(
                "Your last {} actions changed nothing on the screen. Do not try variations of them. {hint} with done using what you know, or ask for missing information.",
                self.repetition.ineffective
            ));
        }
    }

    /// Alternating between two actions that both work is not a repetition, but
    /// usually means the model forgot what an earlier picture showed.
    fn going_back_and_forth(&mut self, round: &Round) -> bool {
        let Some(picture) = &round.picture else {
            return false;
        };
        for record in round.successful_inputs() {
            self.repetition.recent.push(CommandSignature::new(
                &record.command,
                self.settings.coordinate_space,
                picture,
            ));
        }
        let recent = &mut self.repetition.recent;
        if recent.len() > 4 {
            recent.drain(..recent.len() - 4);
        }
        let found = matches!(recent.as_slice(), [a, b, c, d]
            if a.matches(c) && b.matches(d) && !a.matches(b));
        if found {
            self.repetition.alternating += 1;
            if self.repetition.alternating == 1 {
                self.raise_effort();
            }
        } else {
            self.repetition.alternating = 0;
        }
        found
    }

    fn raise_effort(&mut self) {
        if self.settings.mode != TaskMode::Balanced {
            return;
        }
        let current = self
            .effort_override
            .clone()
            .or_else(|| self.settings.effort.clone());
        let Some(current) = current else {
            return;
        };
        let next = match current.as_str() {
            "none" => Some("low"),
            "low" => Some("medium"),
            "medium" => Some("high"),
            _ => None,
        };
        if let Some(next) = next {
            self.effort_override = Some(next.into());
        }
    }

    fn check_time_limit(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        if self.state == TaskState::Running
            && self.limit_running_elapsed(now) >= self.settings.running_limit
        {
            self.pause(
                PauseReason::Limit,
                "the running time limit was reached".into(),
                now,
                effects,
            );
        }
    }

    fn running_elapsed(&self, now: Instant) -> Duration {
        self.running_total
            + self
                .running_since
                .map(|since| now.saturating_duration_since(since))
                .unwrap_or(Duration::ZERO)
    }

    fn limit_running_elapsed(&self, now: Instant) -> Duration {
        self.limit_running_total
            + self
                .running_since
                .map(|since| now.saturating_duration_since(since))
                .unwrap_or(Duration::ZERO)
    }

    fn stop_running_clock(&mut self, now: Instant) {
        if let Some(since) = self.running_since.take() {
            let elapsed = now.saturating_duration_since(since);
            self.running_total += elapsed;
            self.limit_running_total += elapsed;
        }
    }

    fn running_limit_deadline(&self) -> Option<Instant> {
        let since = self.running_since?;
        let remaining = self
            .settings
            .running_limit
            .checked_sub(self.limit_running_total)
            .unwrap_or(Duration::ZERO);
        since.checked_add(remaining)
    }

    fn timestamp_ms(&self, now: Instant) -> u64 {
        let elapsed = self.started_at.map_or(0, |start| {
            now.saturating_duration_since(start).as_millis() as u64
        });
        self.started_at_ms.saturating_add(elapsed)
    }

    fn task_offset(&self, now: Instant) -> f64 {
        self.started_at
            .map(|started| now.saturating_duration_since(started).as_secs_f64())
            .unwrap_or(0.0)
    }

    fn touch(&mut self) {
        self.dirty = true;
    }

    fn activity(&self) -> Option<ActivityView> {
        if self.state != TaskState::Running {
            return None;
        }
        let idle = |kind| {
            Some(ActivityView {
                kind,
                label: None,
                site: None,
            })
        };
        match self.phase {
            Phase::Preflight => {
                let kind = if self.preflight.as_ref().is_some_and(|preflight| {
                    matches!(
                        preflight.stage,
                        PreflightStage::Fetch
                            | PreflightStage::WindowWait
                            | PreflightStage::RunningApps
                    )
                }) {
                    ActivityKind::Fetch
                } else {
                    ActivityKind::Acquire
                };
                idle(kind)
            }
            Phase::Round => {
                let round = self.round.as_ref()?;
                if let Some(app) = &round.app {
                    return Some(ActivityView {
                        kind: ActivityKind::App,
                        label: Some(app.command.describe()),
                        site: None,
                    });
                }
                if let Some(active) = round.active.as_ref() {
                    return Some(ActivityView {
                        kind: ActivityKind::Command,
                        label: Some(active.command.describe()),
                        site: active.site.clone(),
                    });
                }
                if round.wait.is_some() {
                    return idle(ActivityKind::Wait);
                }
                if let Some(record) = round
                    .records
                    .last()
                    .filter(|r| matches!(r.command, Command::Draw(_)))
                {
                    return Some(ActivityView {
                        kind: ActivityKind::Command,
                        label: Some(record.command.describe()),
                        site: None,
                    });
                }
                idle(ActivityKind::Model)
            }
            Phase::Loading => idle(ActivityKind::Wait),
            Phase::Settling | Phase::ChangeSettling => idle(ActivityKind::Settle),
            Phase::Idle => None,
        }
    }

    fn timing_view(&self) -> RoundTimingView {
        let timing = if matches!(self.phase, Phase::Round | Phase::Settling) {
            self.timing
        } else {
            self.last_timing
        };
        let offset = |instant: Option<Instant>| instant.map(|at| self.task_offset(at));
        RoundTimingView {
            picture_ready: offset(timing.picture_ready),
            request_sent: offset(timing.request_sent),
            response_headers: offset(timing.response_headers),
            first_text: offset(timing.first_text),
            first_command_complete: offset(timing.first_command_complete),
            first_command_result: offset(timing.first_command_result),
            next_change: offset(timing.next_change),
        }
    }

    fn retire_turn(&mut self, round: &Round, now: Instant, effects: &mut Vec<Effect>) {
        if round.engine_terminal {
            return;
        }
        // A usage event may already be in flight when tidying is cancelled.
        if round.text_done || (round.turn_cancelled && self.done_check.shown_answer().is_some()) {
            self.usage_drains.push(UsageDrain {
                epoch: round.epoch,
                turn: round.turn,
                since: now,
            });
        } else if !round.turn_cancelled {
            effects.push(Effect::CancelTurn {
                epoch: round.epoch,
                turn: round.turn,
            });
        }
    }

    fn cancel_current_turn(&mut self, effects: &mut Vec<Effect>) {
        if let Some(round) = self.round.as_mut() {
            cancel_turn_effect(round, effects);
        }
    }

    fn expire_usage_drains(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        let mut index = 0;
        while index < self.usage_drains.len() {
            if now.saturating_duration_since(self.usage_drains[index].since) >= USAGE_DRAIN {
                let drain = self.usage_drains.remove(index);
                effects.push(Effect::CancelTurn {
                    epoch: drain.epoch,
                    turn: drain.turn,
                });
            } else {
                index += 1;
            }
        }
    }

    fn change_settle_deadline(&self) -> Option<Instant> {
        if self.phase != Phase::ChangeSettling {
            return None;
        }
        let since = self.settle_since?;
        let quiet_start = self
            .last_change_at
            .filter(|last| *last >= since)
            .unwrap_or(since);
        let mut deadline = (quiet_start + CHANGE_RESTART_QUIET).min(since + CHANGE_RESTART_MAX);
        if let Some(start) = self.loading_since {
            // Settling a loading picture counts towards its 20 seconds.
            if since <= start + LOADING_WAIT {
                deadline = deadline.min(start + LOADING_WAIT);
            }
        }
        Some(
            self.change_seed
                .as_ref()?
                .closing_tabs
                .as_ref()
                .map_or(deadline, |run| deadline.min(run.deadline)),
        )
    }

    fn settle_deadline(&self) -> Option<(Instant, SettleCompletion)> {
        if self.phase != Phase::Settling {
            return None;
        }
        let since = self.settle_since?;
        let round = self.round.as_ref()?;
        // Closing a browser tab can leave the other tabs sliding into place.
        let title = round
            .picture
            .as_ref()
            .and_then(|picture| picture.scene.focused_window_title.as_deref());
        let closing = round
            .successful_inputs()
            .next_back()
            .is_some_and(|r| r.command.closes_window());
        let in_strip = self
            .last_click_y(round)
            .is_some_and(|y| y < TAB_STRIP_HEIGHT);
        let quiet = if (closing || in_strip) && title.and_then(browser_suffix).is_some() {
            EXTENDED_SETTLE_QUIET
        } else {
            SETTLE_QUIET
        };
        let quiet_start = self
            .last_change_at
            .filter(|last| *last >= since)
            .unwrap_or(since);
        if round.input_records().any(|record| {
            matches!(
                record.outcome,
                CommandOutcome::Stale | CommandOutcome::Rejected(_)
            )
        }) {
            return Some((
                (quiet_start + quiet).min(since + STALE_SETTLE_MAX),
                SettleCompletion::Short,
            ));
        }
        let effect_start = round
            .input_records()
            .filter(|record| !matches!(record.outcome, CommandOutcome::Skipped))
            .map(|record| record.started_at)
            .max()
            .unwrap_or(since);
        let (delay, completion) = if self
            .last_non_small_change_at
            .is_some_and(|last| last >= effect_start)
        {
            // The first paint after submitting may still be the typed text.
            let delay = if round.submitted_after_typing() {
                EXTENDED_SETTLE_QUIET
            } else {
                quiet
            };
            (delay, SettleCompletion::Effective)
        } else if self.last_change_at.is_some_and(|last| last >= effect_start) {
            (SETTLE_NO_CHANGE, SettleCompletion::SmallOnly)
        } else {
            (SETTLE_NO_CHANGE, SettleCompletion::NoChange)
        };
        Some(((quiet_start + delay).min(since + SETTLE_MAX), completion))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettleCompletion {
    Effective,
    SmallOnly,
    NoChange,
    Short,
}

fn round_is_cancelled(round: Option<&Round>) -> bool {
    round.is_some_and(|round| round.turn_cancelled)
}

fn terminal(state: TaskState) -> bool {
    matches!(state, TaskState::Done | TaskState::Stopped)
}

fn input_command(command: &Command) -> bool {
    matches!(
        command,
        Command::Click { .. }
            | Command::Move { .. }
            | Command::Drag { .. }
            | Command::Scroll { .. }
            | Command::Type { .. }
            | Command::Key { .. }
            | Command::ReplaceTab
            | Command::CloseTabs
    )
}

fn real_input(command: &Command) -> bool {
    matches!(
        command,
        Command::Switch { .. } | Command::Start { .. } | Command::Draw(_)
    ) || (input_command(command) && !command.closes_window() && *command != Command::CloseTabs)
}

fn command_kind(command: &Command) -> &'static str {
    match command {
        Command::Click { .. } => "click",
        Command::Move { .. } => "move",
        Command::Drag { .. } => "drag",
        Command::Scroll { .. } => "scroll",
        Command::Type { .. } => "type",
        Command::Key { .. } => "key",
        Command::ReplaceTab => "replacetab",
        Command::CloseTabs => "closetabs",
        Command::Wait { .. } => "wait",
        Command::Look => "look",
        Command::Apps => "apps",
        Command::Skill { .. } => "skill",
        Command::Switch { .. } => "switch",
        Command::Start { .. } => "start",
        Command::Close { .. } => "close",
        Command::Zoom { .. } => "zoom",
        Command::Draw(_) => "draw",
        Command::Note { .. } => "note",
        Command::Ask { .. } => "ask",
        Command::Done { .. } => "done",
    }
}

fn skip_queued(round: &mut Round, now: Instant) {
    let items: Vec<_> = round.items.drain(..).collect();
    for item in items {
        if let QueuedItem::Input(input)
        | QueuedItem::Address(input)
        | QueuedItem::App(input)
        | QueuedItem::Draw(input) = item
        {
            // A click may have changed the screen before the scroll reached
            // the front of the queue. The same refusal still applies.
            let outcome = if round.blocks_scroll(&input.command) {
                round.assistant_lines.push(input.command.source());
                CommandOutcome::ScrollBlocked
            } else {
                CommandOutcome::Skipped
            };
            round.records.push(CommandRecord {
                sequence: input.sequence,
                command: input.command,
                outcome,
                started_at: now,
                result_at: now,
            });
        }
    }
}

fn resolve_unfinished(round: &mut Round, now: Instant) {
    if let Some(active) = round.active.take() {
        round.records.push(CommandRecord {
            sequence: active.sequence,
            command: active.command,
            outcome: CommandOutcome::Interrupted,
            started_at: active.started_at,
            result_at: now,
        });
    }
    skip_queued(round, now);
    round.records.sort_by_key(|record| record.sequence);
}

fn cancel_turn_effect(round: &mut Round, effects: &mut Vec<Effect>) {
    if round.turn_cancelled || round.text_done || round.engine_terminal {
        return;
    }
    round.turn_cancelled = true;
    effects.push(Effect::CancelTurn {
        epoch: round.epoch,
        turn: round.turn,
    });
}

fn end_batch(round: &mut Round, now: Instant, effects: &mut Vec<Effect>, notice: &str) {
    round.ignore_rest = true;
    skip_queued(round, now);
    if round.batch_notice.is_none() {
        round.batch_notice = Some(notice.into());
    }
    cancel_turn_effect(round, effects);
}

fn rejection_sentence(reason: &str) -> String {
    if reason.contains("outside the valid range") {
        return format!(
            "The command was not executed: {reason}. Use coordinates inside the picture range."
        );
    }
    match reason {
        "focus_changed" => {
            "The command was not executed because the focused window changed.".into()
        }
        "no_focus" => "The command was not executed because no window had text focus.".into(),
        "invalid_coordinates" => {
            "The command was not executed because its coordinates are outside the desktop.".into()
        }
        "unknown_keysym" => "The command was not executed because it names an unknown key.".into(),
        other => format!("The command was not executed: {other}."),
    }
}

fn add_usage(total: &mut Usage, usage: &Usage) {
    if let Some(input) = usage.input {
        *total.input.get_or_insert(0) += input;
    }
    if let Some(cached) = usage.cached_input {
        *total.cached_input.get_or_insert(0) += cached;
    }
    if let Some(output) = usage.output {
        *total.output.get_or_insert(0) += output;
    }
}

fn union_rect(a: NormalizedRect, b: NormalizedRect) -> NormalizedRect {
    NormalizedRect {
        x1: a.x1.min(b.x1),
        y1: a.y1.min(b.y1),
        x2: a.x2.max(b.x2),
        y2: a.y2.max(b.y2),
    }
}

fn zoom_rect(
    rect: (f64, f64, f64, f64),
    space: CoordinateSpace,
    picture: &Picture,
) -> Result<NormalizedRect, String> {
    let convert = |x: f64, y: f64| -> Result<(u16, u16), String> {
        let (x_range, y_range) = match space {
            CoordinateSpace::Normalized => (1000.0, 1000.0),
            CoordinateSpace::ImagePixels => {
                if picture.image_width == 0 || picture.image_height == 0 {
                    return Err("image size is zero".into());
                }
                (picture.image_width as f64, picture.image_height as f64)
            }
        };
        if !x.is_finite() || !y.is_finite() || x < 0.0 || y < 0.0 {
            return Err("zoom coordinates are outside the valid range".into());
        }
        if x > x_range * 1.01 || y > y_range * 1.01 {
            return Err(format!(
                "zoom coordinates are outside the valid range 0 to {x_range} by 0 to {y_range}"
            ));
        }
        Ok((
            (x.min(x_range) / x_range * 1000.0).round() as u16,
            (y.min(y_range) / y_range * 1000.0).round() as u16,
        ))
    };
    let (x1, y1) = convert(rect.0, rect.1)?;
    let (x2, y2) = convert(rect.2, rect.3)?;
    if x1 >= x2 || y1 >= y2 {
        return Err("zoom area is empty".into());
    }
    Ok(NormalizedRect { x1, y1, x2, y2 })
}

impl CommandSignature {
    fn new(command: &Command, space: CoordinateSpace, picture: &Picture) -> Self {
        let point = |x: f64, y: f64| {
            let (x_range, y_range) = match space {
                CoordinateSpace::Normalized => (1000.0, 1000.0),
                CoordinateSpace::ImagePixels => {
                    (picture.image_width as f64, picture.image_height as f64)
                }
            };
            (
                if x_range > 0.0 {
                    (x / x_range * 1000.0).round() as i64
                } else {
                    0
                },
                if y_range > 0.0 {
                    (y / y_range * 1000.0).round() as i64
                } else {
                    0
                },
            )
        };
        match command {
            Command::Click { x, y, .. } | Command::Move { x, y, .. } => Self {
                kind: command_kind(command).into(),
                points: vec![point(*x, *y)],
                text: None,
                keys: None,
                scroll: None,
            },
            Command::Drag { x1, y1, x2, y2, .. } => Self {
                kind: "drag".into(),
                points: vec![point(*x1, *y1), point(*x2, *y2)],
                text: None,
                keys: None,
                scroll: None,
            },
            Command::Scroll {
                x,
                y,
                direction,
                screens,
                ..
            } => Self {
                kind: "scroll".into(),
                points: vec![point(*x, *y)],
                text: None,
                keys: None,
                scroll: Some((format!("{direction:?}"), (*screens * 1000.0).round() as i64)),
            },
            Command::Type { text } => Self {
                kind: "type".into(),
                points: Vec::new(),
                text: Some(text.clone()),
                keys: None,
                scroll: None,
            },
            Command::Key { keysyms } => Self {
                kind: "key".into(),
                points: Vec::new(),
                text: None,
                keys: Some(keysyms.clone()),
                scroll: None,
            },
            _ => Self {
                kind: command_kind(command).into(),
                points: Vec::new(),
                text: None,
                keys: None,
                scroll: None,
            },
        }
    }

    fn matches(&self, other: &Self) -> bool {
        if self.kind != other.kind
            || self.text != other.text
            || self.keys != other.keys
            || self.scroll != other.scroll
            || self.points.len() != other.points.len()
        {
            return false;
        }
        self.points
            .iter()
            .zip(&other.points)
            .all(|((ax, ay), (bx, by))| (ax - bx).abs() <= 10 && (ay - by).abs() <= 10)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compositor::observer::{ObserverUpdate, SceneState, TextFocus};
    use std::sync::Arc;

    mod firm_scroll;
    mod long_answer;
    mod page_scroll;

    const LEASE: u64 = 77;

    fn picture(frame: u64) -> Picture {
        Picture {
            jpeg: Arc::from(&[1, 2, 3][..]),
            frame,
            width: 1000,
            height: 1000,
            scale: 1.0,
            image_width: 1000,
            image_height: 1000,
            scene: scene(),
        }
    }

    fn scene() -> SceneState {
        SceneState {
            focused_window_title: Some("Window".into()),
            focused_window_key: Some(uuid::Uuid::from_u128(10)),
            window_count: 1,
            text_focus: TextFocus::None,
            cursor_shape: None,
            blank: false,
        }
    }

    fn cursor(shape: &str) -> SceneState {
        SceneState {
            cursor_shape: Some(shape.into()),
            ..scene()
        }
    }

    struct Harness {
        machine: TaskMachine,
        now: Instant,
    }

    impl Harness {
        fn picture(&self) -> TaskPicture {
            // After more work, capture the new source for the next answer.
            // The view still displays the previous answer until the next done.
            if self.machine.done_check.input_since_check {
                return self.machine.last_picture.clone().unwrap();
            }
            self.machine.view(self.now).picture.unwrap()
        }

        fn assert_picture(&self, expected: &TaskPicture) {
            let actual = self.machine.view(self.now).picture.unwrap();
            assert_eq!(actual.number, expected.number);
            assert!(Arc::ptr_eq(&actual.jpeg, &expected.jpeg));
        }

        fn apps() -> Self {
            let mut machine =
                TaskMachine::for_target(1, TaskSettings::default(), target("Mail"), true, 0);
            machine.initial_apps =
                Some("Local apps (* current)\n* \"Mail\" running\n- \"Editor\" stopped".into());
            Self {
                machine,
                now: Instant::now(),
            }
        }

        fn new(settings: TaskSettings) -> Self {
            Self {
                machine: TaskMachine::new(1, settings),
                now: Instant::now(),
            }
        }

        fn input(&mut self, input: Input) -> Vec<Effect> {
            let mut effects = self.machine.handle(input, self.now);
            // The harness's running applications use the lower-case name as their ID.
            if let Some(Effect::CheckNoteReturn { epoch, name, id }) = effects.first() {
                let check = Input::NoteReturnChecked {
                    epoch: *epoch,
                    same_running_app: target(name).app_id() == id,
                };
                effects.extend(self.machine.handle(check, self.now));
            }
            effects
        }

        fn running_apps(&mut self, round: u64, result: Result<RunningApps, String>) -> Vec<Effect> {
            self.input(Input::RunningApps {
                epoch: self.machine.run_epoch,
                round,
                result,
                remaining: None,
            })
        }

        fn tick(&mut self, ms: u64) -> Vec<Effect> {
            self.now += Duration::from_millis(ms);
            self.input(Input::Tick)
        }

        fn frames(&mut self, ms: u64, count: u64) -> Vec<Effect> {
            self.now += Duration::from_millis(ms);
            self.input(Input::Port(AgentPortEvent::Changed(ObserverUpdate {
                frame: self.machine.latest_frame + count,
                scene: SceneState {
                    focused_window_title: self.machine.latest_title.clone(),
                    ..scene()
                },
                ..ObserverUpdate::default()
            })))
        }

        fn loading_for(&mut self, seconds: u64) -> Vec<Effect> {
            (0..2 * seconds)
                .flat_map(|_| self.frames(500, 10))
                .collect()
        }

        fn start_task(&mut self) -> Vec<Effect> {
            self.start_task_with_apps(None)
        }

        fn start_task_with_apps(
            &mut self,
            running_apps: Option<Result<RunningApps, String>>,
        ) -> Vec<Effect> {
            let effects = self.input(Input::Start {
                text: "fill the form".into(),
            });
            assert!(effects
                .iter()
                .any(|effect| matches!(effect, Effect::Acquire { epoch: 1 })));
            let effects = self.input(Input::Acquire {
                epoch: 1,
                result: AcquireInput::Acquired { lease: LEASE },
            });
            assert!(effects
                .iter()
                .any(|effect| matches!(effect, Effect::Fetch { round: 1, .. })));
            self.input(Input::Fetch {
                epoch: 1,
                round: 1,
                result: Ok(FetchSuccess {
                    picture: picture(1),
                    zoom: None,
                    running_apps,
                }),
            })
        }

        fn start_round(&mut self, round: u64, frame: u64) -> Vec<Effect> {
            self.round_with_scene(round, frame, scene())
        }

        fn round_with_scene(&mut self, round: u64, frame: u64, scene: SceneState) -> Vec<Effect> {
            self.round_with_scene_apps(round, frame, scene, None)
        }

        fn round_with_apps(
            &mut self,
            round: u64,
            frame: u64,
            running_apps: Option<Result<RunningApps, String>>,
        ) -> Vec<Effect> {
            self.round_with_scene_apps(round, frame, scene(), running_apps)
        }

        fn round_with_scene_apps(
            &mut self,
            round: u64,
            frame: u64,
            scene: SceneState,
            running_apps: Option<Result<RunningApps, String>>,
        ) -> Vec<Effect> {
            self.round_with_picture(
                round,
                Picture {
                    scene,
                    ..picture(frame)
                },
                running_apps,
            )
        }

        fn round_with_picture(
            &mut self,
            round: u64,
            picture: Picture,
            running_apps: Option<Result<RunningApps, String>>,
        ) -> Vec<Effect> {
            if self.machine.phase == Phase::Preflight
                && self.machine.lease.is_none()
                && self.machine.preflight.as_ref().is_some_and(|preflight| {
                    matches!(
                        preflight.stage,
                        PreflightStage::Acquire | PreflightStage::AcquireWait
                    )
                })
            {
                let epoch = self.machine.run_epoch;
                self.input(Input::Acquire {
                    epoch,
                    result: AcquireInput::Acquired { lease: LEASE },
                });
            }
            if self
                .machine
                .preflight
                .as_ref()
                .is_some_and(|p| p.prepared.is_none())
            {
                if let Some(prepare) = self.machine.prepare_picture() {
                    prepare(picture.clone());
                }
            }
            let epoch = self.machine.run_epoch;
            self.input(Input::Fetch {
                epoch,
                round,
                result: Ok(FetchSuccess {
                    picture,
                    zoom: None,
                    running_apps,
                }),
            })
        }

        fn text(&mut self, turn: u64, text: &str) -> Vec<Effect> {
            self.input(Input::Engine {
                epoch: self.machine.run_epoch,
                turn,
                event: EngineEvent::Text(text.into()),
                timing: TurnTiming::default(),
            })
        }

        fn text_done(&mut self, turn: u64, truncated: bool) -> Vec<Effect> {
            self.input(Input::Engine {
                epoch: self.machine.run_epoch,
                turn,
                event: EngineEvent::TextDone { truncated },
                timing: TurnTiming::default(),
            })
        }

        // A shortcut can be followed by a streamed answer. End the stream
        // explicitly when the test supplies the whole reply.
        fn reply(&mut self, turn: u64, text: &str) -> Vec<Effect> {
            let mut effects = self.text(turn, text);
            effects.extend(self.text_done(turn, false));
            effects
        }

        fn ended(&mut self, turn: u64, input: u64, output: u64) -> Vec<Effect> {
            self.input(Input::Engine {
                epoch: self.machine.run_epoch,
                turn,
                event: EngineEvent::Ended {
                    usage: Usage {
                        input: Some(input),
                        cached_input: None,
                        output: Some(output),
                    },
                },
                timing: TurnTiming::default(),
            })
        }

        fn result(&mut self, command: u64, result: ActionResult) -> Vec<Effect> {
            self.input(Input::Port(AgentPortEvent::Result { command, result }))
        }

        fn change(
            &mut self,
            frame: u64,
            change_at: Instant,
            small: bool,
            share: f32,
        ) -> Vec<Effect> {
            self.input(Input::Port(AgentPortEvent::Changed(ObserverUpdate {
                frame,
                width: 1000,
                height: 1000,
                scene: scene(),
                last_change_at: Some(change_at),
                last_click_reaction_at: Some(change_at),
                last_click_effect_at: (!small).then_some(change_at),
                last_change_small: small,
                last_change_share: share,
                changed_since_fetch: None,
            })))
        }

        fn change_with_scene(
            &mut self,
            frame: u64,
            change_at: Instant,
            share: f32,
            scene: SceneState,
        ) -> Vec<Effect> {
            self.input(Input::Port(AgentPortEvent::Changed(ObserverUpdate {
                frame,
                width: 1000,
                height: 1000,
                scene,
                last_change_at: Some(change_at),
                last_click_reaction_at: Some(change_at),
                last_click_effect_at: Some(change_at),
                last_change_small: false,
                last_change_share: share,
                changed_since_fetch: None,
            })))
        }
    }

    fn act_commands(effects: &[Effect]) -> Vec<u64> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Act { command, .. } => Some(*command),
                _ => None,
            })
            .collect()
    }

    fn has_cancel(effects: &[Effect], turn: u64) -> bool {
        effects.iter().any(|effect| {
            matches!(effect, Effect::CancelTurn { turn: cancelled, .. } if *cancelled == turn)
        })
    }

    fn has_start_turn(effects: &[Effect], turn: u64) -> bool {
        effects.iter().any(
            |effect| matches!(effect, Effect::StartTurn { turn: started, .. } if *started == turn),
        )
    }

    fn view(effects: &[Effect]) -> Option<&TaskView> {
        effects.iter().find_map(|effect| match effect {
            Effect::PublishView(view) => Some(view),
            _ => None,
        })
    }

    fn saved(effects: &[Effect]) -> Option<&TaskRecord> {
        effects.iter().find_map(|effect| match effect {
            Effect::Save(record) => Some(record.as_ref()),
            _ => None,
        })
    }

    #[test]
    fn only_the_model_sees_dates_on_start_correction_and_resume() {
        for (paused, say) in [(false, true), (true, true), (true, false)] {
            let mut h = Harness::new(TaskSettings::default());
            h.machine.started_at_ms = 1_798_741_500_000 - 11 * 60_000;
            h.machine.set_utc_offset(Some(345));
            h.machine
                .follow_up(42, Some("Earlier tasks: read it".into()), BTreeMap::new());
            h.input(Input::Start {
                text: "Open Mail".into(),
            });
            let first = request_text(&h.start_round(1, 1));
            let prefix = "Earlier tasks: read it\n\nCurrent request:\nOpen Mail\n\n[asked on Thursday 2026-12-31 at 23:59, UTC+05:45]";
            assert!(first.starts_with(prefix));
            assert!(asks_to_open(&h.machine.request_text));
            for round in 2..=4 {
                if paused {
                    h.input(Input::Pause);
                }
                h.now += Duration::from_secs(30);
                h.input(if say {
                    Input::Say {
                        text: "continue".into(),
                    }
                } else {
                    Input::Resume
                });
                let text = request_text(&h.start_round(round, round));
                assert!(text.starts_with(prefix));
                assert_eq!(text.matches("[now ").count(), usize::from(round >= 3));
                if round >= 3 {
                    assert!(text.contains("[now Friday 2027-01-01, 00:00, UTC+05:45]"));
                }
            }
            let requests = current_requests(&h.machine.request_text, &h.machine.context.history)
                .collect::<Vec<_>>();
            let corrections = if say { vec!["continue"; 3] } else { vec![] };
            assert_eq!(requests[0], "Open Mail");
            assert_eq!(requests[1..], corrections);
            let view = h.machine.view(h.now);
            assert_eq!(view.request, "Open Mail");
            assert_eq!(view.corrections, corrections);
            let end = h.input(Input::Stop);
            let record = saved(&end).unwrap();
            assert_eq!(record.corrections, corrections);
            let later =
                crate::agent::conversation::context(std::slice::from_ref(record), Some(0)).unwrap();
            assert!(later.contains("(asked on Thursday 2026-12-31 at 23:59):"));
            for text in [
                serde_json::to_string(record).unwrap(),
                serde_json::to_string(&view).unwrap(),
                later,
            ] {
                assert!(!text.contains("UTC+05:45"));
            }
        }
    }

    #[test]
    fn relative_days_belong_only_to_the_current_message() {
        let mut h = Harness::new(TaskSettings::default());
        h.machine.started_at_ms = 1_798_579_020_000;
        h.machine.set_utc_offset(Some(480));
        h.machine.follow_up(
            42,
            Some("Earlier tasks: 今天、昨天、前天".into()),
            BTreeMap::new(),
        );
        h.input(Input::Start {
            text: "明天天气如何？".into(),
        });
        let prefix = "Earlier tasks: 今天、昨天、前天\n\nCurrent request:\n明天天气如何？\n\n\
            [asked on Wednesday 2026-12-30 at 05:17, UTC+08:00; \"明天\" is Thursday 2026-12-31, \
            even if a page gives that name to another date]";
        assert!(request_text(&h.start_round(1, 1)).starts_with(prefix));
        h.now += Duration::from_secs(60);
        h.input(Input::Say {
            text: "那后天呢？".into(),
        });
        let second = request_text(&h.start_round(2, 2));
        assert!(second.starts_with(prefix));
        assert!(second.contains(
            "那后天呢？\n\n[now Wednesday 2026-12-30, 05:18, UTC+08:00; \"后天\" is Friday 2027-01-01, \
             even if a page gives that name to another date]"
        ));
        assert_eq!(h.machine.view(h.now).corrections, ["那后天呢？"]);
    }

    #[test]
    fn queued_correction_keeps_its_date_across_midnight_and_restart() {
        let mut h = Harness::new(TaskSettings {
            running_limit: Duration::from_secs(24 * 3600),
            ..TaskSettings::default()
        });
        h.machine.started_at_ms = 1_798_549_500_000;
        h.machine.set_utc_offset(Some(480));
        h.start_task();
        h.text(1, "click 300 200\n");
        h.now += Duration::from_secs(11 * 3600 + 7 * 60);
        let effects = h.input(Input::Say {
            text: "try again tomorrow".into(),
        });
        let bytes = serde_json::to_vec(saved(&effects).unwrap()).unwrap();
        let mut record: TaskRecord = serde_json::from_slice(&bytes).unwrap();
        h.now += Duration::from_secs(120);
        h.result(1, ActionResult::Ok);
        let stamp = "try again tomorrow\n\n[now Wednesday 2026-12-30, 08:12, UTC+08:00; \
            \"tomorrow\" is Thursday 2026-12-31, even if a page gives that name to another date]";
        assert!(request_text(&h.start_round(2, 2)).contains(stamp));
        record.restart();
        assert_eq!(record.view.corrections, ["try again tomorrow"]);
        h.machine = TaskMachine::restore(
            record,
            h.machine.settings.clone(),
            false,
            h.now,
            h.machine.timestamp_ms(h.now),
        )
        .unwrap();
        h.input(Input::Resume);
        let text = request_text(&h.start_round(2, 3));
        assert!(text.contains(stamp));
        assert_eq!(text.matches("[now ").count(), 1);
    }

    #[test]
    fn tasks_saved_before_dates_still_resume_with_a_current_date() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let mut old = serde_json::to_value(h.machine.record(h.now)).unwrap();
        old["continuation"]["history"] = serde_json::json!({
            "entries": [{"UserText":"fill the form"}, {"UserText":"blue"}], "notes":[]
        });
        let mut record: TaskRecord = serde_json::from_value(old).unwrap();
        record.restart();
        h.machine =
            TaskMachine::restore(record, TaskSettings::default(), false, h.now, 1000).unwrap();
        h.input(Input::Resume);
        let text = request_text(&h.start_round(2, 2));
        assert!(text.contains("fill the form\nblue\n[now "));
        assert_eq!(h.machine.view(h.now).corrections, ["blue"]);
    }

    #[test]
    fn running_apps_skip_the_full_list_round_and_survive_query_failure() {
        let names = || RunningApps {
            others: vec!["\"Editor\"".to_string()],
            current_running: true,
            ..Default::default()
        };
        let line = "Other running apps: \"Editor\". They are separate applications; switch \"name\" opens one.";
        let mut h = Harness::apps();
        let first = h.start_task_with_apps(Some(Ok(names())));
        assert!(!request_text(&first).contains("Other running apps"));

        h.text(1, "look\n");
        let second = h.round_with_apps(2, 2, Some(Ok(names())));
        assert!(request_text(&second).contains(line));
        h.text(2, "look\n");
        let third = h.round_with_apps(3, 3, Some(Err("store failed".into())));
        assert!(request_text(&third).contains(line));
        h.text(3, "look\n");
        let fourth = h.round_with_apps(4, 4, Some(Ok(RunningApps::default())));
        assert!(!request_text(&fourth).contains("Other running apps"));
    }

    #[test]
    fn running_apps_need_app_commands_and_blank_rounds_query_them() {
        let mut h = Harness::new(TaskSettings::default());
        let first = h.start_task_with_apps(Some(Ok(RunningApps {
            others: vec!["\"Editor\"".to_string()],
            ..Default::default()
        })));
        assert!(!request_text(&first).contains("Other running apps"));

        let mut h = Harness::apps();
        h.start_task();
        h.machine.missing = true;
        h.text(1, "look\n");
        let effects = h.input(Input::RunningApps {
            epoch: h.machine.run_epoch,
            round: 2,
            result: Ok(RunningApps {
                others: vec!["\"Editor\"".to_string()],
                ..Default::default()
            }),
            remaining: None,
        });
        assert!(request_text(&effects).contains("Other running apps: \"Editor\""));
    }

    #[test]
    fn saves_text_first_window_rounds_and_late_usage_but_not_cursor_or_timing() {
        let mut h = Harness::new(TaskSettings::default());
        let start = h.input(Input::Start { text: "go".into() });
        assert_eq!(saved(&start).unwrap().view, *view(&start).unwrap());
        let first = h.start_round(1, 1);
        assert!(saved(&first).is_some());
        let preview = h.text(1, "click 100 200 ");
        assert!(preview
            .iter()
            .any(|e| matches!(e, Effect::PublishCursor { .. })));
        assert!(saved(&preview).is_none());
        h.text(1, "\"button\"\n");
        h.text_done(1, false);
        h.result(1, ActionResult::Ok);
        let timing = h.change(2, h.now, false, 0.1);
        assert!(view(&timing).unwrap().last_round.next_change.is_some());
        assert!(saved(&timing).is_none());
        let round = h.tick(80);
        assert_eq!(saved(&round).unwrap().view.step_count(), 1);
        assert!(saved(&h.start_round(2, 2)).is_none());
        h.text(2, "key a\n");
        let usage = h.ended(2, 10, 2);
        assert_eq!(saved(&usage).unwrap().view.usage.input, Some(10));
        let correction = h.input(Input::Say {
            text: "corrected".into(),
        });
        let record = saved(&correction).unwrap();
        assert!(serde_json::to_string(record).unwrap().contains("corrected"));
        let pause = h.input(Input::Pause);
        assert_eq!(saved(&pause).unwrap().view.state, TaskState::Paused);
        assert!(saved(&h.input(Input::Pause)).is_none());
        let resume = h.input(Input::Resume);
        assert_eq!(saved(&resume).unwrap().view.state, TaskState::Running);
        h.start_round(3, 3);
        let done = h.text(3, "done \"finished\"\n");
        let ended = saved(&done).unwrap();
        assert!(ended.continuation.is_none());
        assert_eq!(ended.view.ended_at, Some(80));
        h.tick(100);
        let late = h.ended(3, 12, 4);
        let last = saved(&late).unwrap();
        assert_eq!(last.view.usage.input, Some(22));
        assert_eq!(last.view.ended_at, ended.view.ended_at);
        assert!(last.continuation.is_none());
    }

    #[test]
    fn running_and_all_pauses_restore_idle_with_progress_and_remaining_quota() {
        for reason in [
            None,
            Some(PauseReason::Takeover),
            Some(PauseReason::User),
            Some(PauseReason::Question),
            Some(PauseReason::Limit),
            Some(PauseReason::Stuck),
            Some(PauseReason::Error),
            Some(PauseReason::Restarted),
        ] {
            let mut h = Harness::apps();
            h.start_task();
            h.tick(500);
            h.text(1, "look\n");
            h.ended(1, 10, 3);
            if let Some(reason) = reason {
                h.machine
                    .pause(reason, "continue?".into(), h.now, &mut Vec::new());
            }
            let mut record = h.machine.record(h.now);
            record.restart();
            h.now += Duration::from_secs(100);
            h.machine = TaskMachine::restore(
                record,
                TaskSettings {
                    step_limit: 2,
                    ..TaskSettings::default()
                },
                true,
                h.now,
                100500,
            )
            .unwrap();
            assert!(h.machine.next_deadline().is_none());
            assert!(h.tick(100).is_empty());
            let paused = h.machine.view(h.now);
            assert_eq!(paused.state, TaskState::Paused);
            assert_eq!(paused.reason, Some(PauseReason::Restarted));
            assert_eq!(paused.target, target("Mail"));
            assert_eq!(
                paused.question.is_some(),
                reason == Some(PauseReason::Question)
            );
            assert_eq!(paused.usage.input, Some(10));
            assert_eq!(paused.elapsed_running, 0.5);
            assert_eq!(paused.steps.len(), 1);
            let resume = h.input(Input::Resume);
            assert!(matches!(resume[0], Effect::Acquire { .. }));
            let request = h.start_round(3, 9);
            assert!(request_text(&request).contains(RESTART_NOTICE));
            h.text(2, "look\n");
            assert_eq!(h.machine.steps[1].number, 2);
            assert_eq!(h.machine.steps[1].time_offset, 100.6);
            assert_eq!(
                h.machine.state == TaskState::Running,
                reason == Some(PauseReason::Limit)
            );
        }
    }

    fn target(name: &str) -> Target {
        Target::App {
            id: name.to_lowercase(),
            name: name.into(),
        }
    }

    fn connected(epoch: u64, name: &str, wait_for_window: bool) -> Input {
        Input::Retargeted {
            epoch,
            result: Ok(Some(Retarget {
                target: target(name),
                wait_for_window,
                skills: Default::default(),
            })),
        }
    }

    fn apps_in(name: &str) -> Harness {
        let mut machine =
            TaskMachine::for_target(1, TaskSettings::default(), target(name), true, 0);
        machine.initial_apps = Some(format!(
            "Local apps (* current)\n* {name:?} running\n- \"Editor\" stopped"
        ));
        Harness {
            machine,
            now: Instant::now(),
        }
    }

    fn connect_switch(h: &mut Harness, turn: u64, reply: &str, app: &str) {
        let effects = h.text(turn, reply);
        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                Effect::Retarget { name, .. } if name == app
            )),
            "switch to {app} was not sent"
        );
        h.input(connected(h.machine.run_epoch, app, false));
    }

    fn in_claims_after_order_note() -> Harness {
        let mut h = apps_in("Postroom");
        h.start_task();
        connect_switch(
            &mut h,
            1,
            "note \"order FS-294806\"\nswitch Claims\n",
            "Claims",
        );
        h.start_round(2, 2);
        h
    }

    fn refuse_first_return(h: &mut Harness, turn: u64) {
        let effects = h.text(turn, "switch Postroom\n");
        assert!(!effects.iter().any(|e| matches!(e, Effect::Retarget { .. })));
        assert_eq!(
            h.machine.steps.last().unwrap().result,
            StepResult::Rejected(FIRST_NOTE_RETURN_REFUSAL.into())
        );
        let text = request_text(&h.start_round(turn + 1, turn + 1));
        assert!(text.contains(FIRST_NOTE_RETURN_REFUSAL));
    }

    fn after_first_return() -> Harness {
        let mut h = in_claims_after_order_note();
        refuse_first_return(&mut h, 2);
        connect_switch(&mut h, 3, "switch Postroom\n", "Postroom");
        h.start_round(4, 4);
        h
    }

    fn back_in_claims_after_return() -> Harness {
        let mut h = after_first_return();
        connect_switch(&mut h, 4, "switch Claims\n", "Claims");
        h.start_round(5, 5);
        h
    }

    fn after_notes_in_both_apps() -> Harness {
        let mut h = in_claims_after_order_note();
        connect_switch(
            &mut h,
            2,
            "note \"The form is empty\"\nswitch Postroom\n",
            "Postroom",
        );
        h
    }

    fn returning_for_close(epoch: u64) -> Input {
        Input::ReturningForClose {
            epoch,
            replacement: Retarget {
                target: target("Mail"),
                wait_for_window: false,
                skills: Default::default(),
            },
            app: CloseApp {
                id: "editor".into(),
                generation: "started".into(),
            },
        }
    }

    fn request(effects: &[Effect]) -> &super::super::engine::TurnRequest {
        effects
            .iter()
            .find_map(|effect| match effect {
                Effect::StartTurn { request, .. } => Some(request),
                _ => None,
            })
            .expect("missing model turn")
    }

    #[test]
    fn draw_waits_for_input_and_skips_changed_pictures_and_abandoned_batches() {
        for change in [None, Some(0.01), Some(0.6)] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            let effects = h.text(1, "click 50 50\ndraw arrow 1 2 3 4\n");
            assert_eq!(act_commands(&effects), [1]);
            assert!(!effects.iter().any(|e| matches!(e, Effect::Annotate(_))));
            h.text_done(1, false);
            let effects = h.result(1, ActionResult::Ok);
            assert!(!effects.iter().any(|e| matches!(e, Effect::Annotate(_))));
            if let Some(share) = change {
                let effects = h.change(2, h.now, true, share);
                assert!(!effects.iter().any(|e| matches!(e, Effect::Annotate(_))));
            }
            let effects = h.tick(120);
            assert_eq!(
                effects.iter().any(|e| matches!(e, Effect::Annotate(_))),
                change.is_none()
            );
            h.tick(480);
            let text = request_text(&h.start_round(2, 2));
            let result = if change.is_none() { "ok" } else { "skipped" };
            assert!(
                text.contains(&format!("draw arrow 1 2 3 4 -> {result}")),
                "{text}"
            );
        }
    }

    #[test]
    fn drawing_clears_before_input_and_before_leaving_its_target() {
        let mut h = Harness::apps();
        h.machine.settings.mode = TaskMode::Careful;
        h.start_task();
        let effects = h.text(1, "draw circle 100 100 20\ndraw text 20 30 abc\nkey a\n");
        assert!(matches!(&effects[..], [
            Effect::Annotate(_), Effect::Annotate(_),
            Effect::Annotate(clear), Effect::Act { command: 1, .. }, ..
        ] if clear.drawing == Drawing::clear()));
        h.result(1, ActionResult::Ok);
        h.tick(120);
        h.text(1, "draw text 50 60 label\nswitch Editor\n");
        let effects = h.input(connected(1, "Editor", false));
        assert!(effects.iter().any(|e| matches!(e, Effect::Annotate(clear)
            if clear.drawing == Drawing::clear() && clear.target == target("Mail"))));
        assert_eq!(h.machine.target, target("Editor"));
    }

    #[test]
    fn draw_rejection_ends_the_batch_and_reports_the_coordinate() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let effects = h.text(1, "draw box 100 200 400 1200\nkey a\n");
        assert!(!effects
            .iter()
            .any(|e| matches!(e, Effect::Act { .. } | Effect::Annotate(_))));
        assert_eq!(h.machine.steps[0].kind, "draw");
        assert!(matches!(h.machine.steps[0].result, StepResult::Rejected(_)));
        let text = request_text(&h.start_round(2, 1));
        assert!(text.contains("rejected: y coordinate 1200 is outside the valid range"));
        assert!(text.contains("key a -> skipped"));
    }

    #[test]
    fn draw_neither_uses_the_input_port_nor_overrides_takeover() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.change(2, h.now, false, 0.01);
        let effects = h.text(1, "draw text 20 30 next\nwait 500\ndraw clear\n");
        assert!(matches!(
            effects.as_slice(),
            [Effect::Annotate(_), Effect::PublishView(_)]
        ));
        assert_eq!(h.machine.lease, Some(LEASE));
        assert_eq!(h.machine.next_command, 1);
        h.input(Input::Port(AgentPortEvent::Preempted {
            lease: LEASE,
            command: None,
            escape: false,
        }));
        assert!(!h.tick(500).iter().any(|e| matches!(e, Effect::Annotate(_))));
        assert!(h.text(1, "draw text 1 2 late\n").is_empty());
        assert_eq!(h.machine.reason, Some(PauseReason::Takeover));
    }

    #[test]
    fn drawing_alone_counts_steps_without_settling_warns_then_pauses() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for turn in 1..=10 {
            if turn == 2 {
                h.text(turn, "note a fact\n");
            }
            h.text(turn, "draw text 10 10 here\ndraw clear\n");
            let effects = h.text_done(turn, false);
            assert_eq!(h.machine.steps.len(), 2 * turn as usize);
            assert!(h
                .machine
                .steps
                .iter()
                .all(|step| step.kind == "draw" && step.result == StepResult::Ok));
            if turn < 10 {
                assert!(effects.iter().any(|e| matches!(e, Effect::Fetch { .. })));
                let text = request_text(&h.start_round(turn + 1, 1));
                assert!(text.contains("draw text 10 10 \"here\" -> ok"));
                assert_eq!(text.contains(DRAWING_NOTICE), turn >= 4);
                assert!(!text.contains(NO_COMMAND_NOTICE));
            }
        }
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    }

    #[test]
    fn waiting_between_marks_allows_a_long_presentation() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for turn in 1..=9 {
            h.text(turn, "draw circle 100 200 30\nwait 500\n");
            h.text_done(turn, false);
            h.tick(500);
            let next = h.start_round(turn + 1, 1);
            assert!(has_start_turn(&next, turn + 1));
            assert!(!request_text(&next).contains(DRAWING_NOTICE));
        }
        h.text(10, "done \"All steps shown\"\n");
        assert_eq!(h.machine.state, TaskState::Done);
    }

    #[test]
    fn ineffective_invoice_clicks_then_eight_lists_pause_without_repeating_the_hint() {
        let mut h = Harness::apps();
        h.start_task();
        for (turn, reply) in (1..).zip([
            "click 891 285 \"逾期9天\"\nlook\nlook\n",
            "click 355 285 \"发票 INV-713\"\nlook",
            "click 895 285 \"逾期9天\"\nlook",
            "click 355 395 \"发票 INV-718\"\nlook",
        ]) {
            h.text(turn, reply);
            h.text_done(turn, false);
            h.result(turn, ActionResult::Ok);
            h.tick(400);
            let text = request_text(&h.round_with_scene(turn + 1, 1, cursor("pointer")));
            assert_eq!(text.contains("changed nothing on the screen"), turn == 4);
            if turn == 4 {
                assert!(text.contains("use apps, then switch"));
                assert!(text.contains("done") && text.contains("ask"));
            }
        }
        for turn in 5..=12 {
            h.text(turn, "apps\napps\nswitch \"Chrome\"\nlook\n");
            h.input(Input::Listed {
                epoch: h.machine.run_epoch,
                result: Ok("Mail running".into()),
            });
            if turn < 12 {
                let next = h.start_round(turn + 1, 1);
                assert!(has_start_turn(&next, turn + 1));
                let text = request_text(&next);
                assert!(!text.contains("changed nothing on the screen"));
                assert!(!text.contains("use apps, then switch"));
                assert_eq!(
                    text.contains("already have the application list"),
                    turn >= 6
                );
                if turn >= 6 {
                    assert!(text.contains("in \"Mail\"") && text.contains("Act in this picture"));
                    assert!(text.contains("done") && text.contains("ask"));
                }
            }
        }
        assert_eq!(h.machine.steps.len(), 12);
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    }

    #[test]
    fn listing_and_reselecting_the_current_app_count_together() {
        let mut h = Harness::apps();
        h.start_task();
        for turn in 1..=8 {
            if turn % 3 == 1 {
                h.text(turn, "note \"check\"\nwait 500\napps\nlook\n");
                h.tick(500);
                h.input(Input::Listed {
                    epoch: h.machine.run_epoch,
                    result: Ok("Mail running".into()),
                });
            } else {
                h.text(
                    turn,
                    if turn % 3 == 2 {
                        "switch Mail\n"
                    } else {
                        "start Mail\n"
                    },
                );
                h.input(Input::Retargeted {
                    epoch: h.machine.run_epoch,
                    result: Ok(None),
                });
            }
            if turn < 8 {
                let text = request_text(&h.start_round(turn + 1, 1));
                assert_eq!(
                    text.contains("already have the application list"),
                    turn >= 2
                );
            }
        }
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    }

    #[test]
    fn listing_between_failed_switches_does_not_reset_the_count() {
        let mut h = Harness::apps();
        h.start_task();
        for turn in 1..=8 {
            let epoch = h.machine.run_epoch;
            if turn % 2 == 1 {
                h.text(turn, "apps\n");
                h.input(Input::Listed {
                    epoch,
                    result: Ok("Mail running".into()),
                });
            } else {
                h.text(turn, "switch Nowhere\n");
                h.input(Input::Retargeted {
                    epoch,
                    result: Err("no such application".into()),
                });
            }
            if turn < 8 {
                h.start_round(turn + 1, 1);
            }
        }
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    }

    #[test]
    fn work_or_user_intervention_breaks_a_run_of_app_lists() {
        let mut h = Harness::apps();
        h.start_task();
        for turn in 1..=11 {
            match turn {
                2 => {
                    h.text(turn, "key a\napps\n");
                    h.result(1, ActionResult::Ok);
                    h.tick(120);
                    h.change(2, h.now, false, 0.1);
                    h.input(Input::Listed {
                        epoch: h.machine.run_epoch,
                        result: Ok("Mail running".into()),
                    });
                    h.tick(400);
                }
                4 => {
                    h.text(turn, "start Editor\n");
                    h.input(connected(h.machine.run_epoch, "Editor", true));
                }
                6 => {
                    h.text(turn, "switch Mail\n");
                    h.input(connected(h.machine.run_epoch, "Mail", false));
                }
                8 => {
                    h.input(Input::Say {
                        text: "check again".into(),
                    });
                }
                10 => {
                    h.input(Input::Pause);
                    h.input(Input::Resume);
                }
                _ => {
                    h.text(turn, "apps\n");
                    h.input(Input::Listed {
                        epoch: h.machine.run_epoch,
                        result: Ok("Mail and Editor".into()),
                    });
                }
            }
            let next = h.start_round(turn + 1, turn + 1);
            assert!(has_start_turn(&next, turn + 1));
            assert!(!request_text(&next).contains("already have the application list"));
        }
        h.text(12, "done \"Finished\"\n");
        assert_eq!(h.machine.state, TaskState::Done);
    }

    #[test]
    fn app_commands_are_conditional_and_listing_waits_for_the_batch() {
        let mut plain = Harness::new(TaskSettings::default());
        assert!(!request(&plain.start_task()).instructions.contains("apps"));
        assert_eq!(
            act_commands(&plain.text(1, "apps\nswitch Mail\nstart Editor\nclose Editor\nkey a\n")),
            [1]
        );

        let mut h = Harness::apps();
        let first = h.start_task();
        assert!(request_text(&first).contains("* \"Mail\" running"));
        let instructions = &request(&first).instructions;
        assert!(instructions.contains("apps lists"));
        assert!(instructions.contains("close \"name or id\""));
        assert!(!instructions.contains("If the request says to do something in"));
        assert!(!instructions.contains("does not name an app."));
        assert!(!instructions.contains("Switch away"));
        assert!(!instructions.contains("Mail"));
        let effects = h.text(1, "click 100 200\napps\nstart Editor\nnote \"later\"\n");
        assert_eq!(act_commands(&effects), [1]);
        assert!(!effects.iter().any(|e| matches!(e, Effect::List { .. })));
        h.result(1, ActionResult::Ok);
        let effects = h.tick(120);
        let epoch = h.machine.run_epoch;
        assert!(
            matches!(&effects[..], [Effect::List { epoch: e }, Effect::PublishView(_)] if *e == epoch)
        );
        assert_eq!(
            view(&effects).unwrap().activity.as_ref().unwrap().kind,
            ActivityKind::App
        );
        h.input(Input::Listed {
            epoch,
            result: Ok("Editor running".into()),
        });
        assert_eq!(h.machine.steps.len(), 2);
        assert_eq!(h.machine.steps[1].text, "apps");
        assert_eq!(h.machine.steps[1].result, StepResult::Ok);
        h.tick(280);
        let next = h.start_round(2, 2);
        assert_eq!(&request(&next).instructions, instructions);
        let text = request_text(&next);
        assert!(text.contains("apps -> Editor running"));
        assert!(!text.contains("Local apps") && !text.contains("later"));
    }

    #[test]
    fn skill_ends_the_batch_without_input_or_idle_notices() {
        let mut h = Harness::apps();
        let skill = crate::apps::skills::Skill {
            body: "Detailed instructions. ".repeat(110),
            description: "Send a letter".into(),
            files: BTreeMap::from([(
                "references/sign.md".into(),
                "## Finish\n- **Sign** here".into(),
            )]),
        };
        h.machine
            .set_skills(BTreeMap::from([("send".into(), skill)]));
        let first = h.start_task();
        assert!(request(&first)
            .instructions
            .contains("- send: Send a letter"));
        for (turn, path) in [
            "send",
            "send/references/sign.md",
            "unknown",
            "send/../other",
            "send",
            "send",
            "send",
            "send",
        ]
        .into_iter()
        .enumerate()
        {
            let turn = turn as u64 + 1;
            let effects = h.text(turn, &format!("skill \"{path}\"\nkey a\n"));
            assert!(act_commands(&effects).is_empty());
            assert_eq!(
                effects
                    .iter()
                    .filter(|e| matches!(e, Effect::Fetch { .. }))
                    .count(),
                1
            );
            assert_eq!(h.machine.steps.len(), turn as usize);
            let step = h.machine.steps.last().unwrap();
            assert_eq!(step.kind, "skill");
            if turn == 3 {
                assert!(
                    matches!(&step.result, StepResult::Rejected(reason) if reason.contains("Valid names: send"))
                );
            } else if turn == 4 {
                assert!(matches!(&step.result, StepResult::Rejected(_)));
            } else {
                assert_eq!(step.result, StepResult::Ok);
            }
            let effects = h.start_round(turn + 1, 1);
            let instructions = &request(&effects).instructions;
            assert!(instructions.contains("Detailed instructions."));
            assert!(!instructions.contains("More skills for"));
            assert_eq!(
                instructions.matches("Finish: Sign here").count(),
                usize::from(turn >= 2)
            );
            let text = request_text(&effects);
            assert_eq!(text.contains("already shown above"), turn >= 5);
            assert!(
                !text.contains("No change was visible")
                    && !text.contains("already have the application list")
            );
            assert_eq!(h.machine.repetition.ineffective, 0);
            assert_eq!(h.machine.repetition.count, 0);
        }
    }

    #[test]
    fn switch_orders_effects_keeps_notes_and_forgets_the_old_scene() {
        let mut h = Harness::apps();
        let first = h.start_task();
        h.reply(1, "note \"order 42\"\nzoom 0 0 500 500\n");
        h.start_round(2, 99);
        h.change_with_scene(100, h.now, 0.1, cursor("zoom-in"));
        let effects = h.text(2, "key a\nswitch Editor\ndone \"too early\"\n");
        assert_eq!(act_commands(&effects), [1]);
        h.result(1, ActionResult::Ok);
        let effects = h.tick(120);
        let epoch = h.machine.run_epoch;
        assert!(
            matches!(&effects[..], [Effect::Retarget { name, .. }, Effect::PublishView(_)] if name == "Editor")
        );
        assert_eq!(h.machine.lease, Some(LEASE));
        assert!(h.text(2, "click 2 3 ").is_empty());
        let effects = h.input(connected(epoch, "Editor", false));
        assert_eq!(saved(&effects).unwrap().view.target, target("Editor"));
        assert!(matches!(
            &effects[..],
            [
                Effect::Release { lease: LEASE },
                Effect::ReplacePort { .. },
                Effect::Acquire { .. },
                Effect::Save(_),
                Effect::PublishView(_)
            ]
        ));
        assert_eq!(h.machine.steps.len(), 3);
        assert_eq!(h.machine.steps[2].text, "switch \"Editor\"");
        assert_eq!(h.machine.latest_frame, 0);
        assert_eq!(h.machine.latest_focus, None);
        assert_eq!(h.machine.latest_windows, 0);
        assert_eq!(h.machine.last_change_at, None);
        assert_eq!(h.machine.latest_cursor_shape, None);
        assert_eq!(h.machine.last_click_reaction_at, None);
        assert_eq!(h.machine.last_click_effect_at, None);
        assert_eq!(h.machine.last_non_small_change_at, None);
        assert!(h.machine.settle_since.is_none() && h.machine.round.is_none());
        assert!(h
            .input(Input::Fetch {
                epoch: 1,
                round: 2,
                result: Err("old port".into())
            })
            .is_empty());
        let effects = h.input(Input::Acquire {
            epoch: h.machine.run_epoch,
            result: AcquireInput::Acquired { lease: LEASE },
        });
        assert!(matches!(
            effects[0],
            Effect::Fetch {
                round: 3,
                zoom: None,
                ..
            }
        ));
        let next = h.start_round(3, 1);
        assert_eq!(request(&first).instructions, request(&next).instructions);
        let text = request_text(&next);
        assert!(text.contains("Now operating \"Editor\"") && text.contains("Previous pictures"));
        assert!(!text.contains("Your answer"));
        assert!(text.contains("order 42") && text.contains("key a -> ok"));
        assert!(!text.contains("too early") && !text.contains("Local apps"));
        assert_eq!(h.machine.latest_frame, 1);
        let effects = h.input(Input::Port(AgentPortEvent::LeaseEnded {
            lease: LEASE,
            reason: LeaseEndReason::Expired,
        }));
        assert!(matches!(
            effects[0],
            Effect::CancelTurn { .. } | Effect::Acquire { .. }
        ));
        assert!(effects.iter().any(|e| matches!(e, Effect::Acquire { .. })));
    }

    #[test]
    fn failed_timed_out_or_current_target_keeps_the_port_and_fetches_again() {
        let mut h = Harness::apps();
        h.start_task();
        for turn in 1..=3 {
            let effects = h.text(turn, "start \"Editor\"\nclick 0 0\n");
            h.ended(turn, 5, 1);
            let epoch = h.machine.run_epoch;
            assert!(matches!(effects[0], Effect::Retarget { .. }));
            let effects = match turn {
                1 => h.input(Input::Retargeted {
                    epoch,
                    result: Err("launch failed".into()),
                }),
                2 => {
                    h.now += APP_TIMEOUT;
                    h.input(connected(epoch, "Editor", true))
                }
                _ => h.input(Input::Retargeted {
                    epoch,
                    result: Ok(None),
                }),
            };
            assert!(matches!(
                &effects[..],
                [
                    Effect::Fetch { .. },
                    Effect::Save(_),
                    Effect::PublishView(_)
                ]
            ));
            assert!(h.input(connected(epoch, "Editor", false)).is_empty());
            assert_eq!(h.machine.target, target("Mail"));
            assert_eq!(h.machine.lease, Some(LEASE));
            assert_eq!(h.machine.steps.len(), turn as usize);
            let text = request_text(&h.start_round(turn + 1, 1));
            assert!(text.contains(match turn {
                1 => "rejected: launch failed",
                2 => "rejected: timed out",
                _ => "start \"Editor\" -> ok",
            }));
            assert!(!text.contains("click 0 0"));
        }
    }

    #[test]
    fn app_waits_obey_controls_and_limits_and_discard_late_answers() {
        for command in ["apps\n", "start Editor\n", "close Editor\n"] {
            for (input, reason) in [
                (Input::Pause, Some(PauseReason::User)),
                (Input::Stop, None),
                (Input::Tick, Some(PauseReason::Limit)),
                (
                    Input::Port(AgentPortEvent::Preempted {
                        lease: LEASE,
                        command: None,
                        escape: false,
                    }),
                    Some(PauseReason::Takeover),
                ),
            ] {
                let mut h = Harness::apps();
                h.start_task();
                h.text(1, command);
                let epoch = h.machine.run_epoch;
                if reason == Some(PauseReason::Limit) {
                    h.machine.settings.running_limit = Duration::from_millis(1);
                    h.now += Duration::from_millis(1);
                }
                let effects = h.input(input);
                assert!(effects
                    .iter()
                    .any(|e| matches!(e, Effect::Release { lease: LEASE })));
                assert_eq!(h.machine.reason, reason);
                assert_eq!(
                    h.machine.state,
                    if reason.is_some() {
                        TaskState::Paused
                    } else {
                        TaskState::Stopped
                    }
                );
                assert_eq!(h.machine.steps[0].result, StepResult::Interrupted);
                assert!(h.input(returning_for_close(epoch)).is_empty());
                assert!(h.input(connected(epoch, "Editor", true)).is_empty());
                assert!(h
                    .input(Input::Listed {
                        epoch,
                        result: Ok("late".into())
                    })
                    .is_empty());
                assert_eq!(h.machine.target, target("Mail"));
            }
            let mut h = Harness::apps();
            h.start_task();
            h.text(1, command);
            let epoch = h.machine.run_epoch;
            let effects = h.input(Input::Say {
                text: "new plan".into(),
            });
            assert!(matches!(effects[0], Effect::Fetch { .. }));
            assert!(request_text(&h.start_round(2, 2)).contains("new plan"));
            h.text(2, command);
            assert!(h.input(returning_for_close(epoch)).is_empty());
            assert!(h.input(connected(epoch, "Editor", true)).is_empty());
            assert!(h
                .input(Input::Listed {
                    epoch,
                    result: Ok("late".into())
                })
                .is_empty());
            assert!(h.machine.waiting_for_app());
            assert_eq!(h.machine.lease, Some(LEASE));
        }
    }

    #[test]
    fn closing_the_current_app_keeps_one_deadline_across_the_return() {
        for connected_in_time in [false, true] {
            let mut h = Harness::apps();
            h.start_task();
            h.text(1, "start Editor\n");
            h.input(connected(h.machine.run_epoch, "Editor", true));
            h.start_round(2, 1);
            h.text(2, "draw circle 20 30 5\nclose Editor\n");
            let epoch = h.machine.run_epoch;
            h.now += APP_TIMEOUT - Duration::from_millis(1);
            if connected_in_time {
                let effects = h.input(returning_for_close(epoch));
                assert!(effects
                    .iter()
                    .any(|effect| matches!(effect, Effect::Annotate(mark)
                    if mark.target == target("Editor") && mark.drawing.shape == Shape::Clear)));
                assert!(h.machine.close_after_switch(h.now).is_some());
            }
            h.now += Duration::from_millis(1);
            assert!(h.machine.close_after_switch(h.now).is_none());
            let result_epoch = h.machine.run_epoch;
            h.input(returning_for_close(epoch));
            assert!(h
                .input(Input::Closed {
                    epoch: result_epoch,
                    result: Ok("editor".into())
                })
                .is_empty());
            assert_eq!(
                h.machine.target,
                target(if connected_in_time { "Mail" } else { "Editor" })
            );
            let text = request_text(&h.start_round(3, 2));
            assert!(text.contains("rejected: timed out"));
            assert_eq!(text.contains("Now operating"), connected_in_time);
            assert!(!text.contains(SWITCHING_NOTICE));
        }
    }

    #[test]
    fn start_waits_for_a_window_but_only_for_fifteen_seconds() {
        for window_appears in [true, false] {
            let mut h = Harness::apps();
            h.start_task();
            h.text(1, "start Editor\ndone\n");
            h.ended(1, 5, 1);
            let epoch = h.machine.run_epoch;
            h.input(connected(epoch, "Editor", true));
            let epoch = h.machine.run_epoch;
            h.input(Input::Acquire {
                epoch,
                result: AcquireInput::Acquired { lease: LEASE },
            });
            let mut empty = picture(1);
            empty.scene.window_count = 0;
            let fetch = Input::Fetch {
                epoch,
                round: 2,
                result: Ok(FetchSuccess {
                    picture: empty,
                    zoom: None,
                    running_apps: None,
                }),
            };
            assert!(!has_start_turn(&h.input(fetch.clone()), 2));
            assert_eq!(h.machine.next_deadline(), Some(h.now + WINDOW_TIMEOUT));
            assert!(h.tick(14_999).is_empty());
            let effects = if window_appears {
                h.change(2, h.now, false, 0.1)
            } else {
                h.tick(1)
            };
            assert!(matches!(effects[0], Effect::Fetch { round: 2, .. }));
            let effects = if window_appears {
                h.start_round(2, 2)
            } else {
                h.input(fetch)
            };
            assert!(has_start_turn(&effects, 2));
            assert!(request_text(&effects).contains(if window_appears {
                "windows=1"
            } else {
                "windows=0"
            }));
            assert_eq!(
                request_text(&effects).contains("has not opened a window"),
                !window_appears
            );
            h.text(2, "done\n");
            assert_eq!(h.machine.state, TaskState::Done);
        }
    }

    fn empty_screen(h: &mut Harness, turn: u64) -> String {
        let text = request_text(&h.round_with_scene(turn, turn, SceneState::default()));
        assert!(text.contains("windows=0"), "turn {turn}");
        text
    }

    fn stay_in_app(h: &mut Harness, turn: u64, reply: &str) {
        for effect in h.text(turn, reply) {
            match effect {
                Effect::List { epoch } => h.input(Input::Listed {
                    epoch,
                    result: Ok("Local apps (* current)".into()),
                }),
                Effect::Retarget { epoch, .. } => h.input(Input::Retargeted {
                    epoch,
                    result: Ok(None),
                }),
                _ => continue,
            };
        }
    }

    #[test]
    fn first_window_clock_includes_launch_and_survives_reselecting_the_app() {
        let mut h = Harness::apps();
        h.start_task();
        h.text(1, "start Editor\n");
        h.input(Input::AppStarted {
            id: "editor".into(),
            generation: "g".into(),
        });
        h.tick(4_999);
        h.input(connected(h.machine.run_epoch, "Editor", true));
        h.tick(15_000);
        let first = empty_screen(&mut h, 2);
        assert!(first.contains("The application is running but has not opened a window yet."));
        assert!(!first.contains("has been running for"));
        for (turn, ms, reply) in [(2, 1, "switch editor\n"), (3, 39_999, "start Editor\n")] {
            stay_in_app(&mut h, turn, reply);
            h.tick(ms);
            let text = empty_screen(&mut h, turn + 1);
            let seconds = if turn == 2 { 20 } else { 59 };
            assert!(text.contains(&format!("\"Editor\" has been running for {seconds} s and has not opened a window. Wait at most until 60 s; some applications need long for their first start.")));
        }
        stay_in_app(&mut h, 4, "apps\n");
        h.tick(1);
        let text = empty_screen(&mut h, 5);
        assert!(text.contains("\"Editor\" has been running for 60 s without opening a window. It will not open one by waiting or by switching to it again. If another application can do the task, use that one. Otherwise reply done and tell the user that Editor started but never showed a window, and that its log is under Settings → Apps."));
        assert!(!text.contains("Wait at most"));
        connect_switch(&mut h, 5, "switch Notes\n", "Notes");
        assert!(!empty_screen(&mut h, 6).contains("has been running for"));
        h.text(6, "look\n");
        h.tick(20_000);
        assert!(empty_screen(&mut h, 7).contains("\"Notes\" has been running for 20 s"));
    }

    #[test]
    fn a_first_window_even_between_pictures_rules_out_the_warning_for_the_task() {
        let mut h = Harness::apps();
        h.start_task_with_apps(Some(Ok(RunningApps {
            with_windows: vec!["notes".into()],
            current_running: true,
            ..Default::default()
        })));
        connect_switch(&mut h, 1, "switch Editor\n", "Editor");
        h.tick(20_000);
        assert!(empty_screen(&mut h, 2).contains("Wait at most"));
        h.tick(25_000);
        h.change(3, h.now, false, 0.1);
        h.change_with_scene(4, h.now, 0.1, SceneState::default());
        h.text(2, "look\n");
        h.tick(15_000);
        assert!(!empty_screen(&mut h, 3).contains("has been running for"));
        for (turn, name) in [(3, "Mail"), (4, "Notes"), (5, "Editor")] {
            connect_switch(&mut h, turn, &format!("switch {name}\n"), name);
            h.tick(70_000);
            assert!(!empty_screen(&mut h, turn + 1).contains("has been running for"));
        }
    }

    #[test]
    fn first_window_warning_quotes_only_the_first_200_characters_of_the_launch_error() {
        let mut h = Harness::apps();
        h.input(Input::Start {
            text: "Read mail".into(),
        });
        for turn in 1..=2 {
            h.tick(30_000);
            let apps = RunningApps {
                current_running: true,
                launch_error: Some(format!("a\"\r\n{}end", "字".repeat(205))),
                ..Default::default()
            };
            let text = request_text(&h.round_with_scene_apps(
                turn,
                turn,
                SceneState::default(),
                Some(Ok(apps)),
            ));
            if turn == 1 {
                assert!(!text.contains("launch error"));
                h.text(turn, "look\n");
            } else {
                assert!(text.contains(&format!(
                    "Settings → Apps. The launch error reads \"a\\\"{}\".",
                    "字".repeat(198)
                )));
            }
        }
    }

    fn third_window_warning() -> Harness {
        let mut h = Harness::apps();
        h.input(Input::Start {
            text: "Read mail".into(),
        });
        for turn in 1..=13 {
            let text = empty_screen(&mut h, turn);
            assert_eq!(
                text.contains("The picture has not changed"),
                (5..13).contains(&turn)
            );
            if turn == 13 {
                assert!(text.contains("60 s without opening a window"));
            }
            h.text(turn, "wait 5000\nlook\n");
            h.tick(5000);
        }
        assert!(empty_screen(&mut h, 14).contains("65 s without opening a window"));
        stay_in_app(&mut h, 14, "apps\n");
        assert!(empty_screen(&mut h, 15).contains("65 s without opening a window"));
        h
    }

    #[test]
    fn ignoring_the_third_first_window_warning_pauses() {
        for command in [
            "look\n",
            "wait 500\nlook\n",
            "apps\n",
            "switch mail\n",
            "start Mail\n",
        ] {
            let mut h = third_window_warning();
            stay_in_app(&mut h, 15, command);
            h.tick(500);
            assert_eq!(h.machine.reason, Some(PauseReason::Stuck), "{command}");
            assert_eq!(
                h.machine.detail.as_deref(),
                Some("Mail started but never showed a window")
            );
        }
    }

    #[test]
    fn real_work_or_done_after_the_third_first_window_warning_does_not_pause() {
        let mut h = third_window_warning();
        stay_in_app(&mut h, 15, "note \"Mail has no window\"\napps\n");
        assert!(empty_screen(&mut h, 16).contains("65 s without opening a window"));
        h.text(16, "look\n");
        assert_eq!(h.machine.state, TaskState::Running);

        let mut h = third_window_warning();
        let actions = h.reply(15, "key Enter\nlook\n");
        h.result(act_commands(&actions)[0], ActionResult::Ok);
        h.tick(400);
        assert!(empty_screen(&mut h, 16).contains("without opening a window"));

        let mut h = third_window_warning();
        connect_switch(&mut h, 15, "switch Notes\n", "Notes");
        assert!(!empty_screen(&mut h, 16).contains("without opening a window"));

        let mut h = third_window_warning();
        h.text(15, "done \"Mail never showed a window\"\n");
        assert_eq!(h.machine.state, TaskState::Done);
    }

    #[test]
    fn start_waits_for_the_first_drawing_but_not_for_an_app_that_stays_empty() {
        for draws in [true, false] {
            let mut h = Harness::apps();
            h.start_task();
            h.text(1, "start Editor\n");
            h.ended(1, 5, 1);
            let epoch = h.machine.run_epoch;
            h.input(connected(epoch, "Editor", true));
            let epoch = h.machine.run_epoch;
            h.input(Input::Acquire {
                epoch,
                result: AcquireInput::Acquired { lease: LEASE },
            });
            let mut undrawn = picture(1);
            undrawn.scene.blank = true;
            let fetch = Input::Fetch {
                epoch,
                round: 2,
                result: Ok(FetchSuccess {
                    picture: undrawn,
                    zoom: None,
                    running_apps: None,
                }),
            };
            assert!(!has_start_turn(&h.input(fetch.clone()), 2));
            h.tick(1_000);
            let mut still_blank = scene();
            still_blank.blank = true;
            assert!(!h
                .change_with_scene(2, h.now, 1.0, still_blank)
                .iter()
                .any(|effect| matches!(effect, Effect::Fetch { .. })));
            if draws {
                let effects = h.change(3, h.now, false, 1.0);
                assert!(matches!(effects[0], Effect::Fetch { round: 2, .. }));
                assert!(has_start_turn(&h.start_round(2, 3), 2));
            } else {
                assert!(h.tick(3_999).is_empty());
                let effects = h.tick(1);
                assert!(matches!(effects[0], Effect::Fetch { round: 2, .. }));
                let effects = h.input(fetch);
                assert!(has_start_turn(&effects, 2));
                assert!(!request_text(&effects).contains("has not opened a window"));
            }
        }
    }

    #[test]
    fn gone_target_can_be_restarted_without_a_picture_but_cannot_act_or_finish() {
        let mut h = Harness::apps();
        h.start_task();
        h.input(Input::Port(AgentPortEvent::Closed));
        assert_eq!(h.machine.reason, Some(PauseReason::Error));
        h.input(Input::Say {
            text: "start it again".into(),
        });
        let effects = h.input(Input::Acquire {
            epoch: h.machine.run_epoch,
            result: AcquireInput::Unavailable("Mail is not running".into()),
        });
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::RunningApps { round: 2, .. })));
        let effects = h.running_apps(2, Ok(RunningApps::default()));
        let text = request_text(&effects);
        assert!(text.contains("start it again") && text.contains("Mail is not running"));
        assert!(text.contains("The picture is blank.") && !text.contains("The list is above"));
        assert!(h.machine.timing.picture_ready.is_none());
        assert!(h.machine.round.as_ref().unwrap().picture.is_none());
        let effects = h.text(2, "click 1 2\nzoom 1 2 3 4\ndone\napps\n");
        assert!(matches!(effects[0], Effect::List { .. }));
        assert!(act_commands(&effects).is_empty());
        let effects = h.input(Input::Listed {
            epoch: h.machine.run_epoch,
            result: Ok("Local apps (* current)\n* \"Mail\" stopped".into()),
        });
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::RunningApps { round: 3, .. })));
        let effects = h.running_apps(3, Ok(RunningApps::default()));
        let text = request_text(&effects);
        assert_eq!(text.matches("a picture is required").count(), 3);
        assert!(text.contains("The list is above; you need not call apps."));
        h.text(3, "start Mail\n");
        let effects = h.input(connected(h.machine.run_epoch, "Mail", true));
        assert!(matches!(
            &effects[..],
            [
                Effect::ReplacePort { .. },
                Effect::Acquire { .. },
                Effect::Save(_),
                Effect::PublishView(_)
            ]
        ));
        let effects = h.start_round(4, 1);
        assert!(has_start_turn(&effects, 4));
        assert!(request_text(&effects).contains("[frame 1 "));
        assert!(!request_text(&effects).contains("The picture is blank."));
        h.text(4, "done\n");
        assert_eq!(h.machine.state, TaskState::Done);
    }

    #[test]
    fn note_novelty_compares_digit_words_or_compact_text() {
        let numbered = ["order FS-294806".to_string()];
        assert!(!new_note(&numbered, "confirmed: \"FS-294806\"."));
        assert!(new_note(&numbered, "confirmed: FS-294807"));

        let plain = ["Keep This".to_string()];
        assert!(!new_note(&plain, "keepthis"));
        assert!(new_note(&plain, "keep that"));
    }

    #[test]
    fn first_return_without_input_keeps_the_model_in_claims_to_fill_the_form() {
        let mut h = in_claims_after_order_note();
        refuse_first_return(&mut h, 2);
        assert_eq!(h.machine.target, target("Claims"));
        assert_eq!(h.machine.steps.len(), 2);
        assert_eq!(h.machine.switches, 2);
        assert_eq!(h.machine.repetition.ineffective, 0);
        assert_eq!(h.machine.repetition.alternating, 0);
        assert!(matches!(h.machine.idle_rounds, Some((IdleRound::Apps, 1))));
        assert_eq!(act_commands(&h.text(3, "type \"FS-294806\"\n")), [1]);
    }

    #[test]
    fn second_return_to_a_noted_app_is_refused_and_typing_continues() {
        let mut h = back_in_claims_after_return();
        let effects = h.text(5, "switch Postroom\n");
        assert!(effects
            .iter()
            .all(|effect| !matches!(effect, Effect::Retarget { .. })));
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 6, .. })));
        assert_eq!(h.machine.target, target("Claims"));

        let text = request_text(&h.start_round(6, 6));
        assert!(text.contains(NOTE_RETURN_REFUSAL));
        let effects = h.text(6, "type \"FS-294806\"\n");
        assert_eq!(act_commands(&effects).len(), 1);
    }

    #[test]
    fn repeating_the_same_note_does_not_allow_another_return() {
        let mut h = back_in_claims_after_return();
        let effects = h.text(5, "note \"confirmed: FS-294806\"\nstart Postroom\n");
        assert!(effects
            .iter()
            .all(|effect| !matches!(effect, Effect::Retarget { .. })));
        assert_eq!(h.machine.target, target("Claims"));
        let text = request_text(&h.start_round(6, 6));
        assert!(text.contains(NOTE_RETURN_REFUSAL));
    }

    #[test]
    fn visiting_a_third_app_preserves_the_first_refusal_and_repeating_a_note_does_not_renew_it() {
        let mut h = in_claims_after_order_note();
        connect_switch(&mut h, 2, "start Editor\n", "Editor");
        h.start_round(3, 3);
        h.text(3, "start postroom\n");
        assert!(request_text(&h.start_round(4, 4)).contains(FIRST_NOTE_RETURN_REFUSAL));
        assert_eq!(h.machine.target, target("Editor"));
        connect_switch(
            &mut h,
            4,
            "note \"confirmed: FS-294806\"\nswitch Postroom\n",
            "Postroom",
        );
    }

    #[test]
    fn starting_a_new_instance_forgets_the_return_to_the_old_one() {
        let mut h = back_in_claims_after_return();
        h.input(Input::AppStarted {
            id: "postroom".into(),
            generation: "new".into(),
        });
        connect_switch(&mut h, 5, "switch Postroom\n", "Postroom");
    }

    fn pending_note_return(h: &mut Harness, turn: u64) -> u64 {
        let epoch = h.machine.run_epoch;
        let effects = h.machine.handle(
            Input::Engine {
                epoch,
                turn,
                event: EngineEvent::Text("start Postroom\n".into()),
                timing: TurnTiming::default(),
            },
            h.now,
        );
        assert!(
            matches!(&effects[0], Effect::CheckNoteReturn { id, name, .. }
            if id == "postroom" && name == "Postroom")
        );
        assert!(h.machine.waiting_for_app());
        assert_eq!(h.machine.steps.len(), turn as usize - 1);
        epoch
    }

    #[test]
    fn a_possible_note_return_needs_the_app_id_and_running_state_before_refusal() {
        // A command can be an exact ID of another application, and the app
        // called Postroom could have exited while Claims was in the foreground.
        for (mut h, turn) in [
            (in_claims_after_order_note(), 2),
            (back_in_claims_after_return(), 5),
        ] {
            let epoch = pending_note_return(&mut h, turn);
            let effects = h.input(Input::NoteReturnChecked {
                epoch,
                same_running_app: false,
            });
            assert!(effects
                .iter()
                .any(|e| matches!(e, Effect::Retarget { name, .. } if name == "Postroom")));
        }
    }

    #[test]
    fn repeating_the_refused_switch_does_not_bring_the_pause_forward() {
        let mut h = in_claims_after_order_note();
        for turn in 2..=6 {
            let next = if turn % 2 == 0 { "Editor" } else { "Claims" };
            connect_switch(&mut h, turn, &format!("switch {next}\n"), next);
            h.start_round(turn + 1, turn + 1);
        }
        refuse_first_return(&mut h, 7);
        connect_switch(&mut h, 8, "switch Postroom\n", "Postroom");
        assert_eq!(h.machine.state, TaskState::Running);
        assert_eq!(h.machine.steps.len(), 8);
        assert_eq!(h.machine.switches, 7);
        h.start_round(9, 9);
        connect_switch(&mut h, 9, "switch Claims\n", "Claims");
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    }

    #[test]
    fn repeating_a_note_on_every_switch_still_pauses_on_the_eighth_switch() {
        let mut h = back_in_claims_after_return();
        assert_eq!(h.machine.switches, 3);
        for turn in 5..=9 {
            h.text(turn, "note \"confirmed FS-294806\"\nswitch Postroom\n");
            if turn < 9 {
                assert!(has_start_turn(&h.start_round(turn + 1, turn + 1), turn + 1));
            }
        }
        assert_eq!(h.machine.switches, 8);
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
        assert_eq!(
            h.machine.detail.as_deref(),
            Some("kept switching applications without doing anything else")
        );
    }

    #[test]
    fn a_note_with_a_new_value_refuses_once_then_allows_the_return() {
        let mut h = after_first_return();
        h.text(4, "note \"second value AB-1234\"\n");
        h.text_done(4, false);
        h.start_round(5, 5);
        connect_switch(&mut h, 5, "start Claims\n", "Claims");
        h.start_round(6, 6);
        refuse_first_return(&mut h, 6);
        connect_switch(&mut h, 7, "switch Postroom\n", "Postroom");
        assert_eq!(h.machine.target, target("Postroom"));
    }

    #[test]
    fn notes_in_both_apps_refuse_only_the_newest_once_and_pause_on_the_eighth_switch() {
        let mut h = after_notes_in_both_apps();
        // The switch back to Postroom was the first switch since the latest new note.
        h.start_round(3, 3);
        h.text(3, "switch Claims\n");
        assert_eq!(h.machine.target, target("Postroom"));
        assert!(request_text(&h.start_round(4, 4)).contains(FIRST_NOTE_RETURN_REFUSAL));
        connect_switch(&mut h, 4, "switch Claims\n", "Claims");
        for turn in 5..=10 {
            let text = request_text(&h.start_round(turn, turn));
            assert!(!text.contains(NOTE_RETURN_REFUSAL));
            assert!(text.contains(SWITCHING_NOTES_NOTICE));
            let next = if turn % 2 == 0 { "Claims" } else { "Postroom" };
            connect_switch(&mut h, turn, &format!("switch {next}\n"), next);
        }
        assert_eq!(h.machine.target, target("Claims"));
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
        assert_eq!(
            h.machine.detail.as_deref(),
            Some("kept switching applications without doing anything else")
        );
    }

    #[test]
    fn input_or_a_user_message_clears_the_apps_of_earlier_notes() {
        for user_message in [false, true] {
            let mut h = after_notes_in_both_apps();
            if user_message {
                h.start_round(3, 3);
                h.input(Input::Say {
                    text: "Use the second order".into(),
                });
            } else {
                click_cycle(&mut h, 3, 3, 1, 3);
            }
            h.start_round(4, 4);
            connect_switch(
                &mut h,
                4,
                "note \"order FS-294807\"\nswitch Claims\n",
                "Claims",
            );
            h.start_round(5, 5);
            refuse_first_return(&mut h, 5);
            connect_switch(&mut h, 6, "switch Postroom\n", "Postroom");
            h.start_round(7, 7);
            connect_switch(&mut h, 7, "switch Claims\n", "Claims");
            h.start_round(8, 8);
            h.text(8, "switch Postroom\n");
            assert!(request_text(&h.start_round(9, 9)).contains(NOTE_RETURN_REFUSAL));
        }
    }

    #[test]
    fn user_intervention_cancels_a_pending_return_check_and_only_new_notes_can_refuse_again() {
        for input in [
            Input::Pause,
            Input::Port(AgentPortEvent::Preempted {
                lease: LEASE,
                command: None,
                escape: false,
            }),
            Input::Say {
                text: "Check the order again".into(),
            },
        ] {
            let mut h = in_claims_after_order_note();
            let epoch = pending_note_return(&mut h, 2);
            h.input(input);
            if h.machine.state == TaskState::Paused {
                h.input(Input::Resume);
            }
            h.start_round(3, 3);
            let effects = h.text(3, "switch Postroom\n");
            assert!(matches!(effects[0], Effect::Retarget { .. }));
            assert!(h
                .input(Input::NoteReturnChecked {
                    epoch,
                    same_running_app: true,
                })
                .is_empty());
            h.input(connected(h.machine.run_epoch, "Postroom", false));
            h.start_round(4, 4);
            connect_switch(
                &mut h,
                4,
                "note \"order FS-294807\"\nswitch Claims\n",
                "Claims",
            );
            h.start_round(5, 5);
            refuse_first_return(&mut h, 5);
            connect_switch(&mut h, 6, "switch Postroom\n", "Postroom");
        }
    }

    #[test]
    fn input_in_the_noted_app_before_leaving_allows_the_first_return() {
        let mut h = apps_in("Postroom");
        h.start_task();
        let effects = h.text(1, "note \"order FS-294806\"\nkey a\nswitch Claims\n");
        assert_eq!(act_commands(&effects), [1]);
        h.result(1, ActionResult::Ok);
        let effects = h.tick(120);
        assert!(matches!(effects[0], Effect::Retarget { .. }));
        h.input(connected(h.machine.run_epoch, "Claims", false));
        h.start_round(2, 2);
        connect_switch(&mut h, 2, "switch Postroom\n", "Postroom");
    }

    #[test]
    fn input_away_from_the_noted_app_changes_the_first_refusal_only() {
        let mut h = in_claims_after_order_note();
        click_cycle(&mut h, 2, 2, 1, 2);
        h.start_round(3, 3);
        h.text(3, "start Postroom\n");
        assert!(request_text(&h.start_round(4, 4)).contains(NOTE_RETURN_AFTER_INPUT));
        connect_switch(&mut h, 4, "switch Postroom\n", "Postroom");
        assert_eq!(h.machine.switches, 1);
        h.start_round(5, 5);
        connect_switch(&mut h, 5, "switch Claims\n", "Claims");
        h.start_round(6, 6);
        h.text(6, "switch Postroom\n");
        assert!(request_text(&h.start_round(7, 7)).contains(NOTE_RETURN_REFUSAL));
    }

    fn fill_order(h: &mut Harness, turn: u64, command: u64, item: &str) {
        let effects = h.text(turn, &format!("type \"{item}\"\nlook\n"));
        assert_eq!(act_commands(&effects), [command]);
        h.result(command, ActionResult::Ok);
        h.tick(400);
        h.start_round(turn + 1, turn + 1);
    }

    #[test]
    fn repeating_a_return_after_typing_allows_the_next_item_but_not_an_empty_return() {
        let mut h = in_claims_after_order_note();
        fill_order(&mut h, 2, 1, "FS-294806");
        h.text(3, "switch Postroom\n");
        assert_eq!(
            h.machine.steps.last().unwrap().result,
            StepResult::Rejected(NOTE_RETURN_AFTER_INPUT.into())
        );
        h.start_round(4, 4);
        connect_switch(&mut h, 4, "switch Postroom\n", "Postroom");
        h.start_round(5, 5);
        connect_switch(
            &mut h,
            5,
            "note \"order FS-294807\"\nswitch Claims\n",
            "Claims",
        );
        h.start_round(6, 6);
        fill_order(&mut h, 6, 2, "FS-294807");
        connect_switch(&mut h, 7, "switch Postroom\n", "Postroom");
        h.start_round(8, 8);
        connect_switch(&mut h, 8, "note \"total 2\"\nswitch Claims\n", "Claims");
        h.start_round(9, 9);
        refuse_first_return(&mut h, 9);

        h.input(Input::Say {
            text: "Check the next order".into(),
        });
        h.start_round(11, 11);
        connect_switch(&mut h, 11, "switch Postroom\n", "Postroom");
        h.start_round(12, 12);
        connect_switch(
            &mut h,
            12,
            "note \"order FS-294808\"\nswitch Claims\n",
            "Claims",
        );
        h.start_round(13, 13);
        fill_order(&mut h, 13, 3, "FS-294808");
        h.text(14, "switch Postroom\n");
        assert_eq!(
            h.machine.steps.last().unwrap().result,
            StepResult::Rejected(NOTE_RETURN_AFTER_INPUT.into())
        );
    }

    #[test]
    fn working_on_after_a_refusal_keeps_checking_the_next_return() {
        let mut h = in_claims_after_order_note();
        refuse_first_return(&mut h, 2);
        for (turn, command) in [(3, 1), (5, 2)] {
            fill_order(&mut h, turn, command, "FS-294806");
            h.text(turn + 1, "switch Postroom\n");
            assert_eq!(h.machine.target, target("Claims"));
            assert!(
                request_text(&h.start_round(turn + 2, turn + 2)).contains(NOTE_RETURN_AFTER_INPUT)
            );
        }
        connect_switch(&mut h, 7, "switch Postroom\n", "Postroom");
    }

    #[test]
    fn typing_after_notes_in_both_apps_still_checks_the_newest_once() {
        let mut h = after_notes_in_both_apps();
        h.start_round(3, 3);
        let effects = h.text(3, "type \"FS-294806\"\nswitch Claims\n");
        assert_eq!(act_commands(&effects), [1]);
        h.result(1, ActionResult::Ok);
        h.tick(400);
        assert!(request_text(&h.start_round(4, 4)).contains(NOTE_RETURN_AFTER_INPUT));
        assert_eq!(h.machine.switches, 1);
        connect_switch(&mut h, 4, "switch Claims\n", "Claims");
        h.start_round(5, 5);
        connect_switch(&mut h, 5, "switch Postroom\n", "Postroom");
        h.start_round(6, 6);
        connect_switch(&mut h, 6, "switch Claims\n", "Claims");
    }

    #[test]
    fn notes_in_three_applications_allow_returns_to_the_two_older_ones() {
        let mut h = apps_in("Postroom");
        h.start_task();
        connect_switch(
            &mut h,
            1,
            "note \"postroom P-1\"\nswitch Claims\n",
            "Claims",
        );
        h.start_round(2, 2);
        connect_switch(&mut h, 2, "note \"claims C-2\"\nswitch Editor\n", "Editor");
        h.start_round(3, 3);
        connect_switch(
            &mut h,
            3,
            "note \"editor E-3\"\nswitch Postroom\n",
            "Postroom",
        );
        h.start_round(4, 4);
        connect_switch(&mut h, 4, "switch Claims\n", "Claims");
        h.start_round(5, 5);
        h.text(5, "switch Editor\n");
        assert!(request_text(&h.start_round(6, 6)).contains(FIRST_NOTE_RETURN_REFUSAL));
        connect_switch(&mut h, 6, "switch Editor\n", "Editor");
        assert_eq!(h.machine.target, target("Editor"));
        assert_eq!(h.machine.state, TaskState::Running);
    }

    #[test]
    fn noting_a_new_value_in_each_of_many_applications_is_not_going_back_and_forth() {
        let mut h = apps_in("Shop 0");
        h.start_task();
        for turn in 1..=12 {
            let next = format!("Shop {turn}");
            let reply = format!("note \"price {turn}0.50\"\nswitch \"{next}\"\n");
            connect_switch(&mut h, turn, &reply, &next);
            assert_eq!(h.machine.state, TaskState::Running, "{turn}");
            let text = request_text(&h.start_round(turn + 1, turn + 1));
            assert!(!text.contains(SWITCHING_NOTES_NOTICE));
        }
    }

    #[test]
    fn an_input_between_returns_allows_the_next_return() {
        let mut h = back_in_claims_after_return();
        let effects = h.text(5, "click 100 100\n");
        assert_eq!(act_commands(&effects), [1]);
        h.text_done(5, false);
        h.result(1, ActionResult::Ok);
        let at = h.now;
        h.change(6, at, false, 0.1);
        let effects = h.tick(120);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 6, .. })));
        h.start_round(6, 6);
        connect_switch(&mut h, 6, "switch Postroom\n", "Postroom");
        assert_eq!(h.machine.target, target("Postroom"));
    }

    #[test]
    fn returns_without_notes_are_not_refused() {
        let mut h = apps_in("Postroom");
        h.start_task();
        for (turn, app) in [
            (1, "Claims"),
            (2, "Postroom"),
            (3, "Claims"),
            (4, "Postroom"),
        ] {
            connect_switch(&mut h, turn, &format!("switch {app}\n"), app);
            if turn < 4 {
                h.start_round(turn + 1, turn + 1);
            }
        }
        assert_eq!(h.machine.target, target("Postroom"));
        assert_eq!(h.machine.state, TaskState::Running);
    }

    #[test]
    fn repeated_refused_returns_end_in_the_switching_pause() {
        let mut h = back_in_claims_after_return();
        for turn in 5..13 {
            let effects = h.text(turn, "switch Postroom\n");
            assert!(effects
                .iter()
                .all(|effect| !matches!(effect, Effect::Retarget { .. })));
            if h.machine.state == TaskState::Paused {
                break;
            }
            h.start_round(turn + 1, turn + 1);
        }
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
        assert_eq!(
            h.machine.detail.as_deref(),
            Some("kept switching applications without doing anything else")
        );
        assert_eq!(h.machine.target, target("Claims"));
    }

    #[test]
    fn the_repeated_switch_notice_depends_on_having_notes() {
        for with_notes in [false, true] {
            let mut h = apps_in("Postroom");
            h.start_task();
            let reply = if with_notes {
                "note \"order FS-294806\"\nswitch Claims\n"
            } else {
                "switch Claims\n"
            };
            connect_switch(&mut h, 1, reply, "Claims");
            h.start_round(2, 2);
            connect_switch(&mut h, 2, "switch Editor\n", "Editor");
            let text = request_text(&h.start_round(3, 3));
            assert_eq!(text.contains(SWITCHING_NOTES_NOTICE), with_notes);
            assert_eq!(text.contains(SWITCHING_NOTICE), !with_notes);
        }
    }

    #[test]
    fn switching_resets_action_patterns_but_switching_alone_gets_stuck() {
        let mut h = Harness::apps();
        h.start_task();
        for turn in 1..=20 {
            let next = if turn % 2 == 1 { "Editor" } else { "Mail" };
            if turn <= 12 {
                h.text(turn, if turn % 2 == 1 { "key a\n" } else { "key b\n" });
                h.result(turn, ActionResult::Ok);
                h.tick(120);
            }
            h.text(turn, &format!("switch {next}\n"));
            h.input(connected(h.machine.run_epoch, next, false));
            if turn < 20 {
                assert_eq!(h.machine.state, TaskState::Running);
                let text = request_text(&h.start_round(turn + 1, 1));
                assert!(!text.contains(BACK_AND_FORTH_NOTICE));
                assert_eq!(text.contains(SWITCHING_NOTICE), turn >= 14, "{turn}");
            }
        }
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
        assert_eq!(h.machine.steps.len(), 32);
    }

    #[test]
    fn app_commands_count_once_against_the_step_limit() {
        let mut h = Harness::apps();
        h.machine.settings.step_limit = 2;
        h.start_task();
        h.text(1, "apps\n");
        h.input(Input::Listed {
            epoch: h.machine.run_epoch,
            result: Ok("Mail running".into()),
        });
        h.start_round(2, 2);
        h.text(2, "switch Editor\n");
        let effects = h.input(connected(h.machine.run_epoch, "Editor", false));
        assert_eq!(h.machine.reason, Some(PauseReason::Limit));
        assert_eq!(h.machine.steps.len(), 2);
        assert_eq!(h.machine.target, target("Editor"));
        assert!(!effects.iter().any(|e| matches!(e, Effect::Acquire { .. })));
    }

    #[test]
    fn click_then_type_waits_and_uses_current_window_focus() {
        let mut h = Harness::new(TaskSettings::default());
        let effects = h.start_task();
        assert!(has_start_turn(&effects, 1));

        let effects = h.text(1, "click 100 100 \"field\"\ntype \"hello\"\n");
        assert_eq!(act_commands(&effects), vec![1]);
        h.text_done(1, false);
        let effects = h.result(1, ActionResult::Ok);
        assert!(act_commands(&effects).is_empty());

        let change_at = h.now;
        h.change(2, change_at, false, 0.1);
        let effects = h.tick(120);
        let act: Vec<_> = effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Act {
                    command,
                    focus,
                    action: AgentAction::Type { .. },
                    ..
                } => Some((*command, *focus)),
                _ => None,
            })
            .collect();
        assert_eq!(act, vec![(2, Some(uuid::Uuid::from_u128(10)))]);

        h.result(2, ActionResult::Ok);
        let effects = h.tick(399);
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { .. })));
        let effects = h.tick(1);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 2, .. })));
    }

    #[test]
    fn truncated_reply_does_not_execute_incomplete_last_line() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let effects = h.text(1, "click 100 100 \"field\"");
        assert!(act_commands(&effects).is_empty());
        let effects = h.text_done(1, true);
        assert!(act_commands(&effects).is_empty());
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { .. })));
        let effects = h.ended(1, 10, 2);
        assert!(act_commands(&effects).is_empty());
        assert_eq!(h.machine.usage.output, Some(2));
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 2, .. })));
        h.start_round(2, 2);
        h.text_done(2, true);
        assert_eq!(h.machine.state, TaskState::Running);
        h.ended(2, 10, 2);
        assert_eq!(h.machine.state, TaskState::Running);
        h.start_round(3, 3);
        h.text_done(3, true);
        h.ended(3, 10, 2);
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    }

    #[test]
    fn truncated_reply_with_a_command_continues_before_usage_arrives() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "note \"remember\"\nclick 100");
        let effects = h.text_done(1, true);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 2, .. })));
    }

    #[test]
    fn pause_while_waiting_for_the_end_of_a_truncated_reply_cancels_the_turn() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text_done(1, true);
        let effects = h.input(Input::Pause);
        assert!(has_cancel(&effects, 1));
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Release { lease: LEASE })));
        let effects = h.ended(1, 10, 2);
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { .. })));
        assert_eq!(h.machine.state, TaskState::Paused);
        assert_eq!(h.machine.reason, Some(PauseReason::User));
    }

    #[test]
    fn stale_result_restarts_after_short_settle() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100 \"button\"\n");
        h.text_done(1, false);
        let effects = h.result(1, ActionResult::Stale);
        assert!(!has_cancel(&effects, 1));
        let effects = h.tick(79);
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { .. })));
        let effects = h.tick(1);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 2, .. })));
    }

    fn allows_line_change(effects: &[Effect]) -> bool {
        effects
            .iter()
            .find_map(|effect| match effect {
                Effect::Act {
                    action:
                        AgentAction::Click {
                            allow_line_change, ..
                        },
                    ..
                } => Some(*allow_line_change),
                _ => None,
            })
            .expect("missing click")
    }

    fn stale_click(h: &mut Harness, turn: u64, click: &str, retry: bool) {
        let effects = h.reply(turn, click);
        assert_eq!(allows_line_change(&effects), retry, "{turn}: {click}");
        h.result(act_commands(&effects)[0], ActionResult::Stale);
        assert_eq!(h.machine.steps.last().unwrap().result, StepResult::Stale);
        h.tick(80);
    }

    fn two_stale_clicks() -> Harness {
        let mut h = Harness::apps();
        h.start_task();
        stale_click(&mut h, 1, "click 200 200", false);
        h.start_round(2, 2);
        stale_click(&mut h, 2, "click 300 210", false);
        h.start_round(3, 3);
        h
    }

    #[test]
    fn stale_clicks_allow_the_third_try_and_later_retries_until_success() {
        let mut h = two_stale_clicks();
        stale_click(&mut h, 3, "click 320 220", true);
        h.start_round(4, 4);
        assert!(allows_line_change(&h.reply(4, "click 320 220")));
        h.result(4, ActionResult::Ok);
        assert_eq!(h.machine.steps.last().unwrap().result, StepResult::Ok);
        h.tick(400);
        assert!(request_text(&h.start_round(5, 5)).contains("click 320 220 -> ok"));
        assert!(!allows_line_change(&h.reply(5, "click 320 220")));
    }

    #[test]
    fn both_stale_clicks_must_be_near_the_current_point_in_logical_pixels() {
        for click in ["click 321 200", "click 200 221", "click 800 700"] {
            let mut h = two_stale_clicks();
            stale_click(&mut h, 3, click, false);
            h.start_round(4, 4);
            assert!(!allows_line_change(&h.reply(4, "click 200 200")), "{click}");
        }
        for (scale, edge, outside) in [
            (1.5, "click 194 56", "click 195 56"),
            (2.0, "click 254 66", "click 254 67"),
        ] {
            let mut h = Harness::new(TaskSettings::default());
            h.input(Input::Start {
                text: "search".into(),
            });
            let scaled = |frame| Picture {
                width: 1001,
                height: 1001,
                scale,
                ..picture(frame)
            };
            for turn in 1..=2 {
                h.round_with_picture(turn, scaled(turn), None);
                stale_click(&mut h, turn, "click 14 26", false);
            }
            h.round_with_picture(3, scaled(3), None);
            stale_click(&mut h, 3, edge, true);
            h.round_with_picture(4, scaled(4), None);
            assert!(!allows_line_change(&h.reply(4, outside)));
        }
    }

    #[test]
    fn stale_click_retries_are_only_for_unmodified_single_left_clicks() {
        for suffix in ["double", "triple", "right", "middle", "ctrl"] {
            let mut h = two_stale_clicks();
            stale_click(&mut h, 3, &format!("click 200 200 {suffix}"), false);
            h.start_round(4, 4);
            assert!(!allows_line_change(&h.reply(4, "click 200 200")));
        }
        let mut h = two_stale_clicks();
        assert!(h.reply(3, "drag 200 200 400 400").iter().any(|e| matches!(
            e,
            Effect::Act {
                action: AgentAction::Drag { .. },
                ..
            }
        )));
    }

    #[test]
    fn stale_clicks_survive_escape_until_a_nearby_click_succeeds() {
        let mut h = two_stale_clicks();
        assert_eq!(act_commands(&h.reply(3, "key Escape")), [3]);
        h.result(3, ActionResult::Ok);
        h.tick(400);
        h.start_round(4, 4);
        assert!(allows_line_change(&h.reply(4, "click 320 220")));
        h.result(4, ActionResult::Ok);
        h.tick(400);
        h.start_round(5, 5);
        assert!(!allows_line_change(&h.reply(5, "click 200 200")));
    }

    #[test]
    fn stale_clicks_survive_other_input_and_observation_on_the_same_page() {
        for line in [
            "click 800 700",
            "click 800 700 right",
            "key enter",
            "type \"query\"",
            "move 220 215",
            "drag 200 200 300 300",
        ] {
            let mut h = two_stale_clicks();
            act_and_fetch(&mut h, 3, line, picture(4));
            assert!(allows_line_change(&h.reply(4, "click 200 200")), "{line}");
        }
        for line in [
            "wait 50",
            "look",
            "note \"query\"",
            "zoom 100 100 300 300",
            "draw circle 200 200 20",
        ] {
            let mut h = two_stale_clicks();
            h.reply(3, line);
            h.tick(50);
            h.start_round(4, 4);
            assert!(allows_line_change(&h.reply(4, "click 200 200")), "{line}");
        }
    }

    #[test]
    fn only_a_scroll_that_moves_the_page_resets_stale_clicks() {
        for moved in [false, true] {
            let mut h = two_stale_clicks();
            assert_eq!(act_commands(&h.reply(3, "scroll 200 200 down 1")), [3]);
            h.result(3, ActionResult::Ok);
            if moved {
                h.change(4, h.now, true, 0.001);
            } else {
                h.input(moving_header(4, h.now));
            }
            h.tick(400);
            h.start_round(4, 4);
            assert_eq!(allows_line_change(&h.reply(4, "click 200 200")), !moved);
        }
    }

    #[test]
    fn a_scroll_only_counts_reactions_before_the_next_input() {
        for moved in [false, true] {
            let mut h = two_stale_clicks();
            h.reply(3, "scroll 200 200 down 1\nkey Escape");
            if moved {
                h.change(4, h.now, false, 0.1);
            }
            assert_eq!(act_commands(&h.result(3, ActionResult::Ok)), [4]);
            h.tick(10);
            h.change(5, h.now, false, 0.1);
            h.result(4, ActionResult::Ok);
            h.tick(400);
            h.start_round(4, 5);
            assert_eq!(allows_line_change(&h.reply(4, "click 200 200")), !moved);
        }
    }

    #[test]
    fn stale_clicks_reset_on_correction_pause_takeover_restart_or_page_change() {
        for case in [
            "correction",
            "pause",
            "takeover",
            "restart",
            "app",
            "window",
            "title",
        ] {
            let mut h = two_stale_clicks();
            let mut next = scene();
            match case {
                "correction" => {
                    h.input(Input::Say {
                        text: "try again".into(),
                    });
                }
                "pause" | "takeover" => {
                    h.input(if case == "pause" {
                        Input::Pause
                    } else {
                        Input::Port(AgentPortEvent::Preempted {
                            lease: LEASE,
                            command: None,
                            escape: false,
                        })
                    });
                    h.input(Input::Resume);
                }
                "restart" => {
                    let mut record = h.machine.record(h.now);
                    record.restart();
                    h.machine =
                        TaskMachine::restore(record, TaskSettings::default(), true, h.now, 0)
                            .unwrap();
                    h.input(Input::Resume);
                }
                "app" => connect_switch(&mut h, 3, "switch Editor\n", "Editor"),
                "window" => {
                    h.reply(3, "look");
                    next.focused_window_key = Some(uuid::Uuid::from_u128(11));
                }
                _ => {
                    h.reply(3, "look");
                    next.focused_window_title = Some("New title".into());
                }
            }
            h.round_with_scene(4, 4, next);
            assert!(!allows_line_change(&h.reply(4, "click 200 200")), "{case}");
        }
    }

    #[test]
    fn a_stale_result_after_a_correction_or_title_change_cannot_start_a_new_run() {
        for correction in [true, false] {
            let mut h = two_stale_clicks();
            assert!(allows_line_change(&h.text(3, "click 200 200\n")));
            let mut next = scene();
            if correction {
                h.input(Input::Say {
                    text: "new query".into(),
                });
            } else {
                next.focused_window_title = Some("New title".into());
                h.change_with_scene(4, h.now, 0.01, next.clone());
            }
            h.result(3, ActionResult::Stale);
            h.tick(80);
            h.round_with_scene(4, 4, next.clone());
            stale_click(&mut h, 4, "click 200 200", false);
            h.round_with_scene(5, 5, next);
            assert!(!allows_line_change(&h.reply(5, "click 200 200")));
        }
    }

    #[test]
    fn unknown_result_pauses_error_and_is_not_repeated() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100 \"button\"\n");
        h.text_done(1, false);
        let effects = h.result(1, ActionResult::Unknown);
        let view = view(&effects).expect("view");
        assert_eq!(view.state, TaskState::Paused);
        assert_eq!(view.reason, Some(PauseReason::Error));
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, Effect::Act { .. })));
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { .. })));
    }

    #[test]
    fn idle_machine_produces_no_requests_or_deadlines() {
        let mut h = Harness::new(TaskSettings::default());
        assert_eq!(h.machine.next_deadline(), None);
        assert!(h.tick(1000).is_empty());
    }
    #[test]
    fn dialog_after_click_drops_rest_of_batch() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100 \"open\"\ntype \"secret\"\n");
        h.text_done(1, false);
        h.result(1, ActionResult::Ok);
        let mut dialog = scene();
        dialog.window_count = 2;
        let at = h.now;
        let effects = h.change_with_scene(2, at, 0.05, dialog);
        assert!(!has_cancel(&effects, 1));
        let round = h.machine.round.as_ref().expect("settling round");
        assert!(round.records.iter().any(|record| {
            matches!(record.command, Command::Type { .. })
                && record.outcome == CommandOutcome::Skipped
        }));
        let effects = h.tick(80);
        assert!(act_commands(&effects).is_empty());
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 2, .. })));
    }

    #[test]
    fn takeover_while_model_writes_pauses_and_cancels_turn() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let effects = h.input(Input::Port(AgentPortEvent::Preempted {
            lease: LEASE,
            command: None,
            escape: false,
        }));
        assert!(has_cancel(&effects, 1));
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Release { lease: LEASE })));
        let view = view(&effects).expect("view");
        assert_eq!(view.state, TaskState::Paused);
        assert_eq!(view.reason, Some(PauseReason::Takeover));
    }

    #[test]
    fn takeover_while_action_runs_pauses_and_late_result_is_dropped() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100 \"button\"\n");
        let effects = h.input(Input::Port(AgentPortEvent::Preempted {
            lease: LEASE,
            command: Some(1),
            escape: false,
        }));
        assert_eq!(
            view(&effects).expect("view").reason,
            Some(PauseReason::Takeover)
        );
        let effects = h.result(1, ActionResult::Ok);
        assert!(effects.is_empty());
    }

    #[test]
    fn resume_after_takeover_acquires_and_uses_a_new_picture() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.input(Input::Port(AgentPortEvent::Preempted {
            lease: LEASE,
            command: None,
            escape: false,
        }));
        let effects = h.input(Input::Resume);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Acquire { epoch: 3 })));
        let effects = h.input(Input::Acquire {
            epoch: 3,
            result: AcquireInput::Acquired { lease: LEASE + 1 },
        });
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 2, .. })));
        let effects = h.input(Input::Fetch {
            epoch: 3,
            round: 2,
            result: Ok(FetchSuccess {
                picture: picture(2),
                zoom: None,
                running_apps: None,
            }),
        });
        assert!(has_start_turn(&effects, 2));
        let request = effects
            .iter()
            .find_map(|effect| match effect {
                Effect::StartTurn { request, .. } => Some(request),
                _ => None,
            })
            .expect("request");
        let text = request
            .messages
            .iter()
            .flat_map(|message| message.parts.iter())
            .find_map(|part| match part {
                super::super::engine::Part::Text(text) if text.contains("may have changed") => {
                    Some(text)
                }
                _ => None,
            });
        assert!(text.is_some());
    }

    #[test]
    fn say_during_action_cancels_waits_for_result_and_restarts() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100 \"field\"\ntype \"old\"\n");
        let effects = h.input(Input::Say {
            text: "use the other form".into(),
        });
        assert!(has_cancel(&effects, 1));
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { .. })));
        let effects = h.result(1, ActionResult::Ok);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 2, .. })));
        assert!(effects
            .iter()
            .all(|effect| !matches!(effect, Effect::Act { command: 2, .. })));
    }

    #[test]
    fn usage_of_cancelled_turn_still_counts() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100 \"field\"\n");
        h.text_done(1, false);
        h.input(Input::Say {
            text: "correction".into(),
        });
        let effects = h.ended(1, 10, 2);
        let view = view(&effects).expect("usage view");
        assert_eq!(view.usage.input, Some(10));
        assert_eq!(view.usage.output, Some(2));
    }

    #[test]
    fn large_change_before_text_restarts_only_once_per_round() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let at = h.now;
        let effects = h.change(2, at, false, 0.4);
        assert!(has_cancel(&effects, 1));
        let effects = h.tick(80);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 1, .. })));
        let effects = h.input(Input::Fetch {
            epoch: 1,
            round: 1,
            result: Ok(FetchSuccess {
                picture: picture(2),
                zoom: None,
                running_apps: None,
            }),
        });
        assert!(has_start_turn(&effects, 2));
        h.now += Duration::from_millis(20);
        let at = h.now;
        let effects = h.change(3, at, false, 0.8);
        assert!(!has_cancel(&effects, 2));
        let effects = h.text(2, "click 100 100 \"still there\"\n");
        assert_eq!(act_commands(&effects), vec![1]);
    }
    #[test]
    fn read_only_done_needs_no_extra_picture_even_if_a_launch_is_gone() {
        for launched in [false, true] {
            let mut h = Harness::apps();
            h.start_task();
            if launched {
                h.input(Input::AppStarted {
                    id: "edit".into(),
                    generation: "old".into(),
                });
            }
            let effects = h.text(1, "done \"read\"\n");
            if launched {
                assert!(matches!(effects[0], Effect::CheckApps { turn: 1, .. }));
                h.input(Input::AppsChecked {
                    turn: 1,
                    text: Some("read".into()),
                    remaining: vec![],
                });
            }
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.next_turn - 1, 1);
        }
    }

    #[test]
    fn no_cleanup_round_for_read_only_work_or_input_on_one_page() {
        for read_only in [true, false] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            let mut next = scene();
            if read_only {
                h.text(1, "look\n");
                next.focused_window_title = Some("Updated".into());
                next.window_count += 1;
            } else {
                click_cycle(&mut h, 1, 1, 1, 1);
            }
            h.round_with_scene(2, 2, next);
            h.text(2, "done \"read\"\n");
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.next_turn - 1, 2);
        }
    }

    #[test]
    fn first_pictures_are_compared_only_within_the_same_application() {
        for changed in [false, true] {
            let mut h = Harness::apps();
            h.start_task();
            h.text(1, "key a\nswitch Editor\n");
            h.result(1, ActionResult::Ok);
            h.tick(120);
            h.input(connected(h.machine.run_epoch, "Editor", false));
            let mut editor = scene();
            editor.focused_window_title = Some("Document".into());
            editor.window_count = 3;
            h.round_with_scene(2, 1, editor);
            h.text(2, "switch Mail\n");
            h.input(connected(h.machine.run_epoch, "Mail", false));
            let mut mail = scene();
            if changed {
                mail.window_count += 1;
            }
            h.round_with_scene(3, 2, mail);
            h.text(3, "done\n");
            if changed {
                let text = request_text(&h.start_round(4, 3));
                assert!(text.contains("Before the user gets this answer, clean up."));
                h.text(4, "done\n");
            }
            assert_eq!(h.machine.state, TaskState::Done);
        }
    }

    #[test]
    fn title_change_is_remembered_after_returning_to_the_first_page_and_restarting() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        click_cycle(&mut h, 1, 1, 1, 1);
        let mut other = scene();
        other.focused_window_title = Some("Harbor guide".into());
        let mut effects = h.round_with_scene(2, 2, other);

        let data = serde_json::to_vec(saved(&effects).unwrap()).unwrap();
        let mut record: TaskRecord = serde_json::from_slice(&data).unwrap();
        record.restart();
        h.machine = TaskMachine::restore(record, TaskSettings::default(), false, h.now, 0).unwrap();
        let round = h.machine.next_round;
        h.input(Input::Resume);
        h.start_round(round, 3);
        h.text(3, "done \"every half hour\"\n");
        effects = h.start_round(round + 1, 4);
        let text = request_text(&effects);
        assert!(text.contains("Before the user gets this answer, clean up. Close temporary tabs"));
        assert!(!text.contains("Check the result in this new picture first."));
        let mut record = saved(&effects).unwrap().clone();
        record.restart();
        assert_eq!(record.view.state, TaskState::Done);
        assert_eq!(record.view.summary.as_deref(), Some("every half hour"));
    }

    #[test]
    fn an_input_check_showing_the_new_tab_already_covers_cleanup() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100\ndone\n");
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let mut other = scene();
        other.focused_window_title = Some("Harbor guide".into());
        let text = request_text(&h.round_with_scene(2, 2, other));
        assert!(text.contains("Check the result in this new picture first."));
        h.reply(2, "key ctrl+w\n");
        h.result(2, ActionResult::Ok);
        h.tick(400);
        assert!(!request_text(&h.start_round(3, 3)).contains("Your answer"));
        h.text(3, "done\n");
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary.as_deref(), Some("Task completed"));
        assert!(h.machine.view(h.now).picture.is_none());
    }

    #[test]
    fn an_older_saved_check_still_requires_new_input() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "key enter\ndone\n");
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let mut old = serde_json::to_value(saved(&h.start_round(2, 2)).unwrap()).unwrap();
        let continuation = old["continuation"].as_object_mut().unwrap();
        continuation["repetition"]
            .as_object_mut()
            .unwrap()
            .remove("ineffective_clicks");
        for key in [
            "rechecks",
            "input_since_check",
            "answer",
            "closed_window",
            "changed_app",
        ] {
            continuation.remove(key);
        }
        continuation.insert(
            "first_windows".into(),
            serde_json::json!({"": ["Window", 1]}),
        );
        continuation.insert("done_check_used".into(), true.into());
        continuation.insert("input_only_at".into(), 2.into());
        let mut record: TaskRecord = serde_json::from_value(old).unwrap();
        record.restart();
        h.machine = TaskMachine::restore(record, TaskSettings::default(), false, h.now, 0).unwrap();
        h.input(Input::Resume);
        let mut other = scene();
        other.window_count += 1;
        h.round_with_scene(3, 3, other);
        assert!(h.machine.done_check.changed_windows.contains(""));
        h.text(3, "done\n");
        assert_eq!(h.machine.state, TaskState::Done);
    }

    #[test]
    fn changing_apps_during_cleanup_keeps_reminding_until_new_user_text_even_after_restart() {
        for command in ["switch Editor\n", "start Editor\n"] {
            let mut h = Harness::apps();
            h.start_task();
            h.text(1, "key enter\ndone \"30 minutes\"\n");
            h.result(1, ActionResult::Ok);
            h.tick(400);
            let notice = r#"Your answer "30 minutes" is kept for the user"#;
            assert!(!request_text(&h.start_round(2, 2)).contains(notice));
            h.text(2, command);
            h.input(connected(h.machine.run_epoch, "Editor", false));
            assert!(request_text(&h.start_round(3, 1)).contains(notice));
            h.text(3, "look\n");
            let effects = h.start_round(4, 2);
            assert!(request_text(&effects).contains(notice));

            let data = serde_json::to_vec(&h.machine.record(h.now)).unwrap();
            let mut record: TaskRecord = serde_json::from_slice(&data).unwrap();
            record.view.target = h.machine.target.clone();
            record.restart();
            h.machine =
                TaskMachine::restore(record, TaskSettings::default(), true, h.now, 0).unwrap();
            h.input(Input::Resume);
            assert!(request_text(&h.start_round(5, 3)).contains(notice));
            h.input(Input::Say {
                text: "Use the new timetable".into(),
            });
            let text = request_text(&h.start_round(6, 4));
            assert!(text.contains("Use the new timetable") && !text.contains(notice));
            h.text(6, "done\n");
            assert_eq!(h.machine.summary.as_deref(), Some("Task completed"));
        }
    }

    #[test]
    fn closing_after_a_pause_and_restarting_keeps_the_full_answer() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let prefix = "渡轮\"间隔\"\n";
        let answer = format!("{prefix}{}", "字".repeat(610));
        h.text(1, &format!("click 100 100\ndone {answer:?}\n"));
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let mut guide = scene();
        guide.focused_window_title = Some("Harbor guide".into());
        h.round_with_scene(2, 2, guide);
        let latest = h.machine.last_picture.clone().unwrap();
        h.assert_picture(&latest);
        h.input(Input::Pause);
        h.assert_picture(&latest);
        h.input(Input::Resume);
        h.start_round(3, 3);
        h.reply(3, "key ctrl+w\n");
        h.result(2, ActionResult::Ok);
        let effects = h.tick(400);

        let data = serde_json::to_vec(saved(&effects).unwrap()).unwrap();
        assert!(saved(&effects).unwrap().view.picture.is_none());
        let json = std::str::from_utf8(&data).unwrap();
        assert!(
            !json.contains("\"picture\":")
                && !json.contains("jpeg")
                && !json.contains("answer_picture")
        );
        let mut record: TaskRecord = serde_json::from_slice(&data).unwrap();
        record.restart();
        h.machine = TaskMachine::restore(record, TaskSettings::default(), false, h.now, 0).unwrap();
        h.input(Input::Resume);
        let text = request_text(&h.start_round(5, 4));
        let suffix = "字".repeat(600 - prefix.chars().count());
        assert!(text.contains(&format!(
            r#"Your answer "渡轮\"间隔\"\n{suffix}" is kept for the user; you need not see it again. If the task is complete, only close what is left of what you opened, then write done with this answer."#
        )));
        h.text(4, "done\n");
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary, Some(answer));
        assert!(h.machine.view(h.now).picture.is_none());
    }

    #[test]
    fn reopening_a_closed_tab_checks_again_and_keeps_the_latest_answer() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let mut guide = scene();
        guide.focused_window_title = Some("Harbor guide".into());
        for (turn, command, answer) in [(1, 1, "60"), (4, 3, "30")] {
            h.text(turn, "click 100 100\nlook\n");
            h.result(command, ActionResult::Ok);
            h.tick(400);
            let text = request_text(&h.round_with_scene(turn + 1, turn + 1, guide.clone()));
            assert!(!text.contains("Your answer"));
            h.text(turn + 1, &format!("done \"{answer}\"\n"));
            let text = request_text(&h.round_with_scene(turn + 2, turn + 2, guide.clone()));
            assert!(text.contains("Before the user gets this answer, clean up."));
            h.reply(turn + 2, "key ctrl+w\n");
            h.result(command + 1, ActionResult::Ok);
            h.tick(400);
            let text = request_text(&h.start_round(turn + 3, turn + 3));
            assert!(text.contains(&format!("Your answer \"{answer}\" is kept for the user")));
        }
        h.text(7, "done\n");
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
    }

    const START_PAGE: &str = "Start - Google Chrome";
    const GUIDE: &str = "Harbor guide - Google Chrome";
    const PLAIN_CLEANUP: &str = "Before the user gets this answer, clean up. Close temporary tabs, windows and dialogs you opened, one per reply (key ctrl+w closes the current tab; if a page you opened is in the only tab of a browser that was already open, use replacetab instead). Leave what was open before, what the user asked to have open and anything unsaved. If nothing is left to close, repeat done with the same answer.";
    const PLAIN_ANSWER: &str = r#"Your answer "30" is kept for the user; you need not see it again. If the task is complete, only close what is left of what you opened, then write done with this answer."#;

    fn painted_button(x: u32, y: u32) -> bool {
        (110..130).contains(&x) && (75..85).contains(&y)
    }

    fn browser_picture(frame: u64, title: &str) -> Picture {
        // The top of the first frame is white. The rest and later frames are
        // dark, with a painted button around 120, 80.
        let image = image::RgbImage::from_fn(160, 120, |x, y| {
            image::Rgb(
                [if frame == 1 && y < 22 || painted_button(x, y) {
                    255
                } else {
                    0
                }; 3],
            )
        });
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode_image(&image)
            .unwrap();
        Picture {
            jpeg: jpeg.into(),
            frame,
            width: 320,
            height: 240,
            scale: 1.0,
            image_width: 160,
            image_height: 120,
            scene: SceneState {
                focused_window_title: Some(title.into()),
                ..scene()
            },
        }
    }

    fn request_images(effects: &[Effect]) -> Vec<&[u8]> {
        use super::super::engine::Part;
        request(effects)
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .filter_map(|part| match part {
                Part::Jpeg(bytes) => Some(bytes.as_ref()),
                Part::Text(_) => None,
            })
            .collect()
    }

    fn browser_task(text: &str, first: Picture) -> Harness {
        let mut h = Harness::new(TaskSettings::default());
        h.machine
            .follow_up(0, Some("Earlier tasks: open Mail".into()), BTreeMap::new());
        h.input(Input::Start { text: text.into() });
        let effects = h.round_with_picture(1, first, None);
        assert_eq!(request_images(&effects).len(), 1);
        h
    }

    fn request_cleanup(h: &mut Harness) {
        h.text(1, "click 100 100\ndone \"30\"\n");
        h.result(1, ActionResult::Ok);
        h.tick(400);
    }

    // Unlike request_cleanup, the input here precedes the answer's picture.
    fn answer_in_new_window(h: &mut Harness) -> TaskPicture {
        h.start_task();
        click_cycle(h, 1, 1, 1, 1);
        let mut guide = scene();
        guide.focused_window_title = Some("Harbor guide".into());
        h.round_with_scene(2, 2, guide);
        let first = h.picture();
        h.text(2, "done \"30\"\n");
        assert!(has_start_turn(&h.start_round(3, 3), 3));
        assert!(h.machine.done_check.cleaning_up());
        first
    }

    #[track_caller]
    fn assert_tidying(h: &Harness, text: &str, picture: &TaskPicture) {
        let view = h.machine.view(h.now);
        assert!(view.tidying && !terminal(view.state));
        assert_eq!(view.summary.as_deref(), Some(text));
        h.assert_picture(picture);
    }

    #[test]
    fn the_answer_is_visible_before_cleanup_and_changes_only_on_another_done() {
        for (first, close) in [
            ("done\n", "key ctrl+w"),
            ("done\n", "replacetab"),
            ("done \"30\"\n", "key ctrl+w"),
        ] {
            let mut h = Harness::apps();
            h.start_task();
            h.input(Input::AppStarted {
                id: "editor".into(),
                generation: "new".into(),
            });
            let picture = h.picture();
            let reply = h.text(1, first);
            let initial = view(&reply).unwrap();
            assert_eq!(initial.state, TaskState::Running);
            assert_eq!(initial.tidying, first.contains("30"));
            if initial.tidying {
                assert_tidying(&h, "30", &picture);
            } else {
                assert!(initial.summary.is_none());
            }
            h.input(Input::AppsChecked {
                turn: 1,
                text: initial.summary.clone(),
                remaining: vec![RemainingApp {
                    label: "Editor".into(),
                    close_by: "editor".into(),
                }],
            });
            h.start_round(2, 2);
            let next = h.machine.last_picture.clone().unwrap();
            h.reply(2, &format!("{close}\ndone \"45\"\n"));
            h.result(1, ActionResult::Ok);
            let kept = if initial.tidying { &picture } else { &next };
            assert_tidying(&h, "45", kept);
            h.tick(400);
            h.start_round(3, 3);
            let end = h.machine.view(h.now);
            assert_eq!(end.state, TaskState::Done);
            assert!(serde_json::to_value(&end).unwrap().get("tidying").is_none());
            assert_eq!(end.summary.as_deref(), Some("45"));
            h.assert_picture(kept);
        }
    }

    #[test]
    fn close_can_show_a_first_answer_without_changing_the_next_request() {
        let mut expected = None;
        for tail in ["", "done \"saved\"\n"] {
            let mut h = Harness::apps();
            h.start_task();
            let picture = h.picture();
            h.input(Input::AppStarted {
                id: "editor".into(),
                generation: "new".into(),
            });
            let effects = h.reply(1, &format!("close Editor\n{tail}"));
            let Effect::Close { epoch, .. } = effects[0] else {
                panic!("missing close")
            };
            h.input(Input::Closed {
                epoch,
                result: Ok("editor".into()),
            });
            let next = h.start_round(2, 2);
            if tail.is_empty() {
                expected = Some(request(&next).clone());
            } else {
                assert_tidying(&h, "saved", &picture);
                assert_eq!(Some(request(&next)), expected.as_ref());
                h.text(2, "done\n");
                assert_eq!(h.machine.summary.as_deref(), Some("saved"));
                h.assert_picture(&picture);
            }
        }
    }

    #[test]
    fn input_with_done_waits_for_confirmation_even_when_followed_by_a_close() {
        for command in ["key escape", "click 100 100", "key escape\nclose Editor"] {
            let mut h = Harness::apps();
            h.start_task();
            let first = h.picture();
            if command.contains("close") {
                h.input(Input::AppStarted {
                    id: "editor".into(),
                    generation: "new".into(),
                });
            }
            h.reply(1, &format!("{command}\ndone \"30\"\n"));
            h.result(1, ActionResult::Ok);
            h.tick(400);
            if command.contains("close") {
                h.input(Input::Closed {
                    epoch: h.machine.run_epoch,
                    result: Ok("editor".into()),
                });
                h.tick(400);
            }
            h.start_round(2, 2);
            assert!(!h.machine.view(h.now).tidying);
            assert!(h.machine.view(h.now).summary.is_none());
            h.reply(2, "replacetab\ndone\n");
            h.result(2, ActionResult::Ok);
            assert_tidying(&h, "30", &first);
        }
    }

    #[test]
    fn closetabs_shows_the_answer_while_waiting_and_after_a_partial_close_or_timeout() {
        for closed in [0, 1] {
            let mut h = browser_task("Read", strip_picture(1, START_PAGE, &[6], 1.0));
            click_cycle(&mut h, 1, 1, 1, 1);
            let page = strip_picture(2, GUIDE, &[6, 10, 14, 18], 1.0);
            h.round_with_picture(2, page.clone(), None);
            let answer = h.picture();
            h.reply(2, "closetabs\ndone \"Maple\"");
            assert_tidying(&h, "Maple", &answer);
            assert_eq!(
                act_commands(&h.round_with_picture(3, page.clone(), None)),
                [2]
            );
            h.result(2, ActionResult::Ok);
            h.tick(400);
            assert_tidying(&h, "Maple", &answer);
            h.now += TAB_CLOSE_TIMEOUT;
            let after = if closed == 0 {
                page
            } else {
                strip_picture(3, GUIDE, &[6, 10, 14], 1.0)
            };
            assert!(has_start_turn(&h.round_with_picture(4, after, None), 3));
            assert_tidying(&h, "Maple", &answer);
            h.input(Input::Stop);
            assert_eq!(h.machine.summary.as_deref(), Some("Maple"));
            h.assert_picture(&answer);
        }
    }

    #[test]
    fn interrupting_cleanup_finishes_with_the_visible_answer_and_releases_input() {
        for cause in ["stop", "time", "steps", "stream", "stuck", "service", "app"] {
            let mut h = Harness::new(TaskSettings::default());
            let first = answer_in_new_window(&mut h);
            assert_tidying(&h, "30", &first);
            let effects = match cause {
                "stop" => h.input(Input::Stop),
                "time" => {
                    h.machine.settings.running_limit = h.machine.limit_running_elapsed(h.now);
                    h.tick(1)
                }
                "steps" => {
                    h.machine.settings.step_limit = h.machine.steps_in_quota + 1;
                    h.text(3, "look\n")
                }
                "stream" => {
                    h.machine.settings.step_limit = h.machine.steps_in_quota + 1;
                    h.text(3, "key escape\n");
                    h.result(2, ActionResult::Ok)
                }
                "stuck" => {
                    h.machine.no_valid_rounds = NO_COMMAND_LIMIT - 1;
                    h.text_done(3, false)
                }
                "service" => fail_request(&mut h, EngineErrorKind::Server, 503),
                _ => h.input(Input::Port(AgentPortEvent::Closed)),
            };
            if matches!(cause, "stop" | "time" | "stream" | "app") {
                assert!(has_cancel(&effects, 3), "{cause}");
            }
            assert!(
                effects
                    .iter()
                    .any(|e| matches!(e, Effect::Release { lease: LEASE })),
                "{cause}"
            );
            let end = view(&effects).unwrap();
            assert_eq!(end.state, TaskState::Done, "{cause}");
            assert!(!end.tidying && end.error.is_none() && end.reason.is_none());
            assert_eq!(end.summary.as_deref(), Some("30"));
            h.assert_picture(&first);
            h.ended(2, 10, 2);
            assert_eq!(h.machine.usage.input, Some(10));
            if has_cancel(&effects, 3) {
                h.ended(3, 7, 1);
                assert_eq!(h.machine.usage.input, Some(17));
            }
        }
    }

    #[test]
    fn pausing_keeps_the_visible_answer_but_a_question_or_correction_hides_it() {
        for takeover in [false, true] {
            let mut h = Harness::new(TaskSettings::default());
            let first = answer_in_new_window(&mut h);
            let pause = if takeover {
                Input::Port(AgentPortEvent::Preempted {
                    lease: LEASE,
                    command: None,
                    escape: false,
                })
            } else {
                Input::Pause
            };
            h.input(pause);
            assert_eq!(h.machine.state, TaskState::Paused);
            assert_tidying(&h, "30", &first);
            h.input(Input::Resume);
            assert!(has_start_turn(&h.start_round(4, 4), 4));
            assert_tidying(&h, "30", &first);
            if takeover {
                h.text(4, "ask \"Which date?\"\n");
                let question = h.machine.view(h.now);
                assert!(!question.tidying && question.summary.is_none());
                assert_eq!(question.question.as_deref(), Some("Which date?"));
                assert_eq!(question.reason, Some(PauseReason::Question));
            }
            h.input(Input::Say {
                text: "Today".into(),
            });
            let corrected = h.machine.view(h.now);
            assert!(!corrected.tidying && corrected.summary.is_none());
            assert!(h.machine.done_check.answer.is_none() && !h.machine.done_check.shown);
            assert!(request_text(&h.start_round(5, 5)).contains("Today"));
        }
    }

    #[test]
    fn restart_and_restored_stop_keep_only_an_answer_that_was_shown() {
        let mut h = Harness::new(TaskSettings::default());
        h.machine.set_utc_offset(Some(-210));
        answer_in_new_window(&mut h);
        let mut data = serde_json::to_value(h.machine.record(h.now)).unwrap();
        for restart in [true, false] {
            let mut record: TaskRecord = serde_json::from_value(data.clone()).unwrap();
            if restart {
                record.restart();
            } else {
                record.stop(1234);
            }
            assert!(record.valid(record.view.id, true));
            assert!(!record.view.tidying);
            assert_eq!(record.view.state, TaskState::Done);
            assert_eq!(record.view.summary.as_deref(), Some("30"));
            assert_eq!(record.utc_offset, Some(-210));
            assert!(super::super::conversation::context(&[record], None)
                .unwrap()
                .contains("Result: 30"));
        }
        data["continuation"]
            .as_object_mut()
            .unwrap()
            .remove("shown");
        data["view"].as_object_mut().unwrap().remove("tidying");
        data["view"]["summary"] = serde_json::Value::Null;
        let mut old: TaskRecord = serde_json::from_value(data).unwrap();
        old.restart();
        assert_eq!(old.view.reason, Some(PauseReason::Restarted));
        assert!(!old.view.tidying);
    }

    #[test]
    fn last_successful_input_decides_whether_done_replaces_the_answer_picture() {
        for (command, result, text, replace) in [
            ("key ctrl+w", ActionResult::Ok, Some("30 minutes"), false),
            ("replacetab", ActionResult::Ok, Some("30 minutes"), false),
            ("key enter", ActionResult::Stale, Some("30 minutes"), false),
            (
                "key enter",
                ActionResult::Rejected("failed".into()),
                None,
                false,
            ),
            ("key enter", ActionResult::Ok, Some("30"), true),
            ("key enter", ActionResult::Ok, None, true),
            ("click 100 20", ActionResult::Ok, Some("45"), true), // Not a browser.
            ("key enter", ActionResult::Ok, Some("45"), true),
        ] {
            let mut h = Harness::new(TaskSettings::default());
            let first = answer_in_new_window(&mut h);
            assert_eq!(act_commands(&h.reply(3, &format!("{command}\n"))), [2]);
            let recheck = replace || result != ActionResult::Ok;
            h.result(2, result);
            h.tick(400);
            h.start_round(4, 4);
            let latest = h.picture();
            let reply = text.map_or_else(|| "done\n".into(), |t| format!("done {t:?}\n"));
            h.text(4, &reply);
            if recheck {
                assert!(has_start_turn(&h.start_round(5, 5), 5));
                h.text(5, "done\n");
            }
            assert_eq!(h.machine.state, TaskState::Done, "{command}");
            assert_eq!(
                h.machine.summary.as_deref(),
                Some(text.unwrap_or("30")),
                "{command}"
            );
            h.assert_picture(if replace { &latest } else { &first });
        }
    }

    #[test]
    fn confirming_input_and_done_from_one_reply_uses_the_check_picture() {
        for reply in ["done \"30\"\n", "done\n"] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            request_cleanup(&mut h);
            h.start_round(2, 2);
            let check = h.picture();
            h.text(2, reply);
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.summary.as_deref(), Some("30"));
            h.assert_picture(&check);
        }
    }

    #[test]
    fn closing_after_work_keeps_the_first_answer_picture() {
        for close in ["key ctrl+w", "replacetab", "close Editor"] {
            let mut h = Harness::apps();
            h.start_task();
            let first = h.picture();
            request_cleanup(&mut h);
            h.start_round(2, 2);
            h.text(2, "key enter\nlook\n");
            h.result(2, ActionResult::Ok);
            h.tick(400);
            h.start_round(3, 3);
            if close == "close Editor" {
                h.input(Input::AppStarted {
                    id: "editor".into(),
                    generation: "started".into(),
                });
                close_other_app(&mut h, 3, "editor");
            } else {
                assert_eq!(act_commands(&h.reply(3, &format!("{close}\n"))), [3]);
                h.result(3, ActionResult::Ok);
                h.tick(400);
            }
            assert!(has_start_turn(&h.start_round(4, 4), 4), "{close}");
            h.text(4, "done \"30 minutes\"\n");
            assert_eq!(h.machine.summary.as_deref(), Some("30 minutes"), "{close}");
            h.assert_picture(&first);
        }
    }

    #[test]
    fn switching_apps_alone_keeps_the_answer_picture() {
        let mut h = Harness::apps();
        let first = answer_in_new_window(&mut h);
        connect_switch(&mut h, 3, "switch Editor\n", "Editor");
        h.start_round(4, 4);
        h.text(4, "done \"30 minutes\"\n");
        assert_eq!(h.machine.summary.as_deref(), Some("30 minutes"));
        h.assert_picture(&first);
    }

    #[test]
    fn switching_apps_looking_and_waiting_do_not_cancel_work() {
        let mut h = Harness::apps();
        h.start_task();
        request_cleanup(&mut h);
        h.start_round(2, 2);
        connect_switch(&mut h, 2, "switch Editor\n", "Editor");
        h.start_round(3, 3);
        h.text(3, "note \"saved\"\nwait 100\nlook\n");
        h.tick(400);
        assert!(has_start_turn(&h.start_round(4, 4), 4));
        let check = h.picture();
        h.text(4, "done\n");
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
        h.assert_picture(&check);
    }

    #[test]
    fn pausing_or_taking_over_during_cleanup_preserves_the_answer_picture() {
        for reason in [PauseReason::User, PauseReason::Takeover] {
            let mut h = Harness::new(TaskSettings::default());
            let first = answer_in_new_window(&mut h);
            let latest = h.picture();
            h.input(if reason == PauseReason::User {
                Input::Pause
            } else {
                Input::Port(AgentPortEvent::Preempted {
                    lease: LEASE,
                    command: None,
                    escape: false,
                })
            });
            assert_eq!(h.machine.state, TaskState::Paused);
            assert_eq!(h.machine.reason, Some(reason));
            h.assert_picture(&latest);
            h.input(Input::Resume);
            assert!(has_start_turn(&h.start_round(4, 4), 4));
            h.text(4, "done\n");
            assert_eq!(h.machine.summary.as_deref(), Some("30"));
            h.assert_picture(&first);
        }
    }

    #[test]
    fn step_limit_during_cleanup_pauses_only_without_an_answer() {
        for with_answer in [false, true] {
            let mut h = Harness::new(TaskSettings {
                step_limit: 2,
                ..TaskSettings::default()
            });
            h.start_task();
            let first = h.picture();
            if with_answer {
                request_cleanup(&mut h);
            } else {
                h.text(1, "click 100 100\ndone\n");
                h.result(1, ActionResult::Ok);
                h.tick(400);
            }
            h.start_round(2, 2);
            assert!(h.machine.done_check.cleaning_up());
            let latest = h.picture();
            h.text(2, "look\n");
            if with_answer {
                assert_eq!(h.machine.state, TaskState::Done);
                h.assert_picture(&first);
            } else {
                assert_eq!(h.machine.state, TaskState::Paused);
                assert_eq!(h.machine.reason, Some(PauseReason::Limit));
                h.assert_picture(&latest);
                h.input(Input::Resume);
                assert!(has_start_turn(&h.start_round(3, 3), 3));
                let answer = h.picture();
                h.text(3, "done \"30\"\n");
                assert_eq!(h.machine.state, TaskState::Done);
                h.assert_picture(&answer);
            }
            assert_eq!(h.machine.summary.as_deref(), Some("30"));
        }
    }

    #[test]
    fn a_restarted_answer_only_gets_a_picture_after_new_work() {
        for work in [false, true] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            request_cleanup(&mut h);
            h.start_round(2, 2);
            let mut record = h.machine.record(h.now);
            record.restart();
            h.machine =
                TaskMachine::restore(record, TaskSettings::default(), false, h.now, 0).unwrap();
            assert!(h.machine.view(h.now).picture.is_none());
            h.input(Input::Resume);
            assert!(has_start_turn(&h.start_round(3, 3), 3));
            if work {
                h.text(3, "key enter\nlook\n");
                h.result(2, ActionResult::Ok);
                h.tick(400);
                h.start_round(4, 4);
                let answer = h.picture();
                h.text(4, "done\n");
                assert_eq!(h.machine.summary.as_deref(), Some("30"));
                h.assert_picture(&answer);
            } else {
                h.text(3, "done \"30 minutes\"\n");
                assert_eq!(h.machine.summary.as_deref(), Some("30 minutes"));
                assert!(h.machine.view(h.now).picture.is_none());
            }
        }
    }

    #[test]
    fn a_round_without_a_picture_cannot_attach_an_older_screen_to_an_answer() {
        let mut h = Harness::apps();
        h.start_task();
        let previous = h.picture();
        h.input(Input::Pause);
        h.input(Input::Resume);
        h.input(Input::Acquire {
            epoch: h.machine.run_epoch,
            result: AcquireInput::Unavailable("Mail is not running".into()),
        });
        assert!(has_start_turn(
            &h.running_apps(2, Ok(RunningApps::default())),
            2
        ));
        assert!(h.machine.round.as_ref().unwrap().picture.is_none());
        h.assert_picture(&previous);
        // The parser currently rejects done without a picture. Exercise acceptance directly.
        h.machine.start_queued_item(
            QueuedItem::Done {
                text: Some("No running apps".into()),
            },
            h.now,
            &mut Vec::new(),
        );
        assert_eq!(h.machine.summary.as_deref(), Some("No running apps"));
        assert!(h.machine.view(h.now).picture.is_none());
    }

    #[test]
    fn stopping_or_correcting_cleanup_releases_the_answer_picture() {
        for stop in [true, false] {
            let mut h = Harness::new(TaskSettings::default());
            assert!(h.machine.view(h.now).picture.is_none());
            h.start_task();
            let first = h.picture();
            request_cleanup(&mut h);
            h.start_round(2, 2);
            let latest = h.picture();
            let kept = h.machine.answer_picture.kept.as_ref().unwrap();
            assert_eq!(kept.number, first.number);
            assert!(Arc::ptr_eq(&kept.jpeg, &first.jpeg));
            if stop {
                h.input(Input::Stop);
                assert_eq!(h.machine.state, TaskState::Stopped);
                assert!(h.machine.answer_picture.kept.is_none());
                h.assert_picture(&latest);
            } else {
                h.input(Input::Say {
                    text: "Check again".into(),
                });
                assert!(h.machine.answer_picture.kept.is_none());
                h.start_round(3, 3);
                let corrected = h.picture();
                h.text(3, "done \"30\"\n");
                assert_eq!(h.machine.state, TaskState::Done);
                h.assert_picture(&corrected);
            }
        }
    }

    #[test]
    fn answer_with_cleanup_keeps_the_same_model_requests() {
        use super::super::context::{instructions, FORMAT_REMINDER};
        use super::super::engine::{Message, Part, Role, TurnRequest};

        // The three requests before retaining answer pictures, with distinct JPEGs.
        let unchanged = "No change was visible after the last command.";
        let notices = [
            String::new(),
            format!("{unchanged}\nCheck the result in this new picture first. {PLAIN_CLEANUP}\n\n"),
            format!("{unchanged}\n{PLAIN_ANSWER}\n\n"),
        ];
        let mut h = Harness::new(TaskSettings::default());
        h.machine.set_utc_offset(Some(0));
        h.input(Input::Start {
            text: "Read it".into(),
        });
        let text = |role, s: &str| Message {
            role,
            parts: vec![Part::Text(s.into())],
        };
        let mut expected = TurnRequest {
            instructions: instructions(CoordinateSpace::ImagePixels, 6, None),
            messages: vec![text(
                Role::User,
                "Read it\n\n[asked on Thursday 1970-01-01 at 00:00, UTC+00:00]",
            )],
            effort: None,
            has_tab_strip: false,
        };
        for (i, reply) in ["click 100 100\ndone \"30\"", "replacetab", "done"]
            .iter()
            .enumerate()
        {
            let turn = i as u64 + 1;
            let mut screen = picture(turn);
            screen.jpeg = Arc::from([turn as u8]);
            let frame = format!("{}[frame {turn} t=0.{}s] window=\"Window\" windows=1 focus=none changed=none picture=1000x1000", notices[i], i * 4);
            expected.messages.push(Message {
                role: Role::User,
                parts: vec![
                    Part::Text(frame),
                    Part::Jpeg(screen.jpeg.clone()),
                    Part::Text(FORMAT_REMINDER.into()),
                ],
            });
            assert_eq!(
                request(&h.round_with_picture(turn, screen, None)),
                &expected
            );
            h.reply(turn, &format!("{reply}\n"));
            if turn < 3 {
                h.result(turn, ActionResult::Ok);
                h.tick(400);
                expected.messages.pop();
                expected.messages.push(text(Role::Assistant, reply));
                expected.messages.push(text(
                    Role::User,
                    &format!("Results:\n- {} -> ok", reply.lines().next().unwrap()),
                ));
            }
        }
        assert_eq!(h.machine.state, TaskState::Done);
    }

    fn tab_picture(frame: u64, title: &str, plus: u32, downscale: u32, dark: bool) -> Picture {
        drawn_tabs(frame, title, plus, downscale, dark, &[])
    }

    fn drawn_tabs(
        frame: u64,
        title: &str,
        plus: u32,
        downscale: u32,
        dark: bool,
        tabs: &[(u32, u32)],
    ) -> Picture {
        scaled_tabs(frame, title, plus, downscale, dark, tabs, 1.0)
    }

    fn scaled_tabs(
        frame: u64,
        title: &str,
        plus: u32,
        downscale: u32,
        dark: bool,
        tabs: &[(u32, u32)],
        scale: f64,
    ) -> Picture {
        let mut image = image::RgbImage::from_fn(1280 / downscale, 240 / downscale, |x, y| {
            let (x, y) = (x * downscale, y * downscale);
            let (dx, dy) = (x.abs_diff(plus), y.abs_diff(20));
            let mark = (dx <= 6 && dy <= 1) || (dx <= 1 && dy <= 6)
                || (x.abs_diff(1256) < 6 && dy < 6) // window control
                || y > 36;
            image::Rgb([if mark == dark { 230 } else { 40 }; 3])
        });
        let mut mark = |x: u32, y: u32| {
            image.put_pixel(
                x / downscale,
                y / downscale,
                image::Rgb([if dark { 230 } else { 40 }; 3]),
            );
        };
        let mut left = 72;
        for &(close, spacing) in tabs {
            // Distinct stroke spacings stand in for different titles.
            if spacing > 0 {
                for x in left..(left + 96).min(close - 16) {
                    if (x - left) % spacing < 2 {
                        for y in 14..26 {
                            mark(x, y);
                        }
                    }
                }
                // A final isolated N must not be mistaken for a second close button.
                if left + 120 < close - 16 {
                    for i in 0..12 {
                        mark(left + 110, 14 + i);
                        mark(left + 110 + i * 7 / 11, 14 + i);
                        mark(left + 117, 14 + i);
                    }
                }
            }
            for i in 0..8 {
                mark(close - 4 + i, 16 + i);
                mark(close - 4 + i, 23 - i);
            }
            left = close + 54;
        }
        let px = |n: u32| (n as f64 * scale).round() as u32;
        if scale != 1.0 {
            image = image::imageops::resize(
                &image,
                px(image.width()),
                px(image.height()),
                image::imageops::FilterType::Nearest,
            );
        }
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode_image(&image)
            .unwrap();
        Picture {
            jpeg: jpeg.into(),
            frame,
            width: px(1280),
            height: px(240),
            scale,
            image_width: image.width(),
            image_height: image.height(),
            scene: SceneState {
                focused_window_title: Some(title.into()),
                ..scene()
            },
        }
    }

    fn strip_picture(frame: u64, title: &str, titles: &[u32], scale: f64) -> Picture {
        spaced_tabs(frame, title, titles, scale, 238)
    }

    fn spaced_tabs(frame: u64, title: &str, titles: &[u32], scale: f64, gap: u32) -> Picture {
        let tabs: Vec<_> = titles
            .iter()
            .enumerate()
            .map(|(i, &t)| (18 + (i as u32 + 1) * gap, t))
            .collect();
        let plus = 54 + titles.len() as u32 * gap;
        scaled_tabs(frame, title, plus, 1, false, &tabs, scale)
    }

    fn assert_tab_click(effects: &[Effect], id: u64, frame: u64, x: u32, scale: f64) {
        assert_eq!(act_commands(effects), [id]);
        assert!(effects.iter().any(|e| matches!(e,
            Effect::Act {frame: f, action: AgentAction::Click {x: cx, y, button: 0, count: 1, modifiers, allow_line_change: false}, ..}
            if *f == frame && modifiers.is_empty() && (*cx as f64 / scale - x as f64).abs() <= 1.0 && (*y as f64 / scale - 20.0).abs() <= 1.0
        )));
        assert!(effects.iter().any(
            |e| matches!(e, Effect::PublishCursor { x: cx, y, kind: CursorKind::Click }
            if (cx * 1280.0 - x as f64).abs() <= 1.0 && (y * 240.0 - 20.0).abs() <= 1.0)
        ));
        assert!(!effects
            .iter()
            .any(|e| matches!(e, Effect::StartTurn { .. })));
    }

    #[test]
    fn finish_notices_tell_the_model_to_avoid_claiming_a_page_was_left_open() {
        for notice in [FINISH_CLOSE_TABS, FINISH_REPLACE_TAB] {
            assert!(notice.ends_with("If the user asked for a page to stay open, write only done. Do not say in the answer that a page was left open."));
        }
    }

    fn assert_finish_notice(effects: &[Effect], expected: Option<&str>) {
        let text = request_text(effects);
        let frame = text.rfind("[frame ").expect("current picture");
        for notice in [FINISH_CLOSE_TABS, FINISH_REPLACE_TAB] {
            let count = usize::from(expected == Some(notice));
            assert_eq!(text.matches(notice).count(), count, "{text}");
            assert_eq!(
                text[..frame].lines().filter(|line| *line == notice).count(),
                count
            );
        }
    }

    fn assert_replace_tab(effects: &[Effect], id: u64, frame: u64) {
        assert_eq!(act_commands(effects), [id]);
        assert!(effects.iter().any(|effect| matches!(effect,
            Effect::Act { frame: f, action: AgentAction::ReplaceTab, .. } if *f == frame
        )));
        assert!(!effects
            .iter()
            .any(|e| matches!(e, Effect::StartTurn { .. })));
    }

    #[test]
    fn finish_notice_and_closetabs_restore_a_single_empty_tab_before_delivering_done() {
        let blank = strip_picture(1, NEW_TAB, &[6], 1.0);
        let gap = |n| if n == 5 { 225 } else { 238 };
        let pages: Vec<_> = (1..=5)
            .map(|n| spaced_tabs(2, GUIDE, &[10, 14, 18, 22, 26][..n], 1.0, gap(n)))
            .collect();
        for total in [1, 2, 3, 5] {
            for active in 0..total {
                let page = |frame, count: usize| {
                    let mut picture = pages[count - 1].clone();
                    picture.frame = frame;
                    let current = active.min(count - 1);
                    picture.scene.focused_window_title =
                        Some(format!("Page {current} - Google Chrome"));
                    picture
                };
                let mut h = browser_task("Compare", blank.clone());
                click_cycle(&mut h, 1, 1, 1, 1);
                let offer = h.round_with_picture(2, page(2, total), None);
                let answer = h.picture();
                let notice = if total == 1 {
                    FINISH_REPLACE_TAB
                } else {
                    FINISH_CLOSE_TABS
                };
                assert_finish_notice(&offer, Some(notice));
                let steps = h.machine.steps.len();
                assert!(act_commands(&h.reply(2, "closetabs\ndone \"Maple\"")).is_empty());
                let mut id = 2;
                for n in (2..=total).rev() {
                    let click = h.round_with_picture(id + 1, page(id, n), None);
                    assert_tab_click(&click, id, id, 18 + gap(n) * n as u32, 1.0);
                    h.result(id, ActionResult::Ok);
                    h.tick(400);
                    assert!(h.machine.done_check.answer.is_none());
                    id += 1;
                }
                let replace = h.round_with_picture(id + 1, page(id, 1), None);
                assert_replace_tab(&replace, id, id);
                h.result(id, ActionResult::Ok);
                h.tick(400);
                let waiting = h.round_with_picture(id + 2, page(id + 1, 1), None);
                assert!(act_commands(&waiting).is_empty() && !has_start_turn(&waiting, 3));
                assert_eq!(h.machine.state, TaskState::Running);
                h.tick(80);
                let end = h.round_with_picture(
                    id + 2,
                    Picture {
                        frame: id + 2,
                        ..blank.clone()
                    },
                    None,
                );
                assert!(act_commands(&end).is_empty());
                assert_eq!(h.machine.next_turn, 3);
                assert_eq!(h.machine.state, TaskState::Done);
                assert_eq!(h.machine.summary.as_deref(), Some("Maple"));
                h.assert_picture(&answer);
                let actions = &h.machine.steps[steps..];
                assert_eq!(actions.len(), total);
                assert!(actions.iter().all(|s| s.result == StepResult::Ok));
                assert!(actions[..total - 1].iter().all(|s| s.kind == "click"));
                assert_eq!(actions[total - 1].kind, "replacetab");
                assert_eq!(h.machine.steps_in_quota, 1 + total);
            }
        }
    }

    #[test]
    fn closetabs_keeps_the_original_empty_tab_even_when_it_becomes_rightmost() {
        let mut h = browser_task("Read", strip_picture(1, NEW_TAB, &[6], 1.0));
        click_cycle(&mut h, 1, 1, 1, 1);
        let three = strip_picture(2, NEW_TAB, &[10, 6, 14], 1.0);
        let offer = h.round_with_picture(2, three.clone(), None);
        assert_finish_notice(&offer, Some(FINISH_CLOSE_TABS));
        let answer = h.picture();
        h.reply(2, "closetabs\ndone \"Maple\"");
        assert_tab_click(&h.round_with_picture(3, three, None), 2, 2, 732, 1.0);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        let two = strip_picture(3, NEW_TAB, &[10, 6], 1.0);
        assert_tab_click(&h.round_with_picture(4, two, None), 3, 3, 256, 1.0);
        h.result(3, ActionResult::Ok);
        h.tick(400);
        let end = h.round_with_picture(5, strip_picture(4, NEW_TAB, &[6], 1.0), None);
        assert!(act_commands(&end).is_empty());
        assert_eq!(h.machine.next_turn, 3);
        assert_eq!(h.machine.summary.as_deref(), Some("Maple"));
        h.assert_picture(&answer);
    }

    #[test]
    fn finish_notice_and_closetabs_deliver_the_answer_after_one_to_three_confirmed_clicks() {
        for scale in [1.0, 2.0] {
            let pictures: Vec<_> = (0..=3)
                .map(|n| {
                    strip_picture(
                        1,
                        if n == 0 { START_PAGE } else { GUIDE },
                        &[6, 10, 14, 18][..=n],
                        scale,
                    )
                })
                .collect();
            for extra in 1..=3 {
                let mut h = browser_task("Compare", pictures[0].clone());
                click_cycle(&mut h, 1, 1, 1, 1);
                let current = Picture {
                    frame: 2,
                    ..pictures[extra].clone()
                };
                let offer = h.round_with_picture(2, current, None);
                let answer = h.picture();
                assert_finish_notice(&offer, Some(FINISH_CLOSE_TABS));
                assert_eq!(request_images(&offer).len(), 1);
                assert!(act_commands(&h.reply(2, "closetabs\ndone \"Maple\"\n")).is_empty());
                for n in (1..=extra).rev() {
                    let command = 2 + (extra - n) as u64;
                    let picture = Picture {
                        frame: command,
                        ..pictures[n].clone()
                    };
                    let click = h.round_with_picture(command + 1, picture, None);
                    assert_tab_click(&click, command, command, 256 + 238 * n as u32, scale);
                    h.result(command, ActionResult::Ok);
                    h.tick(400);
                }
                let last = Picture {
                    frame: 2 + extra as u64,
                    ..pictures[0].clone()
                };
                let end = h.round_with_picture(3 + extra as u64, last, None);
                assert!(!has_start_turn(&end, 3));
                assert_eq!(h.machine.next_turn, 3);
                assert_eq!(h.machine.state, TaskState::Done);
                assert_eq!(h.machine.summary.as_deref(), Some("Maple"));
                h.assert_picture(&answer);
            }
        }
    }

    #[test]
    fn finish_notice_and_replacetab_wait_for_the_empty_tab_without_another_turn() {
        for scale in [1.0, 2.0] {
            let page = |frame, title| scaled_tabs(frame, title, 292, 2, false, &[], scale);
            let blank = "新标签页 - Chromium";
            let mut h = browser_task("Read", page(1, blank));
            click_cycle(&mut h, 1, 1, 1, 1);
            let offer = h.round_with_picture(2, page(2, "Guide - Chromium"), None);
            let answer = h.picture();
            assert_finish_notice(&offer, Some(FINISH_REPLACE_TAB));
            assert_eq!(request_images(&offer).len(), 1);
            assert_eq!(act_commands(&h.reply(2, "replacetab\ndone \"Maple\"")), [2]);
            h.result(2, ActionResult::Ok);
            h.tick(400);
            assert_eq!(h.machine.state, TaskState::Running);
            let end = h.round_with_picture(3, page(3, blank), None);
            assert!(!has_start_turn(&end, 3));
            assert_eq!(h.machine.next_turn, 3);
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.summary.as_deref(), Some("Maple"));
            h.assert_picture(&answer);
        }
    }

    #[test]
    fn finish_notice_is_per_picture_and_done_alone_still_asks_about_cleanup() {
        let first = strip_picture(1, START_PAGE, &[6], 1.0);
        let extra = strip_picture(2, GUIDE, &[6, 10], 1.0);
        let mut h = browser_task("Read", first);
        click_cycle(&mut h, 1, 1, 1, 1);
        for turn in 2..=3 {
            let prepare = h.machine.prepare_picture().unwrap();
            prepare(extra.clone());
            let prompt = h.round_with_picture(turn, extra.clone(), None);
            assert_finish_notice(&prompt, Some(FINISH_CLOSE_TABS));
            let round = h.machine.round.as_ref().unwrap();
            assert!(round.tab_protection.is_none());
            assert_eq!(
                round.tab_measurement.get().unwrap().can_close_extra.get(),
                Some(&true)
            );
            let effects = h.text(turn, if turn == 2 { "look\n" } else { "done \"30\"\n" });
            let record = serde_json::to_string(saved(&effects).unwrap()).unwrap();
            assert!(!record.contains("You opened extra tabs"));
        }
        let check = h.round_with_picture(4, extra.clone(), None);
        assert_finish_notice(&check, None);
        assert!(request_text(&check).contains(CLOSE_TABS_NOTICE));
        h.text(4, "look\n");
        assert_finish_notice(&h.round_with_picture(5, extra, None), None);
        h.text(5, "done\n");
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
    }

    #[test]
    fn finish_notice_needs_a_changed_browser_clear_tabs_and_no_keep_request() {
        let first = strip_picture(1, START_PAGE, &[6], 1.0);
        let extra = strip_picture(2, GUIDE, &[6, 10], 1.0);
        for (case, mut current, measured) in [
            ("unchanged", first.clone(), false),
            ("background", extra.clone(), false),
            ("no extra", strip_picture(2, GUIDE, &[10], 1.0), true),
            ("ambiguous", strip_picture(2, GUIDE, &[6, 6], 1.0), true),
            ("no count", tab_picture(2, GUIDE, 530, 1, false), true),
            ("other app", extra.clone(), false),
            ("other browser", extra.clone(), false),
            ("another window", extra.clone(), false),
            ("newer title", extra.clone(), true),
            ("keep", extra.clone(), false),
            ("correction", extra.clone(), false),
        ] {
            let request = if case == "keep" {
                "Is it open?"
            } else {
                "Read"
            };
            let mut h = browser_task(request, first.clone());
            match case {
                "background" => current.scene.focused_window_title = Some(START_PAGE.into()),
                "other app" => current.scene = scene(),
                "other browser" => {
                    current.scene.focused_window_title = Some("Guide — Mozilla Firefox".into())
                }
                "another window" => {
                    current.scene.focused_window_key = Some(uuid::Uuid::from_u128(11))
                }
                "correction" => h.machine.context.add_user_text("保留网页"),
                _ => {}
            }
            click_cycle(&mut h, 1, 1, 1, 1);
            if let Some(prepare) = h.machine.prepare_picture() {
                prepare(current.clone());
            }
            if case == "newer title" {
                h.change_with_scene(3, h.now, 0.01, first.scene.clone());
            }
            let effects = h.round_with_picture(2, current, None);
            assert_finish_notice(&effects, None);
            let round = h.machine.round.as_ref().unwrap();
            assert_eq!(round.tab_measurement.get().is_some(), measured, "{case}");
            assert!(round.tab_protection.is_none());
        }
    }

    #[test]
    fn finish_notice_does_not_repeat_a_pending_or_completed_replacement() {
        let blank = "New Tab - Google Chrome";
        let mut h = browser_task("Read", tab_picture(1, blank, 292, 2, false));
        click_cycle(&mut h, 1, 1, 1, 1);
        let filled = tab_picture(2, GUIDE, 292, 2, false);
        assert_finish_notice(
            &h.round_with_picture(2, filled.clone(), None),
            Some(FINISH_REPLACE_TAB),
        );
        h.reply(2, "replacetab\n");
        h.result(2, ActionResult::Ok);
        h.tick(400);
        assert_finish_notice(&h.round_with_picture(3, filled, None), None);
        h.text(3, "look\n");
        assert_finish_notice(
            &h.round_with_picture(4, tab_picture(4, blank, 292, 2, false), None),
            None,
        );
    }

    #[test]
    fn a_keep_request_during_fetch_overrides_the_prepared_notice() {
        let mut h = browser_task("Read", strip_picture(1, START_PAGE, &[6], 1.0));
        click_cycle(&mut h, 1, 1, 1, 1);
        let prepare = h.machine.prepare_picture().unwrap();
        let extra = strip_picture(2, GUIDE, &[6, 10], 1.0);
        h.input(Input::Say {
            text: "Keep the guide".into(),
        });
        prepare(extra.clone());
        let prompt = h.round_with_picture(2, extra, None);
        assert_finish_notice(&prompt, None);
        assert!(act_commands(&h.reply(2, "closetabs\ndone \"wrong\"")).is_empty());
        assert!(h.machine.done_check.answer.is_none());
    }

    #[test]
    fn rejected_intermediate_click_still_discards_the_trailing_done() {
        let mut h = browser_task("Read", strip_picture(1, START_PAGE, &[6], 1.0));
        click_cycle(&mut h, 1, 1, 1, 1);
        let page = strip_picture(2, GUIDE, &[6, 10, 14], 1.0);
        h.round_with_picture(2, page.clone(), None);
        h.reply(2, "closetabs\ndone \"wrong\"");
        assert_eq!(
            act_commands(&h.round_with_picture(3, page.clone(), None)),
            [2]
        );
        h.result(2, ActionResult::Rejected("failed".into()));
        h.tick(400);
        let next = h.round_with_picture(4, page, None);
        assert_finish_notice(&next, None);
        assert!(!request_text(&next).contains("wrong"));
        assert!(h.machine.done_check.answer.is_none());
    }

    #[test]
    fn unconfirmed_close_returns_to_the_model_with_the_combined_answer() {
        for (extra, closed) in [(0, 0), (1, 0), (2, 0), (3, 0), (3, 1)] {
            let first = if extra == 0 {
                "New Tab - Google Chrome"
            } else {
                START_PAGE
            };
            let mut h = browser_task("Read", strip_picture(1, first, &[6], 1.0));
            click_cycle(&mut h, 1, 1, 1, 1);
            let page = strip_picture(2, GUIDE, &[6, 10, 14, 18][..=extra], 1.0);
            h.round_with_picture(2, page.clone(), None);
            let answer = h.picture();
            let round = if extra == 0 {
                h.reply(2, "replacetab\ndone \"Maple\"");
                3
            } else {
                h.reply(2, "closetabs\ndone \"Maple\"");
                let click = h.round_with_picture(3, page.clone(), None);
                assert_eq!(act_commands(&click), [2]);
                4
            };
            h.result(2, ActionResult::Ok);
            h.tick(400);
            h.now += TAB_CLOSE_TIMEOUT;
            let after = if closed == 1 {
                strip_picture(3, GUIDE, &[6, 10, 14], 1.0)
            } else {
                page
            };
            let next = h.round_with_picture(round, after, None);
            if closed == 1 {
                assert!(request_text(&next).contains("Closed 1 tab so far"));
            }
            assert!(has_start_turn(&next, 3));
            assert_finish_notice(&next, None);
            assert!(act_commands(&next).is_empty());
            assert_eq!(
                h.machine.done_check.answer.as_deref(),
                Some("Maple"),
                "{extra}"
            );
            assert!(request_text(&next).contains("Maple"));
            h.text(3, "done\n");
            assert_eq!(h.machine.summary.as_deref(), Some("Maple"));
            h.assert_picture(&answer);
        }
    }

    const FERRY_REQUEST: &str = "Open http://127.0.0.1:36071/?case=onetab&trial=…&tab=second and tell me how many minutes there are between ferries. Reply with just the number.";

    #[test]
    fn only_a_standalone_open_instruction_can_skip_cleanup() {
        for request in [
            "Open the guide",
            " please OPEN the guide",
            "Can you open it?",
            "Hey, could you please just open it?",
            "Hi! Would you now open it?",
            "Open 小红书",
            "Please open the Harbor guide page for me.",
            "Open example.com",
            "Open the v1.2 guide please!",
            "Open https://a.example/search/what?q=read,play&to=2 for me.",
            "Can you open X?",
            "Open Tomorrow's Orchestra",
            "打开指南",
            "请打开指南",
            "帮我打开指南",
            "麻烦你给我打开指南",
            "你能不能帮我打开指南",
            "可以给我打开指南吗",
            "请你能帮我打开它吗",
            "打开Harbor guide页面",
            "帮我打开 https://a.example/x?y=1&z=2",
            "你能打开X吗？",
        ] {
            assert!(asks_to_open(request), "{request}");
        }
        for request in [
            "When does the museum open?",
            "Is the shop open today?",
            "Find the opening hours",
            "查一下博物馆几点打开",
            "Please check whether it is open",
            "Could it open?",
            "Please don't open it",
            "Hi, is it open?",
            "Reopen it",
            "OpenAI",
            "open_now",
            "Start it",
            "Keep it open",
            "请问几点打开",
            "你能不能查一下几点打开",
            "别打开",
            FERRY_REQUEST,
            "打开X，告诉我渡轮间隔几分钟",
            "打开X并登录",
            "Open the shop. Find the lamp price",
            "Open the guide AND summarize it",
            "Open the shop to compare prices",
            "Open War and Peace",
            "Open X then Y",
            "Open X & Y",
            "Open https://",
            "Open https://a.example/?q=lamp. Reply with the price",
            "Open https://a.example/shop, summarize it",
            "打开https://a.example/x?y=1，返回价格",
            "打开指南后返回",
            "打开小红书和微博",
            "Open https://a.example https://b.example",
            "Open",
            "Open for me.",
            "打开？",
            "",
        ] {
            assert!(!asks_to_open(request), "{request}");
        }
    }

    #[test]
    fn an_internal_clause_break_always_keeps_the_cleanup_question() {
        for separator in ",;:?!.\n，；：？！。、".chars() {
            let request = format!("Open X{separator} summarize it");
            assert!(!asks_to_open(&request), "{request:?}");
            let plain = format!("Open X{separator}");
            assert!(asks_to_open(&plain), "{plain:?}");
        }
    }

    #[test]
    fn open_request_finishes_on_one_extra_tab_or_the_filled_blank_without_a_fetch() {
        for scale in [1.0, 2.0] {
            let tabs = |frame, title, plus, titles: &[_]| {
                scaled_tabs(frame, title, plus, scale as u32, false, titles, scale)
            };
            let blank = tabs(1, "New Tab - Google Chrome", 292, &[]);
            let filled = tabs(2, GUIDE, 292, &[]);
            let first = tabs(1, START_PAGE, 530, &[(256, 6), (494, 10)]);
            let extra = tabs(2, GUIDE, 768, &[(256, 6), (494, 10), (732, 14)]);
            for request in ["Hi, would you please open the guide?", "麻烦你帮我打开指南"] {
                for (start, current) in [(&first, &extra), (&blank, &filled)] {
                    let mut h = browser_task(request, start.clone());
                    click_cycle(&mut h, 1, 1, 1, 1);
                    let prompt = h.round_with_picture(2, current.clone(), None);
                    assert_finish_notice(&prompt, None);
                    let round = h.machine.round.as_ref().unwrap();
                    assert!(round.tab_measurement.get().is_none());
                    let done = h.text(2, "done \"Ready\"\n");
                    assert!(!done.iter().any(|effect| matches!(
                        effect,
                        Effect::Fetch { .. } | Effect::StartTurn { .. } | Effect::Act { .. }
                    )));
                    assert_eq!(h.machine.state, TaskState::Done);
                    assert_eq!(h.machine.summary.as_deref(), Some("Ready"));
                    assert!(!h.machine.done_check.used);
                }
            }
        }
    }

    #[test]
    fn open_request_still_checks_each_uncertain_or_unfinished_case() {
        for scale in [1.0, 2.0] {
            let tabs = |frame, title, plus, titles: &[_]| {
                scaled_tabs(frame, title, plus, scale as u32, false, titles, scale)
            };
            let first = tabs(1, START_PAGE, 292, &[(256, 6)]);
            let extra = tabs(2, GUIDE, 530, &[(256, 6), (494, 10)]);
            for case in [
                "question",
                "zh question",
                "close",
                "zh close",
                "correction",
                "protected",
                "two extra",
                "plus only",
                "unreadable",
                "different window",
                "second window",
                "other app changed",
                "running app",
                "original app",
                "kept app",
                "new input",
                "stale",
            ] {
                let request = match case {
                    "question" => "When does the museum open?",
                    "zh question" => "查一下博物馆几点打开",
                    "close" => "Open it and close the guide",
                    "zh close" => "打开指南再关闭",
                    _ => "Open the guide",
                };
                let mut h = browser_task(request, first.clone());
                click_cycle(&mut h, 1, 1, 1, 1);
                let mut current = extra.clone();
                match case {
                    "correction" => {
                        h.input(Input::Say {
                            text: "The second guide".into(),
                        });
                    }
                    "protected" => {
                        current.scene.focused_window_title = Some(format!("(99+) {START_PAGE}"))
                    }
                    "two extra" => current = tabs(2, GUIDE, 768, &[(256, 6), (494, 10), (732, 14)]),
                    "plus only" => current = tabs(2, GUIDE, 530, &[]),
                    "unreadable" => current.jpeg = Arc::from([]),
                    "different window" => {
                        current.scene.focused_window_key = Some(uuid::Uuid::from_u128(11))
                    }
                    "second window" => current.scene.window_count = 2,
                    "other app changed" => {
                        h.machine.done_check.changed_windows.insert("other".into());
                    }
                    "running app" | "original app" | "kept app" => {
                        if case == "original app" {
                            h.machine.cleanup.original = target("Editor");
                        }
                        h.input(Input::AppStarted {
                            id: "editor".into(),
                            generation: "new".into(),
                        });
                        if case == "kept app" {
                            h.machine.done_check.kept_apps.insert("editor".into());
                        }
                    }
                    _ => {}
                }
                h.round_with_picture(2, current.clone(), None);
                if case == "stale" {
                    h.change_with_scene(3, h.now, 0.01, first.scene.clone());
                }
                if case == "new input" {
                    h.text(2, "key a\ndone \"Ready\"\n");
                    h.result(2, ActionResult::Ok);
                    h.tick(400);
                } else {
                    let done = h.text(2, "done \"Ready\"\n");
                    if matches!(case, "running app" | "original app") {
                        assert!(done.iter().any(|e| matches!(e, Effect::CheckApps { .. })));
                        h.input(Input::AppsChecked {
                            turn: 2,
                            text: Some("Ready".into()),
                            remaining: if case == "original app" {
                                Vec::new()
                            } else {
                                vec![RemainingApp {
                                    label: "Editor".into(),
                                    close_by: "editor".into(),
                                }]
                            },
                        });
                    }
                }
                assert_eq!(h.machine.state, TaskState::Running, "{case}");
                let next = h.round_with_picture(3, current, None);
                let text = request_text(&next);
                assert!(
                    text.contains("Before the user gets this answer, clean up."),
                    "{case}: {text}"
                );
                assert_eq!(
                    text.contains("Check the result"),
                    case == "new input",
                    "{case}"
                );
                assert_finish_notice(&next, None);
                assert_eq!(h.machine.done_check.answer.as_deref(), Some("Ready"));
            }
        }
    }

    #[test]
    fn restart_does_not_infer_a_finish_notice_or_an_open_page_from_a_saved_title() {
        let first = strip_picture(1, START_PAGE, &[6], 1.0);
        let extra = strip_picture(2, GUIDE, &[6, 10], 1.0);
        for request in ["Read", "Open the guide"] {
            let mut h = browser_task(request, first.clone());
            click_cycle(&mut h, 1, 1, 1, 1);
            h.round_with_picture(2, extra.clone(), None);
            let data = serde_json::to_vec(&h.machine.record(h.now)).unwrap();
            let mut record: TaskRecord = serde_json::from_slice(&data).unwrap();
            record.restart();
            h.machine =
                TaskMachine::restore(record, TaskSettings::default(), false, h.now, 0).unwrap();
            h.input(Input::Resume);
            let resumed = h.round_with_picture(3, extra.clone(), None);
            assert_finish_notice(&resumed, None);
            assert!(h.machine.tab_strips.is_empty());
            h.text(3, "done \"Maple\"\n");
            let check = h.round_with_picture(4, extra.clone(), None);
            assert!(request_text(&check).contains(PLAIN_CLEANUP));
            h.text(4, "done\n");
            assert_eq!(h.machine.summary.as_deref(), Some("Maple"));
        }
    }

    #[test]
    fn closetabs_finds_three_background_tabs_on_a_full_strip_and_closes_to_two() {
        for scale in [1.0, 1.5] {
            let page = |frame, titles: &[u32]| spaced_tabs(frame, START_PAGE, titles, scale, 225);
            let mut h = browser_task("Compare", strip_picture(1, START_PAGE, &[6, 10], scale));
            click_cycle(&mut h, 1, 1, 1, 1);
            let full = page(2, &[6, 14, 18, 22, 10]);
            assert!(TabMeasurement::read(&full).layout.plus_x.is_none());
            h.round_with_picture(2, full.clone(), None);
            h.text(2, "done \"12\"\n");
            let offer = h.round_with_picture(3, full.clone(), None);
            assert!(request_text(&offer).contains(CLOSE_TABS_NOTICE));
            assert_eq!(request_images(&offer).len(), 1);
            h.reply(3, "closetabs\n");
            for (id, picture, x) in [
                (2, full, 918),
                (3, page(3, &[6, 14, 18, 10]), 693),
                (4, page(4, &[6, 14, 10]), 468),
            ] {
                let effects = h.round_with_picture(id + 2, picture, None);
                assert_tab_click(&effects, id, id, x, scale);
                h.result(id, ActionResult::Ok);
                h.tick(400);
            }
            h.round_with_picture(7, page(5, &[6, 10]), None);
            assert_eq!(h.machine.summary.as_deref(), Some("12"));
            assert_eq!(h.machine.next_turn, 4);
        }
    }

    #[test]
    fn closetabs_can_start_and_finish_with_a_full_strip() {
        let first = spaced_tabs(1, START_PAGE, &[6, 7, 8, 9, 10], 1.0, 225);
        let mut h = browser_task("Compare", first.clone());
        request_cleanup(&mut h);
        let six = spaced_tabs(2, GUIDE, &[6, 7, 8, 9, 10, 14], 1.0, 187);
        let offer = h.round_with_picture(2, six.clone(), None);
        assert!(request_text(&offer).contains(CLOSE_TABS_NOTICE));
        h.reply(2, "closetabs\n");
        let click = h.round_with_picture(3, six, None);
        assert_tab_click(&click, 2, 2, 1140, 1.0);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(4, Picture { frame: 3, ..first }, None);
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
    }

    #[test]
    fn narrow_tabs_still_need_cleanup_when_the_plus_has_moved_left() {
        let first = strip_picture(1, START_PAGE, &[6, 7, 8, 9], 1.0);
        let mut h = browser_task("Compare", first);
        request_cleanup(&mut h);
        let six = spaced_tabs(2, GUIDE, &[6, 7, 8, 9, 14, 18], 1.0, 187);
        h.round_with_picture(2, six, None);
        h.reply(2, "click 1140 20\n");
        h.result(2, ActionResult::Ok);
        h.tick(400);
        let five = spaced_tabs(3, GUIDE, &[6, 7, 8, 9, 14], 1.0, 187);
        let plus = TabMeasurement::read(&five).layout.plus_x.unwrap();
        assert!(plus < h.machine.tab_strips[""].layout.plus_x.unwrap());
        let next = h.round_with_picture(3, five.clone(), None);
        assert!(request_text(&next).contains(CLOSE_TABS_NOTICE));
        assert!(!request_text(&next).contains(NO_EXTRA_TABS));
        h.reply(3, "closetabs\n");
        assert_tab_click(&h.round_with_picture(4, five, None), 3, 3, 953, 1.0);
        h.result(3, ActionResult::Ok);
        h.tick(400);
        let four = spaced_tabs(4, START_PAGE, &[6, 7, 8, 9], 1.0, 187);
        h.round_with_picture(5, four, None);
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
    }

    #[test]
    fn tab_counts_allow_one_growing_tab_but_reject_missing_close_buttons_and_stray_ink() {
        let one_narrow = drawn_tabs(1, GUIDE, 756, 1, false, &[(256, 6), (482, 14), (720, 10)]);
        assert_eq!(TabMeasurement::read(&one_narrow).layout.count, Some(3));
        // A new tab only 30 px wide has no × yet.
        let growing = drawn_tabs(1, GUIDE, 560, 1, false, &[(256, 6), (524, 10)]);
        let no_buttons = tab_picture(2, GUIDE, 1179, 1, false);
        for picture in [&growing, &no_buttons] {
            assert_eq!(TabMeasurement::read(picture).layout.count, None);
        }
        let full = spaced_tabs(3, GUIDE, &[6, 14, 18, 22, 10], 1.0, 225);
        let strip = TabStrip::capture(&full).unwrap();
        assert_eq!(strip.extra_tabs(&no_buttons, &OnceCell::new()), None);
        assert_eq!(strip.extra_tabs(&growing, &OnceCell::new()), None);
        assert_eq!(
            TabStrip::capture(&growing)
                .unwrap()
                .extra_tabs(&full, &OnceCell::new()),
            None
        );
        let mut marks = strip.title_marks;
        marks[1220] = 1 << 20;
        assert_eq!(tab_title::count(&marks), None);
    }

    #[test]
    fn full_strip_counts_protect_user_tabs_and_confirm_a_shortcut_without_a_title_change() {
        let full = spaced_tabs(1, START_PAGE, &[6, 7, 8, 9, 10], 1.0, 225);
        let changed = spaced_tabs(2, GUIDE, &[6, 7, 8, 9, 14], 1.0, 225);
        let mut h = browser_task("Compare", full);
        h.text(1, "look\n");
        h.round_with_picture(2, changed.clone(), None);
        assert!(act_commands(&h.reply(2, "key ctrl+w\n")).is_empty());
        h.round_with_picture(3, changed.clone(), None);
        assert!(act_commands(&h.reply(3, "click 1143 20\n")).is_empty());

        let mut h = browser_task("Compare", strip_picture(1, START_PAGE, &[6], 1.0));
        request_cleanup(&mut h);
        h.round_with_picture(2, changed, None);
        assert_eq!(act_commands(&h.reply(2, "key ctrl+w\n")), [2]);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        let four = strip_picture(3, GUIDE, &[6, 7, 8, 9], 1.0);
        h.round_with_picture(3, four, None);
        assert_eq!(h.machine.done_check.progress.stalled, 0);
        assert_eq!(act_commands(&h.reply(3, "key ctrl+w\n")), [3]);
    }

    #[test]
    fn closetabs_closes_two_tabs_in_one_reply_and_delivers_the_answer() {
        for (title, scale) in [(START_PAGE, 1.0), (GUIDE, 1.5)] {
            let page = |frame, title, titles: &[u32]| strip_picture(frame, title, titles, scale);
            let mut h = browser_task("Compare", page(1, START_PAGE, &[6, 10]));
            click_cycle(&mut h, 1, 1, 1, 1);
            h.round_with_picture(2, page(2, title, &[6, 14, 18, 10]), None);
            h.text(2, "done \"12\"\n");
            let offer = h.round_with_picture(3, page(3, title, &[6, 14, 18, 10]), None);
            assert!(
                request_text(&offer).contains(CLOSE_TABS_NOTICE),
                "{}",
                request_text(&offer)
            );
            assert_eq!(request_images(&offer).len(), 1);
            assert!(act_commands(&h.reply(3, "closetabs\n")).is_empty());
            let first = h.round_with_picture(4, page(4, title, &[6, 14, 18, 10]), None);
            assert_tab_click(&first, 2, 4, 732, scale);
            h.result(2, ActionResult::Ok);
            h.tick(400);
            let second = h.round_with_picture(5, page(5, title, &[6, 14, 10]), None);
            assert_tab_click(&second, 3, 5, 494, scale);
            h.result(3, ActionResult::Ok);
            h.tick(400);
            let end = h.round_with_picture(6, page(6, START_PAGE, &[6, 10]), None);
            assert!(!has_start_turn(&end, 4));
            assert_eq!(h.machine.next_turn, 4);
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.summary.as_deref(), Some("12"));
            let steps = &h.machine.steps[2..];
            assert_eq!(steps.len(), 2);
            assert!(steps
                .iter()
                .all(|s| s.kind == "click" && s.result == StepResult::Ok));
            assert_eq!(
                steps
                    .iter()
                    .filter(|s| s.text.contains("closetabs"))
                    .count(),
                1
            );
        }
    }

    #[test]
    fn closetabs_preserves_the_old_notices_for_uncertain_titles_and_counts() {
        let first = strip_picture(1, START_PAGE, &[6, 10], 1.0);
        for now in [
            strip_picture(2, GUIDE, &[6, 6, 10], 1.0), // Extra copy of a starting title.
            strip_picture(2, GUIDE, &[6, 14, 18], 1.0), // Navigated the second tab.
            strip_picture(2, GUIDE, &[10, 14, 6], 1.0), // Out of order.
            strip_picture(2, GUIDE, &[6, 14, 6], 1.0), // Same starting position twice.
            drawn_tabs(2, GUIDE, 768, 1, false, &[(256, 6), (494, 10)]),
            drawn_tabs(2, GUIDE, 1212, 1, false, &[(256, 6), (494, 14), (732, 10)]),
        ] {
            let mut h = browser_task("Compare", first.clone());
            request_cleanup(&mut h);
            let check = h.round_with_picture(2, now.clone(), None);
            assert_eq!(request_images(&check).len(), 2);
            assert!(request_text(&check).contains("Compare the two."));
            assert!(!request_text(&check).contains(CLOSE_TABS_NOTICE));
            h.reply(2, "closetabs\ndone \"wrong\"\n");
            h.now += TAB_CLOSE_TIMEOUT;
            let refused = h.round_with_picture(3, now, None);
            assert!(act_commands(&refused).is_empty());
            assert!(request_text(&refused).contains(&format!("not done: {UNCLEAR_TABS}")));
            assert_eq!(h.machine.done_check.answer.as_deref(), Some("30"));
        }
    }

    #[test]
    fn closetabs_only_treats_all_tabs_as_temporary_after_a_confirmed_empty_start() {
        let blank = strip_picture(1, NEW_TAB, &[6], 1.0);
        let three = strip_picture(2, GUIDE, &[14, 18, 22], 1.0);
        let mut other = three.clone();
        other.scene.focused_window_key = Some(uuid::Uuid::from_u128(11));
        let mut windows = three.clone();
        windows.scene.window_count = 2;
        for (request, first, current) in [
            ("打开指南，告诉我价格", blank.clone(), three.clone()),
            ("Keep the guide", blank.clone(), three.clone()),
            (
                "Read",
                tab_picture(1, NEW_TAB, 292, 1, false),
                three.clone(),
            ),
            (
                "Read",
                strip_picture(1, NEW_TAB, &[6, 10], 1.0),
                three.clone(),
            ),
            // Two narrow tabs put the + at the usual single-tab position.
            (
                "Read",
                spaced_tabs(1, NEW_TAB, &[6, 10], 1.0, 119),
                three.clone(),
            ),
            (
                "Read",
                strip_picture(1, START_PAGE, &[6], 1.0),
                three.clone(),
            ),
            ("Read", blank.clone(), other),
            ("Read", blank.clone(), windows),
            ("Rejected strip", blank.clone(), three),
        ] {
            let mut h = browser_task(request, first);
            h.machine.done_check.strips_rejected = request == "Rejected strip";
            click_cycle(&mut h, 1, 1, 1, 1);
            let prompt = h.round_with_picture(2, current.clone(), None);
            assert_finish_notice(&prompt, None);
            h.text(2, "done \"30\"\n");
            let check = h.round_with_picture(3, current.clone(), None);
            assert!(!request_text(&check).contains(CLOSE_ALL_TABS_NOTICE));
            assert!(act_commands(&h.reply(3, "closetabs\ndone \"wrong\"")).is_empty());
            let mut next = h.round_with_picture(4, current.clone(), None);
            assert!(act_commands(&next).is_empty());
            if !has_start_turn(&next, 4) {
                h.tick(2000);
                next = h.round_with_picture(4, current, None);
            }
            assert!(act_commands(&next).is_empty() && has_start_turn(&next, 4));
            assert_eq!(h.machine.done_check.answer.as_deref(), Some("30"));
        }
    }

    #[test]
    fn closetabs_requires_a_readable_chrome_strip_and_no_request_to_keep_tabs() {
        let chrome = strip_picture(1, START_PAGE, &[6], 1.0);
        for (request, first, reason) in [
            ("Keep it", chrome.clone(), KEEP_TABS),
            ("保留结果", chrome.clone(), KEEP_TABS),
            (
                "Compare",
                strip_picture(1, "Start — Mozilla Firefox", &[6], 1.0),
                UNCLEAR_TABS,
            ),
            (
                "Compare",
                drawn_tabs(1, START_PAGE, 530, 1, false, &[(256, 6)]),
                UNCLEAR_TABS,
            ),
        ] {
            let mut h = browser_task(request, first.clone());
            let refused = h.reply(1, "closetabs\ndone \"wrong\"\n");
            assert!(act_commands(&refused).is_empty());
            let next = h.round_with_picture(2, first, None);
            assert!(request_text(&next).contains(&format!("not done: {reason}")));
            assert!(h.machine.done_check.answer.is_none());
        }
        let mut h = browser_task("Read", chrome.clone());
        h.reply(1, "closetabs\n");
        let next = h.round_with_picture(2, chrome, None);
        assert!(request_text(&next).contains("not done: This window has no extra tabs."));
        assert!(act_commands(&next).is_empty());
    }

    #[test]
    fn closetabs_rechecks_a_moving_strip_and_closes_to_the_left_of_the_users_tab() {
        for (scale, space) in [
            (1.25, CoordinateSpace::Normalized),
            (2.0, CoordinateSpace::ImagePixels),
        ] {
            let mut h = browser_task("Read", strip_picture(1, START_PAGE, &[6], scale));
            h.machine.settings.coordinate_space = space;
            h.text(1, "look\n");
            h.round_with_picture(2, strip_picture(2, GUIDE, &[6, 10], scale), None);
            h.reply(2, "closetabs\n");
            let moving = scaled_tabs(3, GUIDE, 542, 1, false, &[(256, 6), (506, 10)], scale);
            let effects = h.round_with_picture(3, moving, None);
            assert!(act_commands(&effects).is_empty() && !has_start_turn(&effects, 3));
            assert_eq!(
                h.machine.next_deadline(),
                Some(h.now + CHANGE_RESTART_QUIET)
            );
            h.tick(80);
            let ready = h.round_with_picture(3, strip_picture(4, GUIDE, &[10, 6], scale), None);
            assert_tab_click(&ready, 1, 4, 256, scale);
            h.result(1, ActionResult::Ok);
            h.tick(400);
            let next = h.round_with_picture(4, strip_picture(5, START_PAGE, &[6], scale), None);
            assert!(has_start_turn(&next, 3));
            assert!(h.machine.done_check.answer.is_none());
        }
    }

    #[test]
    fn closetabs_after_done_and_with_a_kept_answer_offers_to_restore_the_empty_tab() {
        let mut h = browser_task("Read", strip_picture(1, NEW_TAB, &[6], 1.0));
        click_cycle(&mut h, 1, 1, 1, 1);
        let three = strip_picture(2, GUIDE, &[10, 14, 18], 1.0);
        h.round_with_picture(2, three.clone(), None);
        let answer = h.picture();
        h.text(2, "done \"30\"\n");
        let check = h.round_with_picture(3, three, None);
        assert_finish_notice(&check, None);
        assert_eq!(request_images(&check).len(), 1);
        let text = request_text(&check);
        assert!(text.contains(CLOSE_ALL_TABS_NOTICE) && !text.contains(CLOSE_TABS_NOTICE));
        assert_eq!(act_commands(&h.reply(3, "key ctrl+w\n")), [2]);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        let two = strip_picture(3, GUIDE, &[10, 14], 1.0);
        let reminder = h.round_with_picture(4, two.clone(), None);
        assert_eq!(request_images(&reminder).len(), 1);
        assert!(request_text(&reminder).contains(&format!(
            "Your answer \"30\" is kept for the user. {CLOSE_ALL_TABS_NOTICE}"
        )));
        h.reply(4, "closetabs\n");
        assert_tab_click(&h.round_with_picture(5, two, None), 3, 3, 494, 1.0);
        h.result(3, ActionResult::Ok);
        h.tick(400);
        let replace = h.round_with_picture(6, strip_picture(4, GUIDE, &[10], 1.0), None);
        assert_replace_tab(&replace, 4, 4);
        h.result(4, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(7, strip_picture(5, NEW_TAB, &[6], 1.0), None);
        assert_eq!(h.machine.next_turn, 5);
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
        h.assert_picture(&answer);
    }

    #[test]
    fn closetabs_offered_again_with_kept_answer_even_when_unread_count_changes() {
        let mut h = browser_task(
            "Read it",
            strip_picture(1, "(1) Start - Google Chrome", &[6], 1.0),
        );
        request_cleanup(&mut h);
        let check = h.round_with_picture(2, strip_picture(2, GUIDE, &[6, 10, 14], 1.0), None);
        assert!(request_text(&check).contains(CLOSE_TABS_NOTICE));
        h.reply(2, "key ctrl+w\n");
        h.result(2, ActionResult::Ok);
        h.tick(400);
        let mut behind = strip_picture(3, "(2) Start - Google Chrome", &[6, 10], 1.0);
        // Change some strokes at the start of the title as well as the window text.
        let mut image = decode_picture(&behind).unwrap().to_rgb8();
        for y in 14..26 {
            image.put_pixel(78, y, image::Rgb([230; 3]));
            image.put_pixel(81, y, image::Rgb([40; 3]));
        }
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode_image(&image)
            .unwrap();
        behind.jpeg = jpeg.into();
        let next = h.round_with_picture(3, behind.clone(), None);
        assert_eq!(request_images(&next).len(), 1);
        assert!(request_text(&next).contains(&format!(
            "Your answer \"30\" is kept for the user. {CLOSE_TABS_NOTICE}"
        )));
        h.reply(3, "closetabs\n");
        assert_tab_click(&h.round_with_picture(4, behind, None), 3, 3, 494, 1.0);
        h.result(3, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(5, strip_picture(4, START_PAGE, &[6], 1.0), None);
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
    }

    #[test]
    fn closetabs_respects_a_final_done_and_checks_other_cleanup() {
        for other in ["none", "window", "app", "blank"] {
            let title = if other == "blank" {
                "New Tab - Google Chrome"
            } else {
                START_PAGE
            };
            let mut h = browser_task("Read", strip_picture(1, title, &[6], 1.0));
            if other == "window" {
                h.machine.done_check.changed_windows.insert("other".into());
            } else if other == "app" {
                h.input(Input::AppStarted {
                    id: "editor".into(),
                    generation: "new".into(),
                });
            }
            h.text(1, "look\n");
            let tabs = strip_picture(2, GUIDE, &[6, 10, 14], 1.0);
            h.round_with_picture(2, tabs.clone(), None);
            h.text(2, "closetabs\ndo");
            h.tick(2500);
            h.reply(2, "ne \"Maple\"");
            assert_tab_click(&h.round_with_picture(3, tabs, None), 1, 2, 732, 1.0);
            h.result(1, ActionResult::Ok);
            h.tick(400);
            let next = h.round_with_picture(4, strip_picture(3, GUIDE, &[6, 10], 1.0), None);
            assert_tab_click(&next, 2, 3, 494, 1.0);
            let effects = h.result(2, ActionResult::Ok);
            if other == "app" {
                assert!(effects
                    .iter()
                    .any(|e| matches!(e, Effect::CheckApps { turn: 2, .. })));
                h.input(Input::AppsChecked {
                    turn: 2,
                    text: Some("Maple".into()),
                    remaining: vec![RemainingApp {
                        label: "Editor".into(),
                        close_by: "editor".into(),
                    }],
                });
            }
            h.tick(400);
            let mut end = h.round_with_picture(5, strip_picture(4, START_PAGE, &[6], 1.0), None);
            if other == "blank" {
                assert_replace_tab(&end, 3, 4);
                h.result(3, ActionResult::Ok);
                h.tick(400);
                end = h.round_with_picture(6, strip_picture(5, NEW_TAB, &[6], 1.0), None);
            }
            if matches!(other, "none" | "blank") {
                assert_eq!(h.machine.summary.as_deref(), Some("Maple"));
                assert!(!has_start_turn(&end, 3));
            } else {
                let text = request_text(&end);
                assert_eq!(h.machine.done_check.answer.as_deref(), Some("Maple"));
                assert!(text.contains("done \"Maple\""));
                assert!(text.contains(NO_EXTRA_TABS));
                if other == "app" {
                    assert!(text.contains("Reply close \"editor\" now"));
                }
            }
        }
        let mut h = browser_task("Compare", strip_picture(1, START_PAGE, &[6], 1.0));
        h.reply(1, "done \"Maple\"\nclosetabs\n");
        assert_eq!(h.machine.summary.as_deref(), Some("Maple"));
    }

    fn closing_two_tabs() -> Harness {
        let mut h = browser_task("Compare", strip_picture(1, START_PAGE, &[6], 1.0));
        request_cleanup(&mut h);
        let tabs = strip_picture(2, START_PAGE, &[6, 10, 14], 1.0);
        h.round_with_picture(2, tabs.clone(), None);
        h.reply(2, "closetabs\n");
        assert_tab_click(&h.round_with_picture(3, tabs, None), 2, 2, 732, 1.0);
        h
    }

    #[test]
    fn closetabs_never_replaces_after_an_unconfirmed_click_from_an_empty_start() {
        let two = strip_picture(2, GUIDE, &[10, 14], 1.0);
        for after in [
            two.clone(), // A prompt kept the tab open.
            strip_picture(3, GUIDE, &[10, 14, 18], 1.0),
            tab_picture(3, GUIDE, 292, 1, false), // Only the + can be read.
        ] {
            let mut h = browser_task("Read", strip_picture(1, NEW_TAB, &[6], 1.0));
            click_cycle(&mut h, 1, 1, 1, 1);
            h.round_with_picture(2, two.clone(), None);
            let answer = h.picture();
            h.reply(2, "closetabs\ndone \"Maple\"");
            assert_tab_click(&h.round_with_picture(3, two.clone(), None), 2, 2, 494, 1.0);
            h.result(2, ActionResult::Ok);
            h.tick(400);
            let waiting = h.round_with_picture(4, after.clone(), None);
            assert!(act_commands(&waiting).is_empty() && !has_start_turn(&waiting, 3));
            h.tick(1600);
            let next = h.round_with_picture(4, after, None);
            assert!(act_commands(&next).is_empty() && has_start_turn(&next, 3));
            let text = request_text(&next);
            assert!(text.contains("Closed 0 tabs so far") && !text.contains(CLOSE_ALL_TABS_NOTICE));
            assert!(!text.contains(FILLED_BLANK));
            assert_eq!(h.machine.next_command, 3);
            assert_eq!(h.machine.done_check.answer.as_deref(), Some("Maple"));
            h.text(3, "done\n");
            assert_eq!(h.machine.summary.as_deref(), Some("Maple"));
            h.assert_picture(&answer);
        }
    }

    #[test]
    fn closetabs_confirms_the_empty_tab_after_replacement_even_for_bare_done() {
        let blank = strip_picture(1, NEW_TAB, &[6], 1.0);
        let filled = strip_picture(2, GUIDE, &[10], 1.0);
        for closed in [true, false] {
            let mut h = browser_task("Read", blank.clone());
            h.text(1, "click 100 100\ndone\n");
            h.result(1, ActionResult::Ok);
            h.tick(400);
            let check = h.round_with_picture(2, filled.clone(), None);
            assert!(request_text(&check).contains(FILLED_BLANK));
            h.reply(2, "closetabs\n");
            assert_replace_tab(&h.round_with_picture(3, filled.clone(), None), 2, 2);
            h.result(2, ActionResult::Ok);
            h.tick(400);
            // The new tab appeared but the old one may still be open.
            let two = strip_picture(3, NEW_TAB, &[10, 6], 1.0);
            let waiting = h.round_with_picture(4, two.clone(), None);
            assert!(act_commands(&waiting).is_empty() && !has_start_turn(&waiting, 3));
            if closed {
                h.tick(80);
                h.round_with_picture(
                    4,
                    Picture {
                        frame: 4,
                        ..blank.clone()
                    },
                    None,
                );
                assert_eq!(h.machine.state, TaskState::Done);
                assert_eq!(h.machine.next_turn, 3);
            } else {
                h.tick(1600);
                let next = h.round_with_picture(4, two, None);
                assert!(has_start_turn(&next, 3) && act_commands(&next).is_empty());
                assert!(request_text(&next).contains("Closed 0 tabs so far"));
            }
            assert_eq!(h.machine.next_command, 3);
        }
    }

    #[test]
    fn closetabs_waits_for_exactly_one_fewer_and_never_clicks_the_same_tab_twice() {
        let mut h = closing_two_tabs();
        h.result(2, ActionResult::Ok);
        h.tick(400);
        let stale = h.round_with_picture(4, strip_picture(3, GUIDE, &[6, 10, 14], 1.0), None);
        assert!(act_commands(&stale).is_empty());
        h.tick(80);
        let two = strip_picture(4, START_PAGE, &[6, 10], 1.0);
        assert_tab_click(&h.round_with_picture(4, two.clone(), None), 3, 4, 494, 1.0);
        h.result(3, ActionResult::Ok);
        h.tick(400);
        let unchanged = h.round_with_picture(5, two.clone(), None);
        assert!(act_commands(&unchanged).is_empty() && !has_start_turn(&unchanged, 3));
        assert_eq!(fetches(&h.tick(1600)), [5]);
        let next = h.round_with_picture(5, two, None);
        assert!(act_commands(&next).is_empty());
        assert_eq!(h.machine.next_command, 4);
        let text = request_text(&next);
        assert!(text.contains("Closed 1 tab") && text.contains("one at a time"));
        assert!(text.contains("It is final:") && !text.contains(CLOSE_TABS_NOTICE));
        assert_eq!(request_images(&next).len(), 2);
        assert_eq!(h.machine.done_check.answer.as_deref(), Some("30"));
    }

    #[test]
    fn closetabs_stops_if_the_fresh_strip_loses_the_users_title() {
        let mut h = closing_two_tabs();
        h.result(2, ActionResult::Ok);
        let changed = strip_picture(3, GUIDE, &[14, 10], 1.0);
        h.change_with_scene(3, h.now, 0.6, changed.scene.clone());
        assert_eq!(
            h.machine.next_deadline(),
            Some(h.now + EXTENDED_SETTLE_QUIET)
        );
        h.tick(250);
        let uncertain = h.round_with_picture(4, changed.clone(), None);
        assert!(act_commands(&uncertain).is_empty() && !has_start_turn(&uncertain, 3));
        h.tick(1750);
        let next = h.round_with_picture(4, changed, None);
        assert!(act_commands(&next).is_empty());
        assert!(request_text(&next).contains("Closed 1 tab so far"));
        assert!(request_text(&next).contains("The narrow extra picture"));
        assert_eq!(h.machine.next_command, 3);
    }

    #[test]
    fn closetabs_stops_between_clicks_on_intervention_limits_or_restart() {
        check_closetabs_interruptions(
            closing_two_tabs,
            strip_picture(3, START_PAGE, &[6, 10], 1.0),
        );
    }

    #[test]
    fn closetabs_stops_before_replacing_on_intervention_limits_or_restart() {
        let blank = strip_picture(1, NEW_TAB, &[6], 1.0);
        let two = strip_picture(2, GUIDE, &[10, 14], 1.0);
        let closing = || {
            let mut h = browser_task("Read", blank.clone());
            request_cleanup(&mut h);
            h.round_with_picture(2, two.clone(), None);
            h.reply(2, "closetabs\n");
            assert_tab_click(&h.round_with_picture(3, two.clone(), None), 2, 2, 494, 1.0);
            h
        };
        check_closetabs_interruptions(closing, strip_picture(3, GUIDE, &[10], 1.0));
    }

    fn check_closetabs_interruptions(closing: impl Fn() -> Harness, after: Picture) {
        for case in [
            "takeover", "pause", "say", "stop", "time", "steps", "restart",
        ] {
            let mut h = closing();
            if case == "steps" {
                h.machine.settings.step_limit = h.machine.steps_in_quota + 1;
            }
            h.result(2, ActionResult::Ok);
            let effects = h.tick(400);
            match case {
                "steps" => {
                    assert_eq!(h.machine.summary.as_deref(), Some("30"));
                    continue;
                }
                "stop" => {
                    h.input(Input::Stop);
                    assert_eq!(h.machine.state, TaskState::Stopped);
                    assert!(act_commands(&h.round_with_picture(4, after.clone(), None)).is_empty());
                    continue;
                }
                "say" => {
                    h.input(Input::Say {
                        text: "Read the second page".into(),
                    });
                    assert!(h.machine.done_check.answer.is_none());
                }
                "time" => {
                    h.machine.settings.running_limit = h.machine.limit_running_elapsed(h.now);
                    assert!(act_commands(&h.round_with_picture(4, after.clone(), None)).is_empty());
                    assert_eq!(h.machine.reason, Some(PauseReason::Limit));
                }
                "pause" => {
                    h.input(Input::Pause);
                    assert_eq!(h.machine.reason, Some(PauseReason::User));
                }
                "takeover" => {
                    h.input(Input::Port(AgentPortEvent::Preempted {
                        lease: LEASE,
                        command: None,
                        escape: false,
                    }));
                    assert_eq!(h.machine.reason, Some(PauseReason::Takeover));
                }
                "restart" => {
                    let mut record: TaskRecord = serde_json::from_value(
                        serde_json::to_value(saved(&effects).unwrap()).unwrap(),
                    )
                    .unwrap();
                    record.restart();
                    h.machine =
                        TaskMachine::restore(record, TaskSettings::default(), false, h.now, 0)
                            .unwrap();
                    assert_eq!(h.machine.reason, Some(PauseReason::Restarted));
                }
                _ => unreachable!(),
            }
            if case != "say" {
                h.input(Input::Resume);
            }
            let next = h.round_with_picture(if case == "say" { 4 } else { 5 }, after.clone(), None);
            assert!(
                has_start_turn(&next, 3) && act_commands(&next).is_empty(),
                "{case}"
            );
            assert_eq!(h.machine.next_command, 3);
        }
    }

    #[test]
    fn scaled_tab_cleanup_uses_logical_plus_positions_and_click_rows() {
        for scale in [1.25, 1.5, 2.0] {
            let page = |frame, title, plus| scaled_tabs(frame, title, plus, 2, false, &[], scale);
            let blank = "New Tab - Google Chrome";
            let mut h = browser_task("Read it", page(1, blank, 292));
            let strip = &h.machine.tab_strips[""];
            assert!(strip.single_blank);
            assert!((strip.layout.plus_x.unwrap() - 298.0).abs() <= 2.0);
            request_cleanup(&mut h);
            let check = h.round_with_picture(2, page(2, GUIDE, 530), None);
            let images = request_images(&check);
            assert_eq!(images.len(), 2);
            let strip = image::load_from_memory(images[0]).unwrap();
            assert_eq!(strip.height(), (22.0 * scale).round() as u32);

            // Middle-click at logical row 32 in the half-size picture.
            let close = format!("click {} {} middle\nlook\n", 200.0 * scale, 16.0 * scale);
            assert_eq!(act_commands(&h.reply(2, &close)), [2]);
            h.result(2, ActionResult::Ok);
            h.tick(400);
            let next = h.round_with_picture(3, page(3, blank, 324), None);
            assert!(!has_start_turn(&next, 3));
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.summary.as_deref(), Some("30"));
        }
    }

    #[test]
    fn scaled_tab_click_refuses_only_the_users_close_button() {
        for scale in [1.25, 1.5, 2.0] {
            let first = scaled_tabs(1, START_PAGE, 292, 1, false, &[(256, 6)], scale);
            let now = scaled_tabs(2, GUIDE, 530, 1, false, &[(256, 6), (494, 10)], scale);
            let mut h = browser_task("Read it", first);
            h.text(1, "look\n");
            h.round_with_picture(2, now.clone(), None);
            let click = |x: f64| format!("click {} {}\n", x * scale, 20.0 * scale);
            assert!(act_commands(&h.text(2, &click(256.0))).is_empty());
            let next = h.round_with_picture(3, now, None);
            assert!(request_text(&next).contains("not clicked: this tab was open"));
            assert_eq!(act_commands(&h.text(3, &click(494.0))), [1]);
        }
    }

    #[test]
    fn a_scale_change_prevents_comparing_strips_of_the_same_width() {
        let first = scaled_tabs(1, START_PAGE, 292, 2, false, &[], 1.5);
        let mut h = browser_task("Read it", first);
        request_cleanup(&mut h);
        let mut now = scaled_tabs(2, GUIDE, 530, 2, false, &[], 1.5);
        now.scale = 2.0;
        let check = h.round_with_picture(2, now, None);
        assert_eq!(request_images(&check).len(), 1);
        assert!(request_text(&check).contains(PLAIN_CLEANUP));
    }

    #[test]
    fn tab_click_protects_each_starting_title_once_even_after_moving_and_narrowing() {
        let first = drawn_tabs(1, START_PAGE, 530, 1, false, &[(256, 6), (494, 10)]);
        let mut h = browser_task("Compare them", first.clone());
        h.text(1, "look\n");
        let moved = drawn_tabs(2, GUIDE, 768, 1, false, &[(256, 6), (494, 14), (732, 10)]);
        h.round_with_picture(2, moved, None);
        let effects = h.text(2, "click 726 18 \"Maple\"\nkey enter\ndone\n");
        assert!(act_commands(&effects).is_empty());
        assert!(h.machine.pending_closes.is_empty());
        assert_eq!(h.machine.repetition.ineffective, 0);
        let narrow = drawn_tabs(3, GUIDE, 636, 1, true, &[(216, 6), (408, 14), (600, 10)]);
        let next = h.round_with_picture(3, narrow.clone(), None);
        let text = request_text(&next);
        assert!(text.contains("not clicked: this tab was open before the task, so leave it open. Close only tabs you opened. Only if the user asked to close this one, repeat the click."));
        assert!(text.contains("key enter -> skipped"));
        assert!(act_commands(&h.text(3, "click 216 20 double\n")).is_empty());
        h.round_with_picture(4, narrow, None);
        assert_eq!(act_commands(&h.reply(4, "click 600 20\n")), [1]);
        h.result(1, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(5, first, None);
        assert_eq!(act_commands(&h.text(5, "click 256 20\n")), [2]);
    }

    #[test]
    fn tab_click_allows_new_tabs_titles_plus_and_window_controls() {
        let first = drawn_tabs(1, START_PAGE, 292, 1, false, &[(256, 6)]);
        let now = drawn_tabs(2, GUIDE, 530, 1, false, &[(256, 6), (494, 10)]);
        for click in [
            "494 20 \"close the old tab\"",
            "380 20 middle",
            "100 20 \"close tab\"",
            "186 20",
            "256 20 right",
            "256 40",
            "530 20",
            "1256 20",
        ] {
            let mut h = browser_task("Read it", first.clone());
            h.text(1, "look\n");
            h.round_with_picture(2, now.clone(), None);
            assert_eq!(
                act_commands(&h.text(2, &format!("click {click}\n"))),
                [1],
                "{click}"
            );
        }
    }

    #[test]
    fn tab_click_uses_desktop_pixels_and_resets_on_new_user_text() {
        let page = drawn_tabs(1, "Mail - Chromium", 530, 2, false, &[(256, 6), (494, 10)]);
        let mut h = browser_task("Don't close Mail", page.clone());
        assert!(act_commands(&h.text(1, "click 247 10 middle\n")).is_empty());
        h.input(Input::Say {
            text: "Read the subject as well".into(),
        });
        h.round_with_picture(2, page.clone(), None);
        assert!(act_commands(&h.text(2, "click 180 10 middle\n")).is_empty());
        h.round_with_picture(3, page.clone(), None);
        assert_eq!(act_commands(&h.text(3, "click 247 10\n")), [1]);
        let mut h = browser_task("Read Mail", page);
        h.machine.settings.coordinate_space = CoordinateSpace::Normalized;
        assert!(act_commands(&h.text(1, "click 200 83 double\n")).is_empty());
    }

    #[test]
    fn tab_click_allows_user_requested_closes_and_task_owned_windows() {
        let page = drawn_tabs(1, START_PAGE, 292, 1, false, &[(256, 6)]);
        for request in ["Close the tab", "请关闭这个标签页"] {
            let mut h = browser_task(request, page.clone());
            assert_eq!(act_commands(&h.text(1, "click 256 20\n")), [1]);
        }
        let mut h = Harness::apps();
        h.start_task();
        h.text(1, "start Browser\n");
        h.input(Input::AppStarted {
            id: "browser".into(),
            generation: "current".into(),
        });
        h.input(connected(h.machine.run_epoch, "Browser", false));
        h.round_with_picture(2, page, None);
        assert_eq!(act_commands(&h.text(2, "click 256 20\n")), [1]);
    }

    #[test]
    fn tab_click_needs_a_comparable_strip_and_a_clear_title() {
        let first = drawn_tabs(1, START_PAGE, 292, 1, false, &[(256, 6)]);
        let mut other = first.clone();
        other.scene.focused_window_key = Some(uuid::Uuid::from_u128(11));
        let half = drawn_tabs(2, START_PAGE, 292, 2, false, &[(256, 6)]);
        for (now, click) in [(other, "256 20"), (half, "128 10")] {
            let mut h = browser_task("Read it", first.clone());
            h.text(1, "look\n");
            h.round_with_picture(2, now, None);
            assert_eq!(act_commands(&h.text(2, &format!("click {click}\n"))), [1]);
        }
        for (title, close, spacing) in [
            ("Mail — Mozilla Firefox", 256, 6),
            (START_PAGE, 256, 0),
            (START_PAGE, 104, 6),
        ] {
            let page = drawn_tabs(1, title, close + 36, 1, false, &[(close, spacing)]);
            let mut h = browser_task("Read it", page);
            assert_eq!(
                act_commands(&h.text(1, &format!("click {close} 20\n"))),
                [1]
            );
        }
    }

    #[test]
    fn refusing_a_tab_click_after_done_spends_no_cleanup_round_or_retry() {
        let mut h = browser_task(
            "Read it",
            drawn_tabs(1, START_PAGE, 292, 1, false, &[(256, 6)]),
        );
        request_cleanup(&mut h);
        let now = drawn_tabs(2, GUIDE, 530, 1, false, &[(256, 6), (494, 10)]);
        h.round_with_picture(2, now.clone(), None);
        assert!(act_commands(&h.text(2, "click 256 20\ndone\n")).is_empty());
        assert_eq!(h.machine.done_check.progress.rounds, 0);
        assert_eq!(h.machine.done_check.progress.stalled, 0);
        assert!(!h.machine.done_check.cleanup_failed);
        let next = h.round_with_picture(3, now, None);
        assert_eq!(request_images(&next).len(), 1);
        assert!(request_text(&next).contains("not clicked: this tab was open"));
        h.text(3, "done\n");
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
    }

    #[test]
    fn same_tab_navigation_finishes_on_done_despite_a_new_title() {
        for (plus, scale, dark) in [(520, 1, false), (533, 2, true), (282, 1, true)] {
            let mut h = browser_task("How long?", tab_picture(1, START_PAGE, 520, scale, dark));
            click_cycle(&mut h, 1, 1, 1, 1);
            h.round_with_picture(2, tab_picture(2, GUIDE, plus, scale, dark), None);
            let effects = h.text(2, "done \"30\"\n");
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.summary.as_deref(), Some("30"));
            assert!(!effects
                .iter()
                .any(|e| matches!(e, Effect::Fetch { .. } | Effect::StartTurn { .. })));
        }
    }

    #[test]
    fn same_tab_navigation_refuses_a_close_before_done_and_keeps_the_answer() {
        for (key, plus, scale) in [("ctrl+w", 530, 1.0), ("ctrl+f4", 292, 1.5)] {
            let page = |frame, title| scaled_tabs(frame, title, plus, 2, false, &[], scale);
            let mut h = browser_task(
                "Find the ferry interval in the harbor guide",
                page(1, START_PAGE),
            );
            assert_eq!(
                act_commands(&h.reply(1, "click 100 100 \"Open page\"\n")),
                [1]
            );
            h.result(1, ActionResult::Ok);
            h.tick(400);
            h.round_with_picture(2, page(2, GUIDE), None);
            assert!(act_commands(&h.text(2, &format!("key {key}\n"))).is_empty());
            assert!(h.machine.pending_closes.is_empty());
            let next = h.round_with_picture(3, page(2, GUIDE), None);
            assert!(request_text(&next).contains("not done: no tab was added since the task began, so this would close the user's tab. To go back use key alt+left. If you have what you need, write done."));
            assert!(act_commands(&h.text(3, "done \"Every 30 minutes\"\n")).is_empty());
            assert_eq!(h.machine.next_command, 2);
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.summary.as_deref(), Some("Every 30 minutes"));
        }
    }

    #[test]
    fn an_extra_tab_or_an_inconclusive_count_allows_a_close_before_done() {
        let first = tab_picture(1, START_PAGE, 530, 2, false);
        let mut other = tab_picture(2, GUIDE, 530, 2, false);
        other.scene.focused_window_key = Some(uuid::Uuid::from_u128(11));
        let mut rescaled = tab_picture(2, GUIDE, 530, 2, false);
        rescaled.scale = 1.5;
        for now in [
            tab_picture(2, GUIDE, 758, 2, false),
            tab_picture(2, GUIDE, 1212, 2, false),
            tab_picture(2, GUIDE, 1256, 2, false),
            tab_picture(2, GUIDE, 530, 1, false),
            other,
            rescaled,
        ] {
            let mut h = browser_task("Read it", first.clone());
            h.text(1, "look\n");
            h.round_with_picture(2, now, None);
            assert_eq!(act_commands(&h.text(2, "key ctrl+w\n")), [1]);
        }
        let firefox =
            |frame, title| tab_picture(frame, &format!("{title} — Mozilla Firefox"), 530, 2, false);
        let mut h = browser_task("Read it", firefox(1, "Start"));
        assert!(act_commands(&h.text(1, "key ctrl+w\n")).is_empty());
        h.round_with_picture(2, firefox(2, "Guide"), None);
        assert_eq!(act_commands(&h.text(2, "key ctrl+w\n")), [1]);
    }

    #[test]
    fn requested_closes_and_task_owned_windows_still_protect_the_start_title() {
        let first = tab_picture(1, START_PAGE, 530, 2, false);
        let guide = tab_picture(2, GUIDE, 530, 2, false);
        for request in ["Close the guide", "请关闭指南"] {
            let mut h = browser_task(request, first.clone());
            assert!(act_commands(&h.text(1, "key ctrl+w\n")).is_empty());
            h.round_with_picture(2, guide.clone(), None);
            assert_eq!(act_commands(&h.text(2, "key ctrl+w\n")), [1]);
        }
        let mut h = Harness::apps();
        h.start_task();
        h.text(1, "start Browser\n");
        h.input(Input::AppStarted {
            id: "browser".into(),
            generation: "current".into(),
        });
        h.input(connected(h.machine.run_epoch, "Browser", false));
        h.round_with_picture(2, first, None);
        assert!(act_commands(&h.text(2, "key ctrl+f4\n")).is_empty());
        h.round_with_picture(3, guide, None);
        assert_eq!(act_commands(&h.text(3, "key ctrl+f4\n")), [1]);
    }

    #[test]
    fn a_click_in_the_same_reply_invalidates_the_tab_count_but_not_known_titles() {
        let first = drawn_tabs(1, START_PAGE, 292, 1, false, &[(256, 6)]);
        let guide = drawn_tabs(2, GUIDE, 292, 1, false, &[(256, 14)]);
        for (page, allowed) in [(&guide, true), (&first, false)] {
            for close in ["key ctrl+w", "click 256 20"] {
                let mut h = browser_task("Read it", first.clone());
                h.text(1, "look\n");
                h.round_with_picture(2, page.clone(), None);
                let actions = h.reply(2, &format!("click 100 100 middle\n{close}\n"));
                assert_eq!(act_commands(&actions), [1]);
                h.result(1, ActionResult::Ok);
                assert_eq!(act_commands(&h.tick(120)) == [2], allowed, "{close}");
            }
        }
    }

    #[test]
    fn changed_tab_titles_get_separate_click_refusals_until_the_next_user_message() {
        let first = drawn_tabs(1, START_PAGE, 530, 1, false, &[(256, 6), (494, 10)]);
        let now = drawn_tabs(2, GUIDE, 530, 1, false, &[(256, 14), (494, 14)]);
        let mut h = browser_task("Read it", first);
        h.text(1, "look\n");
        h.round_with_picture(2, now.clone(), None);
        assert!(act_commands(&h.text(2, "click 256 20\n")).is_empty());
        let next = h.round_with_picture(3, now.clone(), None);
        assert!(request_text(&next).contains("not clicked: this tab was open"));
        assert!(act_commands(&h.text(3, "click 380 20 middle\n")).is_empty());
        let next = h.round_with_picture(4, now.clone(), None);
        assert!(request_text(&next).contains("not clicked: this tab was open"));
        assert_eq!(act_commands(&h.reply(4, "click 254 20\n")), [1]);
        h.result(1, ActionResult::Ok);
        h.tick(400);
        h.input(Input::Say {
            text: "Check the evening schedule too".into(),
        });
        h.round_with_picture(5, now.clone(), None);
        assert!(act_commands(&h.text(5, "click 380 20 middle\n")).is_empty());
        h.round_with_picture(6, now, None);
        assert_eq!(act_commands(&h.text(6, "click 380 20 middle\n")), [2]);
    }

    const UNTITLED: &str = "Untitled - Google Chrome";
    const OFFER: &str = "Cedar • Northbank - Google Chrome";

    fn after_offer_click(title: &str) -> Harness {
        let mut h = browser_task("Which offer?", tab_picture(1, START_PAGE, 292, 2, false));
        click_cycle(&mut h, 1, 1, 1, 1);
        h.round_with_picture(2, tab_picture(2, title, 292, 2, false), None);
        h
    }

    #[test]
    fn done_recounts_tabs_when_the_title_arrives_before_the_new_strip() {
        for (plus, extra) in [(530, true), (292, false)] {
            let mut h = after_offer_click(UNTITLED);
            h.input(Input::Port(AgentPortEvent::Changed(ObserverUpdate {
                frame: 2,
                scene: browser_picture(2, OFFER).scene,
                ..ObserverUpdate::default()
            })));
            let effects = h.text(2, "done \"Cedar\"\n");
            assert!(effects
                .iter()
                .any(|e| matches!(e, Effect::Fetch { round: 3, .. })));
            assert_eq!(h.machine.state, TaskState::Running);
            let next = h.round_with_picture(3, tab_picture(3, OFFER, plus, 2, false), None);
            assert_eq!(has_start_turn(&next, 3), extra);
            if extra {
                assert_eq!(h.machine.state, TaskState::Running);
                assert_eq!(request_images(&next).len(), 2);
                assert!(request_text(&next).contains("Compare the two."));
                h.text(3, "done\n");
            }
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.summary.as_deref(), Some("Cedar"));
        }
    }

    #[test]
    fn done_rechecks_a_loading_tab_when_only_the_pixels_changed() {
        for title in [
            UNTITLED,
            "about:blank - Google Chrome",
            "无标题 - Google Chrome",
            "未命名 - Google Chrome",
        ] {
            let mut h = after_offer_click(title);
            h.change_with_scene(3, h.now, 0.01, browser_picture(3, title).scene);
            h.text(2, "done \"Cedar\"\n");
            let next = h.round_with_picture(3, tab_picture(3, title, 530, 2, false), None);
            assert!(request_text(&next).contains("Compare the two."), "{title}");
        }
    }

    #[test]
    fn done_refreshes_once_even_if_the_window_changes_again_during_fetch() {
        for change in ["title", "focus", "count"] {
            let mut h = after_offer_click(GUIDE);
            let mut live = browser_picture(3, GUIDE).scene;
            match change {
                "title" => live.focused_window_title = Some(UNTITLED.into()),
                "focus" => live.focused_window_key = Some(uuid::Uuid::from_u128(11)),
                _ => live.window_count += 1,
            }
            h.change_with_scene(3, h.now, 0.01, live);
            let mut effects = h.text(2, "done \"Cedar\"\n");
            effects.extend(h.change_with_scene(
                5,
                h.now,
                0.01,
                browser_picture(5, START_PAGE).scene,
            ));
            effects.extend(h.round_with_picture(3, tab_picture(4, OFFER, 292, 2, false), None));
            assert_eq!(
                effects
                    .iter()
                    .filter(|e| matches!(e, Effect::Fetch { .. }))
                    .count(),
                1,
                "{change}"
            );
            assert!(!has_start_turn(&effects, 3));
            assert_eq!(h.machine.summary.as_deref(), Some("Cedar"));
        }
    }

    #[test]
    fn done_skips_a_refresh_for_an_unchanged_window_or_an_unread_count() {
        for (title, update) in [
            (UNTITLED, None),
            (GUIDE, Some(GUIDE)),
            (
                "(1) Inbox - Google Chrome",
                Some("(99+) Inbox - Google Chrome"),
            ),
        ] {
            let mut h = after_offer_click(title);
            if let Some(update) = update {
                h.change_with_scene(3, h.now, 0.01, browser_picture(3, update).scene);
            }
            let effects = h.text(2, "done \"Cedar\"\n");
            assert_eq!(h.machine.state, TaskState::Done);
            assert!(!effects.iter().any(|e| matches!(e, Effect::Fetch { .. })));
        }
    }

    #[test]
    fn done_needs_both_a_browser_picture_and_a_recorded_strip_to_refresh() {
        for (first, current) in [(START_PAGE, "Editor"), ("Editor", START_PAGE)] {
            let mut h = browser_task("Read it", browser_picture(1, first));
            h.text(1, "look\n");
            h.round_with_picture(2, browser_picture(2, current), None);
            h.change_with_scene(3, h.now, 0.01, browser_picture(3, GUIDE).scene);
            let effects = h.text(2, "done \"Cedar\"\n");
            assert_eq!(h.machine.state, TaskState::Done);
            assert!(!effects.iter().any(|e| matches!(e, Effect::Fetch { .. })));
        }
    }

    #[test]
    fn done_keeps_the_answer_if_the_tab_refresh_fails_or_hits_a_limit() {
        for reason in [PauseReason::Error, PauseReason::Limit] {
            let mut h = after_offer_click(UNTITLED);
            h.machine.settings.running_limit = Duration::from_millis(500);
            h.change_with_scene(3, h.now, 0.01, browser_picture(3, OFFER).scene);
            h.text(2, "done \"Cedar\"\n");
            let effects = if reason == PauseReason::Error {
                h.input(Input::Fetch {
                    epoch: h.machine.run_epoch,
                    round: 3,
                    result: Err("no observed frame".into()),
                })
            } else {
                h.tick(100)
            };
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.reason, None);
            let saved = saved(&effects).unwrap();
            assert!(saved.continuation.is_none());
            assert_eq!(saved.view.summary.as_deref(), Some("Cedar"));
        }

        let mut h = after_offer_click(UNTITLED);
        h.machine.settings.step_limit = 2;
        h.change_with_scene(3, h.now, 0.01, browser_picture(3, OFFER).scene);
        let effects = h.text(2, "done \"Cedar\"\n");
        assert_eq!(h.machine.summary.as_deref(), Some("Cedar"));
        assert!(!effects.iter().any(|e| matches!(e, Effect::Fetch { .. })));
    }

    #[test]
    fn a_page_opened_in_the_only_empty_tab_is_replaced_before_finishing() {
        for (blank, request) in [
            ("New Tab - Google Chrome", "How long?"),
            ("新标签页 - Google Chrome", "How long?"),
            ("New Tab - Google Chrome", FERRY_REQUEST),
            ("新标签页 - Google Chrome", "打开X，告诉我渡轮间隔几分钟"),
        ] {
            let mut h = browser_task(request, tab_picture(1, blank, 292, 1, false));
            click_cycle(&mut h, 1, 1, 1, 1);
            h.round_with_picture(2, tab_picture(2, GUIDE, 292, 1, false), None);
            let answer = h.picture();
            h.text(2, "done \"30\"\n");
            assert_eq!(h.machine.state, TaskState::Running);
            let effects = h.round_with_picture(3, tab_picture(3, GUIDE, 292, 1, false), None);
            assert_eq!(request_images(&effects).len(), 1);
            let text = request_text(&effects);
            assert!(text.contains(FILLED_BLANK) && !text.contains(NO_EXTRA_TABS));
            assert_eq!(act_commands(&h.reply(3, "replacetab\n")), [2]);
            h.result(2, ActionResult::Ok);
            h.tick(400);
            // The model gets no further turn in which it could open the page again.
            let effects = h.round_with_picture(4, tab_picture(4, blank, 292, 1, false), None);
            assert!(!has_start_turn(&effects, 4));
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.summary.as_deref(), Some("30"));
            h.assert_picture(&answer);
        }
    }

    #[test]
    fn replacetab_waits_out_the_closing_tab_or_finishes_after_a_refused_click() {
        let blank = strip_picture(1, NEW_TAB, &[6], 1.0);
        let page = strip_picture(2, GUIDE, &[10], 1.0);
        // The old tab has lost its x but still pushes the + 50 pixels to the right.
        let moving = drawn_tabs(4, NEW_TAB, 342, 1, false, &[(256, 6)]);
        for timeout in [false, true] {
            let mut h = browser_task("Read", blank.clone());
            click_cycle(&mut h, 1, 1, 1, 1);
            h.round_with_picture(2, page.clone(), None);
            let answer = h.picture();
            h.text(2, "done \"30\"\n");
            let check = h.round_with_picture(3, page.clone(), None);
            assert!(request_text(&check).contains(FILLED_BLANK));
            assert_replace_tab(&h.reply(3, "replacetab\n"), 2, 2);
            h.result(2, ActionResult::Ok);
            h.tick(400);
            let waiting = h.round_with_picture(4, moving.clone(), None);
            assert!(!has_start_turn(&waiting, 4) && act_commands(&waiting).is_empty());
            assert_eq!(fetches(&h.tick(80)), [4]);
            if timeout {
                let still_moving = h.round_with_picture(4, moving.clone(), None);
                assert!(!has_start_turn(&still_moving, 4));
                assert_eq!(fetches(&h.tick(520)), [4]);
                let next = h.round_with_picture(4, moving.clone(), None);
                assert!(request_text(&next).contains("Reply with one click on the x"));
                assert!(act_commands(&h.text(4, "click 256 20\n")).is_empty());
                assert!(matches!(&h.machine.steps.last().unwrap().result,
                    StepResult::Rejected(reason) if reason.contains("this tab was open")));
            }
            let round = if timeout { 5 } else { 4 };
            let end = h.round_with_picture(
                round,
                Picture {
                    frame: 5,
                    ..blank.clone()
                },
                None,
            );
            assert!(!has_start_turn(&end, round));
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.summary.as_deref(), Some("30"));
            h.assert_picture(&answer);
        }
    }

    #[test]
    fn a_protected_close_finishes_on_no_extra_tabs_only_with_a_kept_answer() {
        let first = strip_picture(1, START_PAGE, &[6], 1.0);
        for command in ["key ctrl+w", "key alt+f4", "closetabs"] {
            for done in ["done", "done \"30\""] {
                let mut h = browser_task("Read", first.clone());
                h.text(1, &format!("click 100 100\n{done}\n"));
                h.result(1, ActionResult::Ok);
                h.tick(400);
                h.round_with_picture(2, first.clone(), None);
                assert!(act_commands(&h.reply(2, command)).is_empty());
                let next = h.round_with_picture(3, first.clone(), None);
                if done == "done" {
                    assert!(has_start_turn(&next, 3), "{command}");
                    assert!(!request_text(&next).contains("kept for the user"));
                } else {
                    assert!(!has_start_turn(&next, 3), "{command}");
                    assert_eq!(h.machine.summary.as_deref(), Some("30"));
                }
            }
        }
    }

    #[test]
    fn a_refused_tab_click_does_not_override_other_cleanup() {
        let first = strip_picture(1, START_PAGE, &[6], 1.0);
        let two = strip_picture(2, GUIDE, &[6, 10], 1.0);
        for app in [true, false] {
            let mut h = browser_task("Read", first.clone());
            request_cleanup(&mut h);
            h.round_with_picture(2, two.clone(), None);
            if app {
                h.machine.apps_enabled = true;
                h.input(Input::AppStarted {
                    id: "editor".into(),
                    generation: "new".into(),
                });
            } else {
                h.machine.done_check.changed_windows.insert("other".into());
            }
            assert!(act_commands(&h.text(2, "click 256 20\n")).is_empty());
            let next = h.round_with_picture(3, first.clone(), None);
            assert!(has_start_turn(&next, 3));
            let text = request_text(&next);
            assert!(text.contains(NO_EXTRA_TABS));
            assert!(text.contains(r#"Your answer "30" is kept for the user"#));
        }
    }

    #[test]
    fn a_failed_reply_with_input_does_not_inherit_a_previous_refused_close() {
        let first = strip_picture(1, START_PAGE, &[6], 1.0);
        let two = strip_picture(2, GUIDE, &[6, 10], 1.0);
        let mut h = browser_task("Read", first.clone());
        request_cleanup(&mut h);
        h.round_with_picture(2, two.clone(), None);
        assert!(act_commands(&h.text(2, "click 256 20\n")).is_empty());
        h.round_with_picture(3, two, None);
        assert_eq!(act_commands(&h.text(3, "type \"more\"\n")), [2]);
        fail_request(&mut h, EngineErrorKind::Server, 503);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        assert!(has_start_turn(&h.round_with_picture(4, first, None), 4));
    }

    #[test]
    fn real_work_before_a_close_still_needs_the_model_when_no_tabs_remain() {
        let first = strip_picture(1, START_PAGE, &[6], 1.0);
        let two = strip_picture(2, GUIDE, &[6, 10], 1.0);
        for reply in [
            "type \"more\"\nclick 256 20\n",
            "click 100 100\nkey ctrl+w\n",
        ] {
            let mut h = browser_task("Read", first.clone());
            request_cleanup(&mut h);
            h.round_with_picture(2, two.clone(), None);
            assert_eq!(act_commands(&h.reply(2, reply)), [2]);
            h.result(2, ActionResult::Ok);
            if reply.starts_with("click") {
                assert_eq!(act_commands(&h.tick(120)), [3]);
                h.result(3, ActionResult::Ok);
            }
            h.tick(400);
            let next = h.round_with_picture(3, first.clone(), None);
            assert!(has_start_turn(&next, 3), "{reply}");
            let text = request_text(&next);
            assert!(text.contains(NO_EXTRA_TABS));
            assert!(text.contains(r#"Your answer "30" is kept for the user"#));
            assert!(text.contains("nothing left to close"));
            assert!(text.contains("write done with this answer"));
            assert!(text.contains("do not open a page again"));
        }
    }

    #[test]
    fn a_filled_empty_tab_needs_replacetab_even_if_the_model_tries_to_close_it() {
        let blank = "New Tab - Google Chrome";
        let mut h = browser_task("How long?", tab_picture(1, blank, 292, 2, false));
        request_cleanup(&mut h);
        h.round_with_picture(2, tab_picture(2, GUIDE, 292, 2, false), None);
        assert!(act_commands(&h.text(2, "key ctrl+w\n")).is_empty());
        let next = h.round_with_picture(3, tab_picture(3, GUIDE, 292, 2, false), None);
        let text = request_text(&next);
        assert!(text.contains(
            "key ctrl+w -> not done: Do not close the last tab — use replacetab instead."
        ));
        assert!(text.contains(FILLED_BLANK));
        assert_eq!(act_commands(&h.reply(3, "replacetab\n")), [2]);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(4, tab_picture(4, blank, 292, 2, false), None);
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
    }

    #[test]
    fn a_misspelled_cleanup_command_before_done_gets_one_more_try() {
        let blank = "New Tab - Google Chrome";
        let mut h = browser_task("How long?", tab_picture(1, blank, 292, 2, false));
        click_cycle(&mut h, 1, 1, 1, 1);
        h.round_with_picture(2, tab_picture(2, GUIDE, 292, 2, false), None);
        h.text(2, "done \"30\"\n");
        let check = h.round_with_picture(3, tab_picture(3, GUIDE, 292, 2, false), None);
        assert!(request_text(&check).contains(FILLED_BLANK));
        assert!(act_commands(&h.text(3, "replatab\ndone \"30\"\n")).is_empty());
        assert_eq!(h.machine.state, TaskState::Running);
        let retry = h.round_with_picture(4, tab_picture(4, GUIDE, 292, 2, false), None);
        let text = request_text(&retry);
        assert!(text.contains("Invalid lines:\n- `replatab`: unknown command"));
        assert!(text.contains(FILLED_BLANK));
        assert_eq!(act_commands(&h.reply(4, "replacetab\n")), [2]);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        let effects = h.round_with_picture(5, tab_picture(5, blank, 292, 2, false), None);
        assert!(!has_start_turn(&effects, 5));
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
    }

    #[test]
    fn a_cleanup_typo_after_a_refused_close_gets_one_retry_across_looks() {
        let blank = "New Tab - Google Chrome";
        let mut h = browser_task("Read it", tab_picture(1, blank, 292, 2, false));
        request_cleanup(&mut h);
        let page = tab_picture(2, GUIDE, 292, 2, false);
        h.round_with_picture(2, page.clone(), None);
        assert!(act_commands(&h.text(2, "key ctrl+w\n")).is_empty());
        let again = h.round_with_picture(3, page.clone(), None);
        assert!(request_text(&again).contains(FILLED_BLANK));
        h.text(3, "replatab\ndone \"30\"\n");
        assert_eq!(h.machine.state, TaskState::Running);
        let retry = request_text(&h.round_with_picture(4, page.clone(), None));
        assert!(retry.contains("Invalid lines:\n- `replatab`: unknown command"));
        assert!(retry.contains(FILLED_BLANK));
        h.text(4, "look\n");
        h.round_with_picture(5, page, None);
        h.text(5, "All finished.\ndone\n");
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
    }

    #[test]
    fn a_cleanup_retry_keeps_the_answer_given_after_a_bare_done() {
        let blank = "New Tab - Google Chrome";
        let mut h = browser_task("Read it", tab_picture(1, blank, 292, 2, false));
        h.text(1, "click 100 100\ndone\n");
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let page = tab_picture(2, GUIDE, 292, 2, false);
        h.round_with_picture(2, page.clone(), None);
        h.text(2, "replatab\ndone \"30\"\n");
        h.round_with_picture(3, page, None);
        assert_eq!(act_commands(&h.reply(3, "replacetab\n")), [2]);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(4, tab_picture(3, blank, 292, 2, false), None);
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
    }

    #[test]
    fn done_after_the_next_tab_close_fails_repeats_cleanup_with_the_strip() {
        for result in [ActionResult::Stale, ActionResult::Rejected("failed".into())] {
            let mut h = browser_task("Read it", tab_picture(1, START_PAGE, 292, 2, false));
            request_cleanup(&mut h);
            h.round_with_picture(2, tab_picture(2, GUIDE, 758, 2, false), None);
            assert_eq!(act_commands(&h.reply(2, "key ctrl+w\n")), [2]);
            h.result(2, ActionResult::Ok);
            h.tick(400);
            let last = tab_picture(3, START_PAGE, 530, 2, false);
            h.round_with_picture(3, last.clone(), None);
            let close = "click 240 10 \"x\"\nlook\n";
            assert_eq!(act_commands(&h.text(3, close)), [3]);
            h.result(3, result);
            h.tick(80);
            h.round_with_picture(4, last.clone(), None);
            let saved = serde_json::to_value(h.machine.record(h.now)).unwrap();
            assert!(saved["continuation"].get("cleanup_failed").is_none());
            h.text(4, "done\n");
            let retry = h.round_with_picture(5, last, None);
            assert!(request_text(&retry).contains("Compare the two."));
            assert_eq!(request_images(&retry).len(), 2);
            assert_eq!(h.machine.done_check.rechecks, 0);
            assert_eq!(act_commands(&h.text(5, close)), [4]);
            h.result(4, ActionResult::Ok);
            h.tick(400);
            h.round_with_picture(6, tab_picture(4, START_PAGE, 292, 2, false), None);
            assert_eq!(h.machine.summary.as_deref(), Some("30"));
        }
    }

    #[test]
    fn a_cleanup_typo_after_closing_one_of_two_extra_tabs_repeats_the_strip() {
        let mut h = browser_task("Read it", tab_picture(1, START_PAGE, 292, 2, false));
        request_cleanup(&mut h);
        h.round_with_picture(2, tab_picture(2, GUIDE, 758, 2, false), None);
        assert_eq!(act_commands(&h.reply(2, "key ctrl+w\n")), [2]);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        let last = tab_picture(3, "Cedar - Google Chrome", 530, 2, false);
        let next = h.round_with_picture(3, last.clone(), None);
        assert_eq!(request_images(&next).len(), 2);
        h.text(3, "kye ctrl+w\ndone\n");
        assert_eq!(h.machine.state, TaskState::Running);
        let retry = h.round_with_picture(4, last, None);
        assert_eq!(request_images(&retry).len(), 2);
        let text = request_text(&retry);
        assert!(text.contains("kye ctrl+w") && text.contains("narrow extra picture"));
        h.text(4, "kye ctrl+w\ndone\n");
        assert_eq!(h.machine.state, TaskState::Done);
    }

    #[test]
    fn a_different_window_does_not_inherit_a_closed_windows_blank_tab() {
        let blank = "New Tab - Google Chrome";
        let mut h = browser_task("Read it", tab_picture(1, blank, 292, 2, false));
        request_cleanup(&mut h);
        // The original window is gone. There is one window again, but
        // the strip now belongs to a different window.
        let mut other = tab_picture(2, GUIDE, 292, 2, false);
        other.scene.focused_window_key = Some(uuid::Uuid::from_u128(11));
        let next = h.round_with_picture(2, other, None);
        assert!(!request_text(&next).contains(FILLED_BLANK));
    }

    #[test]
    fn prose_before_done_only_repeats_a_cleanup_check_once() {
        for cleanup in [false, true] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            let reply = "All finished.\ndone \"30\"\n";
            if cleanup {
                request_cleanup(&mut h);
                h.start_round(2, 2);
                h.text(2, reply);
                let text = request_text(&h.start_round(3, 2));
                assert!(text.contains("Check the result in this new picture first."));
                assert!(text.contains(PLAIN_CLEANUP) && text.contains("All finished."));
                h.text(3, reply);
            } else {
                h.text(1, reply);
            }
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.summary.as_deref(), Some("30"));
        }
    }

    #[test]
    fn another_tab_next_to_a_new_tab_still_belongs_to_the_user() {
        let mut h = browser_task(
            "Read it",
            tab_picture(1, "New Tab - Chromium", 530, 2, true),
        );
        h.text(1, "key ctrl+tab\nlook\n");
        h.result(1, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(2, tab_picture(2, "Inbox - Chromium", 530, 2, true), None);
        h.text(2, "done \"30\"\n");
        assert_eq!(h.machine.state, TaskState::Done);
    }

    #[test]
    fn a_browser_suffix_in_the_document_title_does_not_make_it_an_empty_tab() {
        let title = "New Tab - Google Chrome - Google Chrome";
        let mut h = browser_task("Read it", tab_picture(1, title, 292, 2, false));
        click_cycle(&mut h, 1, 1, 1, 1);
        h.round_with_picture(2, tab_picture(2, GUIDE, 292, 2, false), None);
        h.text(2, "done \"30\"\n");
        assert_eq!(h.machine.state, TaskState::Done);
    }

    #[test]
    fn a_background_tab_needs_cleanup_even_if_the_title_never_changed() {
        let mut h = browser_task("Read it", tab_picture(1, START_PAGE, 520, 2, false));
        h.text(1, "click 100 100 ctrl\nlook\n");
        h.result(1, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(2, tab_picture(2, START_PAGE, 758, 2, false), None);
        h.text(2, "done \"30\"\n");
        let next = h.round_with_picture(3, tab_picture(3, START_PAGE, 758, 2, false), None);
        assert_eq!(request_images(&next).len(), 2);
        assert!(act_commands(&h.text(3, "key ctrl+w\n")).is_empty());
    }

    #[test]
    fn bare_done_still_protects_the_original_tab_with_an_extra_tab_in_the_background() {
        let mut h = browser_task("Read it", tab_picture(1, START_PAGE, 520, 2, false));
        h.text(1, "click 100 100 ctrl\ndone\n");
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let check = h.round_with_picture(2, tab_picture(2, START_PAGE, 758, 2, false), None);
        assert_eq!(request_images(&check).len(), 2);
        assert!(act_commands(&h.text(2, "key ctrl+w\n")).is_empty());
    }

    #[test]
    fn the_last_browser_picture_still_counts_when_done_is_in_another_app() {
        for (title, plus, cleanup) in [(START_PAGE, 758, true), (GUIDE, 520, false)] {
            let mut h = Harness::apps();
            h.input(Input::Start {
                text: "Read it".into(),
            });
            h.round_with_picture(1, tab_picture(1, START_PAGE, 520, 2, false), None);
            click_cycle(&mut h, 1, 1, 1, 1);
            h.round_with_picture(2, tab_picture(2, title, plus, 2, false), None);
            connect_switch(&mut h, 2, "switch Editor\n", "Editor");
            h.start_round(3, 1);
            h.text(3, "done \"30\"\n");
            assert_eq!(h.machine.state == TaskState::Running, cleanup);
        }
    }

    #[test]
    fn a_browser_that_exits_does_not_lend_its_strip_to_its_replacement() {
        let mut h = Harness::apps();
        h.input(Input::Start {
            text: "Read it".into(),
        });
        h.round_with_picture(1, tab_picture(1, START_PAGE, 758, 2, false), None);
        h.input(Input::Port(AgentPortEvent::Closed));
        h.input(Input::Resume);
        h.round_with_picture(2, tab_picture(2, START_PAGE, 292, 2, false), None);
        h.text(2, "click 100 100\ndone \"30\"\n");
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let check = h.round_with_picture(3, tab_picture(3, GUIDE, 530, 2, false), None);
        assert_eq!(request_images(&check).len(), 2);
        assert_eq!(act_commands(&h.text(3, "key ctrl+w\n")), [2]);
    }

    #[test]
    fn replacing_the_empty_tab_finishes_even_for_bare_done() {
        let blank = "New Tab - Google Chrome";
        let mut h = browser_task("Check the page", tab_picture(1, blank, 292, 2, false));
        h.text(1, "click 100 100\ndone\n");
        h.result(1, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(2, tab_picture(2, GUIDE, 292, 2, false), None);
        h.reply(2, "replacetab\n");
        h.result(2, ActionResult::Ok);
        h.tick(400);
        let next = h.round_with_picture(3, tab_picture(3, blank, 292, 2, false), None);
        assert!(!has_start_turn(&next, 3));
        assert_eq!(h.machine.state, TaskState::Done);
    }

    #[test]
    fn checking_the_answer_by_switching_tabs_is_not_closing_a_tab() {
        let mut h = browser_task("Read it", tab_picture(1, START_PAGE, 520, 2, false));
        let answer = h.picture();
        request_cleanup(&mut h);
        h.round_with_picture(2, tab_picture(2, GUIDE, 520, 2, false), None);
        h.text(2, "click 100 10 \"Check the other tab\"\nlook\n");
        h.result(2, ActionResult::Ok);
        assert!(h.machine.done_check.input_since_check);
        h.tick(400);
        let next = h.round_with_picture(3, tab_picture(3, START_PAGE, 520, 2, false), None);
        assert!(has_start_turn(&next, 3));
        h.text(3, "done \"45\"\n");
        assert_eq!(h.machine.summary.as_deref(), Some("45"));
        h.assert_picture(&answer);
    }

    #[test]
    fn a_recheck_without_text_keeps_the_original_answer() {
        let mut h = browser_task("Read it", tab_picture(1, START_PAGE, 520, 2, false));
        request_cleanup(&mut h);
        h.round_with_picture(2, tab_picture(2, GUIDE, 758, 2, false), None);
        h.text(2, "click 100 100\ndone\n");
        h.result(2, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(3, tab_picture(3, GUIDE, 758, 2, false), None);
        h.reply(3, "key ctrl+w\n");
        h.result(3, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(4, tab_picture(4, START_PAGE, 520, 2, false), None);
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
    }

    #[test]
    fn a_rejected_strip_does_not_disable_local_tab_counts_in_the_next_app() {
        let mut h = Harness::apps();
        h.input(Input::Start {
            text: "Read it".into(),
        });
        h.round_with_picture(1, tab_picture(1, START_PAGE, 520, 2, false), None);
        request_cleanup(&mut h);
        h.round_with_picture(2, tab_picture(2, GUIDE, 758, 2, false), None);
        fail_request(&mut h, EngineErrorKind::Rejected, 422);
        h.round_with_picture(2, tab_picture(3, GUIDE, 758, 2, false), None);
        connect_switch(&mut h, 3, "switch Editor\n", "Editor");
        h.round_with_picture(3, tab_picture(1, START_PAGE, 520, 2, false), None);
        h.text(4, "click 40 80\nlook\n");
        h.result(2, ActionResult::Ok);
        h.tick(400);
        let next = h.round_with_picture(4, tab_picture(2, GUIDE, 520, 2, false), None);
        assert_eq!(request_images(&next).len(), 1);
        assert!(act_commands(&h.text(5, "key ctrl+w\n")).is_empty());
    }

    #[test]
    fn cleanup_compares_an_added_tab_and_finishes_as_soon_as_it_is_gone() {
        for close in ["key ctrl+w\n", "click 710 20 \"x\"\nlook\n"] {
            let mut h = browser_task("How long?", tab_picture(1, START_PAGE, 520, 1, false));
            click_cycle(&mut h, 1, 1, 1, 1);
            h.round_with_picture(2, tab_picture(2, GUIDE, 758, 1, false), None);
            let answer = h.picture();
            h.text(2, "done \"30\"\n");
            let effects = h.round_with_picture(3, tab_picture(3, GUIDE, 758, 1, false), None);
            assert_eq!(request_images(&effects).len(), 2);
            assert!(request_text(&effects).contains("Compare the two."));
            assert_eq!(act_commands(&h.reply(3, close)), [2]);
            h.result(2, ActionResult::Ok);
            h.tick(400);
            let effects = h.round_with_picture(4, tab_picture(4, START_PAGE, 520, 1, false), None);
            assert!(!has_start_turn(&effects, 4));
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.summary.as_deref(), Some("30"));
            h.assert_picture(&answer);
        }
    }

    #[test]
    fn cleanup_still_compares_a_moving_button_a_full_row_or_an_unknown_layout() {
        for (title, start, now) in [
            (GUIDE, 520, 651), // Partway through closing, still 131 desktop pixels to the right.
            (GUIDE, 520, 582), // 31 image pixels at half scale.
            (GUIDE, 1212, 1212),
            (GUIDE, 520, 1256), // Only a window control is visible.
            ("Guide — Mozilla Firefox", 520, 520),
        ] {
            let mut h = browser_task("Read it", tab_picture(1, title, start, 2, true));
            request_cleanup(&mut h);
            let effects = h.round_with_picture(2, tab_picture(2, title, now, 2, true), None);
            assert_eq!(request_images(&effects).len(), 2);
            assert!(request_text(&effects).contains("Compare the two."));
        }
    }

    #[test]
    fn unchanged_tab_count_protects_only_cleanup_replies_based_on_that_picture() {
        let first = tab_picture(1, START_PAGE, 520, 2, false);
        let guide = tab_picture(2, GUIDE, 520, 2, false);
        let mut h = browser_task("Close this tab", first.clone());
        h.text(1, "look\n");
        h.round_with_picture(2, guide.clone(), None);
        assert_eq!(act_commands(&h.text(2, "key ctrl+w\n")), [1]);

        let mut h = browser_task("Read it", first);
        request_cleanup(&mut h);
        let effects = h.round_with_picture(2, guide.clone(), None);
        assert_eq!(request_images(&effects).len(), 1);
        let text = request_text(&effects);
        assert!(text.contains("Check the result in this new picture first."));
        assert!(text.contains(NO_EXTRA_TABS));
        assert!(text.contains(r#"Your answer "30" is kept for the user"#));
        assert!(!text.contains("Close temporary tabs"));
        // An ordinary page click can mean more work, even after an early answer.
        h.text(2, "click 100 80\nlook\n");
        h.result(2, ActionResult::Ok);
        h.tick(400);
        let effects = h.round_with_picture(3, guide.clone(), None);
        assert!(has_start_turn(&effects, 3));
        assert_eq!(request_images(&effects).len(), 1);
        // The live title may have changed since the picture that prompted this reply.
        h.change(3, h.now, true, 0.01);
        assert!(act_commands(&h.text(3, "key ctrl+w\nkey enter\n")).is_empty());
        assert_eq!(h.machine.next_command, 3);
        assert!(!h.machine.done_check.closed_window);
        // A correction before the fresh picture cancels the kept answer.
        h.input(Input::Say {
            text: "Close that tab".into(),
        });
        let effects = h.round_with_picture(4, guide, None);
        assert!(request_text(&effects)
            .contains("- key ctrl+w -> not done: This window has no extra tabs."));
        assert_eq!(act_commands(&h.text(4, "key ctrl+w\n")), [3]);
    }

    #[test]
    fn bare_done_and_a_rejected_strip_still_protect_the_users_tabs() {
        let mut h = browser_task("Read it", tab_picture(1, START_PAGE, 520, 2, false));
        h.text(1, "click 100 100\ndone\n");
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let effects = h.round_with_picture(2, tab_picture(2, GUIDE, 758, 2, false), None);
        assert_eq!(request_images(&effects).len(), 2);
        fail_request(&mut h, EngineErrorKind::Rejected, 422);
        let effects = h.round_with_picture(2, tab_picture(3, GUIDE, 520, 2, false), None);
        assert_eq!(request_images(&effects).len(), 1);
        assert!(act_commands(&h.text(3, "key ctrl+w\n")).is_empty());
        assert!(!h.machine.done_check.input_since_check);
    }

    #[test]
    fn no_extra_tabs_still_checks_running_apps_and_finishes_when_they_close() {
        let mut h = Harness::apps();
        h.input(Input::Start {
            text: "Read it".into(),
        });
        h.round_with_picture(1, tab_picture(1, "Mail - Chromium", 520, 2, false), None);
        h.input(Input::AppStarted {
            id: "editor".into(),
            generation: "new".into(),
        });
        h.text(1, "done \"30\"\n");
        h.input(Input::AppsChecked {
            turn: 1,
            text: Some("30".into()),
            remaining: vec![RemainingApp {
                label: "Editor".into(),
                close_by: "Editor".into(),
            }],
        });
        let effects =
            h.round_with_picture(2, tab_picture(2, "Inbox - Chromium", 520, 2, false), None);
        assert_eq!(request_images(&effects).len(), 1);
        let text = request_text(&effects);
        assert!(text.contains(r#"Reply close "Editor" now"#));
        assert!(text.contains(NO_EXTRA_TABS) && !text.contains("Close temporary tabs"));
        close_other_app(&mut h, 2, "editor");
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
    }

    #[test]
    fn cleaning_and_kept_answer_use_the_scaled_first_strip_only_in_the_current_message() {
        use super::super::engine::Part;
        let mut h = browser_task("How long?", browser_picture(1, START_PAGE));
        click_cycle(&mut h, 1, 1, 1, 1);
        let effects = h.round_with_picture(2, browser_picture(2, GUIDE), None);
        assert_eq!(request_images(&effects).len(), 1);
        h.text(2, "done \"30\"\n");
        let guide = browser_picture(3, GUIDE);
        let effects = h.round_with_picture(3, guide.clone(), None);
        let parts = &request(&effects).messages.last().unwrap().parts;
        let [Part::Text(text), Part::Jpeg(strip), Part::Jpeg(current), Part::Text(_)] =
            parts.as_slice()
        else {
            panic!("expected strip then picture")
        };
        assert_eq!(current, &guide.jpeg);
        let decoded = image::load_from_memory_with_format(strip, image::ImageFormat::Jpeg)
            .unwrap()
            .into_rgb8();
        assert_eq!(decoded.dimensions(), (160, 22));
        assert!(decoded.get_pixel(100, 10)[0] > 240);
        assert!(text.contains("Before the user gets this answer, clean up. The narrow extra picture shows the tab strip of this window when the task began; the other picture shows it now. Compare the two. A tab that was already there belongs to the user and stays, even if it shows another page now. If there are more tabs now than then, you opened the extra ones: close one now, with key ctrl+w if it is the tab shown, otherwise click the x on it. If there are as many tabs as then, repeat done with the same answer."));
        assert!(!text.contains("Close temporary tabs"));
        assert_eq!(act_commands(&h.reply(3, "key ctrl+w\n")), [2]);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        let start = browser_picture(4, START_PAGE);
        let next = h.round_with_picture(4, start.clone(), None);
        assert_eq!(request_images(&next), [strip.as_ref(), start.jpeg.as_ref()]);
        let text = request_text(&next);
        assert!(text.contains(r#"Your answer "30" is kept for the user. The narrow extra picture shows the tab strip of this window when the task began; the other picture shows it now. If there are more tabs now than then, close an extra one: key ctrl+w if it is the tab shown, otherwise click the x on it. If there are as many tabs as then, everything you opened is closed: write done with this answer and do not open a page again to check it. Go on with the task only if this answer does not yet give what the user asked for."#));
        assert!(!text.contains("Compare the two."));
        h.text(4, "look\n");
        let later = h.round_with_picture(5, start, None);
        assert_eq!(request_images(&later).len(), 1);
        assert!(!request_text(&later).contains("narrow extra picture"));
        h.text(5, "done \"30 minutes\"\n");
        assert_eq!(h.machine.summary.as_deref(), Some("30 minutes"));
    }

    #[test]
    fn cleanup_uses_each_apps_own_strip_and_keeps_the_started_app_instructions() {
        let mut h = Harness::apps();
        h.input(Input::Start {
            text: "Read it".into(),
        });
        h.round_with_picture(1, browser_picture(1, "Mail - Chromium"), None);
        h.input(Input::AppStarted {
            id: "editor".into(),
            generation: "new".into(),
        });
        h.text(1, "done \"30\"\n");
        h.input(Input::AppsChecked {
            turn: 1,
            text: Some("30".into()),
            remaining: vec![RemainingApp {
                label: r#""Editor" (editor)"#.into(),
                close_by: "Editor".into(),
            }],
        });
        let mail = h.round_with_picture(2, browser_picture(2, "Inbox - Chromium"), None);
        assert!(request_text(&mail).contains(r#"Reply close "Editor" now, unless the request itself says to open it or leave it open. The narrow extra picture"#));
        h.text(2, "switch Editor\n");
        h.input(connected(h.machine.run_epoch, "Editor", false));
        let editor = h.round_with_picture(3, browser_picture(2, "Draft — Mozilla Firefox"), None);
        assert_eq!(request_images(&editor).len(), 2);
        assert_ne!(request_images(&mail)[0], request_images(&editor)[0]);
        h.text(3, "switch Mail\n");
        h.input(connected(h.machine.run_epoch, "Mail", false));
        let back = h.round_with_picture(4, browser_picture(3, "Mail - Chromium"), None);
        assert_eq!(request_images(&back).len(), 2);
        assert_eq!(request_images(&mail)[0], request_images(&back)[0]);
    }

    #[test]
    fn confirmed_extra_tabs_behind_the_protected_page_call_for_one_click() {
        let mut h = browser_task("Compare", tab_picture(1, START_PAGE, 292, 2, false));
        h.text(1, "click 100 100\ndone \"Cedar\"\n");
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let check = h.round_with_picture(2, tab_picture(2, GUIDE, 996, 2, false), None);
        assert!(request_text(&check).contains("Compare the two."));
        assert!(!request_text(&check).contains("It is final:"));
        h.reply(2, "key ctrl+w\n");
        h.result(2, ActionResult::Ok);
        h.tick(400);
        let behind = r#"Your answer "Cedar" is kept for the user. It is final: do not check or compare anything again and do not open any page. The page shown was open before the task and stays. The tab strip still has extra tabs that you opened; the narrow extra picture shows the strip when the task began. Reply with one click on the x of an extra tab."#;
        for (turn, plus) in [(3, 758), (4, 758), (5, 530)] {
            let next = h.round_with_picture(
                turn,
                tab_picture(turn, &format!("(2) {START_PAGE}"), plus, 2, false),
                None,
            );
            assert_eq!(request_images(&next).len(), 2);
            let text = request_text(&next);
            assert!(text.contains(behind) && !text.contains("If there are more tabs now"));
            if turn == 3 {
                h.text(turn, "look\n");
            } else {
                h.text(turn, "click 240 10 \"x\"\nlook\n");
                h.result(turn - 1, ActionResult::Ok);
                h.tick(400);
            }
        }
        h.round_with_picture(6, tab_picture(6, START_PAGE, 292, 2, false), None);
        assert_eq!(h.machine.summary.as_deref(), Some("Cedar"));
    }

    #[test]
    fn the_eighth_ineffective_cleanup_round_finishes_only_with_a_kept_answer() {
        for done in ["done \"Cedar\"", "done"] {
            let mut h = browser_task("Compare", picture(1));
            h.text(1, &format!("key enter\n{done}\n"));
            h.result(1, ActionResult::Ok);
            h.tick(400);
            for turn in 2..=9 {
                let mut s = scene();
                s.focused_window_title = Some(format!("Page {turn}"));
                assert!(has_start_turn(&h.round_with_scene(turn, turn, s), turn));
                h.text(turn, "look\n");
            }
            if done == "done" {
                assert_eq!(h.machine.state, TaskState::Running);
            } else {
                assert_eq!(h.machine.state, TaskState::Done);
                assert_eq!(h.machine.summary.as_deref(), Some("Cedar"));
                assert!(h.machine.lease.is_none());
            }
        }
    }

    #[test]
    fn visible_closing_on_round_eight_resets_the_stall_count_but_not_the_total() {
        for kind in ["plus", "windows", "replace", "app"] {
            let mut h = browser_task("Compare", tab_picture(1, START_PAGE, 292, 2, false));
            request_cleanup(&mut h);
            let mut page = tab_picture(2, GUIDE, 758, 2, false);
            if kind == "windows" {
                page.scene.window_count = 3;
            }
            for turn in 2..=9 {
                h.round_with_picture(turn, page.clone(), None);
                if turn < 9 {
                    h.text(turn, "look\n");
                }
            }
            if kind == "app" {
                h.machine.apps_enabled = true;
                h.input(Input::AppStarted {
                    id: "Editor".into(),
                    generation: "new".into(),
                });
                close_other_app(&mut h, 9, "Editor");
            } else {
                let action = if kind == "replace" {
                    "replacetab\n"
                } else {
                    "click 230 10 \"x\"\nlook\n"
                };
                assert_eq!(act_commands(&h.reply(9, action)), [2]);
                h.result(2, ActionResult::Ok);
                h.tick(400);
                if kind == "plus" {
                    page = tab_picture(3, GUIDE, 530, 2, false);
                }
                if kind == "replace" {
                    page = tab_picture(3, "New Tab - Google Chrome", 758, 2, false);
                }
                if kind == "windows" {
                    page.scene.window_count -= 1;
                }
            }
            let next = h.round_with_picture(10, page.clone(), None);
            assert!(has_start_turn(&next, 10), "{kind}");
            assert_eq!(h.machine.done_check.progress.stalled, 0, "{kind}");
            assert_eq!(h.machine.done_check.progress.rounds, 8);
            for turn in 10..=17 {
                h.text(turn, "look\n");
                if turn < 17 {
                    h.round_with_picture(turn + 1, page.clone(), None);
                }
            }
            assert_eq!(h.machine.summary.as_deref(), Some("30"), "{kind}");
        }
    }

    #[test]
    fn cleanup_stops_after_twenty_rounds_even_when_tabs_keep_closing() {
        let mut h = browser_task("Compare", tab_picture(1, START_PAGE, 292, 2, false));
        request_cleanup(&mut h);
        let mut page = tab_picture(2, GUIDE, 530, 2, false);
        for turn in 2..=21 {
            assert!(has_start_turn(
                &h.round_with_picture(turn, page.clone(), None),
                turn
            ));
            // Vary the commands so the alternating-action guard doesn't fire first.
            if turn % 2 == 0 {
                h.text(turn, &format!("click {} 100\nlook\n", 20 * turn));
                page = tab_picture(turn + 1, "Birch - Google Chrome", 758, 2, false);
            } else {
                h.reply(turn, "key ctrl+w\n");
                page = tab_picture(turn + 1, GUIDE, 530, 2, false);
            }
            h.change_with_scene(turn + 1, h.now, 0.1, page.scene.clone());
            h.result(turn, ActionResult::Ok);
            h.tick(400);
        }
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
    }

    #[test]
    fn alternating_during_cleanup_or_hitting_the_step_limit_on_a_look_delivers_the_answer() {
        for alternating in [true, false] {
            let mut h = browser_task("Read it", picture(1));
            request_cleanup(&mut h);
            h.start_round(2, 2);
            if alternating {
                for turn in 2..=12 {
                    let key = if turn % 2 == 0 { "a" } else { "b" };
                    h.text(turn, &format!("key {key}\nlook\n"));
                    let mut s = scene();
                    s.window_count = 1 + (turn % 2) as usize;
                    h.change_with_scene(turn + 1, h.now, 0.1, s.clone());
                    h.result(turn, ActionResult::Ok);
                    h.tick(400);
                    if turn < 12 {
                        assert!(has_start_turn(
                            &h.round_with_scene(turn + 1, turn + 1, s),
                            turn + 1
                        ));
                    }
                }
            } else {
                h.machine.settings.step_limit = 2;
                h.text(2, "look\n");
            }
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.summary.as_deref(), Some("30"));
        }
    }

    #[test]
    fn a_click_can_close_a_background_tab_while_the_original_page_is_shown() {
        let mut h = browser_task("Read it", browser_picture(1, START_PAGE));
        request_cleanup(&mut h);
        h.round_with_picture(2, browser_picture(2, START_PAGE), None);
        h.text(2, "click 120 10 \"x\"\nlook\n");
        h.result(2, ActionResult::Ok);
        h.tick(400);
        let effects = h.round_with_picture(3, browser_picture(3, START_PAGE), None);
        assert_eq!(request_images(&effects).len(), 2);
        assert!(request_text(&effects)
            .contains(r#"Your answer "30" is kept for the user. The narrow extra picture"#));
    }

    #[test]
    fn unsuitable_strips_leave_the_ordinary_cleanup_and_answer_unchanged() {
        for case in [
            "non-browser",
            "broken jpeg",
            "initial windows",
            "current windows",
            "different browser",
            "no browser suffix",
            "width",
            "request",
            "correction",
        ] {
            let mut first = browser_picture(1, START_PAGE);
            let mut now = browser_picture(2, GUIDE);
            match case {
                "non-browser" => first.scene = scene(),
                "broken jpeg" => first.jpeg = Arc::from([]),
                "initial windows" => first.scene.window_count = 2,
                "current windows" => now.scene.window_count = 2,
                "different browser" => {
                    now.scene.focused_window_title = Some("Map - Chromium".into())
                }
                "no browser suffix" => now.scene = scene(),
                "width" => now.image_width += 1,
                _ => {}
            }
            let request = if case == "request" {
                "Keep it there"
            } else {
                "Read it"
            };
            let mut h = browser_task(request, first);
            if case == "correction" {
                h.machine.context.add_user_text("保留网页");
            }
            request_cleanup(&mut h);
            let effects = h.round_with_picture(2, now.clone(), None);
            assert_eq!(request_images(&effects).len(), 1, "{case}");
            assert!(request_text(&effects).contains(PLAIN_CLEANUP), "{case}");
            h.reply(2, "key ctrl+w\n");
            h.result(2, ActionResult::Ok);
            h.tick(400);
            let effects = h.round_with_picture(3, now, None);
            assert_eq!(request_images(&effects).len(), 1, "{case}");
            assert!(request_text(&effects).contains(PLAIN_ANSWER), "{case}");
        }
    }

    #[test]
    fn a_restart_keeps_the_first_title_but_never_recaptures_its_strip() {
        let mut h = browser_task("Read it", browser_picture(1, START_PAGE));
        request_cleanup(&mut h);
        let effects = h.round_with_picture(2, browser_picture(2, GUIDE), None);
        assert_eq!(request_images(&effects).len(), 2);
        h.reply(2, "key ctrl+w\n");
        h.result(2, ActionResult::Ok);
        let effects = h.tick(400);
        let data = serde_json::to_value(saved(&effects).unwrap()).unwrap();
        assert_eq!(
            data["continuation"]["first_windows"][""],
            serde_json::json!([START_PAGE, 1])
        );
        let mut record: TaskRecord = serde_json::from_value(data).unwrap();
        record.restart();
        h.machine = TaskMachine::restore(record, TaskSettings::default(), false, h.now, 0).unwrap();
        h.input(Input::Resume);
        let effects = h.round_with_picture(4, browser_picture(3, START_PAGE), None);
        assert!(request_text(&effects).contains(PLAIN_ANSWER));
        assert_eq!(request_images(&effects).len(), 1);
        assert!(h.machine.tab_strips.is_empty());
        assert!(h.machine.pending_closes.is_empty());
        assert!(act_commands(&h.text(3, "key ctrl+w\n")).is_empty());
    }

    fn fail_request(h: &mut Harness, kind: EngineErrorKind, status: u16) -> Vec<Effect> {
        h.input(Input::Engine {
            epoch: h.machine.run_epoch,
            turn: h.machine.next_turn - 1,
            event: EngineEvent::Failed(EngineError {
                kind,
                message: "model refused".into(),
                status: Some(status),
            }),
            timing: TurnTiming::default(),
        })
    }

    #[test]
    fn rejected_strip_repeats_the_same_check_or_reminder_without_strips_from_then_on() {
        for (round, plain) in [(2, PLAIN_CLEANUP), (3, PLAIN_ANSWER)] {
            let mut h = browser_task("Read it", browser_picture(1, START_PAGE));
            request_cleanup(&mut h);
            let mut page = browser_picture(2, GUIDE);
            let mut effects = h.round_with_picture(2, page.clone(), None);
            if round == 3 {
                assert_eq!(act_commands(&h.reply(2, "key ctrl+w\n")), [2]);
                h.result(2, ActionResult::Ok);
                h.tick(400);
                page = browser_picture(3, "Map - Google Chrome");
                effects = h.round_with_picture(3, page.clone(), None);
            }
            assert_eq!(request_images(&effects).len(), 2);
            let steps = h.machine.steps.len();
            let retry = fail_request(&mut h, EngineErrorKind::Rejected, 422);
            assert!(retry
                .iter()
                .any(|e| matches!(e, Effect::Fetch {round: r, ..} if *r == round)));
            let effects = h.round_with_picture(round, page, None);
            assert_eq!(request_images(&effects).len(), 1);
            assert!(request_text(&effects).contains(plain));
            assert!(!request_text(&effects).contains("narrow extra picture"));
            assert_eq!(h.machine.steps.len(), steps);
            assert_eq!(h.machine.done_check.rechecks, 0);
            assert_eq!(act_commands(&h.reply(round + 1, "key ctrl+w\n")), [round]);
            h.result(round, ActionResult::Ok);
            h.tick(400);
            let effects = h.round_with_picture(round + 1, browser_picture(4, START_PAGE), None);
            assert_eq!(request_images(&effects).len(), 1);
            assert!(request_text(&effects).contains(PLAIN_ANSWER));
            fail_request(&mut h, EngineErrorKind::Rejected, 400);
            assert_eq!(h.machine.reason, Some(PauseReason::Error));
        }
    }

    #[test]
    fn auth_rate_limit_and_server_errors_do_not_disable_strips() {
        for (kind, status) in [
            (EngineErrorKind::Auth, 401),
            (EngineErrorKind::Auth, 403),
            (EngineErrorKind::RateLimited, 429),
            (EngineErrorKind::Server, 500),
        ] {
            let mut h = browser_task("Read it", browser_picture(1, START_PAGE));
            request_cleanup(&mut h);
            h.round_with_picture(2, browser_picture(2, GUIDE), None);
            fail_request(&mut h, kind, status);
            assert_eq!(h.machine.reason, Some(PauseReason::Error));
            assert!(!h.machine.done_check.strips_rejected);
        }
    }

    #[test]
    fn cleanup_protects_the_start_page_without_sending_input() {
        let mut h = browser_task("Read it", browser_picture(1, START_PAGE));
        request_cleanup(&mut h);
        let effects = h.round_with_picture(2, browser_picture(2, START_PAGE), None);
        assert_eq!(request_images(&effects).len(), 2);
        let effects = h.text(2, "key ctrl+w\nkey enter\n");
        assert!(act_commands(&effects).is_empty());
        assert_eq!(h.machine.next_command, 2);
        assert!(!h.machine.done_check.input_since_check);
        assert!(!h.machine.done_check.closed_window);
        let effects = h.round_with_picture(3, browser_picture(3, START_PAGE), None);
        assert!(request_text(&effects).contains("- key ctrl+w -> not done: this page was open when the task began. To close another tab, click the x on it."));
        assert_eq!(request_images(&effects).len(), 1);
        h.text(3, "done\n");
        let retry = h.round_with_picture(4, browser_picture(4, START_PAGE), None);
        assert!(request_text(&retry).contains("Compare the two."));
        // The refused close has already used the one retry for this check.
        h.text(4, "kye ctrl+w\ndone\n");
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
    }

    #[test]
    fn ctrl_w_protects_the_start_page_before_done_but_allows_a_different_title() {
        let mut h = browser_task("Close this", browser_picture(1, START_PAGE));
        assert!(act_commands(&h.text(1, "key ctrl+w\n")).is_empty());
        let next = h.round_with_picture(2, browser_picture(1, START_PAGE), None);
        assert!(request_text(&next).contains("this page was open when the task began. If the user asked you to close this tab, click the x on it."));
        assert_eq!(act_commands(&h.text(2, "click 120 10 \"x\"\nlook\n")), [1]);
        h.result(1, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(3, browser_picture(2, GUIDE), None);
        assert_eq!(act_commands(&h.text(3, "key ctrl+w\n")), [2]);
    }

    #[test]
    fn ctrl_w_ignores_one_leading_unread_count_only_for_start_page_protection() {
        for (first, next, protected) in [
            ("(1) Inbox", "(2) Inbox", true),
            ("(99+) Inbox", "Inbox", true),
            ("Inbox", "(1) Inbox", true),
            ("Inbox", "(1) (2) Inbox", false),
            ("Inbox", "(+) Inbox", false),
            ("Inbox", "(2)Inbox", false),
            ("(1) Inbox", "(2) Drafts", false),
        ] {
            let page = |frame, name| browser_picture(frame, &format!("{name} - Google Chrome"));
            let mut h = browser_task("Read it", page(1, first));
            h.text(1, "look\n");
            h.round_with_picture(2, page(2, next), None);
            assert!(h.machine.done_check.changed_windows.contains(""));
            assert_eq!(
                act_commands(&h.text(2, "key ctrl+w\n")).is_empty(),
                protected,
                "{first} -> {next}"
            );
        }
    }

    #[test]
    fn ctrl_w_checks_both_the_picture_and_the_live_title() {
        let inbox = "(1) Inbox - Google Chrome";
        let mut h = browser_task("Read the mail", browser_picture(1, inbox));
        h.change_with_scene(2, h.now, 0.001, browser_picture(2, GUIDE).scene);
        assert!(act_commands(&h.text(1, "key ctrl+w\n")).is_empty());
        // The opposite race: the browser went back to the user's tab while
        // the reply to the other page was in flight.
        h.round_with_picture(2, browser_picture(3, GUIDE), None);
        h.change_with_scene(
            4,
            h.now,
            0.01,
            browser_picture(4, "(2) Inbox - Google Chrome").scene,
        );
        assert!(act_commands(&h.text(2, "key ctrl+w\n")).is_empty());
        assert_eq!(h.machine.next_command, 1);
    }

    #[test]
    fn zooming_the_march_report_and_pressing_minus_cannot_close_the_browser() {
        let report = |frame| {
            let mut page = image_tab(frame);
            page.scene.focused_window_title = Some("reports.png - Google Chrome".into());
            page
        };
        let mut h = browser_task(
            "Export the March report and tell me the file name",
            report(1),
        );
        let next = zoom_click(&mut h, 1, "click 712 127 \"Export\"", report(2));
        assert!(request_text(&next).contains(MAGNIFIER_NOTICE));
        let mut effects = h.text(
            2,
            "key minus\nkey minus\nkey minus\nkey minus\nkey alt+f4\nkey enter\n",
        );
        for id in 2..=5 {
            assert_eq!(act_commands(&effects), [id]);
            h.result(id, ActionResult::Ok);
            assert_eq!(h.machine.steps.last().unwrap().text, "key -");
            effects = h.tick(120);
        }
        assert!(act_commands(&effects).is_empty());
        h.tick(400);
        assert_eq!(h.machine.next_command, 6);
        assert_eq!(h.machine.steps_in_quota, 6);
        assert!(h.machine.pending_closes.is_empty());
        let next = request_text(&h.round_with_picture(3, report(2), None));
        assert!(next.contains("key alt+f4 -> not done: this would close the user's window"));
        assert!(next.contains("key alt+left") && next.contains("write done"));
        assert!(!next.contains("unknown key"));
    }

    #[test]
    fn window_closes_check_both_focus_keys_even_after_a_title_change() {
        let first = browser_picture(1, START_PAGE);
        let mut original = browser_picture(2, GUIDE);
        original.scene.window_count = 2;
        let mut second = original.clone();
        second.scene.focused_window_key = Some(uuid::Uuid::from_u128(11));
        for key in ["alt+f4", "ctrl+shift+w", "control+W"] {
            for (picture, live) in [
                (&original, &original),
                (&original, &second),
                (&second, &original),
            ] {
                let mut h = browser_task("Read it", first.clone());
                h.text(1, "look\n");
                h.round_with_picture(2, picture.clone(), None);
                h.change_with_scene(3, h.now, 0.01, live.scene.clone());
                assert!(act_commands(&h.text(2, &format!("key {key}\n"))).is_empty());
                assert!(matches!(
                    h.machine.steps.last().unwrap().result,
                    StepResult::Rejected(_)
                ));
            }
        }
    }

    #[test]
    fn a_temporary_window_can_be_closed_but_quit_would_also_close_the_original() {
        for (key, allowed) in [
            ("alt+f4", true),
            ("ctrl+shift+w", true),
            ("ctrl+q", false),
            ("ctrl+shift+q", false),
            ("control+Q", false),
        ] {
            let mut h = browser_task("Read it", browser_picture(1, START_PAGE));
            h.text(1, "key ctrl+n\nlook\n");
            h.result(1, ActionResult::Ok);
            h.tick(400);
            let mut second = browser_picture(2, START_PAGE);
            second.scene.focused_window_key = Some(uuid::Uuid::from_u128(11));
            second.scene.window_count = 2;
            h.round_with_picture(2, second, None);
            let actions = act_commands(&h.text(2, &format!("key {key}\n")));
            assert_eq!(actions == [2], allowed, "{key}");
        }
    }

    #[test]
    fn after_restart_both_views_must_have_more_windows_than_at_first() {
        let mut h = browser_task("Read it", browser_picture(1, START_PAGE));
        h.input(Input::Pause);
        let data = serde_json::to_value(h.machine.record(h.now)).unwrap();
        let mut record: TaskRecord = serde_json::from_value(data).unwrap();
        record.restart();
        h.machine = TaskMachine::restore(record, TaskSettings::default(), false, h.now, 0).unwrap();
        h.input(Input::Resume);
        for (turn, count, live) in [(2, 1, 1), (3, 2, 1), (4, 1, 2), (5, 2, 2)] {
            let mut page = browser_picture(turn * 2, GUIDE);
            page.scene.focused_window_key = Some(uuid::Uuid::from_u128(11));
            page.scene.window_count = count;
            h.round_with_picture(turn, page.clone(), None);
            page.scene.window_count = live;
            h.change_with_scene(turn * 2 + 1, h.now, 0.01, page.scene);
            let actions = act_commands(&h.text(turn, "key alt+f4\n"));
            assert_eq!(actions == [1], turn == 5);
        }
    }

    #[test]
    fn editor_windows_are_protected_unless_the_task_or_conversation_owns_the_app() {
        for owner in ["user", "task", "conversation", "restarted"] {
            let mut h = Harness::apps();
            let inherited = BTreeMap::from([("mail".into(), "first".into())]);
            h.machine
                .follow_up(7, Some("Earlier tasks: close Mail".into()), inherited);
            h.start_task();
            assert!(act_commands(&h.text(1, "key ctrl+q\n")).is_empty());
            h.start_round(2, 1);
            if owner == "task" {
                h.text(2, "start Editor\n");
                h.input(Input::AppStarted {
                    id: "editor".into(),
                    generation: "current".into(),
                });
            } else {
                if owner != "user" {
                    h.machine
                        .cleanup
                        .inherited
                        .insert("editor".into(), "current".into());
                }
                h.text(2, "switch Editor\n");
            }
            h.input(connected(h.machine.run_epoch, "Editor", false));
            let generation = if owner == "restarted" {
                "new"
            } else {
                "current"
            };
            h.machine.check_app_generation(|_| Some(generation.into()));
            h.round_with_picture(3, browser_picture(1, "Draft — Editor"), None);
            let actions = act_commands(&h.text(3, "key alt+f4\n"));
            assert_eq!(
                actions == [1],
                matches!(owner, "task" | "conversation"),
                "{owner}"
            );
        }
    }

    #[test]
    fn only_current_user_close_words_allow_window_shortcuts() {
        for request in [
            "关闭浏览器",
            "把窗口关掉",
            "关上窗口",
            "退出",
            "Please CLOSE it",
            "quit the editor",
            "Exit!",
        ] {
            let mut h = browser_task(request, picture(1));
            assert_eq!(act_commands(&h.text(1, "key ctrl+q\n")), [1], "{request}");
        }
        let mut h = browser_task("Find the closest exit_code", picture(1));
        assert!(act_commands(&h.text(1, "note \"close it\"\nkey alt+f4\n")).is_empty());
        h.input(Input::Say {
            text: "现在关闭它".into(),
        });
        h.start_round(2, 1);
        assert_eq!(act_commands(&h.text(2, "key alt+f4\n")), [1]);
    }

    #[test]
    fn a_directly_negated_close_keeps_the_window_guard() {
        for request in [
            "不要关闭浏览器",
            "请勿关掉窗口",
            "不能关闭浏览器",
            "别退出",
            "不用 关上",
            "不退出",
            "don't close the browser",
            "Don’t QUIT",
            "You shouldn't exit",
            "do not exit",
            "without closing",
            "never quit",
            "avoid quitting",
            "not closed",
            "the closest exit_code",
        ] {
            assert!(!mentions_closing(request), "{request}");
            let mut h = browser_task(request, picture(1));
            assert!(
                act_commands(&h.text(1, "key ctrl+q\n")).is_empty(),
                "{request}"
            );
        }
        assert!(mentions_closing("Don't close the file, close the browser"));
        assert!(mentions_closing("不要关闭网页，关闭编辑器"));
    }

    #[test]
    fn repeated_window_refusals_reach_the_step_limit_and_keep_the_cleanup_answer() {
        let mut h = browser_task("Read it", browser_picture(1, START_PAGE));
        request_cleanup(&mut h);
        h.machine.settings.step_limit = 8;
        let before = h.machine.repetition.ineffective;
        for turn in 2..=8 {
            h.round_with_picture(turn, browser_picture(2, GUIDE), None);
            assert!(act_commands(&h.text(turn, "key alt+f4\n")).is_empty());
            assert_eq!(h.machine.steps_in_quota, turn as usize);
            assert_eq!(h.machine.repetition.ineffective, before);
            assert_eq!(h.machine.next_command, 2);
            assert!(!h.machine.done_check.input_since_check);
            if turn < 8 {
                assert_eq!(h.machine.done_check.answer.as_deref(), Some("30"));
            }
        }
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
    }

    #[test]
    fn ctrl_w_can_close_a_new_browser_window_with_the_same_title() {
        let blank = "New Tab - Google Chrome";
        let mut h = browser_task("Read it", browser_picture(1, blank));
        h.text(1, "key ctrl+n\nlook\n");
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let mut second = browser_picture(2, blank);
        second.scene.focused_window_key = Some(uuid::Uuid::from_u128(11));
        second.scene.window_count = 2;
        h.round_with_picture(2, second, None);
        assert_eq!(act_commands(&h.text(2, "key ctrl+w\n")), [2]);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(3, browser_picture(3, blank), None);
        assert!(act_commands(&h.text(3, "key ctrl+w\n")).is_empty());
    }

    #[test]
    fn a_correction_keeps_the_start_page_protected_and_replacetab_is_unaffected() {
        let mut h = browser_task("Read it", browser_picture(1, START_PAGE));
        request_cleanup(&mut h);
        h.round_with_picture(2, browser_picture(2, START_PAGE), None);
        h.input(Input::Say {
            text: "Close it".into(),
        });
        let effects = h.round_with_picture(3, browser_picture(3, START_PAGE), None);
        assert_eq!(request_images(&effects).len(), 1);
        assert!(!request_text(&effects).contains("narrow extra picture"));
        assert!(act_commands(&h.text(3, "key ctrl+w\n")).is_empty());

        let mut h = browser_task("Read it", browser_picture(1, START_PAGE));
        request_cleanup(&mut h);
        h.round_with_picture(2, browser_picture(2, START_PAGE), None);
        assert_eq!(act_commands(&h.text(2, "replacetab\n")), [2]);
    }

    #[test]
    fn a_click_between_unchanged_pictures_does_not_allow_a_second_close() {
        let mut h = browser_task("Read the tabs", browser_picture(1, START_PAGE));
        let birch = "Birch - Google Chrome";
        open_page(&mut h, 1, "click 80 80", birch, false);
        assert_eq!(act_commands(&h.text(2, "key ctrl+w\nkey ctrl+w\n")), [2]);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(3, browser_picture(2, birch), None);
        h.text(3, "look\n");
        h.round_with_picture(4, browser_picture(2, birch), None);
        assert_eq!(
            act_commands(&h.text(4, "click 100 10 \"Cedar\"\nkey ctrl+w\n")),
            [3]
        );
        h.result(3, ActionResult::Ok);
        assert!(act_commands(&h.tick(400)).is_empty());
        let next = h.round_with_picture(5, browser_picture(2, birch), None);
        assert!(request_text(&next).contains("- key ctrl+w -> not pressed: the screen does not yet show that the last tab was closed. Reply wait 2000 then look."));
        h.text(5, "wait 2000\nlook\n");
        h.tick(2000);
        h.round_with_picture(6, browser_picture(3, "Cedar - Google Chrome"), None);
        assert_eq!(act_commands(&h.text(6, "key ctrl+w\n")), [4]);
    }

    #[test]
    fn cleanup_waits_for_the_title_or_plus_to_change_after_a_tab_close() {
        let four = tab_picture(2, GUIDE, 996, 2, false);
        // Only the x under the pointer has been repainted.
        let mut hovered = four.clone();
        hovered.frame = 3;
        let mut image = decode_picture(&four).unwrap().to_rgb8();
        for i in 0..7 {
            image.put_pixel(352 + i, 7 + i, image::Rgb([255, 0, 0]));
            image.put_pixel(352 + i, 13 - i, image::Rgb([255, 0, 0]));
        }
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode_image(&image)
            .unwrap();
        hovered.jpeg = jpeg.into();

        for (title, plus) in [("Cedar - Google Chrome", 996), (GUIDE, 758)] {
            let mut h = browser_task("Read the tabs", tab_picture(1, START_PAGE, 520, 2, false));
            request_cleanup(&mut h);
            h.round_with_picture(2, four.clone(), None);
            h.tick(77_400);
            assert_eq!(act_commands(&h.text(2, "click 355 10 \"x\"\nlook\n")), [2]);
            h.result(2, ActionResult::Ok);
            h.tick(400);
            h.round_with_picture(3, four.clone(), None);
            h.tick(4300);
            assert_eq!(act_commands(&h.text(3, "key ctrl+w\nkey ctrl+f4\n")), [3]);
            h.result(3, ActionResult::Ok);
            h.change_with_scene(3, h.now, 0.001, hovered.scene.clone());
            h.tick(800);
            h.round_with_picture(4, hovered.clone(), None);
            h.tick(2500);
            assert!(act_commands(&h.text(4, "key ctrl+w\n")).is_empty());
            assert!(!h.machine.done_check.cleanup_failed);
            let next = h.round_with_picture(5, hovered.clone(), None);
            assert!(request_text(&next).contains("not pressed: the screen does not yet show"));
            h.text(5, "wait 2000\nlook\n");
            h.tick(2000);
            h.round_with_picture(6, tab_picture(4, title, plus, 2, false), None);
            assert_eq!(act_commands(&h.text(6, "key ctrl+w\n")), [4]);
        }
    }

    #[test]
    fn three_extra_tabs_with_the_same_title_can_close_in_quick_succession() {
        let mut h = browser_task("Read the tabs", tab_picture(1, START_PAGE, 292, 2, true));
        request_cleanup(&mut h);
        for (turn, plus) in [(2, 996), (3, 758), (4, 530)] {
            let page = tab_picture(turn, GUIDE, plus, 2, true);
            h.round_with_picture(turn, page.clone(), None);
            assert_eq!(act_commands(&h.reply(turn, "key ctrl+f4\n")), [turn]);
            h.result(turn, ActionResult::Ok);
            h.change_with_scene(turn, h.now, 0.01, page.scene);
            h.tick(250);
        }
        h.round_with_picture(5, tab_picture(5, START_PAGE, 292, 2, true), None);
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
    }

    #[test]
    fn the_plus_must_move_left_more_than_forty_desktop_pixels_from_the_close() {
        let mut h = browser_task("Read it", tab_picture(1, START_PAGE, 292, 2, false));
        h.text(1, "look\n");
        h.round_with_picture(2, tab_picture(2, GUIDE, 800, 2, false), None);
        assert_eq!(act_commands(&h.reply(2, "key ctrl+w\n")), [1]);
        h.result(1, ActionResult::Ok);
        h.tick(400);
        for (turn, x) in [(3, 880), (4, 760)] {
            h.round_with_picture(turn, tab_picture(turn, GUIDE, x, 2, false), None);
            assert!(act_commands(&h.text(turn, "key ctrl+w\n")).is_empty());
        }
        h.round_with_picture(5, tab_picture(5, GUIDE, 758, 2, false), None);
        assert_eq!(act_commands(&h.text(5, "key ctrl+w\n")), [2]);
    }

    #[test]
    fn a_live_scene_can_confirm_a_tab_close_against_the_models_picture() {
        for change in ["title", "focus", "count"] {
            let mut h = browser_task("Read it", browser_picture(1, START_PAGE));
            h.text(1, "look\n");
            h.round_with_picture(2, browser_picture(2, GUIDE), None);
            // An intermediate title while the model replies is not the reference.
            h.change_with_scene(
                3,
                h.now,
                0.01,
                browser_picture(3, "Loading - Google Chrome").scene,
            );
            assert_eq!(act_commands(&h.reply(2, "key ctrl+w\n")), [1]);
            h.result(1, ActionResult::Ok);
            h.tick(400);
            h.round_with_picture(3, browser_picture(4, GUIDE), None);
            assert!(act_commands(&h.text(3, "key alt+f4\n")).is_empty());
            h.round_with_picture(4, browser_picture(4, GUIDE), None);
            let mut scene = browser_picture(5, GUIDE).scene;
            match change {
                "title" => scene.focused_window_title = Some("Cedar - Google Chrome".into()),
                "focus" => scene.focused_window_key = Some(uuid::Uuid::from_u128(11)),
                _ => scene.window_count += 1,
            }
            h.input(Input::Port(AgentPortEvent::Changed(ObserverUpdate {
                frame: 5,
                scene,
                ..ObserverUpdate::default()
            })));
            assert_eq!(act_commands(&h.text(4, "key ctrl+f4\n")), [2], "{change}");
        }
    }

    #[test]
    fn ordinary_window_closes_still_accept_a_pixel_change() {
        for (title, key) in [
            ("Editor", "ctrl+w"),
            ("Editor", "ctrl+f4"),
            (GUIDE, "alt+f4"),
            (GUIDE, "ctrl+shift+w"),
        ] {
            let page = browser_picture(1, title);
            let mut h = browser_task("Close it", page.clone());
            let close = format!("key {key}\n");
            assert_eq!(act_commands(&h.reply(1, &close)), [1]);
            h.result(1, ActionResult::Ok);
            h.tick(400);
            h.round_with_picture(2, page.clone(), None);
            h.change_with_scene(2, h.now, 0.001, page.scene);
            assert_eq!(act_commands(&h.text(2, &close)), [2], "{title} {key}");
        }
    }

    #[test]
    fn a_tab_close_waits_ten_running_seconds_from_success_even_on_a_full_strip() {
        for (command, plus) in [
            ("key ctrl+w", 1212),
            ("key ctrl+f4", 758),
            ("replacetab", 530),
        ] {
            let mut h = browser_task(
                "Read the tabs",
                tab_picture(1, "New Tab - Google Chrome", 292, 2, false),
            );
            h.text(1, "look\n");
            h.round_with_picture(2, tab_picture(2, GUIDE, plus, 2, false), None);
            assert_eq!(act_commands(&h.reply(2, &format!("{command}\n"))), [1]);
            h.tick(1000);
            let same = tab_picture(3, &format!("(99+) {GUIDE}"), plus, 2, false);
            h.change_with_scene(3, h.now, 0.01, same.scene.clone());
            h.result(1, ActionResult::Ok);
            h.tick(400);
            h.round_with_picture(3, same.clone(), None);
            h.input(Input::Pause);
            h.tick(60_000);
            h.input(Input::Resume);
            h.round_with_picture(4, same.clone(), None);
            h.tick(9599);
            assert!(
                act_commands(&h.text(4, "key ctrl+w\n")).is_empty(),
                "{command}"
            );
            h.round_with_picture(5, same, None);
            h.tick(1);
            assert_eq!(act_commands(&h.text(5, "key ctrl+w\n")), [2], "{command}");
        }
    }

    #[test]
    fn waiting_for_a_slow_tab_does_not_spend_the_stall_budget_or_trigger_wait_notices() {
        let mut h = browser_task("Read", tab_picture(1, START_PAGE, 292, 2, false));
        request_cleanup(&mut h);
        let page = tab_picture(2, GUIDE, 758, 2, false);
        for turn in 2..=8 {
            h.round_with_picture(turn, page.clone(), None);
            if turn < 8 {
                h.text(turn, "look\n");
            }
        }
        h.reply(8, "key ctrl+w\n");
        h.result(2, ActionResult::Ok);
        h.tick(400);
        for turn in 9..=13 {
            let next = h.round_with_picture(turn, page.clone(), None);
            assert!(has_start_turn(&next, turn));
            assert!(!request_text(&next).contains("Waiting longer"));
            h.text(turn, "wait 2000\nlook\n");
            h.tick(2000);
            assert_eq!(h.machine.done_check.progress.stalled, 7);
        }
        let next = h.round_with_picture(14, tab_picture(3, GUIDE, 530, 2, false), None);
        assert!(has_start_turn(&next, 14));
        assert!(!request_text(&next).contains("Waiting longer"));
        assert_eq!(h.machine.done_check.progress.stalled, 0);
    }

    #[test]
    fn waiting_for_a_tab_close_does_not_pause_or_spend_a_cleanup_retry() {
        for cleanup in [false, true] {
            let mut h = browser_task("Read it", browser_picture(1, START_PAGE));
            if cleanup {
                request_cleanup(&mut h);
            } else {
                h.text(1, "look\n");
            }
            let page = browser_picture(2, GUIDE);
            h.round_with_picture(2, page.clone(), None);
            let id = h.machine.next_command;
            assert_eq!(act_commands(&h.reply(2, "key ctrl+w\n")), [id]);
            h.result(id, ActionResult::Ok);
            h.tick(400);
            let ineffective = h.machine.repetition.ineffective;
            let count = h.machine.repetition.count;
            h.machine.settings.step_limit = h.machine.steps_in_quota + 1;
            h.machine.click_wait.picture_watch.rounds = Some(PICTURE_ROUND_LIMIT - 1);
            for turn in 3..=18 {
                h.round_with_picture(turn, page.clone(), None);
                h.tick(500);
                assert!(act_commands(&h.text(turn, "key ctrl+f4\n")).is_empty());
                assert_eq!(h.machine.state, TaskState::Running);
                assert_eq!(h.machine.repetition.ineffective, ineffective);
                assert_eq!(h.machine.repetition.count, count);
                assert!(!h.machine.done_check.cleanup_failed);
            }
            let next = h.round_with_picture(19, page, None);
            assert!(request_text(&next).contains("wait 2000 then look"));
            if cleanup {
                h.text(19, "done\n");
                assert_eq!(h.machine.summary.as_deref(), Some("30"));
                assert!(!h.machine.done_check.retried_cleanup);
            }
        }
    }

    #[test]
    fn a_pending_tab_close_stays_with_its_application() {
        let mut h = Harness::apps();
        h.start_task();
        open_page(&mut h, 1, "click 80 80", GUIDE, false);
        assert_eq!(act_commands(&h.reply(2, "key ctrl+w\n")), [2]);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(3, browser_picture(2, GUIDE), None);
        switch_to(&mut h, 3, "Editor", picture(1));
        open_page(&mut h, 4, "click 80 80", GUIDE, false);
        h.tick(5000);
        assert_eq!(act_commands(&h.reply(5, "key ctrl+w\n")), [4]);
        h.result(4, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(6, browser_picture(5, GUIDE), None);
        switch_to(&mut h, 6, "Mail", browser_picture(3, GUIDE));
        assert!(act_commands(&h.text(7, "key ctrl+w\n")).is_empty());
    }

    #[test]
    fn a_close_can_be_retried_after_five_running_seconds_from_its_result() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.reply(1, "key ctrl+w\n");
        h.tick(1000);
        h.result(1, ActionResult::Ok);
        h.tick(400);
        h.start_round(2, 1);
        h.input(Input::Pause);
        h.tick(60_000);
        h.input(Input::Resume);
        h.start_round(3, 1);
        h.tick(4599);
        assert!(act_commands(&h.text(3, "key alt+f4\n")).is_empty());
        h.start_round(4, 1);
        h.tick(1);
        assert_eq!(act_commands(&h.text(4, "key ctrl+w\n")), [2]);
    }

    #[test]
    fn switching_apps_does_not_acknowledge_a_close_in_the_original_app() {
        let mut h = Harness::apps();
        h.start_task();
        assert_eq!(act_commands(&h.reply(1, "key ctrl+w\n")), [1]);
        h.result(1, ActionResult::Ok);
        h.tick(400);
        h.start_round(2, 1);
        switch_to(&mut h, 2, "Editor", picture(1));
        assert_eq!(act_commands(&h.reply(3, "key ctrl+w\n")), [2]);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        h.start_round(4, 1);
        switch_to(&mut h, 4, "Mail", picture(2));
        assert!(act_commands(&h.text(5, "key ctrl+w\n")).is_empty());
        h.start_round(6, 2);
        h.change(3, h.now, true, 0.001);
        assert_eq!(act_commands(&h.text(6, "key ctrl+w\n")), [3]);
    }

    #[test]
    fn a_close_acknowledged_during_pause_only_arms_the_retry_guard() {
        for ok in [true, false] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            h.text(1, "key ctrl+w\n");
            h.input(Input::Pause);
            let result = if ok {
                ActionResult::Ok
            } else {
                ActionResult::Stale
            };
            assert!(h.result(1, result).is_empty());
            h.tick(60_000);
            h.input(Input::Resume);
            h.start_round(2, 1);
            assert_eq!(act_commands(&h.text(2, "key ctrl+w\n")).is_empty(), ok);
            if ok {
                h.start_round(3, 1);
                h.tick(5000);
                assert_eq!(act_commands(&h.text(3, "key ctrl+w\n")), [2]);
            }
        }
    }

    #[test]
    fn a_close_does_not_outlive_the_application() {
        let mut h = Harness::apps();
        h.start_task();
        h.text(1, "key ctrl+w\n");
        h.result(1, ActionResult::Ok);
        h.input(Input::Port(AgentPortEvent::Closed));
        h.input(Input::Resume);
        h.start_round(2, 1);
        assert_eq!(act_commands(&h.text(2, "key ctrl+w\n")), [2]);
    }

    #[test]
    fn a_moving_header_does_not_count_as_a_close_reaction_but_one_other_cell_does() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.change(2, h.now, true, 0.001);
        h.tick(10);
        h.reply(1, "key ctrl+w\n");
        h.result(1, ActionResult::Ok);
        h.input(moving_header(3, h.now));
        h.tick(400);
        h.start_round(2, 3);
        assert!(act_commands(&h.text(2, "replacetab\n")).is_empty());
        h.start_round(3, 3);
        h.change(4, h.now, true, 0.001);
        assert_eq!(act_commands(&h.text(3, "key ctrl+w\n")), [2]);
    }

    #[test]
    fn a_close_can_show_its_effect_before_the_result_arrives() {
        for change in ["title", "key", "count", "pixels"] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            assert_eq!(act_commands(&h.reply(1, "key ctrl+w\n")), [1]);
            let mut update = ObserverUpdate {
                frame: 2,
                scene: scene(),
                ..ObserverUpdate::default()
            };
            match change {
                "title" => update.scene.focused_window_title = Some("Another tab".into()),
                "key" => update.scene.focused_window_key = Some(uuid::Uuid::from_u128(11)),
                "count" => update.scene.window_count += 1,
                _ => update.last_click_reaction_at = Some(h.now),
            }
            let next = update.scene.clone();
            h.input(Input::Port(AgentPortEvent::Changed(update)));
            h.tick(50);
            h.result(1, ActionResult::Ok);
            h.tick(400);
            h.round_with_scene(2, 2, next);
            assert_eq!(act_commands(&h.text(2, "key ctrl+w\n")), [2], "{change}");
        }
    }

    #[test]
    fn an_unsuccessful_close_does_not_block_a_retry() {
        for result in [ActionResult::Stale, ActionResult::Rejected("failed".into())] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            h.text(1, "key ctrl+w\n");
            h.result(1, result);
            h.tick(400);
            h.start_round(2, 1);
            assert_eq!(act_commands(&h.text(2, "key ctrl+w\n")), [2]);
        }
    }

    #[test]
    fn replace_tab_keeps_the_answer_and_needs_no_further_cleanup_check() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100\ndone \"30\"\n");
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let text = request_text(&h.start_round(2, 2));
        assert!(text.contains("Before the user gets this answer, clean up."));
        let effects = h.reply(2, "replacetab\n");
        assert_eq!(act_commands(&effects), [2]);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        let text = request_text(&h.start_round(3, 3));
        assert!(text.contains("Your answer \"30\" is kept for the user"));
        assert_eq!(h.machine.steps.len(), 2);
        assert_eq!(h.machine.steps[1].kind, "replacetab");
        assert_eq!(h.machine.steps[1].text, "replacetab");
        h.text(3, "done\n");
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary.as_deref(), Some("30"));
    }

    #[test]
    fn three_checks_at_most_even_across_application_switches() {
        let mut h = Harness::apps();
        h.start_task();
        for turn in 1..=3 {
            h.text(turn, "key enter\ndone \"early\"\n");
            h.result(turn, ActionResult::Ok);
            h.tick(400);
            let mut other = scene();
            other.window_count += 1;
            let text = request_text(&h.round_with_scene(turn + 1, turn + 1, other));
            assert!(text.contains("Before the user gets this answer, clean up."));
        }
        h.text(4, "switch Editor\n");
        h.input(connected(h.machine.run_epoch, "Editor", false));
        h.start_round(5, 1);
        h.text(5, "key a\ndone \"finished\"\n");
        h.result(4, ActionResult::Ok);
        h.tick(400);
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary.as_deref(), Some("finished"));
    }

    #[test]
    fn more_work_rechecks_a_running_app_and_closing_it_finishes_with_the_latest_answer() {
        let mut h = Harness::apps();
        h.start_task();
        let mut picture = h.picture();
        h.input(Input::AppStarted {
            id: "edit".into(),
            generation: "new".into(),
        });
        for (turn, answer) in [(1, "early"), (3, "saved")] {
            let effects = h.text(turn, &format!("done \"{answer}\"\n"));
            assert!(matches!(effects[0], Effect::CheckApps { .. }));
            h.input(Input::AppsChecked {
                turn,
                text: Some(answer.into()),
                remaining: vec![RemainingApp {
                    label: r#""Editor" (edit)"#.into(),
                    close_by: "Editor".into(),
                }],
            });
            let text = request_text(&h.start_round(turn + 1, turn + 1));
            assert!(
                text.contains(r#"You started "Editor" (edit) for this task and it still runs."#)
            );
            if turn == 1 {
                h.text(2, "key enter\nlook\n");
                h.result(1, ActionResult::Ok);
                h.tick(400);
                assert!(!request_text(&h.start_round(3, 3)).contains("Your answer"));
                picture = h.picture();
            }
        }
        h.text(4, "close Editor\n");
        let effects = h.input(Input::Closed {
            epoch: h.machine.run_epoch,
            result: Ok("edit".into()),
        });
        assert!(effects
            .iter()
            .any(|e| matches!(e, Effect::Release { lease: LEASE })));
        assert!(!effects
            .iter()
            .any(|e| matches!(e, Effect::Fetch { .. } | Effect::StartTurn { .. })));
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary.as_deref(), Some("saved"));
        h.assert_picture(&picture);
        let last = h.machine.steps.last().unwrap();
        assert_eq!(last.kind, "close");
        assert_eq!(last.result, StepResult::Ok);
    }

    #[test]
    fn list_cleanup_finishes_on_the_last_close_even_after_a_failed_or_timed_out_stop() {
        for failure in [
            None,
            Some("stop failed"),
            Some("timed out waiting for the application"),
        ] {
            let (mut h, picture, check) = chrome_cleanup_from_list("Read the timetable");
            let text = request_text(&check);
            assert!(text.contains(r#"Reply close "Chrome" now"#));
            for unwanted in [
                "tab strip",
                "ctrl+w",
                "temporary tabs",
                "closetabs",
                "replacetab",
            ] {
                assert!(!text.contains(unwanted), "{text}");
            }
            assert_eq!(request_images(&check).len(), 1);
            assert_tidying(&h, "Noon", &picture);
            assert!(matches!(
                h.text(3, "close Chrome\n")[0],
                Effect::Close { .. }
            ));
            let leaving = h.input(return_to_list(h.machine.run_epoch));
            assert!(matches!(
                &leaving[..],
                [
                    Effect::Release { lease: LEASE },
                    Effect::ReplacePort { .. },
                    ..
                ]
            ));
            assert_eq!(h.machine.target, Target::None);
            assert_eq!(h.machine.lease, None);
            assert_tidying(&h, "Noon", &picture);
            let (epoch, app) = h.machine.close_after_switch(h.now).unwrap();
            let closed = Input::Closed {
                epoch,
                result: Ok(app.id),
            };
            let effects = match failure {
                None => h.input(closed.clone()),
                Some("stop failed") => h.input(Input::Closed {
                    epoch,
                    result: Err("stop failed".into()),
                }),
                Some(_) => {
                    h.now += APP_TIMEOUT;
                    h.input(Input::Tick)
                }
            };
            assert!(!effects.iter().any(|effect| matches!(
                effect,
                Effect::Acquire { .. }
                    | Effect::Fetch { .. }
                    | Effect::RunningApps { .. }
                    | Effect::StartTurn { .. }
            )));
            let done = view(&effects).unwrap();
            assert_eq!(done.state, TaskState::Done);
            assert_eq!(done.target, Target::None);
            assert_eq!(done.summary.as_deref(), Some("Noon"));
            assert!(done.error.is_none() && done.reason.is_none() && !done.tidying);
            h.assert_picture(&picture);
            let last = done.steps.last().unwrap();
            assert_eq!(last.kind, "close");
            assert_eq!(
                last.result,
                failure.map_or(StepResult::Ok, |reason| StepResult::Rejected(reason.into()))
            );
            assert_eq!(
                saved(&effects).unwrap().started_apps.contains_key("chrome"),
                failure.is_some()
            );
            assert!(h.input(closed).is_empty());
        }
    }

    fn chrome_cleanup_from_list(request: &str) -> (Harness, TaskPicture, Vec<Effect>) {
        let mut h = Harness {
            machine: TaskMachine::for_target(1, TaskSettings::default(), Target::None, true, 0),
            now: Instant::now(),
        };
        h.input(Input::Start {
            text: request.into(),
        });
        h.input(Input::Acquire {
            epoch: 1,
            result: AcquireInput::Unavailable("No application is selected yet.".into()),
        });
        h.running_apps(1, Ok(RunningApps::default()));
        h.text(1, "start Chrome\n");
        h.input(Input::AppStarted {
            id: "chrome".into(),
            generation: "started".into(),
        });
        h.input(connected(h.machine.run_epoch, "Chrome", false));
        h.round_with_picture(2, browser_picture(1, START_PAGE), None);
        let picture = h.picture();
        h.text(2, "done \"Noon\"\n");
        h.input(Input::AppsChecked {
            turn: 2,
            text: Some("Noon".into()),
            remaining: vec![RemainingApp {
                label: r#""Chrome" (chrome)"#.into(),
                close_by: "Chrome".into(),
            }],
        });
        let check = h.round_with_picture(3, browser_picture(2, GUIDE), None);
        (h, picture, check)
    }

    fn return_to_list(epoch: u64) -> Input {
        Input::ReturningForClose {
            epoch,
            replacement: Retarget {
                target: Target::None,
                wait_for_window: false,
                skills: Default::default(),
            },
            app: CloseApp {
                id: "chrome".into(),
                generation: "started".into(),
            },
        }
    }

    #[test]
    fn list_cleanup_keeps_the_original_notice_and_close_guard_for_an_open_request() {
        let (mut h, picture, check) =
            chrome_cleanup_from_list("Open Chrome and read the timetable");
        let text = request_text(&check);
        assert!(text.contains("If the request says to open or start it"));
        assert!(text.contains("Close temporary tabs") && text.contains("replacetab"));
        assert!(!text.contains("Close this application first"));
        let effects = h.text(3, "close Chrome\n");
        assert!(!effects.iter().any(|e| matches!(e, Effect::Close { .. })));
        assert!(request_text(&h.start_round(4, 3)).contains("the user asked to open it"));
        h.text(4, "done\n");
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.target, target("Chrome"));
        h.assert_picture(&picture);
    }

    #[test]
    fn a_correction_before_leaving_cancels_the_close_and_the_cleanup_permission() {
        let (mut h, _, _) = chrome_cleanup_from_list("Read the timetable");
        h.text(3, "close Chrome\n");
        let old = h.machine.run_epoch;
        h.input(Input::Say {
            text: "Read the next page too".into(),
        });
        assert!(h.input(return_to_list(old)).is_empty());
        h.start_round(4, 3);
        h.text(4, "close Chrome\n");
        let effects = h.input(return_to_list(h.machine.run_epoch));
        assert!(!effects
            .iter()
            .any(|e| matches!(e, Effect::Release { .. } | Effect::ReplacePort { .. })));
        assert_eq!(h.machine.target, target("Chrome"));
        assert!(h.machine.close_after_switch(h.now).is_none());
        assert!(request_text(&h.start_round(5, 4)).contains("Use switch first."));
    }

    #[test]
    fn failed_stop_after_switching_back_keeps_the_answer_for_the_next_turn() {
        let mut h = app_cleanup_round(&["editor"], "done \"saved\"\n", scene());
        h.text(2, "switch Editor\n");
        h.input(connected(h.machine.run_epoch, "Editor", false));
        h.start_round(3, 1);
        h.text(3, "close Editor\n");
        let effects = h.input(returning_for_close(h.machine.run_epoch));
        assert!(effects
            .iter()
            .any(|e| matches!(e, Effect::Release { lease: LEASE })));
        assert!(effects
            .iter()
            .any(|e| matches!(e, Effect::ReplacePort { .. })));
        assert_eq!(h.machine.state, TaskState::Running);
        assert_eq!(h.machine.target, target("Mail"));
        let (epoch, _) = h.machine.close_after_switch(h.now).unwrap();
        h.input(Input::Closed {
            epoch,
            result: Err("stop failed".into()),
        });
        let last = h.machine.steps.last().unwrap();
        assert_eq!(last.kind, "close");
        assert_eq!(last.result, StepResult::Rejected("stop failed".into()));
        let text = request_text(&h.start_round(4, 3));
        assert!(text.contains("rejected: stop failed"));
        assert!(text.contains(r#"Now operating "Mail" (mail)"#));
        assert!(!text.contains(SWITCHING_NOTICE));
        assert!(text.contains(r#"Your answer "saved" is kept for the user"#));
        assert!(h
            .text(4, "done\n")
            .iter()
            .any(|e| matches!(e, Effect::CheckApps { .. })));
        h.input(Input::AppsChecked {
            turn: 4,
            text: None,
            remaining: vec![RemainingApp {
                label: "Editor".into(),
                close_by: "editor".into(),
            }],
        });
        assert!(request_text(&h.start_round(5, 3)).contains(r#"Reply close "editor" now"#));
        close_other_app(&mut h, 5, "editor");
        assert_eq!(h.machine.summary.as_deref(), Some("saved"));
    }

    fn app_cleanup_round(ids: &[&str], reply: &str, next: SceneState) -> Harness {
        let mut h = Harness::apps();
        h.start_task();
        let mut remaining = Vec::new();
        for &id in ids {
            h.input(Input::AppStarted {
                id: id.into(),
                generation: "started".into(),
            });
            remaining.push(RemainingApp {
                label: format!("{id:?}"),
                close_by: id.into(),
            });
        }
        let effects = h.text(1, reply);
        let Effect::CheckApps { turn, text } = &effects[0] else {
            panic!("missing application check");
        };
        h.input(Input::AppsChecked {
            turn: *turn,
            text: text.clone(),
            remaining,
        });
        let notice = request_text(&h.round_with_scene(2, 2, next));
        assert!(notice.contains("Before the user gets this answer, clean up."));
        h
    }

    fn close_other_app(h: &mut Harness, turn: u64, id: &str) {
        let effects = h.text(turn, &format!("close {id}\n"));
        let Effect::Close { epoch, .. } = effects[0] else {
            panic!("missing close");
        };
        h.input(Input::Closed {
            epoch,
            result: Ok(id.into()),
        });
        let last = h.machine.steps.last().unwrap();
        assert_eq!(last.kind, "close");
        assert_eq!(last.result, StepResult::Ok);
    }

    fn inside_started_app(request: &str, id: &str, name: &str) -> Harness {
        let mut h = Harness::apps();
        h.input(Input::Start {
            text: request.into(),
        });
        h.start_round(1, 1);
        h.text(1, &format!("start {name:?}\n"));
        h.input(Input::AppStarted {
            id: id.into(),
            generation: "started".into(),
        });
        h.input(Input::Retargeted {
            epoch: h.machine.run_epoch,
            result: Ok(Some(Retarget {
                target: Target::App {
                    id: id.into(),
                    name: name.into(),
                },
                wait_for_window: false,
                skills: Default::default(),
            })),
        });
        h.start_round(2, 2);
        h
    }

    #[test]
    fn closing_an_app_the_user_asked_to_open_needs_one_retry_by_name_or_id() {
        for (request, id, name, close_by, repeat) in [
            (
                "Open PARCEL desk and save the parcel",
                "pd",
                "Parcel Desk",
                "pd",
                "Parcel Desk",
            ),
            ("Keep PD running", "pd", "Parcel Desk", "parcel desk", "pd"),
            (
                "打开通讯录，查一下电话，不要关闭它",
                "contacts",
                "通讯录",
                "通讯录",
                "contacts",
            ),
        ] {
            let mut h = inside_started_app(request, id, name);
            let effects = h.text(2, &format!("close {close_by:?}\ndone \"ignored\"\n"));
            assert!(!effects
                .iter()
                .any(|e| matches!(e, Effect::Close { .. } | Effect::CheckApps { .. })));
            assert_eq!(h.machine.target.app_id(), id);
            assert_eq!(h.machine.done_check.answer, None);
            assert_eq!(h.machine.repetition.ineffective, 0);
            assert!(h.machine.idle_rounds.is_none());
            let reason = "not closed: the user asked to open it, so leave it open. Go on with the task or write done. Only if the user also asked to close it, repeat the close.";
            assert_eq!(
                h.machine.steps.last().unwrap().result,
                StepResult::Rejected(reason.into())
            );
            assert!(request_text(&h.start_round(3, 3)).contains(reason));
            let effects = h.text(3, &format!("close {repeat:?}\n"));
            assert!(matches!(&effects[0], Effect::Close { name, .. } if name == repeat));
        }
    }

    #[test]
    fn closing_requires_no_retry_without_a_named_open_request_or_with_a_closing_word() {
        for request in [
            "Open Parcel Desk then close it",
            "打开 Parcel Desk，保存后退出",
            "Read the code in Parcel Desk",
            "Open Mail and save the parcel",
            "Open the Parcel Desktop",
        ] {
            let mut h = inside_started_app(request, "pd", "Parcel Desk");
            assert!(
                matches!(h.text(2, "close pd\n")[0], Effect::Close { .. }),
                "{request}"
            );
        }
        let mut h = Harness::apps();
        h.machine.follow_up(
            7,
            Some("Open Editor".into()),
            BTreeMap::from([("editor".into(), "old".into())]),
        );
        h.input(Input::Start {
            text: "Open Editor".into(),
        });
        h.start_round(1, 1);
        assert!(matches!(
            h.text(1, "close Editor\n")[0],
            Effect::Close { .. }
        ));
    }

    #[test]
    fn a_kept_app_is_omitted_from_done_while_other_started_apps_still_need_cleanup() {
        let mut h = inside_started_app("Read the code in Parcel Desk", "pd", "Parcel Desk");
        connect_switch(&mut h, 2, "switch Mail\n", "Mail");
        h.input(Input::Say {
            text: "Leave it open".into(),
        });
        h.start_round(3, 3);
        h.input(Input::AppStarted {
            id: "editor".into(),
            generation: "started".into(),
        });
        h.text(3, "close Parcel Desk\n");
        assert!(request_text(&h.start_round(4, 4)).contains("not closed:"));
        assert!(matches!(
            h.text(4, "done \"saved\"\n")[0],
            Effect::CheckApps { .. }
        ));
        h.input(Input::AppsChecked {
            turn: 4,
            text: Some("saved".into()),
            remaining: vec![
                RemainingApp {
                    label: r#""Parcel Desk" (pd)"#.into(),
                    close_by: "Parcel Desk".into(),
                },
                RemainingApp {
                    label: r#""Editor" (editor)"#.into(),
                    close_by: "Editor".into(),
                },
            ],
        });
        let notice = request_text(&h.start_round(5, 5));
        assert!(!notice.contains(r#"You started "Parcel Desk""#));
        assert!(notice.contains(r#"You started "Editor""#));
        close_other_app(&mut h, 5, "editor");
        assert_eq!(h.machine.summary.as_deref(), Some("saved"));
    }

    #[test]
    fn refusing_a_close_after_done_spends_no_cleanup_round_or_retry() {
        let mut h = inside_started_app("Open Parcel Desk", "pd", "Parcel Desk");
        h.text(2, "done \"saved\"\n");
        h.input(Input::AppsChecked {
            turn: 2,
            text: Some("saved".into()),
            remaining: vec![RemainingApp {
                label: r#""Parcel Desk" (pd)"#.into(),
                close_by: "Parcel Desk".into(),
            }],
        });
        h.start_round(3, 3);
        h.text(3, "close pd\n");
        assert_eq!(h.machine.done_check.progress.rounds, 0);
        assert_eq!(h.machine.done_check.progress.stalled, 0);
        assert!(!h.machine.done_check.cleanup_failed);
        assert!(request_text(&h.start_round(4, 4)).contains("not closed:"));
        h.text(4, "done\n");
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary.as_deref(), Some("saved"));
    }

    #[test]
    fn closing_two_apps_finishes_only_after_the_second_stop() {
        let mut h = app_cleanup_round(&["Editor", "Maps"], "done \"saved\"\n", scene());
        close_other_app(&mut h, 2, "Editor");
        assert_eq!(h.machine.state, TaskState::Running);
        assert_eq!(h.machine.lease, Some(LEASE));
        h.start_round(3, 3);
        close_other_app(&mut h, 3, "Maps");
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary.as_deref(), Some("saved"));
        assert_eq!(h.machine.lease, None);
    }

    #[test]
    fn a_cleanup_typo_after_one_stop_only_prompts_for_the_remaining_app() {
        let mut h = app_cleanup_round(&["Editor", "Maps"], "done \"saved\"\n", scene());
        close_other_app(&mut h, 2, "Editor");
        h.start_round(3, 3);
        let effects = h.text(3, "clsoe Maps\ndone\n");
        assert!(effects
            .iter()
            .any(|e| matches!(e, Effect::CheckApps { .. })));
        h.input(Input::AppsChecked {
            turn: 3,
            text: None,
            remaining: vec![RemainingApp {
                label: "Maps".into(),
                close_by: "Maps".into(),
            }],
        });
        let retry = request_text(&h.start_round(4, 3));
        assert!(retry.contains("clsoe Maps") && retry.contains(r#"Reply close "Maps" now"#));
        assert!(!retry.contains(r#"Reply close "Editor" now"#));
        close_other_app(&mut h, 4, "Maps");
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary.as_deref(), Some("saved"));
    }

    #[test]
    fn window_changes_inside_the_closed_app_do_not_need_another_turn() {
        for change_in_first_app in [false, true] {
            let mut changed = scene();
            changed.focused_window_title = Some("Search results".into());
            let first = if change_in_first_app {
                changed.clone()
            } else {
                scene()
            };
            let mut h = app_cleanup_round(&["editor"], "done \"saved\"\n", first);
            h.text(2, "switch Editor\n");
            h.input(connected(h.machine.run_epoch, "Editor", false));
            h.start_round(3, 1);
            h.text(3, "look\n");
            h.tick(400);
            h.round_with_scene(4, 2, changed);
            h.text(4, "close Editor\n");
            h.input(returning_for_close(h.machine.run_epoch));
            let (epoch, _) = h.machine.close_after_switch(h.now).unwrap();
            h.input(Input::Closed {
                epoch,
                result: Ok("editor".into()),
            });
            assert_eq!(h.machine.state == TaskState::Done, !change_in_first_app);
        }
    }

    #[test]
    fn closing_the_last_app_continues_when_cleanup_or_the_answer_needs_review() {
        fn expect_next_turn(mut h: Harness, turn: u64) {
            close_other_app(&mut h, turn, "Editor");
            assert_eq!(h.machine.state, TaskState::Running);
            assert!(has_start_turn(&h.start_round(turn + 1, 4), turn + 1));
        }

        let done = "done \"saved\"\n";
        let mut changed = scene();
        changed.window_count += 1;
        expect_next_turn(app_cleanup_round(&["Editor"], done, changed), 2);
        expect_next_turn(app_cleanup_round(&["Editor"], "done\n", scene()), 2);

        let mut h = app_cleanup_round(&["Editor"], done, scene());
        h.input(Input::Say {
            text: "Check again".into(),
        });
        h.start_round(3, 3);
        expect_next_turn(h, 3);

        for (key, result) in [
            ("enter", ActionResult::Ok),
            ("ctrl+w", ActionResult::Ok),
            ("enter", ActionResult::Stale),
        ] {
            let mut h = app_cleanup_round(&["Editor"], done, scene());
            h.reply(2, &format!("key {key}\nlook\n"));
            h.result(1, result);
            h.tick(400);
            h.start_round(3, 3);
            expect_next_turn(h, 3);
        }
    }

    #[test]
    fn say_discards_a_pending_or_kept_answer() {
        for pending in [true, false] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            h.text(1, "key enter\ndone \"old answer\"\n");
            h.result(1, ActionResult::Ok);
            h.tick(400);
            if !pending {
                h.start_round(2, 2);
                h.input(Input::Pause);
            }
            h.input(Input::Say {
                text: "Use the new timetable".into(),
            });
            assert!(
                h.machine.answer_picture.kept.is_none()
                    && h.machine.answer_picture.last_work.is_none()
            );
            let turn = if pending { 2 } else { 3 };
            h.start_round(turn, turn);
            h.reply(turn, "key ctrl+w\n");
            h.result(2, ActionResult::Ok);
            h.tick(400);
            let text = request_text(&h.start_round(turn + 1, turn + 1));
            assert!(text.contains("Use the new timetable"));
            assert!(!text.contains("Your answer"));
            h.text(turn + 1, "done\n");
            assert_eq!(h.machine.summary.as_deref(), Some("Task completed"));
            assert!(h.machine.view(h.now).picture.is_none());
        }
    }

    #[test]
    fn stale_cleanup_keys_only_retry_on_an_immediate_done() {
        for (key, next) in [
            ("ctrl+w", "done"),
            ("enter", "look"),
            ("ctrl+w", "key ctrl+w"),
        ] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            h.text(1, "click 100 100\ndone \"30\"\n");
            h.result(1, ActionResult::Ok);
            h.tick(400);
            let mut guide = scene();
            guide.window_count += 1;
            h.round_with_scene(2, 2, guide);
            h.text(2, &format!("key {key}\nlook\n"));
            h.result(2, ActionResult::Stale);
            h.tick(400);
            let text = request_text(&h.start_round(3, 3));
            assert!(!text.contains("Your answer"));
            h.reply(3, &format!("{next}\n"));
            if next == "key ctrl+w" {
                h.result(3, ActionResult::Ok);
                h.tick(400);
            }
            let text = request_text(&h.start_round(4, 3));
            assert_eq!(text.contains(PLAIN_CLEANUP), next == "done");
            h.text(4, "done\n");
            assert_eq!(h.machine.summary.as_deref(), Some("30"));
        }
    }

    #[test]
    fn an_early_input_check_allows_cleanup_only_after_more_input_and_a_change() {
        for (more_input, changed) in [(false, true), (true, false), (true, true)] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            h.text(1, "key enter\ndone\n");
            h.result(1, ActionResult::Ok);
            h.tick(400);
            assert!(request_text(&h.start_round(2, 2))
                .contains("Check the result in this new picture first."));
            if more_input {
                h.text(2, "click 100 100\nlook\n");
                h.result(2, ActionResult::Ok);
                h.tick(400);
            } else {
                h.text(2, "look\n");
            }
            let mut next = scene();
            if changed {
                next.focused_window_title = Some("Harbor guide".into());
            }
            h.round_with_scene(3, 3, next);
            h.text(3, "done\n");
            if more_input && changed {
                let text = request_text(&h.start_round(4, 4));
                assert!(text.contains("Before the user gets this answer, clean up."));
                h.reply(4, "key ctrl+w\n");
                h.result(3, ActionResult::Ok);
                h.tick(400);
                h.start_round(5, 5);
                h.text(5, "done\n");
            }
            assert_eq!(h.machine.state, TaskState::Done);
        }
    }

    #[test]
    fn app_cleanup_uses_the_same_single_check_as_unseen_input() {
        for launched in [false, true] {
            let mut h = Harness::apps();
            h.start_task();
            if launched {
                h.input(Input::AppStarted {
                    id: "edit".into(),
                    generation: "new".into(),
                });
            }
            h.text(1, "key enter\ndone\n");
            h.result(1, ActionResult::Ok);
            let effects = h.tick(120);
            if launched {
                assert!(matches!(effects[0], Effect::CheckApps { turn: 1, .. }));
                h.input(Input::AppsChecked {
                    turn: 1,
                    text: None,
                    remaining: vec![RemainingApp {
                        label: r#""Editor" (edit)"#.into(),
                        close_by: "Editor".into(),
                    }],
                });
            }
            h.tick(280);
            let text = request_text(&h.start_round(2, 2));
            let notice = if launched {
                r#"Before the user gets this answer, clean up. The request was: "fill the form" You started "Editor" (edit) for this task and it still runs. Reply close "Editor" now, unless the request itself says to open it or leave it open. Close temporary tabs, windows and dialogs you opened too, one per reply (key ctrl+w closes the current tab; if a page you opened is in the only tab of a browser that was already open, use replacetab instead). Leave what was open before, what the user asked to have open and anything unsaved. If nothing is left to close, repeat done with the same answer."#
            } else {
                "Before the user gets this answer, clean up. Close temporary tabs, windows and dialogs you opened, one per reply (key ctrl+w closes the current tab; if a page you opened is in the only tab of a browser that was already open, use replacetab instead). Leave what was open before, what the user asked to have open and anything unsaved. If nothing is left to close, repeat done with the same answer."
            };
            assert!(text.contains(&format!(
                "Check the result in this new picture first. {notice}"
            )));
            h.text(2, "done \"verified\"\n");
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.next_turn - 1, 2);
        }
    }

    #[test]
    fn cleanup_recognizes_open_words() {
        for (request, expected) in [
            ("Open Mail", true),
            ("Already OPENED.", true),
            ("Please (start) it", true),
            ("Launch!", true),
            ("Run\nit", true),
            ("Is it ruNNing?", true),
            ("keep", true),
            ("Please leave", true),
            ("请打开应用", true),
            ("让它开着", true),
            ("请启动应用", true),
            ("继续运行吧", true),
            ("开启它", true),
            ("请保留它", true),
            ("留着吧", true),
            ("先别关掉", true),
            ("不要关闭它", true),
            ("能不关吗", true),
            (
                "reopen unopened restart launcher runtime rerunning keeper leaves",
                false,
            ),
            ("open2 pre_open running_log 1run", false),
            ("从骑行笔记里搜索上海骑行路线，告诉我第一条的标题。", false),
            ("", false),
        ] {
            assert_eq!(may_want_app_open(request), expected, "{request}");
        }
    }

    #[test]
    fn cleanup_uses_all_current_user_text_even_beyond_the_quoted_excerpt() {
        let mut history = History::default();
        history.add_user_text("Earlier tasks: open Mail\n\nCurrent request:\nread it");
        let apps = ["a", "b"].map(|id| RemainingApp {
            label: format!(r#""Mail" ({id})"#),
            close_by: id.into(),
        });
        let request = "read it".repeat(100);
        let text = cleanup_notice(&request, &history, &apps, false, None);
        assert!(text.contains(r#"Reply close "a" now"#));
        assert!(text.contains(r#"Reply close "b" now"#));
        history.add_user_text("Keep it there");
        let text = cleanup_notice(&request, &history, &apps, false, None);
        assert!(!text.contains("Keep it there"));
        assert_eq!(
            text.matches("If the request says to open or start it")
                .count(),
            2
        );
    }

    #[test]
    fn cleanup_quotes_user_messages_once_and_names_each_app() {
        let mut h = Harness::apps();
        h.machine
            .follow_up(7, Some("Earlier tasks".into()), BTreeMap::new());
        h.input(Input::Start {
            text: "打开文档".into(),
        });
        h.start_round(1, 1);
        h.text(1, "note \"not a user request\"\n");
        h.input(Input::Say {
            text: "保留\"草稿\"\n和邮件".into(),
        });
        let remaining = ["a", "b"].map(|id| RemainingApp {
            label: format!(r#""文档" ({id})"#),
            close_by: id.into(),
        });
        let text = cleanup_notice(
            &h.machine.request_text,
            &h.machine.context.history,
            &remaining,
            false,
            None,
        );
        assert!(text.starts_with(r#"Before the user gets this answer, clean up. The request was: "打开文档\n保留\"草稿\"\n和邮件" You started "文档" (a); it still runs."#));
        assert!(text.contains(r#"Otherwise close it: close "a". You started "文档" (b); it still runs. If the request says to open or start it, the user wants it open: leave it. Otherwise close it: close "b". Close temporary tabs"#));
        h.input(Input::Say {
            text: "字".repeat(650),
        });
        let text = cleanup_notice(
            &h.machine.request_text,
            &h.machine.context.history,
            &remaining,
            false,
            None,
        );
        let prefix = "打开文档\n保留\"草稿\"\n和邮件\n";
        let request = format!("{prefix}{}", "字".repeat(600 - prefix.chars().count()));
        assert!(text.contains(&format!("The request was: {request:?} You started")));
    }

    #[test]
    fn streamed_done_after_closing_uses_the_new_strip_and_keeps_the_answer() {
        for (plus, needs_cleanup) in [(530, true), (292, false)] {
            let mut h = browser_task("Compare", tab_picture(1, START_PAGE, 292, 2, false));
            h.text(1, "look\n");
            h.round_with_picture(2, tab_picture(2, GUIDE, 758, 2, false), None);
            assert_eq!(act_commands(&h.text(2, "key ctrl+w\n")), [1]);
            h.change_with_scene(3, h.now, 0.7, browser_picture(3, START_PAGE).scene);
            h.result(1, ActionResult::Ok);
            h.tick(800);
            h.text(2, "wait 2000\nlook\ndo");
            let effects = h.reply(2, "ne \"Cedar\"");
            assert!(effects
                .iter()
                .any(|e| matches!(e, Effect::Fetch { round: 3, .. })));
            assert_eq!(h.machine.state, TaskState::Running);
            assert_eq!(h.machine.next_command, 2);
            let next = h.round_with_picture(3, tab_picture(3, START_PAGE, plus, 2, false), None);
            assert_eq!(has_start_turn(&next, 3), needs_cleanup);
            if needs_cleanup {
                let text = request_text(&next);
                assert!(text.contains("Compare the two.") && text.contains("done \"Cedar\""));
                assert!(!text.contains("It is final:") && !text.contains("Check the result"));
                assert_eq!(h.machine.done_check.answer.as_deref(), Some("Cedar"));
                h.text(3, "done\n");
            }
            assert_eq!(h.machine.summary.as_deref(), Some("Cedar"));
        }
    }

    #[test]
    fn done_after_a_successful_close_can_be_bare_or_replace_an_earlier_answer() {
        for shortcut in ["key ctrl+w", "replacetab", "key alt+f4"] {
            for (tail, expected) in [("done", "30"), ("done \"Maple\"", "Maple")] {
                let mut h = browser_task("Read then close it", browser_picture(1, START_PAGE));
                let first = h.picture();
                request_cleanup(&mut h);
                h.round_with_picture(2, browser_picture(2, GUIDE), None);
                assert_eq!(
                    act_commands(&h.reply(2, &format!("{shortcut}\n{tail}\n"))),
                    [2]
                );
                h.result(2, ActionResult::Ok);
                h.tick(400);
                assert_eq!(h.machine.state, TaskState::Running);
                h.round_with_picture(3, browser_picture(3, START_PAGE), None);
                assert_eq!(h.machine.summary.as_deref(), Some(expected));
                h.assert_picture(&first);
            }
        }
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.reply(1, "replacetab\nlook\nwait 10\ndone\n");
        h.result(1, ActionResult::Ok);
        h.tick(400);
        h.start_round(2, 2);
        assert_eq!(h.machine.summary.as_deref(), Some("Task completed"));
        assert!(h.machine.view(h.now).picture.is_none());
    }

    #[test]
    fn a_deferred_done_checks_apps_and_does_not_override_a_correction() {
        let mut h = Harness::apps();
        h.start_task();
        h.input(Input::AppStarted {
            id: "editor".into(),
            generation: "new".into(),
        });
        h.reply(1, "key ctrl+w\ndone \"Cedar\"\n");
        let effects = h.result(1, ActionResult::Ok);
        assert!(
            matches!(&effects[0], Effect::CheckApps { text: Some(text), .. } if text == "Cedar")
        );
        assert_eq!(
            saved(&effects)
                .unwrap()
                .continuation
                .as_ref()
                .unwrap()
                .done_check
                .answer
                .as_deref(),
            Some("Cedar")
        );
        h.input(Input::AppsChecked {
            turn: 1,
            text: Some("Cedar".into()),
            remaining: vec![RemainingApp {
                label: "Editor".into(),
                close_by: "editor".into(),
            }],
        });
        h.tick(400);
        let check = h.start_round(2, 2);
        assert!(request_text(&check).contains("Reply close \"editor\" now"));
        close_other_app(&mut h, 2, "editor");
        assert_eq!(h.machine.summary.as_deref(), Some("Cedar"));

        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.reply(1, "key ctrl+w\ndone \"old\"\n");
        h.result(1, ActionResult::Ok);
        h.tick(400);
        h.input(Input::Say {
            text: "Read it again".into(),
        });
        assert!(has_start_turn(&h.start_round(2, 2), 2));
        h.text(2, "done\n");
        assert_eq!(h.machine.summary.as_deref(), Some("Task completed"));
    }

    #[test]
    fn a_close_on_the_last_step_accepts_only_a_final_answer() {
        for (rest, answer) in [("", "Cedar"), ("key a\n", "30"), ("done\n", "30")] {
            let mut h = browser_task("Compare", browser_picture(1, START_PAGE));
            request_cleanup(&mut h);
            h.machine.settings.step_limit = 2;
            h.round_with_picture(2, browser_picture(2, GUIDE), None);
            assert_eq!(act_commands(&h.text(2, "key ctrl+w\n")), [2]);
            h.result(2, ActionResult::Ok);
            h.text(2, "done \"Cedar\"\n");
            assert_eq!(h.machine.state, TaskState::Running);
            assert!(act_commands(&h.reply(2, rest)).is_empty());
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.summary.as_deref(), Some(answer));
        }
    }

    #[test]
    fn refused_failed_interrupted_or_nonfinal_closes_do_not_keep_the_tail() {
        for case in [
            "refused",
            "stale",
            "failed",
            "interrupted",
            "key a",
            "note \"42\"",
            "apps",
            "replacetab",
        ] {
            let mut h = browser_task("Read it", picture(1));
            let close = if case == "refused" {
                "key alt+f4"
            } else {
                "key ctrl+w"
            };
            let (middle, result) = match case {
                "refused" => ("look", None),
                "stale" => ("look", Some(ActionResult::Stale)),
                "failed" => ("wait 50", Some(ActionResult::Rejected("failed".into()))),
                "interrupted" => ("look", Some(ActionResult::Preempted { partial: true })),
                _ => (case, Some(ActionResult::Ok)),
            };
            let effects = h.reply(1, &format!("{close}\nlook\n{middle}\ndone \"wrong\"\n"));
            assert_eq!(act_commands(&effects).len(), usize::from(result.is_some()));
            if let Some(result) = result {
                h.result(1, result);
                h.tick(400);
            }
            if case == "interrupted" {
                assert_eq!(h.machine.reason, Some(PauseReason::Takeover));
                h.input(Input::Resume);
            }
            let next = h.start_round(2, 2);
            assert!(has_start_turn(&next, 2), "{case}");
            assert!(!request_text(&next).contains("wrong"), "{case}");
            assert!(h.machine.done_check.answer.is_none());
            assert_eq!(h.machine.steps.len(), 1);
        }
    }

    #[test]
    fn closing_shortcuts_end_the_streamed_batch_and_show_the_next_picture() {
        for combo in [
            "ctrl+w",
            "ctrl+shift+w",
            "CONTROL+W",
            "shift+control+W",
            "ctrl+F4",
            "alt+f4",
            "F4+option",
            "ctrl+q",
            "ctrl+shift+q",
            "control+Q",
            "replacetab",
        ] {
            let mut h = browser_task("Close it", picture(1));
            let first = if combo == "replacetab" {
                combo.into()
            } else {
                format!("key {combo}")
            };
            let effects = h.text(1, &format!("{first}\nkey ctrl+w\n"));
            assert_eq!(act_commands(&effects), [1], "{combo}");
            h.text(1, "note \"ignored\"\nkey ctrl+w\ndone\n");
            h.result(1, ActionResult::Ok);
            let effects = h.tick(400);
            assert!(act_commands(&effects).is_empty(), "{combo}");
            let text = request_text(&h.start_round(2, 2));
            assert!(
                text.contains("[frame 2 ") && !text.contains("ignored"),
                "{combo}"
            );
            assert_eq!(h.machine.steps.len(), 1);
            assert!(
                act_commands(&h.text(2, "key ctrl+w\n")).is_empty(),
                "{combo}"
            );
        }
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "key ctrl+l\nkey w\n");
        h.result(1, ActionResult::Ok);
        assert_eq!(act_commands(&h.tick(120)), [2]);
    }

    #[test]
    fn done_after_unseen_input_is_checked_once_then_accepted() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100 \"submit\"\ndone \"submitted\"\n");
        h.text_done(1, false);
        h.result(1, ActionResult::Ok);
        h.tick(120);
        assert_eq!(h.machine.state, TaskState::Running);
        let effects = h.tick(280);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 2, .. })));

        let effects = h.start_round(2, 2);
        assert!(has_start_turn(&effects, 2));
        let effects = h.text(2, "done \"submitted\"\n");
        let view = view(&effects).expect("done view");
        assert_eq!(view.state, TaskState::Done);
        assert_eq!(view.summary.as_deref(), Some("submitted"));
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Release { lease: LEASE })));
    }

    #[test]
    fn three_replies_without_valid_command_pause_stuck_after_feedback() {
        let settings = TaskSettings {
            effort: Some("low".into()),
            ..TaskSettings::default()
        };
        let mut h = Harness::new(settings);
        h.start_task();
        h.text(1, "bogus command\n");
        let effects = h.text_done(1, false);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 2, .. })));
        let effects = h.start_round(2, 2);
        let request = effects
            .iter()
            .find_map(|effect| match effect {
                Effect::StartTurn { request, .. } => Some(request),
                _ => None,
            })
            .expect("request");
        let text = request
            .messages
            .iter()
            .flat_map(|message| message.parts.iter())
            .filter_map(|part| match part {
                super::super::engine::Part::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("bogus command"));
        assert!(text.contains("unknown command"));

        assert_eq!(request.effort.as_deref(), Some("medium"));

        h.text(2, "still bogus\n");
        h.text_done(2, false);
        assert_eq!(h.machine.state, TaskState::Running);
        h.start_round(3, 3);
        h.text_done(3, false);
        assert_eq!(h.machine.effort_override.as_deref(), Some("medium"));
        assert_eq!(h.machine.state, TaskState::Paused);
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    }

    fn click_cycle(h: &mut Harness, round: u64, turn: u64, command: u64, frame: u64) {
        if round > 1 {
            h.start_round(round, frame);
        }
        h.text(turn, "click 100 100 \"same\"\n");
        h.text_done(turn, false);
        h.result(command, ActionResult::Ok);
        h.tick(400);
    }

    fn image_tab(frame: u64) -> Picture {
        let (cx, cy, shape) = if frame % 2 == 1 {
            (712, 127, "zoom-in")
        } else {
            (643, 255, "zoom-out")
        };
        let image = image::RgbImage::from_fn(768, 288, |x, y| {
            let export = x.abs_diff(cx) < 16 && y.abs_diff(cy) < 8;
            let value = if export || painted_button(x, y) {
                255
            } else {
                0
            };
            image::Rgb([value; 3])
        });
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode_image(&image)
            .unwrap();
        Picture {
            jpeg: jpeg.into(),
            frame,
            width: image.width(),
            height: image.height(),
            scale: 1.0,
            image_width: image.width(),
            image_height: image.height(),
            scene: cursor(shape),
        }
    }

    fn zoom_click(h: &mut Harness, turn: u64, click: &str, next: Picture) -> Vec<Effect> {
        act_and_fetch(h, turn, click, next)
    }

    fn act_and_fetch(h: &mut Harness, turn: u64, command: &str, next: Picture) -> Vec<Effect> {
        let id = h.machine.next_command;
        assert_eq!(
            act_commands(&h.reply(turn, &format!("{command}\nlook\n"))),
            [id]
        );
        h.change_with_scene(next.frame, h.now, 0.9, next.scene.clone());
        h.result(id, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(turn + 1, next, None)
    }

    // The same window title through a dialog, a changing list, a banner and a small control.
    fn screen(frame: u64, dialog: bool, item: u32, banner: u8, tick: u8) -> Picture {
        let image = image::RgbImage::from_fn(320, 192, |x, y| {
            let value = if y < 16 {
                banner
            } else if (64..76).contains(&x) && (96..108).contains(&y) {
                tick
            } else if dialog && (96..224).contains(&x) && (48..144).contains(&y) {
                240
            } else if (y + item * 5) % 24 < 3 && x < 272 {
                150
            } else {
                32
            };
            image::Rgb([value; 3])
        });
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode_image(&image)
            .unwrap();
        Picture {
            jpeg: jpeg.into(),
            width: 320,
            height: 192,
            image_width: 320,
            image_height: 192,
            ..picture(frame)
        }
    }

    const RETURNED: &str = "This screen came back";
    const RETURNED_WITH_NOTES: &str = "You keep switching between the same screens";

    fn return_notice_count(text: &str) -> usize {
        text.matches(RETURNED).count() + text.matches(RETURNED_WITH_NOTES).count()
    }

    #[test]
    fn third_appearance_requests_help_then_the_person_answers_on_a_new_screen() {
        let mut h = browser_task("Find a train", screen(1, true, 0, 20, 0));
        for (turn, action) in [
            (1, "click 210 60 \"Dismiss\""),
            (3, "click 214 57 \"Close\""),
        ] {
            let away = act_and_fetch(&mut h, turn, action, screen(turn + 1, false, 0, 0, 0));
            assert!(!request_text(&away).contains(RETURNED));
            let back = act_and_fetch(
                &mut h,
                turn + 1,
                "click 40 160",
                screen(turn + 2, true, 0, turn as u8 * 80, 0),
            );
            let text = request_text(&back);
            assert_eq!(text.matches(RETURNED).count(), usize::from(turn == 3));
            if turn == 3 {
                assert!(text.contains("This screen came back 2 times after the same action. Look at what it shows. A login, a verification code or a captcha: only the user can do that, your reply must be ask, telling the user what to do on this screen; the task goes on after that. A value the task needs that is not under Remembered notes: your reply must start with note \"that value\". A field for a value you already noted: click it and type the value now. The task is already finished here: done.\n\n[frame 5 "));
                assert!(!text.contains(BACK_AND_FORTH_NOTICE));
            }
        }
        let ask = h.text(
            5,
            "ask \"Please sign in on this screen and tell me when ready.\"\n",
        );
        assert_eq!(view(&ask).unwrap().reason, Some(PauseReason::Question));
        assert!(ask.iter().any(|e| matches!(e, Effect::Release { .. })));
        h.input(Input::Say {
            text: "Signed in".into(),
        });
        let results = screen(6, false, 1, 0, 0);
        let next = h.round_with_picture(6, results.clone(), None);
        assert_eq!(request_images(&next), [results.jpeg.as_ref()]);
        let text = request_text(&next);
        assert!(text.contains("Signed in") && !text.contains(RETURNED));
        h.text(6, "done \"First train is G2\"\n");
        assert_eq!(h.machine.state, TaskState::Done);
    }

    #[test]
    fn a_screen_can_disappear_and_return_before_the_next_fetch() {
        for changes in [1, 2] {
            let first = screen(1, true, 0, 0, 0);
            let mut h = browser_task("Check", first.clone());
            let mut frame = 1;
            for turn in 1..=2 {
                h.reply(turn, "key escape\nlook\n");
                h.result(turn, ActionResult::Ok);
                for _ in 0..changes {
                    h.tick(40);
                    frame += 1;
                    h.change(frame, h.now, false, 0.8);
                }
                h.tick(400);
                let next = h.round_with_picture(
                    turn + 1,
                    Picture {
                        frame,
                        ..first.clone()
                    },
                    None,
                );
                let text = request_text(&next);
                assert!(text.contains("[frame "));
                assert_eq!(text.contains(RETURNED), changes == 2 && turn == 2);
            }
        }
    }

    #[test]
    fn a_single_key_can_repeat_with_other_work_in_between_and_counts_real_returns() {
        let mut h = browser_task("Read it", screen(1, true, 0, 0, 0));
        for n in 1..=3 {
            let turn = n * 3 - 2;
            act_and_fetch(&mut h, turn, "key escape", screen(turn + 1, false, 0, 0, 0));
            h.text(turn + 1, "look\n");
            h.round_with_picture(turn + 2, screen(turn + 2, false, 1, 0, 0), None);
            // The reopening action need not repeat.
            let cmd = format!("click {} 150", n * 30);
            let back = act_and_fetch(&mut h, turn + 2, &cmd, screen(turn + 3, true, 0, 0, 0));
            let text = request_text(&back);
            assert_eq!(text.contains(RETURNED), n >= 2);
            if n >= 2 {
                assert!(text.contains(&format!("{RETURNED} {n} times")));
            }
        }
    }

    #[test]
    fn returning_screen_notice_only_appears_on_the_return_request() {
        for noted in [false, true] {
            let form = |frame| screen(frame, false, 0, 0, 0);
            let payment = |frame| screen(frame, true, 0, 0, 0);
            let mut h = browser_task("Copy the payment reference into the form", form(1));
            for turn in [1, 3] {
                let away = act_and_fetch(&mut h, turn, "click 40 160", payment(turn + 1));
                assert_eq!(return_notice_count(&request_text(&away)), 0);
                if noted && turn == 1 {
                    h.text(2, "note \"Reference 42\"\n");
                }
                let back = act_and_fetch(&mut h, turn + 1, "click 210 60", form(turn + 2));
                let text = request_text(&back);
                assert_eq!(return_notice_count(&text), usize::from(turn == 3));
                assert!(text.contains("The screen changed significantly"));
                if turn == 3 && noted {
                    assert!(text.contains("Remembered notes:\n- Reference 42\n\n"));
                    assert!(text.contains("You keep switching between the same screens and came back to this one 2 times. You already noted: Reference 42. Going back shows nothing new. Your reply must not switch again: if this screen has an empty field for that value, click the field and type it now; otherwise do the next step of the task here, or done. Only if this screen asks for a login, a verification code or a captcha: reply ask and tell the user what to do on it.\n\n[frame 5 "), "{text}");
                }
            }
            let effects = h.text(5, "look\n");
            let record = serde_json::to_string(saved(&effects).unwrap()).unwrap();
            assert_eq!(return_notice_count(&record), 0);
            let same = h.round_with_picture(6, form(6), None);
            assert_eq!(return_notice_count(&request_text(&same)), 0);
        }
    }

    #[test]
    fn returning_screen_repeats_only_the_latest_three_notes_in_order() {
        let mut h = browser_task("Compare", screen(1, true, 0, 0, 0));
        let exact = "价".repeat(120);
        let prefix = "单".repeat(119);
        h.text(
            1,
            &format!(
                "note \"old\"\nnote \"{exact}\"\nnote \"{prefix}号码\"\nnote \"Reference\n42.\"\n"
            ),
        );
        for turn in [1, 3] {
            act_and_fetch(&mut h, turn, "key escape", screen(turn + 1, false, 0, 0, 0));
            let back = act_and_fetch(
                &mut h,
                turn + 1,
                "click 40 90",
                screen(turn + 2, true, 0, 0, 0),
            );
            let text = request_text(&back);
            assert!(text.contains(&format!(
                "Remembered notes:\n- old\n- {exact}\n- {prefix}号码\n- Reference / 42.\n\n"
            )));
            assert_eq!(return_notice_count(&text), usize::from(turn == 3));
            if turn == 3 {
                assert!(text.contains(&format!("You already noted: {exact}; {prefix}…; Reference 42. Going back shows nothing new.")));
            }
        }
    }

    #[test]
    fn returning_screen_replaces_repetition_notices_and_keeps_the_stuck_limit() {
        let mut h = browser_task("Compare", browser_picture(1, START_PAGE));
        for turn in 1..=11 {
            let out = turn % 2 == 1;
            let action = if out { "key escape" } else { "click 40 90" };
            let next = Picture {
                frame: turn + 1,
                ..browser_picture(
                    if out { 2 } else { 1 },
                    if out { GUIDE } else { START_PAGE },
                )
            };
            if turn == 4 {
                h.machine.context.add_note("a note");
            }
            let effects = act_and_fetch(&mut h, turn, action, next);
            if turn == 4 {
                let text = request_text(&effects);
                assert!(text.contains(RETURNED_WITH_NOTES));
                assert!(!text.contains(BACK_AND_FORTH_NOTES_NOTICE));
                assert!(!text.contains(REVISIT_NOTICE));
            }
        }
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
        assert_eq!(
            h.machine.detail.as_deref(),
            Some("went back and forth between the same two actions")
        );
    }

    #[test]
    fn the_return_notice_wins_over_ineffective_actions_but_requires_two_effective_ones() {
        for (effective, repeats, command) in [
            (true, 3, "key z"),
            (true, 4, "key z"),
            (false, 3, "key z"),
            (true, 2, "click 80 80"),
        ] {
            let mut h = browser_task("Read it", screen(1, true, 0, 0, 0));
            act_and_fetch(&mut h, 1, "key escape", screen(2, false, 0, 0, 0));
            act_and_fetch(&mut h, 2, "click 50 90", screen(3, true, 0, 0, 0));
            h.reply(3, "key escape\nlook\n");
            if effective {
                h.change(4, h.now, false, 0.3);
            }
            h.result(3, ActionResult::Ok);
            h.tick(400);
            h.round_with_picture(4, screen(4, false, 0, 0, 0), None);
            for turn in 4..4 + repeats {
                h.reply(turn, &format!("{command}\nlook\n"));
                h.result(turn, ActionResult::Ok);
                h.tick(400);
                let last = turn == 3 + repeats;
                let next = h.round_with_picture(turn + 1, screen(turn + 1, last, 0, 0, 0), None);
                if last {
                    let text = request_text(&next);
                    assert_eq!(text.contains(RETURNED), effective);
                    assert!(!text.contains(LOGIN_CHECK_PREFIX));
                    assert_eq!(text.contains(REPEATED_NOTICE), !effective);
                    assert_eq!(text.contains("actions changed nothing"), !effective);
                }
            }
        }
    }

    #[test]
    fn same_click_with_real_progress_or_only_a_small_control_change_is_not_a_return() {
        for kind in [
            "confirm",
            "next",
            "plus/minus",
            "checkbox",
            "tabs",
            "shortcuts",
            "windows",
            "different",
        ] {
            let mut h = browser_task("Compare", screen(1, kind == "confirm", 0, 0, 0));
            for turn in 1..=6 {
                let odd = turn % 2 == 1;
                let (command, dialog, item, tick) = match kind {
                    "confirm" => (
                        if odd { "click 160 110" } else { "click 30 80" },
                        !odd,
                        turn as u32 / 2,
                        0,
                    ),
                    "next" => ("click 270 170", false, turn as u32, 0),
                    "plus/minus" => (
                        if odd { "click 80 100" } else { "click 50 100" },
                        false,
                        0,
                        if odd { 190 } else { 0 },
                    ),
                    "checkbox" => ("click 70 100", false, 0, if odd { 255 } else { 0 }),
                    "tabs" => (if odd { "click 110 20" } else { "click 40 20" }, odd, 0, 0),
                    "shortcuts" => (if odd { "key ctrl+1" } else { "key ctrl+2" }, odd, 0, 0),
                    "windows" => (if odd { "click 80 180" } else { "click 40 180" }, odd, 0, 0),
                    _ => (
                        [
                            "click 160 60",
                            "key escape",
                            "click 190 60",
                            "key enter",
                            "click 90 80",
                            "key a",
                        ][turn as usize - 1],
                        odd,
                        0,
                        0,
                    ),
                };
                let mut next = screen(turn + 1, dialog, item, 0, tick);
                if kind == "windows" && odd {
                    next.scene.focused_window_key = Some(uuid::Uuid::from_u128(11));
                }
                let text = request_text(&act_and_fetch(&mut h, turn, command, next));
                assert!(!text.contains(RETURNED), "{kind} turn {turn}");
                if turn == 4 && matches!(kind, "tabs" | "shortcuts" | "windows") {
                    assert!(text.contains(BACK_AND_FORTH_NOTICE));
                }
            }
        }
    }

    #[test]
    fn a_correction_resume_or_target_change_restarts_the_return_count() {
        for reset in ["say", "resume", "switch"] {
            let mut h = Harness::apps();
            h.input(Input::Start {
                text: "Search".into(),
            });
            h.round_with_picture(1, screen(1, true, 0, 0, 0), None);
            act_and_fetch(&mut h, 1, "key escape", screen(2, false, 0, 0, 0));
            act_and_fetch(&mut h, 2, "click 40 90", screen(3, true, 0, 0, 0));
            match reset {
                "say" => {
                    h.input(Input::Say {
                        text: "Try once more".into(),
                    });
                }
                "resume" => {
                    h.input(Input::Pause);
                    h.input(Input::Resume);
                }
                _ => connect_switch(&mut h, 3, "switch Editor\n", "Editor"),
            }
            h.round_with_picture(4, screen(4, true, 0, 0, 0), None);
            for turn in [4, 6] {
                act_and_fetch(&mut h, turn, "key escape", screen(turn + 1, false, 0, 0, 0));
                let back = act_and_fetch(
                    &mut h,
                    turn + 1,
                    "click 40 90",
                    screen(turn + 2, true, 0, 0, 0),
                );
                assert_eq!(request_text(&back).contains(RETURNED), turn == 6, "{reset}");
            }
        }
    }

    const REPORT: &str = "reports.png (2560×1440) - Google Chrome";
    const STILL_IMAGE: &str = "This tab still shows only an image file (reports.png), so there is no working control in it and your click had no result anywhere. If the task only needs something read from this picture, answer from what you see or write it down with note. Otherwise, unless another application or tab is clearly the real one, your reply must be done, telling the user that this is only a picture. Do not click, scroll or wait here to make a button work.";

    fn file_tab(frame: u64, title: &str) -> Picture {
        let mut page = image_tab(frame);
        page.scene.focused_window_title = Some(title.into());
        page
    }

    #[test]
    fn browser_image_titles_need_the_dimensions_and_the_right_file_or_type() {
        for (title, name) in [
            (REPORT, "reports.png"),
            (
                "(99+) March (2).JpEg (300x200) - Chromium",
                "March (2).JpEg",
            ),
            (
                "(2) March (PNG Image, 2560 × 1440 pixels) — Mozilla Firefox",
                "March",
            ),
            (
                "a.svg (SVG Image, 10 x 15 pixels) — Scaled (50%) — Mozilla Firefox",
                "a.svg",
            ),
            ("reports.png (2560×1440)", "reports.png"),
        ] {
            assert_eq!(image_file(title).unwrap().0, name);
        }
        for ext in [
            "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "avif", "ico",
        ] {
            assert!(image_file(&format!("a.{ext} (12x34) - Chromium")).is_some());
        }
        for title in [
            "Wallpaper (1920×1080) - Google Chrome",
            "page.html (5x7) - Chromium",
            "photo.png - Google Chrome",
            "photo.png",
            "Wallpaper (1920×1080)",
            "a.png (PNG Image, 2 × 3 pixels)",
            "a.png (3x4x5) - Chromium",
            "a.png (x) - Chromium",
            "a.png (2x3) — Mozilla Firefox",
            "a.png (PNG Image, 2 × 3 pixels) — Scaled (bad%) — Mozilla Firefox",
        ] {
            assert!(image_file(title).is_none(), "{title}");
        }
    }

    #[test]
    fn an_image_title_alone_and_intentional_zoom_do_not_confirm_a_picture() {
        let mut h = Harness::apps();
        h.input(Input::Start {
            text: "Zoom in and read a value".into(),
        });
        let first = h.round_with_picture(1, file_tab(1, REPORT), None);
        let text = request_text(&first);
        assert!(text.contains("Local apps (* current)\n* \"Mail\" running\n- \"Editor\" stopped"));
        assert!(!text.contains("only an image file"));
        let next = zoom_click(&mut h, 1, "click 712 127 \"Zoom in\"", file_tab(2, REPORT));
        assert!(!request_text(&next).contains("only an image file"));
        assert!(h.machine.click_wait.visits.painted.is_none());
        h.text(2, "done \"1234\"\n");
        assert_eq!(h.machine.summary.as_deref(), Some("1234"));

        let mut h = browser_task("Export", browser_picture(1, START_PAGE));
        let opened = zoom_click(&mut h, 1, "click 120 80", file_tab(2, REPORT));
        assert!(!request_text(&opened).contains("only an image file"));
        let next = zoom_click(&mut h, 2, "click 643 255", file_tab(3, REPORT));
        assert!(request_text(&next).contains("This tab shows only an image file (reports.png)"));
    }

    #[test]
    fn the_first_image_note_includes_only_five_other_apps_and_no_window_titles() {
        for count in [0, 2, 12] {
            let mut h = Harness::apps();
            for i in 0..=count {
                h.machine.listed_apps.push(ListedApp {
                    id: if i == 0 { "mail".into() } else { i.to_string() },
                    label: format!("\"App {i}\""),
                    state: if i == 1 { "running" } else { "stopped" },
                });
            }
            h.input(Input::Start {
                text: "Export".into(),
            });
            h.round_with_picture(1, file_tab(1, REPORT), None);
            let next = zoom_click(&mut h, 1, "click 712 127", file_tab(2, REPORT));
            let text = request_text(&next);
            let apps = match count {
                0 => "",
                2 => r#" Other applications here: "App 1" (running), "App 2" (stopped)."#,
                _ => {
                    r#" Other applications here: "App 1" (running), "App 2" (stopped), "App 3" (stopped), "App 4" (stopped), "App 5" (stopped)."#
                }
            };
            assert!(text.contains(&format!("This tab shows only an image file (reports.png): every button, row and text in it is painted, and there is nothing else on the page. Your click only zoomed it, so nothing was exported, opened or saved.{apps} If the task only needs something read from this picture, read it. Otherwise, unless another application or tab is clearly the real one, write done now and tell the user that this is only a picture.")));
            assert!(!text.contains("Local apps (") && !text.contains(MAGNIFIER_NOTICE));
            h.text(2, "look\n");
            let text = request_text(&h.round_with_picture(3, file_tab(2, REPORT), None));
            assert!(text.contains(STILL_IMAGE) && !text.contains("Other applications here:"));
        }
    }

    #[test]
    fn an_image_in_an_application_window_gets_the_same_notes() {
        const TITLE: &str = "reports.png (2560×1440)";
        let mut h = browser_task("Export", file_tab(1, TITLE));
        let next = zoom_click(&mut h, 1, "click 712 127", file_tab(2, TITLE));
        let text = request_text(&next);
        assert!(text.contains("This tab shows only an image file (reports.png)"));
        assert!(!text.contains(MAGNIFIER_NOTICE));
        h.text(2, "look\n");
        let text = request_text(&h.round_with_picture(3, file_tab(2, TITLE), None));
        assert!(text.contains(STILL_IMAGE));
    }

    #[test]
    fn an_unresponsive_image_waits_for_confirmation_then_stops_suggesting_scroll() {
        let page = browser_picture(1, REPORT);
        let mut h = browser_task("Export", page.clone());
        h.text(1, "click 120 80\nclick 120 80\nlook\n");
        h.result(1, ActionResult::Ok);
        h.tick(120);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        let early = request_text(&h.round_with_picture(2, page.clone(), None));
        assert!(early.contains("reply wait 3000") && !early.contains("only an image file"));
        h.text(2, "wait 3000\nlook\n");
        h.tick(3000);
        let first = request_text(&h.round_with_picture(3, page.clone(), None));
        assert!(first.contains("This tab shows only an image file (reports.png)"));
        assert!(!first.contains(LOGIN_CHECK_PREFIX));
        assert!(first.contains(
            "Your click did nothing, so nothing was exported, opened or saved. If the task"
        ));
        assert!(!first.contains("scroll the page now") && !first.contains("Waiting longer"));
        h.text(3, "look\n");
        let later = request_text(&h.round_with_picture(4, page, None));
        assert!(later.contains(STILL_IMAGE) && !later.contains("You waited after"));
        assert!(!later.contains(LOGIN_CHECK_PREFIX));
    }

    #[test]
    fn image_reminder_survives_stale_empty_invalid_and_restarted_replies_until_pause() {
        let mut h = browser_task("Export", file_tab(1, REPORT));
        zoom_click(&mut h, 1, "click 712 127", file_tab(2, REPORT));
        let page = file_tab(3, &format!("(9) {REPORT}"));
        h.tick(400);
        let restart = h.change_with_scene(3, h.now, 0.9, page.scene.clone());
        assert!(has_cancel(&restart, 2));
        h.tick(80);
        assert!(request_text(&h.round_with_picture(2, page.clone(), None)).contains(STILL_IMAGE));
        for turn in 3..=16 {
            match turn {
                3 => {
                    h.text_done(turn, false);
                }
                4 => {
                    h.reply(turn, "oops\n");
                }
                5 => {
                    h.text(turn, "click 50 50\nlook\n");
                    h.result(2, ActionResult::Stale);
                    h.tick(300);
                }
                _ => {
                    h.text(turn, "look\n");
                }
            }
            if turn < 16 {
                let text = request_text(&h.round_with_picture(turn, page.clone(), None));
                assert_eq!(text.matches(STILL_IMAGE).count(), 1, "{turn}: {text}");
                assert!(!text.contains(PICTURE_FINISH_NOTICE) && !text.contains(MAGNIFIER_NOTICE));
            }
        }
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
        assert_eq!(
            h.machine.detail.as_deref(),
            Some("the button is only in a picture")
        );
    }

    #[test]
    fn firefox_scale_changes_keep_the_same_image_and_clean_its_name() {
        let title = "re\n\"port (PNG Image, 1200 × 800 pixels)";
        let scaled = format!("{title} — Scaled (50%) — Mozilla Firefox");
        let normal = format!("{title} — Mozilla Firefox");
        let mut h = browser_task("Export", file_tab(1, &scaled));
        let first = zoom_click(&mut h, 1, "click 712 127", file_tab(2, &normal));
        assert!(request_text(&first).contains(r#"This tab shows only an image file (re\"port)"#));
        let again = zoom_click(&mut h, 2, "click 643 255", file_tab(3, &scaled));
        let text = request_text(&again);
        assert!(text.contains(r#"This tab still shows only an image file (re\"port)"#));
        assert!(!text.contains("You left the picture"));
    }

    #[test]
    fn leaving_and_returning_to_read_from_a_file_keeps_the_existing_visit_reminders() {
        let mut h = browser_task(
            "Read the value and enter it in the form",
            file_tab(1, REPORT),
        );
        zoom_click(&mut h, 1, "click 712 127", file_tab(2, REPORT));
        for turn in [2, 5] {
            let away = open_page(&mut h, turn, "key ctrl+tab", "Form", false);
            assert!(request_text(&away).contains("You left the picture"));
            assert!(!request_text(&away).contains(STILL_IMAGE));
            let work = turn == 5;
            if work {
                open_page(&mut h, turn + 1, "type \"March\"", "Form", false);
            }
            let back_at = turn + 1 + u64::from(work);
            let back = open_page(&mut h, back_at, "key ctrl+tab", REPORT, false);
            assert_picture_reminder(
                &back,
                if work {
                    PICTURE_WORK_RETURN_NOTICE
                } else {
                    PICTURE_RETURN_NOTICE
                },
            );
            assert!(!request_text(&back).contains(STILL_IMAGE));
            h.text(back_at + 1, "look\n");
            let here =
                h.round_with_picture(back_at + 2, browser_picture(back_at + 2, REPORT), None);
            assert!(request_text(&here).contains(STILL_IMAGE));
        }
        let form = open_page(&mut h, 9, "note \"42\"\nkey ctrl+tab", "Form", false);
        assert!(request_text(&form).contains("Remembered notes:\n- 42"));
        assert_eq!(act_commands(&h.text(10, "type \"42\"\nlook\n")).len(), 1);
    }

    #[test]
    fn alternating_zoom_views_refuse_the_third_click_and_pause_after_three_refusals() {
        let mut h = browser_task("Export", image_tab(1));
        let enlarged = image_tab(2);
        let next = zoom_click(&mut h, 1, "click 712 127 \"Export\"", enlarged.clone());
        assert!(request_text(&next).contains(MAGNIFIER_NOTICE));
        h.text(2, "look\n");
        h.round_with_picture(3, enlarged.clone(), None);
        h.text(3, "wait 100\nlook\n");
        h.tick(100);
        h.round_with_picture(4, enlarged, None);
        let next = zoom_click(&mut h, 4, "click 643 255 double \"Export\"", image_tab(3));
        assert!(request_text(&next).contains(MAGNIFIER_NOTICE));

        for (turn, click) in [
            (5, "click 712 127 double"),
            (6, "click 643 254"),
            (7, "click 712 127"),
        ] {
            assert!(act_commands(&h.text(turn, &format!("{click}\nlook\n"))).is_empty());
            assert_eq!(
                h.machine.steps.last().unwrap().result,
                StepResult::Rejected("picture_button".into())
            );
            if turn < 7 {
                let next = h.round_with_picture(turn + 1, image_tab(turn - 1), None);
                assert!(request_text(&next).contains("not clicked: this spot"));
            }
        }
        assert_eq!(h.machine.next_command, 3);
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
        assert_eq!(
            h.machine.detail.as_deref(),
            Some("the button is only in a picture")
        );
    }

    #[test]
    fn a_magnifier_allows_other_controls_and_changed_patches() {
        for click in [
            "click 120 80 \"Close\"",
            "click 712 127",
            "click 712 127 double",
        ] {
            let mut h = browser_task("Export", image_tab(1));
            zoom_click(&mut h, 1, "click 712 127", image_tab(2));
            assert_eq!(
                act_commands(&h.text(2, &format!("{click}\n"))),
                [2],
                "{click}"
            );
        }
    }

    #[test]
    fn intentional_zoom_can_repeat_even_at_a_remembered_spot() {
        let mut h = browser_task("Export", image_tab(1));
        zoom_click(&mut h, 1, "click 712 127", image_tab(2));
        zoom_click(&mut h, 2, "click 643 255", image_tab(3));
        for (turn, click) in [
            (3, "click 712 127 \"Zoom in\""),
            (4, "click 643 255 \"缩小\""),
            (5, "click 712 127 double \"ENLARGE\""),
        ] {
            let next = zoom_click(&mut h, turn, click, image_tab(turn + 1));
            assert!(!request_text(&next).contains(MAGNIFIER_NOTICE));
            assert_eq!(h.machine.repetition.ineffective_clicks, 0);
        }
        assert!(act_commands(&h.text(6, "click 643 255\n")).is_empty());
        assert_eq!(h.machine.click_wait.blocked, 1);
    }

    fn back_at_magnifier_spot() -> Harness {
        let mut h = browser_task("Export", image_tab(1));
        zoom_click(&mut h, 1, "click 712 127", image_tab(2));
        zoom_click(&mut h, 2, "click 643 255", image_tab(3));
        open_page(&mut h, 3, "key ctrl+j", "Downloads", false);
        zoom_click(&mut h, 4, "key ctrl+w", image_tab(5));
        h
    }

    #[test]
    fn a_retry_without_a_magnifier_gets_time_to_work_after_returning() {
        let mut h = back_at_magnifier_spot();
        assert_eq!(act_commands(&h.text(5, "click 712 127\nlook\n")), [5]);
        h.input(Input::Port(AgentPortEvent::Changed(ObserverUpdate {
            frame: 5,
            scene: scene(),
            ..ObserverUpdate::default()
        })));
        h.result(5, ActionResult::Ok);
        h.tick(400);
        let mut page = image_tab(5);
        page.scene = scene();
        h.round_with_picture(6, page.clone(), None);
        assert!(act_commands(&h.text(6, "click 712 127\n")).is_empty());
        assert!(h.machine.round.as_ref().is_some_and(|r| r.wait.is_some()));
        h.tick(600);
        h.change(6, h.now, true, 0.001);
        h.tick(80);
        page.frame = 6;
        h.round_with_picture(7, page, None);
        assert_eq!(h.machine.click_wait.blocked, 0);
        assert_eq!(act_commands(&h.text(7, "click 712 127\n")), [6]);
    }

    #[test]
    fn explicit_zoom_leaves_the_magnifier_retry_for_a_single_or_double_click() {
        for click in ["click 712 127", "click 712 127 double"] {
            let mut h = back_at_magnifier_spot();
            assert_eq!(
                act_commands(&h.text(5, &format!("{click} \"Zoom in\"\nlook\n"))),
                [5]
            );
            h.result(5, ActionResult::Ok);
            h.tick(400);
            h.round_with_picture(6, image_tab(5), None);
            zoom_click(&mut h, 6, click, image_tab(7));
            assert!(
                act_commands(&h.text(7, "click 712 127\n")).is_empty(),
                "{click}"
            );
            assert_eq!(h.machine.click_wait.blocked, 1);
        }
    }

    #[test]
    fn a_zoom_in_a_batch_does_not_forget_an_earlier_magnifier_spot() {
        let mut h = browser_task("Export", image_tab(1));
        zoom_click(&mut h, 1, "click 712 127", image_tab(2));
        // A small image can toggle without cancelling the rest of the batch.
        let click = h.text(2, "click 643 255\nkey Escape\nlook\n");
        assert_eq!(act_commands(&click), [2]);
        let page = image_tab(3);
        h.change_with_scene(3, h.now, 0.1, page.scene.clone());
        h.result(2, ActionResult::Ok);
        assert_eq!(act_commands(&h.tick(120)), [3]);
        h.result(3, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(3, page, None);
        assert!(act_commands(&h.text(3, "click 712 127\n")).is_empty());
    }

    #[test]
    fn switching_apps_in_the_zoom_batch_parks_the_previous_magnifier_spot() {
        let mut h = Harness::apps();
        h.input(Input::Start {
            text: "Export".into(),
        });
        h.round_with_picture(1, image_tab(1), None);
        zoom_click(&mut h, 1, "click 712 127", image_tab(2));
        let click = h.text(2, "click 643 255\nswitch Editor\n");
        assert_eq!(act_commands(&click), [2]);
        let page = image_tab(3);
        h.change_with_scene(3, h.now, 0.1, page.scene.clone());
        h.result(2, ActionResult::Ok);
        h.tick(120);
        h.input(connected(h.machine.run_epoch, "Editor", false));
        h.start_round(3, 1);
        switch_to(&mut h, 3, "Mail", page);
        assert!(act_commands(&h.text(4, "click 712 127\n")).is_empty());
    }

    #[test]
    fn a_users_tab_switch_after_a_zoom_does_not_erase_the_returned_spots() {
        let mut h = browser_task("Export", image_tab(1));
        zoom_click(&mut h, 1, "click 712 127", image_tab(2));
        zoom_click(&mut h, 2, "click 643 255", image_tab(3));
        h.input(Input::Port(AgentPortEvent::Preempted {
            lease: LEASE,
            command: None,
            escape: false,
        }));
        h.input(Input::Resume);
        h.round_with_picture(4, browser_picture(4, "Downloads"), None);
        let mut back = image_tab(5);
        back.scene = scene();
        zoom_click(&mut h, 4, "key ctrl+tab", back.clone());
        assert_eq!(act_commands(&h.text(5, "click 712 127\nlook\n")), [4]);
        h.result(4, ActionResult::Ok);
        h.tick(2500);
        h.round_with_picture(6, back, None);
        assert!(act_commands(&h.text(6, "click 712 127\n")).is_empty());
        assert_eq!(h.machine.click_wait.blocked, 1);
    }

    #[test]
    fn zooming_the_image_warns_even_after_a_large_change_and_still_pauses() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for turn in 1..=5 {
            let (click, shape) = if turn % 2 == 1 {
                ("click 100 100", "zoom-out")
            } else {
                ("click 100 100 double", "zoom-in")
            };
            h.text(turn, &format!("{click} \"Export\"\nkey Enter\n"));
            h.text_done(turn, false);
            h.change_with_scene(turn + 1, h.now, 0.9, cursor(shape));
            h.result(turn, ActionResult::Ok);
            h.tick(2500);
            assert_eq!(h.machine.repetition.ineffective, turn as usize);
            assert_eq!(h.machine.repetition.ineffective_clicks, turn as usize);
            let data = serde_json::to_string(&h.machine.record(h.now)).unwrap();
            assert!(!data.contains("cursor_shape") && !data.contains(shape));
            assert!(!data.contains("picture_watch"));
            if turn < 5 {
                let text = request_text(&h.start_round(turn + 1, turn + 1));
                assert_eq!(text.matches(MAGNIFIER_NOTICE).count(), 1);
                assert_eq!(
                    h.machine.click_wait.picture_watch.rounds,
                    Some(turn as usize - 1)
                );
                assert!(!text.contains("only painted"));
                assert!(!text.contains("three times") && !text.contains("changed nothing"));
                assert!(text.contains("later commands in the batch were skipped"));
            }
        }
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    }

    #[test]
    fn scrolling_the_image_and_reopening_chrome_warns_once_then_pauses() {
        let mut h = Harness::apps();
        h.start_task();
        h.text(1, EXPORT);
        h.change_with_scene(2, h.now, 0.9, cursor("zoom-out"));
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let first = request_text(&h.round_with_scene(2, 2, cursor("zoom-out")));
        assert!(first.contains(MAGNIFIER_NOTICE) && !first.contains(PICTURE_FINISH_NOTICE));
        for n in 1..=14 {
            let turn = n + 1;
            match n {
                2 | 8 | 14 => {
                    h.text(turn, "start Chrome\n");
                    h.input(Input::AppStarted {
                        id: "chrome".into(),
                        generation: n.to_string(),
                    });
                    h.input(connected(h.machine.run_epoch, "Chrome", true));
                }
                3 | 9 => {
                    h.text(turn, "switch Mail\n");
                    h.input(connected(h.machine.run_epoch, "Mail", false));
                }
                4 | 10 => {
                    h.text(turn, "close Chrome\n");
                    h.input(Input::Closed {
                        epoch: h.machine.run_epoch,
                        result: Ok("chrome".into()),
                    });
                }
                _ => {
                    let direction = if n % 2 == 0 { "up" } else { "down" };
                    let id = h.machine.next_command;
                    let line = format!("scroll 100 80 {direction} 3\nlook\n");
                    assert_eq!(act_commands(&h.text(turn, &line)), [id]);
                    h.change_with_scene(turn + 1, h.now, 0.8, cursor("zoom-out"));
                    h.result(id, ActionResult::Ok);
                    h.tick(400);
                }
            }
            if n < 14 {
                let next = h.start_round(turn + 1, turn + 1);
                assert!(has_start_turn(&next, turn + 1));
                assert_eq!(
                    request_text(&next).matches(PICTURE_FINISH_NOTICE).count(),
                    usize::from(n == 8),
                    "after round {n}"
                );
            }
        }
        assert_eq!(h.machine.state, TaskState::Paused);
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
        assert_eq!(
            h.machine.detail.as_deref(),
            Some("the button is only in a picture")
        );
    }

    #[test]
    fn zoom_intent_comes_only_from_the_click_target() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for (turn, label) in (1..).zip([
            "Zoom in",
            "ENLARGE",
            "Magnify image",
            "放大查看",
            "缩小",
            "Export",
        ]) {
            h.text(
                turn,
                &format!("note \"zoom\"\nclick 100 100 \"{label}\"\nlook\n"),
            );
            h.input(Input::Port(AgentPortEvent::Changed(ObserverUpdate {
                frame: 1,
                scene: cursor("zoom-in"),
                ..ObserverUpdate::default()
            })));
            h.result(turn, ActionResult::Ok);
            h.tick(400);
            let text = request_text(&h.start_round(turn + 1, 1));
            assert_eq!(text.contains(MAGNIFIER_NOTICE), label == "Export");
            assert_eq!(
                h.machine.repetition.ineffective,
                usize::from(label == "Export")
            );
        }
    }

    #[test]
    fn only_the_last_successful_plain_or_double_click_uses_the_magnifier() {
        for (line, result, expected) in [
            ("click 80 80\nkey enter", ActionResult::Ok, false),
            ("click 80 80\nkey enter", ActionResult::Stale, true),
            ("click 80 80 right", ActionResult::Ok, false),
            ("click 80 80 triple", ActionResult::Ok, false),
            ("click 80 80 ctrl", ActionResult::Ok, false),
            (
                "click 80 80",
                ActionResult::Rejected("no_focus".into()),
                false,
            ),
        ] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            h.text(1, "look\n");
            h.round_with_scene(2, 1, cursor("zoom-out"));
            h.text(2, &format!("{line}\nlook\n"));
            if line.contains('\n') {
                h.result(1, ActionResult::Ok);
                h.tick(120);
            }
            h.result(if line.contains('\n') { 2 } else { 1 }, result);
            h.tick(400);
            let next = h.start_round(3, 1);
            assert!(has_start_turn(&next, 3), "{line}");
            assert_eq!(
                request_text(&next).contains(MAGNIFIER_NOTICE),
                expected,
                "{line}"
            );
        }
    }

    #[test]
    fn background_motion_stops_batches_but_does_not_end_a_wait_for_a_click() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let before = h.now;
        let motion = |frame, at| {
            Input::Port(AgentPortEvent::Changed(ObserverUpdate {
                frame,
                scene: cursor("default"),
                last_change_at: Some(at),
                last_click_reaction_at: Some(before),
                last_click_effect_at: Some(before),
                last_change_share: 0.4,
                ..ObserverUpdate::default()
            }))
        };
        for turn in 1..=2 {
            h.tick(10);
            h.text(turn, "click 100 100\nkey enter\n");
            h.result(turn, ActionResult::Ok);
            h.input(motion(turn + 1, h.now));
            h.tick(80);
            let text = request_text(&h.start_round(turn + 1, turn + 1));
            assert!(text.contains("later commands in the batch were skipped"));
            assert_eq!(
                text.contains("Your last 2 clicks changed nothing."),
                turn == 2
            );
        }
        h.text(3, "wait 3000\nlook\n");
        let deadline = h.now + Duration::from_secs(3);
        h.tick(10);
        h.input(motion(4, h.now));
        assert_eq!(h.machine.next_deadline(), Some(deadline));
        h.tick(2989);
        assert!(h.machine.round.as_ref().unwrap().wait.is_some());
        assert!(h
            .tick(1)
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 4, .. })));
        assert_firm_notice(&h.start_round(4, 4), 2);
    }

    fn moving_header(frame: u64, at: Instant) -> Input {
        Input::Port(AgentPortEvent::Changed(ObserverUpdate {
            frame,
            scene: scene(),
            last_change_at: Some(at),
            last_change_share: 0.1,
            ..ObserverUpdate::default()
        }))
    }

    #[test]
    fn only_a_wait_after_an_unanswered_click_in_the_batch_ignores_the_header() {
        for click in [true, false] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            if click {
                h.text(1, "click 100 100\n");
                h.result(1, ActionResult::Ok);
                h.tick(120);
            }
            h.text(1, "wait 3000\nlook\n");
            h.tick(600);
            h.input(moving_header(2, h.now));
            if click {
                h.tick(80);
                assert!(h.machine.round.as_ref().unwrap().wait.is_some());
                // Even one cell outside the moving header is a reaction.
                h.change(3, h.now, true, 0.001);
            }
            assert_eq!(h.machine.next_deadline(), Some(h.now + SETTLE_QUIET));
            assert!(h
                .tick(80)
                .iter()
                .any(|e| matches!(e, Effect::Fetch { round: 2, .. })));
            assert_eq!(h.machine.repetition.ineffective_clicks, 0);
        }
    }

    #[test]
    fn small_checkbox_changes_reset_only_the_painted_click_count() {
        for (second, count) in [("400 200", 1), ("100 100", 2)] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            h.text(1, &format!("click 100 100\nclick {second}\nlook\n"));
            h.change(2, h.now, true, 0.001);
            h.result(1, ActionResult::Ok);
            assert_eq!(act_commands(&h.tick(120)), [2]);
            h.change(3, h.now, true, 0.001);
            h.result(2, ActionResult::Ok);
            h.tick(400);
            let text = request_text(&h.start_round(2, 3));
            assert!(text.contains("Only a very small change"));
            assert!(!text.contains("only painted"));
            assert_eq!(h.machine.repetition.ineffective_clicks, 0);
            assert_eq!(h.machine.repetition.ineffective, 2);
            assert_eq!(h.machine.repetition.count, count);
        }
    }

    fn two_dead_clicks(h: &mut Harness) {
        h.start_task();
        h.text(1, "click 100 100\nclick 400 200\nlook\n");
        h.result(1, ActionResult::Ok);
        h.tick(120);
        h.tick(200);
        h.result(2, ActionResult::Ok);
        h.tick(400);
    }

    fn assert_firm_notice(effects: &[Effect], n: usize) {
        let text = request_text(effects);
        assert!(text.contains(&format!(
            "{LOGIN_CHECK_PREFIX}You waited after your last {n} clicks and nothing changed:"
        )));
        assert!(text.contains("Do not click it again and do not wait again."));
        assert!(text.contains("scroll the page now"));
        assert_eq!(text.matches("only painted").count(), 1);
        assert!(!text.contains("reply wait 3000") && !text.contains(MAGNIFIER_NOTICE));
    }

    #[test]
    fn both_dead_click_notices_start_with_the_login_check_once() {
        let mut h = Harness::new(TaskSettings::default());
        two_dead_clicks(&mut h);
        let before = request_text(&h.start_round(2, 1));
        h.text(2, "wait 3000\nlook\n");
        h.tick(3000);
        let after = request_text(&h.start_round(3, 1));

        for (text, opening) in [
            (before, "Your last 2 clicks changed nothing."),
            (
                after,
                "You waited after your last 2 clicks and nothing changed:",
            ),
        ] {
            let start = format!("{LOGIN_CHECK_PREFIX}{opening}");
            assert!(text.lines().any(|line| line.starts_with(&start)));
            assert_eq!(text.matches(LOGIN_CHECK_PREFIX).count(), 1);
        }
    }

    #[test]
    fn quick_looks_and_notes_repeat_the_wait_suggestion_until_the_firm_notice() {
        let mut h = Harness::new(TaskSettings::default());
        two_dead_clicks(&mut h);
        for turn in 2..=5 {
            let text = request_text(&h.start_round(turn, 1));
            assert_eq!(text.matches("reply wait 3000 then look").count(), 1);
            h.tick(600);
            h.text(turn, "note \"checking\"\nlook\n");
        }
        assert_firm_notice(&h.start_round(6, 1), 2);
    }

    fn confirm_buttons(h: &mut Harness, turn: u64, first: &str, second: &str) {
        let id = h.machine.next_command;
        let clicks = format!("click {first}\nclick {second} \"Export\"\nlook\n");
        assert_eq!(act_commands(&h.text(turn, &clicks)), [id]);
        h.result(id, ActionResult::Ok);
        assert_eq!(act_commands(&h.tick(120)), [id + 1]);
        h.result(id + 1, ActionResult::Ok);
        h.tick(2500);
        assert_firm_notice(
            &h.round_with_picture(turn + 1, browser_picture(1, "Window"), None),
            2,
        );
    }

    fn painted_page() -> Harness {
        let mut h = Harness::apps();
        h.input(Input::Start {
            text: "Export".into(),
        });
        h.round_with_picture(1, browser_picture(1, "Window"), None);
        confirm_buttons(&mut h, 1, "0 0", "120 80");
        h
    }

    fn magnifier_page() -> Harness {
        let mut h = Harness::apps();
        h.input(Input::Start {
            text: "Export".into(),
        });
        h.round_with_picture(1, image_tab(1), None);
        let zoomed = zoom_click(&mut h, 1, "click 712 127 \"Export\"", image_tab(2));
        assert!(request_text(&zoomed).contains(MAGNIFIER_NOTICE));
        h
    }

    const AWAY: &str = r#"You left the picture "Window". The button you clicked there is only painted: the click did nothing, so no file, no message and no other result of it exists, here or anywhere else. Do not look for one and do not go back to that picture. Go on only if this picture is the next step of the task, for example a form for a noted value, or shows the real control or a way to it. Otherwise write done now and tell the user that the button is only in a picture."#;

    fn assert_picture_reminder(effects: &[Effect], expected: &str) {
        let text = request_text(effects);
        assert_eq!(text.matches(expected).count(), 1, "{text}");
        assert!(text.split_once(expected).unwrap().1.contains("[frame "));
        for other in [
            PICTURE_SCROLL_NOTICE,
            PICTURE_RETURN_NOTICE,
            PICTURE_WORK_RETURN_NOTICE,
            REVISIT_NOTICE,
            SWITCHING_NOTICE,
            SWITCHING_NOTES_NOTICE,
            BACK_AND_FORTH_NOTICE,
            BACK_AND_FORTH_NOTES_NOTICE,
        ] {
            assert!(other == expected || !text.contains(other), "{text}");
        }
    }

    fn assert_idle_return_pause(h: &Harness, effects: &[Effect]) {
        assert!(!effects
            .iter()
            .any(|e| matches!(e, Effect::StartTurn { .. })));
        assert_eq!(h.machine.state, TaskState::Paused);
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
        assert_eq!(
            h.machine.detail.as_deref(),
            Some("the button is only in a picture")
        );
    }

    #[test]
    fn refreshing_downloads_in_another_app_still_pauses_on_the_third_idle_return() {
        let mut h = magnifier_page();
        for turn in [2, 5, 8] {
            connect_switch(&mut h, turn, "switch Chrome\n", "Chrome");
            let away = h.round_with_picture(turn + 1, browser_picture(1, "Downloads"), None);
            assert_picture_reminder(&away, AWAY);
            assert!(request_text(&away).contains("Now operating \"Chrome\""));
            let refreshed = open_page(&mut h, turn + 1, "key ctrl+r", "Downloads", false);
            let text = request_text(&refreshed);
            assert!(!text.contains("only painted") && !text.contains(REVISIT_NOTICE));
            assert_eq!(h.machine.click_wait.picture_watch.rounds, None);

            connect_switch(&mut h, turn + 2, "switch Mail\n", "Mail");
            let back = h.start_round(turn + 3, 1);
            if turn == 8 {
                assert_idle_return_pause(&h, &back);
            } else {
                assert_picture_reminder(&back, PICTURE_RETURN_NOTICE);
                assert!(request_text(&back).contains("Now operating \"Mail\""));
            }
        }
    }

    #[test]
    fn opening_and_closing_downloads_in_one_window_pauses_before_the_third_return() {
        let mut h = magnifier_page();
        for turn in [2, 4, 6] {
            let away = open_page(&mut h, turn, "key ctrl+j", "Downloads", false);
            assert_picture_reminder(&away, AWAY);
            let back = zoom_click(&mut h, turn + 1, "key ctrl+w", image_tab(turn + 2));
            if turn == 6 {
                assert_idle_return_pause(&h, &back);
            } else {
                assert_picture_reminder(&back, PICTURE_RETURN_NOTICE);
            }
        }
    }

    #[test]
    fn only_an_unscrolled_embedded_picture_suggests_scrolling_on_return() {
        let mut h = painted_page();
        connect_switch(&mut h, 2, "switch Chrome\n", "Chrome");
        // Even the same window key and title in another app are a different page.
        assert_picture_reminder(&h.start_round(3, 1), AWAY);
        open_page(&mut h, 3, "scroll 50 50 down 1", "Window", false);
        connect_switch(&mut h, 4, "switch Mail\n", "Mail");
        assert_picture_reminder(&h.start_round(5, 1), PICTURE_SCROLL_NOTICE);
        open_page(&mut h, 5, "scroll 50 50 down 1", "Window", false);
        connect_switch(&mut h, 6, "switch Chrome\n", "Chrome");
        assert_picture_reminder(&h.start_round(7, 1), AWAY);
        connect_switch(&mut h, 7, "switch Mail\n", "Mail");
        let back = h.start_round(8, 1);
        assert_picture_reminder(&back, PICTURE_RETURN_NOTICE);
        assert!(request_text(&back).contains("Now operating \"Mail\""));
    }

    #[test]
    fn a_painted_page_matches_the_full_title_and_window_but_quotes_only_a_short_title() {
        let title = format!("R\n\"{}", "界".repeat(90));
        for named in [true, false] {
            let mut page = image_tab(1);
            page.scene.focused_window_title = named.then(|| format!("(1) {title}"));
            let mut h = browser_task("Export", page.clone());
            page.frame = 2;
            let zoomed = zoom_click(&mut h, 1, "click 712 127", page.clone());
            assert!(request_text(&zoomed).contains(MAGNIFIER_NOTICE));
            h.text(2, "look\n");
            let mut other = page.clone();
            other.frame = 3;
            if named {
                // The two titles look identical after shortening.
                other.scene.focused_window_title = Some(format!("{title} (copy)"));
            } else {
                other.scene.focused_window_key = Some(uuid::Uuid::from_u128(12));
            }
            let away = h.round_with_picture(3, other, None);
            let place = if named {
                format!(" \"R\\\"{}\"", "界".repeat(78))
            } else {
                String::new()
            };
            assert_picture_reminder(&away, &format!("You left the picture{place}."));
            h.text(3, "look\n");
            page.frame = 4;
            page.scene.focused_window_title = named.then(|| format!("(99+) {title}"));
            assert_picture_reminder(&h.round_with_picture(4, page, None), PICTURE_RETURN_NOTICE);
        }
    }

    #[test]
    fn a_second_magnifier_notice_on_the_same_page_keeps_the_idle_return_count() {
        let mut h = magnifier_page();
        open_page(&mut h, 2, "key ctrl+j", "Downloads", false);
        let back = zoom_click(&mut h, 3, "key ctrl+w", image_tab(4));
        assert_picture_reminder(&back, PICTURE_RETURN_NOTICE);
        let zoomed = zoom_click(&mut h, 4, "click 643 255", image_tab(5));
        assert!(request_text(&zoomed).contains(MAGNIFIER_NOTICE));
        let away = open_page(&mut h, 5, "key ctrl+j", "Downloads", false);
        assert_picture_reminder(&away, AWAY);
        let page = h.machine.click_wait.visits.painted.as_ref().unwrap();
        assert_eq!(page.idle_returns, 1);
    }

    #[test]
    fn a_successful_type_or_click_without_a_change_is_still_an_idle_trip() {
        for input in ["type \"report\"", "click 70 60"] {
            let mut h = magnifier_page();
            connect_switch(&mut h, 2, "switch Chrome\n", "Chrome");
            h.start_round(3, 1);
            assert_eq!(act_commands(&h.text(3, &format!("{input}\nlook\n"))), [2]);
            h.result(2, ActionResult::Ok);
            h.tick(400);
            h.start_round(4, 1);
            connect_switch(&mut h, 4, "switch Mail\n", "Mail");
            assert_picture_reminder(&h.start_round(5, 1), PICTURE_RETURN_NOTICE);
        }
    }

    #[test]
    fn useful_work_elsewhere_changes_the_picture_reminder_and_resets_idle_returns() {
        for work in ["type \"file:///home/user/\"", "click 70 60"] {
            let mut h = painted_page();
            open_page(&mut h, 2, "key ctrl+j", "Downloads", false);
            let back = open_page(&mut h, 3, "key ctrl+w", "Window", false);
            assert_picture_reminder(&back, PICTURE_SCROLL_NOTICE);
            let away = open_page(&mut h, 4, "key ctrl+j", "Downloads", false);
            assert_picture_reminder(&away, AWAY);
            open_page(&mut h, 5, work, "Downloads", false);
            let back = open_page(&mut h, 6, "key ctrl+w", "Window", false);
            assert_picture_reminder(&back, PICTURE_WORK_RETURN_NOTICE);
            let away = open_page(&mut h, 7, "key ctrl+j", "Downloads", false);
            assert_picture_reminder(&away, AWAY);
            let page = h.machine.click_wait.visits.painted.as_ref().unwrap();
            assert_eq!(page.idle_returns, 0, "{work}");
        }
    }

    #[test]
    fn returning_after_work_takes_priority_over_repeated_app_switches() {
        let mut h = magnifier_page();
        switch_to(&mut h, 2, "Chrome", picture(1));
        open_page(&mut h, 3, "type \"report\"", "Downloads", false);
        switch_to(&mut h, 4, "Editor", picture(1));
        connect_switch(&mut h, 5, "switch Mail\n", "Mail");
        let back = h.start_round(6, 1);
        assert_picture_reminder(&back, PICTURE_WORK_RETURN_NOTICE);
        assert!(request_text(&back).contains("Now operating \"Mail\""));
    }

    #[test]
    fn returning_after_work_takes_priority_over_alternating_actions() {
        let mut h = painted_page();
        for turn in [2, 4] {
            open_page(&mut h, turn, "key ctrl+j", "Downloads", false);
            let back = open_page(&mut h, turn + 1, "click 20 5", "Window", false);
            assert_picture_reminder(&back, PICTURE_WORK_RETURN_NOTICE);
        }
        assert_eq!(h.machine.repetition.alternating, 1);
    }

    #[test]
    fn a_reacting_control_new_message_or_resume_forgets_the_painted_page() {
        for reset in ["click", "correction", "resume"] {
            let mut h = magnifier_page();
            match reset {
                "click" => {
                    h.text(2, "click 120 80 \"Menu\"\nlook\n");
                    h.change(3, h.now, true, 0.001);
                    h.result(2, ActionResult::Ok);
                    h.tick(400);
                }
                "correction" => {
                    h.input(Input::Say {
                        text: "Read it instead".into(),
                    });
                }
                _ => {
                    h.input(Input::Pause);
                    h.input(Input::Resume);
                }
            }
            assert!(has_start_turn(&h.start_round(3, 3), 3));
            let away = open_page(&mut h, 3, "key ctrl+j", "Downloads", false);
            assert!(!request_text(&away).contains("only painted"), "{reset}");
            let back = open_page(&mut h, 4, "key ctrl+w", "Window", false);
            assert!(request_text(&back).contains(REVISIT_NOTICE), "{reset}");
        }
    }

    #[test]
    fn painted_page_reminders_survive_blank_replies_failures_and_picture_restarts() {
        let mut h = magnifier_page();
        connect_switch(&mut h, 2, "switch Chrome\n", "Chrome");
        assert_picture_reminder(&h.start_round(3, 1), AWAY);
        h.text(3, "  \n");
        interrupt_reply(&mut h, 3);
        assert_picture_reminder(&h.start_round(4, 1), AWAY);
        h.text(4, "look\n");
        assert!(!request_text(&h.start_round(5, 1)).contains(AWAY));
        connect_switch(&mut h, 5, "switch Mail\n", "Mail");
        assert_picture_reminder(&h.start_round(6, 1), PICTURE_RETURN_NOTICE);
        assert!(has_cancel(&h.change(2, h.now, false, 0.4), 6));
        h.tick(80);
        assert_picture_reminder(&h.start_round(6, 2), PICTURE_RETURN_NOTICE);
        interrupt_reply(&mut h, 7);
        assert_picture_reminder(&h.start_round(7, 2), PICTURE_RETURN_NOTICE);
        h.text(8, "look\n");
        assert!(!request_text(&h.start_round(8, 2)).contains(PICTURE_RETURN_NOTICE));
        let page = h.machine.click_wait.visits.painted.as_ref().unwrap();
        assert_eq!(page.idle_returns, 1);
    }

    #[test]
    fn an_older_frame_cannot_consume_the_painted_return_reminder() {
        let mut h = magnifier_page();
        open_page(&mut h, 2, "key ctrl+j", "Downloads", false);
        h.text(3, "look\n");
        h.change_with_scene(5, h.now, 0.01, scene());
        let old = h.start_round(4, 4);
        assert!(!request_text(&old).contains(PICTURE_RETURN_NOTICE));
        h.text(4, "look\n");
        assert_picture_reminder(&h.start_round(5, 5), PICTURE_RETURN_NOTICE);
    }

    #[test]
    fn cleanup_can_leave_and_return_to_a_painted_page_without_reminders_or_pause() {
        let mut h = magnifier_page();
        open_page(&mut h, 2, "key ctrl+j", "Downloads", false);
        h.text(3, "done \"Only a picture\"\n");
        let check = request_text(&h.start_round(4, 4));
        assert!(check.contains("Before the user gets this answer, clean up"));
        assert!(!check.contains(PICTURE_RETURN_NOTICE));
        for turn in [4, 6] {
            let away = open_page(&mut h, turn, "key ctrl+j", "Downloads", false);
            assert!(!request_text(&away).contains("only painted"));
            let back = open_page(&mut h, turn + 1, "key ctrl+w", "Window", false);
            assert!(!request_text(&back).contains(PICTURE_RETURN_NOTICE));
        }
        h.text(8, "done\n");
        // Opening Downloads during cleanup warrants one more check.
        assert!(request_text(&h.start_round(9, 9)).contains(PLAIN_CLEANUP));
        h.text(9, "done\n");
        assert_eq!(h.machine.summary.as_deref(), Some("Only a picture"));
    }

    #[test]
    fn done_in_the_fourteenth_picture_round_finishes_with_or_without_cleanup() {
        for cleanup in [false, true] {
            let mut h = magnifier_page();
            let mut next = scene();
            if cleanup {
                next.window_count += 1;
            }
            // The magnifier notice on turn 2 started the count at zero.
            for turn in 2..=14 {
                h.text(turn, "look\n");
                h.round_with_scene(turn + 1, turn + 1, next.clone());
            }
            assert_eq!(h.machine.click_wait.picture_watch.rounds, Some(13));
            h.text(15, "done \"Only a picture\"\n");
            assert_eq!(h.machine.click_wait.picture_watch.rounds, Some(13));
            if cleanup {
                assert!(request_text(&h.start_round(16, 16)).contains(PLAIN_CLEANUP));
                h.text(16, "look\n");
                assert!(has_start_turn(&h.start_round(17, 17), 17));
                switch_to(&mut h, 17, "Editor", picture(1));
                assert_eq!(h.machine.click_wait.picture_watch.rounds, Some(13));
                h.text(18, "done\n");
            }
            assert_eq!(h.machine.state, TaskState::Done);
            assert_eq!(h.machine.summary.as_deref(), Some("Only a picture"));
        }
    }

    #[test]
    fn a_third_blocked_click_during_cleanup_delivers_the_answer() {
        let mut h = painted_page();
        h.text(2, "key enter\ndone \"Only a picture\"\n");
        h.result(3, ActionResult::Ok);
        h.tick(400);
        let check = h.round_with_picture(3, browser_picture(1, "Window"), None);
        assert!(request_text(&check).contains("Before the user gets this answer"));
        for turn in 3..=4 {
            refused_export(&mut h, turn);
            assert_eq!(h.machine.state, TaskState::Running);
        }
        assert!(act_commands(&h.text(5, EXPORT)).is_empty());
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary.as_deref(), Some("Only a picture"));
    }

    #[test]
    fn the_scroll_advice_resets_when_the_page_changes_or_a_scroll_moves_one_cell() {
        let scroll = "scroll 100 80 down 1\nlook\n";
        for leave in [false, true] {
            let mut h = painted_page();
            h.text(2, scroll);
            h.result(3, ActionResult::Stale);
            h.tick(80);
            assert_firm_notice(&h.start_round(3, 1), 2);

            assert_eq!(act_commands(&h.text(3, scroll)), [4]);
            h.input(moving_header(2, h.now));
            h.result(4, ActionResult::Ok);
            h.tick(400);
            let next = h.start_round(4, 2);
            assert!(request_text(&next).contains("Do not scroll again."));
            if leave {
                h.text(4, "look\n");
                let away = h.round_with_picture(5, browser_picture(3, GUIDE), None);
                assert_picture_reminder(&away, AWAY);
                h.text(5, "look\n");
                let same = h.round_with_picture(6, browser_picture(4, GUIDE), None);
                assert!(!request_text(&same).contains("only painted"));
                h.text(6, "look\n");
                assert_picture_reminder(&h.start_round(7, 5), PICTURE_RETURN_NOTICE);
            } else {
                assert_eq!(act_commands(&h.text(4, scroll)), [5]);
                h.change(3, h.now, true, 0.001);
                h.result(5, ActionResult::Ok);
                h.tick(400);
                let page = browser_picture(3, "Window");
                let next = h.round_with_picture(5, page.clone(), None);
                assert!(!request_text(&next).contains("only painted"));
                assert!(act_commands(&h.text(5, EXPORT)).is_empty());
                assert_firm_notice(&h.round_with_picture(6, page, None), 2);
            }
        }
    }

    #[test]
    fn finding_the_real_button_after_a_long_scroll_ends_the_picture_watch() {
        for scrolls in [7, 13] {
            let mut h = painted_page();
            for n in 1..=scrolls {
                let turn = n + 1;
                h.text(turn, "scroll 100 80 down 3\nlook\n");
                h.change(turn, h.now, false, 0.5);
                h.result(turn + 1, ActionResult::Ok);
                h.tick(400);
                let next = h.round_with_picture(turn + 1, browser_picture(turn, "Window"), None);
                assert!(has_start_turn(&next, turn + 1));
                assert_eq!(request_text(&next).contains(PICTURE_FINISH_NOTICE), n == 8);
            }
            let turn = scrolls + 2;
            // Scrolling changed the patch at the first confirmed spot.
            let effects = h.text(turn, "click 0 0 \"Export\"\nlook\n");
            assert_eq!(act_commands(&effects), [turn + 1]);
            h.change(turn, h.now, true, 0.001);
            h.result(turn + 1, ActionResult::Ok);
            h.tick(400);
            let next = h.start_round(turn + 1, turn);
            assert!(has_start_turn(&next, turn + 1));
            assert!(!request_text(&next).contains(PICTURE_FINISH_NOTICE));
            assert_eq!(h.machine.click_wait.picture_watch.rounds, None);
        }
    }

    #[test]
    fn continuing_or_correcting_a_task_starts_the_picture_count_over() {
        for pause in [true, false] {
            let mut h = painted_page();
            for turn in 2..=8 {
                h.text(turn, "note \"checking\"\nwait 100\nlook\n");
                h.tick(100);
                assert_firm_notice(&h.start_round(turn + 1, 1), 2);
            }
            assert_eq!(h.machine.click_wait.picture_watch.rounds, Some(7));
            if pause {
                h.input(Input::Pause);
                h.input(Input::Resume);
            } else {
                h.input(Input::Say {
                    text: "Try again".into(),
                });
            }
            assert_firm_notice(&h.start_round(10, 1), 2);
            h.text(10, "look\n");
            assert!(!request_text(&h.start_round(11, 1)).contains(PICTURE_FINISH_NOTICE));
            assert_eq!(h.machine.click_wait.picture_watch.rounds, Some(1));
        }
    }

    #[test]
    fn zoom_and_empty_replies_count_but_a_late_reaction_stops_the_watch() {
        let mut h = painted_page();
        h.text(2, "click 60 40 \"Zoom in\"\nlook\n");
        h.change_with_scene(2, h.now, 0.6, cursor("zoom-out"));
        h.result(3, ActionResult::Ok);
        h.tick(400);
        h.start_round(3, 2);
        h.text_done(3, false);
        h.start_round(4, 2);
        h.text(4, "key enter\nlook\n");
        h.result(4, ActionResult::Ok);
        h.tick(400);
        assert_eq!(h.machine.click_wait.picture_watch.rounds, Some(3));
        h.start_round(5, 2);
        h.change(3, h.now, true, 0.001);
        h.text(5, "look\n");
        assert_eq!(h.machine.click_wait.picture_watch.rounds, None);
    }

    #[test]
    fn only_a_real_reaction_ends_the_picture_watch_even_in_a_batch() {
        for line in [
            "click 60 40",
            "key enter",
            "type \"x\"",
            "drag 60 40 90 50",
            "replacetab",
        ] {
            for reacts in [false, true] {
                let mut h = painted_page();
                h.text(2, "look\n");
                h.start_round(3, 1);
                let batch = format!("{line}\nscroll 100 80 down 1\nlook\n");
                assert_eq!(act_commands(&h.text(3, &batch)), [3]);
                if reacts {
                    h.change(2, h.now, true, 0.001);
                }
                let mut effects = h.result(3, ActionResult::Ok);
                effects.extend(h.tick(120));
                // Replacing the tab always ends the batch.
                if line != "replacetab" {
                    assert_eq!(act_commands(&effects), [4], "{line}");
                    h.change(3, h.now, false, 0.2);
                    h.result(4, ActionResult::Ok);
                }
                h.tick(400);
                assert_eq!(
                    h.machine.click_wait.picture_watch.rounds,
                    (!reacts).then_some(2),
                    "{line}"
                );
            }
        }
    }

    #[test]
    fn fast_model_on_a_flashing_report_page_only_sends_two_export_clicks() {
        let mut h = Harness::new(TaskSettings::default());
        h.input(Input::Start {
            text: "Export the March report".into(),
        });
        let start = h.now;
        let frame = |now: Instant| 1 + now.duration_since(start).as_millis() as u64 / 1400;
        let advance = |h: &mut Harness, ms| {
            for _ in 0..ms / 20 {
                let before = frame(h.now);
                h.tick(20);
                if frame(h.now) != before {
                    h.input(moving_header(before + 1, h.now));
                }
            }
        };
        let mut clicks = 0;
        for turn in 1..=9 {
            let frame = frame(h.now);
            let mut page = browser_picture(if frame % 2 == 1 { 1 } else { 2 }, "Window");
            page.frame = frame;
            let request = h.round_with_picture(turn, page, None);
            assert!(has_start_turn(&request, turn));
            advance(&mut h, 600);
            if turn == 3 {
                assert!(request_text(&request).contains("reply wait 3000"));
                h.text(turn, "wait 3000\nlook\n");
                advance(&mut h, 2980);
                assert!(h.machine.round.as_ref().unwrap().wait.is_some());
                advance(&mut h, 20);
                continue;
            }
            if turn == 4 {
                assert_firm_notice(&request, 2);
            } else if turn > 4 {
                let text = request_text(&request);
                assert_eq!(text.matches(LOGIN_CHECK_PREFIX).count(), 1);
                assert!(text.contains("Do not click it again and do not wait again. You also scrolled and the page did not move: there is nothing more to see on this page. Do not scroll again. Nothing inside that picture can be used, not its rows and not its other buttons. Unless a link or menu outside the picture clearly leads to the real control, write done now and tell the user that these buttons are only in a picture."));
                assert!(!text.contains("The real control is somewhere else"));
            }
            let scroll = turn >= 4 && turn % 2 == 0;
            let line = if scroll {
                "scroll 100 80 down 1\nlook\n"
            } else {
                "click 120 80 \"Export\"\nlook\n"
            };
            for id in act_commands(&h.text(turn, line)) {
                clicks += usize::from(!scroll);
                h.result(id, ActionResult::Ok);
                advance(&mut h, 400);
            }
        }
        assert_eq!(clicks, 2);
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    }

    const EXPORT: &str = "click 120 80 \"Export\"\nlook\n";

    fn advance_with_header(h: &mut Harness, ms: u64) {
        let mut now = h.machine.running_elapsed(h.now).as_millis() as u64;
        let end = now + ms;
        for flash in now / 1400 + 1..=end / 1400 {
            h.tick(flash * 1400 - now);
            h.input(moving_header(flash + 1, h.now));
            now = flash * 1400;
        }
        h.tick(end - now);
    }

    fn report_round(h: &mut Harness, turn: u64) -> Vec<Effect> {
        let frame = 1 + h.machine.running_elapsed(h.now).as_millis() as u64 / 1400;
        let mut page = browser_picture(if frame % 2 == 1 { 1 } else { 2 }, "Window");
        page.frame = frame;
        let request = h.round_with_picture(turn, page, None);
        assert!(has_start_turn(&request, turn));
        request
    }

    fn three_quick_exports() -> Harness {
        let mut h = Harness::new(TaskSettings::default());
        h.input(Input::Start {
            text: "Export".into(),
        });
        for turn in 1..=3 {
            report_round(&mut h, turn);
            advance_with_header(&mut h, 600);
            assert_eq!(act_commands(&h.text(turn, EXPORT)), [turn]);
            h.result(turn, ActionResult::Ok);
            advance_with_header(&mut h, 400);
        }
        assert!(request_text(&report_round(&mut h, 4)).contains("reply wait 3000"));
        h
    }

    fn assert_picture_pause(h: &mut Harness, mut turn: u64, move_after_first: bool) {
        for blocked in 1..=3 {
            let request = report_round(h, turn);
            assert_firm_notice(&request, 3);
            advance_with_header(h, 600);
            assert!(act_commands(&h.text(turn, EXPORT)).is_empty());
            turn += 1;
            if move_after_first && blocked == 1 {
                report_round(h, turn);
                let actions = h.text(turn, "move 96 38\nlook\n");
                let [id] = act_commands(&actions)[..] else {
                    panic!("expected a move")
                };
                h.result(id, ActionResult::Ok);
                advance_with_header(h, 400);
                turn += 1;
            }
        }
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
        assert_eq!(
            h.machine.detail.as_deref(),
            Some("the button is only in a picture")
        );
    }

    #[test]
    fn fourth_export_waits_only_the_remaining_time_and_does_not_count_as_a_block() {
        let mut h = three_quick_exports();
        advance_with_header(&mut h, 600);
        let effects = h.text(4, "click 144 80 \"Export\"\nkey enter\n");
        assert!(act_commands(&effects).is_empty());
        assert!(has_cancel(&effects, 4));
        assert_eq!(
            h.machine.next_deadline(),
            Some(h.now + Duration::from_millis(1500))
        );
        advance_with_header(&mut h, 1499);
        assert!(h.machine.round.as_ref().unwrap().wait.is_some());
        advance_with_header(&mut h, 1);
        assert_eq!(h.machine.click_wait.blocked, 0);
        assert!(h.machine.wait_run.is_none());
        assert_eq!(h.machine.repetition.ineffective, 3);
        assert_eq!(h.machine.next_command, 4);
        assert_picture_pause(&mut h, 5, false);
    }

    #[test]
    fn double_click_on_export_is_sent_even_after_three_unconfirmed_singles() {
        let mut h = three_quick_exports();
        assert_eq!(h.machine.click_wait.picture_watch.rounds, None);
        let effects = h.text(4, "click 120 80 double \"Export button\"\nlook\n");
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::Act {
                action: AgentAction::Click { count: 2, .. },
                ..
            }
        )));
        h.change(5, h.now, true, 0.001);
        h.result(4, ActionResult::Ok);
        h.tick(400);
        assert!(!request_text(&report_round(&mut h, 5)).contains("only painted"));
    }

    #[test]
    fn double_click_after_two_blocked_exports_is_the_third_block() {
        let mut h = painted_page();
        for turn in 2..=3 {
            assert!(act_commands(&h.text(turn, EXPORT)).is_empty());
            assert_firm_notice(
                &h.round_with_picture(turn + 1, browser_picture(1, "Window"), None),
                2,
            );
        }
        // The refusal skips the rest of the batch, so this done was never accepted.
        let effects = h.text(
            4,
            "click 120 80 double \"Export button\"\ndone \"skipped\"\n",
        );
        assert!(act_commands(&effects).is_empty());
        assert_eq!(h.machine.next_command, 3);
        assert_eq!(
            h.machine.steps.last().unwrap().result,
            StepResult::Rejected("picture_button".into())
        );
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
        assert_eq!(
            h.machine.detail.as_deref(),
            Some("the button is only in a picture")
        );
    }

    #[test]
    fn a_firm_notice_does_not_immediately_confirm_a_different_control() {
        let mut h = painted_page();
        assert_eq!(act_commands(&h.text(2, "click 70 20\nlook\n")), [3]);
        h.result(3, ActionResult::Ok);
        h.tick(400);
        let next = h.round_with_picture(3, browser_picture(1, "Window"), None);
        assert_firm_notice(&next, 3);
        assert_eq!(act_commands(&h.text(3, "click 70 20 double\n")), [4]);
    }

    #[test]
    fn the_three_clicks_can_be_in_the_current_batch_but_must_match_the_patch() {
        for (first, fourth, wait) in [
            ("120 80", "144 80", true),
            ("120 80", "145 80", false),
            ("0 0", "120 80", false),
        ] {
            let mut h = Harness::new(TaskSettings::default());
            h.input(Input::Start {
                text: "Export".into(),
            });
            report_round(&mut h, 1);
            let batch =
                format!("click {first}\nclick 120 80\nclick 120 80\nclick {fourth}\nlook\n");
            let mut effects = h.text(1, &batch);
            for id in 1..=3 {
                assert_eq!(act_commands(&effects), [id]);
                h.result(id, ActionResult::Ok);
                effects = h.tick(120);
            }
            assert_eq!(act_commands(&effects).is_empty(), wait);
            if wait {
                h.tick(2380);
                let next = report_round(&mut h, 2);
                assert_firm_notice(&next, 3);
                assert!(request_text(&next).contains("click 144 80 -> not clicked: waited instead"));
            }
        }
    }

    #[test]
    fn the_fourth_click_goes_through_if_the_patch_changed_before_the_wait() {
        let mut h = Harness::new(TaskSettings::default());
        h.input(Input::Start {
            text: "Export".into(),
        });
        h.round_with_picture(1, browser_picture(1, "Window"), None);
        h.text(1, "click 0 0\nclick 0 0\nclick 0 0\nlook\n");
        for id in 1..=3 {
            h.result(id, ActionResult::Ok);
            h.tick(120);
        }
        h.tick(400);
        // Only the header moved, so the run survived but its old patch no longer matches.
        h.round_with_picture(2, browser_picture(2, "Window"), None);
        assert_eq!(act_commands(&h.text(2, "click 0 0\n")), [4]);
    }

    #[test]
    fn keys_after_the_firm_notice_cannot_revive_export_on_a_flashing_page() {
        for key in ["enter", "ctrl+l", "ctrl+e"] {
            let mut h = three_quick_exports();
            h.text(4, "wait 3000\nlook\n");
            advance_with_header(&mut h, 3000);
            assert_firm_notice(&report_round(&mut h, 5), 3);
            h.text(5, &format!("key {key}\nlook\n"));
            h.result(4, ActionResult::Ok);
            advance_with_header(&mut h, 400);
            assert_picture_pause(&mut h, 6, false);
        }
    }

    #[test]
    fn look_short_wait_enter_and_move_do_not_restart_the_export_clicks() {
        let mut h = three_quick_exports();
        h.text(4, "look\n");
        report_round(&mut h, 5);
        h.text(5, "wait 1500\nlook\n");
        advance_with_header(&mut h, 1500);
        assert!(request_text(&report_round(&mut h, 6)).contains("reply wait 3000"));
        h.text(6, "key enter\nlook\n");
        h.result(4, ActionResult::Ok);
        advance_with_header(&mut h, 600);
        assert_picture_pause(&mut h, 7, true);
    }

    #[test]
    fn a_real_button_reacting_four_seconds_after_the_first_export_ends_the_wait() {
        let mut h = three_quick_exports();
        advance_with_header(&mut h, 600);
        assert!(act_commands(&h.text(4, EXPORT)).is_empty());
        advance_with_header(&mut h, 1000);
        h.change(5, h.now, true, 0.001);
        assert_eq!(h.machine.next_deadline(), Some(h.now + SETTLE_QUIET));
        h.tick(80);
        let next = request_text(&h.round_with_picture(5, browser_picture(5, "Window"), None));
        assert!(next.contains("click 120 80 \"Export\" -> not clicked: waited instead"));
        assert!(!next.contains("only painted"));
        assert_eq!(h.machine.repetition.ineffective_clicks, 0);
        assert!(h.machine.click_wait.places.is_empty() && h.machine.click_wait.spots.is_empty());
        assert_eq!(act_commands(&h.text(5, EXPORT)), [4]);
    }

    #[test]
    fn a_header_change_alone_preserves_the_click_run_and_the_remembered_button() {
        for line in [
            "key enter",
            "type \"x\"",
            "move 90 50",
            "scroll 90 50 down 1",
            "drag 90 50 100 50",
        ] {
            let mut h = three_quick_exports();
            let last = h.machine.click_wait.last;
            assert_eq!(act_commands(&h.text(4, &format!("{line}\nlook\n"))), [4]);
            h.input(moving_header(4, h.now));
            h.result(4, ActionResult::Ok);
            h.tick(400);
            assert_eq!(h.machine.click_wait.last, last, "{line}");
            assert_eq!(h.machine.click_wait.places.len(), 3, "{line}");
            assert_eq!(h.machine.repetition.ineffective_clicks, 3, "{line}");
            h.tick(1700);
            assert_firm_notice(
                &h.round_with_picture(5, browser_picture(4, "Window"), None),
                3,
            );
            h.text(5, &format!("{line}\nclick 120 80\nlook\n"));
            h.input(moving_header(5, h.now));
            let mut effects = h.result(5, ActionResult::Ok);
            effects.extend(h.tick(120));
            assert!(act_commands(&effects).is_empty(), "{line}");
            h.tick(400);
            assert_eq!(h.machine.click_wait.blocked, 1, "{line}");
        }
    }

    #[test]
    fn a_blocked_click_skips_the_batch_counts_once_and_explains_the_next_picture() {
        let mut h = painted_page();
        let effects = h.text(2, "click 138 80 \"Export\"\nkey enter\nnote \"May 7124\"\n");
        assert!(act_commands(&effects).is_empty());
        assert!(has_cancel(&effects, 2));
        assert!(effects
            .iter()
            .any(|e| matches!(e, Effect::Fetch { round: 3, .. })));
        assert_eq!(h.machine.next_command, 3);
        assert_eq!(h.machine.steps.len(), 3);
        assert_eq!(
            h.machine.steps[2].result,
            StepResult::Rejected("picture_button".into())
        );
        assert_eq!(h.machine.repetition.ineffective, 3);
        let next = h.round_with_picture(3, browser_picture(1, "Window"), None);
        assert_firm_notice(&next, 2);
        let text = request_text(&next);
        assert_eq!(text.matches(LOGIN_CHECK_PREFIX).count(), 1);
        assert!(text.contains("click 138 80 \"Export\" -> not clicked: this spot did not react before and still looks the same"));
        assert!(text.contains("key enter -> skipped"));
        assert!(text.contains("May 7124"));
        // The other remembered place is clipped at the top left.
        assert!(act_commands(&h.text(3, "click 1 2\n")).is_empty());
        assert_eq!(h.machine.click_wait.blocked, 2);
    }

    #[test]
    fn a_scroll_keeps_the_spots_but_a_different_patch_allows_the_click() {
        let mut h = painted_page();
        h.text(2, "click 120 80\n");
        assert_eq!(h.machine.click_wait.blocked, 1);
        h.round_with_picture(3, browser_picture(1, "Window"), None);
        h.text(3, "scroll 100 80 down 1\nlook\n");
        h.change(2, h.now, false, 0.15);
        h.result(3, ActionResult::Ok);
        h.tick(400);
        // The white strip at the top has disappeared. Nothing moved below it.
        h.round_with_picture(4, browser_picture(2, "Window"), None);
        assert_eq!(h.machine.click_wait.blocked, 0);
        let effects = h.text(4, "click 0 0\nclick 120 80\nlook\n");
        assert_eq!(act_commands(&effects), [4]);
        h.result(4, ActionResult::Ok);
        assert!(act_commands(&h.tick(120)).is_empty());
        h.tick(400);
        let next = h.round_with_picture(5, browser_picture(2, "Window"), None);
        assert_eq!(h.machine.click_wait.blocked, 1);
        assert!(request_text(&next).contains("click 120 80 -> not clicked"));
        assert_firm_notice(&next, 2);
    }

    #[test]
    fn patch_comparison_uses_picture_pixels_and_tolerates_jpeg_noise() {
        let mut h = painted_page();
        h.machine.settings.coordinate_space = CoordinateSpace::Normalized;
        h.text(2, "look\n");
        let mut picture = browser_picture(2, "Window");
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 75)
            .encode_image(&image::RgbImage::from_fn(160, 120, |x, y| {
                image::Rgb(if painted_button(x, y) {
                    [252, 253, 252]
                } else {
                    [2, 3, 2]
                })
            }))
            .unwrap();
        picture.jpeg = jpeg.into();
        h.round_with_picture(3, picture, None);
        // 875/1000 falls 20 JPEG pixels (40 desktop pixels) to the right.
        assert!(act_commands(&h.text(3, "click 875 670\n")).is_empty());
        assert_eq!(h.machine.click_wait.blocked, 1);
        h.round_with_picture(4, browser_picture(2, "Window"), None);
        assert_eq!(act_commands(&h.text(4, "click 950 670\n")), [3]);
    }

    #[test]
    fn spots_do_not_apply_to_another_window_application_or_restart() {
        for change in ["title", "focus", "application", "restart"] {
            let mut h = painted_page();
            let mut picture = browser_picture(2, "Window");
            match change {
                "application" => {
                    h.text(2, "switch Editor\n");
                    h.input(connected(h.machine.run_epoch, "Editor", false));
                }
                "restart" => {
                    let saved = serde_json::to_string(&h.machine.record(h.now)).unwrap();
                    assert!(!saved.contains("spots") && !saved.contains("patch"));
                    let mut record: TaskRecord = serde_json::from_str(&saved).unwrap();
                    record.restart();
                    h.machine =
                        TaskMachine::restore(record, TaskSettings::default(), true, h.now, 0)
                            .unwrap();
                    h.input(Input::Resume);
                }
                "title" => {
                    h.text(2, "look\n");
                    picture.scene.focused_window_title = Some("Another".into());
                }
                _ => {
                    h.input(Input::Port(AgentPortEvent::Changed(ObserverUpdate {
                        frame: 2,
                        scene: SceneState {
                            focused_window_key: None,
                            ..scene()
                        },
                        ..ObserverUpdate::default()
                    })));
                    h.text(2, "look\n");
                }
            }
            h.round_with_picture(3, picture, None);
            assert_eq!(act_commands(&h.text(3, "click 120 80\n")), [3], "{change}");
        }
    }

    fn switch_to(h: &mut Harness, turn: u64, name: &str, page: Picture) {
        h.text(turn, &format!("switch \"{name}\"\n"));
        h.input(connected(h.machine.run_epoch, name, false));
        let next = h.round_with_picture(turn + 1, page, None);
        assert!(has_start_turn(&next, turn + 1));
    }

    #[test]
    fn switching_away_and_back_after_each_notice_pauses_without_another_export_click() {
        let mut h = Harness::apps();
        h.start_task();
        switch_to(&mut h, 1, "Scoring Chrome", browser_picture(1, "Window"));
        confirm_buttons(&mut h, 2, "120 80", "120 80");
        for turn in [3, 7, 11] {
            switch_to(&mut h, turn, "Chrome", browser_picture(1, "Other"));
            // Keep the third refusal reachable before the third idle return.
            if turn == 3 {
                open_page(&mut h, turn + 1, "type \"report\"", "Other", false);
            } else {
                h.text(turn + 1, "look\n");
                h.round_with_picture(turn + 2, browser_picture(1, "Other"), None);
            }
            switch_to(
                &mut h,
                turn + 2,
                "Scoring Chrome",
                browser_picture(1, "Window"),
            );
            assert!(act_commands(&h.text(turn + 3, EXPORT)).is_empty());
            if turn < 11 {
                assert_firm_notice(
                    &h.round_with_picture(turn + 4, browser_picture(1, "Window"), None),
                    2,
                );
            }
        }
        assert_eq!(h.machine.next_command, 4); // Two clicks and one type.
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
        assert_eq!(
            h.machine.detail.as_deref(),
            Some("the button is only in a picture")
        );
    }

    #[test]
    fn a_change_or_a_late_reaction_allows_the_click_after_switching_back() {
        for change in ["patch", "title", "window", "reaction"] {
            let mut h = painted_page();
            let mut page = browser_picture(1, "Window");
            match change {
                "patch" => page = browser_picture(2, "Window"),
                "title" => page.scene.focused_window_title = Some("Another".into()),
                "window" => page.scene.focused_window_key = Some(uuid::Uuid::from_u128(11)),
                _ => {
                    h.change(2, h.now, true, 0.001);
                }
            }
            switch_to(&mut h, 2, "Editor", picture(1));
            switch_to(&mut h, 3, "Mail", page);
            assert_eq!(act_commands(&h.text(4, "click 0 0\n")), [3], "{change}");
        }
    }

    #[test]
    fn a_newer_window_update_cannot_block_a_click_on_an_older_picture() {
        let mut h = painted_page();
        switch_to(&mut h, 2, "Editor", picture(1));
        h.text(3, "switch Mail\n");
        h.input(connected(h.machine.run_epoch, "Mail", false));
        h.change_with_scene(2, h.now, 1.0, scene());
        h.round_with_picture(4, browser_picture(1, "Another"), None);
        assert_eq!(act_commands(&h.text(4, EXPORT)), [3]);
    }

    // The title can arrive with the reaction, or only with the next picture.
    fn open_page(h: &mut Harness, turn: u64, line: &str, title: &str, late: bool) -> Vec<Effect> {
        let id = h.machine.next_command;
        h.tick(100);
        let effects = h.reply(turn, &format!("{line}\nlook\n"));
        assert_eq!(act_commands(&effects), [id], "{line}");
        let page = browser_picture(turn + 1, title);
        if late {
            h.change(turn + 1, h.now, false, 1.0);
        } else {
            h.change_with_scene(turn + 1, h.now, 1.0, page.scene.clone());
        }
        h.result(id, ActionResult::Ok);
        h.tick(400);
        let next = h.round_with_picture(turn + 1, page, None);
        assert!(has_start_turn(&next, turn + 1));
        next
    }

    fn dead_export(h: &mut Harness, turn: u64) {
        let id = h.machine.next_command;
        assert_eq!(act_commands(&h.text(turn, EXPORT)), [id]);
        h.result(id, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(turn + 1, browser_picture(turn + 1, "Window"), None);
    }

    fn refused_export(h: &mut Harness, turn: u64) {
        assert!(act_commands(&h.text(turn, EXPORT)).is_empty());
        assert_eq!(
            h.machine.steps.last().unwrap().result,
            StepResult::Rejected("picture_button".into())
        );
        if h.machine.reason.is_none() {
            let page = browser_picture(turn + 1, "Window");
            let next = h.round_with_picture(turn + 1, page, None);
            assert!(request_text(&next).contains("Do not click it again"));
        }
    }

    #[test]
    fn looking_at_another_page_allows_one_more_export_click_in_the_whole_task() {
        for (late, there, back) in [
            (false, "key ctrl+j", "key ctrl+w"),
            (true, "key ctrl+j", "key ctrl+w"),
            (false, "click 60 5", "click 20 5"),
        ] {
            let mut h = painted_page();
            // The second button must keep its own extra click.
            open_page(&mut h, 2, there, "Downloads", late);
            // A reacting click on Downloads makes only the next two returns idle.
            open_page(&mut h, 3, "click 20 5", "Window", late);
            dead_export(&mut h, 4);
            // The next try waits until the extra click has had its 2.5 seconds.
            assert!(act_commands(&h.text(5, EXPORT)).is_empty());
            assert!(h.machine.round.as_ref().unwrap().wait.is_some());
            h.tick(2500);
            h.round_with_picture(6, browser_picture(6, "Window"), None);
            assert_eq!(h.machine.click_wait.blocked, 0);
            for turn in [6, 9, 12] {
                refused_export(&mut h, turn);
                if turn < 12 {
                    open_page(&mut h, turn + 1, there, "Downloads", late);
                    open_page(&mut h, turn + 2, back, "Window", late);
                }
            }
            assert_eq!(
                h.machine.reason,
                Some(PauseReason::Stuck),
                "{there}, late: {late}"
            );
            let clicks = h
                .machine
                .steps
                .iter()
                .filter(|step| step.text.contains("Export") && step.result == StepResult::Ok);
            assert_eq!(clicks.count(), 2, "{there}, late: {late}");
        }
    }

    #[test]
    fn single_clicks_between_visits_to_another_tab_add_up() {
        let mut h = Harness::new(TaskSettings::default());
        h.input(Input::Start {
            text: "Export".into(),
        });
        h.round_with_picture(1, browser_picture(1, "Window"), None);
        dead_export(&mut h, 1);
        open_page(&mut h, 2, "click 60 5", "Downloads", false);
        h.tick(2000);
        open_page(&mut h, 3, "click 20 5", "Window", false);
        dead_export(&mut h, 4);
        // Two clicks on two visits: wait for the second one, then refuse.
        assert!(act_commands(&h.text(5, EXPORT)).is_empty());
        assert!(h.machine.round.as_ref().unwrap().wait.is_some());
        h.tick(2500);
        h.round_with_picture(6, browser_picture(6, "Window"), None);
        refused_export(&mut h, 6);
        // The next visit allows the third and last click.
        open_page(&mut h, 7, "click 60 5", "Downloads", false);
        open_page(&mut h, 8, "click 20 5", "Window", false);
        dead_export(&mut h, 9);
        h.tick(2500);
        refused_export(&mut h, 10);
        open_page(&mut h, 11, "click 60 5", "Downloads", false);
        open_page(&mut h, 12, "click 20 5", "Window", false);
        refused_export(&mut h, 13);
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    }

    #[test]
    fn unconfirmed_clicks_survive_a_reaction_before_the_new_title_arrives() {
        let mut h = browser_task("Export", browser_picture(1, "Window"));
        dead_export(&mut h, 1);
        open_page(&mut h, 2, "key ctrl+j", "Downloads", true);
        h.tick(2500);
        open_page(&mut h, 3, "key ctrl+w", "Window", true);
        dead_export(&mut h, 4);
        h.tick(2500);
        refused_export(&mut h, 5);
    }

    #[test]
    fn a_click_before_navigation_in_the_same_batch_counts_after_returning() {
        let mut h = browser_task("Export", browser_picture(1, "Window"));
        h.text(1, "click 120 80\nkey ctrl+j\nlook\n");
        h.result(1, ActionResult::Ok);
        assert_eq!(act_commands(&h.tick(120)), [2]);
        h.change_with_scene(2, h.now, 1.0, browser_picture(2, "Downloads").scene);
        h.result(2, ActionResult::Ok);
        h.tick(2500);
        h.round_with_picture(2, browser_picture(2, "Downloads"), None);
        open_page(&mut h, 2, "key ctrl+w", "Window", false);
        dead_export(&mut h, 3);
        h.tick(2500);
        refused_export(&mut h, 4);
    }

    #[test]
    fn a_right_click_does_not_spend_the_extra_left_click() {
        let mut h = painted_page();
        open_page(&mut h, 2, "key ctrl+j", "Downloads", false);
        open_page(&mut h, 3, "key ctrl+w", "Window", false);
        assert_eq!(act_commands(&h.text(4, "click 120 80 right\nlook\n")), [5]);
        h.result(5, ActionResult::Ok);
        h.tick(2500);
        h.round_with_picture(5, browser_picture(5, "Window"), None);
        assert_eq!(act_commands(&h.text(5, EXPORT)), [6]);
    }

    #[test]
    fn two_old_clicks_across_visits_also_block_double_clicks() {
        let mut h = browser_task("Export", browser_picture(1, "Window"));
        dead_export(&mut h, 1);
        open_page(&mut h, 2, "key ctrl+j", "Downloads", false);
        open_page(&mut h, 3, "key ctrl+w", "Window", false);
        dead_export(&mut h, 4);
        h.tick(2500);
        assert!(act_commands(&h.text(5, "click 120 80 double\n")).is_empty());
        assert_eq!(h.machine.click_wait.blocked, 1);
    }

    #[test]
    fn clicks_that_only_age_after_returning_get_no_free_try_until_the_next_visit() {
        let mut h = browser_task("Export", browser_picture(1, "Window"));
        dead_export(&mut h, 1);
        dead_export(&mut h, 2);
        open_page(&mut h, 3, "key ctrl+j", "Downloads", false);
        open_page(&mut h, 4, "key ctrl+w", "Window", false);
        h.text(5, "wait 3000\nlook\n");
        h.tick(3000);
        h.round_with_picture(6, browser_picture(6, "Window"), None);
        refused_export(&mut h, 6);
        open_page(&mut h, 7, "key ctrl+j", "Downloads", false);
        open_page(&mut h, 8, "key ctrl+w", "Window", false);
        dead_export(&mut h, 9);
    }

    #[test]
    fn a_different_patch_does_not_spend_the_old_buttons_extra_click() {
        let mut h = painted_page();
        open_page(&mut h, 2, "key ctrl+j", "Downloads", false);
        open_page(&mut h, 3, "key ctrl+w", "Window", false);
        // The white strip under 0,0 is gone. This is a different control.
        assert_eq!(act_commands(&h.text(4, "click 0 0\nlook\n")), [5]);
        h.result(5, ActionResult::Ok);
        h.tick(2500);
        let mut original = browser_picture(1, "Window");
        original.frame = 5;
        h.round_with_picture(5, original, None);
        assert_eq!(act_commands(&h.text(5, "click 0 0\n")), [6]);
    }

    #[test]
    fn the_eight_spot_limit_includes_pending_clicks() {
        let mut h = painted_page();
        // Scrolling ends the run, keeping the two confirmed locations.
        h.text(2, "scroll 100 80 down 1\nlook\n");
        h.change(2, h.now, false, 0.15);
        h.result(3, ActionResult::Ok);
        h.tick(400);
        let next = |frame| {
            let mut page = browser_picture(1, "Window");
            page.frame = frame;
            page
        };
        h.round_with_picture(3, next(2), None);
        for (turn, x) in (3..10).zip([28, 48, 68, 88, 108, 128, 148]) {
            let id = h.machine.next_command;
            assert_eq!(
                act_commands(&h.text(turn, &format!("click {x} 21\nlook\n"))),
                [id]
            );
            h.result(id, ActionResult::Ok);
            h.tick(400);
            h.round_with_picture(turn + 1, next(turn), None);
        }
        let wait = &h.machine.click_wait;
        assert_eq!(wait.places.len() + wait.spots.len(), MAX_SPOTS);
        assert!(!act_commands(&h.text(10, "click 0 0\n")).is_empty());
    }

    #[test]
    fn a_title_change_without_a_reaction_does_not_block_a_new_control() {
        let mut h = painted_page();
        h.text(2, "look\n");
        h.round_with_picture(3, browser_picture(3, "Login"), None);
        assert_eq!(act_commands(&h.text(3, "click 120 80\nlook\n")), [3]);
        h.result(3, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(4, browser_picture(4, "Login"), None);
        assert_eq!(act_commands(&h.text(4, "click 120 80 double\n")), [4]);
    }

    #[test]
    fn an_old_notice_cannot_confirm_a_single_click_on_another_page() {
        let mut h = browser_task("Export", browser_picture(1, "Window"));
        dead_export(&mut h, 1);
        open_page(&mut h, 2, "key ctrl+j", "Downloads", false);
        h.text(3, "click 120 80\nclick 120 80\nlook\n");
        h.result(3, ActionResult::Ok);
        h.tick(120);
        h.result(4, ActionResult::Ok);
        h.tick(2500);
        // The title changes without a reported reaction to those clicks.
        h.round_with_picture(4, browser_picture(4, "Window"), None);
        assert!(h.machine.click_wait.spots.is_empty());
        assert_eq!(h.machine.click_wait.places.len(), 1);
    }

    #[test]
    fn a_tab_change_after_a_wait_in_the_same_batch_keeps_the_old_button() {
        let mut h = painted_page();
        h.text(2, "key ctrl+j\nwait 100\nlook\n");
        h.change(2, h.now, false, 0.1);
        h.result(3, ActionResult::Ok);
        h.tick(120);
        h.tick(400);
        h.round_with_picture(3, browser_picture(3, "Downloads"), None);
        open_page(&mut h, 3, "key ctrl+w", "Window", false);
        dead_export(&mut h, 4);
        h.tick(2500);
        refused_export(&mut h, 5);
    }

    #[test]
    fn a_correction_allows_clicking_a_previously_blocked_button() {
        let mut h = painted_page();
        refused_export(&mut h, 2);
        h.input(Input::Say {
            text: "I signed in. Try Export again.".into(),
        });
        h.round_with_picture(4, browser_picture(4, "Window"), None);
        assert_eq!(act_commands(&h.text(4, EXPORT)), [3]);
        assert_eq!(h.machine.click_wait.blocked, 0);
    }

    #[test]
    fn a_button_enabled_on_another_page_works_and_is_forgotten() {
        for title in ["Window", "Saved"] {
            let mut h = painted_page();
            open_page(&mut h, 2, "click 60 5", "Sign in", false);
            open_page(&mut h, 3, "click 20 5", "Window", false);
            open_page(&mut h, 4, "click 120 80 \"Export\"", title, false);
            if title == "Saved" {
                open_page(&mut h, 5, "key alt+left", "Window", false);
            }
            assert!(h.machine.click_wait.spots.is_empty(), "{title}");
            assert!(h.machine.click_wait.parked.is_empty(), "{title}");
        }
    }

    #[test]
    fn a_slow_link_clicked_twice_works_again_after_coming_back() {
        let mut h = Harness::new(TaskSettings::default());
        h.input(Input::Start {
            text: "Open".into(),
        });
        h.round_with_picture(1, browser_picture(1, "Window"), None);
        dead_export(&mut h, 1);
        dead_export(&mut h, 2);
        h.text(3, "wait 3000\nlook\n");
        h.tick(2900);
        h.change_with_scene(4, h.now, 1.0, browser_picture(4, "Report").scene);
        h.tick(400);
        h.round_with_picture(4, browser_picture(4, "Report"), None);
        open_page(&mut h, 4, "key alt+left", "Window", false);
        for turn in 5..=6 {
            dead_export(&mut h, turn);
            h.tick(2500);
        }
    }

    #[test]
    fn a_changed_picture_after_coming_back_is_a_new_spot() {
        let mut h = painted_page();
        open_page(&mut h, 2, "click 60 5", "Sign in", false);
        // The white strip around the other confirmed spot is gone.
        open_page(&mut h, 3, "click 20 5", "Window", false);
        for turn in 4..=5 {
            let id = h.machine.next_command;
            assert_eq!(act_commands(&h.text(turn, "click 0 0\nlook\n")), [id]);
            h.result(id, ActionResult::Ok);
            h.tick(2500);
            h.round_with_picture(turn + 1, browser_picture(turn + 1, "Window"), None);
        }
    }

    #[test]
    fn the_fifth_title_with_dead_clicks_evicts_the_oldest() {
        let mut h = painted_page();
        for (n, title) in ["B", "C", "D", "E", "F"].iter().enumerate() {
            let turn = 2 + 2 * n as u64;
            open_page(&mut h, turn, "key ctrl+tab", title, false);
            let id = h.machine.next_command;
            assert_eq!(act_commands(&h.text(turn + 1, EXPORT)), [id]);
            h.result(id, ActionResult::Ok);
            h.tick(400);
            h.round_with_picture(turn + 2, browser_picture(turn + 2, title), None);
        }
        let titles: Vec<_> = h.machine.click_wait.parked.iter().collect();
        let titles: Vec<_> = titles.iter().map(|p| p.title.as_deref().unwrap()).collect();
        assert_eq!(titles, ["B", "C", "D", "E"]);
    }

    #[test]
    fn closing_and_starting_the_application_forgets_its_button() {
        let mut h = Harness::apps();
        h.start_task();
        h.input(Input::AppStarted {
            id: "editor".into(),
            generation: "started".into(),
        });
        switch_to(&mut h, 1, "Editor", browser_picture(1, "Window"));
        confirm_buttons(&mut h, 2, "120 80", "120 80");
        h.text(3, "close Editor\n");
        h.input(returning_for_close(h.machine.run_epoch));
        h.input(Input::Closed {
            epoch: h.machine.run_epoch,
            result: Ok("editor".into()),
        });
        assert!(h.machine.click_wait.parked.is_empty());
        h.start_round(4, 1);
        h.text(4, "start Editor\n");
        h.input(Input::AppStarted {
            id: "editor".into(),
            generation: "new".into(),
        });
        h.input(connected(h.machine.run_epoch, "Editor", true));
        h.round_with_picture(5, browser_picture(1, "Window"), None);
        assert_eq!(act_commands(&h.text(5, EXPORT)), [3]);
    }

    #[test]
    fn the_fifth_app_with_confirmed_spots_evicts_the_oldest() {
        let mut h = Harness::apps();
        h.start_task();
        for turn in [1, 3, 5, 7, 9] {
            switch_to(
                &mut h,
                turn,
                &format!("App {turn}"),
                browser_picture(1, "Window"),
            );
            confirm_buttons(&mut h, turn + 1, "120 80", "120 80");
        }
        assert_eq!(h.machine.click_wait.parked.len(), 3);
        switch_to(&mut h, 11, "App 1", browser_picture(1, "Window"));
        assert_eq!(act_commands(&h.text(12, EXPORT)), [11]);
    }

    #[test]
    fn two_apps_with_identical_pictures_keep_separate_buttons() {
        let mut h = Harness::apps();
        h.start_task();
        switch_to(&mut h, 1, "Chrome", browser_picture(1, "Window"));
        confirm_buttons(&mut h, 2, "120 80", "120 80");
        switch_to(&mut h, 3, "Editor", browser_picture(1, "Window"));
        confirm_buttons(&mut h, 4, "0 0", "0 0");
        for (turn, app, allowed, blocked) in [
            (5, "Chrome", "0 0", "120 80"),
            (7, "Editor", "120 80", "0 0"),
        ] {
            switch_to(&mut h, turn, app, browser_picture(1, "Window"));
            let batch = format!("click {allowed}\nclick {blocked}\nlook\n");
            let id = h.machine.next_command;
            assert_eq!(act_commands(&h.text(turn + 1, &batch)), [id]);
            h.result(id, ActionResult::Ok);
            assert!(act_commands(&h.tick(120)).is_empty());
            h.tick(400);
            assert_eq!(
                h.machine.steps.last().unwrap().result,
                StepResult::Rejected("picture_button".into())
            );
            h.round_with_picture(turn + 2, browser_picture(1, "Window"), None);
        }
    }

    #[test]
    fn reacting_in_another_app_resets_the_block_count_but_keeps_the_button() {
        let mut h = painted_page();
        h.text(2, EXPORT);
        assert_eq!(h.machine.click_wait.blocked, 1);
        h.round_with_picture(3, browser_picture(1, "Window"), None);
        switch_to(&mut h, 3, "Editor", picture(1));
        assert_eq!(h.machine.click_wait.blocked, 1);
        h.text(4, "type \"x\"\nlook\n");
        h.change(2, h.now, false, 0.1);
        h.result(3, ActionResult::Ok);
        h.tick(400);
        h.start_round(5, 2);
        assert_eq!(h.machine.click_wait.blocked, 0);
        switch_to(&mut h, 5, "Mail", browser_picture(1, "Window"));
        assert!(act_commands(&h.text(6, EXPORT)).is_empty());
        assert_eq!(h.machine.click_wait.blocked, 1);
    }

    #[test]
    fn an_input_that_could_enable_a_button_forgets_it_even_in_the_same_batch() {
        for line in [
            "key enter",
            "type \"x\"",
            "click 55 45",
            "drag 120 80 50 30",
        ] {
            let mut h = painted_page();
            let actions = h.text(2, &format!("{line}\nclick 120 80\nlook\n"));
            assert_eq!(act_commands(&actions), [3], "{line}");
            // Even a single newly filled cell can enable the button.
            h.change(2, h.now, true, 0.001);
            let mut effects = h.result(3, ActionResult::Ok);
            effects.extend(h.tick(120));
            assert_eq!(act_commands(&effects), [4], "{line}");
            assert!(h.machine.click_wait.spots.is_empty());
        }
    }

    #[test]
    fn replacing_the_tab_forgets_a_button_even_if_the_page_looks_the_same() {
        let mut h = painted_page();
        assert_eq!(act_commands(&h.reply(2, "replacetab\n")), [3]);
        h.result(3, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(3, browser_picture(1, "Window"), None);
        assert_eq!(act_commands(&h.text(3, EXPORT)), [4]);
    }

    #[test]
    fn a_four_second_reaction_while_the_model_replies_allows_the_same_button_again() {
        for scroll in [false, true] {
            let mut h = painted_page();
            let reaction_at = h.now + Duration::from_millis(1500);
            if scroll {
                h.text(2, "scroll 100 80 down 1\nlook\n");
                h.result(3, ActionResult::Ok);
                h.tick(400);
                h.round_with_picture(3, browser_picture(1, "Window"), None);
            }
            assert!(!h.machine.click_wait.spots.is_empty());
            h.now = reaction_at;
            h.change(2, h.now, true, 0.001);
            h.tick(1);
            let turn = if scroll { 3 } else { 2 };
            assert_eq!(act_commands(&h.text(turn, "click 120 80\n")), [turn + 1]);
            assert_eq!(h.machine.repetition.ineffective_clicks, 0);
            assert!(h.machine.click_wait.spots.is_empty());
        }
    }

    #[test]
    fn a_note_after_a_click_is_kept_when_the_page_changes() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100\nnote \"May 7124\"\nkey enter\nlook\n");
        h.change(2, h.now, false, 0.5);
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let text = request_text(&h.start_round(2, 2));
        assert!(text.contains("key enter -> skipped"));
        assert!(text.contains("May 7124"));
    }

    #[test]
    fn empty_space_is_not_remembered() {
        let mut h = Harness::apps();
        h.input(Input::Start {
            text: "Export".into(),
        });
        h.round_with_picture(1, browser_picture(2, "Window"), None);
        h.text(1, "click 40 60\nclick 120 80\nlook\n");
        h.result(1, ActionResult::Ok);
        h.tick(120);
        h.result(2, ActionResult::Ok);
        h.tick(2500);
        let next = h.round_with_picture(2, browser_picture(2, "Window"), None);
        assert_firm_notice(&next, 2);
        // An empty text field could be there after a scroll.
        assert_eq!(h.machine.click_wait.spots.len(), 1);
        assert_eq!(act_commands(&h.text(2, "click 40 60\n")), [3]);
    }

    #[test]
    fn an_unreadable_picture_never_blocks_a_click() {
        let mut h = painted_page();
        h.text(2, "look\n");
        let mut page = browser_picture(1, "Window");
        page.jpeg = Arc::from([]);
        h.round_with_picture(3, page, None);
        assert_eq!(act_commands(&h.text(3, "click 120 80\n")), [3]);
    }

    #[test]
    fn only_plain_left_clicks_without_an_interactive_cursor_are_blocked() {
        for line in [
            "click 120 80 double ctrl",
            "click 120 80 triple",
            "click 120 80 right",
            "click 120 80 middle",
            "click 120 80 ctrl",
            "drag 120 80 60 40",
        ] {
            let mut h = painted_page();
            assert_eq!(
                act_commands(&h.text(2, &format!("{line}\n"))),
                [3],
                "{line}"
            );
        }
        for shape in [
            "zoom-in",
            "zoom-out",
            "pointer",
            "text",
            "grab",
            "ns-resize",
        ] {
            let mut h = painted_page();
            h.input(Input::Port(AgentPortEvent::Changed(ObserverUpdate {
                frame: 1,
                scene: cursor(shape),
                ..ObserverUpdate::default()
            })));
            assert_eq!(act_commands(&h.text(2, "click 120 80\n")), [3], "{shape}");
        }
    }

    #[test]
    fn three_blocks_without_progress_pause_even_with_looks_waits_and_notes() {
        let mut h = painted_page();
        for turn in [2, 4, 6] {
            let effects = h.text(turn, "click 120 80\nlook\n");
            assert!(act_commands(&effects).is_empty());
            if turn < 6 {
                assert_firm_notice(
                    &h.round_with_picture(turn + 1, browser_picture(1, "Window"), None),
                    2,
                );
                h.text(turn + 1, "note \"export\"\nwait 100\nlook\n");
                h.tick(100);
                h.round_with_picture(turn + 2, browser_picture(1, "Window"), None);
            }
        }
        assert_eq!(h.machine.repetition.ineffective, 5);
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
        assert_eq!(
            h.machine.detail.as_deref(),
            Some("the button is only in a picture")
        );
    }

    #[test]
    fn waiting_after_dead_clicks_keeps_the_firm_notice_on_looks_and_further_clicks() {
        let mut h = Harness::new(TaskSettings::default());
        two_dead_clicks(&mut h);
        let text = request_text(&h.start_round(2, 1));
        assert_eq!(h.machine.repetition.ineffective_clicks, 2);
        assert_eq!(
            text.matches("Your last 2 clicks changed nothing.").count(),
            1
        );
        assert!(text.contains("reply wait 3000 then look"));
        h.text(2, "wait 3000\nlook\n");
        h.tick(3000);
        assert_firm_notice(&h.start_round(3, 1), 2);
        h.text(3, "look\n");
        assert_firm_notice(&h.start_round(4, 1), 2);
        h.text(4, "click 700 100\nlook\n");
        h.result(3, ActionResult::Ok);
        h.tick(400);
        assert_firm_notice(&h.start_round(5, 1), 3);
    }

    #[test]
    fn the_wait_runs_from_the_click_result_to_the_request_picture() {
        let mut h = Harness::new(TaskSettings::default());
        two_dead_clicks(&mut h);
        h.tick(2099);
        assert!(request_text(&h.start_round(2, 1)).contains("reply wait 3000 then look"));
        h.text(2, "look\n");
        h.tick(1);
        assert_firm_notice(&h.start_round(3, 1), 2);
    }

    #[test]
    fn a_minute_paused_between_clicks_does_not_count_as_waiting_after_them() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        click_cycle(&mut h, 1, 1, 1, 1);
        h.input(Input::Pause);
        h.tick(60_000);
        h.input(Input::Resume);
        click_cycle(&mut h, 3, 2, 2, 1);
        let text = request_text(&h.start_round(4, 1));
        assert!(text.contains("Your last 2 clicks changed nothing."));
        assert!(!text.contains("You waited"));
    }

    fn interrupt_reply(h: &mut Harness, turn: u64) {
        h.input(Input::Engine {
            epoch: h.machine.run_epoch,
            turn,
            event: EngineEvent::Failed(EngineError {
                kind: EngineErrorKind::Interrupted,
                message: "stream interrupted".into(),
                status: None,
            }),
            timing: TurnTiming::default(),
        });
    }

    #[test]
    fn a_retry_after_waiting_does_not_repeat_the_suggestion_to_wait() {
        let mut h = Harness::new(TaskSettings::default());
        two_dead_clicks(&mut h);
        h.start_round(2, 1);
        h.text(2, "wait 3000\n");
        interrupt_reply(&mut h, 2);
        h.tick(3000);
        assert_firm_notice(&h.start_round(3, 1), 2);
    }

    #[test]
    fn a_magnifier_takes_priority_but_does_not_follow_another_click_on_retry() {
        let mut h = Harness::new(TaskSettings::default());
        two_dead_clicks(&mut h);
        h.tick(2100);
        assert_firm_notice(&h.start_round(2, 1), 2);
        h.text(2, "click 500 100\nlook\n");
        h.change_with_scene(2, h.now, 0.1, cursor("zoom-in"));
        h.result(3, ActionResult::Ok);
        h.tick(400);
        let text = request_text(&h.start_round(3, 2));
        assert_eq!(text.matches(MAGNIFIER_NOTICE).count(), 1);
        assert!(!text.contains("only painted"));
        h.text(3, "click 700 100\n");
        h.result(4, ActionResult::Ok);
        interrupt_reply(&mut h, 3);
        h.tick(400);
        assert_firm_notice(&h.start_round(4, 2), 4);
    }

    #[test]
    fn the_firm_notice_accompanies_notes_and_the_completion_check() {
        let mut h = Harness::new(TaskSettings::default());
        two_dead_clicks(&mut h);
        h.tick(2100);
        let mut other = scene();
        other.window_count += 1;
        assert_firm_notice(&h.round_with_scene(2, 1, other), 2);
        h.text(2, "note \"March report\"\n");
        h.text_done(2, false);
        assert_firm_notice(&h.start_round(3, 1), 2);
        h.text(3, "done \"It is a picture.\"\n");
        let check = h.start_round(4, 1);
        assert!(request_text(&check).contains("Before the user gets this answer"));
        assert_firm_notice(&check, 2);
    }

    #[test]
    fn a_reaction_during_the_wait_ends_the_click_run_even_for_one_cell() {
        for small in [true, false] {
            let mut h = Harness::new(TaskSettings::default());
            two_dead_clicks(&mut h);
            h.start_round(2, 1);
            h.text(2, "wait 3000\nlook\n");
            h.tick(1000);
            h.change(2, h.now, small, if small { 0.001 } else { 0.1 });
            h.tick(2000);
            let next = h.start_round(3, 2);
            assert!(has_start_turn(&next, 3));
            assert!(!request_text(&next).contains("only painted"));
            assert_eq!(h.machine.repetition.ineffective_clicks, 0);
            assert_eq!(h.machine.repetition.count, if small { 1 } else { 0 });
            assert_eq!(h.machine.repetition.ineffective, if small { 2 } else { 0 });
        }
    }

    #[test]
    fn pauses_during_the_wait_only_count_running_time() {
        for interrupt in [
            Input::Pause,
            Input::Port(AgentPortEvent::Closed),
            Input::Port(AgentPortEvent::Preempted {
                lease: LEASE,
                command: None,
                escape: false,
            }),
        ] {
            let mut h = Harness::new(TaskSettings::default());
            two_dead_clicks(&mut h);
            h.start_round(2, 1);
            h.text(2, "wait 3000\nlook\n");
            h.tick(1000);
            h.input(interrupt);
            assert_eq!(h.machine.state, TaskState::Paused);
            h.tick(60_000);
            h.input(Input::Resume);
            let next = h.start_round(3, 1);
            assert!(has_start_turn(&next, 3));
            assert!(request_text(&next).contains("reply wait 3000 then look"));
            h.tick(1100);
            h.text(3, "look\n");
            assert_firm_notice(&h.start_round(4, 1), 2);
        }
    }

    #[test]
    fn restarting_does_not_restore_the_wait_or_the_firm_notice() {
        let mut h = Harness::new(TaskSettings::default());
        two_dead_clicks(&mut h);
        h.tick(2100);
        assert_firm_notice(&h.start_round(2, 1), 2);
        let mut record = h.machine.record(h.now);
        record.restart();
        h.machine = TaskMachine::restore(record, TaskSettings::default(), false, h.now, 0).unwrap();
        h.input(Input::Resume);
        let text = request_text(&h.start_round(3, 1));
        assert!(text.contains(RESTART_NOTICE) && !text.contains("only painted"));
        h.text(3, "click 700 100\nlook\n");
        h.result(3, ActionResult::Ok);
        h.tick(400);
        assert!(request_text(&h.start_round(4, 1)).contains("Your last 3 clicks changed nothing."));
    }

    #[test]
    fn successful_non_click_inputs_and_app_commands_end_the_click_run() {
        for line in [
            "key enter",
            "type \"x\"",
            "scroll 500 500 down 1",
            "move 50 50",
            "drag 100 100 200 200",
            "switch Mail",
            "start Mail",
        ] {
            let mut h = Harness::apps();
            two_dead_clicks(&mut h);
            h.tick(2100);
            assert_firm_notice(&h.start_round(2, 1), 2);
            h.text(2, &format!("{line}\nlook\n"));
            if line.ends_with("Mail") {
                h.input(Input::Retargeted {
                    epoch: h.machine.run_epoch,
                    result: Ok(None),
                });
            } else {
                h.change(2, h.now, true, 0.001);
                h.result(3, ActionResult::Ok);
                h.tick(400);
            }
            assert_eq!(h.machine.repetition.ineffective_clicks, 0, "{line}");
            let next = h.start_round(3, 1);
            assert!(has_start_turn(&next, 3), "{line}");
            assert!(!request_text(&next).contains("only painted"), "{line}");
        }
    }

    #[test]
    fn interactive_cursors_keep_the_ordinary_repetition_warnings() {
        for shape in [
            "pointer",
            "text",
            "grab",
            "ew-resize",
            "nwse-resize",
            "row-resize",
            "col-resize",
        ] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            for turn in 1..=4 {
                h.text(turn, "click 100 100\nlook\n");
                h.input(Input::Port(AgentPortEvent::Changed(ObserverUpdate {
                    frame: 1,
                    scene: cursor(shape),
                    ..ObserverUpdate::default()
                })));
                h.result(turn, ActionResult::Ok);
                h.tick(if turn == 4 { 2500 } else { 400 });
                let text = request_text(&h.start_round(turn + 1, 1));
                assert!(!text.contains("only painted"), "{shape}");
                assert_eq!(text.contains("no visible effect three times"), turn == 3);
                assert_eq!(text.contains("actions changed nothing"), turn == 4);
            }
            h.text(5, "wait 3000\nlook\n");
            h.tick(3000);
            let next = h.round_with_scene(6, 1, cursor(shape));
            assert!(has_start_turn(&next, 6));
            assert!(!request_text(&next).contains("only painted"), "{shape}");
        }
    }

    #[test]
    fn repeated_ineffective_action_warns_raises_effort_then_pauses() {
        let settings = TaskSettings {
            effort: Some("low".into()),
            ..TaskSettings::default()
        };
        let mut h = Harness::new(settings);
        h.start_task();
        click_cycle(&mut h, 1, 1, 1, 1);
        click_cycle(&mut h, 2, 2, 2, 2);
        click_cycle(&mut h, 3, 3, 3, 3);
        assert_eq!(h.machine.effort_override.as_deref(), Some("medium"));

        let effects = h.start_round(4, 4);
        let text = request_text(&effects);
        assert!(text.contains("Your last 3 clicks changed nothing."));
        assert!(!text.contains("no visible effect three times"));
        let effort = effects.iter().find_map(|effect| match effect {
            Effect::StartTurn { request, .. } => request.effort.as_deref(),
            _ => None,
        });
        assert_eq!(effort, Some("medium"));
        h.text(4, "click 100 100 \"same\"\n");
        h.text_done(4, false);
        h.result(4, ActionResult::Ok);
        h.tick(400);
        click_cycle(&mut h, 5, 5, 5, 5);
        assert_eq!(h.machine.state, TaskState::Paused);
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    }

    #[test]
    fn a_reply_ending_while_the_picture_settles_counts_its_usage_once() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100 \"tab\"\nlook\n");
        h.text_done(1, false);
        h.result(1, ActionResult::Ok);
        h.tick(120);
        assert_eq!(h.machine.phase, Phase::Settling);
        h.ended(1, 1559, 12);
        h.ended(1, 1559, 12);
        assert_eq!(h.machine.usage.input, Some(1559));
        h.tick(400);
        assert!(h.machine.usage_drains.is_empty());
        h.start_round(2, 2);
        assert_eq!(h.machine.phase, Phase::Round);
        assert_eq!(h.machine.usage.input, Some(1559));
    }

    #[test]
    fn a_plain_text_answer_is_told_to_use_done() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "PN-402, Kite, 4\n");
        h.text_done(1, false);
        assert!(request_text(&h.start_round(2, 2)).contains(NO_COMMAND_NOTICE));
        h.text(2, "done \"PN-402, Kite, 4\"\n");
        h.text_done(2, false);
        assert_eq!(h.machine.state, TaskState::Done);
    }

    #[test]
    fn first_visit_reminds_on_each_offer_but_not_the_start_page_or_a_return() {
        let mut h = Harness::new(TaskSettings::default());
        h.input(Input::Start {
            text: "Compare prices at three shops".into(),
        });
        let start = h.round_with_picture(1, browser_picture(1, START_PAGE), None);
        assert!(has_start_turn(&start, 1));
        assert!(!request_text(&start).contains(FIRST_VISIT_NOTICE));

        let maple = "Maple - Google Chrome";
        let cedar = "Cedar - Google Chrome";
        let birch = "Birch - Google Chrome";
        let first = open_page(&mut h, 1, "click 40 80", maple, false);
        assert_picture_reminder(&first, FIRST_VISIT_NOTICE);
        let second = open_page(&mut h, 2, "note \"Maple 12\"\nclick 80 80", cedar, true);
        assert_picture_reminder(&second, FIRST_VISIT_NOTICE);
        let third = open_page(&mut h, 3, "note \"Cedar 15\"\nclick 120 80", birch, false);
        assert_picture_reminder(&third, FIRST_VISIT_NOTICE);

        let noted = request_text(&open_page(&mut h, 4, "key ctrl+2", maple, false));
        assert!(!noted.contains(FIRST_VISIT_NOTICE) && !noted.contains(REVISIT_NOTICE));
        let back = request_text(&open_page(&mut h, 5, "key ctrl+4", birch, false));
        assert_eq!(back.matches(REVISIT_NOTICE).count(), 1);
        assert!(!back.contains(FIRST_VISIT_NOTICE));
    }

    #[test]
    fn first_visit_skips_blank_image_and_loading_tabs_until_a_real_title() {
        for title in [
            None,
            Some(" "),
            Some("New Tab - Google Chrome"),
            Some(REPORT),
            Some(UNTITLED),
            Some("about:blank - Chromium"),
            Some("无标题 — Mozilla Firefox"),
            Some("未命名 - Google Chrome"),
        ] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            h.text(1, "look\n");
            let tab = SceneState {
                focused_window_title: title.map(String::from),
                ..scene()
            };
            let loading = h.round_with_scene(2, 2, tab);
            assert!(has_start_turn(&loading, 2));
            assert!(
                !request_text(&loading).contains(FIRST_VISIT_NOTICE),
                "{title:?}"
            );
            h.text(2, "look\n");
            let loaded = h.round_with_picture(3, browser_picture(3, GUIDE), None);
            assert_picture_reminder(&loaded, FIRST_VISIT_NOTICE);
        }
    }

    #[test]
    fn first_visit_repeats_on_retry_but_not_when_the_unread_count_changes() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "look\n");
        let inbox = "(1) Inbox - Chromium";
        let first = h.round_with_picture(2, browser_picture(2, inbox), None);
        assert_picture_reminder(&first, FIRST_VISIT_NOTICE);
        let next = browser_picture(3, inbox);
        assert!(has_cancel(
            &h.change_with_scene(3, h.now, 0.4, next.scene.clone()),
            2
        ));
        h.tick(80);
        let retry = h.round_with_picture(2, next, None);
        assert_picture_reminder(&retry, FIRST_VISIT_NOTICE);
        h.text(3, "look\n");
        let same = h.round_with_picture(3, browser_picture(4, "(99+) Inbox - Chromium"), None);
        assert!(has_start_turn(&same, 4));
        let text = request_text(&same);
        assert!(!text.contains(FIRST_VISIT_NOTICE) && !text.contains(REVISIT_NOTICE));
    }

    #[test]
    fn first_visit_to_an_app_yields_to_the_switching_reminder() {
        for (command, starting) in [("switch Editor\n", false), ("start Editor\n", true)] {
            let mut h = Harness::apps();
            h.start_task();
            h.text(1, command);
            h.input(connected(h.machine.run_epoch, "Editor", starting));
            assert_picture_reminder(&h.start_round(2, 1), FIRST_VISIT_NOTICE);
            connect_switch(&mut h, 2, "switch Browser\n", "Browser");
            let next = request_text(&h.start_round(3, 1));
            assert!(next.contains(SWITCHING_NOTICE));
            assert!(!next.contains(FIRST_VISIT_NOTICE));
        }
    }

    #[test]
    fn first_visit_during_the_done_check_and_cleanup_does_not_ask_for_notes() {
        let mut h = browser_task("Read the guide", browser_picture(1, START_PAGE));
        open_page(&mut h, 1, "key ctrl+2", GUIDE, false);
        h.text(2, "done \"30\"\n");
        let check = request_text(&h.round_with_picture(3, browser_picture(3, "Maple"), None));
        assert!(check.contains("Before the user gets this answer, clean up"));
        assert!(!check.contains(FIRST_VISIT_NOTICE));
        let next = request_text(&open_page(&mut h, 3, "key ctrl+w", "Cedar", false));
        assert!(next.contains("Your answer \"30\" is kept"));
        assert!(!next.contains(FIRST_VISIT_NOTICE));
    }

    #[test]
    fn revisiting_birch_reminds_once_until_a_new_note_is_written() {
        let birch = "Birch - Google Chrome";
        let mut h = browser_task("Compare three shops", browser_picture(1, "Maple"));
        open_page(&mut h, 1, "note \"Maple 12\"\nkey ctrl+2", "Cedar", false);
        let first = open_page(&mut h, 2, "note \"Cedar 15\"\nkey ctrl+3", birch, false);
        assert!(!request_text(&first).contains(REVISIT_NOTICE));
        open_page(&mut h, 3, "key ctrl+w", "Shops", false);
        let back = request_text(&open_page(&mut h, 4, "click 80 80", birch, true));
        assert!(back.contains("Remembered notes:\n- Maple 12\n- Cedar 15"));
        assert_eq!(back.matches(REVISIT_NOTICE).count(), 1);
        assert_eq!(h.machine.steps.len(), 4);

        h.text(5, "look\n");
        let same = h.round_with_picture(6, browser_picture(6, birch), None);
        assert!(!request_text(&same).contains(REVISIT_NOTICE));
        open_page(&mut h, 6, "note \"Birch 10\"\nkey ctrl+w", "Shops", false);
        let again = request_text(&open_page(&mut h, 7, "key ctrl+shift+t", birch, false));
        assert!(again.contains("Birch 10"));
        assert!(!again.contains(REVISIT_NOTICE));
        let maple = open_page(&mut h, 8, "key ctrl+1", "Maple", false);
        assert!(!request_text(&maple).contains(REVISIT_NOTICE));
    }

    #[test]
    fn repeating_an_old_note_does_not_count_and_new_user_text_forgets_visits() {
        let mut h = browser_task("Compare prices", browser_picture(1, "Maple"));
        open_page(&mut h, 1, "note \"Maple 12\"\nkey ctrl+2", "Birch", false);
        open_page(&mut h, 2, "note \"price 12\"\nkey ctrl+1", "Maple", false);
        let back = open_page(&mut h, 3, "click 80 80", "Birch", false);
        assert!(request_text(&back).contains(REVISIT_NOTICE));
        open_page(&mut h, 4, "key ctrl+w", "Shops", false);
        h.input(Input::Say {
            text: "Check delivery times instead".into(),
        });
        let reset = h.round_with_picture(6, browser_picture(6, "Birch"), None);
        assert!(request_text(&reset).contains("Check delivery times instead"));
        assert!(!request_text(&reset).contains(REVISIT_NOTICE));
    }

    #[test]
    fn unread_counts_do_not_split_a_visit_or_hide_a_return() {
        let inbox = |frame, count| browser_picture(frame, &format!("({count}) Inbox - Chromium"));
        let mut h = browser_task("Read mail", inbox(1, "1"));
        h.text(1, "look\n");
        let same = h.round_with_picture(2, inbox(2, "2"), None);
        assert!(!request_text(&same).contains(REVISIT_NOTICE));
        // The observer saw us leave, even though no picture of the other page was sent.
        h.change_with_scene(3, h.now, 0.01, scene());
        h.text(2, "look\n");
        let back = h.round_with_picture(3, inbox(4, "99+"), None);
        assert!(request_text(&back).contains(REVISIT_NOTICE));
    }

    fn unanswered_revisit() -> Harness {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "look\n");
        h.round_with_picture(2, browser_picture(2, "Other"), None);
        h.text(2, "look\n");
        let back = h.start_round(3, 3);
        assert_eq!(request_text(&back).matches(REVISIT_NOTICE).count(), 1);
        h
    }

    #[test]
    fn revisit_notice_survives_a_picture_change_before_text() {
        let mut h = unanswered_revisit();
        assert!(has_cancel(&h.change(4, h.now, false, 0.4), 3));
        h.tick(80);
        let restarted = h.start_round(3, 4);
        assert_eq!(request_text(&restarted).matches(REVISIT_NOTICE).count(), 1);

        h.text(4, "look\n");
        let next = h.start_round(4, 5);
        assert!(has_start_turn(&next, 5));
        assert!(!request_text(&next).contains(REVISIT_NOTICE));
    }

    #[test]
    fn revisit_notice_survives_an_engine_failure_before_text() {
        let mut h = unanswered_revisit();
        interrupt_reply(&mut h, 3);
        let retry = h.start_round(4, 3);
        assert_eq!(request_text(&retry).matches(REVISIT_NOTICE).count(), 1);

        h.text(4, "look\n");
        let next = h.start_round(5, 4);
        assert!(has_start_turn(&next, 5));
        assert!(!request_text(&next).contains(REVISIT_NOTICE));
    }

    #[test]
    fn an_older_picture_does_not_use_the_next_visits_reminder() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "look\n");
        h.round_with_picture(2, browser_picture(2, "Other"), None);
        h.text(2, "look\n");
        // The observer has already seen the return while frame 3 is still in flight.
        h.change_with_scene(4, h.now, 0.01, scene());
        let old = h.round_with_picture(3, browser_picture(3, "Other"), None);
        assert!(!request_text(&old).contains(REVISIT_NOTICE));
        h.text(3, "look\n");
        assert!(request_text(&h.start_round(4, 4)).contains(REVISIT_NOTICE));
    }

    #[test]
    fn an_unanswered_picture_does_not_count_and_notes_follow_the_pictured_window() {
        let mut h = Harness::new(TaskSettings::default());
        let other = SceneState {
            focused_window_key: Some(uuid::Uuid::from_u128(11)),
            ..scene()
        };
        h.start_task();
        interrupt_reply(&mut h, 1);
        h.round_with_scene(2, 2, other.clone());
        h.text(2, "look\n");
        let first = h.start_round(3, 3);
        assert!(!request_text(&first).contains(REVISIT_NOTICE));

        // The focus changes before the reply to picture 3 arrives.
        h.change_with_scene(4, h.now, 0.01, other.clone());
        h.text(3, "note \"price 12\"\nlook\n");
        let back = h.round_with_scene(4, 4, other);
        assert!(request_text(&back).contains(REVISIT_NOTICE));
        h.text(4, "look\n");
        let noted = h.start_round(5, 5);
        assert!(request_text(&noted).contains("price 12"));
        assert!(!request_text(&noted).contains(REVISIT_NOTICE));
    }

    #[test]
    fn blank_tabs_and_missing_titles_end_a_visit_but_are_not_pages() {
        for title in [
            None,
            Some(""),
            Some("New Tab - Google Chrome"),
            Some("新标签页 - Chromium"),
        ] {
            let blank = SceneState {
                focused_window_title: title.map(String::from),
                ..scene()
            };
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            h.text(1, "look\n");
            h.round_with_scene(2, 2, blank.clone());
            h.text(2, "  \n");
            assert_eq!(h.machine.click_wait.visits.first_frame, Some(2));
            h.text(2, "note \"check prices\"\nlook\n");
            assert_eq!(h.machine.click_wait.visits.first_frame, None);
            assert!(request_text(&h.start_round(3, 3)).contains(REVISIT_NOTICE));
            h.text(3, "look\n");
            let again = h.round_with_scene(4, 4, blank);
            assert!(has_start_turn(&again, 4));
            assert!(!request_text(&again).contains(REVISIT_NOTICE));
        }
    }

    #[test]
    fn only_the_sixteen_most_recent_pages_can_trigger_a_revisit_notice() {
        let mut h = Harness::new(TaskSettings::default());
        h.input(Input::Start {
            text: "Compare".into(),
        });
        let page = |number| SceneState {
            focused_window_title: Some(format!("Shop {number}")),
            ..scene()
        };
        for round in 1..=17 {
            h.round_with_scene(round, round, page(round));
            h.text(round, "look\n");
        }
        let second = h.round_with_scene(18, 18, page(2));
        assert!(request_text(&second).contains(REVISIT_NOTICE));
        h.text(18, "look\n");
        let first = h.round_with_scene(19, 19, page(1));
        assert!(has_start_turn(&first, 19));
        assert!(!request_text(&first).contains(REVISIT_NOTICE));
    }

    #[test]
    fn revisits_during_cleanup_do_not_ask_for_notes() {
        let mut h = browser_task("Read the guide", browser_picture(1, START_PAGE));
        open_page(&mut h, 1, "key ctrl+2", GUIDE, false);
        h.text(2, "done \"Every half hour\"\n");
        let check = request_text(&h.round_with_picture(3, browser_picture(3, START_PAGE), None));
        assert!(check.contains("Before the user gets this answer, clean up"));
        assert!(!check.contains(REVISIT_NOTICE));
        let next = open_page(&mut h, 3, "key ctrl+2", GUIDE, false);
        assert!(!request_text(&next).contains(REVISIT_NOTICE));
    }

    #[test]
    fn back_and_forth_takes_priority_on_a_revisit_with_or_without_notes() {
        for with_notes in [false, true] {
            let mut h = browser_task("Compare", browser_picture(1, START_PAGE));
            open_page(&mut h, 1, "key ctrl+2", GUIDE, false);
            if with_notes {
                h.text(2, "note \"Guide 42\"\n");
            }
            open_page(&mut h, 2, "key ctrl+1", START_PAGE, false);
            open_page(&mut h, 3, "key ctrl+2", GUIDE, false);
            let back = request_text(&open_page(&mut h, 4, "key ctrl+1", START_PAGE, false));
            assert_eq!(back.contains(BACK_AND_FORTH_NOTES_NOTICE), with_notes);
            assert_eq!(back.contains(BACK_AND_FORTH_NOTICE), !with_notes);
            assert!(!back.contains(REVISIT_NOTICE));
            h.text(5, "look\n");
            let same = h.round_with_picture(6, browser_picture(6, START_PAGE), None);
            assert!(!request_text(&same).contains(REVISIT_NOTICE));
        }
    }

    #[test]
    fn same_title_in_another_app_is_new_and_switching_takes_priority_on_return() {
        let mut h = Harness::apps();
        h.start_task();
        connect_switch(&mut h, 1, "switch Editor\n", "Editor");
        assert!(!request_text(&h.start_round(2, 1)).contains(REVISIT_NOTICE));
        connect_switch(&mut h, 2, "switch Mail\n", "Mail");
        let back = request_text(&h.start_round(3, 1));
        assert!(back.contains(SWITCHING_NOTICE));
        assert!(!back.contains(REVISIT_NOTICE));
        h.text(3, "look\n");
        assert!(!request_text(&h.start_round(4, 1)).contains(REVISIT_NOTICE));
        connect_switch(&mut h, 4, "switch Editor\n", "Editor");
        assert!(request_text(&h.start_round(5, 1)).contains(REVISIT_NOTICE));
    }

    #[test]
    fn painted_button_notices_take_priority_on_a_revisit() {
        for wait in [400, 2500] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            h.text(1, "look\n");
            h.round_with_picture(2, browser_picture(2, "Report"), None);
            h.text(2, "click 100 80\nclick 120 80\nlook\n");
            h.result(1, ActionResult::Ok);
            h.tick(120);
            h.result(2, ActionResult::Ok);
            h.tick(wait);
            let back = request_text(&h.start_round(3, 3));
            assert!(back.contains("only painted"));
            assert!(!back.contains(REVISIT_NOTICE));
        }
    }

    #[test]
    fn alternating_between_two_actions_reminds_every_round_then_pauses() {
        let settings = TaskSettings {
            effort: Some("low".into()),
            ..TaskSettings::default()
        };
        let mut h = Harness::new(settings);
        h.start_task();
        for turn in 1..=11u64 {
            if turn > 1 {
                let text = request_text(&h.start_round(turn, turn));
                assert_eq!(text.contains(BACK_AND_FORTH_NOTICE), turn >= 5, "{turn}");
            }
            assert_eq!(h.machine.state, TaskState::Running, "{turn}");
            alternate(&mut h, turn, turn);
        }
        assert_eq!(h.machine.effort_override.as_deref(), Some("medium"));
        assert_eq!(h.machine.state, TaskState::Paused);
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    }

    const SCROLL_DOWN: &str = "scroll 100 100 down";
    const SCROLL_UP: &str = "scroll 100 100 up";
    const SCROLL_HINT: &str = "You have scrolled this page up and down for ";

    fn alternating_scroll(turn: u64) -> &'static str {
        if turn % 2 == 1 {
            SCROLL_DOWN
        } else {
            SCROLL_UP
        }
    }

    fn scroll_round(h: &mut Harness, turn: u64, command: &str) -> String {
        let next = act_and_fetch(h, turn, command, picture(turn + 1));
        assert!(has_start_turn(&next, turn + 1));
        request_text(&next)
    }

    fn five_scrolls() -> Harness {
        let mut h = Harness::apps();
        h.start_task();
        for turn in 1..=5 {
            assert!(!scroll_round(&mut h, turn, alternating_scroll(turn)).contains(SCROLL_HINT));
        }
        h
    }

    #[test]
    fn scroll_run_replaces_alternation_from_the_sixth_round_on() {
        for noted in [false, true] {
            let mut h = Harness::apps();
            h.start_task();
            if noted {
                h.machine.context.add_note("another page");
            }
            for n in 1..=9 {
                let text = scroll_round(&mut h, n, alternating_scroll(n));
                assert_eq!(
                    text.contains(BACK_AND_FORTH_NOTICE),
                    !noted && (4..6).contains(&n)
                );
                assert_eq!(
                    text.contains(BACK_AND_FORTH_NOTES_NOTICE),
                    noted && (4..6).contains(&n)
                );
                assert_eq!(text.matches(SCROLL_HINT).count(), usize::from(n >= 6));
                if n >= 6 {
                    assert!(text.contains(&format!("{SCROLL_HINT}{n} rounds without noting anything. If what you look for were here, you would have passed it. Do not scroll this page again: use what you have seen, open another page, or finish and say what is missing.")));
                }
            }
            let saved = serde_json::to_value(h.machine.record(h.now)).unwrap();
            assert!(saved["continuation"]["repetition"]
                .get("scrolling")
                .is_none());
        }
    }

    #[test]
    fn scroll_run_does_not_repeat_advice_for_an_unresponsive_picture() {
        let mut h = painted_page();
        for turn in 2..=7 {
            h.text(turn, &format!("{}\nlook\n", alternating_scroll(turn)));
            h.result(turn + 1, ActionResult::Ok);
            h.tick(400);
            let text = request_text(&h.start_round(turn + 1, turn));
            assert!(text.contains("only painted"));
            assert_eq!(text.contains("Do not scroll again."), turn < 7);
            assert_eq!(text.contains(SCROLL_HINT), turn == 7);
        }
    }

    #[test]
    fn scroll_run_rechecks_the_page_on_retry_without_counting_twice() {
        let mut h = five_scrolls();
        let hint = format!("{SCROLL_HINT}6 rounds");
        assert!(scroll_round(&mut h, 6, SCROLL_UP).contains(&hint));
        interrupt_reply(&mut h, 7);
        let retry = request_text(&h.start_round(8, 7));
        assert_eq!(retry.matches(&hint).count(), 1);

        // A different picture was already in flight when the observer saw Window.
        h.text(8, "look\n");
        h.change(9, h.now, false, 0.01);
        let old = h.round_with_picture(9, browser_picture(8, "Other"), None);
        assert!(has_start_turn(&old, 9));
        assert!(!request_text(&old).contains(SCROLL_HINT));
        h.text(9, "look\n");
        assert!(!request_text(&h.start_round(10, 9)).contains(SCROLL_HINT));
    }

    #[test]
    fn scroll_run_needs_three_direction_changes_even_on_a_long_page() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for n in 1..=25 {
            assert!(!scroll_round(&mut h, n, SCROLL_DOWN).contains(SCROLL_HINT));
        }
        assert!(!scroll_round(&mut h, 26, "scroll 200 300 up 1").contains(SCROLL_HINT));
        assert!(!scroll_round(&mut h, 27, "scroll 300 200 down 2").contains(SCROLL_HINT));
        assert!(!scroll_round(&mut h, 28, SCROLL_DOWN).contains(SCROLL_HINT));
        let text = scroll_round(&mut h, 29, "scroll 400 400 up 0.3");
        assert!(text.contains(&format!("{SCROLL_HINT}29 rounds")));
    }

    #[test]
    fn scroll_run_ignores_unread_counts_zoom_and_waits_and_counts_batches_once() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for turn in 1..=4 {
            let mut page = picture(turn + 1);
            page.scene.focused_window_title = Some(format!("({turn}) Window"));
            act_and_fetch(&mut h, turn, alternating_scroll(turn), page);
        }
        h.reply(5, "zoom 20 20 100 100\n");
        assert!(has_start_turn(&h.start_round(6, 6), 6));
        h.text(6, "wait 100\nlook\n");
        h.tick(100);
        assert!(has_start_turn(&h.start_round(7, 7), 7));

        h.text(7, "scroll 10 10 down\nscroll 20 20 up\nwait 100\nlook\n");
        assert_eq!(act_commands(&h.result(5, ActionResult::Ok)), [6]);
        h.result(6, ActionResult::Ok);
        h.tick(400);
        let mut inbox = scene();
        inbox.focused_window_title = Some("(99+) Window".into());
        let next = h.round_with_scene(8, 8, inbox);
        assert!(has_start_turn(&next, 8));
        assert!(!request_text(&next).contains(SCROLL_HINT));
        let text = scroll_round(&mut h, 8, SCROLL_DOWN);
        assert!(text.contains(&format!("{SCROLL_HINT}6 rounds")));
    }

    #[test]
    fn scroll_run_counts_a_find_but_lets_the_model_see_the_result_first() {
        let mut h = five_scrolls();
        h.text(
            6,
            "key ctrl+f\ntype \"fare\"\nkey enter\nkey escape\nlook\n",
        );
        h.result(6, ActionResult::Ok);
        assert_eq!(act_commands(&h.tick(120)), [7]);
        assert_eq!(act_commands(&h.result(7, ActionResult::Ok)), [8]);
        h.result(8, ActionResult::Ok);
        assert_eq!(act_commands(&h.tick(120)), [9]);
        h.change(7, h.now, false, 0.1);
        h.result(9, ActionResult::Ok);
        h.tick(400);
        let result = h.start_round(7, 7);
        assert!(has_start_turn(&result, 7));
        assert!(!request_text(&result).contains(SCROLL_HINT));
        assert!(scroll_round(&mut h, 7, SCROLL_UP).contains(&format!("{SCROLL_HINT}7 rounds")));

        for (turn, command) in [
            (8, "key ctrl+f"),
            (9, "type \"tax\""),
            (10, "key enter"),
            (11, "key esc"),
        ] {
            assert!(!scroll_round(&mut h, turn, command).contains(SCROLL_HINT));
        }
        assert!(scroll_round(&mut h, 12, SCROLL_DOWN).contains(&format!("{SCROLL_HINT}12 rounds")));
        assert!(!scroll_round(&mut h, 13, "type \"ordinary text\"").contains(SCROLL_HINT));
        assert!(!scroll_round(&mut h, 14, SCROLL_UP).contains(SCROLL_HINT));
    }

    #[test]
    fn scroll_run_resets_on_notes_other_inputs_and_changes_of_task_or_page() {
        for reset in [
            "note \"fare 20\"\nscroll 100 100 up",
            "click 100 100",
            "move 300 300",
            "type \"fare\"",
            "key enter",
            "key escape",
            "key ctrl+l",
            "title",
            "window",
            "application",
            "message",
            "resume",
        ] {
            let mut h = five_scrolls();
            let effects = match reset {
                "title" | "window" => {
                    // Only the next picture reveals that the sixth scroll left the page.
                    h.text(6, "scroll 100 100 up\nlook\n");
                    h.result(6, ActionResult::Ok);
                    h.tick(400);
                    let mut other = scene();
                    if reset == "title" {
                        other.focused_window_title = Some("Other".into());
                    } else {
                        other.focused_window_key = Some(uuid::Uuid::from_u128(11));
                    }
                    h.round_with_scene(7, 7, other)
                }
                "application" => {
                    connect_switch(&mut h, 6, "switch Editor\n", "Editor");
                    h.start_round(7, 1)
                }
                "message" => {
                    h.input(Input::Say {
                        text: "Look for stops instead".into(),
                    });
                    h.start_round(7, 7)
                }
                "resume" => {
                    h.input(Input::Pause);
                    h.input(Input::Resume);
                    h.start_round(7, 7)
                }
                command => act_and_fetch(&mut h, 6, command, picture(7)),
            };
            assert!(has_start_turn(&effects, 7), "{reset}");
            assert!(!request_text(&effects).contains(SCROLL_HINT), "{reset}");
            assert!(
                !scroll_round(&mut h, 7, SCROLL_UP).contains(SCROLL_HINT),
                "{reset}"
            );
        }
    }

    #[test]
    fn scroll_run_does_not_prompt_while_tidying() {
        let mut h = browser_task("Read it", picture(1));
        request_cleanup(&mut h);
        h.start_round(2, 2);
        assert!(h.machine.done_check.has_kept_answer());
        for turn in 2..=8 {
            assert!(!scroll_round(&mut h, turn, alternating_scroll(turn)).contains(SCROLL_HINT));
        }
    }

    #[test]
    fn back_and_forth_reminder_changes_after_the_first_note() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for turn in 1..=4 {
            if turn > 1 {
                h.start_round(turn, turn);
            }
            alternate(&mut h, turn, turn);
        }
        let before = request_text(&h.start_round(5, 5));
        assert!(before.contains(BACK_AND_FORTH_NOTICE));
        assert!(!before.contains(BACK_AND_FORTH_NOTES_NOTICE));

        h.text(5, "note \"order 42\"\n");
        alternate(&mut h, 5, 5);
        for turn in 6..=11 {
            let after = request_text(&h.start_round(turn, turn));
            assert!(after.contains("Remembered notes:\n- order 42"));
            assert!(after.contains(BACK_AND_FORTH_NOTES_NOTICE), "{turn}");
            assert!(!after.contains(BACK_AND_FORTH_NOTICE), "{turn}");
            alternate(&mut h, turn, turn);
        }
        assert_eq!(h.machine.state, TaskState::Paused);
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    }

    #[test]
    fn another_action_ends_the_back_and_forth_reminder() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for turn in 1..=4u64 {
            if turn > 1 {
                h.start_round(turn, turn);
            }
            alternate(&mut h, turn, turn);
        }
        assert!(request_text(&h.start_round(5, 5)).contains(BACK_AND_FORTH_NOTICE));
        h.text(5, "click 300 700 \"other\"\n");
        h.text_done(5, false);
        h.result(5, ActionResult::Ok);
        h.tick(400);
        assert!(!request_text(&h.start_round(6, 6)).contains(BACK_AND_FORTH_NOTICE));
    }

    #[test]
    fn different_actions_without_effect_are_pointed_out_then_pause() {
        for change_at in [None, Some(6)] {
            let mut h = Harness::apps();
            h.start_task();
            for turn in 1..=12u64 {
                if turn > 1 {
                    let text = request_text(&h.start_round(turn, turn));
                    let since = change_at.filter(|at| turn > *at).unwrap_or(0);
                    let ineffective = turn - 1 - since;
                    assert_eq!(text.contains("only painted"), ineffective >= 2);
                    assert!(!text.contains("use apps, then switch"));
                }
                let x = 100 + 60 * turn;
                h.text(turn, &format!("click {x} 100 \"tab\"\n"));
                h.text_done(turn, false);
                if change_at == Some(turn) {
                    h.change(100 + turn, h.now, false, 0.1);
                }
                h.result(turn, ActionResult::Ok);
                h.tick(400);
            }
            let stuck = (h.machine.state == TaskState::Paused).then_some(PauseReason::Stuck);
            assert_eq!(h.machine.reason, stuck);
            assert_eq!(stuck.is_some(), change_at.is_none());
        }
    }

    fn alternate(h: &mut Harness, turn: u64, command: u64) {
        let x = if turn % 2 == 1 { 100 } else { 500 };
        h.text(turn, &format!("click {x} 100 \"tab\"\n"));
        h.text_done(turn, false);
        h.change(100 + turn, h.now, false, 0.1);
        h.result(command, ActionResult::Ok);
        h.tick(400);
    }

    #[test]
    fn model_error_is_optional_in_saved_views_and_only_lasts_for_the_pause() {
        use EngineErrorKind::*;
        for (kind, name) in [
            (Config, "config"),
            (Connect, "connect"),
            (Auth, "auth"),
            (NotFound, "not_found"),
            (Rejected, "rejected"),
            (RateLimited, "rate_limited"),
            (Server, "server"),
            (Timeout, "timeout"),
            (Protocol, "protocol"),
            (Interrupted, "interrupted"),
        ] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            let effects = fail_request(&mut h, kind, 400);
            let mut data = serde_json::to_value(saved(&effects).unwrap()).unwrap();
            assert_eq!(
                data["view"]["error"],
                serde_json::json!({"kind":name,"status":400})
            );
            let mut record: TaskRecord = serde_json::from_value(data.clone()).unwrap();
            assert_eq!(record.view.error, view(&effects).unwrap().error);
            record.restart();
            assert!(record.view.error.is_none());
            data["view"].as_object_mut().unwrap().remove("error");
            let old: TaskRecord = serde_json::from_value(data).unwrap();
            assert!(old.view.error.is_none());
            let resumed = h.input(Input::Resume);
            let data = serde_json::to_value(view(&resumed).unwrap()).unwrap();
            assert!(data.get("error").is_none());
            h.start_round(2, 2);
            fail_request(&mut h, kind, 400);
            assert!(view(&h.input(Input::Stop)).unwrap().error.is_none());
        }
    }

    #[test]
    fn changing_coordinates_on_resume_keeps_history_but_discards_the_old_batch_and_usage() {
        use CoordinateSpace::*;
        for (from, to, unit, expected) in [
            (Normalized, ImagePixels, "pixels in the scaled picture", 500),
            (ImagePixels, Normalized, "0-1000 grid", 250),
        ] {
            let mut h = Harness::new(TaskSettings {
                coordinate_space: from,
                ..Default::default()
            });
            h.machine
                .follow_up(42, Some("prior task".into()), BTreeMap::new());
            h.start_task();
            let effects = h.reply(1, "note \"saved\"\nclick 123 234\nkey x\n");
            assert_eq!(act_commands(&effects), [1]);
            h.input(Input::Pause);
            assert_eq!(h.machine.usage_drains.len(), 1);
            let changed = TaskSettings {
                coordinate_space: to,
                max_side: 900,
                ..Default::default()
            };
            h.machine.update_settings(changed, true);
            h.input(Input::Resume);
            let acquire = h.input(Input::Acquire {
                epoch: 3,
                result: AcquireInput::Acquired { lease: LEASE + 1 },
            });
            assert!(matches!(
                acquire[0],
                Effect::Fetch {
                    max_side: 900,
                    zoom: None,
                    ..
                }
            ));
            let old = h.input(Input::Fetch {
                epoch: 1,
                round: 1,
                result: Ok(FetchSuccess {
                    picture: picture(1),
                    zoom: None,
                    running_apps: None,
                }),
            });
            assert!(old.is_empty());
            let fresh = Picture {
                image_width: 500,
                image_height: 500,
                jpeg: Arc::from([9]),
                ..picture(2)
            };
            let next = h.round_with_picture(2, fresh, None);
            assert_eq!(request_images(&next), [&[9][..]]);
            assert!(request(&next).instructions.contains(unit));
            assert!(request(&next).instructions.contains("Exception for close"));
            for text in ["prior task", "saved", "click 123 234"] {
                assert!(request_text(&next).contains(text));
            }
            assert!(h.result(1, ActionResult::Ok).is_empty());
            for event in [
                EngineEvent::Text("key y\n".into()),
                EngineEvent::Failed(EngineError {
                    kind: EngineErrorKind::Auth,
                    message: "late".into(),
                    status: Some(401),
                }),
                EngineEvent::Ended {
                    usage: Usage {
                        input: Some(88),
                        ..Default::default()
                    },
                },
            ] {
                assert!(h
                    .input(Input::Engine {
                        epoch: 1,
                        turn: 1,
                        event,
                        timing: TurnTiming::default()
                    })
                    .is_empty());
            }
            let click = h.text(2, "click 250 250\n");
            assert_eq!(act_commands(&click), [2]);
            assert!(click.iter().any(|e| matches!(e, Effect::Act { frame: 2, action: AgentAction::Click { x, y, .. }, .. } if (*x, *y) == (expected, expected))));
            h.ended(2, 7, 1);
            h.ended(2, 7, 1);
            assert_eq!(h.machine.usage.input, Some(7));
        }
    }

    #[test]
    fn changed_limits_grant_the_new_allowance_without_resetting_lifetime_totals() {
        for (before, after) in [(1, 3), (3, 1)] {
            let settings = |n| TaskSettings {
                step_limit: n,
                running_limit: Duration::from_secs(n as u64),
                ..Default::default()
            };
            for by_time in [false, true] {
                let mut h = Harness::new(settings(before));
                h.start_task();
                if by_time {
                    h.tick(before as u64 * 1000);
                } else {
                    for _ in 0..before {
                        h.machine.note_round_step(h.now, &mut Vec::new());
                    }
                }
                assert_eq!(h.machine.reason, Some(PauseReason::Limit));
                h.machine.update_settings(settings(after), false);
                h.input(Input::Resume);
                h.tick(after as u64 * 1000 - 1);
                assert_eq!(h.machine.state, TaskState::Running);
                if by_time {
                    h.tick(1);
                    assert_eq!(
                        h.machine.running_total,
                        Duration::from_secs((before + after) as u64)
                    );
                } else {
                    for _ in 0..after {
                        assert_eq!(h.machine.state, TaskState::Running);
                        h.machine.note_round_step(h.now, &mut Vec::new());
                    }
                    assert_eq!(h.machine.step_views_total, (before + after) as u64);
                }
                assert_eq!(h.machine.reason, Some(PauseReason::Limit));
            }
        }
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.tick(2000);
        h.input(Input::Pause);
        h.machine.update_settings(
            TaskSettings {
                running_limit: Duration::from_secs(1),
                ..Default::default()
            },
            false,
        );
        h.input(Input::Resume);
        h.tick(999);
        assert_eq!(h.machine.state, TaskState::Running);
        h.tick(1);
        assert_eq!(h.machine.reason, Some(PauseReason::Limit));
    }

    #[test]
    fn step_limit_pauses_and_resume_grants_new_quota() {
        let settings = TaskSettings {
            step_limit: 1,
            ..TaskSettings::default()
        };
        let mut h = Harness::new(settings);
        h.start_task();
        h.text(1, "click 100 100 \"button\"\n");
        h.text_done(1, false);
        h.result(1, ActionResult::Ok);
        assert_eq!(h.machine.state, TaskState::Paused);
        assert_eq!(h.machine.reason, Some(PauseReason::Limit));
        h.input(Input::Resume);
        assert_eq!(h.machine.steps_in_quota, 0);
        assert_eq!(h.machine.state, TaskState::Running);
    }

    #[test]
    fn running_time_limit_pauses_while_running() {
        let settings = TaskSettings {
            running_limit: Duration::from_millis(500),
            ..TaskSettings::default()
        };
        let mut h = Harness::new(settings);
        h.start_task();
        h.tick(499);
        assert_eq!(h.machine.state, TaskState::Running);
        h.tick(1);
        assert_eq!(h.machine.state, TaskState::Paused);
        assert_eq!(h.machine.reason, Some(PauseReason::Limit));
    }

    #[test]
    fn truncated_stream_failure_before_a_command_retries_then_reports_the_error() {
        for (text, kind, message, last) in [
            (
                "",
                EngineErrorKind::Timeout,
                "response stream idle timeout",
                2,
            ),
            (
                "click 100",
                EngineErrorKind::Interrupted,
                "response stream ended early",
                3,
            ),
        ] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            for turn in 1..=last {
                if !text.is_empty() {
                    h.text(turn, text);
                }
                let effects = h.text_done(turn, true);
                assert!(!effects
                    .iter()
                    .any(|effect| matches!(effect, Effect::Fetch { .. } | Effect::Act { .. })));
                assert_eq!(h.machine.state, TaskState::Running);
                let effects = h.input(Input::Engine {
                    epoch: 1,
                    turn,
                    event: EngineEvent::Failed(EngineError {
                        kind,
                        message: message.into(),
                        status: None,
                    }),
                    timing: TurnTiming::default(),
                });
                if turn < last {
                    assert!(effects.iter().any(
                        |effect| matches!(effect, Effect::Fetch { round, .. } if *round == turn + 1)
                    ));
                    h.start_round(turn + 1, turn + 1);
                }
            }
            assert_eq!(h.machine.state, TaskState::Paused);
            assert_eq!(h.machine.reason, Some(PauseReason::Error));
            assert_eq!(h.machine.detail.as_deref(), Some(message));
        }
    }

    fn failed(
        h: &mut Harness,
        turn: u64,
        kind: EngineErrorKind,
        status: Option<u16>,
    ) -> Vec<Effect> {
        h.input(Input::Engine {
            epoch: h.machine.run_epoch,
            turn,
            event: EngineEvent::Failed(EngineError {
                kind,
                message: "stream interrupted".into(),
                status,
            }),
            timing: TurnTiming::default(),
        })
    }

    #[test]
    fn a_first_timeout_after_an_interruption_is_retried() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        failed(&mut h, 1, EngineErrorKind::Interrupted, None);
        h.start_round(2, 2);
        failed(&mut h, 2, EngineErrorKind::Timeout, None);
        assert_eq!(h.machine.state, TaskState::Running);
        h.start_round(3, 3);
        failed(&mut h, 3, EngineErrorKind::Protocol, None);
        assert_eq!(h.machine.reason, Some(PauseReason::Error));
    }

    #[test]
    fn continuing_after_a_stream_error_gives_the_next_reply_its_own_retries() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        failed(&mut h, 1, EngineErrorKind::Timeout, None);
        h.start_round(2, 2);
        failed(&mut h, 2, EngineErrorKind::Timeout, None);
        assert_eq!(h.machine.reason, Some(PauseReason::Error));
        h.input(Input::Resume);
        h.start_round(3, 3);
        failed(&mut h, 3, EngineErrorKind::Server, None);
        assert_eq!(h.machine.state, TaskState::Running);
    }

    #[test]
    fn broken_replies_that_still_sent_input_never_pause() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for turn in 1..=4 {
            h.text(turn, &format!("click {turn}00 100\n"));
            failed(&mut h, turn, EngineErrorKind::Server, None);
            h.result(turn, ActionResult::Ok);
            h.change(turn + 1, h.now, false, 0.5);
            h.tick(400);
            assert!(has_start_turn(&h.start_round(turn + 1, turn + 1), turn + 1));
        }
    }

    #[test]
    fn broken_replies_are_retried_a_few_times_in_a_row() {
        for (kind, status, retries) in [
            (EngineErrorKind::Interrupted, None, 2),
            (EngineErrorKind::Server, None, 2),
            (EngineErrorKind::Timeout, None, 1),
            (EngineErrorKind::Server, Some(502), 0),
            (EngineErrorKind::Protocol, Some(302), 0),
        ] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            for turn in 1..=retries {
                let effects = failed(&mut h, turn, kind, status);
                assert!(effects
                    .iter()
                    .any(|e| matches!(e, Effect::Fetch { round, .. } if *round == turn + 1)));
                h.start_round(turn + 1, turn + 1);
            }
            if kind == EngineErrorKind::Interrupted {
                // A good reply starts the count over.
                h.text(3, "note \"May\"\nlook\n");
                h.start_round(4, 4);
                failed(&mut h, 4, kind, status);
                h.start_round(5, 5);
                failed(&mut h, 5, kind, status);
                h.start_round(6, 6);
                assert_eq!(h.machine.state, TaskState::Running);
                failed(&mut h, 6, kind, status);
            } else {
                failed(&mut h, retries + 1, kind, status);
            }
            assert_eq!(h.machine.state, TaskState::Paused, "{kind:?} {status:?}");
            assert_eq!(h.machine.reason, Some(PauseReason::Error));
        }
    }

    #[test]
    fn engine_failure_after_input_continues_with_new_picture() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100 \"button\"\n");
        h.input(Input::Engine {
            epoch: 1,
            turn: 1,
            event: EngineEvent::Failed(EngineError {
                kind: EngineErrorKind::Timeout,
                message: "timeout".into(),
                status: None,
            }),
            timing: TurnTiming::default(),
        });
        h.result(1, ActionResult::Ok);
        let effects = h.tick(400);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 2, .. })));
        assert_eq!(h.machine.state, TaskState::Running);
    }

    #[test]
    fn non_retryable_engine_failure_pauses_with_message() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.input(Input::Engine {
            epoch: 1,
            turn: 1,
            event: EngineEvent::Failed(EngineError {
                kind: EngineErrorKind::Auth,
                message: "bad key".into(),
                status: Some(401),
            }),
            timing: TurnTiming::default(),
        });
        assert_eq!(h.machine.state, TaskState::Paused);
        assert_eq!(h.machine.detail.as_deref(), Some("bad key"));
    }

    #[test]
    fn repeated_lease_loss_recovers_twice_then_pauses() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for index in 0..3u64 {
            let lease = LEASE + index;
            h.input(Input::Port(AgentPortEvent::LeaseEnded {
                lease,
                reason: LeaseEndReason::Expired,
            }));
            if index == 2 {
                break;
            }
            let epoch = h.machine.run_epoch;
            h.input(Input::Acquire {
                epoch,
                result: AcquireInput::Acquired { lease: lease + 1 },
            });
            h.input(Input::Fetch {
                epoch,
                round: index + 2,
                result: Ok(FetchSuccess {
                    picture: picture(index + 2),
                    zoom: None,
                    running_apps: None,
                }),
            });
        }
        assert_eq!(h.machine.state, TaskState::Paused);
        assert_eq!(h.machine.reason, Some(PauseReason::Error));
    }

    #[test]
    fn closed_lease_and_stop_request_have_terminal_effects() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.input(Input::Port(AgentPortEvent::LeaseEnded {
            lease: LEASE,
            reason: LeaseEndReason::Closed,
        }));
        assert_eq!(h.machine.reason, Some(PauseReason::Error));
        assert_eq!(
            h.machine.detail.as_deref(),
            Some("the application was closed")
        );
        let data = serde_json::to_value(h.machine.view(h.now)).unwrap();
        assert_eq!(data["error"], serde_json::json!({"kind":"app_closed"}));
        h.input(Input::Stop);
        assert!(h.machine.error.is_none());

        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.input(Input::Port(AgentPortEvent::StopRequested));
        assert_eq!(h.machine.state, TaskState::Stopped);
    }

    #[test]
    fn busy_acquire_is_retried_soon_and_fails_after_5s() {
        let mut h = Harness::new(TaskSettings::default());
        h.input(Input::Start {
            text: "task".into(),
        });
        h.input(Input::Acquire {
            epoch: 1,
            result: AcquireInput::Busy,
        });
        let effects = h.tick(99);
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, Effect::Acquire { .. })));
        let effects = h.tick(1);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Acquire { epoch: 1 })));
        h.input(Input::Acquire {
            epoch: 1,
            result: AcquireInput::Busy,
        });
        h.tick(4900);
        assert_eq!(h.machine.state, TaskState::Paused);
        assert_eq!(h.machine.reason, Some(PauseReason::Error));
        assert!(h.machine.error.is_none());
    }

    #[test]
    fn old_picture_engine_text_and_result_after_resume_are_dropped() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100 \"button\"\n");
        h.input(Input::Pause);
        h.input(Input::Resume);
        h.input(Input::Acquire {
            epoch: 3,
            result: AcquireInput::Acquired { lease: LEASE + 1 },
        });
        h.input(Input::Fetch {
            epoch: 3,
            round: 2,
            result: Ok(FetchSuccess {
                picture: picture(2),
                zoom: None,
                running_apps: None,
            }),
        });
        let effects = h.input(Input::Fetch {
            epoch: 1,
            round: 1,
            result: Ok(FetchSuccess {
                picture: picture(1),
                zoom: None,
                running_apps: None,
            }),
        });
        assert!(effects.is_empty());
        let effects = h.input(Input::Engine {
            epoch: 1,
            turn: 1,
            event: EngineEvent::Text("click 200 200 \"old\"\n".into()),
            timing: TurnTiming::default(),
        });
        assert!(effects.is_empty());
        let effects = h.result(1, ActionResult::Ok);
        assert!(effects.is_empty());
        assert_eq!(h.machine.phase, Phase::Round);
    }
    #[test]
    fn look_ignores_following_lines_in_same_reply() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let effects = h.text(1, "look\nclick 100 100 \"ignored\"\n");
        assert!(act_commands(&effects).is_empty());
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 2, .. })));
        let effects = h.text_done(1, false);
        assert!(act_commands(&effects).is_empty());
    }

    #[test]
    fn zoom_is_attached_to_next_round() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let effects = h.reply(1, "zoom 100 100 200 200\n");
        let zoom = effects.iter().find_map(|effect| match effect {
            Effect::Fetch { zoom, .. } => *zoom,
            _ => None,
        });
        assert_eq!(
            zoom,
            Some(NormalizedRect {
                x1: 100,
                y1: 100,
                x2: 200,
                y2: 200,
            })
        );
        let mut detail = picture(1);
        detail.jpeg = Arc::from(&[9, 9][..]);
        let effects = h.input(Input::Fetch {
            epoch: 1,
            round: 2,
            result: Ok(FetchSuccess {
                picture: picture(2),
                zoom: Some(detail),
                running_apps: None,
            }),
        });
        let request = effects
            .iter()
            .find_map(|effect| match effect {
                Effect::StartTurn { request, .. } => Some(request),
                _ => None,
            })
            .expect("request");
        let jpegs = request
            .messages
            .iter()
            .flat_map(|message| message.parts.iter())
            .filter(|part| matches!(part, super::super::engine::Part::Jpeg(_)))
            .count();
        assert_eq!(jpegs, 2);
    }

    const ZOOM_HINT: &str = "You have zoomed into this same screen for ";

    fn zoom_reply(h: &mut Harness, turn: u64, reply: &str) -> String {
        h.reply(turn, reply);
        let next = h.start_round(turn + 1, turn + 1);
        assert!(has_start_turn(&next, turn + 1));
        request_text(&next)
    }

    #[test]
    fn several_zooms_are_united_and_all_lines_stay_in_history() {
        for (lines, expected) in [
            (
                "zoom 100 100 200 200\nzoom 300 150 400 260\n",
                NormalizedRect {
                    x1: 100,
                    y1: 100,
                    x2: 400,
                    y2: 260,
                },
            ),
            (
                "zoom 100 100 200 200\nzoom 300 150 400 260\nzoom 150 120 180 180\n",
                NormalizedRect {
                    x1: 100,
                    y1: 100,
                    x2: 400,
                    y2: 260,
                },
            ),
        ] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            let effects = h.reply(1, lines);
            let zoom = effects.iter().find_map(|effect| match effect {
                Effect::Fetch { zoom, .. } => *zoom,
                _ => None,
            });
            assert_eq!(zoom, Some(expected));
            let request = request_text(&h.start_round(2, 2));
            for line in lines.lines().take(2) {
                assert!(request.contains(line), "{line} missing from history");
            }
        }
    }

    #[test]
    fn invalid_zooms_beside_valid_ones_are_reported_and_not_united() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let effects = h.reply(
            1,
            "zoom 100 100 200 200\nzoom 1 2 3\nzoom 300 150 400 260\nzoom 100 100 5000 400\n",
        );
        let zoom = effects.iter().find_map(|effect| match effect {
            Effect::Fetch { zoom, .. } => *zoom,
            _ => None,
        });
        assert_eq!(
            zoom,
            Some(NormalizedRect {
                x1: 100,
                y1: 100,
                x2: 400,
                y2: 260,
            })
        );
        let request = request_text(&h.start_round(2, 2));
        assert!(request.contains("zoom 1 2 3"));
        assert!(request.contains("zoom 100 100 5000 400"));
        assert!(request.contains("zoom 300 150 400 260"));
    }

    #[test]
    fn zoom_notice_starts_after_exactly_the_fourth_zoom_round() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for turn in 1..=3 {
            let text = zoom_reply(&mut h, turn, "zoom 20 20 100 100\n");
            assert!(!text.contains(ZOOM_HINT), "round {turn}");
        }
        let text = zoom_reply(&mut h, 4, "zoom 20 20 100 100\n");
        assert!(text.contains(
            "You have zoomed into this same screen for 4 rounds. The full picture and the zoomed ones show all the detail there is; zooming again will not show more. Read the values now: write note with what you can read, then go on, or done \"answer\" if that is all the user asked for."
        ));
        let text = zoom_reply(&mut h, 5, "zoom 20 20 100 100\n");
        assert!(text.contains(&format!("{ZOOM_HINT}5 rounds")));
    }

    #[test]
    fn waits_looks_empty_and_invalid_zooms_neither_count_nor_reset() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for turn in 1..=3 {
            zoom_reply(&mut h, turn, "zoom 20 20 100 100\n");
        }
        h.reply(4, "wait 1\nlook\n");
        h.tick(2);
        let next = h.start_round(5, 5);
        assert!(!request_text(&next).contains(ZOOM_HINT));
        let text = zoom_reply(&mut h, 5, "zoom 100 100 5000 400\n");
        assert!(!text.contains(ZOOM_HINT));
        let text = zoom_reply(&mut h, 6, "  \n");
        assert!(!text.contains(ZOOM_HINT));
        let text = zoom_reply(&mut h, 7, "zoom 20 20 100 100\n");
        assert!(text.contains(&format!("{ZOOM_HINT}4 rounds")));
    }

    #[test]
    fn a_zoom_retry_after_an_interrupted_reply_does_not_count_twice() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for turn in 1..=3 {
            zoom_reply(&mut h, turn, "zoom 20 20 100 100\n");
        }
        h.text(4, "zoom 20 20 100 100\n");
        interrupt_reply(&mut h, 4);
        let retry = h.start_round(5, 5);
        assert!(request_text(&retry).contains(&format!("{ZOOM_HINT}4 rounds")));
        let text = zoom_reply(&mut h, 5, "zoom 30 30 120 120\n");
        assert!(text.contains(&format!("{ZOOM_HINT}4 rounds")));
        assert!(!text.contains(&format!("{ZOOM_HINT}5 rounds")));
    }

    fn four_zooms(h: &mut Harness) {
        for turn in 1..=4 {
            zoom_reply(h, turn, "zoom 20 20 100 100\n");
        }
    }

    fn input_reset_round(h: &mut Harness, command: &str) -> String {
        let id = h.machine.next_command;
        let effects = h.reply(5, &format!("{command}\nlook\n"));
        assert_eq!(act_commands(&effects), [id], "{command}");
        h.result(id, ActionResult::Ok);
        h.tick(400);
        let next = h.start_round(6, 6);
        assert!(has_start_turn(&next, 6), "{command}");
        request_text(&next)
    }

    #[test]
    fn notes_and_other_inputs_reset_the_zoom_run() {
        for command in [
            "click 100 100",
            "move 100 100",
            "key enter",
            "type \"abc\"",
            "scroll 100 100 down",
        ] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            four_zooms(&mut h);
            assert!(
                !input_reset_round(&mut h, command).contains(ZOOM_HINT),
                "{command}"
            );
        }

        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        four_zooms(&mut h);
        h.reply(5, "note \"partial value\"\n");
        let next = h.start_round(6, 6);
        assert!(!request_text(&next).contains(ZOOM_HINT));
    }

    #[test]
    fn another_page_or_window_resets_but_unread_counts_do_not() {
        for other in [
            SceneState {
                focused_window_title: Some("Other".into()),
                ..scene()
            },
            SceneState {
                focused_window_key: Some(uuid::Uuid::from_u128(19)),
                ..scene()
            },
        ] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            for turn in 1..=3 {
                zoom_reply(&mut h, turn, "zoom 20 20 100 100\n");
            }
            h.reply(4, "zoom 20 20 100 100\n");
            let next = h.round_with_scene(5, 5, other);
            assert!(!request_text(&next).contains(ZOOM_HINT));
        }

        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for turn in 1..=3 {
            h.reply(turn, "zoom 20 20 100 100\n");
            let unread = SceneState {
                focused_window_title: Some(format!("({turn}) Window")),
                ..scene()
            };
            h.change_with_scene(turn + 1, h.now, 0.01, unread.clone());
            let next = h.round_with_scene(turn + 1, turn + 1, unread);
            assert!(!request_text(&next).contains(ZOOM_HINT));
        }
        h.reply(4, "zoom 20 20 100 100\n");
        let unread = SceneState {
            focused_window_title: Some("(4) Window".into()),
            ..scene()
        };
        h.change_with_scene(5, h.now, 0.01, unread.clone());
        let next = h.round_with_scene(5, 5, unread);
        assert!(request_text(&next).contains(&format!("{ZOOM_HINT}4 rounds")));
    }

    #[test]
    fn user_messages_resume_and_large_picture_changes_reset_the_zoom_run() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        four_zooms(&mut h);
        h.input(Input::Say {
            text: "read another value".into(),
        });
        let next = h.start_round(6, 6);
        assert!(!request_text(&next).contains(ZOOM_HINT));

        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        four_zooms(&mut h);
        h.input(Input::Pause);
        h.input(Input::Resume);
        let next = h.start_round(6, 6);
        assert!(!request_text(&next).contains(ZOOM_HINT));

        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        four_zooms(&mut h);
        h.text(5, "wait 100\n");
        h.text_done(5, false);
        h.change(6, h.now, false, LARGE_CHANGE_SHARE);
        h.tick(120);
        let next = h.start_round(6, 6);
        assert!(!request_text(&next).contains(ZOOM_HINT));
    }

    #[test]
    fn a_large_change_before_a_zoom_reply_finishes_keeps_it_from_counting() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for turn in 1..=3 {
            zoom_reply(&mut h, turn, "zoom 20 20 100 100\n");
        }
        h.text(4, "zoom 20 20 100 100\n");
        h.change(5, h.now, false, LARGE_CHANGE_SHARE);
        h.text_done(4, false);
        let next = h.start_round(5, 5);
        assert!(!request_text(&next).contains(ZOOM_HINT));
    }

    #[test]
    fn switching_applications_resets_the_zoom_run() {
        let mut h = Harness::apps();
        h.start_task();
        four_zooms(&mut h);
        connect_switch(&mut h, 5, "switch Editor\n", "Editor");
        let next = h.start_round(6, 6);
        assert!(!request_text(&next).contains(ZOOM_HINT));
    }

    #[test]
    fn zoom_notices_do_not_appear_during_cleanup() {
        let mut h = browser_task("Read the guide", browser_picture(1, START_PAGE));
        open_page(&mut h, 1, "key ctrl+2", GUIDE, false);
        for turn in 2..=5 {
            zoom_reply(&mut h, turn, "zoom 20 20 100 100\n");
        }
        h.text(6, "done \"Every half hour\"\n");
        let check = request_text(&h.round_with_picture(7, browser_picture(7, START_PAGE), None));
        assert!(check.contains("Before the user gets this answer, clean up"));
        assert!(!check.contains(ZOOM_HINT));
    }

    #[test]
    fn waiting_requires_both_the_round_and_the_time_threshold() {
        for (delay, warning, pause) in [(5000, 4, 12), (2000, 5, 30), (10000, 4, 12)] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            for turn in 1..=pause {
                h.text(turn, "wait 1000\nwait 1000\nlook\n");
                h.tick(1000);
                h.tick(delay - 1000);
                if turn == pause {
                    break;
                }
                let next = h.start_round(turn + 1, 1);
                let seconds = turn * delay / 1000;
                let text = request_text(&next);
                assert!(text.contains("changed=none"));
                assert_eq!(
                    text.contains("Waiting longer will not help"),
                    turn >= warning
                );
                if turn >= warning {
                    assert!(text.contains(&format!("The picture has not changed for {seconds} s. Waiting longer will not help unless something on the screen says it is still working. Take the next step, or write done and say what is missing.")));
                }
            }
            assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
            assert!(h
                .machine
                .detail
                .as_deref()
                .unwrap()
                .contains("without a change"));
            h.input(Input::Resume);
            let next = h.start_round(pause + 1, 1);
            assert!(has_start_turn(&next, pause + 1));
            assert!(!request_text(&next).contains("Waiting longer"));
        }
    }

    fn fetches(effects: &[Effect]) -> Vec<u64> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Fetch { round, .. } => Some(*round),
                _ => None,
            })
            .collect()
    }

    fn chrome_page(frame: u64, loading: bool, ink: u8) -> Picture {
        let mut image = image::RgbImage::from_fn(320, 244, |x, y| {
            let line = y >= 84 && y % 16 < 5 && x % 32 < 24;
            image::Rgb([if line { ink } else { 255 }; 3])
        });
        let icon: &[u8] = if loading {
            include_bytes!("task/fixtures/loading.png")
        } else {
            include_bytes!("task/fixtures/ready.png")
        };
        image::imageops::replace(
            &mut image,
            &image::load_from_memory(icon).unwrap().to_rgb8(),
            82,
            50,
        );
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80)
            .encode_image(&image)
            .unwrap();
        Picture {
            jpeg: jpeg.into(),
            frame,
            width: image.width(),
            height: image.height(),
            scale: 1.0,
            image_width: image.width(),
            image_height: image.height(),
            scene: SceneState {
                focused_window_title: Some(NEW_TAB.into()),
                ..scene()
            },
        }
    }

    fn entered_address() -> Harness {
        let mut first = chrome_page(1, false, 20);
        first.scene.text_focus = TextFocus::Text;
        let mut h = browser_task("Read", first);
        h.reply(1, r#"type "https://example.org\n""#);
        h.ended(1, 10, 2);
        assert_return(&h.result(1, ActionResult::Ok));
        h.result(2, ActionResult::Ok);
        assert_eq!(fetches(&h.tick(400)), [2]);
        h
    }

    fn chrome_loading() -> Harness {
        let mut h = entered_address();
        let waiting = h.round_with_picture(2, chrome_page(2, true, 20), None);
        assert_eq!(
            view(&waiting).unwrap().activity.as_ref().unwrap().kind,
            ActivityKind::Wait
        );
        assert!(!has_start_turn(&waiting, 2));
        assert_eq!(h.machine.phase, Phase::Loading);
        h
    }

    fn changed_page(h: &mut Harness, picture: Picture) -> Vec<Effect> {
        let effects = h.change_with_scene(picture.frame, h.now, 0.6, picture.scene.clone());
        assert!(fetches(&effects).is_empty());
        assert_eq!(h.machine.phase, Phase::ChangeSettling);
        assert_eq!(fetches(&h.tick(80)), [2]);
        h.round_with_picture(2, picture, None)
    }

    #[test]
    fn chrome_loading_rechecks_the_old_and_blank_pages_before_one_request() {
        let mut h = chrome_loading();
        let mut white = chrome_page(3, true, 255);
        white.scene.focused_window_title = Some("Untitled - Google Chrome".into());
        assert!(!has_start_turn(&changed_page(&mut h, white), 2));
        assert_eq!(h.machine.phase, Phase::Loading);
        let content = chrome_page(4, false, 110);
        let request = changed_page(&mut h, content.clone());
        assert!(has_start_turn(&request, 2));
        assert_eq!(request_images(&request), [&*content.jpeg]);
        assert_eq!(h.machine.next_turn, 3);
        assert_eq!(h.machine.next_round, 3);
        assert_eq!(h.machine.steps_in_quota, 2);
        assert_eq!(h.machine.steps.len(), 2);
        assert!(h.machine.wait_run.is_none());
        assert!(h.tick(20_000).is_empty());
    }

    #[test]
    fn chrome_loading_ignores_a_new_tab_that_finishes_drawing() {
        let mut first = chrome_page(1, false, 255);
        first.scene.text_focus = TextFocus::Text;
        let mut h = browser_task("Read", first);
        h.reply(1, r#"type "https://example.org\n""#);
        h.ended(1, 10, 2);
        assert_return(&h.result(1, ActionResult::Ok));
        h.result(2, ActionResult::Ok);
        assert_eq!(fetches(&h.tick(400)), [2]);
        let drawn = chrome_page(2, true, 20);
        assert!(!has_start_turn(&h.round_with_picture(2, drawn, None), 2));
        assert_eq!(h.machine.phase, Phase::Loading);
        let mut content = chrome_page(3, true, 110);
        content.scene.focused_window_title = Some("Guide - Google Chrome".into());
        assert!(has_start_turn(&changed_page(&mut h, content), 2));
    }

    #[test]
    fn chrome_loading_requires_input_a_cross_and_no_new_content() {
        let first = browser_task("Read", chrome_page(1, true, 255));
        assert_eq!(first.machine.phase, Phase::Round);
        let mut h = entered_address();
        let mut page = chrome_page(2, true, 110);
        page.scene.focused_window_title = Some("Guide - Chromium".into());
        let content = h.round_with_picture(2, page.clone(), None);
        assert!(has_start_turn(&content, 2));
        // Looking again does not make this new page the input's baseline.
        h.text(2, "look\n");
        assert!(has_start_turn(&h.round_with_picture(3, page, None), 3));

        let mut h = chrome_loading();
        assert!(has_start_turn(
            &changed_page(&mut h, chrome_page(3, false, 20)),
            2
        ));

        let mut h = browser_task("Read", chrome_page(1, false, 20));
        click_cycle(&mut h, 1, 1, 1, 1);
        let click = h.round_with_picture(2, chrome_page(1, false, 20), None);
        assert!(has_start_turn(&click, 2));
        assert!(request_text(&click).contains("No change was visible"));
    }

    #[test]
    fn chrome_loading_skips_other_windows_apps_and_cleanup() {
        for title in ["Guide — Mozilla Firefox", "Editor"] {
            let mut h = entered_address();
            let mut page = chrome_page(2, true, 255);
            page.scene.focused_window_title = Some(title.into());
            assert!(has_start_turn(&h.round_with_picture(2, page, None), 2));
            assert!(h.machine.round.as_ref().unwrap().page.is_none());
        }
        let mut h = entered_address();
        h.machine.target = target("Other");
        assert!(has_start_turn(
            &h.round_with_picture(2, chrome_page(2, true, 255), None),
            2
        ));

        let mut h = browser_task("Read", chrome_page(1, false, 20));
        request_cleanup(&mut h);
        let cleanup = h.round_with_picture(2, chrome_page(2, true, 255), None);
        assert!(has_start_turn(&cleanup, 2));
        assert!(h.machine.done_check.cleaning_up());
        h.text(2, "look\n");
        assert!(has_start_turn(
            &h.round_with_picture(3, chrome_page(3, true, 255), None),
            3
        ));
    }

    #[test]
    fn chrome_loading_keeps_waiting_when_frames_pause_beside_the_cross() {
        let mut h = chrome_loading();
        let until = h.now + LOADING_WAIT;
        for _ in 0..3 {
            assert!(fetches(&h.tick(999)).is_empty());
            assert_eq!(fetches(&h.tick(1)), [2]);
            let still = h.round_with_picture(2, chrome_page(2, true, 20), None);
            assert!(!has_start_turn(&still, 2));
            assert!(fetches(&still).is_empty());
            assert_eq!(h.machine.loading.as_ref().unwrap().until, until);
        }
        assert_eq!(fetches(&h.tick(1_000)), [2]);
        let ready = h.round_with_picture(2, chrome_page(2, false, 20), None);
        assert!(has_start_turn(&ready, 2));
        assert!(!request_text(&ready).contains("The page has been loading"));
        h.tick(20_000);
        h.text(2, "look\n");
        h.round_with_picture(3, chrome_page(3, true, 20), None);
        assert_eq!(h.machine.phase, Phase::Loading);
        assert_eq!(
            h.machine.loading.as_ref().unwrap().until,
            h.now + LOADING_WAIT
        );
    }

    #[test]
    fn chrome_loading_gives_a_new_address_its_own_time() {
        let mut h = chrome_loading();
        assert_eq!(fetches(&h.loading_for(20)), [2]);
        let mut page = chrome_page(h.machine.latest_frame, true, 20);
        page.scene.focused_window_title = Some(GUIDE.into());
        let slow = h.round_with_picture(2, page.clone(), None);
        assert!(request_text(&slow).contains("The page has been loading for 20 seconds"));
        assert_ctrl_l(&h.reply(2, "type \"https://example.com\"\nkey enter"));
        h.ended(2, 10, 2);
        h.result(3, ActionResult::Ok);
        assert_eq!(typed_text(&h.tick(120)), "https://example.com");
        assert_return(&h.result(4, ActionResult::Ok));
        h.result(5, ActionResult::Ok);
        assert_eq!(fetches(&h.tick(400)), [3]);
        assert!(!has_start_turn(&h.round_with_picture(3, page, None), 3));
        assert_eq!(h.machine.phase, Phase::Loading);
        assert_eq!(
            h.machine.loading.as_ref().unwrap().until,
            h.now + LOADING_WAIT
        );
    }

    #[test]
    fn chrome_loading_also_checks_the_picture_for_a_restarted_request() {
        let mut h = entered_address();
        let early = h.round_with_picture(2, chrome_page(2, false, 20), None);
        assert!(has_start_turn(&early, 2));
        let white = chrome_page(3, true, 255);
        let changed = h.change_with_scene(3, h.now, 0.7, white.scene.clone());
        assert!(has_cancel(&changed, 2));
        assert_eq!(fetches(&h.tick(80)), [2]);
        let wait = h.round_with_picture(2, white, None);
        assert!(!has_start_turn(&wait, 3));
        assert_eq!(h.machine.phase, Phase::Loading);
        let mut content = chrome_page(4, true, 110);
        content.scene.focused_window_title = Some("Guide - Google Chrome".into());
        let next = changed_page(&mut h, content);
        assert!(has_start_turn(&next, 3));
        assert!(h.machine.round.as_ref().unwrap().change_restart_used);
        assert_eq!(h.machine.next_round, 3);
    }

    #[test]
    fn chrome_loading_keeps_the_deadline_during_settling() {
        let mut h = chrome_loading();
        h.loading_for(19);
        h.frames(980, 20);
        let page = chrome_page(h.machine.latest_frame + 1, true, 255);
        h.change_with_scene(page.frame, h.now, 0.7, page.scene.clone());
        assert_eq!(h.machine.phase, Phase::ChangeSettling);
        assert_eq!(fetches(&h.tick(20)), [2]);
        let prompt = h.round_with_picture(2, page, None);
        assert!(request_text(&prompt).contains("The page has been loading for 20 seconds"));
    }

    #[test]
    fn chrome_loading_counts_across_pictures_then_uses_the_slow_page_limits() {
        let mut h = chrome_loading();
        let start = h.now;
        for ink in [255, 20, 255] {
            assert!(fetches(&h.loading_for(5)).is_empty());
            let page = chrome_page(h.machine.latest_frame + 1, true, ink);
            assert!(!has_start_turn(&changed_page(&mut h, page), 2));
            assert_eq!(
                h.machine.loading.as_ref().unwrap().until,
                start + LOADING_WAIT
            );
        }
        h.loading_for(4);
        h.frames(759, 15);
        assert_eq!(h.machine.next_deadline(), Some(start + LOADING_WAIT));
        assert_eq!(fetches(&h.tick(1)), [2]);
        for (turn, seconds) in [(2, 20), (3, 50), (4, 80), (5, 110)] {
            let prompt =
                h.round_with_picture(turn, chrome_page(h.machine.latest_frame, true, 255), None);
            assert!(has_start_turn(&prompt, turn));
            assert!(request_text(&prompt)
                .contains(&format!("The page has been loading for {seconds} seconds")));
            assert_eq!(
                h.machine.wait_run.as_ref().unwrap().rounds,
                turn as usize - 2
            );
            h.reply(turn, "wait 10000\nlook\n");
            h.ended(turn, 10, 2);
            if turn < 5 {
                assert_eq!(fetches(&h.loading_for(30)), [turn + 1]);
            }
        }
        assert!(fetches(&h.loading_for(10)).is_empty());
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
        assert_eq!(h.now - start, SLOW_PAGE_LIMIT);
    }

    #[test]
    fn chrome_loading_yields_to_interruptions_even_if_the_next_picture_is_blank() {
        for (input, reason) in [
            (Input::Stop, None),
            (Input::Pause, Some(PauseReason::User)),
            (
                Input::Port(AgentPortEvent::Preempted {
                    lease: LEASE,
                    command: None,
                    escape: false,
                }),
                Some(PauseReason::Takeover),
            ),
            (
                Input::Port(AgentPortEvent::Closed),
                Some(PauseReason::Error),
            ),
        ] {
            let mut h = chrome_loading();
            let effects = h.input(input);
            assert!(effects
                .iter()
                .any(|e| matches!(e, Effect::Release { lease: LEASE })));
            assert_eq!(h.machine.reason, reason);
            assert_eq!(
                h.machine.state,
                if reason.is_some() {
                    TaskState::Paused
                } else {
                    TaskState::Stopped
                }
            );
            assert!(h.machine.next_deadline().is_none());
            assert!(h.tick(120_000).is_empty());
            if reason == Some(PauseReason::User) {
                h.input(Input::Resume);
                let next =
                    h.round_with_picture(h.machine.next_round - 1, chrome_page(3, true, 255), None);
                assert!(has_start_turn(&next, 2));
                assert!(!request_text(&next).contains("The page has been loading"));
            }
        }
        let lost = |reason| {
            Input::Port(AgentPortEvent::LeaseEnded {
                lease: LEASE,
                reason,
            })
        };
        for (input, notice) in [
            (
                Input::Say {
                    text: "new plan".into(),
                },
                "new plan",
            ),
            (lost(LeaseEndReason::Expired), "The input lease ended"),
            (lost(LeaseEndReason::Resized), "The desktop size changed"),
        ] {
            let mut h = chrome_loading();
            let effects = h.input(input);
            assert!(effects
                .iter()
                .any(|e| matches!(e, Effect::Fetch { .. } | Effect::Acquire { .. })));
            let next =
                h.round_with_picture(h.machine.next_round - 1, chrome_page(3, true, 255), None);
            assert!(has_start_turn(&next, 2));
            assert!(request_text(&next).contains(notice));
            assert!(h.tick(20_000).is_empty());
        }
    }

    fn loading_page() -> Harness {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.reply(1, "wait 3000\nlook\n");
        h.ended(1, 10, 2);
        let effects = h.loading_for(3);
        assert!(fetches(&effects).is_empty());
        assert_eq!(
            view(&effects).unwrap().activity.as_ref().unwrap().kind,
            ActivityKind::Wait
        );
        h
    }

    #[test]
    fn loading_page_asks_once_after_the_new_picture_settles() {
        let mut h = loading_page();
        h.machine.settings.step_limit = 2;
        assert!(h.loading_for(6).is_empty());
        let frame = h.machine.latest_frame + 1;
        assert!(fetches(&h.change(frame, h.now, false, 0.7)).is_empty());
        assert_eq!(h.machine.next_deadline(), Some(h.now + SETTLE_QUIET));
        assert!(h.tick(79).is_empty());
        assert_eq!(fetches(&h.tick(1)), [2]);
        let next = h.start_round(2, frame);
        assert!(has_start_turn(&next, 2));
        assert_eq!(request_text(&next).matches("wait 3000\nlook").count(), 1);
        assert!(!request_text(&next).contains("The page has been loading"));
        assert!(h.machine.wait_run.is_none());
        assert_eq!(h.machine.steps_in_quota, 1);
        assert_eq!(h.machine.steps.len(), 1);
        assert_eq!(h.machine.next_round, 3);
        assert!(h.tick(20_000).is_empty());
    }

    #[test]
    fn loading_page_wakes_when_fewer_than_ten_frames_remain_in_the_last_second() {
        let mut h = loading_page();
        assert_eq!(
            h.machine.next_deadline(),
            Some(h.now + Duration::from_secs(1))
        );
        assert!(h.tick(999).is_empty());
        assert_eq!(fetches(&h.tick(1)), [2]);
        let next = h.start_round(2, h.machine.latest_frame);
        assert!(has_start_turn(&next, 2));
        assert!(!request_text(&next).contains("The page has been loading"));

        let mut h = loading_page();
        h.frames(400, 10);
        h.frames(500, 5);
        assert!(h.frames(499, 4).is_empty());
        assert_eq!(fetches(&h.tick(1)), [2]);

        // Motion stopped just before the requested wait ended.
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.reply(1, "wait 3000\n");
        h.frames(2500, 50);
        assert!(fetches(&h.tick(500)).is_empty());
        assert!(h.tick(499).is_empty());
        assert_eq!(fetches(&h.tick(1)), [2]);
    }

    #[test]
    fn loading_page_deadline_counts_from_the_first_picture_and_repeats_only_its_notice() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.loading_for(4); // The model took four seconds to reply.
        for (turn, seconds) in [(1, 20), (2, 50), (3, 80), (4, 110)] {
            let reply = if turn == 1 {
                "wait 3000\n"
            } else {
                "wait 10000\nlook\n"
            };
            h.reply(turn, reply);
            h.ended(turn, 10, 2);
            let before_deadline = if turn == 1 { 15 } else { 29 };
            assert!(fetches(&h.loading_for(before_deadline)).is_empty());
            assert!(fetches(&h.frames(999, 20)).is_empty());
            assert_eq!(fetches(&h.tick(1)), [turn + 1]);
            let next = h.start_round(turn + 1, h.machine.latest_frame);
            let text = request_text(&next);
            assert!(text.contains(&format!("The page has been loading for {seconds} seconds and shows nothing new, so this site cannot be reached well from here. Do not enter the same address again and do not reload: that starts from the beginning. If another site can answer the request, open its address now and name that site in your answer. If only this site can, reply wait 10000.")));
            assert_eq!(text.matches("The page has been loading").count(), 1);
            assert!(!text.contains("Waiting longer will not help"));
            assert_eq!(h.machine.steps_in_quota, turn as usize);
            assert_eq!(h.machine.wait_run.as_ref().unwrap().rounds, turn as usize);
        }
        h.reply(5, "wait 3000\n");
        h.ended(5, 10, 2);
        assert!(fetches(&h.loading_for(9)).is_empty());
        h.frames(999, 20);
        assert_eq!(h.machine.state, TaskState::Running);
        assert_eq!(
            h.machine.next_deadline(),
            Some(h.now + Duration::from_millis(1))
        );
        assert!(fetches(&h.tick(1)).is_empty());
        assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
        assert_eq!(
            h.machine.detail.as_deref(),
            Some("kept waiting for 120 seconds without a change on the screen")
        );
    }

    #[test]
    fn loading_page_limit_spares_a_late_answer_and_a_quiet_screen() {
        // The model answers with another address just after the limit.
        let mut h = loading_page();
        assert_eq!(fetches(&h.loading_for(17)), [2]);
        h.start_round(2, h.machine.latest_frame);
        h.loading_for(101);
        assert_eq!(h.machine.state, TaskState::Running);
        h.reply(2, "key ctrl+l\n");
        assert_eq!(h.machine.state, TaskState::Running);

        // Waiting for something that shows no movement keeps its twelve rounds.
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for turn in 1..=6 {
            h.reply(turn, "wait 30000\n");
            assert_eq!(fetches(&h.tick(30_000)), [turn + 1]);
            h.start_round(turn + 1, h.machine.latest_frame);
        }
        assert_eq!(h.machine.state, TaskState::Running);
    }

    #[test]
    fn loading_page_notice_survives_a_look_and_clears_on_change() {
        let mut h = loading_page();
        assert_eq!(fetches(&h.loading_for(17)), [2]);
        h.start_round(2, h.machine.latest_frame);
        h.tick(2000);
        assert_eq!(fetches(&h.text(2, "look\n")), [3]);
        let next = h.start_round(3, h.machine.latest_frame);
        assert!(request_text(&next).contains("The page has been loading for 22 seconds"));
        h.reply(3, "wait 500\nwait 500\nlook\n");
        assert!(fetches(&h.loading_for(1)).is_empty());
        h.change(h.machine.latest_frame + 1, h.now, false, 0.5);
        assert_eq!(fetches(&h.tick(80)), [4]);
        let next = h.start_round(4, h.machine.latest_frame);
        assert!(has_start_turn(&next, 4));
        assert!(!request_text(&next).contains("The page has been loading"));
    }

    #[test]
    fn loading_page_requires_a_second_of_motion_during_the_wait_itself() {
        for (ms, frames, extend) in [
            (3000, 0, false),
            (3000, 6, false),
            (999, 25, false),
            (1500, 14, false),
            (1500, 15, true),
            (1000, 10, true),
        ] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            h.frames(4000, 100);
            h.reply(1, &format!("wait {ms}\n"));
            let effects = h.frames(ms, frames);
            assert_eq!(
                fetches(&effects).is_empty(),
                extend,
                "{ms} ms, {frames} frames"
            );
            if extend {
                assert_eq!(fetches(&h.tick(1000)), [2]);
            } else {
                assert_eq!(fetches(&effects), [2]);
            }
        }
    }

    #[test]
    fn loading_page_does_not_extend_a_wait_for_a_click() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.reply(1, "click 100 100\n");
        h.result(1, ActionResult::Ok);
        h.tick(400);
        h.start_round(2, 1);
        h.reply(2, "wait 3000\nlook\n");
        assert_eq!(fetches(&h.loading_for(3)), [3]);
        assert!(has_start_turn(&h.start_round(3, h.machine.latest_frame), 3));
    }

    #[test]
    fn loading_page_stops_for_the_user_takeover_or_app_exit() {
        for (input, reason) in [
            (Input::Stop, None),
            (Input::Pause, Some(PauseReason::User)),
            (
                Input::Port(AgentPortEvent::Preempted {
                    lease: LEASE,
                    command: None,
                    escape: false,
                }),
                Some(PauseReason::Takeover),
            ),
            (
                Input::Port(AgentPortEvent::Closed),
                Some(PauseReason::Error),
            ),
        ] {
            let mut h = loading_page();
            let effects = h.input(input);
            assert!(effects
                .iter()
                .any(|e| matches!(e, Effect::Release { lease: LEASE })));
            assert_eq!(
                h.machine.state,
                if reason.is_some() {
                    TaskState::Paused
                } else {
                    TaskState::Stopped
                }
            );
            assert_eq!(h.machine.reason, reason);
            assert!(h.machine.next_deadline().is_none());
            assert!(h.tick(150_000).is_empty());
            if reason == Some(PauseReason::User) {
                h.input(Input::Resume);
                let next = h.start_round(2, h.machine.latest_frame);
                assert!(has_start_turn(&next, 2));
                assert_eq!(h.machine.running_elapsed(h.now), Duration::from_secs(3));
                assert!(!request_text(&next).contains("The page has been loading"));
                h.reply(2, "wait 3000\n");
                assert_eq!(fetches(&h.loading_for(20)), [3]);
                let next = h.start_round(3, h.machine.latest_frame);
                assert!(request_text(&next).contains("The page has been loading for 20 seconds"));
            }
        }
    }

    #[test]
    fn loading_page_immediately_gets_a_new_picture_on_correction_resize_or_lease_loss() {
        let mut h = loading_page();
        let effects = h.input(Input::Say {
            text: "new plan".into(),
        });
        assert_eq!(fetches(&effects), [2]);
        assert!(h.machine.wait_run.is_none());
        assert!(request_text(&h.start_round(2, h.machine.latest_frame)).contains("new plan"));
        assert!(h.tick(20_000).is_empty());

        for reason in [LeaseEndReason::Resized, LeaseEndReason::Expired] {
            let mut h = loading_page();
            let effects = h.input(Input::Port(AgentPortEvent::LeaseEnded {
                lease: LEASE,
                reason,
            }));
            assert!(effects.iter().any(|e| matches!(e, Effect::Acquire { .. })));
            assert!(fetches(&effects).is_empty());
            let next = h.start_round(2, h.machine.latest_frame);
            assert!(has_start_turn(&next, 2));
            assert!(request_text(&next).contains("continuing with a new picture"));
            assert!(h.tick(20_000).is_empty());
        }
    }

    #[test]
    fn only_valid_waits_and_looks_count_and_every_intervention_resets_the_run() {
        for reset in [
            "change", "region", "input", "refused", "apps", "switch", "note", "zoom", "empty",
            "say", "resume",
        ] {
            let mut h = Harness::apps();
            h.start_task();
            for turn in 1..=4 {
                h.tick(3000);
                // New frames alone do not mean the visible content changed.
                h.input(moving_header(turn + 1, h.now));
                h.text(turn, "bad line\nlook\n");
                let text = request_text(&h.start_round(turn + 1, turn + 1));
                assert_eq!(text.contains("Waiting longer"), turn == 4, "{reset}");
            }
            match reset {
                "change" => {
                    h.text(5, "wait 2000\nlook\n");
                    h.tick(100);
                    h.change(6, h.now, true, 0.001);
                    h.tick(2000);
                }
                "region" => {
                    h.text(5, "look\n");
                    h.input(Input::Port(AgentPortEvent::Changed(ObserverUpdate {
                        frame: 6,
                        scene: scene(),
                        changed_since_fetch: Some(NormalizedRect {
                            x1: 0,
                            y1: 0,
                            x2: 50,
                            y2: 50,
                        }),
                        ..ObserverUpdate::default()
                    })));
                }
                "input" => {
                    h.text(5, "move 100 100\nlook\n");
                    h.result(1, ActionResult::Ok);
                    h.tick(400);
                }
                "refused" => {
                    h.text(5, "key alt+f4\n");
                }
                "apps" => {
                    h.text(5, "apps\n");
                    h.input(Input::Listed {
                        epoch: 1,
                        result: Ok("Local apps (* current)".into()),
                    });
                }
                "switch" => {
                    connect_switch(&mut h, 5, "switch Editor\n", "Editor");
                }
                "note" => {
                    h.text(5, "note \"42\"\nlook\n");
                }
                "zoom" => {
                    h.reply(5, "zoom 20 20 100 100\n");
                }
                "empty" => {
                    h.text_done(5, false);
                }
                "say" => {
                    h.input(Input::Say {
                        text: "Try the next one".into(),
                    });
                }
                "resume" => {
                    h.input(Input::Pause);
                    h.tick(80_000);
                    h.input(Input::Resume);
                }
                _ => unreachable!(),
            }
            let next = h.start_round(6, 6);
            assert!(has_start_turn(&next, 6), "{reset}");
            assert!(!request_text(&next).contains("Waiting longer"), "{reset}");
            assert!(h.machine.wait_run.is_none(), "{reset}");
        }
    }

    #[test]
    fn wait_ends_after_non_small_change_and_quiet() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "wait 5000\n");
        h.text_done(1, false);
        h.tick(20);
        let at = h.now;
        h.change(2, at, false, 0.1);
        let effects = h.tick(79);
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { .. })));
        let effects = h.tick(1);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 2, .. })));
    }

    #[test]
    fn careful_mode_allows_first_command_and_skips_the_rest() {
        let settings = TaskSettings {
            mode: TaskMode::Careful,
            ..TaskSettings::default()
        };
        let mut h = Harness::new(settings);
        h.start_task();
        let effects = h.text(1, "click 100 100 \"one\"\ntype \"two\"\n");
        assert_eq!(act_commands(&effects), vec![1]);
        assert!(has_cancel(&effects, 1));
        h.text_done(1, false);
        h.result(1, ActionResult::Ok);
        let effects = h.tick(400);
        assert!(effects
            .iter()
            .all(|effect| !matches!(effect, Effect::Act { command: 2, .. })));
    }

    #[test]
    fn out_of_range_coordinates_are_rejected_without_an_act() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let effects = h.text(1, "click 2000 100 \"outside\"\n");
        assert!(act_commands(&effects).is_empty());
        assert!(has_cancel(&effects, 1));
        h.text_done(1, false);
        let effects = h.tick(80);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 2, .. })));
        let effects = h.start_round(2, 2);
        assert!(!request_text(&effects).contains("No change was visible after the last command."));
    }

    #[test]
    fn noisy_or_absent_changes_do_not_reset_no_change_settling() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100 \"button\"\n");
        h.text_done(1, false);
        h.result(1, ActionResult::Ok);
        h.input(Input::Port(AgentPortEvent::Changed(ObserverUpdate {
            frame: 2,
            width: 1000,
            height: 1000,
            scene: scene(),
            last_change_at: None,
            last_click_reaction_at: None,
            last_click_effect_at: None,
            last_change_small: false,
            last_change_share: 0.0,
            changed_since_fetch: None,
        })));
        h.tick(200);
        h.input(Input::Port(AgentPortEvent::Changed(ObserverUpdate {
            frame: 3,
            width: 1000,
            height: 1000,
            scene: scene(),
            last_change_at: None,
            last_click_reaction_at: None,
            last_click_effect_at: None,
            last_change_small: false,
            last_change_share: 0.0,
            changed_since_fetch: None,
        })));
        let effects = h.tick(200);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 2, .. })));
    }

    #[test]
    fn browser_closes_and_strip_clicks_wait_until_the_tabs_stop_moving() {
        for (title, line, quiet) in [
            (GUIDE, "key ctrl+w", 250),
            (GUIDE, "replacetab", 250),
            ("Guide - Chromium", "click 120 10 \"x\"", 250),
            ("Guide — Mozilla Firefox", "click 120 21", 250),
            (GUIDE, "click 120 22", 80), // 44 desktop pixels at half scale.
            ("Editor", "click 120 10", 80),
            ("Editor", "key ctrl+w", 80),
        ] {
            let mut h = browser_task("Read it", browser_picture(1, START_PAGE));
            h.text(1, "look\n");
            h.round_with_picture(2, browser_picture(2, title), None);
            assert_eq!(act_commands(&h.text(2, &format!("{line}\n"))), [1]);
            h.text_done(2, false);
            h.result(1, ActionResult::Ok);
            h.change(3, h.now, false, 0.1);
            if quiet == 250 {
                h.tick(180);
                assert_eq!(h.machine.phase, Phase::Settling);
                h.change(4, h.now, true, 0.001);
            }
            assert_eq!(
                h.machine.next_deadline(),
                Some(h.now + Duration::from_millis(quiet)),
                "{line}"
            );
            h.tick(quiet - 1);
            assert_eq!(h.machine.phase, Phase::Settling);
            assert!(h
                .tick(1)
                .iter()
                .any(|e| matches!(e, Effect::Fetch { round: 3, .. })));
        }
    }

    #[test]
    fn only_the_last_successful_input_sets_the_tab_quiet_time() {
        for (result, quiet) in [(ActionResult::Ok, 80), (ActionResult::Stale, 250)] {
            let mut h = browser_task("Read it", browser_picture(1, START_PAGE));
            h.text(1, "click 120 10\nkey enter\n");
            h.text_done(1, false);
            h.result(1, ActionResult::Ok);
            assert_eq!(act_commands(&h.tick(120)), [2]);
            h.result(2, result);
            h.change(2, h.now, false, 0.1);
            assert_eq!(
                h.machine.next_deadline(),
                Some(h.now + Duration::from_millis(quiet))
            );
            assert!(h
                .tick(quiet)
                .iter()
                .any(|e| matches!(e, Effect::Fetch { round: 2, .. })));
        }
    }

    const NEW_TAB: &str = "New Tab - Google Chrome";

    #[test]
    fn web_page_stays_visible_until_the_next_model_picture() {
        let mut first = chrome_page(1, false, 20);
        first.scene.focused_window_title = Some(START_PAGE.into());
        let mut h = browser_task("Read", first);
        let check = |effects: Vec<Effect>, activity| {
            let current = view(&effects).unwrap();
            assert_eq!(current.activity.as_ref().unwrap().kind, activity);
            assert_eq!(current.page.as_deref(), Some("Start"));
        };
        h.reply(1, "key enter");
        h.ended(1, 10, 2);
        check(h.result(1, ActionResult::Ok), ActivityKind::Settle);
        check(h.tick(400), ActivityKind::Fetch);
        let loading = chrome_page(2, true, 20);
        check(h.round_with_picture(2, loading, None), ActivityKind::Wait);
        let mut content = chrome_page(3, false, 110);
        content.scene.focused_window_title = Some(GUIDE.into());
        check(
            h.change_with_scene(3, h.now, 0.6, content.scene.clone()),
            ActivityKind::Settle,
        );
        check(h.tick(80), ActivityKind::Fetch);
        let next = h.round_with_picture(2, content, None);
        assert!(has_start_turn(&next, 2));
        assert_eq!(view(&next).unwrap().page.as_deref(), Some("Harbor guide"));
        h.text(2, "look\n");
        assert_eq!(h.machine.view(h.now).page.as_deref(), Some("Harbor guide"));
        let blank = h.round_with_picture(3, browser_picture(4, NEW_TAB), None);
        assert!(view(&blank).unwrap().page.is_none());
    }

    #[test]
    fn switching_or_starting_an_application_clears_the_web_page_before_the_next_fetch() {
        for start in [false, true] {
            let mut h = apps_in("Chrome");
            h.input(Input::Start {
                text: "Edit".into(),
            });
            h.round_with_picture(1, browser_picture(1, GUIDE), None);
            assert_eq!(h.machine.view(h.now).page.as_deref(), Some("Harbor guide"));
            if start {
                h.text(1, "start Editor\n");
                let started = h.input(Input::AppStarted {
                    id: "editor".into(),
                    generation: "1".into(),
                });
                assert!(view(&started).unwrap().page.is_none());
            } else {
                h.text(1, "switch Editor\n");
            }
            let switched = h.input(connected(h.machine.run_epoch, "Editor", start));
            assert_eq!(h.machine.target, target("Editor"));
            assert!(view(&switched).unwrap().page.is_none());
        }
    }

    #[test]
    fn web_page_titles_keep_punctuation_in_names_and_prices() {
        for title in [
            "TCP/IP协议详解",
            "iPhone/iPad对比",
            "Node.js",
            "C#入门教程",
            "Vue.js中文文档",
            "现价1532.00元",
            "Re:Zero",
        ] {
            let page = browser_picture(1, &format!("{title} - Chromium"));
            assert_eq!(web_page_title(&page.scene).as_deref(), Some(title));
        }
    }

    #[test]
    fn web_errors_are_excluded_only_when_the_whole_title_is_an_error() {
        for title in [
            "unreachable.example",
            "https://unreachable.example/path?q=secret",
            "404",
            "599",
            "404 Not Found",
            "502 BAD GATEWAY",
            "403 forbidden",
            "503 Service Unavailable",
            "Privacy Error",
            "隐私设置错误",
            "ERROR",
        ] {
            let window = format!("(3) {title} - Google Chrome");
            let mut h = browser_task("Read", browser_picture(1, &window));
            assert!(h.machine.view(h.now).page.is_none(), "{title}");
            h.text(1, "done \"OK\"\n");
            assert!(h.machine.view(h.now).pages.is_empty(), "{title}");
        }
        for title in [
            "Fix 404 errors in nginx",
            "404 Not Found in nginx",
            "404 Forbidden",
            "200 OK",
            "Error handling",
        ] {
            let window = format!("{title} — Mozilla Firefox");
            let mut h = browser_task("Read", browser_picture(1, &window));
            assert_eq!(h.machine.view(h.now).page.as_deref(), Some(title));
            h.text(1, "done \"OK\"\n");
            assert_eq!(h.machine.view(h.now).pages, [title]);
        }
    }

    #[test]
    fn a_browser_title_never_supplies_the_typed_site() {
        for (text, site) in [
            ("search words", None),
            ("https://www.typed.example/path", Some("typed.example")),
        ] {
            let mut h = browser_task("Visit", browser_picture(1, "other.example - Chromium"));
            h.reply(1, &format!("key ctrl+l\ntype \"{text}\""));
            h.result(1, ActionResult::Ok);
            h.tick(120);
            assert_eq!(h.machine.activity().unwrap().site.as_deref(), site);
            h.result(2, ActionResult::Ok);
            let steps = h.machine.view(h.now).steps;
            assert!(steps[0].site.is_none());
            assert_eq!(steps[1].site.as_deref(), site);
        }
    }

    #[test]
    fn web_page_titles_exclude_loading_tabs_and_use_the_models_picture() {
        for title in [
            NEW_TAB,
            "新分頁 - Chromium",
            " - Chromium",
            "Untitled — Mozilla Firefox",
            "about:blank - Google Chrome",
            "www.google.com - Google Chrome",
            "search.smzdm.com/?s=SECRET - Chromium",
            "example.xyz:8080/a - Chromium",
            "intranet?token=SECRET - Chromium",
            "intranet#SECRET - Google Chrome",
            "localhost - Chromium",
            "User@host/SECRET - Chromium",
            "例え.jp/a?token=SECRET - Google Chrome",
            "https://user:pw@host/?token=SECRET — Mozilla Firefox",
            "Notes - Editor",
        ] {
            let mut h = browser_task("Read", browser_picture(1, title));
            assert!(h.machine.view(h.now).page.is_none(), "{title}");
            let end = h.text(1, "done \"OK\"\n");
            let json = serde_json::to_value(view(&end).unwrap()).unwrap();
            assert!(
                json.get("pages").is_none() && json.get("page").is_none(),
                "{title}"
            );
        }
        let mut h = browser_task(
            "Read",
            browser_picture(1, "(99+)  A\nB\u{7f}  — Mozilla Firefox"),
        );
        assert_eq!(h.machine.view(h.now).page.as_deref(), Some("AB"));
        h.text(1, "done ");
        h.change_with_scene(2, h.now, 0.01, browser_picture(2, GUIDE).scene);
        let end = h.text(1, "\"OK\"\n");
        assert_eq!(view(&end).unwrap().pages, ["AB"]);
        let long = format!("{} - Chromium", "长".repeat(100));
        assert_eq!(
            web_page_title(&browser_picture(1, &long).scene),
            Some("长".repeat(80))
        );
    }

    #[test]
    fn web_pages_only_include_the_starting_tab_if_used() {
        for (command, used) in [
            ("look", false),
            ("key ctrl+t", false),
            ("key ctrl+l", false),
            ("click 50 14", false),
            ("click 50 80", true),
            ("drag 30 60 90 70", true),
            ("scroll 30 60 down 1", true),
            ("type \"example.com\"", false),
            ("type \"words\"", true),
            ("zoom 20 40 90 80", true),
            ("note \"total\"", true),
            ("done \"OK\"", true),
        ] {
            let mut h = browser_task("Read", browser_picture(1, START_PAGE));
            let initial = h.machine.view(h.now);
            assert_eq!(initial.page.as_deref(), Some("Start"));
            assert!(initial.pages.is_empty());
            if !act_commands(&h.reply(1, command)).is_empty() {
                h.result(1, ActionResult::Ok);
            }
            assert_eq!(h.machine.view(h.now).pages == ["Start"], used, "{command}");
        }
        let mut h = browser_task("Read", browser_picture(1, START_PAGE));
        h.reply(1, "key ctrl+l\ntype \"example.com\\n\"");
        h.result(1, ActionResult::Ok);
        h.tick(120);
        h.result(2, ActionResult::Ok);
        h.result(3, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(2, browser_picture(2, GUIDE), None);
        assert_eq!(h.machine.view(h.now).pages, ["Harbor guide"]);
    }

    #[test]
    fn web_pages_distinguish_dates_versions_and_page_numbers_but_merge_stock_quotes() {
        for (first, second, same) in [
            ("2026年放假安排", "2027年放假安排", false),
            ("Release 1.151.1", "Release 1.150.0", false),
            ("第1页", "第2页", false),
            ("Chapter 1.2", "Chapter 1.3", false),
            ("Release +1.151.1", "Release +1.150.0", false),
            ("Change +2", "Change +3", false),
            ("Change -2.50", "Change +3.00", true),
            ("Change 2.50%", "Change -3.00%", true),
            (
                "贵州茅台 1532.00 4.00(0.26%)",
                "贵州茅台 1540.00 -12.00(-0.78%)",
                true,
            ),
        ] {
            let mut pages = WebPages::default();
            for title in [first, second] {
                pages.current = Some(title.into());
                pages.visit();
            }
            let expected = if same {
                vec![second]
            } else {
                vec![first, second]
            };
            assert_eq!(pages.titles, expected, "{first}");
        }
    }

    #[test]
    fn web_pages_keep_the_eight_latest_distinct_titles_across_restart() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for (i, title) in [
            "Old",
            "A",
            "B",
            "C",
            "D",
            "E",
            "F",
            "G",
            "贵州茅台 1532.00 4.00(0.26%)",
            "C",
            "贵州茅台 1540.00 12.00(0.78%)",
            "(12) D",
        ]
        .iter()
        .enumerate()
        {
            let n = i as u64 + 1;
            h.text(n, "look\n");
            h.round_with_picture(
                n + 1,
                browser_picture(n + 1, &format!("{title} - Chromium")),
                None,
            );
        }
        let pages = [
            "A",
            "B",
            "E",
            "F",
            "G",
            "C",
            "贵州茅台 1540.00 12.00(0.78%)",
            "D",
        ];
        let paused = h.input(Input::Pause);
        let data = serde_json::to_vec(saved(&paused).unwrap()).unwrap();
        let mut record: TaskRecord = serde_json::from_slice(&data).unwrap();
        assert_eq!(record.view.pages, pages);
        assert!(record.view.page.is_none());
        record.restart();
        h.machine = TaskMachine::restore(record, TaskSettings::default(), false, h.now, 0).unwrap();
        assert_eq!(h.machine.view(h.now).pages, pages);
    }

    #[test]
    fn confirming_an_answer_after_input_keeps_the_page_of_the_confirming_picture_last() {
        let mut h = browser_task("Read", browser_picture(1, START_PAGE));
        request_cleanup(&mut h);
        h.round_with_picture(2, browser_picture(2, GUIDE), None);
        let check = h.picture();
        h.text(2, "done\n");
        h.assert_picture(&check);
        assert_eq!(h.machine.view(h.now).pages, ["Start", "Harbor guide"]);
    }

    #[test]
    fn web_pages_freeze_with_the_answer_and_resume_on_more_work() {
        for follow in ["done", "ask", "say", "scroll"] {
            let mut h = browser_task("Read", browser_picture(1, NEW_TAB));
            h.reply(1, "key enter");
            h.result(1, ActionResult::Ok);
            h.tick(400);
            h.round_with_picture(2, browser_picture(2, GUIDE), None);
            let answer = h.text(2, "done \"OK\"\n");
            assert!(view(&answer).unwrap().tidying);
            let other = browser_picture(3, "Other tab - Google Chrome");
            h.round_with_picture(3, other, None);
            let tidying = h.machine.view(h.now);
            assert!(tidying.page.is_none());
            assert_eq!(tidying.pages, ["Harbor guide"]);
            if follow == "done" {
                h.text(3, "done\n");
                assert_eq!(h.machine.state, TaskState::Done);
                assert_eq!(h.machine.view(h.now).pages, tidying.pages);
                continue;
            }
            if follow == "scroll" {
                h.reply(3, "scroll 50 70 down 1");
                h.result(2, ActionResult::Ok);
                h.tick(400);
            } else {
                if follow == "ask" {
                    h.text(3, "ask \"More?\"\n");
                    assert_eq!(h.machine.reason, Some(PauseReason::Question));
                }
                h.input(Input::Say {
                    text: "More".into(),
                });
            }
            h.round_with_picture(4, browser_picture(4, "New results - Chromium"), None);
            assert_eq!(
                h.machine.view(h.now).pages.last().unwrap(),
                "New results",
                "{follow}"
            );
        }
    }

    #[test]
    fn web_fields_are_optional_on_old_records() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.reply(1, "type \"private\"");
        h.result(1, ActionResult::Ok);
        let data = serde_json::to_value(h.machine.record(h.now)).unwrap();
        let view = &data["view"];
        assert!(view.get("page").is_none() && view.get("pages").is_none());
        assert!(view["activity"].get("site").is_none() && view["steps"][0].get("site").is_none());
        let old: TaskRecord = serde_json::from_value(data).unwrap();
        assert!(old.view.pages.is_empty() && old.view.page.is_none());
        assert!(old.view.activity.unwrap().site.is_none() && old.view.steps[0].site.is_none());
    }

    fn focused_browser_picture(frame: u64, title: &str) -> Picture {
        let mut picture = browser_picture(frame, title);
        picture.scene.text_focus = TextFocus::Text;
        picture
    }

    fn typed_text(effects: &[Effect]) -> &str {
        assert_eq!(act_commands(effects).len(), 1);
        effects
            .iter()
            .find_map(|e| match e {
                Effect::Act {
                    action: AgentAction::Type { text },
                    ..
                } => Some(text.as_str()),
                _ => None,
            })
            .expect("expected type")
    }

    fn assert_ctrl_l(effects: &[Effect]) {
        assert_eq!(act_commands(effects).len(), 1);
        assert!(effects.iter().any(|e| matches!(
            e, Effect::Act { action: AgentAction::Key { keysyms }, .. } if keysyms.as_slice() == [CTRL_L, LOWER_L]
        )));
    }

    fn assert_return(effects: &[Effect]) {
        assert_eq!(act_commands(effects).len(), 1);
        assert!(effects.iter().any(|e| matches!(
            e, Effect::Act { action: AgentAction::Key { keysyms }, .. } if keysyms.as_slice() == [KEY_Return]
        )));
    }

    #[test]
    fn an_address_typed_after_the_automatic_address_bar_focus_has_a_site() {
        let mut h = browser_task("Visit", browser_picture(1, GUIDE));
        let focus = h.reply(1, "type \"https://www.boc.cn/a?q=1\"\nkey enter");
        assert!(focus.iter().any(|e| matches!(
            e, Effect::Act { action: AgentAction::Key { keysyms }, .. } if keysyms.as_slice() == [CTRL_L, LOWER_L]
        )));
        h.result(1, ActionResult::Ok);
        let typing = h.tick(120);
        assert_eq!(typed_text(&typing), "https://www.boc.cn/a?q=1");
        let typed = h.result(2, ActionResult::Ok);
        let steps = &view(&typed).unwrap().steps;
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].site.as_deref(), Some("boc.cn"));
    }

    #[test]
    fn web_sites_use_focus_before_typing_and_never_future_inputs() {
        for (title, before, text, after, expected) in [
            (
                NEW_TAB,
                "",
                "https://www.Example.com:8080/a?q=1#b",
                "",
                Some("example.com"),
            ),
            (NEW_TAB, "", "boc.cn\n", "", Some("boc.cn")),
            (
                GUIDE,
                "key ctrl+l",
                "https://boc.cn",
                "key enter",
                Some("boc.cn"),
            ),
            (GUIDE, "click 50 14", "www.BOC.cn/a\n", "", Some("boc.cn")),
            (
                GUIDE,
                "key alt+d",
                "sub.example.net",
                "",
                Some("sub.example.net"),
            ),
            (GUIDE, "key f6", "https://user:pw@host/", "", None),
            (NEW_TAB, "", "www.user@example.org\n", "", None),
            (NEW_TAB, "", "search words\n", "", None),
            (NEW_TAB, "", "one.org\ntwo.org", "", None),
            (NEW_TAB, "", "not.a.guess", "", None),
            (GUIDE, "", "password", "", None),
            ("Editor", "key ctrl+l", "https://www.boc.cn", "", None),
        ] {
            let mut h = browser_task("Visit", browser_picture(1, title));
            let line = Command::Type { text: text.into() }.source();
            let mut effects = h.reply(1, &format!("{before}\n{line}\n{after}"));
            // The address bar is selected first, by the model or by iVnc.
            let mut id = 1;
            while !effects.iter().any(|e| {
                matches!(
                    e,
                    Effect::Act {
                        action: AgentAction::Type { .. },
                        ..
                    }
                )
            }) {
                h.result(id, ActionResult::Ok);
                effects = h.tick(120);
                id += 1;
                assert!(id < 4, "{line}");
            }
            let typed = typed_text(&effects);
            let activity = h.machine.activity().unwrap();
            assert_eq!(activity.site.as_deref(), expected, "{line}");
            assert_eq!(
                activity.label,
                Some(format!("type {} characters", typed.chars().count()))
            );
            let result = h.result(id, ActionResult::Ok);
            let step = view(&result).unwrap().steps.last().unwrap();
            assert_eq!(step.kind, "type");
            assert_eq!(step.site, activity.site);
            assert_eq!(Some(&step.text), activity.label.as_ref());
            assert_eq!(
                serde_json::to_value(step).unwrap().get("site").is_some(),
                expected.is_some()
            );
        }
        // A focused field of the page takes the address, whatever comes later.
        let mut h = browser_task("Visit", focused_browser_picture(1, GUIDE));
        let typing = h.reply(1, "type \"https://www.boc.cn\"\nkey ctrl+l");
        assert_eq!(typed_text(&typing), "https://www.boc.cn");
        assert!(h.machine.activity().unwrap().site.is_none());
        assert_eq!(h.machine.view(h.now).pages.len(), 0);
        h.result(1, ActionResult::Ok);
        assert_eq!(h.machine.view(h.now).pages, ["Harbor guide"]);
        let mut picture = browser_picture(1, NEW_TAB);
        picture.scene.text_focus = TextFocus::Password;
        let mut h = browser_task("Visit", picture);
        h.reply(1, r#"type "example.com""#);
        assert!(h.machine.activity().unwrap().site.is_none());
    }

    #[test]
    fn web_metadata_stays_out_of_model_messages_and_typed_addresses_out_of_history() {
        use super::super::context::RoundPrompt;
        let mut h = Harness::new(TaskSettings::default());
        h.machine.set_utc_offset(Some(0));
        h.input(Input::Start {
            text: "Reload".into(),
        });
        let mut expected = TaskSettings::default().context(false);
        expected.history.utc_offset = Some(0);
        expected.history.add_user_event(Some("Reload"), 0);
        let title = "(3) News — Mozilla Firefox";
        let check = |h: &mut Harness, turn, expected: &TaskContext, notices: &[String], ms| {
            let page = browser_picture(turn, title);
            let effects = h.round_with_picture(turn, page.clone(), None);
            assert_eq!(
                request(&effects),
                &expected.build_request(RoundPrompt {
                    picture: Some(&page),
                    list_cleanup: false,
                    zoom: None,
                    tab_strip: None,
                    elapsed: Duration::from_millis(ms),
                    changed_since_fetch: None,
                    notices,
                    other_apps: None,
                    effort: None,
                })
            );
        };
        check(&mut h, 1, &expected, &[], 0);
        let address = "https://www.Example.com/a?token=SECRET";
        let hidden = |json: String| {
            assert!(!json.contains("token") && !json.contains("SECRET") && !json.contains("/a"));
        };
        assert_eq!(
            act_commands(&h.reply(1, &format!("key ctrl+l\ntype \"{address}\\n\"\nkey enter"))),
            [1]
        );
        h.result(1, ActionResult::Ok);
        let typing = h.tick(120);
        assert_eq!(typed_text(&typing), address);
        hidden(serde_json::to_string(view(&typing).unwrap()).unwrap());
        assert_return(&h.result(2, ActionResult::Ok));
        h.result(3, ActionResult::Ok);
        h.tick(400);
        expected.push_round(RoundRecord {
            assistant_text: format!("key ctrl+l\ntype \"{address}\"\nkey enter"),
            results: ["key ctrl+l", "type 38 characters", "key enter"]
                .map(|command| RoundResult {
                    command: command.into(),
                    outcome: "ok".into(),
                })
                .into(),
            ..Default::default()
        });
        check(
            &mut h,
            2,
            &expected,
            &["No change was visible after the last command.".into()],
            520,
        );
        let end = h.text(2, "done \"Ready\"\n");
        let done = view(&end).unwrap();
        assert_eq!(done.state, TaskState::Done);
        assert!(done.page.is_none());
        assert_eq!(done.pages, ["News"]);
        assert_eq!(done.steps[1].site.as_deref(), Some("example.com"));
        hidden(serde_json::to_string(done).unwrap());
        let json = serde_json::to_string(saved(&end).unwrap()).unwrap();
        let record: TaskRecord = serde_json::from_str(&json).unwrap();
        hidden(json);
        assert_eq!(record.view.pages, done.pages);
        assert_eq!(record.view.steps, done.steps);
        let later = super::super::conversation::context(&[record], None).unwrap();
        assert!(!later.contains("News") && !later.contains("example.com"));
        hidden(later);
    }

    #[test]
    fn an_address_can_be_the_first_input_and_submits_once() {
        for (reply, address) in [
            (
                r#"type "https://www.dangdang.com\n""#,
                "https://www.dangdang.com",
            ),
            (
                r#"type "http://www.weather.com.cn"\n"#,
                "http://www.weather.com.cn",
            ),
            (
                "type \"https://www.baidu.com\r\n  \"",
                "https://www.baidu.com",
            ),
            (
                "type \"https://www.12306.cn/index/\nkey enter",
                "https://www.12306.cn/index/",
            ),
            (r#"type "www.example.test   \n""#, "www.example.test"),
            (r#"type "三体 全集 价格\n""#, "三体 全集 价格"),
            (r#"type "map.baidu.com\n""#, "map.baidu.com"),
            (r#"type "example.org/a?b=c\n""#, "example.org/a?b=c"),
            (r#"type "EXAMPLE.NET:80/a\n""#, "EXAMPLE.NET:80/a"),
            (r#"type "localhost:8080\n""#, "localhost:8080"),
            (
                r#"type "https://intranet/@上海\n""#,
                "https://intranet/@上海",
            ),
        ] {
            let mut h = browser_task("Visit", browser_picture(1, NEW_TAB));
            assert_ctrl_l(&h.reply(1, reply));
            assert!(act_commands(&h.result(1, ActionResult::Ok)).is_empty());
            assert_eq!(typed_text(&h.tick(120)), address, "{reply}");
            assert_return(&h.result(2, ActionResult::Ok));
            assert!(act_commands(&h.result(3, ActionResult::Ok)).is_empty());
            let round = h.machine.round.as_ref().unwrap();
            assert!(round.submitted_after_typing());
            assert_eq!(round.valid_commands, 2);
            assert_eq!(round.records.len(), 2);
            assert_eq!(h.machine.steps.len(), 2);
            assert_eq!(
                h.machine.steps[0].text,
                format!("type {} characters", address.chars().count())
            );
            assert_eq!(h.machine.steps[1].text, "key enter");
            h.tick(400);
            let history = request_text(&h.round_with_picture(2, browser_picture(2, GUIDE), None));
            assert!(history.contains(&format!("type \"{address}\"\nkey enter")));
            assert!(!history.contains("key ctrl+l"));
        }
    }

    #[test]
    fn an_unfocused_browser_submits_the_first_address_once() {
        for title in [
            NEW_TAB,
            "ERR_CONNECTION_TIMED_OUT - Google Chrome",
            GUIDE,
            "Site - Chromium",
            "Site — Mozilla Firefox",
        ] {
            for reply in [
                r#"type "https://x\n""#,
                "type \"https://x\"\nkey enter",
                "type \"https://x   \\n\"\nkey enter",
            ] {
                let mut h = browser_task("Visit", browser_picture(1, title));
                assert_ctrl_l(&h.reply(1, reply));
                assert!(act_commands(&h.result(1, ActionResult::Ok)).is_empty());
                h.change_with_scene(2, h.now, 0.01, focused_browser_picture(2, title).scene);
                assert!(act_commands(&h.tick(119)).is_empty());
                assert_eq!(typed_text(&h.tick(1)), "https://x");
                assert_return(&h.result(2, ActionResult::Ok));
                assert!(act_commands(&h.result(3, ActionResult::Ok)).is_empty());
                let round = h.machine.round.as_ref().unwrap();
                assert!(round.submitted_after_typing());
                assert_eq!(round.assistant_lines, [r#"type "https://x""#, "key enter"]);
                assert_eq!(round.input_lines_seen, 2);
                assert_eq!(h.machine.steps_in_quota, 2);
                assert_eq!(h.machine.phase, Phase::Settling);
            }
        }
    }

    #[test]
    fn focusing_the_address_bar_shares_the_type_step_and_does_not_submit_by_itself() {
        for (title, text) in [(GUIDE, "example.org"), (NEW_TAB, "train times")] {
            let mut h = browser_task("Visit", browser_picture(1, title));
            h.machine.settings.mode = TaskMode::Careful;
            h.machine.settings.step_limit = 1;
            assert_ctrl_l(&h.reply(1, &format!("type \"{text}\"")));
            assert_eq!(h.machine.round.as_ref().unwrap().input_lines_seen, 1);
            h.result(1, ActionResult::Ok);
            assert!(h.machine.steps.is_empty());
            assert_eq!(typed_text(&h.tick(120)), text);
            assert!(act_commands(&h.result(2, ActionResult::Ok)).is_empty());
            assert_eq!(h.machine.reason, Some(PauseReason::Limit));
            assert_eq!(h.machine.steps.len(), 1);
            assert_eq!(h.machine.steps[0].kind, "type");
        }
        let mut h = browser_task("Visit", browser_picture(1, GUIDE));
        h.machine.settings.mode = TaskMode::Careful;
        h.machine.settings.step_limit = 2;
        assert_ctrl_l(&h.reply(1, "type \"example.org\\n\"\nkey enter"));
        h.result(1, ActionResult::Ok);
        assert_eq!(typed_text(&h.tick(120)), "example.org");
        assert_return(&h.result(2, ActionResult::Ok));
        h.result(3, ActionResult::Ok);
        assert_eq!(h.machine.reason, Some(PauseReason::Limit));
        assert_eq!(h.machine.steps.len(), 2);
    }

    #[test]
    fn automatic_address_focus_requires_no_field_in_the_picture_or_before_typing() {
        for focus in [TextFocus::Text, TextFocus::Password, TextFocus::Unknown] {
            let mut picture = browser_picture(1, GUIDE);
            picture.scene.text_focus = focus;
            let mut h = browser_task("Visit", picture);
            h.change_with_scene(2, h.now, 0.01, browser_picture(2, GUIDE).scene);
            assert_eq!(
                typed_text(&h.reply(1, r#"type "example.org\n""#)),
                "example.org\n"
            );
        }
        for (waiting, focus) in [(false, TextFocus::Text), (true, TextFocus::Password)] {
            let mut h = browser_task("Visit", browser_picture(1, GUIDE));
            if waiting {
                h.reply(1, "wait 50\ntype \"example.org\\n\"");
            }
            let mut latest = browser_picture(2, GUIDE).scene;
            latest.text_focus = focus;
            h.change_with_scene(2, h.now, 0.01, latest);
            let effects = if waiting {
                h.tick(50)
            } else {
                h.reply(1, r#"type "example.org\n""#)
            };
            assert_eq!(typed_text(&effects), "example.org\n");
            assert!(act_commands(&h.result(1, ActionResult::Ok)).is_empty());
        }
    }

    #[test]
    fn only_non_input_commands_can_precede_automatic_address_focus() {
        let mut h = browser_task("Visit", browser_picture(1, GUIDE));
        h.reply(
            1,
            "note \"next site\"\nwait 50\ntype \"example.org\\n\"\nkey enter",
        );
        assert_ctrl_l(&h.tick(50));
        h.result(1, ActionResult::Ok);
        assert_eq!(typed_text(&h.tick(120)), "example.org");
        assert_return(&h.result(2, ActionResult::Ok));
        assert!(act_commands(&h.result(3, ActionResult::Ok)).is_empty());

        for queued in [true, false] {
            let mut h = browser_task("Visit", browser_picture(1, GUIDE));
            let effects = if queued {
                h.reply(1, "scroll 30 50 down\ntype \"example.org\\n\"");
                h.result(1, ActionResult::Ok)
            } else {
                h.text(1, "scroll 30 50 down\n");
                h.result(1, ActionResult::Ok);
                h.reply(1, r#"type "example.org\n""#)
            };
            assert_eq!(typed_text(&effects), "example.org\n");
        }
    }

    #[test]
    fn other_text_and_other_windows_keep_the_entire_input() {
        for text in [
            "train times",
            "上海\n",
            "find it   \n",
            "3.14\n",
            "file.txt\n",
            "me@example.com\n",
            "www.user@example.org\n",
            "https://example.com/a b\n",
            "example.org\nexample.com\n",
            "example.org\n\n",
            "example.org\n  \n",
            "example.org:bad\n",
            "bad..example.org\n",
            "word,example.org\n",
            "https://\n",
            "example.org\t\n",
        ] {
            let mut h = browser_task("Visit", browser_picture(1, GUIDE));
            let line = Command::Type { text: text.into() }.source();
            assert_eq!(typed_text(&h.reply(1, &line)), text);
            assert!(act_commands(&h.result(1, ActionResult::Ok)).is_empty());
            assert_eq!(h.machine.phase, Phase::Settling);
        }
        for text in ["one\ntwo\n", "one\n\n", " \n", "one\t"] {
            let mut h = browser_task("Visit", browser_picture(1, NEW_TAB));
            let line = Command::Type { text: text.into() }.source();
            assert_eq!(typed_text(&h.reply(1, &line)), text);
        }
        let mut h = browser_task("Visit", focused_browser_picture(1, GUIDE));
        assert_eq!(
            typed_text(&h.reply(1, r#"type "example.org\n""#)),
            "example.org\n"
        );
        let mut h = browser_task("Visit", browser_picture(1, NEW_TAB));
        h.reply(1, "click 50 40\ntype \"example.org\\n\"");
        h.result(1, ActionResult::Ok);
        assert_eq!(typed_text(&h.tick(120)), "example.org");
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        assert_eq!(
            typed_text(&h.reply(1, r#"type "example.org\n""#)),
            "example.org\n"
        );
        assert!(act_commands(&h.result(1, ActionResult::Ok)).is_empty());
    }

    #[test]
    fn only_the_next_input_can_duplicate_a_generated_return() {
        let mut h = browser_task("Visit", focused_browser_picture(1, NEW_TAB));
        h.text(1, "type \"example.org\\n\"\n");
        assert_return(&h.result(1, ActionResult::Ok));
        h.result(2, ActionResult::Ok);
        h.reply(1, "wait 50\nkey return\nkey enter\n");
        h.tick(120);
        assert_return(&h.tick(50));
        h.result(3, ActionResult::Ok);
        let round = h.machine.round.as_ref().unwrap();
        assert_eq!(
            round.assistant_lines,
            [r#"type "example.org""#, "key enter", "wait 50", "key enter"]
        );
        assert_eq!(round.records.len(), 4);
        assert_eq!(round.input_lines_seen, 3);
        assert_eq!(round.valid_commands, 4);

        let mut h = browser_task("Visit", focused_browser_picture(1, NEW_TAB));
        h.reply(1, "type \"example.org\\n\"\nmove 40 70\nkey enter");
        h.result(1, ActionResult::Ok);
        h.result(2, ActionResult::Ok);
        assert_eq!(act_commands(&h.tick(120)), [3]);
        assert_return(&h.result(3, ActionResult::Ok));

        let mut h = browser_task("Visit", focused_browser_picture(1, NEW_TAB));
        h.reply(1, r#"type "example.org\n""#);
        h.result(1, ActionResult::Ok);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(2, browser_picture(2, GUIDE), None);
        assert_return(&h.reply(2, "key enter"));
    }

    #[test]
    fn address_submission_checks_queued_and_in_flight_focus_inputs() {
        use CoordinateSpace::{ImagePixels, Normalized};
        for (space, input, submit) in [
            (ImagePixels, "click 50 14", true),
            (ImagePixels, "click 50 15", false),
            (ImagePixels, "click 50 14 right", false),
            (ImagePixels, "click 50 14 ctrl", false),
            (ImagePixels, "click 50 14 double", false),
            (ImagePixels, "click 50 70", false),
            (Normalized, "click 500 124", true),
            (Normalized, "click 500 125", false),
            (ImagePixels, "key tab", false),
            (ImagePixels, "key alt+tab", false),
        ] {
            let mut h = browser_task("Visit", browser_picture(1, GUIDE));
            h.machine.settings.coordinate_space = space;
            h.text(1, &format!("{input}\n"));
            h.reply(1, r#"type "example.org\n""#);
            h.result(1, ActionResult::Ok);
            let effects = h.tick(120);
            assert_eq!(
                typed_text(&effects),
                if submit {
                    "example.org"
                } else {
                    "example.org\n"
                },
                "{input}"
            );
            assert_eq!(
                act_commands(&h.result(2, ActionResult::Ok)).len(),
                usize::from(submit)
            );
        }
        for key in ["ctrl+l", "ctrl+t", "alt+d", "F6"] {
            let mut h = browser_task("Visit", browser_picture(1, "Site — Mozilla Firefox"));
            h.reply(
                1,
                &format!("click 50 70\nkey {key}\ntype \"example.org\\n\""),
            );
            h.result(1, ActionResult::Ok);
            h.tick(120);
            h.result(2, ActionResult::Ok);
            assert_eq!(typed_text(&h.tick(120)), "example.org", "{key}");
            assert_return(&h.result(3, ActionResult::Ok));
        }
    }

    #[test]
    fn address_focus_survives_rounds_but_skipped_and_withheld_inputs_do_not_count() {
        let mut h = browser_task("Visit", browser_picture(1, GUIDE));
        h.reply(1, "click 50 70\nkey ctrl+l\ntype \"example.org\\n\"");
        h.result(1, ActionResult::Ok);
        h.change_with_scene(2, h.now, 0.5, browser_picture(2, GUIDE).scene);
        let round = h.machine.round.as_ref().unwrap();
        assert_eq!(round.records.len(), 4);
        assert!(round.records[1..]
            .iter()
            .all(|r| r.outcome == CommandOutcome::Skipped));
        h.tick(400);
        h.round_with_picture(2, browser_picture(2, GUIDE), None);
        h.reply(2, "move 40 60\ntype \"example.org\\n\"");
        assert_eq!(typed_text(&h.result(2, ActionResult::Ok)), "example.org\n");
        assert!(act_commands(&h.result(3, ActionResult::Ok)).is_empty());

        h.tick(400);
        h.round_with_picture(3, browser_picture(3, GUIDE), None);
        h.reply(3, "replacetab");
        h.result(4, ActionResult::Ok);
        h.tick(400);
        h.round_with_picture(4, browser_picture(4, GUIDE), None);
        assert!(act_commands(&h.reply(4, "key ctrl+w")).is_empty());
        h.round_with_picture(5, focused_browser_picture(5, GUIDE), None);
        assert_eq!(
            typed_text(&h.reply(5, r#"type "example.org\n""#)),
            "example.org"
        );
        assert_return(&h.result(5, ActionResult::Ok));
    }

    #[test]
    fn a_window_or_app_switch_loses_address_bar_focus() {
        let mut h = browser_task("Visit", browser_picture(1, GUIDE));
        h.reply(1, "key ctrl+l");
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let mut other = focused_browser_picture(2, GUIDE);
        other.scene.focused_window_key = Some(uuid::Uuid::from_u128(20));
        h.round_with_picture(2, other, None);
        assert_eq!(
            typed_text(&h.reply(2, r#"type "example.org\n""#)),
            "example.org\n"
        );

        let mut h = Harness::apps();
        h.start_task();
        connect_switch(&mut h, 1, "switch Editor\n", "Editor");
        h.round_with_picture(2, focused_browser_picture(2, GUIDE), None);
        assert_eq!(
            typed_text(&h.reply(2, r#"type "example.org\n""#)),
            "example.org\n"
        );
    }

    #[test]
    fn the_batch_limit_admits_the_whole_address_pair_and_charges_both_inputs() {
        for (mode, moves) in [
            (TaskMode::Careful, 0),
            (TaskMode::Balanced, 4),
            (TaskMode::Balanced, 5),
        ] {
            let mut h = browser_task("Visit", focused_browser_picture(1, NEW_TAB));
            h.machine.settings.mode = mode;
            let mut reply = "move 40 50\n".repeat(moves);
            reply.push_str("type \"example.org\\n\"\nkey enter\nkey tab\n");
            let mut effects = h.reply(1, &reply);
            for n in 1..=moves as u64 {
                effects = h.result(n, ActionResult::Ok);
            }
            assert_eq!(typed_text(&effects), "example.org");
            assert_return(&h.result(moves as u64 + 1, ActionResult::Ok));
            assert!(act_commands(&h.result(moves as u64 + 2, ActionResult::Ok)).is_empty());
            let round = h.machine.round.as_ref().unwrap();
            assert!(round.submitted_after_typing());
            assert_eq!(round.records.len(), moves + 3);
            assert!(round.records.iter().any(|r| {
                r.outcome == CommandOutcome::Skipped && r.command.source() == "key tab"
            }));
        }
        let mut h = browser_task("Visit", browser_picture(1, NEW_TAB));
        h.machine.settings.step_limit = 1;
        assert!(act_commands(&h.reply(1, r#"type "example.org\n""#)).is_empty());
        assert_eq!(h.machine.reason, Some(PauseReason::Limit));
        assert!(h.machine.steps.is_empty());
    }

    #[test]
    fn interrupting_automatic_address_focus_discards_the_text_and_enter() {
        for input in [
            Input::Stop,
            Input::Pause,
            Input::Port(AgentPortEvent::Preempted {
                lease: LEASE,
                command: None,
                escape: false,
            }),
        ] {
            let mut h = browser_task("Visit", browser_picture(1, GUIDE));
            assert_ctrl_l(&h.reply(1, r#"type "https://x\n""#));
            assert!(act_commands(&h.result(1, ActionResult::Ok)).is_empty());
            assert!(act_commands(&h.input(input)).is_empty());
            assert!(act_commands(&h.tick(500)).is_empty());
            assert_ne!(h.machine.state, TaskState::Running);
            assert!(h.machine.steps.is_empty());
        }
        for change_focus in [false, true] {
            let mut h = browser_task("Visit", browser_picture(1, GUIDE));
            assert_ctrl_l(&h.reply(1, r#"type "https://x\n""#));
            h.result(1, ActionResult::Ok);
            let mut other = browser_picture(2, GUIDE).scene;
            if change_focus {
                other.focused_window_key = Some(uuid::Uuid::from_u128(20));
            } else {
                other.window_count += 1;
            }
            assert!(act_commands(&h.change_with_scene(2, h.now, 0.01, other)).is_empty());
            assert!(act_commands(&h.tick(500)).is_empty());
            assert_eq!(h.machine.next_command, 2);
            let history = request_text(&h.round_with_picture(2, browser_picture(3, GUIDE), None));
            assert!(history.contains("key ctrl+l -> ok"));
            assert!(history.contains("type 9 characters -> skipped"));
            assert!(!history.contains("https://x"));
        }
    }

    #[test]
    fn failed_automatic_address_focus_stops_the_batch() {
        let mut h = browser_task("Visit", browser_picture(1, GUIDE));
        assert_ctrl_l(&h.reply(1, "type \"https://x\"\nkey enter\nkey ctrl+w"));
        let rejected = h.result(1, ActionResult::Rejected("focus_changed".into()));
        assert!(act_commands(&rejected).is_empty());
        assert!(act_commands(&h.tick(400)).is_empty());
        assert_eq!(h.machine.steps.len(), 1);
        assert_eq!(h.machine.steps[0].text, "key ctrl+l");
        let history = request_text(&h.round_with_picture(2, browser_picture(2, GUIDE), None));
        assert!(history.contains("key ctrl+l -> rejected: focus_changed"));
        assert!(history.contains("type 9 characters -> skipped"));
        assert!(history.contains("key enter -> skipped"));
        assert!(!history.contains("https://x"));
    }

    #[test]
    fn takeover_after_typing_discards_the_pending_return() {
        let mut h = browser_task("Visit", focused_browser_picture(1, NEW_TAB));
        assert_eq!(
            typed_text(&h.reply(1, r#"type "example.org\n""#)),
            "example.org"
        );
        // Take control between recording the completed type and servicing the queue.
        let mut effects = Vec::new();
        h.machine
            .action_result(1, ActionResult::Ok, h.now, &mut effects);
        assert_eq!(h.machine.steps[0].result, StepResult::Ok);
        assert!(act_commands(&effects).is_empty());
        let takeover = h.input(Input::Port(AgentPortEvent::Preempted {
            lease: LEASE,
            command: None,
            escape: false,
        }));
        assert_eq!(h.machine.reason, Some(PauseReason::Takeover));
        assert!(act_commands(&takeover).is_empty());
        assert!(act_commands(&h.tick(500)).is_empty());
    }

    fn start_input_after_typing(command: &str) -> Harness {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, &format!("type \"FS-294806\"\n{command}\n"));
        h.text_done(1, false);
        assert_eq!(act_commands(&h.result(1, ActionResult::Ok)), [2]);
        h
    }

    #[test]
    fn submit_waits_for_the_confirmation_after_a_late_text_paint() {
        for command in ["click 400 300 \"Save reference\"", "key Enter"] {
            let mut h = start_input_after_typing(command);
            h.tick(90);
            h.change(2, h.now, false, 0.01); // The typed text appears during the submit.
            h.tick(30);
            h.result(2, ActionResult::Ok);
            assert_eq!(
                h.machine.next_deadline(),
                Some(h.now + Duration::from_millis(250))
            );
            h.tick(170);
            assert_eq!(h.machine.phase, Phase::Settling, "{command}");
            h.change(3, h.now, false, 0.01); // Confirmation, 200 ms after the text.
            assert_eq!(
                h.machine.next_deadline(),
                Some(h.now + Duration::from_millis(250))
            );
            h.tick(249);
            assert_eq!(h.machine.phase, Phase::Settling);
            let effects = h.tick(1);
            assert_eq!(
                effects
                    .iter()
                    .filter(|e| matches!(e, Effect::Fetch { round: 2, .. }))
                    .count(),
                1
            );
            assert!(request_text(&h.start_round(2, 3)).contains("[frame 3 "));
        }
    }

    #[test]
    fn submit_uses_the_last_two_successful_inputs_only() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(
            1,
            "type \"FS-294806\"\nwait 50\nnote \"reference\"\ndraw circle 100 100 20\nkey Return\n",
        );
        h.text_done(1, false);
        h.result(1, ActionResult::Ok);
        assert_eq!(act_commands(&h.tick(50)), [2]);
        h.result(2, ActionResult::Ok);
        h.change(2, h.now, false, 0.01);
        assert_eq!(
            h.machine.next_deadline(),
            Some(h.now + EXTENDED_SETTLE_QUIET)
        );

        for command in [
            "click 400 300 right",
            "click 400 300 double",
            "key Shift+Enter",
        ] {
            let mut h = start_input_after_typing(command);
            h.result(2, ActionResult::Ok);
            h.change(2, h.now, false, 0.01);
            assert_eq!(
                h.machine.next_deadline(),
                Some(h.now + SETTLE_QUIET),
                "{command}"
            );
        }

        let mut h = start_input_after_typing("move 400 300\nclick 400 300");
        assert_eq!(act_commands(&h.result(2, ActionResult::Ok)), [3]);
        h.result(3, ActionResult::Ok);
        h.change(2, h.now, false, 0.01);
        assert_eq!(h.machine.next_deadline(), Some(h.now + SETTLE_QUIET));
    }

    #[test]
    fn submit_extends_only_effective_changes() {
        let mut h = start_input_after_typing("click 400 300");
        h.result(2, ActionResult::Ok);
        assert_eq!(
            h.machine.settle_deadline(),
            Some((h.now + SETTLE_NO_CHANGE, SettleCompletion::NoChange))
        );
        h.tick(90);
        h.change(2, h.now, true, 0.001);
        assert_eq!(
            h.machine.settle_deadline(),
            Some((h.now + SETTLE_NO_CHANGE, SettleCompletion::SmallOnly))
        );

        let mut h = start_input_after_typing("click 400 300\nkey Tab");
        h.result(2, ActionResult::Ok);
        assert_eq!(act_commands(&h.tick(120)), [3]);
        h.result(3, ActionResult::Stale);
        assert_eq!(
            h.machine.settle_deadline(),
            Some((h.now + SETTLE_QUIET, SettleCompletion::Short))
        );
    }

    #[test]
    fn submit_settling_still_stops_at_the_maximum() {
        let mut h = start_input_after_typing("key Enter");
        h.result(2, ActionResult::Ok);
        let limit = h.now + SETTLE_MAX;
        for frame in 2..=3 {
            h.change(frame, h.now, false, 0.01);
            h.tick(200);
        }
        h.change(4, h.now, false, 0.01);
        assert_eq!(h.machine.next_deadline(), Some(limit));
        h.tick(199);
        assert_eq!(h.machine.phase, Phase::Settling);
        assert!(h
            .tick(1)
            .iter()
            .any(|e| matches!(e, Effect::Fetch { round: 2, .. })));
    }

    #[test]
    fn a_late_submit_confirmation_replaces_the_picture_before_text() {
        let mut h = start_input_after_typing("click 400 300");
        h.result(2, ActionResult::Ok);
        h.change(2, h.now, false, 0.01);
        h.tick(250);
        assert!(has_start_turn(&h.start_round(2, 2), 2));
        h.tick(20);
        assert!(!has_cancel(&h.input(moving_header(3, h.now)), 2));
        h.tick(20);
        assert!(!has_cancel(&h.change(4, h.now, true, 0.001), 2));
        h.tick(20);
        assert!(has_cancel(&h.change(5, h.now, false, 0.01), 2));
        assert!(h
            .tick(80)
            .iter()
            .any(|e| matches!(e, Effect::Fetch { round: 2, .. })));
        let retry = h.start_round(2, 5);
        assert!(has_start_turn(&retry, 3));
        assert!(request_text(&retry).contains("[frame 5 "));
        h.tick(20);
        assert!(!has_cancel(&h.change(6, h.now, false, 0.4), 3));
    }

    #[test]
    fn click_and_type_alone_settle_after_80ms_quiet() {
        for command in ["click 100 100 \"button\"", "type \"FS-294806\""] {
            let mut h = Harness::new(TaskSettings::default());
            h.start_task();
            h.text(1, &format!("{command}\n"));
            h.text_done(1, false);
            h.result(1, ActionResult::Ok);
            h.tick(100);
            h.change(2, h.now, false, 0.1);
            assert_eq!(h.machine.next_deadline(), Some(h.now + SETTLE_QUIET));
            assert!(h
                .tick(80)
                .iter()
                .any(|e| matches!(e, Effect::Fetch { round: 2, .. })));
        }
    }

    #[test]
    fn typing_in_the_previous_round_does_not_extend_click_settling() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100 \"field\"\ntype \"FS-294806\"\n");
        h.text_done(1, false);
        h.result(1, ActionResult::Ok);
        assert_eq!(act_commands(&h.tick(120)), [2]);
        h.result(2, ActionResult::Ok);
        h.change(2, h.now, false, 0.01);
        h.tick(80);
        assert!(has_start_turn(&h.start_round(2, 2), 2));
        h.text(2, "click 400 300 \"Save reference\"\n");
        h.text_done(2, false);
        h.result(3, ActionResult::Ok);
        h.change(3, h.now, false, 0.01);
        assert_eq!(h.machine.next_deadline(), Some(h.now + SETTLE_QUIET));
    }

    fn request_text(effects: &[Effect]) -> String {
        let Some(request) = effects.iter().find_map(|effect| match effect {
            Effect::StartTurn { request, .. } => Some(request),
            _ => None,
        }) else {
            return String::new();
        };
        request
            .messages
            .iter()
            .flat_map(|message| message.parts.iter())
            .filter_map(|part| match part {
                super::super::engine::Part::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_large_scroll_hint_uses_the_clamped_amount_and_stays_out_of_saved_results() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.reply(1, "scroll 640 400 down 5\n");
        let effects = h.result(1, ActionResult::Ok);
        let step = &view(&effects).unwrap().steps[0];
        assert_eq!(step.text, "scroll 640 400 down 3");
        assert_eq!(step.result, StepResult::Ok);

        let effects = h.tick(400);
        let data = serde_json::to_value(saved(&effects).unwrap()).unwrap();
        assert_eq!(data["view"]["steps"][0]["result"], "ok");
        assert_eq!(
            data["continuation"]["history"]["entries"][1]["Round"]["results"][0],
            serde_json::json!({"command": "scroll 640 400 down 3", "outcome": "ok"})
        );
        let text = request_text(&h.start_round(2, 2));
        assert!(text.contains("Results:\n- scroll 640 400 down 3 -> ok; parts of the page in between may not have been shown, use 1 to see them"));
    }

    #[test]
    fn type_history_uses_source_not_the_safe_view_description() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "type \"secret\"\n");
        h.text_done(1, false);
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let effects = h.start_round(2, 2);
        let text = request_text(&effects);
        assert!(text.contains("type \"secret\""));
    }

    #[test]
    fn small_changes_during_type_count_as_effects_for_repetition() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        for round in 1..=5u64 {
            if round > 1 {
                h.start_round(round, round);
            }
            h.text(round, "type \"x\"\n");
            h.text_done(round, false);
            let at = h.now;
            h.change(100 + round, at, true, 0.001);
            h.result(round, ActionResult::Ok);
            h.tick(400);
        }
        assert_eq!(h.machine.state, TaskState::Running);
    }

    #[test]
    fn only_small_change_settles_at_400ms_with_a_distinct_notice() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100 \"button\"\n");
        h.text_done(1, false);
        let at = h.now;
        h.change(2, at, true, 0.001);
        h.result(1, ActionResult::Ok);
        assert!(!h
            .tick(80)
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { .. })));
        let effects = h.tick(320);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 2, .. })));
        let effects = h.start_round(2, 2);
        assert!(request_text(&effects)
            .contains("Only a very small change was visible after the last command."));
    }

    #[test]
    fn type_uses_picture_focus_even_after_focus_noise() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let mut other = scene();
        other.focused_window_key = Some(uuid::Uuid::from_u128(99));
        h.input(Input::Port(AgentPortEvent::Changed(ObserverUpdate {
            frame: 2,
            width: 1000,
            height: 1000,
            scene: other,
            last_change_at: None,
            last_click_reaction_at: None,
            last_click_effect_at: None,
            last_change_small: false,
            last_change_share: 0.0,
            changed_since_fetch: None,
        })));
        let effects = h.text(1, "type \"hello\"\n");
        let focus = effects.iter().find_map(|effect| match effect {
            Effect::Act { focus, .. } => *focus,
            _ => None,
        });
        assert_eq!(focus, Some(uuid::Uuid::from_u128(10)));
    }

    #[test]
    fn done_drains_usage_without_cancelling_and_expired_drains_cancel() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let effects = h.text(1, "done \"finished\"\n");
        assert!(!has_cancel(&effects, 1));
        h.ended(1, 7, 3);
        assert_eq!(h.machine.usage.input, Some(7));
        assert!(!has_cancel(&h.tick(5000), 1));

        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "done \"finished\"\n");
        let effects = h.tick(5000);
        assert!(has_cancel(&effects, 1));
    }

    #[test]
    fn big_change_restart_preserves_the_requested_zoom_seed() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let effects = h.reply(1, "zoom 100 100 200 200\n");
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { zoom: Some(_), .. })));
        h.input(Input::Fetch {
            epoch: 1,
            round: 2,
            result: Ok(FetchSuccess {
                picture: picture(2),
                zoom: None,
                running_apps: None,
            }),
        });
        let at = h.now;
        h.change(3, at, false, 0.4);
        let effects = h.tick(80);
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::Fetch {
                round: 2,
                zoom: Some(_),
                ..
            }
        )));
    }

    #[test]
    fn say_during_change_settling_does_not_replace_the_restart() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let at = h.now;
        h.change(2, at + Duration::from_millis(1), false, 0.4);
        assert_eq!(h.machine.phase, Phase::ChangeSettling);
        let effects = h.input(Input::Say {
            text: "correction".into(),
        });
        assert!(effects
            .iter()
            .all(|effect| !matches!(effect, Effect::Fetch { .. } | Effect::Acquire { .. })));
        assert_eq!(h.machine.phase, Phase::ChangeSettling);
    }

    #[test]
    fn say_text_is_written_after_the_round_it_interrupted() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100 \"button\"\n");
        h.input(Input::Say {
            text: "correction".into(),
        });
        h.result(1, ActionResult::Ok);
        let effects = h.start_round(2, 2);
        let Some(request) = effects.iter().find_map(|effect| match effect {
            Effect::StartTurn { request, .. } => Some(request),
            _ => None,
        }) else {
            panic!("request")
        };
        let position = |needle: &str| {
            request.messages.iter().position(|message| {
            message.parts.iter().any(|part| matches!(part, super::super::engine::Part::Text(text) if text.contains(needle)))
        }).expect(needle)
        };
        assert!(position("Results:") < position("correction"));
    }

    #[test]
    fn big_change_requires_a_frame_newer_than_the_picture() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let at = h.now;
        h.change(1, at, false, 0.4);
        assert_eq!(h.machine.phase, Phase::Round);
        h.change(2, at + Duration::from_millis(1), false, 0.4);
        assert_eq!(h.machine.phase, Phase::ChangeSettling);
    }

    #[test]
    fn changed_since_fetch_is_forgotten_after_a_request_uses_it() {
        let mut h = Harness::new(TaskSettings::default());
        h.input(Input::Start {
            text: "task".into(),
        });
        h.input(Input::Acquire {
            epoch: 1,
            result: AcquireInput::Acquired { lease: LEASE },
        });
        h.input(Input::Port(AgentPortEvent::Changed(ObserverUpdate {
            frame: 1,
            width: 1000,
            height: 1000,
            scene: scene(),
            last_change_at: None,
            last_click_reaction_at: None,
            last_click_effect_at: None,
            last_change_small: false,
            last_change_share: 0.0,
            changed_since_fetch: Some(NormalizedRect {
                x1: 0,
                y1: 0,
                x2: 100,
                y2: 100,
            }),
        })));
        h.input(Input::Fetch {
            epoch: 1,
            round: 1,
            result: Ok(FetchSuccess {
                picture: picture(1),
                zoom: None,
                running_apps: None,
            }),
        });
        assert_eq!(h.machine.latest_changed_since_fetch, None);
    }

    #[test]
    fn an_unrequested_release_acquires_a_new_lease() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let effects = h.input(Input::Port(AgentPortEvent::LeaseEnded {
            lease: LEASE,
            reason: LeaseEndReason::Released,
        }));
        assert!(has_cancel(&effects, 1));
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Acquire { .. })));
    }

    #[test]
    fn an_invalid_zoom_does_not_end_the_reply() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let effects = h.text(1, "zoom 100 100 5000 400\nclick 100 100 \"field\"\n");
        assert_eq!(act_commands(&effects), [1]);
        let effects = h.input(Input::Pause);
        assert!(has_cancel(&effects, 1));
    }

    #[test]
    fn endless_repainting_is_not_reported_as_a_small_change() {
        let mut h = browser_task("Read it", browser_picture(1, START_PAGE));
        h.text(1, "click 120 10 \"x\"\n");
        h.text_done(1, false);
        h.result(1, ActionResult::Ok);
        for frame in 2..=13 {
            h.change(frame, h.now, false, 0.1);
            assert_eq!(h.machine.phase, Phase::Settling);
            h.tick(50);
        }
        let next = h.start_round(2, 13);
        assert!(has_start_turn(&next, 2));
        let text = request_text(&next);
        assert!(
            !text.contains("Only a very small change") && !text.contains("No change was visible")
        );
    }

    #[test]
    fn non_retryable_failure_after_input_still_starts_a_new_round() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100 \"button\"\n");
        h.input(Input::Engine {
            epoch: 1,
            turn: 1,
            event: EngineEvent::Failed(EngineError {
                kind: EngineErrorKind::Auth,
                message: "bad key".into(),
                status: Some(401),
            }),
            timing: TurnTiming::default(),
        });
        h.result(1, ActionResult::Ok);
        let effects = h.tick(400);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 2, .. })));
        assert_eq!(h.machine.state, TaskState::Running);
    }

    #[test]
    fn invalid_lines_after_look_are_ignored() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "look\nthis is invalid\n");
        let effects = h.start_round(2, 2);
        assert!(!request_text(&effects).contains("this is invalid"));
    }

    #[test]
    fn preview_cursor_stops_once_a_command_is_active() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let effects = h.text(1, "click 100 100 ");
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::PublishCursor { .. })));
        let effects = h.text(1, "\nclick 200 200");
        assert!(effects.iter().all(|effect| !matches!(
            effect,
            Effect::PublishCursor {
                kind: CursorKind::Moving,
                ..
            }
        )));
    }

    #[test]
    fn a_reply_with_only_a_note_continues_the_task() {
        let mut h = Harness::new(TaskSettings {
            step_limit: 2,
            ..TaskSettings::default()
        });
        h.start_task();
        h.text(1, "note \"remember\"\n");
        h.text_done(1, false);
        let effects = h.start_round(2, 1);
        assert!(has_start_turn(&effects, 2));
        assert!(request_text(&effects).contains("remember"));
        // The step limit ends a model that only ever takes notes.
        h.text(2, "note \"again\"\n");
        h.text_done(2, false);
        assert_eq!(h.machine.reason, Some(PauseReason::Limit));
    }

    #[test]
    fn request_timing_comes_from_the_engine_not_the_fetch() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        assert_eq!(h.machine.timing.request_sent, None);
        let sent = h.now;
        h.input(Input::Engine {
            epoch: 1,
            turn: 1,
            event: EngineEvent::Text("look\n".into()),
            timing: TurnTiming {
                request_sent: Some(sent),
                ..TurnTiming::default()
            },
        });
        assert_eq!(h.machine.timing.request_sent, Some(sent));
    }

    #[test]
    fn setting_enums_use_snake_case_serde() {
        assert_eq!(
            serde_json::to_string(&TaskMode::Balanced).unwrap(),
            "\"balanced\""
        );
        assert_eq!(
            serde_json::to_string(&CoordinateSpace::ImagePixels).unwrap(),
            "\"image_pixels\""
        );
    }

    #[test]
    fn textdone_after_cancellation_still_allows_usage_to_drain() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 100 100 \"field\"\n");
        h.input(Input::Say {
            text: "correction".into(),
        });
        h.text_done(1, false);
        h.result(1, ActionResult::Ok);
        let effects = h.ended(1, 11, 2);
        let view = view(&effects).expect("usage view");
        assert_eq!(view.usage.input, Some(11));
    }

    #[test]
    fn engine_failure_retry_preserves_the_notices_of_the_interrupted_round() {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.text(1, "click 2000 100 \"outside\"\n");
        h.text_done(1, false);
        h.tick(80);
        h.start_round(2, 2);
        let effects = h.input(Input::Engine {
            epoch: 1,
            turn: 2,
            event: EngineEvent::Failed(EngineError {
                kind: EngineErrorKind::Interrupted,
                message: "stream ended".into(),
                status: None,
            }),
            timing: TurnTiming::default(),
        });
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::Fetch { round: 3, .. })));
        let effects = h.start_round(3, 3);
        assert!(request_text(&effects).contains("outside the valid range"));
    }
}
