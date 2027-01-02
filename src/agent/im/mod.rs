//! One hub per manager. The link lock orders administrative changes and
//! short store transactions. No lock or strong service reference spans I/O.
pub(super) mod answer;
mod choices;
mod messages;
mod screen;
mod telegram;
mod wechat;
mod worker;

use super::{
    images::{Said, Sent, EXPIRES, PER_MESSAGE},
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
use std::{
    future::Future,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use telegram::{Telegram, NAME};
use tokio::{sync::watch, task::JoinHandle};
use wechat::{Wechat, NAME as WECHAT};

#[derive(Clone, Copy)]
struct Capabilities {
    update: bool,
    buttons: bool,
    max_length: usize,
    any_time: bool,
    links_inside_text: bool,
    albums: bool,
    spacing: u64,
    messages_per_window: usize,
    ordered_ids: bool,
    typing_interval: u64,
}

struct Batch {
    position: String,
    context_token: Option<String>,
    items: Vec<(Account, Incoming)>,
    // The pictures of an item, by its place in the list.
    files: Vec<(usize, Vec<File>)>,
}

/// A picture to fetch from the platform. Nothing in it may reach a log.
struct File {
    address: String,
    key: Option<[u8; 16]>,
    size: u64,
}

const MAX_FILE: usize = 10 * 1024 * 1024;

#[derive(Clone, Default)]
struct Destination {
    account: String,
    context: String,
    client_prefix: String,
}

impl Destination {
    fn client_id(&self, base: &str) -> String {
        if self.client_prefix.is_empty() {
            base.into()
        } else {
            format!("{}-{base}", self.client_prefix)
        }
    }
}

struct Photo {
    jpeg: Vec<u8>,
    caption: String,
}

trait Platform: Send + Sync + 'static {
    fn capabilities(&self) -> Capabilities;
    fn start(&self) -> impl Future<Output = Result<(), Failure>> + Send;
    fn receive(&self, position: &str) -> impl Future<Output = Result<Batch, Failure>> + Send;
    fn photo(&self, file: &File) -> impl Future<Output = Result<Vec<u8>, Failure>> + Send;
    fn text(
        &self,
        to: &Destination,
        client: &str,
        spans: &[Span],
        buttons: &[Button],
        silent: bool,
    ) -> impl Future<Output = Result<String, Failure>> + Send;
    fn pictures(
        &self,
        to: &Destination,
        client: &str,
        photos: &[Photo],
    ) -> impl Future<Output = Result<Vec<String>, Failure>> + Send;
    fn edit(
        &self,
        to: &Destination,
        id: &str,
        text: &str,
        buttons: &[Button],
        pictured: bool,
    ) -> impl Future<Output = Result<(), Failure>> + Send;
    /// Sends the screen of a running task, or puts it into the message `edit`.
    /// Nothing is lost when `give_up` ends it early.
    fn progress(
        &self,
        to: &Destination,
        client: &str,
        edit: Option<&str>,
        photo: &Photo,
        buttons: &[Button],
        give_up: impl Future<Output = ()> + Send,
    ) -> impl Future<Output = Result<String, Failure>> + Send;
    fn typing(
        &self,
        to: &Destination,
        active: bool,
    ) -> impl Future<Output = Result<(), Failure>> + Send;
    fn callback(&self, query: &str, text: &str)
        -> impl Future<Output = Result<(), Failure>> + Send;
    fn commands(&self) -> impl Future<Output = Result<(), Failure>> + Send;
}

async fn download(request: reqwest::RequestBuilder, limit: usize) -> Result<Vec<u8>, Failure> {
    let request = request.timeout(Duration::from_secs(30));
    let mut response = request.send().await.map_err(|_| Failure::Network)?;
    if response.status().is_client_error() {
        return Err(Failure::Rejected);
    }
    if response.status().as_u16() != 200 {
        return Err(Failure::Network);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Network)? {
        if bytes.len() + chunk.len() > limit {
            return Err(Failure::Rejected);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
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
    Throttled,
    Expired,
    Abandoned,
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

#[derive(Default)]
pub(super) struct PlatformSlot {
    slot: Mutex<Slot>,
    pending: Mutex<Weak<Receipt>>,
    // Received pictures until a task takes them, only in memory.
    images: Mutex<Vec<(String, Sent)>>,
}

impl PlatformSlot {
    fn add_image(&self, image: Sent) -> String {
        let mut images = self.images.lock().unwrap();
        if images.len() >= 4 * PER_MESSAGE {
            images.remove(0);
        }
        let id = uuid::Uuid::new_v4().to_string();
        images.push((id.clone(), image));
        id
    }

    fn images(&self, ids: &[String]) -> Option<Vec<Sent>> {
        let images = self.images.lock().unwrap();
        let find = |id: &String| images.iter().find(|(known, _)| known == id);
        ids.iter().map(|id| Some(find(id)?.1.clone())).collect()
    }

    fn forget_images(&self, ids: &[String]) {
        self.images
            .lock()
            .unwrap()
            .retain(|(id, _)| !ids.contains(id));
    }
}

pub(super) struct Hub {
    telegram: PlatformSlot,
    wechat: PlatformSlot,
    wechat_login: Mutex<Option<wechat::Login>>,
    pub(super) changes: watch::Sender<()>,
    wake: watch::Sender<()>,
    #[cfg(test)]
    telegram_api: std::sync::OnceLock<String>,
    #[cfg(test)]
    wechat_api: std::sync::OnceLock<String>,
}

impl Default for Hub {
    fn default() -> Self {
        Self {
            telegram: PlatformSlot::default(),
            wechat: PlatformSlot::default(),
            wechat_login: Mutex::default(),
            changes: watch::channel(()).0,
            wake: watch::channel(()).0,
            #[cfg(test)]
            telegram_api: Default::default(),
            #[cfg(test)]
            wechat_api: Default::default(),
        }
    }
}

impl Hub {
    fn platform(&self, platform: &str) -> &PlatformSlot {
        match platform {
            NAME => &self.telegram,
            _ => &self.wechat,
        }
    }

    fn receipt(&self, platform: &str, input: &Incoming) -> Arc<Receipt> {
        let receipt = Arc::new(Receipt {
            platform: platform.into(),
            id: input.id.clone(),
            received: input.received,
            wake: self.wake.clone(),
        });
        *self.platform(platform).pending.lock().unwrap() = Arc::downgrade(&receipt);
        receipt
    }

    fn awaiting_checkpoint(&self, platform: &str) -> bool {
        self.platform(platform)
            .pending
            .lock()
            .unwrap()
            .strong_count()
            != 0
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
    send_screens: Option<bool>,
    receive_answers: Option<bool>,
}

pub(super) fn invalid() -> ApiError {
    ApiError::new("im_invalid", "Invalid chat settings")
}
fn missing() -> ApiError {
    ApiError::new("im_unlinked", "Connect the chat first")
}

fn platform_can_send(link: &Link, cap: Capabilities, now: u64) -> bool {
    link.account.is_some()
        && link.state == State::Ok
        && (cap.messages_per_window == 0
            || ((cap.any_time
                || link
                    .last_message
                    .is_some_and(|at| now.saturating_sub(at) < 24 * HOUR))
                && !link.wechat.rate_blocked
                && (link.wechat.window_used as usize) < cap.messages_per_window))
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
        self.spawn_telegram();
        self.spawn_wechat();
    }

    fn spawn_telegram(&self) {
        let mut slot = self.inner.im.telegram.slot.lock().unwrap();
        match self.inner.store.im_link(NAME) {
            Ok(Some(link)) if link.state != State::TokenInvalid => {
                if let Ok(bot) = Telegram::new(&self.inner.im, &link.token, &link.proxy) {
                    self.listen(NAME, &mut slot, bot);
                }
            }
            Err(_) => log::warn!("Cannot read chat settings"),
            _ => {}
        }
    }

    pub(super) fn spawn_wechat(&self) {
        let mut slot = self.inner.im.wechat.slot.lock().unwrap();
        match self.inner.store.im_link(WECHAT) {
            Ok(Some(link)) => {
                if let Ok(bot) = Wechat::new(&self.inner.im, &link) {
                    self.listen(WECHAT, &mut slot, bot);
                }
            }
            Err(_) => log::warn!("Cannot read chat settings"),
            _ => {}
        }
    }

    fn listen(&self, platform: &'static str, slot: &mut Slot, bot: impl Platform) {
        slot.cancel();
        slot.worker = Some(worker::spawn(self, slot.generation, platform, bot));
    }

    pub(super) async fn im_link_telegram(&self, body: &[u8]) -> Result<Value, ApiError> {
        let hub = &self.inner.im;
        let generation = hub.telegram.slot.lock().unwrap().generation;
        let connect: Connect = serde_json::from_slice(body).map_err(|_| invalid())?;
        if jiff::tz::TimeZone::get(&connect.zone).is_err() {
            return Err(ApiError::new("im_zone", "Unknown time zone"));
        }
        let token = connect.token.trim();
        let mut proxy = connect.proxy.trim().to_owned();
        let store = self.inner.store.clone();
        let previous = tokio::task::spawn_blocking(move || store.im_link(NAME))
            .await
            .map_err(|_| io_error())??;
        if let Some(previous) = previous {
            let (_, auth) = strip_proxy_auth(&proxy);
            if !auth && same_proxy_without_auth(&previous.proxy, &proxy) {
                proxy = previous.proxy;
            }
        }
        let bot = Telegram::new(hub, token, &proxy)?;
        let (bot_id, bot_name) = bot.identify(connect.remove_webhook).await?;
        let service = self.clone();
        let mut link = Link {
            platform: NAME.into(),
            token: token.into(),
            proxy,
            bot_id: bot_id.to_string(),
            bot_name,
            zone: connect.zone,
            send_schedules: true,
            send_screens: true,
            receive_answers: true,
            ..Default::default()
        };
        tokio::task::spawn_blocking(move || {
            let hub = &service.inner.im;
            let mut slot = hub.telegram.slot.lock().unwrap();
            if slot.generation != generation {
                return Err(invalid());
            }
            let store = &service.inner.store;
            if let Some(previous) = store.im_link(NAME)? {
                if previous.account.is_some() {
                    if previous.bot_id != bot_id.to_string() {
                        return Err(ApiError::new(
                            "im_linked",
                            "Disconnect the existing chat first",
                        ));
                    }
                    link = Link {
                        token: link.token,
                        proxy: link.proxy,
                        bot_id: bot_id.to_string(),
                        bot_name: link.bot_name,
                        zone: link.zone,
                        state: State::Ok,
                        pairing: None,
                        ..previous
                    };
                } else if previous.bot_id == bot_id.to_string() {
                    link.position = previous.position;
                }
            }
            let now = timestamp();
            if link.account.is_none() {
                link.renew(now)?;
            }
            store.im_save(&link, Changes::default(), now)?;
            service.listen(NAME, &mut slot, bot);
            hub.changes.send_replace(());
            Ok(link.public(now))
        })
        .await
        .map_err(|_| io_error())?
    }

    fn im_manage_telegram(&self, action: &str, body: &[u8]) -> Result<Value, ApiError> {
        let hub = &self.inner.im;
        let mut slot = hub.telegram.slot.lock().unwrap();
        let store = &self.inner.store;
        let now = timestamp();
        if action == "delete" {
            slot.cancel();
            hub.telegram.images.lock().unwrap().clear();
            store.im_unlink(NAME)?;
            hub.changes.send_replace(());
            return Ok(json!({"ok":true}));
        }
        let link = store.im_link(NAME)?;
        if action == "get" {
            return Ok(
                json!({"telegram":link.map(|l|l.public(now)).unwrap_or_else(||json!({
                    "linked":false,"state":"off","send_schedules":true,"send_screens":true,
                    "receive_answers":true,"bot_name":null,"account_name":null,"last_message":null,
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
                if let Some(send) = edit.send_screens {
                    link.send_screens = send;
                }
                if let Some(receive) = edit.receive_answers {
                    link.receive_others(store, receive, now)?;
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
                self.listen(NAME, &mut slot, bot);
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

    fn im_wechat_state(link: Option<&Link>) -> &'static str {
        match link.map(|link| link.state) {
            None => "off",
            Some(State::Ok) | Some(State::Pairing) => "ok",
            Some(State::Offline) => "offline",
            Some(State::Expired) | Some(State::TokenInvalid) | Some(State::InUse) => "expired",
        }
    }

    fn wechat_can_send(link: &Link, now: u64) -> bool {
        platform_can_send(link, wechat::CAP, now)
    }

    pub(super) fn im_wechat_public(&self) -> Result<Value, ApiError> {
        let now = timestamp();
        let link = self.inner.store.im_link(WECHAT)?;
        let waiting = if link.is_some() {
            self.inner.store.im_waiting(WECHAT, true)?
        } else {
            0
        };
        let login = self
            .inner
            .im
            .wechat_login
            .lock()
            .unwrap()
            .as_ref()
            .map(wechat::Login::public);
        let can_send = link
            .as_ref()
            .is_some_and(|link| Self::wechat_can_send(link, now));
        Ok(json!({
            "linked":link.as_ref().is_some_and(|link|link.account.is_some()),
            "state":Self::im_wechat_state(link.as_ref()),
            "last_message":link.as_ref().and_then(|link|link.last_message),
            "send_schedules":link.as_ref().is_none_or(|link|link.send_schedules),
            "send_screens":link.as_ref().is_none_or(|link|link.send_screens),
            "receive_answers":link.as_ref().is_none_or(|link|link.receive_answers),
            "can_send":can_send,
            "waiting":waiting,
            "unconfirmed":link.as_ref().is_some_and(|link|link.wechat.unconfirmed),
            "login":login,
        }))
    }

    fn im_manage_wechat(&self, action: &str, body: &[u8]) -> Result<Value, ApiError> {
        let hub = &self.inner.im;
        let mut slot = hub.wechat.slot.lock().unwrap();
        let store = &self.inner.store;
        let now = timestamp();
        if action == "delete" {
            slot.cancel();
            hub.wechat_login.lock().unwrap().take();
            hub.wechat.images.lock().unwrap().clear();
            store.im_unlink(WECHAT)?;
            hub.changes.send_replace(());
            return Ok(json!({"ok":true}));
        }
        let link = store.im_link(WECHAT)?;
        if action == "get" {
            drop(slot);
            return self.im_wechat_public();
        }
        let mut link = link.ok_or_else(missing)?;
        let mut changes = Changes::default();
        match action {
            "edit" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct WechatEdit {
                    send_schedules: Option<bool>,
                    send_screens: Option<bool>,
                    receive_answers: Option<bool>,
                }
                let edit: WechatEdit = serde_json::from_slice(body).map_err(|_| invalid())?;
                if let Some(send) = edit.send_schedules {
                    link.send_schedules = send;
                }
                if let Some(send) = edit.send_screens {
                    link.send_screens = send;
                }
                if let Some(receive) = edit.receive_answers {
                    link.receive_others(store, receive, now)?;
                }
            }
            "test" => {
                if link.account.is_none() {
                    return Err(missing());
                }
                if link.state == State::Expired {
                    return Err(Failure::Expired.api());
                }
                if !Self::wechat_can_send(&link, now) {
                    return Err(ApiError::new(
                        "im_window",
                        "Send a message in the WeChat chat first",
                    ));
                }
                changes.enqueue.push(notice(
                    "iVnc · Test message · 测试消息",
                    wechat::CAP.max_length,
                ));
            }
            _ => return Err(invalid()),
        }
        store.im_save(&link, changes, now)?;
        hub.changes.send_replace(());
        hub.wake.send_replace(());
        if action == "test" {
            Ok(json!({"queued":true}))
        } else {
            drop(slot);
            self.im_wechat_public()
        }
    }

    pub(super) fn im_manage(
        &self,
        platform: &str,
        action: &str,
        body: &[u8],
    ) -> Result<Value, ApiError> {
        match platform {
            NAME => self.im_manage_telegram(action, body),
            WECHAT => self.im_manage_wechat(action, body),
            _ => Err(invalid()),
        }
    }

    pub(super) fn im_get(&self) -> Result<Value, ApiError> {
        let telegram = self.im_manage_telegram("get", b"")?["telegram"].take();
        let wechat = self.im_wechat_public()?;
        Ok(json!({"telegram":telegram,"wechat":wechat}))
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
            "send_schedules":self.send_schedules,"send_screens":self.send_screens,
            "receive_answers":self.receive_answers,
            "proxy":proxy,"proxy_auth":proxy_auth});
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

    fn receive_others(
        &mut self,
        store: &AgentStore,
        receive: bool,
        now: u64,
    ) -> Result<(), ApiError> {
        self.receive_answers = receive;
        if !receive {
            store.im_expire_waiting(&self.platform, 0, 0, now)?;
        }
        Ok(())
    }

    /// How the other accounts call this one.
    fn label(&self, zh: bool) -> String {
        let name = self.account.as_ref().map_or("", |a| a.name.trim());
        if !name.is_empty() {
            one_line(name, 40)
        } else if self.platform == WECHAT {
            tr(zh, "微信", "WeChat").into()
        } else {
            "Telegram".into()
        }
    }

    fn refresh_wechat_can_send(&mut self, cap: Capabilities, now: u64) -> bool {
        if cap.messages_per_window == 0 {
            return false;
        }
        let can_send = platform_can_send(self, cap, now);
        std::mem::replace(&mut self.wechat.can_send, can_send) != can_send
    }

    fn run_notices(&self, v: &TaskView) -> RunNotices {
        self.wechat
            .notices
            .filter(|notice| notice.task == v.id)
            .unwrap_or(RunNotices {
                task: v.id,
                base: v.started_at,
                ..Default::default()
            })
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
                if cap.messages_per_window > 0 {
                    self.wechat.window_used = 0;
                    self.wechat.window_notice = false;
                    self.wechat.rate_blocked = false;
                    self.wechat.rate_retries = None;
                    self.wechat.window_client = incoming.id.clone();
                    let retry_at = now.saturating_add(cap.spacing);
                    if self.next_send > retry_at {
                        self.next_send = retry_at;
                    }
                    changes.retry_cap = Some(retry_at);
                    let expired = store.im_expire_waiting(
                        &self.platform,
                        now.saturating_sub(3 * 24 * HOUR),
                        SHARED_KEPT,
                        now,
                    )?;
                    if expired > 0 {
                        let text = if self.zh {
                            format!("有 {expired} 条较早的结果没有发出，可以在 iVnc 里看。")
                        } else {
                            format!(
                                "{expired} earlier results were not sent. Open iVnc to see them."
                            )
                        };
                        changes.enqueue.push(notice(&text, cap.max_length));
                    }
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
                if store
                    .im_links()?
                    .iter()
                    .any(|l| l.platform != self.platform && l.account.is_some())
                {
                    welcome.parts.extend(answer::plain(
                        concat!(
                            "你其他账号提问的回答也会带上问题发到这里，可以在 iVnc 里关掉。\n",
                            "Answers to questions from your other accounts also arrive here, with the question. You can turn this off in iVnc."
                        ),
                        Vec::new(),
                        cap.max_length,
                    ));
                }
                welcome.parts.push(Part::Commands);
                changes.enqueue.push(welcome);
            }
        }
        if unpaired && self.account.is_none() {
            if self.state != State::Pairing {
                self.state = State::Pairing;
                self.position.clone_from(&batch.position);
                store.im_save(self, changes, now)?;
            }
            return Ok(());
        }
        if self.account.is_some() {
            self.state = State::Ok;
        }
        self.position.clone_from(&batch.position);
        if let Some(token) = batch.context_token {
            self.wechat.context_token = token;
        }
        self.refresh_wechat_can_send(cap, now);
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
            && (self.is_left(v)
                || match &v.im {
                    Some(im) => *im == self.platform,
                    None => self.current(now) == Some(v.conversation),
                })
    }

    fn addressed(&self, v: &TaskView, input: &Incoming, cap: Capabilities) -> bool {
        if v.assistant.is_some()
            || v.id <= self.bound_after
            || (v.schedule.is_some() && !self.send_schedules)
        {
            return false;
        }
        if self.owns(v, input.received) {
            return true;
        }
        self.prompt.as_ref().is_some_and(|(id, message, at)| {
            *id == v.id
                && v.state == TaskState::Paused
                && (message
                    .as_ref()
                    .is_some_and(|m| input.reply.as_ref() == Some(m))
                    || (self.current(input.received).is_none()
                        && (input.sent > *at
                            || (cap.ordered_ids
                                && input.sent / 1000 == at / 1000
                                && message.as_ref().is_some_and(|m| {
                                    input
                                        .id
                                        .parse::<u64>()
                                        .is_ok_and(|n| m.parse::<u64>().is_ok_and(|old| n > old))
                                })))))
        })
    }

    fn waits_for_answer_here(&self, v: &TaskView, now: u64) -> bool {
        waiting_for_answer(v)
            && (self.owns(v, now)
                || self.pause.is_some_and(|(id, _, _)| id == v.id)
                || self.prompt.as_ref().is_some_and(|(id, _, _)| *id == v.id))
    }

    /// Another linked account that asked for this task and controls it alone.
    fn asker(&self, store: &AgentStore, v: &TaskView) -> Result<Option<Link>, ApiError> {
        let Some(im) = v.im.as_ref().filter(|im| **im != self.platform) else {
            return Ok(None);
        };
        // The same name may belong to an account linked after that one left.
        Ok(store
            .im_link(im)?
            .filter(|link| link.account.is_some() && link.bound_after < v.id))
    }

    /// The final answer to a question from another account. It changes nothing else here.
    fn shared(
        &self,
        store: &AgentStore,
        v: &TaskView,
        cap: Capabilities,
    ) -> Result<Option<Outgoing>, ApiError> {
        if v.state != TaskState::Done
            || v.schedule.is_some()
            || v.assistant.is_some()
            || !self.receive_answers
        {
            return Ok(None);
        }
        let Some(asker) = self.asker(store, v)? else {
            return Ok(None);
        };
        let title = asked_by(&asker.label(chinese(&v.request)), v);
        let mut out = if cap.messages_per_window > 0 {
            let mut words = v.clone();
            words.placements.clear();
            finished(&words, &title, cap)
        } else {
            finished(v, &title, cap)
        };
        out.shared = true;
        Ok(Some(out))
    }

    fn is_left(&self, v: &TaskView) -> bool {
        self.left.is_some_and(|left| left.task == v.id)
    }

    fn left_paused_without_question(&self, v: &TaskView) -> bool {
        self.is_left(v) && v.state == TaskState::Paused && !waiting_for_answer(v)
    }

    /// Says where a task is controlled that this account can't control.
    fn elsewhere(
        &self,
        store: &AgentStore,
        task: Option<&TaskView>,
        zh: bool,
    ) -> Result<Option<String>, ApiError> {
        let Some(v) = task else { return Ok(None) };
        Ok(self.asker(store, v)?.map(|link| {
            let who = link.label(zh);
            if zh {
                format!("正在做的事来自 {who}，只能在那边停止或回答。")
            } else {
                format!(
                    "{who} asked for the current task. It can only be stopped or answered there."
                )
            }
        }))
    }

    fn paused_queue_notice(&mut self, v: &TaskView) -> Option<&'static str> {
        if !self.left_paused_without_question(v) {
            return None;
        }
        let waiting = self.waiting.as_mut().filter(|w| !w.paused_notice)?;
        waiting.paused_notice = true;
        waiting.notified = true;
        Some(paused_waiting(chinese(&waiting.text)))
    }

    fn quotes_prompt(&self, v: &TaskView, input: &Incoming) -> bool {
        waiting_for_answer(v)
            && self.prompt.as_ref().is_some_and(|(id, message, _)| {
                *id == v.id
                    && message
                        .as_ref()
                        .is_some_and(|message| input.reply.as_ref() == Some(message))
            })
    }
}

// A restored question keeps its text but its pause reason becomes Restarted.
fn waiting_for_answer(v: &TaskView) -> bool {
    v.state == TaskState::Paused
        && (v.reason == Some(PauseReason::Question) || v.question.is_some())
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
    if !text.contains(char::is_alphabetic) {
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

fn answer_digest(v: &TaskView) -> [u8; 32] {
    digest(&serde_json::to_string(&(v.id, v.corrections.len(), &v.summary, &v.placements)).unwrap())
}

fn finished(v: &TaskView, title: &str, cap: Capabilities) -> Outgoing {
    let mut out = answer::result(v, title, cap);
    if out.parts.is_empty() || (v.summary.is_none() && v.placements.is_empty()) {
        let complete = tr(chinese(&v.request), "已完成。", "Done.");
        out.parts = answer::plain(&format!("{title}{complete}"), Vec::new(), cap.max_length);
    }
    out
}

// Of the waiting answers to other accounts, when this one writes again.
const SHARED_KEPT: usize = 3;

fn images_lost() -> ApiError {
    ApiError::new("image_missing", "The pictures are gone")
}

fn screen(view: Option<&TaskView>, zh: bool, cap: Capabilities) -> Outgoing {
    if let Some(v) = view.filter(|v| v.picture.is_some()) {
        let mut parts = vec![Part::Screen];
        if !cap.albums {
            // The picture can't carry the steps.
            parts.extend(answer::plain(&screen_words(v), Vec::new(), cap.max_length));
        }
        Outgoing {
            task: v.id,
            parts,
            ..Default::default()
        }
    } else {
        notice(
            tr(zh, "现在没有画面。", "No screen available."),
            cap.max_length,
        )
    }
}

impl Link {
    fn append_waiting(
        &mut self,
        text: &str,
        images: Vec<String>,
        conversation: Option<u64>,
        zh: bool,
        limit: usize,
    ) -> Option<Outgoing> {
        if let Some(waiting) = &mut self.waiting {
            if waiting.images.len() + images.len() > PER_MESSAGE {
                return Some(notice(
                    tr(
                        zh,
                        "排队的图片合计不能超过 4 张。",
                        "Queued pictures are limited to 4.",
                    ),
                    limit,
                ));
            }
            if waiting.text.chars().count() + 1 + text.chars().count() > 8000 {
                return Some(notice(
                    tr(
                        zh,
                        "排队的消息合计不能超过 8000 个字符。",
                        "Queued text would exceed 8000 characters.",
                    ),
                    limit,
                ));
            }
            waiting.text.push('\n');
            waiting.text.push_str(text);
            waiting.images.extend(images);
        } else {
            self.waiting = Some(Waiting {
                text: text.into(),
                images,
                conversation,
                notified: false,
                paused_notice: false,
            });
        }
        None
    }

    /// Asks once what all the pictures sent together are for.
    fn keep_wordless(&mut self, images: &[String], now: u64, zh: bool) -> Option<&'static str> {
        const TOGETHER: u64 = 10_000;
        if let Some(kept) = self
            .wordless
            .as_mut()
            .filter(|kept| now.saturating_sub(kept.at) < TOGETHER)
        {
            kept.at = now;
            let before = kept.images.len();
            kept.images.extend_from_slice(images);
            // One more than allowed, to say so only once.
            kept.images.truncate(PER_MESSAGE + 1);
            return (before <= PER_MESSAGE && kept.images.len() > PER_MESSAGE)
                .then(|| too_many(zh));
        }
        self.wordless = Some(Wordless {
            at: now,
            images: images.to_vec(),
        });
        Some(tr(
            zh,
            "收到图片。想让我做什么？",
            "Got the picture. What should I do with it?",
        ))
    }

    /// The pictures of a message, after those that came just before it without a word.
    fn with_wordless(&mut self, images: Vec<String>, now: u64, any_age: bool) -> Vec<String> {
        let kept = self
            .wordless
            .take()
            .filter(|kept| any_age || now.saturating_sub(kept.at) < EXPIRES.as_millis() as u64);
        let mut all = kept.map_or_else(Vec::new, |kept| kept.images);
        all.truncate(PER_MESSAGE);
        all.extend(images);
        all.drain(..all.len().saturating_sub(PER_MESSAGE));
        all
    }

    // Process before marking the inbox row done. A start is first transferred
    // into the durable one-place queue, even when the desktop is free.
    fn handle(
        &mut self,
        service: &AgentService,
        input: &mut Incoming,
        cap: Capabilities,
    ) -> Result<Vec<Outgoing>, ApiError> {
        self.route(&service.inner.store, service.im_task().as_ref(), input, cap)
    }

    fn route(
        &mut self,
        store: &AgentStore,
        task: Option<&TaskView>,
        input: &mut Incoming,
        cap: Capabilities,
    ) -> Result<Vec<Outgoing>, ApiError> {
        let now = input.received;
        let limit = cap.max_length;
        let live = task.filter(|v| v.ended_at.is_none());
        self.conversation = self.current(now);
        let mine = live.filter(|v| self.addressed(v, input, cap));
        let mut replies = Vec::new();
        let say = |text: &str| notice(text, limit);
        let control = |v: &TaskView, action, zh| Input::Control {
            task: v.id,
            action,
            zh,
            correction: v.state == TaskState::Running,
            conversation: Some(v.conversation),
            images: Vec::new(),
        };
        let (text, images) = match &input.input {
            Input::Text(text) => (text.clone(), Vec::new()),
            Input::Photos {
                text,
                images,
                problem,
            } => {
                let zh = text_language(text).unwrap_or(self.zh);
                match problem {
                    Some(PhotoProblem::TooMany) => replies.push(say(too_many(zh))),
                    Some(problem) => {
                        self.zh = zh;
                        self.last_message = Some(now);
                        return Ok(vec![say(photo_problem(*problem, zh))]);
                    }
                    None => {}
                }
                let answers = mine.filter(|v| {
                    waiting_for_answer(v)
                        && v.permission_click.is_none()
                        && (!self.is_left(v) || self.quotes_prompt(v, input))
                });
                let text = match answers {
                    _ if !text.trim().is_empty() => text.clone(),
                    Some(v) => tr(chinese(&v.request), "看图片", "See the picture.").into(),
                    None => {
                        self.last_message = Some(now);
                        replies.extend(self.keep_wordless(images, now, zh).map(say));
                        return Ok(replies);
                    }
                };
                (text, images.clone())
            }
            _ => (String::new(), Vec::new()),
        };
        let text = &text;
        if !matches!(input.input, Input::Text(_) | Input::Photos { .. }) {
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
                    let asked_here = v.state == TaskState::Paused
                        && self.prompt.as_ref().is_some_and(|(id, msg, _)| {
                            *id == v.id && msg.as_ref() == Some(message)
                        });
                    let permission = asked_here && v.permission_click.is_some();
                    answer = "";
                    match kind {
                        "stop" if progress => input.input = control(v, Action::Stop, zh),
                        "screen" if progress => {
                            replies.push(screen(Some(v), zh, cap));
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
                        _ if kind.starts_with("choice-") => {
                            let choice = choices::pressed(v, kind).filter(|_| asked_here);
                            if let Some(choice) = choice {
                                input.input = control(v, Action::Continue(Some(choice)), zh);
                            } else {
                                answer = tr(
                                    zh,
                                    "这个问题已经回答过了",
                                    "This question has already been answered.",
                                );
                            }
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
                    "抱歉，目前只支持文字和图片。",
                    "Please send text or pictures.",
                )));
            }
            self.last_message = Some(now);
            return Ok(replies);
        }
        if let Some(language) = text_language(text) {
            self.zh = language;
        }
        let zh = self.zh;
        let age = now.saturating_sub(input.sent);
        self.last_message = Some(now);
        if age > HOUR {
            self.held = Some(text.clone());
            if !images.is_empty() {
                self.wordless = Some(Wordless { at: now, images });
            }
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
        let notified_pause = live.filter(|v| {
            v.state == TaskState::Paused
                && (self.pause.is_some_and(|(id, _, _)| id == v.id)
                    || self.prompt.as_ref().is_some_and(|(id, _, _)| *id == v.id))
        });
        let target = if matches!(
            requested,
            Some(Command::Stop | Command::Continue | Command::Screen | Command::Status)
        ) {
            mine.or(notified_pause)
        } else {
            mine
        };
        let can_resume = target.is_some_and(|v| v.state == TaskState::Paused || self.is_left(v));
        if requested == Some(Command::Continue) && !had_held && !can_resume {
            let all = self.conversation.is_none();
            if cap.messages_per_window > 0 && store.im_outgoing(&self.platform, all)?.is_some() {
                return Ok(replies);
            }
            if self.conversation.is_none() {
                if let Some(text) = self.elsewhere(store, live, zh)? {
                    return Ok(vec![say(&text)]);
                }
                return Ok(vec![say(tr(
                    zh,
                    "没有可以继续的任务。",
                    "Nothing to continue.",
                ))]);
            }
        }
        let response = match (requested, target) {
            (Some(Command::Stop), _)
                if self.waiting.is_some()
                    && !target.is_some_and(|v| self.left_paused_without_question(v)) =>
            {
                self.waiting = None;
                Some(tr(zh, "已取消排队。", "Waiting request cancelled."))
            }
            (Some(Command::Stop), Some(v)) => {
                input.input = control(v, Action::Stop, zh);
                None
            }
            (Some(Command::Stop), None) => {
                if let Some(text) = self.elsewhere(store, live, zh)? {
                    return Ok(vec![say(&text)]);
                }
                Some(tr(zh, "没有可停止的任务。", "Nothing to stop here."))
            }
            (Some(Command::Screen), _) => {
                let visible =
                    target.or_else(|| task.filter(|v| v.ended_at.is_some() && self.owns(v, now)));
                replies.push(screen(visible, zh, cap));
                None
            }
            (Some(Command::Status), Some(v)) => {
                let state = if v.state == TaskState::Paused {
                    format!(
                        "{}\n{}{}",
                        progress(v),
                        pause(v, zh),
                        choices::text(v, cap, zh)
                    )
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
                // A prompt from another conversation may accept a reply here,
                // but it does not give /new ownership of that task.
                let owned = mine.filter(|v| self.owns(v, now));
                self.conversation = None;
                if let Some(v) = owned {
                    let paused = v.state == TaskState::Paused;
                    self.left = Some(LeftTask {
                        task: v.id,
                        silent_end: paused,
                    });
                    if paused {
                        // The mark, acknowledgement and routed stop are one transaction.
                        input.input = control(v, Action::StopForNew, zh);
                        Some(tr(
                            zh,
                            "前面停下的事已结束。下一条将开始新对话。",
                            "The paused task has ended. Your next request starts a new conversation.",
                        ))
                    } else {
                        Some(tr(
                            zh,
                            "正在做的事会继续做完。下一条将开始新对话。",
                            "The current task will go on. Your next request starts a new conversation.",
                        ))
                    }
                } else {
                    Some(tr(
                        zh,
                        "下一条将开始新对话。",
                        "Your next request starts a new conversation.",
                    ))
                }
            }
            (Some(Command::Continue), Some(v)) if can_resume => {
                input.input = control(v, Action::Continue(None), zh);
                None
            }
            (_, Some(v)) if !self.is_left(v) || self.quotes_prompt(v, input) => {
                let exact = yes_or_no(text, chinese(&v.request));
                let answer =
                    if !cap.buttons && v.state == TaskState::Paused && v.permission_click.is_some()
                    {
                        exact.map(str::to_owned).unwrap_or_else(|| text.clone())
                    } else {
                        choices::picked(v, cap, text).unwrap_or_else(|| text.clone())
                    };
                input.input = control(v, Action::Continue(Some(answer)), zh);
                if let Input::Control { images: to, .. } = &mut input.input {
                    *to = self.with_wordless(images, now, had_held);
                }
                None
            }
            _ => {
                let permission = live.filter(|v| {
                    v.permission_click.is_some()
                        && yes_or_no(text, zh).is_some()
                        && input.reply.is_none()
                        && self.conversation.is_none()
                });
                if let Some(text) = self.elsewhere(store, permission, zh)? {
                    return Ok(vec![say(&text)]);
                }
                let images = self.with_wordless(images, now, had_held);
                let left_active = live.is_some_and(|v| self.is_left(v));
                let conversation = if self.waiting.is_none() && !left_active {
                    let reply = match &input.reply {
                        Some(id) => store.im_reply(&self.platform, id, now)?,
                        None => None,
                    };
                    reply.or(self.conversation)
                } else {
                    None
                };
                if let Some(full) = self.append_waiting(text, images, conversation, zh, limit) {
                    return Ok(vec![full]);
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
        let ids = self
            .waiting
            .as_ref()
            .map_or_else(Vec::new, |w| w.images.clone());
        let slot = service.inner.im.platform(&self.platform);
        let started = match slot.images(&ids) {
            Some(images) => service.im_start(self, images, now, done),
            None => Err(images_lost()),
        };
        let err = match started {
            Ok(_) => {
                slot.forget_images(&ids);
                return Ok(());
            }
            Err(e) if matches!(e.code, "im_io" | "internal") => return Err(io_error()),
            Err(e) => e,
        };
        let mut changes = Changes {
            done,
            ..Default::default()
        };
        let text = if err.code == "task_running" {
            let current = service.im_task();
            let paused = current.as_ref().and_then(|v| self.paused_queue_notice(v));
            let answer = current
                .as_ref()
                .is_some_and(|v| self.waits_for_answer_here(v, now));
            let waiting = self.waiting.as_mut().ok_or_else(io_error)?;
            if let Some(text) = paused {
                text
            } else if waiting.notified {
                if done.is_some() {
                    service.inner.store.im_save(self, changes, now)?;
                }
                return Ok(());
            } else {
                waiting.notified = true;
                let zh = chinese(&waiting.text);
                if answer {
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
            }
        } else {
            let waiting = self.waiting.take().ok_or_else(io_error)?;
            control_error(&err, chinese(&waiting.text))
        };
        changes.enqueue.push(notice(text, cap.max_length));
        service.inner.store.im_save(self, changes, now)
    }

    fn drain(
        &mut self,
        service: &AgentService,
        cap: Capabilities,
        now: u64,
    ) -> Result<(), ApiError> {
        let store = &service.inner.store;
        let hub = &service.inner.im;
        if hub.awaiting_checkpoint(&self.platform) {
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
                ref images,
            } = input.input
            {
                let slot = hub.platform(&self.platform);
                let receipt = hub.receipt(&self.platform, &input);
                let correction_text = match action {
                    Action::Continue(Some(text)) if correction => Some(text.clone()),
                    _ => None,
                };
                let result = match action {
                    Action::Stop | Action::StopForNew => service.im_stop(task, receipt),
                    Action::Continue(text) => match slot.images(images) {
                        Some(sent) => service.continue_checked(
                            Some((task, receipt)),
                            text.clone().map(|text| Said { text, images: sent }),
                            Some(self.zone.clone()),
                        ),
                        None => Err(images_lost()),
                    },
                };
                // The next task checkpoint acknowledges the inbox row and
                // wakes the hub. Synchronous rejections have no checkpoint.
                let Err(error) = result else {
                    slot.forget_images(images);
                    return Ok(());
                };
                if let Some(text) = correction_text.filter(|_| {
                    matches!(error.code, "task_ended" | "no_task") && conversation.is_some()
                }) {
                    if let Some(full) =
                        self.append_waiting(&text, images.clone(), conversation, zh, cap.max_length)
                    {
                        store.im_save(
                            self,
                            Changes {
                                done: Some(&input.id),
                                enqueue: vec![full],
                                ..Default::default()
                            },
                            now,
                        )?;
                    } else {
                        self.start_waiting(service, cap, now, Some(&input.id))?;
                    }
                } else {
                    // A replay after the stop won the race already has its /new reply.
                    let acknowledged = matches!(action, Action::StopForNew)
                        && matches!(error.code, "task_ended" | "no_task");
                    store.im_save(
                        self,
                        Changes {
                            done: Some(&input.id),
                            enqueue: (!acknowledged)
                                .then(|| notice(control_error(&error, zh), cap.max_length))
                                .into_iter()
                                .collect(),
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

    fn view(
        &mut self,
        v: &TaskView,
        cap: Capabilities,
        schedules: &[Schedule],
        now: u64,
    ) -> Option<Outgoing> {
        if v.id <= self.through {
            return None;
        }
        let ended = v.ended_at.is_some();
        let early = !ended && v.tidying && v.summary.is_some();
        let mine = self.owns(v, now);
        let scheduled = v.schedule.is_some() && self.send_schedules;
        let previous_answer = self.early_answer;
        let left = self.left.filter(|left| left.task == v.id);
        if ended {
            self.through = v.id;
            self.pause = None;
            self.prompt = None;
            if left.is_some() {
                self.left = None;
            }
            if self.early_answer.is_some_and(|(id, _)| id == v.id) {
                self.early_answer = None;
            }
        } else if !early && self.early_answer.is_some_and(|(id, _)| id == v.id) {
            self.early_answer = None;
        }
        if v.assistant.is_some()
            || (!mine && !scheduled)
            || left.is_some_and(|left| left.silent_end)
        {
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
                out = finished(v, &title, cap);
                let digest = answer_digest(v);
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
                if scheduled && quiet && left.is_none() {
                    self.conversation = Some(v.conversation);
                    self.promoted = now;
                }
            }
        } else if v.state == TaskState::Paused {
            if self
                .pause
                .is_some_and(|(id, reason, _)| id == v.id && reason == v.reason)
                && self.answered == v.answered.len()
            {
                return None;
            }
            self.pause = Some((v.id, v.reason, v.revision));
            self.answered = v.answered.len();
            self.prompt = None;
            out.prompt = Some(v.revision);
            let zh = chinese(&v.request);
            let keys = if cap.buttons && v.permission_click.is_some() {
                buttons(v.id, true, zh)
            } else if cap.buttons {
                choices::buttons(v, cap, zh)
            } else {
                Vec::new()
            };
            let mut text = self
                .paused_queue_notice(v)
                .map_or_else(|| pause(v, zh), str::to_owned);
            text.push_str(&choices::text(v, cap, zh));
            if !cap.buttons && v.permission_click.is_some() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(tr(zh, "回复“可以”或“不要”。", "Reply “yes” or “no”."));
            }
            if !cap.update {
                let mut notice = self.run_notices(v);
                notice.paused = true;
                self.wechat.notices = Some(notice);
            }
            if scheduled && quiet && left.is_none() {
                self.conversation = Some(v.conversation);
                self.promoted = now;
            } else if (scheduled || left.is_some()) && waiting_for_answer(v) && v.question.is_some()
            {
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

    fn report(
        &mut self,
        store: &AgentStore,
        v: &TaskView,
        cap: Capabilities,
        schedules: &[Schedule],
        now: u64,
    ) -> Result<Option<Outgoing>, ApiError> {
        let shared = if v.id > self.through {
            self.shared(store, v, cap)?
        } else {
            None
        };
        Ok(self.view(v, cap, schedules, now).or(shared))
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
            self.left,
        );
        let mut changes = Changes::default();
        let schedules = if scan { store.schedules()? } else { Vec::new() };
        if scan {
            for v in store.im_ended(self.through)? {
                changes
                    .enqueue
                    .extend(self.report(store, &v, cap, &schedules, now)?);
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
            changes
                .enqueue
                .extend(self.report(store, &v, cap, &schedules, now)?);
        }
        if before
            != (
                self.through,
                self.pause,
                self.early_answer,
                self.schedules.clone(),
                self.left,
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
