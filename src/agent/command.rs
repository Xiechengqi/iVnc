use crate::{compositor::agent_seat::AgentAction, input::keysym::keysym_to_keycode};
use serde::{Deserialize, Serialize};
use xkbcommon::xkb::keysyms::{
    KEY_q as LOWER_Q, KEY_w as LOWER_W, KEY_F4, KEY_Q as UPPER_Q, KEY_W as UPPER_W,
};

const MAX_LINE_BYTES: usize = 16 * 1024;
const INVALID_LINE_CHARS: usize = 200;
const LABEL_CHARS: usize = 120;
const DRAW_LABEL_CHARS: usize = 80;
const NORMALIZED_RANGE: f64 = 1000.0;
// Leave some overlap so browser tabs and toolbars don't hide text between screens.
const SCROLL_SCREEN_FRACTION: f64 = 0.8;

const SHIFT_L: u32 = 0xffe1;
const CTRL_L: u32 = 0xffe3;
const ALT_L: u32 = 0xffe9;
const SUPER_L: u32 = 0xffeb;

#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Command(Command),
    Invalid { line: String, reason: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Click {
        x: f64,
        y: f64,
        button: MouseButton,
        count: u8,
        modifiers: Modifiers,
        label: Option<String>,
    },
    Move {
        x: f64,
        y: f64,
        label: Option<String>,
    },
    Drag {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        label: Option<String>,
    },
    Scroll {
        x: f64,
        y: f64,
        direction: ScrollDirection,
        screens: f64,
        label: Option<String>,
    },
    Type {
        text: String,
    },
    Key {
        keysyms: Vec<u32>,
    },
    ReplaceTab,
    CloseTabs,
    Wait {
        ms: u64,
    },
    Look,
    Apps,
    Switch {
        name: String,
    },
    Start {
        name: String,
    },
    Close {
        name: String,
    },
    Zoom {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
    },
    Draw(Drawing),
    Note {
        text: String,
    },
    Ask {
        text: String,
    },
    Done {
        text: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CloseKey {
    Tab,
    Window,
    Quit,
}

impl Command {
    pub(super) fn close_key(&self) -> Option<CloseKey> {
        let Self::Key { keysyms } = self else {
            return None;
        };
        // The parser puts modifiers first. Each remaining key is pressed with
        // those modifiers held, so an extra key must not hide a quit shortcut.
        let split = keysyms.partition_point(|k| matches!(*k, CTRL_L | SHIFT_L | ALT_L | SUPER_L));
        match keysyms.split_at(split) {
            ([CTRL_L], [LOWER_W | KEY_F4]) => Some(CloseKey::Tab),
            ([CTRL_L] | [CTRL_L, SHIFT_L], keys)
                if keys.iter().any(|k| matches!(*k, LOWER_Q | UPPER_Q)) =>
            {
                Some(CloseKey::Quit)
            }
            ([ALT_L], keys) if keys.contains(&KEY_F4) => Some(CloseKey::Window),
            ([CTRL_L, SHIFT_L], keys) if keys.iter().any(|k| matches!(*k, LOWER_W | UPPER_W)) => {
                Some(CloseKey::Window)
            }
            _ => None,
        }
    }

    pub(super) fn closes_window(&self) -> bool {
        matches!(self, Self::ReplaceTab) || self.close_key().is_some()
    }

    pub fn label(&self) -> Option<&str> {
        match self {
            Self::Click { label, .. }
            | Self::Move { label, .. }
            | Self::Drag { label, .. }
            | Self::Scroll { label, .. } => label.as_deref(),
            Self::Draw(drawing) => drawing.label.as_deref(),
            _ => None,
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Self::Click {
                x,
                y,
                button,
                count,
                modifiers,
                label,
            } => {
                let mut text = format!("click {} {}", number_text(*x), number_text(*y));
                if *button != MouseButton::Left {
                    text.push_str(match button {
                        MouseButton::Right => " right",
                        MouseButton::Middle => " middle",
                        MouseButton::Left => "",
                    });
                }
                if *count == 2 {
                    text.push_str(" double");
                } else if *count == 3 {
                    text.push_str(" triple");
                }
                let mods = modifiers.describe();
                if !mods.is_empty() {
                    text.push(' ');
                    text.push_str(&mods);
                }
                if let Some(label) = label {
                    text.push_str(" \"");
                    text.push_str(label);
                    text.push('\"');
                }
                text
            }
            Self::Move { x, y, label } => with_label(
                format!("move {} {}", number_text(*x), number_text(*y)),
                label,
            ),
            Self::Drag {
                x1,
                y1,
                x2,
                y2,
                label,
            } => with_label(
                format!(
                    "drag {} {} {} {}",
                    number_text(*x1),
                    number_text(*y1),
                    number_text(*x2),
                    number_text(*y2)
                ),
                label,
            ),
            Self::Scroll {
                x,
                y,
                direction,
                screens,
                label,
            } => with_label(
                format!(
                    "scroll {} {} {:?} {}",
                    number_text(*x),
                    number_text(*y),
                    direction,
                    number_text(*screens)
                )
                .to_lowercase(),
                label,
            ),
            Self::Type { text } => format!("type {} characters", text.chars().count()),
            Self::Key { keysyms } => format!("key {}", describe_keysyms(keysyms)),
            Self::ReplaceTab => "replacetab".into(),
            Self::CloseTabs => "closetabs".into(),
            Self::Wait { ms } => format!("wait {ms}"),
            Self::Look => "look".into(),
            Self::Apps
            | Self::Switch { .. }
            | Self::Start { .. }
            | Self::Close { .. }
            | Self::Draw(_) => self.source(),
            Self::Zoom { x1, y1, x2, y2 } => format!(
                "zoom {} {} {} {}",
                number_text(*x1),
                number_text(*y1),
                number_text(*x2),
                number_text(*y2)
            ),
            Self::Note { text } => format!("note \"{text}\""),
            Self::Ask { text } => format!("ask \"{text}\""),
            Self::Done { text } => text
                .as_ref()
                .map(|text| format!("done \"{text}\""))
                .unwrap_or_else(|| "done".into()),
        }
    }

    /// The command in the same syntax the model is asked to write.
    ///
    /// Unlike `describe()`, this is for the model's own history. In
    /// particular, the text of `type` must be visible to the model there.
    pub fn source(&self) -> String {
        match self {
            Self::Click {
                x,
                y,
                button,
                count,
                modifiers,
                label,
            } => {
                let mut text = format!("click {} {}", number_text(*x), number_text(*y));
                match button {
                    MouseButton::Right => text.push_str(" right"),
                    MouseButton::Middle => text.push_str(" middle"),
                    MouseButton::Left => {}
                }
                if *count == 2 {
                    text.push_str(" double");
                } else if *count == 3 {
                    text.push_str(" triple");
                }
                let mods = modifiers.describe();
                if !mods.is_empty() {
                    text.push(' ');
                    text.push_str(&mods);
                }
                if let Some(label) = label {
                    text.push_str(" \"");
                    text.push_str(&escape_quoted(label));
                    text.push('"');
                }
                text
            }
            Self::Move { x, y, label } => with_source_label(
                format!("move {} {}", number_text(*x), number_text(*y)),
                label,
            ),
            Self::Drag {
                x1,
                y1,
                x2,
                y2,
                label,
            } => with_source_label(
                format!(
                    "drag {} {} {} {}",
                    number_text(*x1),
                    number_text(*y1),
                    number_text(*x2),
                    number_text(*y2)
                ),
                label,
            ),
            Self::Scroll {
                x,
                y,
                direction,
                screens,
                label,
            } => with_source_label(
                format!(
                    "scroll {} {} {} {}",
                    number_text(*x),
                    number_text(*y),
                    format!("{direction:?}").to_lowercase(),
                    number_text(*screens)
                ),
                label,
            ),
            Self::Type { text } => format!("type \"{}\"", escape_quoted(text)),
            Self::Key { keysyms } => format!("key {}", describe_keysyms(keysyms)),
            Self::ReplaceTab => "replacetab".into(),
            Self::CloseTabs => "closetabs".into(),
            Self::Wait { ms } => format!("wait {ms}"),
            Self::Look => "look".into(),
            Self::Apps => "apps".into(),
            Self::Switch { name } => format!("switch \"{}\"", escape_quoted(name)),
            Self::Start { name } => format!("start \"{}\"", escape_quoted(name)),
            Self::Close { name } => format!("close \"{}\"", escape_quoted(name)),
            Self::Draw(drawing) => {
                let shape = match drawing.shape {
                    Shape::Circle { x, y, r } => format!("circle {x} {y} {r}"),
                    Shape::Box { x1, y1, x2, y2 } => format!("box {x1} {y1} {x2} {y2}"),
                    Shape::Arrow { x1, y1, x2, y2 } => format!("arrow {x1} {y1} {x2} {y2}"),
                    Shape::Text { x, y } => format!("text {x} {y}"),
                    Shape::Clear => "clear".into(),
                };
                with_source_label(format!("draw {shape}"), &drawing.label)
            }
            Self::Zoom { x1, y1, x2, y2 } => format!(
                "zoom {} {} {} {}",
                number_text(*x1),
                number_text(*y1),
                number_text(*x2),
                number_text(*y2)
            ),
            Self::Note { text } => format!("note \"{}\"", escape_quoted(text)),
            Self::Ask { text } => format!("ask \"{}\"", escape_quoted(text)),
            Self::Done { text } => text
                .as_ref()
                .map(|text| format!("done \"{}\"", escape_quoted(text)))
                .unwrap_or_else(|| "done".into()),
        }
    }
}

fn with_source_label(mut text: String, label: &Option<String>) -> String {
    if let Some(label) = label {
        text.push_str(" \"");
        text.push_str(&escape_quoted(label));
        text.push('"');
    }
    text
}

fn escape_quoted(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '"' => out.push_str("\\\""),
            other => out.push(other),
        }
    }
    out
}

fn with_label(mut text: String, label: &Option<String>) -> String {
    if let Some(label) = label {
        text.push_str(" \"");
        text.push_str(label);
        text.push('\"');
    }
    text
}

fn number_text(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value}")
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub super_key: bool,
}

impl Modifiers {
    pub fn keysyms(self) -> Vec<u32> {
        let mut keysyms = Vec::new();
        if self.ctrl {
            keysyms.push(CTRL_L);
        }
        if self.shift {
            keysyms.push(SHIFT_L);
        }
        if self.alt {
            keysyms.push(ALT_L);
        }
        if self.super_key {
            keysyms.push(SUPER_L);
        }
        keysyms
    }

    pub fn describe(self) -> String {
        let mut names = Vec::new();
        if self.ctrl {
            names.push("ctrl");
        }
        if self.shift {
            names.push("shift");
        }
        if self.alt {
            names.push("alt");
        }
        if self.super_key {
            names.push("super");
        }
        names.join(" ")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CoordinateSpace {
    Normalized,
    ImagePixels,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Drawing {
    #[serde(flatten)]
    pub shape: Shape,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Shape {
    Circle { x: f64, y: f64, r: f64 },
    Box { x1: f64, y1: f64, x2: f64, y2: f64 },
    Arrow { x1: f64, y1: f64, x2: f64, y2: f64 },
    Text { x: f64, y: f64 },
    Clear,
}

impl Drawing {
    pub fn clear() -> Self {
        Self {
            shape: Shape::Clear,
            label: None,
        }
    }

    pub fn normalized(
        &self,
        space: CoordinateSpace,
        image_size: (u32, u32),
    ) -> Result<Self, String> {
        let (width, height) = coordinate_ranges(space, image_size)?;
        let x = |v| normalized_coordinate(v, width, "x");
        let y = |v| normalized_coordinate(v, height, "y");
        let shape = match self.shape {
            Shape::Circle { x: cx, y: cy, r } => Shape::Circle {
                x: x(cx)?,
                y: y(cy)?,
                r: x(r)?,
            },
            Shape::Box { x1, y1, x2, y2 } | Shape::Arrow { x1, y1, x2, y2 } => {
                let (x1, y1, x2, y2) = (x(x1)?, y(y1)?, x(x2)?, y(y2)?);
                if matches!(self.shape, Shape::Box { .. }) {
                    Shape::Box {
                        x1: x1.min(x2),
                        y1: y1.min(y2),
                        x2: x1.max(x2),
                        y2: y1.max(y2),
                    }
                } else {
                    Shape::Arrow { x1, y1, x2, y2 }
                }
            }
            Shape::Text { x: tx, y: ty } => Shape::Text {
                x: x(tx)?,
                y: y(ty)?,
            },
            Shape::Clear => Shape::Clear,
        };
        // The click tolerance can clamp two different points to the same edge.
        shape.check_size()?;
        Ok(Self {
            shape,
            label: self.label.clone(),
        })
    }
}

impl Shape {
    fn check_size(self) -> Result<(), String> {
        let empty = match self {
            Self::Circle { r, .. } => r == 0.0,
            Self::Box { x1, y1, x2, y2 } => x1 == x2 || y1 == y2,
            Self::Arrow { x1, y1, x2, y2 } => x1 == x2 && y1 == y2,
            _ => false,
        };
        if empty {
            Err("invalid coordinates".into())
        } else {
            Ok(())
        }
    }
}

#[derive(Default)]
pub struct LineParser {
    line: String,
    open_type: Option<String>,
    skipping_overlong: bool,
}

impl LineParser {
    pub fn push(&mut self, chunk: &str) -> Vec<Line> {
        let mut lines = Vec::new();
        for c in chunk.chars() {
            if self.skipping_overlong {
                if c == '\n' {
                    self.skipping_overlong = false;
                }
                continue;
            }
            if c == '\n' {
                self.complete_line(&mut lines);
                continue;
            }
            self.line.push(c);
            if self.line.len() > MAX_LINE_BYTES {
                self.flush_type("", &mut lines);
                lines.push(Line::Invalid {
                    line: first_chars(&self.line, INVALID_LINE_CHARS),
                    reason: "line too long".into(),
                });
                self.line.clear();
                self.skipping_overlong = true;
            }
        }
        lines
    }

    pub fn finish(&mut self, truncated: bool) -> Vec<Line> {
        let mut lines = Vec::new();
        self.skipping_overlong = false;
        if truncated {
            self.line.clear();
            self.open_type = None;
        } else {
            self.complete_line(&mut lines);
            self.flush_type("\"", &mut lines);
        }
        lines
    }

    fn complete_line(&mut self, lines: &mut Vec<Line>) {
        let mut raw = std::mem::take(&mut self.line);
        if raw.ends_with('\r') {
            raw.pop();
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        if trimmed == "\"" && self.open_type.is_some() {
            self.flush_type("\n\"", lines);
            return;
        }
        let line = parse_complete_line(&raw);
        if matches!(line, Some(Line::Command(_))) {
            self.flush_type("\"", lines);
        } else {
            // Prose or a fence could follow the first line of real multi-line text.
            self.flush_type("", lines);
            let mut scanner = Scanner::new(strip_known_bullet(trimmed));
            if scanner
                .token()
                .is_some_and(|s| s.eq_ignore_ascii_case("type"))
                && scanner
                    .rest()
                    .trim_start()
                    .strip_prefix('"')
                    .is_some_and(|s| !s.contains('"'))
            {
                self.open_type = Some(raw);
                return;
            }
        }
        lines.extend(line);
    }

    fn flush_type(&mut self, ending: &str, lines: &mut Vec<Line>) {
        if let Some(mut raw) = self.open_type.take() {
            raw.push_str(ending);
            lines.extend(parse_complete_line(&raw));
        }
    }

    pub fn preview(&self) -> Option<(f64, f64)> {
        if self.skipping_overlong {
            return None;
        }
        preview_point(&self.line)
    }
}

fn first_chars(text: &str, count: usize) -> String {
    text.chars().take(count).collect()
}

fn parse_complete_line(raw: &str) -> Option<Line> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("```") || trimmed.starts_with('#') {
        return None;
    }
    Some(match parse_command(trimmed) {
        Ok(command) => Line::Command(command),
        Err(reason) => Line::Invalid {
            line: first_chars(raw, INVALID_LINE_CHARS),
            reason,
        },
    })
}

pub(super) fn parse_command(line: &str) -> Result<Command, String> {
    let line = strip_known_bullet(line);
    let mut scanner = Scanner::new(line);
    let Some(name) = scanner.token() else {
        return Err("unknown command".into());
    };
    match name.to_ascii_lowercase().as_str() {
        "click" => parse_click(scanner),
        "move" => parse_move(scanner),
        "drag" => parse_drag(scanner),
        "scroll" => parse_scroll(scanner),
        "type" => parse_type(scanner),
        "key" => parse_key(scanner),
        "wait" => parse_wait(scanner),
        "look" if scanner.rest().trim().is_empty() => Ok(Command::Look),
        "apps" if scanner.rest().trim().is_empty() => Ok(Command::Apps),
        "replacetab" if scanner.rest().trim().is_empty() => Ok(Command::ReplaceTab),
        "closetabs" if scanner.rest().trim().is_empty() => Ok(Command::CloseTabs),
        "look" | "apps" | "replacetab" | "closetabs" => Err("unexpected trailing text".into()),
        "switch" | "start" | "close" => {
            let app = parse_app_name(scanner.rest().trim())?;
            if app.trim().is_empty() {
                return Err("missing application name".into());
            }
            if name.eq_ignore_ascii_case("switch") {
                Ok(Command::Switch { name: app })
            } else if name.eq_ignore_ascii_case("close") {
                Ok(Command::Close { name: app })
            } else {
                Ok(Command::Start { name: app })
            }
        }
        "zoom" => parse_zoom(scanner),
        "draw" => parse_draw(scanner),
        "note" => parse_text_command(scanner, false).and_then(|text| {
            text.ok_or_else(|| "empty text".to_string())
                .map(|text| Command::Note { text })
        }),
        "ask" => parse_text_command(scanner, false).and_then(|text| {
            text.ok_or_else(|| "empty text".to_string())
                .map(|text| Command::Ask { text })
        }),
        "done" => parse_text_command(scanner, true).map(|text| Command::Done { text }),
        _ => Err("unknown command".into()),
    }
}

fn strip_known_bullet(line: &str) -> &str {
    let rest = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .or_else(|| {
            line.trim_start_matches(|c: char| c.is_ascii_digit())
                .strip_prefix(". ")
        });
    match rest.map(str::trim_start) {
        Some(rest) if rest.split_whitespace().next().is_some_and(known_command) => rest,
        _ => line,
    }
}

fn known_command(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "click"
            | "move"
            | "drag"
            | "scroll"
            | "type"
            | "key"
            | "replacetab"
            | "closetabs"
            | "wait"
            | "look"
            | "apps"
            | "switch"
            | "start"
            | "close"
            | "zoom"
            | "draw"
            | "note"
            | "ask"
            | "done"
    )
}

fn parse_click(mut scanner: Scanner<'_>) -> Result<Command, String> {
    let (x, y) = parse_point(&mut scanner).map_err(|_| "invalid coordinates".to_string())?;
    let tail = scanner.rest().trim();
    let mut button = None;
    let mut count = None;
    let mut modifiers = Modifiers::default();
    let (before, label, after) = match (tail.find('"'), tail.rfind('"')) {
        (Some(open), Some(close)) if open < close => (
            &tail[..open],
            parse_label(&tail[open..=close], false)?,
            &tail[close + 1..],
        ),
        _ => (tail, None, ""),
    };
    let mut options = 0;
    let mut other = false;
    for word in before.split_whitespace().chain(after.split_whitespace()) {
        if click_option(word, &mut button, &mut count, &mut modifiers)? {
            options += 1;
        } else {
            other = true;
        }
    }
    if other {
        // "Arrow right" must not become a right click.
        if options > 0 || label.is_some() {
            return Err("put the label in double quotes".into());
        }
        return Ok(Command::Click {
            x,
            y,
            button: MouseButton::Left,
            count: 1,
            modifiers: Modifiers::default(),
            label: parse_label(tail, true)?,
        });
    }
    Ok(Command::Click {
        x,
        y,
        button: button.unwrap_or(MouseButton::Left),
        count: count.unwrap_or(1),
        modifiers,
        label,
    })
}

fn parse_move(mut scanner: Scanner<'_>) -> Result<Command, String> {
    let (x, y) = parse_point(&mut scanner).map_err(|_| "invalid coordinates".to_string())?;
    let label = parse_label(scanner.rest(), true)?;
    Ok(Command::Move { x, y, label })
}

fn parse_drag(mut scanner: Scanner<'_>) -> Result<Command, String> {
    let (x1, y1) = parse_point(&mut scanner).map_err(|_| "invalid coordinates".to_string())?;
    if !scanner.skip_ws() {
        return Err("invalid coordinates".into());
    }
    let (x2, y2) = parse_point(&mut scanner).map_err(|_| "invalid coordinates".to_string())?;
    let label = parse_label(scanner.rest(), true)?;
    Ok(Command::Drag {
        x1,
        y1,
        x2,
        y2,
        label,
    })
}

fn parse_scroll(mut scanner: Scanner<'_>) -> Result<Command, String> {
    let (x, y) = parse_point(&mut scanner).map_err(|_| "invalid coordinates".to_string())?;
    if !scanner.skip_ws() {
        return Err("missing scroll direction".into());
    }
    let Some(direction) = scanner.token() else {
        return Err("missing scroll direction".into());
    };
    let direction = match direction.to_ascii_lowercase().as_str() {
        "up" => ScrollDirection::Up,
        "down" => ScrollDirection::Down,
        "left" => ScrollDirection::Left,
        "right" => ScrollDirection::Right,
        _ => return Err(format!("unknown scroll direction {direction:?}")),
    };
    let tail = scanner.rest().trim_start();
    let mut screens = 0.5;
    let mut label_tail = tail;
    if !tail.is_empty() && !tail.starts_with('"') {
        let end = tail.find(char::is_whitespace).unwrap_or(tail.len());
        let amount = tail[..end]
            .parse::<f64>()
            .map_err(|_| "invalid scroll amount".to_string())?;
        if !amount.is_finite() {
            return Err("invalid scroll amount".into());
        }
        screens = amount.clamp(0.1, 3.0);
        label_tail = tail[end..].trim_start();
    }
    let label = parse_label(label_tail, false)?;
    Ok(Command::Scroll {
        x,
        y,
        direction,
        screens,
        label,
    })
}

fn parse_type(scanner: Scanner<'_>) -> Result<Command, String> {
    let tail = scanner.rest().trim();
    let text = if let Some(quoted) = tail.strip_suffix(r"\n").filter(|s| s.ends_with('"')) {
        quoted_text(quoted)? + "\n"
    } else {
        quoted_text(tail)?
    };
    if text.is_empty() {
        return Err("empty text".into());
    }
    Ok(Command::Type { text })
}

fn parse_app_name(tail: &str) -> Result<String, String> {
    let Some(quoted) = tail.strip_prefix('"') else {
        return Ok(tail.to_owned());
    };
    let mut chars = quoted.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if c == '"' {
            // A command glued to the quote (e.g. "Mail"look) is still invalid.
            let suffix = &quoted[i + 1..];
            if !suffix.starts_with(char::is_whitespace)
                && suffix.split_whitespace().next().is_some_and(known_command)
            {
                return Err("unexpected trailing text".into());
            }
            return Ok(unescape(&quoted[..i]));
        }
    }
    Err("missing closing quote".into())
}

fn parse_text_command(scanner: Scanner<'_>, optional: bool) -> Result<Option<String>, String> {
    let tail = scanner.rest().trim();
    if tail.is_empty() {
        return if optional {
            Ok(None)
        } else {
            Err("empty text".into())
        };
    }
    let text = if tail.starts_with('"') {
        quoted_text(tail)?
    } else {
        tail.to_string()
    };
    if text.is_empty() && !optional {
        return Err("empty text".into());
    }
    Ok((!text.is_empty() || optional).then_some(text))
}

fn parse_key(scanner: Scanner<'_>) -> Result<Command, String> {
    let combo = scanner.rest().trim();
    if combo.is_empty() || combo.split_whitespace().count() != 1 {
        return Err("key expects one combination".into());
    }
    let mut ctrl = false;
    let mut shift = false;
    let mut alt = false;
    let mut super_key = false;
    let mut regular = Vec::new();
    for part in combo_parts(combo)? {
        let key = parse_key_name(&part)?;
        if keysym_to_keycode(key.keysym).is_none() {
            return Err(format!("unknown key {part:?}"));
        }
        match key.modifier {
            Some(Modifier::Ctrl) => ctrl = true,
            Some(Modifier::Shift) => shift = true,
            Some(Modifier::Alt) => alt = true,
            Some(Modifier::Super) => super_key = true,
            None => regular.push((key.keysym, key.needs_shift)),
        }
    }
    shift |= regular.iter().any(|(_, needs_shift)| *needs_shift);
    let mut keysyms = Vec::new();
    if ctrl {
        keysyms.push(CTRL_L);
    }
    if shift {
        keysyms.push(SHIFT_L);
    }
    if alt {
        keysyms.push(ALT_L);
    }
    if super_key {
        keysyms.push(SUPER_L);
    }
    keysyms.extend(regular.iter().map(|(keysym, _)| *keysym));
    Ok(Command::Key { keysyms })
}

fn combo_parts(combo: &str) -> Result<Vec<String>, String> {
    if combo == "+" {
        return Ok(vec!["+".into()]);
    }
    let mut parts = Vec::new();
    if combo.ends_with("++") {
        parts.extend(
            combo[..combo.len() - 1]
                .split('+')
                .filter(|part| !part.is_empty())
                .map(str::to_string),
        );
        parts.push("+".into());
    } else {
        parts.extend(combo.split('+').map(str::to_string));
    }
    if parts.iter().any(|part| part.is_empty()) {
        return Err("empty key in combination".into());
    }
    Ok(parts)
}

#[derive(Clone, Copy)]
enum Modifier {
    Ctrl,
    Shift,
    Alt,
    Super,
}

struct ParsedKey {
    keysym: u32,
    needs_shift: bool,
    modifier: Option<Modifier>,
}

fn parse_key_name(name: &str) -> Result<ParsedKey, String> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii() && !c.is_ascii_control() {
            let shifted = c.is_ascii_uppercase() || "!@#$%^&*()_+{}|:\"~<>?".contains(c);
            return Ok(ParsedKey {
                keysym: c as u32,
                needs_shift: shifted,
                modifier: None,
            });
        }
    }
    let lower = name.to_ascii_lowercase();
    let (keysym, modifier, needs_shift) = match lower.as_str() {
        "enter" | "return" => (0xff0d, None, false),
        "esc" | "escape" => (0xff1b, None, false),
        "tab" => (0xff09, None, false),
        "space" => (0x20, None, false),
        "backspace" => (0xff08, None, false),
        "delete" | "del" => (0xffff, None, false),
        "insert" => (0xff63, None, false),
        "home" => (0xff50, None, false),
        "end" => (0xff57, None, false),
        "pageup" => (0xff55, None, false),
        "pagedown" => (0xff56, None, false),
        "up" | "arrowup" => (0xff52, None, false),
        "down" | "arrowdown" => (0xff54, None, false),
        "left" | "arrowleft" => (0xff51, None, false),
        "right" | "arrowright" => (0xff53, None, false),
        "ctrl" | "control" => (CTRL_L, Some(Modifier::Ctrl), false),
        "shift" => (SHIFT_L, Some(Modifier::Shift), false),
        "alt" | "option" => (ALT_L, Some(Modifier::Alt), false),
        "super" | "meta" | "win" | "cmd" => (SUPER_L, Some(Modifier::Super), false),
        "plus" => (0x2b, None, true),
        "minus" => ('-' as u32, None, false),
        "equal" | "equals" => ('=' as u32, None, false),
        "comma" => (',' as u32, None, false),
        "period" | "dot" => ('.' as u32, None, false),
        "slash" => ('/' as u32, None, false),
        "backslash" => ('\\' as u32, None, false),
        "semicolon" => (';' as u32, None, false),
        "apostrophe" | "quote" => ('\'' as u32, None, false),
        "grave" | "backquote" => ('`' as u32, None, false),
        "bracketleft" => ('[' as u32, None, false),
        "bracketright" => (']' as u32, None, false),
        _ => {
            if let Some(number) = lower
                .strip_prefix('f')
                .and_then(|number| number.parse::<u32>().ok())
                .filter(|number| (1..=12).contains(number))
            {
                (0xffbe + number - 1, None, false)
            } else {
                return Err(format!("unknown key {name:?}"));
            }
        }
    };
    Ok(ParsedKey {
        keysym,
        needs_shift,
        modifier,
    })
}

fn parse_wait(mut scanner: Scanner<'_>) -> Result<Command, String> {
    if !scanner.skip_ws() {
        return Err("missing wait time".into());
    }
    let Some(ms) = scanner.token() else {
        return Err("missing wait time".into());
    };
    let ms = ms
        .parse::<u64>()
        .map_err(|_| "invalid wait time".to_string())?
        .min(10000);
    if !scanner.rest().trim().is_empty() {
        return Err("unexpected trailing text".into());
    }
    Ok(Command::Wait { ms })
}

fn parse_draw(mut scanner: Scanner<'_>) -> Result<Command, String> {
    let kind = scanner
        .token()
        .ok_or("unknown command")?
        .to_ascii_lowercase();
    let point = |scanner: &mut Scanner<'_>| parse_point(scanner).map_err(|_| "invalid coordinates");
    let shape = match kind.as_str() {
        "circle" => {
            let (x, y) = point(&mut scanner)?;
            let r = scanner
                .token()
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|r| r.is_finite() && *r > 0.0)
                .ok_or("invalid coordinates")?;
            Shape::Circle { x, y, r }
        }
        "box" | "arrow" => {
            let (x1, y1) = point(&mut scanner)?;
            let (x2, y2) = point(&mut scanner)?;
            if kind == "box" {
                Shape::Box { x1, y1, x2, y2 }
            } else {
                Shape::Arrow { x1, y1, x2, y2 }
            }
        }
        "text" => {
            let (x, y) = point(&mut scanner)?;
            Shape::Text { x, y }
        }
        "clear" if scanner.rest().trim().is_empty() => return Ok(Command::Draw(Drawing::clear())),
        "clear" => return Err("unexpected trailing text".into()),
        _ => return Err("unknown command".into()),
    };
    shape.check_size()?;
    let label =
        parse_label(scanner.rest(), true)?.map(|label| first_chars(&label, DRAW_LABEL_CHARS));
    if matches!(shape, Shape::Text { .. }) && label.as_ref().is_none_or(|s| s.trim().is_empty()) {
        return Err("empty text".into());
    }
    Ok(Command::Draw(Drawing { shape, label }))
}

fn parse_zoom(mut scanner: Scanner<'_>) -> Result<Command, String> {
    let (x1, y1) = parse_point(&mut scanner).map_err(|_| "invalid coordinates".to_string())?;
    if !scanner.skip_ws() {
        return Err("invalid coordinates".into());
    }
    let (x2, y2) = parse_point(&mut scanner).map_err(|_| "invalid coordinates".to_string())?;
    parse_label(scanner.rest(), false)?;
    let (x1, x2) = if x1 <= x2 { (x1, x2) } else { (x2, x1) };
    let (y1, y2) = if y1 <= y2 { (y1, y2) } else { (y2, y1) };
    if x1 == x2 || y1 == y2 {
        return Err("zoom area is empty".into());
    }
    Ok(Command::Zoom { x1, y1, x2, y2 })
}

fn quoted_text(tail: &str) -> Result<String, String> {
    let tail = tail.trim();
    if !tail.starts_with('"') {
        return Err("missing opening quote".into());
    }
    let Some(close) = tail.rfind('"').filter(|close| *close != 0) else {
        return Err("missing closing quote".into());
    };
    if !tail[close + 1..].trim().is_empty() {
        return Err("unexpected trailing text".into());
    }
    Ok(unescape(&tail[1..close]))
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn parse_label(tail: &str, unquoted: bool) -> Result<Option<String>, String> {
    let tail = tail.trim();
    if tail.is_empty() {
        return Ok(None);
    }
    if !tail.starts_with('"') {
        return if unquoted && !tail.contains('"') {
            Ok(Some(label_text(tail)))
        } else {
            Err("unexpected trailing text".into())
        };
    }
    quoted_text(tail).map(|label| Some(label_text(&label)))
}

/// Labels are shown and kept in the history, one line each.
fn label_text(label: &str) -> String {
    label
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(LABEL_CHARS)
        .collect()
}

fn click_option(
    word: &str,
    button: &mut Option<MouseButton>,
    count: &mut Option<u8>,
    modifiers: &mut Modifiers,
) -> Result<bool, String> {
    match word.to_ascii_lowercase().as_str() {
        "left" | "right" | "middle" => {
            let value = match word.to_ascii_lowercase().as_str() {
                "left" => MouseButton::Left,
                "right" => MouseButton::Right,
                _ => MouseButton::Middle,
            };
            if button.is_some_and(|old| old != value) {
                return Err("conflicting click buttons".into());
            }
            *button = Some(value);
        }
        "double" | "triple" => {
            let value = if word.eq_ignore_ascii_case("double") {
                2
            } else {
                3
            };
            if count.is_some_and(|old| old != value) {
                return Err("conflicting click counts".into());
            }
            *count = Some(value);
        }
        "ctrl" => modifiers.ctrl = true,
        "shift" => modifiers.shift = true,
        "alt" => modifiers.alt = true,
        "super" => modifiers.super_key = true,
        _ => return Ok(false),
    }
    Ok(true)
}

struct Scanner<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> Scanner<'a> {
    fn new(text: &'a str) -> Self {
        let mut scanner = Self { text, pos: 0 };
        scanner.skip_ws();
        scanner
    }

    fn rest(&self) -> &'a str {
        &self.text[self.pos..]
    }

    fn skip_ws(&mut self) -> bool {
        let before = self.pos;
        while let Some(c) = self.rest().chars().next() {
            if !c.is_whitespace() {
                break;
            }
            self.pos += c.len_utf8();
        }
        self.pos != before
    }

    fn token(&mut self) -> Option<&'a str> {
        self.skip_ws();
        let start = self.pos;
        while let Some(c) = self.rest().chars().next() {
            if c.is_whitespace() {
                break;
            }
            self.pos += c.len_utf8();
        }
        (self.pos != start).then_some(&self.text[start..self.pos])
    }

    fn consume(&mut self, wanted: char) -> bool {
        if self.rest().starts_with(wanted) {
            self.pos += wanted.len_utf8();
            true
        } else {
            false
        }
    }
}

fn parse_number(scanner: &mut Scanner<'_>) -> Result<f64, ()> {
    scanner.skip_ws();
    let start = scanner.pos;
    while let Some(c) = scanner.rest().chars().next() {
        if c.is_whitespace() || c == ',' || c == ')' {
            break;
        }
        scanner.pos += c.len_utf8();
    }
    if scanner.pos == start {
        return Err(());
    }
    let value = scanner.text[start..scanner.pos]
        .parse::<f64>()
        .map_err(|_| ())?;
    (value.is_finite() && value >= 0.0)
        .then_some(value)
        .ok_or(())
}

fn parse_point(scanner: &mut Scanner<'_>) -> Result<(f64, f64), ()> {
    scanner.skip_ws();
    let parenthesized = scanner.consume('(');
    let x = parse_number(scanner)?;
    let separated = scanner.skip_ws();
    if scanner.consume(',') {
        scanner.skip_ws();
    } else if parenthesized || !separated {
        return Err(());
    }
    let y = parse_number(scanner)?;
    if parenthesized {
        scanner.skip_ws();
        if !scanner.consume(')') {
            return Err(());
        }
    }
    if scanner
        .rest()
        .chars()
        .next()
        .is_some_and(|c| !c.is_whitespace())
    {
        return Err(());
    }
    Ok((x, y))
}

fn preview_point(line: &str) -> Option<(f64, f64)> {
    let line = strip_known_bullet(line.trim_start());
    let mut scanner = Scanner::new(line);
    let name = scanner.token()?.to_ascii_lowercase();
    if !matches!(name.as_str(), "click" | "move" | "drag" | "scroll" | "zoom") {
        return None;
    }
    let point = parse_point(&mut scanner).ok()?;
    scanner
        .rest()
        .chars()
        .next()
        .is_some_and(char::is_whitespace)
        .then_some(point)
}

pub fn point_to_desktop(
    x: f64,
    y: f64,
    space: CoordinateSpace,
    image_size: (u32, u32),
    desktop_size: (u32, u32),
) -> Result<(u32, u32), String> {
    if desktop_size.0 == 0 || desktop_size.1 == 0 {
        return Err("desktop size is zero".into());
    }
    let (x_range, y_range) = coordinate_ranges(space, image_size)?;
    Ok((
        (normalized_coordinate(x, x_range, "x")? * (desktop_size.0 - 1) as f64).round() as u32,
        (normalized_coordinate(y, y_range, "y")? * (desktop_size.1 - 1) as f64).round() as u32,
    ))
}

fn coordinate_ranges(space: CoordinateSpace, image_size: (u32, u32)) -> Result<(f64, f64), String> {
    Ok(match space {
        CoordinateSpace::Normalized => (NORMALIZED_RANGE, NORMALIZED_RANGE),
        CoordinateSpace::ImagePixels => {
            if image_size.0 == 0 || image_size.1 == 0 {
                return Err("image size is zero".into());
            }
            (image_size.0 as f64, image_size.1 as f64)
        }
    })
}

fn normalized_coordinate(value: f64, range: f64, axis: &str) -> Result<f64, String> {
    if !value.is_finite() || value < 0.0 || value > range * 1.01 {
        return Err(format!(
            "{axis} coordinate {value} is outside the valid range 0 to {range}"
        ));
    }
    Ok(value.min(range) / range)
}

pub fn to_agent_action(
    command: &Command,
    space: CoordinateSpace,
    image_size: (u32, u32),
    desktop_size: (u32, u32),
) -> Result<Option<AgentAction>, String> {
    let point = |x, y| point_to_desktop(x, y, space, image_size, desktop_size);
    Ok(Some(match command {
        Command::Move { x, y, .. } => {
            let (x, y) = point(*x, *y)?;
            AgentAction::Move { x, y }
        }
        Command::Click {
            x,
            y,
            button,
            count,
            modifiers,
            ..
        } => {
            let (x, y) = point(*x, *y)?;
            AgentAction::Click {
                x,
                y,
                button: match button {
                    MouseButton::Left => 0,
                    MouseButton::Middle => 1,
                    MouseButton::Right => 2,
                },
                count: *count,
                modifiers: modifiers.keysyms(),
                allow_line_change: false,
            }
        }
        Command::Drag { x1, y1, x2, y2, .. } => AgentAction::Drag {
            from: point(*x1, *y1)?,
            to: point(*x2, *y2)?,
        },
        Command::Scroll {
            x,
            y,
            direction,
            screens,
            ..
        } => {
            let (x, y) = point(*x, *y)?;
            let pixels = |size: u32| {
                (*screens * SCROLL_SCREEN_FRACTION * size as f64)
                    .round()
                    .clamp(1.0, crate::input::scroll::MAX_SCROLL_PIXELS) as i32
            };
            let (dx, dy) = match direction {
                ScrollDirection::Up => (0, -pixels(desktop_size.1)),
                ScrollDirection::Down => (0, pixels(desktop_size.1)),
                ScrollDirection::Left => (-pixels(desktop_size.0), 0),
                ScrollDirection::Right => (pixels(desktop_size.0), 0),
            };
            AgentAction::Scroll { x, y, dx, dy }
        }
        Command::Key { keysyms } => AgentAction::Key {
            keysyms: keysyms.clone(),
        },
        Command::ReplaceTab => AgentAction::ReplaceTab,
        Command::Type { text } => AgentAction::Type { text: text.clone() },
        Command::CloseTabs
        | Command::Wait { .. }
        | Command::Look
        | Command::Apps
        | Command::Switch { .. }
        | Command::Start { .. }
        | Command::Close { .. }
        | Command::Zoom { .. }
        | Command::Draw(_)
        | Command::Note { .. }
        | Command::Ask { .. }
        | Command::Done { .. } => return Ok(None),
    }))
}

fn describe_keysyms(keysyms: &[u32]) -> String {
    keysyms
        .iter()
        .map(|keysym| match *keysym {
            CTRL_L => "ctrl".into(),
            SHIFT_L => "shift".into(),
            ALT_L => "alt".into(),
            SUPER_L => "super".into(),
            0xff0d => "enter".into(),
            0xff1b => "escape".into(),
            0xff09 => "tab".into(),
            0x20 => "space".into(),
            0xff08 => "backspace".into(),
            0xffff => "delete".into(),
            0xff63 => "insert".into(),
            0xff50 => "home".into(),
            0xff57 => "end".into(),
            0xff55 => "pageup".into(),
            0xff56 => "pagedown".into(),
            0xff52 => "up".into(),
            0xff54 => "down".into(),
            0xff51 => "left".into(),
            0xff53 => "right".into(),
            0xffbe..=0xffc9 => format!("f{}", keysym - 0xffbe + 1),
            0x20..=0x7e => char::from_u32(*keysym).unwrap_or('?').to_string(),
            other => format!("0x{other:x}"),
        })
        .collect::<Vec<_>>()
        .join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(line: &str) -> Command {
        let mut parser = LineParser::default();
        let lines = parser.push(line);
        assert!(lines.is_empty());
        match parser.finish(false).as_slice() {
            [Line::Command(command)] => command.clone(),
            other => panic!("expected command, got {other:?}"),
        }
    }

    fn commands(text: &str) -> Vec<Command> {
        LineParser::default()
            .push(text)
            .into_iter()
            .map(|line| match line {
                Line::Command(command) => command,
                other => panic!("expected command, got {other:?}"),
            })
            .collect()
    }

    #[test]
    fn parses_commands_and_ignores_fencing_and_comments() {
        let lines = commands(
            "```\n# comment\n\nclick 262 507 \"Login button\"\n- type \"hello\"\n* key Ctrl+l\n1. wait 12000\nreplacetab\nlook\ndone finished\n",
        );
        assert_eq!(lines.len(), 7);
        assert_eq!(
            lines[0],
            Command::Click {
                x: 262.0,
                y: 507.0,
                button: MouseButton::Left,
                count: 1,
                modifiers: Modifiers::default(),
                label: Some("Login button".into()),
            }
        );
        assert_eq!(
            lines[1],
            Command::Type {
                text: "hello".into()
            }
        );
        assert_eq!(
            lines[2],
            Command::Key {
                keysyms: vec![CTRL_L, 0x6c]
            }
        );
        assert_eq!(lines[3], Command::Wait { ms: 10000 });
        assert_eq!(lines[4], Command::ReplaceTab);
        assert_eq!(lines[5], Command::Look);
        assert_eq!(
            lines[6],
            Command::Done {
                text: Some("finished".into())
            }
        );
    }

    #[test]
    fn chunks_may_split_every_byte_of_a_multi_command_reply() {
        let text = "click 1 2 \"是\"\ntype \"汉字\"\nkey ctrl++\ntype \"上海";
        for split in 0..=text.len() {
            if !text.is_char_boundary(split) {
                continue;
            }
            let mut parser = LineParser::default();
            let mut lines = parser.push(&text[..split]);
            lines.extend(parser.push(&text[split..]));
            lines.extend(parser.finish(false));
            assert_eq!(lines.len(), 4, "split {split}");
            assert_eq!(lines[3], Line::Command(command("type \"上海\"")));
        }
    }

    #[test]
    fn finish_discards_a_truncated_last_line() {
        let mut parser = LineParser::default();
        assert!(parser.push("click 1 2").is_empty());
        assert!(parser.finish(true).is_empty());
        let mut parser = LineParser::default();
        assert!(parser.push("click 1 2").is_empty());
        assert!(matches!(
            parser.finish(false).as_slice(),
            [Line::Command(Command::Click { .. })]
        ));
    }

    #[test]
    fn an_open_type_waits_for_a_complete_nonblank_line() {
        let mut parser = LineParser::default();
        assert!(parser
            .push("type \"https://www.baidu.com  \r\n \r\n  \" ")
            .is_empty());
        assert_eq!(
            parser.push("\r\n"),
            [Line::Command(command(
                r#"type "https://www.baidu.com  \n""#
            ))]
        );
        assert!(parser.push("1. TYPE \"a\\tb\n\nkey enter").is_empty());
        assert_eq!(
            parser.finish(false),
            [
                Line::Command(command(r#"type "a\tb""#)),
                Line::Command(command("key enter"))
            ]
        );
        assert_eq!(
            parser.push("type \"a\\\"\n"),
            [Line::Command(Command::Type { text: "a\\".into() })]
        );
    }

    #[test]
    fn open_type_at_the_end_needs_a_complete_reply() {
        for text in ["type \"上海", "type \"上海\n", "type \"上海\r\n \n"] {
            for truncated in [false, true] {
                let mut parser = LineParser::default();
                assert!(parser.push(text).is_empty());
                let lines = parser.finish(truncated);
                if truncated {
                    assert!(lines.is_empty());
                } else {
                    assert_eq!(lines, [Line::Command(command("type \"上海\""))]);
                }
                assert!(parser.finish(false).is_empty());
            }
        }
        let mut parser = LineParser::default();
        assert!(parser.push("type \"unfinished\nkey ent").is_empty());
        assert!(parser.finish(true).is_empty());
        assert!(parser.push("type \"").is_empty());
        assert!(matches!(
            &parser.finish(false)[..],
            [Line::Invalid { reason, .. }] if reason == "empty text"
        ));
    }

    #[test]
    fn only_type_recovers_and_never_types_the_first_line_of_prose() {
        for line in ["note \"a", "ask \"a", "done \"a", "click 1 2 \"a"] {
            assert!(matches!(
                &LineParser::default().push(&format!("{line}\n"))[..],
                [Line::Invalid { reason, .. }] if reason == "missing closing quote"
            ));
        }
        for next in ["another line\"", "key what", "```", "# comment", "type \"b"] {
            let mut parser = LineParser::default();
            let mut expected = vec![Line::Invalid {
                line: "type \"a".into(),
                reason: "missing closing quote".into(),
            }];
            let rest = format!("{next}\nlook\n");
            expected.extend(LineParser::default().push(&rest));
            assert!(parser.push("type \"a\n").is_empty());
            assert_eq!(parser.push(&rest), expected, "{next}");
        }
    }

    #[test]
    fn overlong_lines_cannot_be_recovered_or_overtake_an_open_type() {
        let long = format!("type \"{}", "x".repeat(MAX_LINE_BYTES));
        let mut parser = LineParser::default();
        assert!(parser.push("type \"first\n").is_empty());
        assert!(matches!(
            &parser.push(&format!("{long}\nkey enter\n"))[..],
            [Line::Invalid { reason: first, .. }, Line::Invalid { reason: second, .. }, Line::Command(Command::Key { .. })]
                if first == "missing closing quote" && second == "line too long"
        ));
        assert!(parser.finish(false).is_empty());
    }

    #[test]
    fn preview_waits_for_both_coordinates_and_following_whitespace() {
        let mut parser = LineParser::default();
        assert_eq!(parser.push("click 26"), Vec::new());
        assert_eq!(parser.preview(), None);
        parser.push("2 50");
        assert_eq!(parser.preview(), None);
        parser.push("7 ");
        assert_eq!(parser.preview(), Some((262.0, 507.0)));
        let mut parser = LineParser::default();
        parser.push("click (262, 507)");
        assert_eq!(parser.preview(), None);
        parser.push(" ");
        assert_eq!(parser.preview(), Some((262.0, 507.0)));
    }

    #[test]
    fn overlong_line_is_reported_once_and_the_rest_is_skipped() {
        let long = format!("type \"{}\"\nclick 1 2\n", "x".repeat(MAX_LINE_BYTES));
        let mut parser = LineParser::default();
        let lines = parser.push(&long);
        assert_eq!(
            lines
                .iter()
                .filter(
                    |line| matches!(line, Line::Invalid { reason, .. } if reason == "line too long")
                )
                .count(),
            1
        );
        assert!(matches!(
            lines.last(),
            Some(Line::Command(Command::Click { .. }))
        ));
        assert!(parser.finish(false).is_empty());
    }

    #[test]
    fn click_options_can_surround_the_label() {
        assert_eq!(
            command("click 1 2 ctrl right double \"Save\" shift"),
            Command::Click {
                x: 1.0,
                y: 2.0,
                button: MouseButton::Right,
                count: 2,
                modifiers: Modifiers {
                    ctrl: true,
                    shift: true,
                    alt: false,
                    super_key: false,
                },
                label: Some("Save".into()),
            }
        );
        assert_eq!(
            command("click 1 2 ctrl \"Save now\""),
            Command::Click {
                x: 1.0,
                y: 2.0,
                button: MouseButton::Left,
                count: 1,
                modifiers: Modifiers {
                    ctrl: true,
                    shift: false,
                    alt: false,
                    super_key: false,
                },
                label: Some("Save now".into()),
            }
        );
    }

    #[test]
    fn a_label_never_turns_into_a_click_option() {
        assert!(matches!(
            command("12. click 5 5 Login button"),
            Command::Click { button: MouseButton::Left, label: Some(label), .. } if label == "Login button"
        ));
        assert!(matches!(
            command("click 5 5 \"turn right\""),
            Command::Click {
                button: MouseButton::Left,
                ..
            }
        ));
        for line in [
            "click 5 5 Arrow right",
            "click 5 5 right button",
            "click 5 5 x \"y\"",
        ] {
            assert!(matches!(
                parse_complete_line(line),
                Some(Line::Invalid { .. })
            ));
        }
    }

    #[test]
    fn coordinate_forms_and_zoom_normalization() {
        assert_eq!(
            command("move 262,507"),
            Command::Move {
                x: 262.0,
                y: 507.0,
                label: None,
            }
        );
        assert_eq!(
            command("drag (1, 2) 3,4 target"),
            Command::Drag {
                x1: 1.0,
                y1: 2.0,
                x2: 3.0,
                y2: 4.0,
                label: Some("target".into()),
            }
        );
        assert_eq!(
            command("zoom 8 9 2 3"),
            Command::Zoom {
                x1: 2.0,
                y1: 3.0,
                x2: 8.0,
                y2: 9.0,
            }
        );
    }

    #[test]
    fn zoom_ignores_quoted_labels() {
        let plain = "zoom 340 470 700 510";
        for label in [r#""list price""#, r#""指导价""#, r#""price\""#] {
            let zoom = command(&format!("{plain} {label}"));
            assert_eq!(zoom, command(plain));
            assert_eq!(zoom.source(), plain);
            assert_eq!(zoom.describe(), plain);
        }
    }

    #[test]
    fn zoom_waits_for_the_whole_line_across_chunks() {
        let mut parser = LineParser::default();
        for chunk in ["zoom 340 470", " 700 510", " \"指", "导价\""] {
            assert!(parser.push(chunk).is_empty());
        }
        assert_eq!(
            parser.push("\n"),
            [Line::Command(command("zoom 340 470 700 510"))]
        );
        assert!(parser.finish(false).is_empty());
    }

    #[test]
    fn draw_uses_click_coordinates_and_keeps_arrow_direction() {
        let normalize = |line, space| {
            let Command::Draw(drawing) = command(line) else {
                panic!()
            };
            drawing.normalized(space, (800, 400))
        };
        let grid = CoordinateSpace::Normalized;
        let pixels = CoordinateSpace::ImagePixels;
        assert_eq!(
            normalize("- DRAW Circle (250, 750) 100 \"next\"", grid).unwrap(),
            normalize("draw circle 200 300 80 next", pixels).unwrap()
        );
        assert_eq!(
            normalize("draw box 808,400 (80, 100)", pixels)
                .unwrap()
                .shape,
            Shape::Box {
                x1: 0.1,
                y1: 0.25,
                x2: 1.0,
                y2: 1.0
            }
        );
        assert_eq!(
            normalize("draw arrow 900 450 100 450", grid).unwrap().shape,
            Shape::Arrow {
                x1: 0.9,
                y1: 0.45,
                x2: 0.1,
                y2: 0.45
            }
        );
        assert_eq!(
            normalize("draw text 12 405 abc", pixels).unwrap_err(),
            "y coordinate 405 is outside the valid range 0 to 400"
        );
        assert_eq!(
            normalize("draw arrow 1011 0 1 2", grid).unwrap_err(),
            "x coordinate 1011 is outside the valid range 0 to 1000"
        );
        assert!(normalize("draw box 1000 0 1010 1", grid).is_err());
        for shape in ["circle 5 6 1", "box 3 4 6 7", "arrow 5 6 7 8", "text 1 2"] {
            let text = format!("draw {shape} \"{}\\nX\"", "界".repeat(79));
            let parsed = command(&text);
            assert_eq!(
                parsed.label(),
                Some(format!("{} ", "界".repeat(79)).as_str())
            );
            assert_eq!(command(&parsed.source()), parsed);
            assert_eq!(
                to_agent_action(&parsed, grid, (800, 400), (1600, 800)).unwrap(),
                None
            );
        }
        assert_eq!(command("draw clear"), Command::Draw(Drawing::clear()));
    }

    #[test]
    fn draw_rejects_empty_shapes_and_malformed_arguments() {
        for line in [
            "draw circle 1 2 0",
            "draw circle 1 2 -1",
            "draw circle 1 2 NaN",
            "draw box 0 10 1 10",
            "draw box 2 3 2 4",
            "draw arrow 1 2 1 2",
            "draw arrow 1 2 3",
            "draw text -1 0 foo",
        ] {
            assert_eq!(
                parse_command(line).unwrap_err(),
                "invalid coordinates",
                "{line}"
            );
        }
        assert_eq!(parse_command("draw text 1 2").unwrap_err(), "empty text");
        assert_eq!(
            parse_command("draw text 1 2 \"\"").unwrap_err(),
            "empty text"
        );
        assert_eq!(
            parse_command("draw text 1 2 \"abc").unwrap_err(),
            "missing closing quote"
        );
        assert_eq!(
            parse_command("draw clear now").unwrap_err(),
            "unexpected trailing text"
        );
        assert_eq!(
            parse_command("draw line 1 2").unwrap_err(),
            "unknown command"
        );
    }

    #[test]
    fn type_unescapes_only_documented_escapes() {
        assert_eq!(
            command("type \"a\\nb\\tC:\\path \\\"q\\\" \\d\""),
            Command::Type {
                text: "a\nb\tC:\\path \"q\" \\d".into(),
            }
        );
    }

    #[test]
    fn key_names_are_canonical_and_shifted_when_needed() {
        assert_eq!(
            command("key alt+ctrl+delete"),
            Command::Key {
                keysyms: vec![CTRL_L, ALT_L, 0xffff],
            }
        );
        assert_eq!(
            command("key ctrl++"),
            Command::Key {
                keysyms: vec![CTRL_L, SHIFT_L, 0x2b],
            }
        );
        assert_eq!(
            command("key A"),
            Command::Key {
                keysyms: vec![SHIFT_L, 0x41],
            }
        );
        assert_eq!(
            command("key F12"),
            Command::Key {
                keysyms: vec![0xffc9],
            }
        );
    }

    #[test]
    fn close_keys_use_the_held_modifiers_and_the_widest_affected_scope() {
        for (combo, expected) in [
            ("ctrl+w", Some(CloseKey::Tab)),
            ("ctrl+W", Some(CloseKey::Window)),
            ("alt+f4+enter", Some(CloseKey::Window)),
            ("ctrl+shift+w+q", Some(CloseKey::Quit)),
            ("ctrl+alt+q", None),
            ("ctrl+shift+f4", None),
        ] {
            assert_eq!(command(&format!("key {combo}")).close_key(), expected);
        }
    }

    #[test]
    fn punctuation_names_match_the_literal_keys_with_and_without_modifiers() {
        for (name, key) in [
            ("minus", '-'),
            ("equal", '='),
            ("equals", '='),
            ("comma", ','),
            ("period", '.'),
            ("dot", '.'),
            ("slash", '/'),
            ("backslash", '\\'),
            ("semicolon", ';'),
            ("apostrophe", '\''),
            ("quote", '\''),
            ("grave", '`'),
            ("backquote", '`'),
            ("bracketleft", '['),
            ("bracketright", ']'),
        ] {
            for prefix in ["", "ctrl+", "shift+"] {
                assert_eq!(
                    command(&format!("key {prefix}{name}")),
                    command(&format!("key {prefix}{key}"))
                );
            }
        }
    }

    #[test]
    fn every_documented_key_name_maps_to_a_keycode() {
        for name in [
            "enter",
            "return",
            "esc",
            "escape",
            "tab",
            "space",
            "backspace",
            "delete",
            "del",
            "insert",
            "home",
            "end",
            "pageup",
            "pagedown",
            "up",
            "down",
            "left",
            "right",
            "arrowup",
            "arrowdown",
            "arrowleft",
            "arrowright",
            "ctrl",
            "control",
            "shift",
            "alt",
            "option",
            "super",
            "meta",
            "win",
            "cmd",
            "plus",
            "f1",
            "f2",
            "f3",
            "f4",
            "f5",
            "f6",
            "f7",
            "f8",
            "f9",
            "f10",
            "f11",
            "f12",
        ] {
            let combo = if matches!(
                name,
                "ctrl" | "control" | "shift" | "alt" | "option" | "super" | "meta" | "win" | "cmd"
            ) {
                format!("{name}+a")
            } else {
                format!("key {name}")
            };
            let line = if combo.starts_with("key ") {
                combo
            } else {
                format!("key {combo}")
            };
            let Command::Key { keysyms } = command(&line) else {
                panic!("not a key")
            };
            assert!(keysyms
                .iter()
                .all(|keysym| keysym_to_keycode(*keysym).is_some()));
        }
    }

    #[test]
    fn invalid_lines_keep_a_bounded_copy_and_reason() {
        let mut parser = LineParser::default();
        let lines = parser.push("hello world\n");
        assert_eq!(
            lines,
            vec![Line::Invalid {
                line: "hello world".into(),
                reason: "unknown command".into(),
            }]
        );
        let invalid = format!("{}\n", "é".repeat(250));
        let lines = parser.push(&invalid);
        let Some(Line::Invalid { line, .. }) = lines.first() else {
            panic!("expected invalid")
        };
        assert_eq!(line.chars().count(), 200);
    }

    #[test]
    fn normalized_coordinates_convert_at_edges_and_clamp_one_percent() {
        let point =
            point_to_desktop(1000.0, 0.0, CoordinateSpace::Normalized, (1, 1), (101, 51)).unwrap();
        assert_eq!(point, (100, 0));
        let point =
            point_to_desktop(1010.0, 10.1, CoordinateSpace::Normalized, (1, 1), (101, 51)).unwrap();
        assert_eq!(point, (100, 1));
        let error = point_to_desktop(1010.01, 0.0, CoordinateSpace::Normalized, (1, 1), (101, 51))
            .unwrap_err();
        assert!(error.contains("0 to 1000"));
    }

    #[test]
    fn image_pixels_scale_to_the_desktop() {
        assert_eq!(
            point_to_desktop(
                500.0,
                250.0,
                CoordinateSpace::ImagePixels,
                (500, 250),
                (101, 51)
            )
            .unwrap(),
            (100, 50)
        );
        assert_eq!(
            point_to_desktop(
                250.0,
                125.0,
                CoordinateSpace::ImagePixels,
                (500, 250),
                (101, 51)
            )
            .unwrap(),
            (50, 25)
        );
    }

    #[test]
    fn conversion_builds_actions_and_scroll_direction() {
        let click = command("click 500 500 right double ctrl");
        assert_eq!(
            to_agent_action(&click, CoordinateSpace::Normalized, (0, 0), (101, 101)).unwrap(),
            Some(AgentAction::Click {
                x: 50,
                y: 50,
                button: 2,
                count: 2,
                modifiers: vec![CTRL_L],
                allow_line_change: false,
            })
        );
        let scroll = command("scroll 500 500 down 1");
        assert_eq!(
            to_agent_action(&scroll, CoordinateSpace::Normalized, (0, 0), (101, 101)).unwrap(),
            Some(AgentAction::Scroll {
                x: 50,
                y: 50,
                dx: 0,
                dy: 81,
            })
        );
        assert_eq!(
            to_agent_action(
                &Command::ReplaceTab,
                CoordinateSpace::Normalized,
                (0, 0),
                (101, 101)
            )
            .unwrap(),
            Some(AgentAction::ReplaceTab)
        );
        assert_eq!(
            to_agent_action(
                &Command::Look,
                CoordinateSpace::Normalized,
                (0, 0),
                (101, 101)
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn scroll_distance_uses_the_desktop_axis_and_screen_count() {
        for (size, screens, horizontal, vertical) in [
            ((1280, 720), 0.5, 512, 288),
            ((1280, 720), 1.0, 1024, 576),
            ((1280, 720), 3.0, 3072, 1728),
            ((1920, 1080), 0.5, 768, 432),
            ((1920, 1080), 1.0, 1536, 864),
            ((1920, 1080), 3.0, 4608, 2592),
        ] {
            for (direction, dx, dy) in [
                ("up", 0, -vertical),
                ("down", 0, vertical),
                ("left", -horizontal, 0),
                ("right", horizontal, 0),
            ] {
                let scroll = command(&format!("scroll 0 0 {direction} {screens}"));
                assert_eq!(
                    to_agent_action(&scroll, CoordinateSpace::ImagePixels, (640, 360), size)
                        .unwrap(),
                    Some(AgentAction::Scroll { x: 0, y: 0, dx, dy }),
                    "{size:?} {scroll:?}"
                );
            }
        }
    }

    #[test]
    fn scroll_defaults_to_half_a_screen_and_clamps_the_amount() {
        for (amount, expected) in [("", "0.5"), (" 0", "0.1"), (" 5", "3")] {
            assert_eq!(
                command(&format!("scroll 0 0 down{amount}")).describe(),
                format!("scroll 0 0 down {expected}")
            );
        }
    }

    #[test]
    fn type_description_contains_only_the_character_count() {
        let command = Command::Type {
            text: "secret 密码".into(),
        };
        let description = command.describe();
        assert_eq!(description, "type 9 characters");
        assert!(!description.contains("secret"));
        assert!(!description.contains("密码"));
    }

    #[test]
    fn every_byte_split_of_ascii_commands_is_equivalent() {
        let text = concat!(
            "click 1 2\ntype \"abc\"\nkey ctrl+l\n",
            "type \"https://www.dangdang.com\\n\"\n",
            "type \"http://www.weather.com.cn\"\\n\r\n",
            "type \"https://www.baidu.com\r\n\n  \"  \r\n",
            "type \"https://www.12306.cn/index/\nkey enter\nwait 5000\n",
            "type \"last\nkey enter"
        );
        let expected = commands(concat!(
            "click 1 2\ntype \"abc\"\nkey ctrl+l\n",
            "type \"https://www.dangdang.com\\n\"\n",
            "type \"http://www.weather.com.cn\\n\"\n",
            "type \"https://www.baidu.com\\n\"\n",
            "type \"https://www.12306.cn/index/\"\nkey enter\nwait 5000\n",
            "type \"last\"\nkey enter\n"
        ));
        for split in 0..=text.len() {
            let mut parser = LineParser::default();
            let mut lines = parser.push(&text[..split]);
            lines.extend(parser.push(&text[split..]));
            lines.extend(parser.finish(false));
            let parsed: Vec<Command> = lines
                .into_iter()
                .map(|line| match line {
                    Line::Command(command) => command,
                    other => panic!("expected command, got {other:?}"),
                })
                .collect();
            assert_eq!(parsed, expected, "split {split}");
        }
    }

    #[test]
    fn only_quoted_app_names_ignore_trailing_text() {
        for (line, expected) in [
            (r#"start "骑行笔记" now"#, r#"start "骑行笔记""#),
            (r#"start "App" --option"#, "start App"),
            (
                r#"switch "Mail Client" (app command)"#,
                "switch Mail Client",
            ),
            (r#"close "Mail" extra"#, "close Mail"),
            (r#"close "Editor \"A\"" then "B""#, r#"close Editor "A""#),
            (r#"start "App\\" now"#, "start App\\"),
            ("start Mail Client now", r#"start "Mail Client now""#),
        ] {
            assert_eq!(command(line), command(expected), "{line}");
        }
        let mut parser = LineParser::default();
        assert!(parser.push("start \"X\"").is_empty());
        assert!(matches!(
            &parser.push("look\nlook\n")[..],
            [Line::Invalid { line, .. }, Line::Command(Command::Look)] if line == "start \"X\"look"
        ));
    }

    #[test]
    fn malformed_and_strict_forms_are_invalid() {
        for line in [
            "click -1 2",
            "click 1",
            "click 1 2 \"one\" extra",
            "move 1 2 \"unclosed",
            "scroll 1 2 sideways",
            "scroll 1 2 down nope",
            "type unquoted",
            "type \"value\" \\n",
            "type \"\"",
            "key ctrl+wat",
            "key ctrl+",
            "wait 1 extra",
            "zoom 1 1 1 2",
            "zoom 1 2 3 4 5",
            "zoom 1 2 3 4 list price",
            "zoom 1 2 3 4 \"price\" extra",
            "zoom 1 2 3 4 \"unclosed",
            "look extra",
            "apps extra",
            "replacetab extra",
            "closetabs extra",
            "switch",
            "switch \"\"",
            "start \"App\\\"",
            "start \"  \"",
            "close",
            "close \"  \"",
            "close \"Mail\"key enter",
            "note \"value\" now",
            "ask \"value\" now",
            "done \"value\" now",
            "type \"value\" now",
        ] {
            let mut parser = LineParser::default();
            let lines = parser.push(&format!("{line}\n"));
            assert!(
                matches!(lines.first(), Some(Line::Invalid { .. })),
                "{line}: {lines:?}"
            );
        }
    }

    #[test]
    fn modifier_only_key_is_valid() {
        assert_eq!(
            command("key ctrl"),
            Command::Key {
                keysyms: vec![CTRL_L],
            }
        );
    }

    #[test]
    fn command_source_round_trips_through_the_parser() {
        let cases = commands(concat!(
            "click 262.5 507 right double ctrl shift \"Log \\\"in\\\"\n",
            "move 1 2 \"target\"\n",
            "drag 1 2 3.5 4 \"piece\"\n",
            "scroll 5 6 down 1.5 \"list\"\n",
            "type \"line1\\nline2\\t\\\"q\\\" back\\\\slash\"\n",
            "key ctrl+l\n",
            "replacetab\n",
            "closetabs\n",
            "wait 250\n",
            "look\n",
            "apps\n",
            "switch Mail Client\n",
            "start \"Editor \\\"A\\\"\"\n",
            "close \"Editor \\\"A\\\"\"\n",
            "zoom 10.5 20 300 400\n",
            "note \"remember \\\"this\\\"\"\n",
            "ask \"what now?\"\n",
            "done \"finished\\nwell\"\n",
        ));
        assert_eq!(cases.len(), 18);
        for parsed in cases {
            assert_eq!(command(&parsed.source()), parsed, "{}", parsed.source());
        }
    }
}
