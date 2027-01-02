//! WeChat ClawBot (iLink). The wire values are treated as opaque text or
//! unsigned integers; credentials never appear in errors or logs.
use super::*;
#[allow(deprecated)]
use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;
use base64::engine::general_purpose::STANDARD;
use md5::{Digest, Md5};
use reqwest::{Client, RequestBuilder};
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::Notify;

pub(super) const NAME: &str = "wechat";
const PLUGIN: &str = "2.4.10";
const CDN: &str = "https://novac2c.cdn.weixin.qq.com/c2c";
const CLIENT_VERSION: u32 = 2 << 16 | 4 << 8 | 10;
const LOGIN_TIME: u64 = 8 * 60_000;

pub(super) const CAP: Capabilities = Capabilities {
    update: false,
    buttons: false,
    max_length: 4000,
    any_time: false,
    links_inside_text: false,
    albums: false,
    spacing: 3000,
    messages_per_window: 10,
    ordered_ids: false,
    typing_interval: 5000,
};

fn trim_base(base: &str) -> String {
    base.trim_end_matches('/').into()
}

fn environment_base() -> String {
    trim_base(
        &std::env::var("IVNC_WECHAT_API")
            .unwrap_or_else(|_| "https://ilinkai.weixin.qq.com".into()),
    )
}

fn client() -> Result<Client, ApiError> {
    let tls = crate::remote::gateway::tls_config().map_err(|_| Failure::Network.api())?;
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(15))
        .use_preconfigured_tls(tls.as_ref().clone())
        .build()
        .map_err(|_| Failure::Network.api())
}

fn base_info() -> Value {
    json!({
        "channel_version":format!("{PLUGIN}/ivnc-{}",env!("CARGO_PKG_VERSION")),
        "bot_agent":format!("iVnc/{}",env!("CARGO_PKG_VERSION")),
    })
}

fn uin() -> String {
    STANDARD.encode(OsRng.next_u32().to_string())
}

fn app_headers(request: RequestBuilder) -> RequestBuilder {
    request
        .header("X-WECHAT-UIN", uin())
        .header("iLink-App-Id", "bot")
        .header("iLink-App-ClientVersion", CLIENT_VERSION.to_string())
}

fn authorized(request: RequestBuilder, token: &str) -> RequestBuilder {
    app_headers(request)
        .header("AuthorizationType", "ilink_bot_token")
        .header("Authorization", format!("Bearer {token}"))
}

fn number_text(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_u64().map(|n| n.to_string()))
}

fn public_host(host: &str) -> bool {
    ["weixin.qq.com", "qq.com", "wechat.com"]
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}

fn accepted_base(raw: &str, environment: &str) -> Option<String> {
    let raw = trim_base(raw);
    if raw == trim_base(environment) {
        return Some(raw);
    }
    let url = reqwest::Url::parse(&raw).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    public_host(url.host_str()?).then_some(trim_base(url.as_str()))
}

fn accepted_host(host: &str, environment: &str) -> Option<String> {
    if host.is_empty() || host.contains(['/', '?', '#', '@']) {
        return None;
    }
    if let Ok(environment_url) = reqwest::Url::parse(environment) {
        let (name, port) = host
            .rsplit_once(':')
            .and_then(|(name, port)| port.parse::<u16>().ok().map(|port| (name, Some(port))))
            .unwrap_or((host, None));
        if Some(name) == environment_url.host_str()
            && port == environment_url.port_or_known_default()
        {
            return accepted_base(
                &format!("{}://{host}", environment_url.scheme()),
                environment,
            );
        }
    }
    accepted_base(&format!("https://{host}"), environment)
}

fn cdn_address(raw: &str, environment: &str) -> Option<String> {
    let raw = trim_base(raw);
    let environment = trim_base(environment);
    if raw == environment || raw.starts_with(&format!("{environment}/")) {
        return Some(raw);
    }
    let url = reqwest::Url::parse(&raw).ok()?;
    (url.scheme() == "https" && url.has_host()).then_some(raw)
}

/// Whoever writes the message also chooses this address.
fn download_address(raw: &str, environment: &str) -> Option<String> {
    let address = cdn_address(raw, environment)?;
    let own = address.starts_with(&format!("{}/", trim_base(environment)));
    (own || accepted_base(&address, environment).is_some()).then_some(address)
}

#[allow(deprecated)]
pub(super) fn aes_ecb(key: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let cipher = Aes128::new_from_slice(key).expect("AES-128 key length");
    let padding = 16 - data.len() % 16;
    let mut out = data.to_vec();
    out.extend(std::iter::repeat_n(padding as u8, padding));
    for block in out.chunks_exact_mut(16) {
        cipher.encrypt_block(GenericArray::from_mut_slice(block));
    }
    out
}

#[allow(deprecated)]
fn aes_ecb_open(key: &[u8; 16], mut data: Vec<u8>) -> Option<Vec<u8>> {
    if data.is_empty() || data.len() % 16 != 0 {
        return None;
    }
    let cipher = Aes128::new_from_slice(key).expect("AES-128 key length");
    for block in data.chunks_exact_mut(16) {
        cipher.decrypt_block(GenericArray::from_mut_slice(block));
    }
    let padding = *data.last()? as usize;
    let length = data.len().checked_sub(padding)?;
    let padded =
        (1..=16).contains(&padding) && data[length..].iter().all(|b| *b as usize == padding);
    data.truncate(length);
    padded.then_some(data)
}

fn unhex(text: &str) -> Option<[u8; 16]> {
    if text.len() != 32 || !text.is_ascii() {
        return None;
    }
    let mut key = [0; 16];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(key)
}

fn photo(item: &Value) -> Option<File> {
    let image = &item["image_item"];
    let media = &image["media"];
    // The key comes as hex, as base64 of its bytes, or as base64 of its hex.
    let key = image["aeskey"].as_str().and_then(unhex).or_else(|| {
        let key = STANDARD.decode(media["aes_key"].as_str()?).ok()?;
        key.as_slice()
            .try_into()
            .ok()
            .or_else(|| unhex(std::str::from_utf8(&key).ok()?))
    });
    let address = if let Some(full) = media["full_url"].as_str().filter(|url| !url.is_empty()) {
        full.to_owned()
    } else {
        let mut url = reqwest::Url::parse(&format!("{CDN}/download")).ok()?;
        url.query_pairs_mut().append_pair(
            "encrypted_query_param",
            media["encrypt_query_param"].as_str()?,
        );
        url.into()
    };
    Some(File {
        address,
        key,
        size: 0,
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Default)]
struct TypingTicket {
    ticket: Option<(String, String, String, u64)>,
    failures: u32,
    next_try: u64,
}

pub(super) struct Wechat {
    client: Client,
    base: String,
    environment: String,
    token: String,
    user: String,
    long_poll: Mutex<u64>,
    typing: Mutex<TypingTicket>,
}

impl Wechat {
    fn at(_hub: &Hub, base: Option<&str>, token: String, user: String) -> Result<Self, ApiError> {
        #[cfg(not(test))]
        let environment = environment_base();
        #[cfg(test)]
        let environment = _hub
            .wechat_api
            .get()
            .cloned()
            .unwrap_or_else(environment_base);
        let base = base
            .filter(|base| !base.is_empty())
            .map_or_else(|| environment.clone(), trim_base);
        let base = accepted_base(&base, &environment).ok_or_else(|| Failure::Rejected.api())?;
        Ok(Self {
            client: client()?,
            base,
            environment,
            token,
            user,
            long_poll: Mutex::new(35_000),
            typing: Mutex::default(),
        })
    }

    fn login_client(hub: &Hub) -> Result<Self, ApiError> {
        Self::at(hub, None, String::new(), String::new())
    }

    pub(super) fn new(hub: &Hub, link: &Link) -> Result<Self, ApiError> {
        let user = link
            .account
            .as_ref()
            .map(|account| account.id.clone())
            .unwrap_or_default();
        Self::at(hub, Some(&link.wechat.base), link.token.clone(), user)
    }

    fn with_base(&self, base: String) -> Result<Self, ApiError> {
        Ok(Self {
            client: client()?,
            base,
            environment: self.environment.clone(),
            token: self.token.clone(),
            user: self.user.clone(),
            long_poll: Mutex::new(*self.long_poll.lock().unwrap()),
            typing: Mutex::default(),
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{path}", self.base)
    }

    async fn post(
        &self,
        path: &str,
        mut body: Value,
        sending: bool,
        timeout: Option<Duration>,
    ) -> Result<Value, Failure> {
        if !self.token.is_empty() {
            body["base_info"] = base_info();
        }
        let mut request = self.client.post(self.url(path)).json(&body);
        if !self.token.is_empty() {
            request = authorized(request, &self.token);
        } else {
            request = app_headers(request);
        }
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        Self::answer(request, sending).await
    }

    async fn answer(request: RequestBuilder, sending: bool) -> Result<Value, Failure> {
        let response = request.send().await.map_err(|_| Failure::Network)?;
        let status = response.status();
        let body = response.bytes().await.map_err(|_| Failure::Network)?;
        let body: Value = serde_json::from_slice(&body).map_err(|_| Failure::Network)?;
        if status.as_u16() != 200 {
            return Err(Failure::Network);
        }
        let error = ["ret", "errcode"]
            .iter()
            .find_map(|key| body[key].as_i64().filter(|n| *n != 0));
        if let Some(error) = error {
            return Err(match error {
                -14 => Failure::Expired,
                -2 if sending => Failure::Throttled,
                _ => Failure::Rejected,
            });
        }
        Ok(body)
    }

    async fn qrcode(&self, local_tokens: &[String]) -> Result<(String, String), Failure> {
        let body = json!({"local_token_list":local_tokens});
        let result = Self::answer(
            app_headers(
                self.client
                    .post(self.url("ilink/bot/get_bot_qrcode?bot_type=3"))
                    .json(&body),
            ),
            false,
        )
        .await?;
        let qrcode = result["qrcode"].as_str().ok_or(Failure::Network)?;
        let content = result["qrcode_img_content"]
            .as_str()
            .ok_or(Failure::Network)?;
        Ok((qrcode.into(), content.into()))
    }

    async fn qrcode_status(&self, qrcode: &str, digits: Option<&str>) -> Result<Value, Failure> {
        let mut url = reqwest::Url::parse(&self.url("ilink/bot/get_qrcode_status"))
            .map_err(|_| Failure::Rejected)?;
        url.query_pairs_mut().append_pair("qrcode", qrcode);
        if let Some(digits) = digits {
            url.query_pairs_mut().append_pair("verify_code", digits);
        }
        let request = self
            .client
            .get(url)
            .header("iLink-App-Id", "bot")
            .header("iLink-App-ClientVersion", CLIENT_VERSION.to_string())
            .timeout(Duration::from_secs(45));
        Self::answer(request, false).await
    }

    async fn send_item(
        &self,
        to: &Destination,
        client: &str,
        item: Value,
    ) -> Result<String, Failure> {
        let body = json!({"msg":{
            "from_user_id":"",
            "to_user_id":to.account,
            "client_id":client,
            "message_type":2,
            "message_state":2,
            "context_token":to.context,
            "item_list":[item],
        }});
        let result = self.post("ilink/bot/sendmessage", body, true, None).await?;
        number_text(&result["message_id"])
            .or_else(|| number_text(&result["msg"]["message_id"]))
            .ok_or(Failure::Unconfirmed)
    }

    async fn upload(&self, to: &Destination, photo: &Photo) -> Result<Value, Failure> {
        let mut key = [0u8; 16];
        let mut file_key = [0u8; 16];
        OsRng.fill_bytes(&mut key);
        OsRng.fill_bytes(&mut file_key);
        let encrypted = aes_ecb(&key, &photo.jpeg);
        let md5 = Md5::digest(&photo.jpeg);
        let body = json!({
            "filekey":hex(&file_key),
            "media_type":1,
            "to_user_id":to.account,
            "rawsize":photo.jpeg.len(),
            "rawfilemd5":hex(&md5),
            "filesize":encrypted.len(),
            "no_need_thumb":true,
            "aeskey":hex(&key),
        });
        let result = self
            .post("ilink/bot/getuploadurl", body, true, None)
            .await?;
        let address = if let Some(full) = result["upload_full_url"].as_str() {
            full.to_owned()
        } else if let Some(param) = result["upload_param"].as_str() {
            let mut url =
                reqwest::Url::parse(&format!("{CDN}/upload")).map_err(|_| Failure::Rejected)?;
            url.query_pairs_mut()
                .append_pair("encrypted_query_param", param)
                .append_pair("filekey", &hex(&file_key));
            url.into()
        } else {
            return Err(Failure::Network);
        };
        let Some(address) = cdn_address(&address, &self.environment) else {
            return Err(Failure::Rejected);
        };
        let mut last = Failure::Network;
        for _ in 0..3 {
            let response = self
                .client
                .post(&address)
                .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
                .body(encrypted.clone())
                .timeout(telegram::PICTURE_UPLOAD_TIMEOUT)
                .send()
                .await;
            let Ok(response) = response else {
                continue;
            };
            let status = response.status();
            if status.as_u16() == 200 {
                let param = response
                    .headers()
                    .get("x-encrypted-param")
                    .and_then(|v| v.to_str().ok())
                    .filter(|s| !s.is_empty());
                if let Some(param) = param {
                    return Ok(json!({"type":2,"image_item":{
                        "media":{
                            "encrypt_query_param":param,
                            "aes_key":STANDARD.encode(hex(&key)),
                            "encrypt_type":1,
                        },
                        "mid_size":encrypted.len(),
                    }}));
                }
                last = Failure::Network;
                continue;
            }
            if status.is_client_error() {
                return Err(Failure::Rejected);
            }
            last = Failure::Network;
        }
        Err(last)
    }

    async fn typing_ticket(&self, to: &Destination) -> Result<String, Failure> {
        let now = timestamp();
        {
            let cache = self.typing.lock().unwrap();
            if let Some((user, context, ticket, at)) = &cache.ticket {
                if user == &to.account
                    && context == &to.context
                    && now.saturating_sub(*at) < 12 * HOUR
                {
                    return Ok(ticket.clone());
                }
            }
            if now < cache.next_try {
                return Err(Failure::Network);
            }
        }
        let result = self
            .post(
                "ilink/bot/getconfig",
                json!({"ilink_user_id":to.account,"context_token":to.context}),
                false,
                None,
            )
            .await;
        let mut cache = self.typing.lock().unwrap();
        match result {
            Ok(result) => {
                let ticket = result["typing_ticket"]
                    .as_str()
                    .ok_or(Failure::Network)?
                    .to_owned();
                cache.ticket = Some((to.account.clone(), to.context.clone(), ticket.clone(), now));
                cache.failures = 0;
                cache.next_try = 0;
                Ok(ticket)
            }
            Err(error) => {
                cache.failures = cache.failures.saturating_add(1);
                let shift = cache.failures.saturating_sub(1).min(6);
                cache.next_try = now + 60_000u64.saturating_mul(1 << shift).min(HOUR);
                Err(error)
            }
        }
    }
}

fn plain(spans: &[Span]) -> String {
    spans
        .iter()
        .map(|span| {
            if let Some(link) = &span.link {
                if span.text == *link {
                    span.text.clone()
                } else if span.text.is_empty() {
                    link.clone()
                } else {
                    format!("{} {link}", span.text)
                }
            } else {
                span.text.clone()
            }
        })
        .collect()
}

fn text_content(item: &Value) -> Option<&str> {
    item["text_item"]["text"]
        .as_str()
        .or_else(|| item["voice_item"]["text"].as_str())
}

fn update(raw: &Value) -> Option<(Account, Incoming, Option<String>)> {
    let group = &raw["group_id"];
    if raw["message_type"].as_u64() != Some(1)
        || raw["message_state"].as_u64() == Some(1)
        || !(group.is_null() || group.as_str() == Some(""))
    {
        return None;
    }
    let user = raw["from_user_id"].as_str()?.to_owned();
    if user.is_empty() {
        return None;
    }
    let id = number_text(&raw["message_id"]).or_else(|| number_text(&raw["client_id"]))?;
    let items = raw["item_list"].as_array().map_or(&[][..], Vec::as_slice);
    let texts: Vec<_> = items.iter().filter_map(text_content).collect();
    let input = if items.iter().any(|item| photo(item).is_some()) {
        Input::Photos {
            text: texts.join("\n"),
            images: Vec::new(),
            problem: None,
        }
    } else if texts.is_empty() {
        Input::Other
    } else {
        Input::Text(texts.join("\n"))
    };
    let reference = &raw["ref_msg"];
    let reply = number_text(&reference["svr_id"])
        .or_else(|| number_text(&reference["message_item"]["msg_id"]));
    Some((
        Account {
            id: user,
            name: String::new(),
            language: None,
        },
        Incoming {
            id,
            received: 0,
            sent: raw["create_time_ms"].as_u64().unwrap_or_default(),
            reply,
            input,
        },
        raw["context_token"].as_str().map(str::to_owned),
    ))
}

impl Platform for Wechat {
    fn capabilities(&self) -> Capabilities {
        CAP
    }

    async fn start(&self) -> Result<(), Failure> {
        self.post("msg/notifystart", json!({}), false, None)
            .await
            .map(drop)
    }

    async fn receive(&self, position: &str) -> Result<Batch, Failure> {
        let wait = *self.long_poll.lock().unwrap();
        let body = json!({"get_updates_buf":position});
        let result = self
            .post(
                "ilink/bot/getupdates",
                body,
                false,
                Some(Duration::from_millis(wait + 10_000)),
            )
            .await?;
        if let Some(ms) = result["longpolling_timeout_ms"].as_u64() {
            *self.long_poll.lock().unwrap() = ms.clamp(10_000, 60_000);
        }
        let mut batch = Batch {
            position: position.into(),
            context_token: None,
            items: Vec::new(),
            files: Vec::new(),
        };
        if let Some(next) = result["get_updates_buf"]
            .as_str()
            .filter(|next| !next.is_empty())
        {
            batch.position = next.into();
        }
        for raw in result["msgs"].as_array().into_iter().flatten() {
            if let Some((account, incoming, context)) = update(raw) {
                if account.id == self.user {
                    if let Some(context) = context {
                        batch.context_token = Some(context);
                    }
                    let items = raw["item_list"].as_array().into_iter().flatten();
                    let files: Vec<_> = items.filter_map(photo).collect();
                    if !files.is_empty() {
                        batch.files.push((batch.items.len(), files));
                    }
                    batch.items.push((account, incoming));
                }
            }
        }
        Ok(batch)
    }

    async fn photo(&self, file: &File) -> Result<Vec<u8>, Failure> {
        let address =
            download_address(&file.address, &self.environment).ok_or(Failure::Rejected)?;
        let bytes = download(self.client.get(address), MAX_FILE + 16).await?;
        match &file.key {
            Some(key) => aes_ecb_open(key, bytes).ok_or(Failure::Rejected),
            None => Ok(bytes),
        }
    }

    async fn text(
        &self,
        to: &Destination,
        client: &str,
        spans: &[Span],
        _buttons: &[Button],
        _silent: bool,
    ) -> Result<String, Failure> {
        self.send_item(
            to,
            client,
            json!({"type":1,"text_item":{"text":plain(spans)}}),
        )
        .await
    }

    async fn pictures(
        &self,
        to: &Destination,
        client: &str,
        photos: &[Photo],
    ) -> Result<Vec<String>, Failure> {
        let mut ids = Vec::new();
        for (index, photo) in photos.iter().enumerate() {
            let item = self.upload(to, photo).await?;
            let client = if index == 0 {
                client.to_owned()
            } else {
                format!("{client}-{index}")
            };
            ids.push(self.send_item(to, &client, item).await?);
        }
        Ok(ids)
    }

    async fn edit(
        &self,
        _to: &Destination,
        _id: &str,
        _text: &str,
        _buttons: &[Button],
        _pictured: bool,
    ) -> Result<(), Failure> {
        Err(Failure::Rejected)
    }

    async fn progress(
        &self,
        to: &Destination,
        client: &str,
        _edit: Option<&str>,
        photo: &Photo,
        _buttons: &[Button],
        give_up: impl Future<Output = ()> + Send,
    ) -> Result<String, Failure> {
        let item = tokio::select! {
            result = tokio::time::timeout(
                telegram::PROGRESS_UPLOAD_TIMEOUT,
                self.upload(to, photo),
            ) => result.map_err(|_| Failure::Network)??,
            _ = give_up => return Err(Failure::Abandoned),
        };
        // From here on it may use up one message of the window.
        self.send_item(to, client, item).await
    }

    async fn typing(&self, to: &Destination, active: bool) -> Result<(), Failure> {
        let ticket = self.typing_ticket(to).await?;
        self.post(
            "ilink/bot/sendtyping",
            json!({"ilink_user_id":to.account,"typing_ticket":ticket,"status":if active {1} else {2}}),
            false,
            None,
        )
        .await
        .map(drop)
    }

    async fn callback(&self, _query: &str, _text: &str) -> Result<(), Failure> {
        Err(Failure::Rejected)
    }

    async fn commands(&self) -> Result<(), Failure> {
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LoginState {
    Wait,
    Scanned,
    Digits,
    WrongDigits,
    Expired,
    Failed,
    LinkedOther,
}

impl LoginState {
    fn name(self) -> &'static str {
        match self {
            Self::Wait => "wait",
            Self::Scanned => "scanned",
            Self::Digits => "digits",
            Self::WrongDigits => "wrong_digits",
            Self::Expired => "expired",
            Self::Failed => "failed",
            Self::LinkedOther => "linked_other",
        }
    }
}

#[derive(Default)]
struct LoginShared {
    state: Option<LoginState>,
    qrcode: String,
    qr: String,
    digits: Option<String>,
    digits_version: u64,
    expires: u64,
}

pub(super) struct Login {
    shared: Arc<Mutex<LoginShared>>,
    notify: Arc<Notify>,
    task: JoinHandle<()>,
    id: u64,
}

impl Drop for Login {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Login {
    pub(super) fn public(&self) -> Value {
        let shared = self.shared.lock().unwrap();
        let state = shared.state.unwrap_or(LoginState::Wait);
        json!({
            "state":state.name(),
            "qr":(state == LoginState::Wait && !shared.qr.is_empty()).then_some(shared.qr.clone()),
            "expires":shared.expires,
        })
    }

    fn submit(&self, digits: &str) {
        let mut shared = self.shared.lock().unwrap();
        shared.digits = Some(digits.into());
        shared.digits_version += 1;
        drop(shared);
        self.notify.notify_one();
    }
}

static LOGIN_IDS: AtomicU64 = AtomicU64::new(1);

fn set_login(inner: &ServiceInner, shared: &Mutex<LoginShared>, state: LoginState) {
    let mut login = shared.lock().unwrap();
    if login.state != Some(state) {
        login.state = Some(state);
        inner.im.changes.send_replace(());
    }
}

async fn wait_for_digits(notify: &Notify) {
    tokio::select! {
        _ = notify.notified() => {}
        _ = tokio::time::sleep(Duration::from_millis(500)) => {}
    }
}

enum FinishLink {
    Saved,
    LinkedOther,
    Stale,
}

fn finish_link(
    service: &AgentService,
    login_id: u64,
    zone: &str,
    token: String,
    bot_id: String,
    user: String,
    base: String,
) -> Result<FinishLink, ApiError> {
    let now = timestamp();
    let hub = &service.inner.im;
    let store = &service.inner.store;
    let mut slot = hub.wechat.slot.lock().unwrap();
    if hub
        .wechat_login
        .lock()
        .unwrap()
        .as_ref()
        .is_none_or(|login| login.id != login_id)
    {
        return Ok(FinishLink::Stale);
    }
    let mut link = if let Some(previous) = store.im_link(NAME)? {
        if previous
            .account
            .as_ref()
            .is_some_and(|account| account.id != user)
        {
            return Ok(FinishLink::LinkedOther);
        }
        let mut link = previous;
        if link.account.is_none() {
            link.account = Some(Account {
                id: user,
                name: String::new(),
                language: None,
            });
        }
        link.token = token;
        link.bot_id = bot_id;
        link.wechat.base = base;
        link.position.clear();
        link.wechat.context_token.clear();
        link.state = State::Ok;
        link.zone = zone.into();
        link
    } else {
        let mut link = Link {
            platform: NAME.into(),
            token,
            bot_id,
            account: Some(Account {
                id: user,
                name: String::new(),
                language: None,
            }),
            zone: zone.into(),
            send_schedules: true,
            send_screens: true,
            receive_answers: true,
            state: State::Ok,
            // WeChat does not name the language; words of the user correct it.
            zh: true,
            ..Default::default()
        };
        link.wechat.base = base;
        link.through = store.im_latest()?;
        link.bound_after = link.through;
        for s in store.schedules()? {
            link.schedules
                .insert(s.id, (s.last_run.map(|r| r.at), s.disabled_reason));
        }
        link
    };
    link.platform = NAME.into();
    if link.wechat.client_prefix.is_empty() {
        let mut random = [0u8; 8];
        OsRng.fill_bytes(&mut random);
        link.wechat.client_prefix = hex(&random);
    }
    let paused_retry = (link.next_send > 0).then_some(link.next_send);
    link.next_send = 0;
    link.wechat.rate_retries = None;
    link.wechat.rate_blocked = false;
    link.refresh_wechat_can_send(CAP, now);
    let bot = Wechat::new(hub, &link)?;
    store.im_save(
        &link,
        Changes {
            retry_reset: paused_retry,
            ..Default::default()
        },
        now,
    )?;
    service.listen(NAME, &mut slot, bot);
    hub.wechat_login.lock().unwrap().take();
    hub.changes.send_replace(());
    Ok(FinishLink::Saved)
}

fn restart_bound(service: &AgentService, login_id: u64) -> bool {
    let hub = &service.inner.im;
    let mut slot = hub.wechat.slot.lock().unwrap();
    if hub
        .wechat_login
        .lock()
        .unwrap()
        .as_ref()
        .is_none_or(|login| login.id != login_id)
    {
        return true;
    }
    let Ok(Some(link)) = service.inner.store.im_link(NAME) else {
        return false;
    };
    if link.account.is_none() {
        return false;
    }
    let Ok(bot) = Wechat::new(hub, &link) else {
        return false;
    };
    service.listen(NAME, &mut slot, bot);
    hub.wechat_login.lock().unwrap().take();
    hub.changes.send_replace(());
    true
}

#[allow(clippy::too_many_arguments)]
async fn login_task(
    weak: Weak<ServiceInner>,
    id: u64,
    client: Wechat,
    shared: Arc<Mutex<LoginShared>>,
    notify: Arc<Notify>,
    zone: String,
    local_tokens: Vec<String>,
) {
    let mut client = client;
    let mut renewals = 0;
    let mut seen_digits = 0;
    let mut digits_used = false;
    let mut next_status = tokio::time::Instant::now();
    loop {
        let Some(inner) = weak.upgrade() else { return };
        let service = AgentService { inner };
        let now = timestamp();
        let (state, qrcode, digits, version, expires) = {
            let login = shared.lock().unwrap();
            (
                login.state.unwrap_or(LoginState::Wait),
                login.qrcode.clone(),
                login.digits.clone(),
                login.digits_version,
                login.expires,
            )
        };
        if now >= expires {
            set_login(&service.inner, &shared, LoginState::Expired);
            return;
        }
        if matches!(state, LoginState::Digits | LoginState::WrongDigits) && digits.is_none() {
            wait_for_digits(&notify).await;
            continue;
        }
        if version != seen_digits {
            seen_digits = version;
            digits_used = false;
        }
        let sent_digits = digits.clone();
        let gap = next_status.saturating_duration_since(tokio::time::Instant::now());
        if !gap.is_zero() {
            tokio::time::sleep(gap).await;
        }
        let started = tokio::time::Instant::now();
        let remaining = expires.saturating_sub(now);
        let result = tokio::time::timeout(
            Duration::from_millis(remaining),
            client.qrcode_status(&qrcode, sent_digits.as_deref()),
        )
        .await;
        next_status = started + Duration::from_secs(1);
        let result = match result {
            Ok(result) => result,
            Err(_) => {
                set_login(&service.inner, &shared, LoginState::Expired);
                return;
            }
        };
        if sent_digits.is_some() {
            digits_used = true;
        }
        let value = match result {
            Ok(value) => value,
            Err(Failure::Network) => {
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            Err(_) => {
                set_login(&service.inner, &shared, LoginState::Failed);
                return;
            }
        };
        let status = value["status"].as_str().unwrap_or_default();
        if status == "wait" {
            set_login(&service.inner, &shared, LoginState::Wait);
        } else if status == "scaned" {
            shared.lock().unwrap().digits = None;
            set_login(&service.inner, &shared, LoginState::Scanned);
        } else if status.contains("need_verifycode") {
            shared.lock().unwrap().digits = None;
            let wrong = digits_used;
            set_login(
                &service.inner,
                &shared,
                if wrong {
                    LoginState::WrongDigits
                } else {
                    LoginState::Digits
                },
            );
        } else if status == "verify_code_blocked" || status == "expired" {
            renewals += 1;
            if renewals > 3 {
                set_login(&service.inner, &shared, LoginState::Expired);
                return;
            }
            match client.qrcode(&local_tokens).await {
                Ok((qrcode, qr)) => {
                    let mut login = shared.lock().unwrap();
                    login.qrcode = qrcode;
                    login.qr = qr;
                    login.digits = None;
                    drop(login);
                    service.inner.im.changes.send_replace(());
                    set_login(&service.inner, &shared, LoginState::Wait);
                }
                Err(Failure::Network) => {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
                Err(_) => {
                    set_login(&service.inner, &shared, LoginState::Failed);
                    return;
                }
            }
        } else if status == "scaned_but_redirect" {
            let host = value["redirect_host"].as_str().unwrap_or_default();
            if let Some(base) = accepted_host(host, &client.environment) {
                match client.with_base(base) {
                    Ok(next) => client = next,
                    Err(_) => {
                        set_login(&service.inner, &shared, LoginState::Failed);
                        return;
                    }
                }
            } else {
                set_login(&service.inner, &shared, LoginState::Failed);
                return;
            }
        } else if status == "binded_redirect" {
            if !restart_bound(&service, id) {
                set_login(&service.inner, &shared, LoginState::Failed);
            }
            return;
        } else if status == "confirmed" {
            let Some(token) = value["bot_token"].as_str().map(str::to_owned) else {
                set_login(&service.inner, &shared, LoginState::Failed);
                return;
            };
            let Some(bot_id) = number_text(&value["ilink_bot_id"]) else {
                set_login(&service.inner, &shared, LoginState::Failed);
                return;
            };
            let Some(user) = value["ilink_user_id"].as_str().map(str::to_owned) else {
                set_login(&service.inner, &shared, LoginState::Failed);
                return;
            };
            let base = value["baseurl"]
                .as_str()
                .and_then(|base| accepted_base(base, &client.environment))
                .unwrap_or_else(|| client.base.clone());
            match finish_link(&service, id, &zone, token, bot_id, user, base) {
                Ok(FinishLink::Saved) | Ok(FinishLink::Stale) => {}
                Ok(FinishLink::LinkedOther) => {
                    set_login(&service.inner, &shared, LoginState::LinkedOther)
                }
                Err(_) => set_login(&service.inner, &shared, LoginState::Failed),
            }
            return;
        }
    }
}

impl AgentService {
    pub(in crate::agent) async fn im_link_wechat(&self, body: &[u8]) -> Result<Value, ApiError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Start {
            zone: String,
        }
        let start: Start = serde_json::from_slice(body).map_err(|_| invalid())?;
        if jiff::tz::TimeZone::get(&start.zone).is_err() {
            return Err(ApiError::new("im_zone", "Unknown time zone"));
        }
        let link = self.inner.store.im_link(NAME)?;
        let local_tokens = link
            .as_ref()
            .filter(|link| link.state != State::Expired && !link.token.is_empty())
            .map(|link| vec![link.token.clone()])
            .unwrap_or_default();
        let client = Wechat::login_client(&self.inner.im)?;
        let (qrcode, qr) = client.qrcode(&local_tokens).await.map_err(Failure::api)?;
        let id = LOGIN_IDS.fetch_add(1, Ordering::Relaxed);
        let shared = Arc::new(Mutex::new(LoginShared {
            state: Some(LoginState::Wait),
            qrcode,
            qr,
            digits: None,
            digits_version: 0,
            expires: timestamp() + LOGIN_TIME,
        }));
        let notify = Arc::new(Notify::new());
        let task = tokio::spawn(login_task(
            Arc::downgrade(&self.inner),
            id,
            client,
            shared.clone(),
            notify.clone(),
            start.zone,
            local_tokens,
        ));
        let login = Login {
            shared,
            notify,
            task,
            id,
        };
        {
            let _slot = self.inner.im.wechat.slot.lock().unwrap();
            *self.inner.im.wechat_login.lock().unwrap() = Some(login);
        }
        self.inner.im.changes.send_replace(());
        self.im_wechat_public()
    }

    pub(in crate::agent) fn im_wechat_digits(&self, body: &[u8]) -> Result<Value, ApiError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Digits {
            digits: String,
        }
        let digits: Digits = serde_json::from_slice(body).map_err(|_| invalid())?;
        if !(4..=8).contains(&digits.digits.len())
            || !digits.digits.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(invalid());
        }
        {
            let login = self.inner.im.wechat_login.lock().unwrap();
            login
                .as_ref()
                .ok_or_else(|| ApiError::new("im_login", "No WeChat login is running"))?
                .submit(&digits.digits);
        }
        self.inner.im.changes.send_replace(());
        self.im_wechat_public()
    }

    pub(in crate::agent) fn im_wechat_cancel_login(&self) -> Result<Value, ApiError> {
        {
            let _slot = self.inner.im.wechat.slot.lock().unwrap();
            self.inner.im.wechat_login.lock().unwrap().take();
        }
        self.inner.im.changes.send_replace(());
        self.im_wechat_public()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn pictures_are_fetched_from_tencent_only_with_any_form_of_the_key() {
        let key = b"0123456789abcdef";
        for (at, text) in [
            ("aeskey", hex(key)),
            ("aes_key", STANDARD.encode(key)),
            ("aes_key", STANDARD.encode(hex(key))),
        ] {
            let mut image = json!({"media":{"encrypt_query_param":"a b&c"}});
            match at {
                "aeskey" => image[at] = text.into(),
                _ => image["media"][at] = text.into(),
            }
            let file = photo(&json!({"type":2,"image_item":image})).unwrap();
            assert_eq!(file.key.as_ref(), Some(key));
            let query = "/download?encrypted_query_param=a+b%26c";
            assert_eq!(file.address, format!("{CDN}{query}"));
            assert!(download_address(&file.address, &environment_base()).is_some());
        }
        for other in [
            "http://127.0.0.1/x",
            "http://novac2c.cdn.weixin.qq.com/x",
            "https://10.0.0.5/x",
            "https://evil.example/x",
            "https://weixin.qq.com.evil.example/x",
            "https://weixin.qq.com@evil.example/x",
        ] {
            let image = json!({"image_item":{"media":{"full_url":other}}});
            let address = photo(&image).unwrap().address;
            assert_eq!(address, other);
            assert!(download_address(&address, &environment_base()).is_none());
        }
        assert!(photo(&json!({"type":2,"image_item":{}})).is_none());
    }

    #[test]
    fn aes_ecb_and_md5_match_known_vectors() {
        let key: [u8; 16] = unhex("000102030405060708090a0b0c0d0e0f")
            .try_into()
            .unwrap();
        let plain = unhex("00112233445566778899aabbccddeeff");
        let encrypted = aes_ecb(&key, &plain);
        assert_eq!(hex(&encrypted[..16]), "69c4e0d86a7b0430d8cdb78070b4c55a");
        assert_eq!(encrypted.len(), 32);
        assert_eq!(aes_ecb_open(&key, encrypted.clone()).unwrap(), plain);
        for bad in [
            Vec::new(),
            encrypted[..16].to_vec(),
            encrypted[..20].to_vec(),
        ] {
            assert!(aes_ecb_open(&key, bad).is_none());
        }
        assert_eq!(hex(&Md5::digest(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(
            hex(&Md5::digest(b"abc")),
            "900150983cd24fb0d6963f7d28e17f72"
        );
    }

    #[test]
    fn missing_null_and_empty_group_ids_are_private_but_a_real_group_is_not() {
        let mut raw = json!({
            "message_type":1,
            "message_state":2,
            "message_id":"m",
            "from_user_id":"user",
            "create_time_ms":1,
            "item_list":[{"type":1,"text_item":{"text":"hello"}}],
        });
        assert!(update(&raw).is_some());
        raw["group_id"] = Value::Null;
        assert!(update(&raw).is_some());
        raw["group_id"] = "".into();
        assert!(update(&raw).is_some());
        raw["group_id"] = "room".into();
        assert!(update(&raw).is_none());
    }

    fn login_for_test(id: u64) -> Login {
        Login {
            shared: Arc::new(Mutex::new(LoginShared {
                state: Some(LoginState::Wait),
                expires: timestamp() + LOGIN_TIME,
                ..Default::default()
            })),
            notify: Arc::new(Notify::new()),
            task: tokio::spawn(std::future::pending::<()>()),
            id,
        }
    }

    #[tokio::test]
    async fn a_delete_during_confirmation_is_not_overwritten_by_saving_the_login() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(AgentStore::open_at(dir.path()).unwrap());
        let service = AgentService::with_connector(
            store.clone(),
            None,
            Arc::new(|_| Arc::new(|| Box::pin(std::future::pending()))),
        );
        let id = 93;
        {
            let _slot = service.inner.im.wechat.slot.lock().unwrap();
            *service.inner.im.wechat_login.lock().unwrap() = Some(login_for_test(id));
        }

        let blocker = rusqlite::Connection::open(dir.path().join("agent.db")).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        let finish_service = service.clone();
        let finish = tokio::task::spawn_blocking(move || {
            finish_link(
                &finish_service,
                id,
                "UTC",
                "secret".into(),
                "bot".into(),
                "user".into(),
                String::new(),
            )
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if service.inner.im.wechat.slot.try_lock().is_err() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        let delete_service = service.clone();
        let delete =
            tokio::task::spawn_blocking(move || delete_service.im_manage(NAME, "delete", &[]));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(service.inner.im.wechat_login.lock().unwrap().is_some());
        blocker.execute_batch("ROLLBACK").unwrap();

        let finish = finish.await.unwrap().unwrap();
        assert!(matches!(finish, FinishLink::Saved));
        delete.await.unwrap().unwrap();
        assert!(store.im_link(NAME).unwrap().is_none());
        assert!(service.inner.im.wechat_login.lock().unwrap().is_none());
        assert!(service
            .inner
            .im
            .wechat
            .slot
            .lock()
            .unwrap()
            .worker
            .is_none());
    }

    #[test]
    fn a_stale_login_cannot_save_or_start_a_link() {
        let store = Arc::new(AgentStore::in_memory());
        let service = AgentService::with_connector(
            store.clone(),
            None,
            Arc::new(|_| Arc::new(|| Box::pin(std::future::pending()))),
        );
        let result = finish_link(
            &service,
            77,
            "UTC",
            "secret".into(),
            "bot".into(),
            "user".into(),
            String::new(),
        )
        .unwrap();
        assert!(matches!(result, FinishLink::Stale));
        assert!(store.im_link(NAME).unwrap().is_none());
        assert!(service
            .inner
            .im
            .wechat
            .slot
            .lock()
            .unwrap()
            .worker
            .is_none());
    }

    #[test]
    fn redirect_hosts_are_limited_to_the_environment_or_wechat_https_hosts() {
        let environment = "http://127.0.0.1:18080";
        assert_eq!(
            accepted_host("127.0.0.1:18080", environment).as_deref(),
            Some(environment)
        );
        assert_eq!(accepted_host("127.0.0.1:18081", environment), None);
        assert_eq!(
            accepted_host("ilinkai.weixin.qq.com", environment).as_deref(),
            Some("https://ilinkai.weixin.qq.com")
        );
        assert_eq!(accepted_host("evil.example", environment), None);
        assert_eq!(accepted_base("http://weixin.qq.com", environment), None);
        assert_eq!(
            accepted_base("https://user@weixin.qq.com", environment),
            None
        );
    }
}
