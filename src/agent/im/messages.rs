use super::*;
use crate::agent::{engine::EngineErrorKind, schedule::Disabled, task::TaskError};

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
        _ => tr(
            zh,
            "操作失败，请稍后再试。",
            "Could not do that. Please try again.",
        ),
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

pub(super) fn action(view: &TaskView, zh: bool) -> String {
    let activity = view.activity.as_ref();
    let last = view.steps.last();
    let (kind, text, site) = if let Some(a) = activity.filter(|a| a.label.is_some()) {
        ("", a.label.as_deref().unwrap_or_default(), a.site.as_ref())
    } else if let Some(s) = last {
        (s.kind.as_str(), s.text.as_str(), s.site.as_ref())
    } else {
        return tr(zh, "正在看画面，准备下一步", "Looking at the screen").into();
    };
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
    let label = text
        .split_once('"')
        .and_then(|(_, v)| v.strip_suffix('"'))
        .unwrap_or_default();
    let verb = match name {
        "click" => tr(zh, "点击", "Click"),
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
            return format!(
                "{} {}",
                tr(zh, "按", "Press"),
                words.next().unwrap_or_default()
            )
        }
        "type" => return tr(zh, "输入文字", "Type text").into(),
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
        "wait" => return tr(zh, "等待", "Wait").into(),
        "note" => return tr(zh, "记录", "Note").into(),
        "ask" => return tr(zh, "提问", "Ask").into(),
        "zoom" => return tr(zh, "放大查看", "Zoom in").into(),
        "done" => return tr(zh, "完成", "Done").into(),
        _ => return tr(zh, "查看画面", "Look at the screen").into(),
    };
    format!("{verb} {label}").trim_end().to_owned()
}

pub(super) fn progress(v: &TaskView) -> String {
    let zh = chinese(&v.request);
    let step = v.step_count().max(1);
    let action: String = action(v, zh).chars().take(120).collect();
    if zh {
        format!("正在做 · 第 {step} 步 · {action}")
    } else {
        format!("Working · Step {step} · {action}")
    }
}

pub(super) fn progress_start(v: &TaskView) -> String {
    let zh = chinese(&v.request);
    let action: String = action(v, zh).chars().take(120).collect();
    if zh {
        format!("正在做 · {action}。发“停止”可以停下。")
    } else {
        format!("Working · {action}. Send “stop” to stop it.")
    }
}

pub(super) fn progress_still(v: &TaskView) -> String {
    let zh = chinese(&v.request);
    let step = v.step_count().max(1);
    let action: String = action(v, zh).chars().take(120).collect();
    if zh {
        format!("还在做 · 第 {step} 步 · {action}")
    } else {
        format!("Still working · Step {step} · {action}")
    }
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
    let seconds = v.elapsed_running.round() as u64;
    if zh {
        format!("{status} · {steps} 步 · 用时 {seconds} 秒")
    } else {
        format!("{status} · {steps} steps · {seconds} s")
    }
}
