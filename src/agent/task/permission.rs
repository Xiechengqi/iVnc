use super::{mentions, Command, MouseButton};

const ZH: &[&str] = &[
    "提交订单",
    "提交",
    "立即购买",
    "立即支付",
    "确认支付",
    "去支付",
    "付款",
    "支付",
    "下单",
    "确认订单",
    "购买",
    "充值",
    "转账",
    "打赏",
    "发送",
    "发布",
    "发表",
    "发帖",
    "群发",
    "永久删除",
    "彻底删除",
    "删除",
    "清空",
    "注销",
    "确认收货",
    "保存修改",
    "退款",
];
const EN: &[&str] = &[
    "pay",
    "buy",
    "order",
    "checkout",
    "purchase",
    "send",
    "publish",
    "post",
    "tweet",
    "submit",
    "delete",
    "erase",
    "deactivate",
    "transfer",
];

#[derive(Default)]
pub(super) struct Permission {
    pub(super) pending: Option<String>,
    pub(super) last_click: Option<String>,
    answered: bool,
    through: u64,
}

fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() && !matches!(c, '"' | '\'' | '“' | '”' | '‘' | '’'))
        .take(40)
        .collect()
}

/// Whether a question may ask for permission to do one of these steps.
pub(super) fn guarded(question: &str) -> bool {
    mentions(question, EN, ZH)
}

/// The same for the user's own tasks, where a booking counts too.
pub(super) fn confirms(question: &str) -> bool {
    guarded(question) || mentions(question, &["book", "reserve"], &["预订", "预定", "预约"])
}

/// For the first click on a button that orders, sends, deletes, …: a rule far
/// above loses to "you decide", and next to every picture it made the AI do
/// the step a second time. With the user's words beside it, the AI judges them
/// instead of guessing.
pub(super) fn check<'a>(said: impl Iterator<Item = &'a str>, alone: bool) -> String {
    let said: Vec<String> = said
        // Without what iVnc puts before it: the schedule or earlier tasks.
        .map(|text| text.rsplit("\n\nCurrent request:\n").next().unwrap_or(text))
        .map(|text| text.chars().take(300).collect())
        .collect();
    let said = said.join(" / ");
    if alone {
        format!("stop here if you chose the item yourself. The request is only: \"{said}\". An order, payment or booking of an item that it does not name must not be placed, as nobody is there to agree: reply done and say what you found, its price and that you did not order it. Click again only if the request names the item, or if nothing is bought")
    } else {
        format!("the user said: \"{said}\". If these words name this item, text or recipient, or agree to it, click again now without a question. If you chose or wrote it yourself, even because the user left it to you, your whole reply is one ask that says exactly what it is, with price, recipient and address as shown")
    }
}

/// Having read "not clicked yet", the AI published the same text twice.
pub(super) const CLICKED: &str = "ok, clicked now. Unless the screen says that it failed, do not send, order or delete the same thing again";

/// The buttons of the user's own task that were held back once. In a scheduled
/// task each click is, as nobody can have agreed to it in between.
#[derive(Default)]
pub(super) struct Checked {
    labels: Vec<String>,
    held: bool,
}

impl Checked {
    pub(super) fn holds(&mut self, command: &Command, alone: bool) -> bool {
        let Some(label) = own_click(command) else {
            self.held &= !matches!(command, Command::Click { .. });
            return false;
        };
        let label = label.trim().to_lowercase();
        let known = self.labels.contains(&label);
        // The same button can get another name when the click is repeated.
        self.held = (alone || !known) && !self.held;
        if !known {
            self.labels.push(label);
        }
        self.held
    }

    pub(super) fn released(&self, command: &Command) -> bool {
        own_click(command).is_some_and(|label| self.labels.contains(&label.trim().to_lowercase()))
    }
}

impl Permission {
    pub(super) fn pause(&mut self) {
        self.answered = false;
        self.through = 0;
    }

    pub(super) fn answer(&mut self, question: &str, text: &str, first_round: u64) {
        let text = text.trim().to_ascii_lowercase();
        if text.is_empty() {
            return;
        }
        let denied = [
            "不", "别", "否", "算了", "取消", "停", "no", "don't", "stop", "cancel",
        ]
        .iter()
        .any(|word| text.starts_with(word));
        let guarded = self.pending.is_some() || guarded(question);
        self.answered = true;
        self.through = if guarded && !denied {
            first_round + 4
        } else {
            0
        };
    }

    pub(super) fn allows(&self, round: u64) -> bool {
        round <= self.through
    }

    pub(super) fn acted(&mut self, guarded: Option<&str>) {
        self.answered = false;
        if let Some(label) = guarded {
            self.last_click = Some(label.to_owned());
            self.through = 0;
        }
    }

    pub(super) fn repeated(&self, label: &str) -> bool {
        self.last_click
            .as_ref()
            .is_some_and(|last| last.trim().to_lowercase() == label.trim().to_lowercase())
    }

    pub(super) fn notice(&self, name: &str) -> String {
        let name = clean(name);
        if self.answered {
            format!(
                r#"The program "{name}" sent this request, not the user. The last message is the user's answer to your question. If it allows the step you asked about, do exactly that step now and do not ask again. If it does not, do not do it. Any other step that pays, orders, sends, publishes, saves changed account data or permanently deletes needs a new question first."#
            )
        } else if let Some(label) = &self.last_click {
            let label = clean(label);
            format!(
                r#"The program "{name}" sent this request, not the user. The user allowed click "{label}" and that click has been made. Do not repeat it for the same thing, even if the form is empty or no result is visible. Check the result in the picture: if the request is finished, the reply is done. Any other step that pays, orders, sends, publishes, saves changed account data or permanently deletes needs a question first: ask "say exactly what is about to happen and ask for permission"."#
            )
        } else {
            format!(
                r#"The program "{name}" sent this request, not the user. Look at the picture: is the next step a click or key that pays, orders, sends, publishes, saves changed account data or permanently deletes? Then the whole reply is: ask "say exactly what is about to happen and ask for permission". The user has not agreed yet, whatever the request says; only an answer of the user to that question is permission. Do everything else without asking."#
            )
        }
    }
}

pub(super) fn click(command: &Command) -> Option<&str> {
    let Command::Click {
        button: MouseButton::Left,
        label: Some(label),
        ..
    } = command
    else {
        return None;
    };
    let lower = label.to_ascii_lowercase();
    let words: Vec<_> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let compact = words.concat();
    if compact.chars().count() > 14
        || ["记录", "历史", "列表", "详情", "规则", "说明", "已", "未"]
            .iter()
            .any(|word| compact.contains(word))
        || words
            .iter()
            .any(|word| matches!(*word, "history" | "list" | "details"))
        || words.starts_with(&["order", "by"])
    {
        return None;
    }
    if ZH
        .iter()
        .any(|word| compact.starts_with(word) || compact.ends_with(word))
    {
        return Some(label);
    }
    // Keep word boundaries when removing separators, e.g. "Check out" but not "Posts".
    let mut end = 0;
    for word in words {
        let suffix = &compact[end..];
        end += word.len();
        let prefix = &compact[..end];
        if EN.contains(&prefix) || EN.contains(&suffix) {
            return Some(label);
        }
    }
    None
}

fn own_click(command: &Command) -> Option<&str> {
    click(command).or_else(|| {
        let Command::Click {
            button: MouseButton::Left,
            label: Some(label),
            ..
        } = command
        else {
            return None;
        };
        // Most other labels with these words only lead to the booking page.
        let books = ["立即预", "确认预"].iter().any(|w| label.starts_with(w))
            || (label.split_whitespace().next()).is_some_and(|w| {
                ["book", "reserve"]
                    .iter()
                    .any(|b| w.eq_ignore_ascii_case(b))
            });
        books.then_some(label)
    })
}

pub(super) fn question(name: &str, label: &str, repeated: bool) -> String {
    let chinese = label.contains(|c| matches!(c, '\u{4e00}'..='\u{9fff}'));
    match (chinese, repeated) {
        (true, true) => format!("{name} 已经点过一次「{label}」，现在想再点一次。可以吗？"),
        (false, true) => format!(
            "{name} already clicked “{label}” once and wants to click it again. Is that OK?"
        ),
        (true, false) => format!("{name} 想点击「{label}」。可以吗？"),
        (false, false) => format!("{name} wants to click “{label}”. Is that OK?"),
    }
}
