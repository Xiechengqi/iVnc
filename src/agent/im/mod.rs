//! One hub per manager. The link lock orders administrative changes and
//! short store transactions. No lock or strong service reference spans I/O.
pub(super) mod answer;
mod messages;
mod telegram;
mod worker;

use super::{
    schedule::{Schedule, Status, HOUR},
    service::{timestamp, AgentService, ServiceInner},
    store::{im::*, AgentStore},
    task::{PauseReason, TaskState, TaskView},
};
use crate::{
    apps::error::ApiError,
    web::auth::{digest, equal_digest},
};
use answer::Span;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use messages::*;
use rand_core::{OsRng, RngCore};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::Digest;
use std::{
    future::Future,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use telegram::{Telegram, NAME};
use tokio::{sync::watch, task::JoinHandle};

#[derive(Clone, Copy)]
struct Capabilities {
    update: bool,
    buttons: bool,
    max_length: usize,
    any_time: bool,
}

struct Batch {
    offset: i64,
    items: Vec<(Account, Incoming)>,
}

struct Photo {
    jpeg: Vec<u8>,
    caption: String,
}

trait Platform: Send + Sync + 'static {
    fn capabilities(&self) -> Capabilities;
    fn receive(&self, offset: i64) -> impl Future<Output = Result<Batch, Failure>> + Send;
    fn text(
        &self,
        chat: i64,
        spans: &[Span],
        buttons: &[Button],
        silent: bool,
    ) -> impl Future<Output = Result<i64, Failure>> + Send;
    fn pictures(
        &self,
        chat: i64,
        photos: &[Photo],
    ) -> impl Future<Output = Result<Vec<i64>, Failure>> + Send;
    fn edit(
        &self,
        chat: i64,
        id: i64,
        text: &str,
        buttons: &[Button],
    ) -> impl Future<Output = Result<(), Failure>> + Send;
    fn typing(&self, chat: i64) -> impl Future<Output = Result<(), Failure>> + Send;
    fn callback(&self, query: &str, text: &str)
        -> impl Future<Output = Result<(), Failure>> + Send;
    fn commands(&self) -> impl Future<Output = Result<(), Failure>> + Send;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Failure {
    Invalid,
    InUse,
    Rate(u64),
    Network,
    Markup,
    Rejected,
    Unconfirmed,
}

impl Failure {
    fn api(self) -> ApiError {
        match self {
            Self::Invalid => ApiError::new("im_token_invalid", "Invalid bot token"),
            Self::InUse => ApiError::new("im_in_use", "Another program is using this bot"),
            Self::Rate(n) => {
                ApiError::new("im_rate_limited", "Try again later").param("retry_after", n)
            }
            Self::Network => ApiError::new(
                "im_offline",
                "Cannot reach the bot service. Check the proxy.",
            ),
            _ => ApiError::new("im_rejected", "The bot service refused the request"),
        }
    }
}

#[derive(Default)]
struct Slot {
    generation: u64,
    worker: Option<JoinHandle<()>>,
}

impl Slot {
    fn cancel(&mut self) {
        self.generation += 1;
        if let Some(worker) = self.worker.take() {
            worker.abort();
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(super) struct Hub {
    slot: Mutex<Slot>,
    pending: Mutex<Weak<Receipt>>,
    pub(super) changes: watch::Sender<()>,
    wake: watch::Sender<()>,
    #[cfg(test)]
    api: std::sync::OnceLock<String>,
}

impl Default for Hub {
    fn default() -> Self {
        Self {
            slot: Mutex::default(),
            pending: Mutex::default(),
            changes: watch::channel(()).0,
            wake: watch::channel(()).0,
            #[cfg(test)]
            api: Default::default(),
        }
    }
}

impl Hub {
    fn receipt(&self, platform: &str, input: &Incoming) -> Arc<Receipt> {
        let receipt = Arc::new(Receipt {
            platform: platform.into(),
            id: input.id.clone(),
            received: input.received,
            wake: self.wake.clone(),
        });
        *self.pending.lock().unwrap() = Arc::downgrade(&receipt);
        receipt
    }

    fn awaiting_checkpoint(&self) -> bool {
        self.pending.lock().unwrap().strong_count() != 0
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connect {
    token: String,
    #[serde(default)]
    proxy: String,
    zone: String,
    #[serde(default)]
    remove_webhook: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    proxy: Option<String>,
    send_schedules: Option<bool>,
}

pub(super) fn invalid() -> ApiError {
    ApiError::new("im_invalid", "Invalid chat settings")
}
fn missing() -> ApiError {
    ApiError::new("im_unlinked", "Connect the chat first")
}

fn strip_proxy_auth(proxy: &str) -> (String, bool) {
    let Some(scheme) = proxy.find("://") else {
        return (proxy.into(), false);
    };
    let start = scheme + 3;
    let rest = &proxy[start..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    if let Some(at) = rest[..end].rfind('@') {
        (format!("{}{}", &proxy[..start], &rest[at + 1..]), true)
    } else {
        (proxy.into(), false)
    }
}

fn same_proxy_without_auth(saved: &str, new: &str) -> bool {
    let (saved, _) = strip_proxy_auth(saved);
    let (new, _) = strip_proxy_auth(new);
    if saved == new {
        return true;
    }
    let normalized = |text: &str| {
        let mut url = reqwest::Url::parse(text).ok()?;
        url.set_username("").ok()?;
        url.set_password(None).ok()?;
        Some(url)
    };
    normalized(&saved).is_some_and(|saved| Some(saved) == normalized(&new))
}

impl AgentService {
    pub(super) fn spawn_im(&self) {
        let mut slot = self.inner.im.slot.lock().unwrap();
        match self.inner.store.im_link(NAME) {
            Ok(Some(link)) if link.state != State::TokenInvalid => {
                if let Ok(bot) = Telegram::new(&self.inner.im, &link.token, &link.proxy) {
                    self.listen(&mut slot, bot);
                }
            }
            Err(_) => log::warn!("Cannot read chat settings"),
            _ => {}
        }
    }

    fn listen(&self, slot: &mut Slot, bot: Telegram) {
        slot.cancel();
        slot.worker = Some(worker::spawn(self, slot.generation, NAME, bot));
    }

    pub(super) async fn im_link_telegram(&self, body: &[u8]) -> Result<Value, ApiError> {
        let hub = &self.inner.im;
        let generation = hub.slot.lock().unwrap().generation;
        let connect: Connect = serde_json::from_slice(body).map_err(|_| invalid())?;
        if jiff::tz::TimeZone::get(&connect.zone).is_err() {
            return Err(ApiError::new("im_zone", "Unknown time zone"));
        }
        let token = connect.token.trim();
        let proxy = connect.proxy.trim();
        let bot = Telegram::new(hub, token, proxy)?;
        let (bot_id, bot_name) = bot.identify(connect.remove_webhook).await?;
        let service = self.clone();
        let mut link = Link {
            platform: NAME.into(),
            token: token.into(),
            proxy: proxy.into(),
            bot_id,
            bot_name,
            zone: connect.zone,
            send_schedules: true,
            ..Default::default()
        };
        tokio::task::spawn_blocking(move || {
            let hub = &service.inner.im;
            let mut slot = hub.slot.lock().unwrap();
            if slot.generation != generation {
                return Err(invalid());
            }
            let store = &service.inner.store;
            if let Some(previous) = store.im_link(NAME)? {
                if previous.account.is_some() {
                    if previous.bot_id != bot_id {
                        return Err(ApiError::new(
                            "im_linked",
                            "Disconnect the existing chat first",
                        ));
                    }
                    link = Link {
                        token: link.token,
                        proxy: link.proxy,
                        bot_id,
                        bot_name: link.bot_name,
                        zone: link.zone,
                        state: State::Ok,
                        pairing: None,
                        ..previous
                    };
                } else if previous.bot_id == bot_id {
                    link.offset = previous.offset;
                }
            }
            let now = timestamp();
            if link.account.is_none() {
                link.renew(now)?;
            }
            store.im_save(&link, Changes::default(), now)?;
            service.listen(&mut slot, bot);
            hub.changes.send_replace(());
            Ok(link.public(now))
        })
        .await
        .map_err(|_| io_error())?
    }

    pub(super) fn im_manage(&self, action: &str, body: &[u8]) -> Result<Value, ApiError> {
        let hub = &self.inner.im;
        let mut slot = hub.slot.lock().unwrap();
        let store = &self.inner.store;
        let now = timestamp();
        if action == "delete" {
            slot.cancel();
            store.im_unlink(NAME)?;
            hub.changes.send_replace(());
            return Ok(json!({"ok":true}));
        }
        let link = store.im_link(NAME)?;
        if action == "get" {
            return Ok(
                json!({"telegram":link.map(|l|l.public(now)).unwrap_or_else(||json!({
                    "linked":false,"state":"off","send_schedules":true,
                    "bot_name":null,"account_name":null,"last_message":null,
                    "proxy":"","proxy_auth":false
                }))}),
            );
        }
        let mut link = link.ok_or_else(missing)?;
        let mut restart = None;
        let mut changes = Changes::default();
        match action {
            "code" => link.renew(now)?,
            "edit" => {
                let edit: Edit = serde_json::from_slice(body).map_err(|_| invalid())?;
                if let Some(send) = edit.send_schedules {
                    link.send_schedules = send;
                }
                if let Some(proxy) = edit.proxy {
                    let proxy = proxy.trim();
                    let (_, auth) = strip_proxy_auth(proxy);
                    if auth || !same_proxy_without_auth(&link.proxy, proxy) {
                        link.proxy = proxy.to_owned();
                    }
                    restart = Some(Telegram::new(hub, &link.token, &link.proxy)?);
                }
            }
            "test" => {
                if link.account.is_none() {
                    return Err(missing());
                }
                if link.state == State::TokenInvalid {
                    return Err(Failure::Invalid.api());
                }
                changes
                    .enqueue
                    .push(notice("iVnc · Test message · 测试消息", 4096));
            }
            _ => return Err(invalid()),
        }
        store.im_save(&link, changes, now)?;
        if let Some(bot) = restart {
            if link.state != State::TokenInvalid {
                self.listen(&mut slot, bot);
            }
        }
        hub.changes.send_replace(());
        hub.wake.send_replace(());
        if action == "test" {
            Ok(json!({"queued":true}))
        } else {
            Ok(link.public(now))
        }
    }
}

impl Link {
    // The sealed nonce lets a reopened settings page display the same link.
    // The bot token and the actual pairing code never appear in clear columns.
    fn code(&self, nonce: &str) -> String {
        URL_SAFE_NO_PAD.encode(digest(&format!("ivnc-pair/{nonce}/{}", self.token)))
    }

    fn renew(&mut self, now: u64) -> Result<(), ApiError> {
        if self.account.is_some() {
            return Err(ApiError::new("im_linked", "This bot is already paired"));
        }
        let mut random = [0u8; 24];
        OsRng.try_fill_bytes(&mut random).map_err(|_| io_error())?;
        let nonce = URL_SAFE_NO_PAD.encode(random);
        self.pairing = Some(Pairing {
            digest: digest(&self.code(&nonce)),
            nonce,
            expires: now + 600_000,
        });
        Ok(())
    }

    fn public(&self, now: u64) -> Value {
        let (proxy, proxy_auth) = strip_proxy_auth(&self.proxy);
        let mut data = json!({"linked":self.account.is_some(),"state":self.state,"bot_name":self.bot_name,
            "account_name":self.account.as_ref().map(|a|&a.name),"last_message":self.last_message,
            "send_schedules":self.send_schedules,"proxy":proxy,"proxy_auth":proxy_auth});
        if let Some(pair) = self.pairing.as_ref().filter(|p| p.expires > now) {
            data["pairing_link"] = format!(
                "https://t.me/{}?start={}",
                self.bot_name,
                self.code(&pair.nonce)
            )
            .into();
            data["expires"] = pair.expires.into();
        }
        data
    }

    fn accepts(&mut self, text: &str, now: u64) -> bool {
        let Some(code) = text.trim().strip_prefix("/start ") else {
            return false;
        };
        let Some(pair) = &self.pairing else {
            return false;
        };
        if pair.expires <= now || !equal_digest(&pair.digest, &digest(code.trim())) {
            return false;
        }
        self.pairing = None;
        true
    }

    fn receive(
        &mut self,
        store: &AgentStore,
        batch: Batch,
        cap: Capabilities,
        now: u64,
    ) -> Result<(), ApiError> {
        let mut changes = Changes::default();
        let unpaired = self.account.is_none();
        for (sender, mut incoming) in batch.items {
            if let Some(account) = &self.account {
                if account.id != sender.id {
                    continue;
                }
                incoming.received = now;
                changes.received.push(incoming);
            } else if matches!(&incoming.input,Input::Text(t) if self.accepts(t,now)) {
                self.zh = sender
                    .language
                    .as_deref()
                    .is_some_and(|code| code.to_ascii_lowercase().starts_with("zh"));
                self.account = Some(sender);
                self.state = State::Ok;
                self.last_message = Some(now);
                self.through = store.im_latest()?;
                self.bound_after = self.through;
                for s in store.schedules()? {
                    self.schedules
                        .insert(s.id, (s.last_run.map(|r| r.at), s.disabled_reason));
                }
                let mut welcome = notice(
                    concat!(
                        "已连接 iVnc。试试“查明天的天气”或“每天早上八点查邮件”。\n",
                        "Connected to iVnc. Try “Check tomorrow’s weather” or “Check mail daily at 8”."
                    ),
                    cap.max_length,
                );
                welcome.parts.push(Part::Commands);
                changes.enqueue.push(welcome);
            }
        }
        if unpaired && self.account.is_none() {
            return Ok(());
        }
        self.offset = batch.offset;
        store.im_save(self, changes, now)
    }

    fn current(&self, now: u64) -> Option<u64> {
        self.conversation.filter(|_| {
            now.saturating_sub(self.last_message.unwrap_or_default().max(self.promoted)) < 8 * HOUR
        })
    }

    fn owns(&self, v: &TaskView, now: u64) -> bool {
        v.assistant.is_none()
            && (v.schedule.is_none() || self.send_schedules)
            && v.id > self.bound_after
            && (v.im.as_deref() == Some(&self.platform)
                || self.current(now) == Some(v.conversation))
    }

    fn addressed(&self, v: &TaskView, input: &Incoming) -> bool {
        if v.assistant.is_some()
            || v.id <= self.bound_after
            || (v.schedule.is_some() && !self.send_schedules)
        {
            return false;
        }
        if self.owns(v, input.received) {
            return true;
        }
        self.prompt.is_some_and(|(id, message, at)| {
            id == v.id
                && v.state == TaskState::Paused
                && (input.reply == Some(message)
                    || (self.current(input.received).is_none()
                        && (input.sent > at
                            || (input.sent / 1000 == at / 1000
                                && input.id.parse::<i64>().is_ok_and(|n| n > message)))))
        })
    }

    fn waits_for_answer_here(&self, v: &TaskView, now: u64) -> bool {
        v.state == TaskState::Paused
            && v.reason == Some(PauseReason::Question)
            && (self.owns(v, now)
                || self.pause.is_some_and(|(id, _, _)| id == v.id)
                || self.prompt.is_some_and(|(id, _, _)| id == v.id))
    }
}

#[derive(PartialEq, Eq, Debug)]
enum Command {
    Stop,
    Continue,
    Screen,
    Status,
    New,
    Help,
}

fn command_kind(word: &str) -> Option<Command> {
    match word.to_ascii_lowercase().as_str() {
        "stop" | "停止" => Some(Command::Stop),
        "continue" | "继续" => Some(Command::Continue),
        "screen" | "画面" => Some(Command::Screen),
        "status" | "状态" => Some(Command::Status),
        "new" | "新对话" => Some(Command::New),
        "help" | "帮助" => Some(Command::Help),
        _ => None,
    }
}

fn command_punctuation(text: &str) -> &str {
    text.trim().trim_end_matches(['。', '！', '.', '!'])
}

fn command(text: &str) -> Option<Command> {
    let text = command_punctuation(text);
    let word = if let Some(rest) = text.strip_prefix('/') {
        rest.split_once('@').map_or(rest, |(word, _)| word)
    } else {
        text
    };
    if word.is_empty() || word.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }
    command_kind(word)
}

#[derive(PartialEq, Eq, Debug)]
enum Slash {
    Start,
    Unknown,
}

fn slash(text: &str) -> Option<Slash> {
    let rest = text.trim().strip_prefix('/')?;
    let mut words = rest.split_whitespace();
    let word = words.next()?.trim_end_matches(['。', '！', '.', '!']);
    let base = word.split_once('@').map_or(word, |(base, _)| base);
    if base.eq_ignore_ascii_case("start") {
        return Some(Slash::Start);
    }
    if words.next().is_some() || command_kind(base).is_some() {
        return None;
    }
    (!base.is_empty() && base.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .then_some(Slash::Unknown)
}

fn text_language(text: &str) -> Option<bool> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if chinese(text) {
        return Some(true);
    }
    if command(text).is_some() || slash(text).is_some() {
        return None;
    }
    Some(false)
}

fn answer_digest(v: &TaskView, parts: &[Part], store: Option<&AgentStore>) -> [u8; 32] {
    let mut hash = sha2::Sha256::new();
    for part in parts {
        match part {
            Part::Text(spans, buttons) => {
                sha2::Digest::update(&mut hash, b"\0t");
                for span in spans {
                    sha2::Digest::update(&mut hash, span.text.as_bytes());
                    sha2::Digest::update(&mut hash, [span.bold as u8]);
                    sha2::Digest::update(
                        &mut hash,
                        span.link.as_deref().unwrap_or_default().as_bytes(),
                    );
                    sha2::Digest::update(&mut hash, b"\0");
                }
                for button in buttons {
                    sha2::Digest::update(&mut hash, button.label.as_bytes());
                    sha2::Digest::update(&mut hash, b"\0");
                    sha2::Digest::update(&mut hash, button.data.as_bytes());
                    sha2::Digest::update(&mut hash, b"\0");
                }
            }
            Part::Pictures(numbers) => {
                sha2::Digest::update(&mut hash, b"\0p");
                for number in numbers {
                    sha2::Digest::update(&mut hash, [*number]);
                    let Some(picture) = v.pictures.iter().find(|p| p.number == *number) else {
                        continue;
                    };
                    let mut caption = picture.caption.clone();
                    if let Some(url) = v
                        .links
                        .pictures
                        .get(number)
                        .or_else(|| {
                            picture
                                .page
                                .as_ref()
                                .and_then(|title| v.links.pages.get(title))
                        })
                        .and_then(|url| super::sources::copied_address(url))
                    {
                        caption.push('\n');
                        caption.push_str(&url);
                    }
                    sha2::Digest::update(&mut hash, caption.as_bytes());
                    sha2::Digest::update(
                        &mut hash,
                        format!("\0{}x{}:", picture.width, picture.height).as_bytes(),
                    );
                    if picture.jpeg.is_empty() {
                        if let Some(jpeg) = store.and_then(|store| store.picture(v.id, *number)) {
                            sha2::Digest::update(&mut hash, &jpeg);
                        }
                    } else {
                        sha2::Digest::update(&mut hash, &picture.jpeg);
                    }
                }
            }
            Part::Screen => sha2::Digest::update(&mut hash, b"\0s"),
            Part::Commands => sha2::Digest::update(&mut hash, b"\0c"),
            Part::Callback(query, text) => {
                sha2::Digest::update(&mut hash, b"\0q");
                sha2::Digest::update(&mut hash, query.as_bytes());
                sha2::Digest::update(&mut hash, b"\0");
                sha2::Digest::update(&mut hash, text.as_bytes());
            }
        }
    }
    sha2::Digest::finalize(hash).into()
}

fn screen(view: Option<&TaskView>, zh: bool, limit: usize) -> Outgoing {
    if let Some(v) = view.filter(|v| v.picture.is_some()) {
        Outgoing {
            task: v.id,
            parts: vec![Part::Screen],
            ..Default::default()
        }
    } else {
        notice(tr(zh, "现在没有画面。", "No screen available."), limit)
    }
}

impl Link {
    // Process before marking the inbox row done. A start is first transferred
    // into the durable one-place queue, even when the desktop is free.
    fn handle(
        &mut self,
        service: &AgentService,
        input: &mut Incoming,
        cap: Capabilities,
    ) -> Result<Vec<Outgoing>, ApiError> {
        let now = input.received;
        let limit = cap.max_length;
        let task = service.im_task();
        let live = task.as_ref().filter(|v| v.ended_at.is_none());
        self.conversation = self.current(now);
        let mine = live.filter(|v| self.addressed(v, input));
        let mut replies = Vec::new();
        let say = |text: &str| notice(text, limit);
        let control = |v: &TaskView, action, zh| Input::Control {
            task: v.id,
            action,
            zh,
            correction: v.state == TaskState::Running,
            conversation: Some(v.conversation),
        };
        let Input::Text(text) = &input.input else {
            let zh = self.zh;
            if let Input::Button {
                query,
                data,
                message,
            } = &input.input
            {
                let (kind, id) = data.split_once(':').unwrap_or_default();
                let query = query.clone();
                let valid = live.filter(|v| {
                    Some(v.id) == id.parse().ok() && v.assistant.is_none() && v.id > self.through
                });
                let mut answer = tr(zh, "这件事已经结束了", "This task has ended.");
                if let Some(v) = valid {
                    let progress = self
                        .progress
                        .as_ref()
                        .is_some_and(|p| p.task == v.id && p.message == *message);
                    let permission = v.state == TaskState::Paused
                        && v.permission_click.is_some()
                        && self
                            .prompt
                            .is_some_and(|(id, msg, _)| id == v.id && msg == *message);
                    answer = "";
                    match kind {
                        "stop" if progress => input.input = control(v, Action::Stop, zh),
                        "screen" if progress => {
                            replies.push(screen(Some(v), zh, limit));
                        }
                        "yes" | "no" if permission => {
                            let choice = match (kind, chinese(&v.request)) {
                                ("yes", true) => "可以",
                                ("no", true) => "不要",
                                ("yes", false) => "Yes",
                                _ => "No",
                            };
                            input.input = control(v, Action::Continue(Some(choice.into())), zh);
                        }
                        _ => answer = tr(zh, "这件事已经结束了", "This task has ended."),
                    }
                }
                replies.insert(
                    0,
                    Outgoing {
                        parts: vec![Part::Callback(query, answer.into())],
                        ..Default::default()
                    },
                );
            } else {
                self.held = None;
                replies.push(say(tr(
                    zh,
                    "抱歉，目前只支持文字消息。",
                    "Please send text for now.",
                )));
            }
            self.last_message = Some(now);
            return Ok(replies);
        };
        if let Some(language) = text_language(text) {
            self.zh = language;
        }
        let zh = self.zh;
        let age = now.saturating_sub(input.sent);
        self.last_message = Some(now);
        if age > HOUR {
            self.held = Some(text.clone());
            let n = age / HOUR;
            let ask = if zh {
                format!("这条消息是 {n} 小时前发的，还要做吗？回复“继续”就做")
            } else {
                let unit = if n == 1 { "hour" } else { "hours" };
                format!("This was sent {n} {unit} ago. Reply “continue” to do it.")
            };
            return Ok(vec![say(&ask)]);
        }
        let held = self.held.take();
        let had_held = held.is_some();
        let text = if command(text) == Some(Command::Continue) {
            held.as_ref().unwrap_or(text)
        } else {
            text
        };
        let help = tr(
            zh,
            "发文字开始，直接回复即可补充或回答。命令有停止、继续、画面、状态、新对话、帮助。",
            "Send a request or reply to add details. Use /stop, /continue, /screen, /status, /new or /help.",
        );
        let requested = match slash(text) {
            Some(Slash::Start | Slash::Unknown) => Some(Command::Help),
            None => command(text),
        };
        let nothing_to_continue = requested == Some(Command::Continue)
            && !had_held
            && self.conversation.is_none()
            && !matches!(mine, Some(v) if v.state == TaskState::Paused);
        let response = match (requested, mine) {
            (Some(Command::Stop), _) if self.waiting.take().is_some() => {
                Some(tr(zh, "已取消排队。", "Waiting request cancelled."))
            }
            (Some(Command::Stop), Some(v)) => {
                input.input = control(v, Action::Stop, zh);
                None
            }
            (Some(Command::Stop), None) => {
                Some(tr(zh, "没有可停止的任务。", "Nothing to stop here."))
            }
            (Some(Command::Screen), _) => {
                let visible = mine.or_else(|| {
                    task.as_ref()
                        .filter(|v| v.ended_at.is_some() && self.owns(v, now))
                });
                replies.push(screen(visible, zh, limit));
                None
            }
            (Some(Command::Status), Some(v)) => {
                let state = if v.state == TaskState::Paused {
                    pause(v, zh)
                } else {
                    progress(v)
                };
                replies.push(say(&state));
                None
            }
            (Some(Command::Status), None) => Some(if self.waiting.is_some() {
                tr(zh, "正在排队。", "Waiting in the queue.")
            } else if live.is_some() {
                tr(zh, "前面还有一件事在做。", "Another task is running.")
            } else {
                tr(zh, "当前没有任务。", "No task is running.")
            }),
            (Some(Command::Help), _) => Some(help),
            (Some(Command::New), _) => {
                self.conversation = None;
                Some(tr(
                    zh,
                    "下一条将开始新对话。",
                    "Your next request starts a new conversation.",
                ))
            }
            (Some(Command::Continue), _) if nothing_to_continue => {
                Some(tr(zh, "没有可以继续的任务。", "Nothing to continue."))
            }
            (Some(Command::Continue), Some(v)) if v.state == TaskState::Paused => {
                input.input = control(v, Action::Continue(None), zh);
                None
            }
            (_, Some(v)) => {
                input.input = control(v, Action::Continue(Some(text.clone())), zh);
                None
            }
            (_, None) => {
                if let Some(waiting) = &mut self.waiting {
                    if waiting.text.chars().count() + 1 + text.chars().count() > 8000 {
                        let full = tr(
                            zh,
                            "排队的消息合计不能超过 8000 个字符。",
                            "Queued text would exceed 8000 characters.",
                        );
                        return Ok(vec![say(full)]);
                    }
                    waiting.text.push('\n');
                    waiting.text.push_str(text);
                } else {
                    let reply = match input.reply {
                        Some(id) => service.inner.store.im_reply(&self.platform, id, now)?,
                        None => None,
                    };
                    self.waiting = Some(Waiting {
                        text: text.clone(),
                        conversation: reply.or(self.conversation),
                        notified: false,
                    });
                }
                None
            }
        };
        if let Some(text) = response {
            replies.push(say(text));
        }
        Ok(replies)
    }

    fn start_waiting(
        &mut self,
        service: &AgentService,
        cap: Capabilities,
        now: u64,
        done: Option<&str>,
    ) -> Result<(), ApiError> {
        if self.waiting.is_none() {
            return Ok(());
        }
        let err = match service.im_start(self, now, done) {
            Ok(_) => return Ok(()),
            Err(e) if matches!(e.code, "im_io" | "internal") => return Err(io_error()),
            Err(e) => e,
        };
        let answer_blocked = err.code == "task_running"
            && service
                .im_task()
                .is_some_and(|v| self.waits_for_answer_here(&v, now));
        let Some(waiting) = &mut self.waiting else {
            return Err(io_error());
        };
        let zh = chinese(&waiting.text);
        let text = if err.code == "task_running" {
            if waiting.notified {
                return Ok(());
            }
            waiting.notified = true;
            if answer_blocked {
                tr(
                    zh,
                    "前面的任务在等你回答，回复（引用）那条消息就能接着做。这句已排队。",
                    "The previous task is waiting for your answer. Reply to that message to continue. Your request is queued.",
                )
            } else {
                tr(
                    zh,
                    "前面还有一件事在做，已排队。",
                    "Another task is running. Your request is queued.",
                )
            }
        } else {
            self.waiting = None;
            control_error(&err, zh)
        };
        service.inner.store.im_save(
            self,
            Changes {
                done,
                enqueue: vec![notice(text, cap.max_length)],
                ..Default::default()
            },
            now,
        )
    }

    fn drain(
        &mut self,
        service: &AgentService,
        cap: Capabilities,
        now: u64,
    ) -> Result<(), ApiError> {
        let store = &service.inner.store;
        let hub = &service.inner.im;
        if hub.awaiting_checkpoint() {
            return Ok(());
        }
        while let Some(mut input) = store.im_incoming(&self.platform)? {
            if !matches!(input.input, Input::Control { .. }) {
                let enqueue = self.handle(service, &mut input, cap)?;
                // Resolve held text and the task id once. A restart must never
                // turn a correction into a new request or stop a later task.
                let routed = matches!(input.input, Input::Control { .. });
                store.im_save(
                    self,
                    Changes {
                        done: (!routed).then_some(&input.id),
                        routed: routed.then_some(&input),
                        enqueue,
                        ..Default::default()
                    },
                    now,
                )?;
            }
            if let Input::Control {
                task,
                ref action,
                zh,
                correction,
                conversation,
            } = input.input
            {
                let receipt = hub.receipt(&self.platform, &input);
                let correction_text = match action {
                    Action::Continue(Some(text)) if correction => Some(text.clone()),
                    _ => None,
                };
                let result = match action {
                    Action::Stop => service.im_stop(task, receipt),
                    Action::Continue(text) => service.continue_checked(
                        Some((task, receipt)),
                        text.clone(),
                        Some(self.zone.clone()),
                    ),
                };
                // The next task checkpoint acknowledges the inbox row and
                // wakes the hub. Synchronous rejections have no checkpoint.
                let Err(error) = result else { return Ok(()) };
                if let Some(text) = correction_text.filter(|_| {
                    matches!(error.code, "task_ended" | "no_task") && conversation.is_some()
                }) {
                    self.waiting = Some(Waiting {
                        text,
                        conversation,
                        notified: false,
                    });
                    self.start_waiting(service, cap, now, Some(&input.id))?;
                } else {
                    store.im_save(
                        self,
                        Changes {
                            done: Some(&input.id),
                            enqueue: vec![notice(control_error(&error, zh), cap.max_length)],
                            ..Default::default()
                        },
                        now,
                    )?;
                }
            }
            self.start_waiting(service, cap, now, None)?;
        }
        self.start_waiting(service, cap, now, None)
    }

    #[cfg(test)]
    fn view(
        &mut self,
        v: &TaskView,
        cap: Capabilities,
        schedules: &[Schedule],
        now: u64,
    ) -> Option<Outgoing> {
        self.view_with_store(v, cap, schedules, now, None)
    }

    fn view_with_store(
        &mut self,
        v: &TaskView,
        cap: Capabilities,
        schedules: &[Schedule],
        now: u64,
        store: Option<&AgentStore>,
    ) -> Option<Outgoing> {
        if v.id <= self.through {
            return None;
        }
        let ended = v.ended_at.is_some();
        let early = !ended && v.tidying && v.summary.is_some();
        let mine = self.owns(v, now);
        let scheduled = v.schedule.is_some() && self.send_schedules;
        let previous_answer = self.early_answer;
        if ended {
            self.through = v.id;
            self.pause = None;
            self.prompt = None;
            if self.early_answer.is_some_and(|(id, _)| id == v.id) {
                self.early_answer = None;
            }
        } else if !early && self.early_answer.is_some_and(|(id, _)| id == v.id) {
            self.early_answer = None;
        }
        if v.assistant.is_some() || (!mine && !scheduled) {
            return None;
        }
        let title = if scheduled {
            heading(&v.request)
        } else {
            String::new()
        };
        let mut out = Outgoing {
            task: v.id,
            conversation: Some(v.conversation),
            ..Default::default()
        };
        let quiet = self
            .last_message
            .is_none_or(|t| now.saturating_sub(t) >= HOUR / 2);
        if early || ended {
            if v.state == TaskState::Stopped {
                out.parts = answer::plain(
                    &(title + &stopped(v, schedules)),
                    Vec::new(),
                    cap.max_length,
                );
            } else {
                out.parts = answer::result(v, &title, cap.max_length);
                if out.parts.is_empty() || (v.summary.is_none() && v.placements.is_empty()) {
                    let complete = tr(chinese(&v.request), "已完成。", "Done.");
                    out.parts = answer::plain(&(title + complete), Vec::new(), cap.max_length);
                }
                let digest = answer_digest(v, &out.parts, store);
                let already = previous_answer == Some((v.id, digest));
                if ended && already {
                    return None;
                }
                if early {
                    if already {
                        return None;
                    }
                    self.early_answer = Some((v.id, digest));
                }
                if scheduled && quiet {
                    self.conversation = Some(v.conversation);
                    self.promoted = now;
                }
            }
        } else if v.state == TaskState::Paused {
            if self
                .pause
                .is_some_and(|(id, reason, _)| id == v.id && reason == v.reason)
            {
                return None;
            }
            self.pause = Some((v.id, v.reason, v.revision));
            self.prompt = None;
            out.prompt = Some(v.revision);
            let zh = chinese(&v.request);
            let keys = if cap.buttons && v.permission_click.is_some() {
                buttons(v.id, true, zh)
            } else {
                Vec::new()
            };
            let mut text = pause(v, zh);
            if scheduled && quiet {
                self.conversation = Some(v.conversation);
                self.promoted = now;
            } else if scheduled && v.reason == Some(PauseReason::Question) && v.question.is_some() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(tr(
                    zh,
                    "回复（引用）这条消息来回答。",
                    "Reply to this message to answer.",
                ));
            }
            out.parts = answer::plain(&(title + &text), keys, cap.max_length);
        } else {
            self.pause = None;
            self.prompt = None;
        }
        (!out.parts.is_empty()).then_some(out)
    }

    fn reconcile(
        &mut self,
        service: &AgentService,
        cap: Capabilities,
        now: u64,
        scan: bool,
    ) -> Result<(), ApiError> {
        let store = &service.inner.store;
        let current = service.im_task();
        let scan = scan || current.as_ref().is_some_and(|v| v.id > self.through + 1);
        let before = (
            self.through,
            self.pause,
            self.early_answer,
            self.schedules.clone(),
        );
        let mut changes = Changes::default();
        let schedules = if scan { store.schedules()? } else { Vec::new() };
        if scan {
            for v in store.im_ended(self.through)? {
                if let Some(out) = self.view_with_store(&v, cap, &schedules, now, Some(store)) {
                    changes.enqueue.push(out);
                }
            }
            self.schedules
                .retain(|id, _| schedules.iter().any(|s| s.id == *id));
            for s in &schedules {
                let stamp = (s.last_run.as_ref().map(|r| r.at), s.disabled_reason);
                if self.schedules.insert(s.id.clone(), stamp) != Some(stamp) && self.send_schedules
                {
                    if let Some(text) = schedule_failure(s) {
                        changes.enqueue.push(notice(&text, cap.max_length));
                    }
                }
            }
        }
        if let Some(v) = current {
            if let Some(out) = self.view_with_store(&v, cap, &schedules, now, Some(store)) {
                changes.enqueue.push(out);
            }
        }
        if before
            != (
                self.through,
                self.pause,
                self.early_answer,
                self.schedules.clone(),
            )
            || !changes.enqueue.is_empty()
        {
            store.im_save(self, changes, now)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
