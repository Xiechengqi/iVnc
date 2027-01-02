use super::*;
use crate::agent::{
    engine::EngineErrorKind,
    memory::{looks_secret, sensitive},
    schedule::Disabled,
    task::{StepResult, StepView, TaskError},
};

pub(super) fn chinese(text: &str) -> bool {
    !text.contains(|c|matches!(c,'\u{3040}'..='\u{30ff}'|'\u{ff66}'..='\u{ff9d}'|'\u{1100}'..='\u{11ff}'|'\u{3130}'..='\u{318f}'|'\u{a960}'..='\u{a97f}'|'\u{ac00}'..='\u{d7af}'|'\u{d7b0}'..='\u{d7ff}'))
        && text.contains(han)
}

pub(super) fn han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{323af}')
}

pub(super) fn tr(zh: bool, cn: &'static str, en: &'static str) -> &'static str {
    if zh {
        cn
    } else {
        en
    }
}

pub(super) fn notice(text: &str, limit: usize) -> Outgoing {
    Outgoing {
        parts: answer::plain(text, Vec::new(), limit),
        ..Default::default()
    }
}

pub(super) fn buttons(id: u64, permission: bool, zh: bool) -> Vec<Button> {
    let keys = if permission {
        [("yes", tr(zh, "可以", "Yes")), ("no", tr(zh, "不要", "No"))]
    } else {
        [
            ("stop", tr(zh, "停止", "Stop")),
            ("screen", tr(zh, "看画面", "Screen")),
        ]
    };
    keys.into_iter()
        .map(|(kind, label)| Button {
            label: label.into(),
            data: format!("{kind}:{id}"),
        })
        .collect()
}

pub(super) fn paused_waiting(zh: bool) -> &'static str {
    tr(
        zh,
        "前面的事停住了。回复“继续”接着做，回复“停止”结束它；这句已排队。",
        "The previous task is paused. Reply “continue” to go on with it or “stop” to end it. Your request is queued.",
    )
}

pub(super) fn control_error(e: &ApiError, zh: bool) -> &'static str {
    match e.code {
        "agent_not_configured" | "agent_engine_invalid" => tr(
            zh,
            "请先在 iVnc 设置里检查模型。",
            "Check the model in iVnc settings first.",
        ),
        "text_invalid" => tr(
            zh,
            "请发送 1 到 8000 个字符。",
            "Please send 1 to 8000 characters.",
        ),
        "task_ended" | "no_task" => tr(zh, "这件事已经结束了", "This task has ended."),
        "image_missing" => tr(
            zh,
            "iVnc 重启过，图片没有保留。请把图片和要求再发一次。",
            "iVnc restarted and the pictures are gone. Please send them again with your request.",
        ),
        "image_limit" => tr(
            zh,
            "这件事收到的图片太多了。请等它做完再发。",
            "This task has too many pictures. Send more after it ends.",
        ),
        _ => tr(
            zh,
            "操作失败，请稍后再试。",
            "Could not do that. Please try again.",
        ),
    }
}

pub(super) fn too_many(zh: bool) -> &'static str {
    tr(
        zh,
        "一次最多看 4 张图片，多出的没有用上。",
        "Up to 4 pictures at a time. The others were left out.",
    )
}

pub(super) fn photo_problem(problem: PhotoProblem, zh: bool) -> &'static str {
    if problem == PhotoProblem::Failed {
        tr(
            zh,
            "图片没有收到，请再发一次。",
            "The picture did not arrive. Please send it again.",
        )
    } else {
        tr(
            zh,
            "这张图片太大或打不开。请发 10 MB 以内的 JPG 或 PNG。",
            "This picture is too large or cannot be read. Send a JPG or PNG up to 10 MB.",
        )
    }
}

fn reason(why: Option<PauseReason>, error: Option<TaskError>, zh: bool) -> &'static str {
    use EngineErrorKind::*;
    match why {
        Some(PauseReason::Takeover) => tr(zh, "你接手了操作", "You took over"),
        Some(PauseReason::User) => tr(zh, "已手动暂停", "Paused manually"),
        Some(PauseReason::Question) => tr(zh, "需要你的回答", "Waiting for your answer"),
        Some(PauseReason::Limit) => tr(zh, "达到任务上限", "Task limit reached"),
        Some(PauseReason::Stuck) => tr(zh, "操作连续没有进展", "No progress"),
        Some(PauseReason::Restarted) => tr(zh, "iVnc 重启过", "iVnc restarted"),
        _ => match error {
            Some(TaskError::AppClosed) => tr(zh, "应用被关闭了", "The app closed"),
            Some(TaskError::Model { kind, .. }) => match kind {
                Config | Protocol => tr(zh, "请检查模型设置", "Check the model settings"),
                Auth => tr(
                    zh,
                    "请检查模型密钥和权限",
                    "Check the model key and permissions",
                ),
                NotFound => tr(zh, "找不到模型或接口", "Model or endpoint not found"),
                Rejected => tr(zh, "模型服务拒绝了请求", "Model request rejected"),
                Connect => tr(zh, "连不上模型服务", "Cannot reach the model service"),
                RateLimited => tr(
                    zh,
                    "模型请求太多或额度用完了",
                    "Model rate or quota limit reached",
                ),
                Server => tr(zh, "模型服务暂时出错", "Model service error"),
                Timeout => tr(zh, "模型回复超时", "Model timed out"),
                Interrupted => tr(zh, "模型回复中断", "Model response interrupted"),
            },
            None => tr(zh, "任务出错", "Task error"),
        },
    }
}

pub(super) fn pause(v: &TaskView, zh: bool) -> String {
    let mut text = if v.reason == Some(PauseReason::Question) && v.question.is_some() {
        String::new()
    } else {
        let why = reason(v.reason, v.error, zh);
        if zh {
            format!("{why}。回复“继续”接着做。")
        } else {
            format!("{why}. Reply “continue” to resume.")
        }
    };
    if let Some(question) = &v.question {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(question);
    }
    text
}

pub(super) fn heading(text: &str) -> String {
    if chinese(text) {
        format!("定时任务 · {text}\n")
    } else {
        format!("Scheduled · {text}\n")
    }
}

pub(super) fn yes_or_no(text: &str, zh: bool) -> Option<&'static str> {
    match text.trim() {
        "可以" => Some("可以"),
        "不要" => Some("不要"),
        word if word.eq_ignore_ascii_case("yes") => Some(tr(zh, "可以", "Yes")),
        word if word.eq_ignore_ascii_case("no") => Some(tr(zh, "不要", "No")),
        _ => None,
    }
}

pub(super) fn one_line(text: &str, limit: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line,
    }
}

/// Goes above an answer in the chats of the accounts that did not ask.
pub(super) fn asked_by(who: &str, v: &TaskView) -> String {
    let question = one_line(&v.request, 100);
    let pictures = v.images.iter().filter(|i| i.at == 0 && !i.earlier).count();
    if chinese(&v.request) {
        let note = match pictures {
            0 => String::new(),
            n => format!("（附 {n} 张图）"),
        };
        format!("来自 {who} 的提问：{question}{note}\n")
    } else {
        let note = match pictures {
            0 => String::new(),
            1 => " (with 1 picture)".into(),
            n => format!(" (with {n} pictures)"),
        };
        format!("Asked by {who}: {question}{note}\n")
    }
}

pub(super) fn schedule_failure(s: &Schedule) -> Option<String> {
    let zh = chinese(&s.text);
    let mut text = heading(&s.text);
    let mut failure = match s.last_run.as_ref().map(|r| r.status) {
        Some(Status::NoModel) => tr(zh, "没有可用模型。", "No model available."),
        Some(Status::MissedOffline) => tr(zh, "离线时错过了这次任务。", "Missed while offline."),
        Some(Status::MissedBusy) => tr(zh, "其他任务占用时间太长。", "Missed while busy."),
        _ => "",
    }
    .to_owned();
    if let Some(disabled) = s.disabled_reason {
        failure.push_str(match disabled {
            Disabled::AppDeleted => tr(
                zh,
                "应用已删除，定时任务已停用。",
                "Schedule disabled because the app was deleted.",
            ),
            Disabled::Failures => tr(
                zh,
                "多次失败，定时任务已停用。",
                "Schedule disabled after repeated failures.",
            ),
        });
    }
    if failure.is_empty() {
        return None;
    }
    text.push_str(&failure);
    Some(text)
}

pub(super) fn stopped(v: &TaskView, schedules: &[Schedule]) -> String {
    let zh = chinese(&v.request);
    if let Some(last) = v
        .schedule
        .as_ref()
        .and_then(|run| schedules.iter().find(|s| s.id == run.id))
        .and_then(|s| s.last_run.as_ref())
        .filter(|r| r.status == Status::Attention && r.at >= v.started_at)
    {
        let why = reason(last.reason, None, zh);
        return if zh {
            format!("{why}，等待 30 分钟后已停止。")
        } else {
            format!("{why}. Stopped after waiting 30 minutes.")
        };
    }
    tr(zh, "已停止。", "Stopped.").into()
}

// The field typed into, when the steps before tell. The text itself never
// leaves iVnc.
fn field(before: &[StepView], zh: bool) -> Option<String> {
    for step in before.iter().rev() {
        match (step.kind.as_str(), step.text.as_str()) {
            ("type" | "wait" | "look" | "note" | "round", _)
            | ("key", "key ctrl+a" | "key backspace" | "key delete") => {}
            ("key", "key ctrl+l" | "key alt+d" | "key f6") => {
                return Some(tr(zh, "地址栏", "the address bar").into())
            }
            ("click", text) if !skipped(step) => {
                return Some(label(text))
                    .filter(|label| !label.is_empty())
                    .map(str::to_owned)
            }
            _ => return None,
        }
    }
    None
}

fn label(text: &str) -> &str {
    text.split_once('"')
        .and_then(|(_, v)| v.strip_suffix('"'))
        .unwrap_or_default()
}

fn skipped(step: &StepView) -> bool {
    matches!(
        step.result,
        StepResult::Rejected(_) | StepResult::Stale | StepResult::Skipped
    )
}

fn phrase(kind: &str, text: &str, site: Option<&String>, before: &[StepView], zh: bool) -> String {
    if let Some(site) = site {
        return format!("{} {site}", tr(zh, "打开", "Open"));
    }
    let mut words = text.split_whitespace();
    let first = words.next().unwrap_or_default();
    let name = if kind.is_empty() || kind == "command" {
        first
    } else {
        kind
    };
    let label = label(text);
    let verb = match name {
        // A code can also be entered on a keypad on the screen.
        "click" if matches!(label.as_bytes(), [b'0'..=b'9']) => {
            return tr(zh, "点击数字", "Click a digit").into()
        }
        "click" => tr(zh, "点击", "Click"),
        "move" if label.is_empty() => tr(zh, "移动光标", "Move the pointer"),
        "move" => tr(zh, "移动光标到", "Move to"),
        "drag" => tr(zh, "拖动", "Drag"),
        "switch" => tr(zh, "切换到", "Switch to"),
        "start" => tr(zh, "启动", "Start"),
        "close" => tr(zh, "关闭", "Close"),
        "skill" => tr(zh, "查看技能", "Read skill"),
        "draw" => tr(zh, "标注", "Mark"),
        "scroll" => match words.find(|w| matches!(*w, "down" | "up" | "left" | "right")) {
            Some("down") => tr(zh, "向下滚动", "Scroll down"),
            Some("up") => tr(zh, "向上滚动", "Scroll up"),
            Some("left") => tr(zh, "向左滚动", "Scroll left"),
            Some("right") => tr(zh, "向右滚动", "Scroll right"),
            _ => tr(zh, "滚动", "Scroll"),
        },
        "key" => {
            let key = words.next().unwrap_or_default();
            // A single character is typed text as well.
            return if key.strip_prefix("shift+").unwrap_or(key).chars().count() > 1 {
                format!("{} {key}", tr(zh, "按", "Press"))
            } else {
                tr(zh, "按键", "Press a key").into()
            };
        }
        "type" => {
            return match field(before, zh) {
                Some(field) if zh => format!("在 {field} 输入"),
                Some(field) => format!("Type in {field}"),
                None => tr(zh, "输入文字", "Type text").into(),
            }
        }
        "note" => {
            let note = label.split("\\n").next().unwrap_or_default().trim();
            return if note.is_empty() || sensitive(label) || looks_secret(label) {
                tr(zh, "记录", "Note").into()
            } else if zh {
                format!("记下：{note}")
            } else {
                format!("Noted: {note}")
            };
        }
        "ivnc" => {
            return tr(
                zh,
                "查看 iVnc 自己的任务、记忆和聊天连接",
                "View iVnc's own tasks, memories and chats",
            )
            .into()
        }
        "apps" => return tr(zh, "查看应用列表", "View the application list").into(),
        "readall" => return tr(zh, "读取整页文字", "Read full page text").into(),
        "open" => return tr(zh, "打开网址", "Open address").into(),
        "replacetab" => {
            return tr(
                zh,
                "新建空标签页并关闭当前页",
                "Replace the tab with an empty tab",
            )
            .into()
        }
        "closetabs" => return tr(zh, "关闭多余的标签页", "Close extra tabs").into(),
        "schedule" => return tr(zh, "设置定时任务", "Set up a schedule").into(),
        "remember" | "habit" => return tr(zh, "记住", "Remember").into(),
        "keep" => return tr(zh, "保存图片", "Keep a picture").into(),
        "wait" => return tr(zh, "等待", "Wait").into(),
        "ask" => return tr(zh, "提问", "Ask").into(),
        "zoom" => return tr(zh, "放大查看", "Zoom in").into(),
        "done" => return tr(zh, "完成", "Done").into(),
        _ => return tr(zh, "查看画面", "Look at the screen").into(),
    };
    format!("{verb} {label}").trim_end().to_owned()
}

// The steps after the given number, the one being done last.
fn steps(v: &TaskView, after: u64, zh: bool) -> Vec<String> {
    let mut lines: Vec<(String, usize)> = Vec::new();
    let mut add = |line: String| match lines.last_mut() {
        Some((last, times)) if *last == line => *times += 1,
        _ => lines.push((line, 1)),
    };
    for (i, s) in v.steps.iter().enumerate() {
        if s.number > after
            && !skipped(s)
            && !matches!(s.kind.as_str(), "look" | "wait" | "round" | "done")
        {
            add(phrase(&s.kind, &s.text, s.site.as_ref(), &v.steps[..i], zh));
        }
    }
    if let Some(activity) = &v.activity {
        if let Some(text) = &activity.label {
            // A drawing stays the activity after it became a step.
            let drawn = v
                .steps
                .last()
                .is_some_and(|s| s.kind == "draw" && s.text == *text);
            if !drawn {
                add(phrase("", text, activity.site.as_ref(), &v.steps, zh));
            }
        }
    }
    lines
        .into_iter()
        .map(|(line, times)| {
            let mut short: String = line.chars().take(60).collect();
            if short.len() < line.len() {
                short.push('…');
            }
            if times > 1 {
                short.push_str(&format!(" ×{times}"));
            }
            short
        })
        .collect()
}

fn latest(v: &TaskView, after: u64, most: usize, zh: bool) -> String {
    let mut lines = steps(v, after, zh);
    let hidden = lines.len().saturating_sub(most);
    lines.drain(..hidden);
    if v.state == TaskState::Running {
        if lines.is_empty() {
            lines.push(tr(zh, "正在看画面，准备下一步", "Looking at the screen").into());
        }
        if let Some(last) = lines.last_mut() {
            last.insert_str(0, "→ ");
        }
    }
    lines.join("\n")
}

fn time(v: &TaskView, zh: bool) -> String {
    let seconds = v.elapsed_running.round() as u64;
    match (seconds / 60, seconds % 60, zh) {
        (0, s, true) => format!("{s} 秒"),
        (0, s, false) => format!("{s} s"),
        (m, s, true) => format!("{m} 分 {s} 秒"),
        (m, s, false) => format!("{m} min {s} s"),
    }
}

fn state(v: &TaskView, still: bool, zh: bool) -> String {
    if v.state != TaskState::Running {
        return closed(Some(v), zh);
    }
    let step = v.step_count().max(1);
    let time = time(v, zh);
    if zh {
        let doing = if still { "还在做" } else { "正在做" };
        format!("{doing} · 第 {step} 步 · {time}")
    } else {
        let doing = if still { "Still working" } else { "Working" };
        format!("{doing} · Step {step} · {time}")
    }
}

fn listed(v: &TaskView, still: bool, after: u64, most: usize) -> String {
    let zh = chinese(&v.request);
    let mut text = state(v, still, zh);
    let steps = latest(v, after, most, zh);
    if !steps.is_empty() {
        text.push('\n');
        text.push_str(&steps);
    }
    text
}

pub(super) fn progress(v: &TaskView) -> String {
    listed(v, false, 0, 4)
}

// The time alone is no reason for an update.
pub(super) fn progress_digest(v: &TaskView) -> [u8; 32] {
    let steps = latest(v, 0, 4, chinese(&v.request));
    digest(&format!("{}\n{steps}", v.step_count()))
}

// Short enough for a picture caption, which would lose its newest lines.
pub(super) fn screen_words(v: &TaskView) -> String {
    listed(v, false, 0, 12)
}

pub(super) fn progress_start(v: &TaskView) -> String {
    let zh = chinese(&v.request);
    match (steps(v, 0, zh).pop(), zh) {
        (Some(action), true) => {
            format!("收到，正在做：{action}。发“画面”随时看，发“停止”停下。")
        }
        (None, true) => "收到，正在做。发“画面”随时看，发“停止”停下。".into(),
        (Some(action), false) => {
            format!("Working on it: {action}. Send “screen” to look, “stop” to stop.")
        }
        (None, false) => "Working on it. Send “screen” to look, “stop” to stop.".into(),
    }
}

pub(super) fn progress_still(v: &TaskView, after: u64) -> String {
    listed(v, true, after, 6)
}

pub(super) fn closed(v: Option<&TaskView>, zh: bool) -> String {
    let Some(v) = v else {
        return tr(zh, "已结束", "Ended").into();
    };
    if v.state == TaskState::Paused {
        return tr(zh, "已暂停", "Paused").into();
    }
    let status = if v.state == TaskState::Stopped {
        tr(zh, "已停止", "Stopped")
    } else {
        tr(zh, "完成", "Done")
    };
    let steps = v.step_count();
    let time = time(v, zh);
    if zh {
        format!("{status} · {steps} 步 · 用时 {time}")
    } else {
        format!("{status} · {steps} steps · {time}")
    }
}
