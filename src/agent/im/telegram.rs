use super::*;
use reqwest::{multipart, Client, RequestBuilder};

pub(super) const NAME: &str = "telegram";
pub(super) const PICTURE_UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);
// A screen of a running task is soon out of date.
pub(super) const PROGRESS_UPLOAD_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct Telegram {
    client: Client,
    // A request URL contains the secret. Neither this type nor any transport
    // error, response body or update is ever formatted for logs or the API.
    url: String,
    files: String,
}

// The pictures of an album are separate messages and can come in two answers.
const ALBUM_GAP: Duration = Duration::from_millis(700);

impl Telegram {
    pub(super) fn new(_hub: &Hub, token: &str, proxy: &str) -> Result<Self, ApiError> {
        if token.is_empty()
            || token.len() > 256
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b":_-".contains(&b))
        {
            return Err(Failure::Invalid.api());
        }
        let mut base = std::env::var("IVNC_TELEGRAM_API")
            .unwrap_or_else(|_| "https://api.telegram.org".into());
        #[cfg(test)]
        if let Some(local) = _hub.telegram_api.get() {
            base.clone_from(local);
        }
        base.truncate(base.trim_end_matches('/').len());
        let tls = crate::remote::gateway::tls_config().map_err(|_| Failure::Network.api())?;
        let mut builder = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(15))
            .use_preconfigured_tls(tls.as_ref().clone());
        if !proxy.is_empty() {
            let invalid = || ApiError::new("im_proxy", "Invalid proxy address");
            let url = reqwest::Url::parse(proxy).map_err(|_| invalid())?;
            if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
                return Err(invalid());
            }
            builder = builder.proxy(reqwest::Proxy::all(proxy).map_err(|_| invalid())?);
        }
        let client = builder.build().map_err(|_| Failure::Network.api())?;
        Ok(Self {
            client,
            url: format!("{base}/bot{token}"),
            files: format!("{base}/file/bot{token}"),
        })
    }

    fn post(&self, method: &str) -> RequestBuilder {
        self.client.post(format!("{}/{method}", self.url))
    }

    async fn request(request: RequestBuilder) -> Result<Value, Failure> {
        let response = request.send().await.map_err(|_| Failure::Network)?;
        let status = response.status().as_u16();
        let body = response.json::<Value>().await.unwrap_or(Value::Null);
        if status == 200 && body["ok"] == true {
            return Ok(body["result"].clone());
        }
        let Some(code) = (body["ok"] == false)
            .then(|| body["error_code"].as_u64())
            .flatten()
        else {
            return Err(Failure::Network);
        };
        let description = body["description"].as_str().unwrap_or_default();
        Err(match code {
            401 | 404 => Failure::Invalid,
            409 => Failure::InUse,
            429 => Failure::Rate(
                body["parameters"]["retry_after"]
                    .as_u64()
                    .unwrap_or(1)
                    .max(1),
            ),
            400 if description.contains("can't parse entities") => Failure::Markup,
            400 if description.contains("message is not modified") => return Ok(json!(true)),
            400..=499 => Failure::Rejected,
            _ => Failure::Network,
        })
    }

    async fn call(&self, method: &str, body: Value) -> Result<Value, Failure> {
        Self::request(self.post(method).json(&body)).await
    }

    pub(super) async fn identify(&self, remove_webhook: bool) -> Result<(i64, String), ApiError> {
        let me = self.call("getMe", json!({})).await.map_err(Failure::api)?;
        let id = me["id"].as_i64().ok_or_else(|| Failure::Invalid.api())?;
        let name = me["username"]
            .as_str()
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
            .ok_or_else(|| Failure::Invalid.api())?;
        let info = self
            .call("getWebhookInfo", json!({}))
            .await
            .map_err(Failure::api)?;
        if !info["url"].as_str().unwrap_or_default().is_empty() {
            if !remove_webhook {
                return Err(ApiError::new(
                    "im_webhook",
                    "The bot has a webhook. Remove it before connecting.",
                ));
            }
            self.call("deleteWebhook", json!({}))
                .await
                .map_err(Failure::api)?;
        }
        Ok((id, name.into()))
    }

    async fn upload(
        &self,
        chat: i64,
        photos: &[Photo],
        document: bool,
    ) -> Result<Vec<String>, Failure> {
        let kind = if document { "document" } else { "photo" };
        let mut form = multipart::Form::new().text("chat_id", chat.to_string());
        let mut media = Vec::new();
        for (i, photo) in photos.iter().enumerate() {
            let name = if photos.len() == 1 {
                kind.to_owned()
            } else {
                format!("image{i}")
            };
            let file = multipart::Part::bytes(photo.jpeg.clone())
                .file_name(format!("{i}.jpg"))
                .mime_str("image/jpeg")
                .map_err(|_| Failure::Rejected)?;
            form = form.part(name.clone(), file);
            let caption = caption(&photo.caption);
            if photos.len() == 1 {
                form = form.text("caption", caption.to_owned());
            } else {
                media.push(
                    json!({"type":kind,"media":format!("attach://{name}"),"caption":caption}),
                );
            }
        }
        let method = if !media.is_empty() {
            form = form.text("media", Value::Array(media).to_string());
            "sendMediaGroup"
        } else if document {
            "sendDocument"
        } else {
            "sendPhoto"
        };
        let result = Self::request(
            self.post(method)
                .multipart(form)
                .timeout(PICTURE_UPLOAD_TIMEOUT),
        )
        .await?;
        let items = result
            .as_array()
            .map_or(std::slice::from_ref(&result), Vec::as_slice);
        if items.len() != photos.len() {
            return Err(Failure::Unconfirmed);
        }
        items.iter().map(message_id).collect()
    }

    async fn replace(
        &self,
        to: &Destination,
        id: &str,
        photo: &Photo,
        buttons: &[Button],
    ) -> Result<String, Failure> {
        let media =
            json!({"type":"photo","media":"attach://photo","caption":caption(&photo.caption)});
        let file = multipart::Part::bytes(photo.jpeg.clone())
            .file_name("screen.jpg")
            .mime_str("image/jpeg")
            .map_err(|_| Failure::Rejected)?;
        let form = multipart::Form::new()
            .text("chat_id", to.account.clone())
            .text("message_id", id.to_owned())
            .text("media", media.to_string())
            .text("reply_markup", keyboard(buttons).to_string())
            .part("photo", file);
        Self::request(
            self.post("editMessageMedia")
                .multipart(form)
                .timeout(PROGRESS_UPLOAD_TIMEOUT),
        )
        .await?;
        Ok(id.into())
    }
}

fn caption(text: &str) -> &str {
    let mut units = 0;
    for (i, c) in text.char_indices() {
        units += c.len_utf16();
        if units > 1024 {
            return &text[..i];
        }
    }
    text
}

fn message_id(result: &Value) -> Result<String, Failure> {
    result["message_id"]
        .as_u64()
        .filter(|id| *id > 0)
        .map(|id| id.to_string())
        .ok_or(Failure::Unconfirmed)
}

fn photo(message: &Value) -> Option<File> {
    let document = &message["document"];
    let file = if let Some(sizes) = message["photo"].as_array() {
        sizes.iter().max_by_key(|size| {
            size["width"].as_u64().unwrap_or(0) * size["height"].as_u64().unwrap_or(0)
        })?
    } else if message.get("animation").is_none()
        && document["mime_type"]
            .as_str()
            .is_some_and(|mime| mime.starts_with("image/"))
    {
        document
    } else {
        return None;
    };
    Some(File {
        address: file["file_id"].as_str()?.into(),
        key: None,
        size: file["file_size"].as_u64().unwrap_or(0),
    })
}

fn update(raw: &Value) -> Option<(Account, Incoming)> {
    let callback = raw.get("callback_query");
    let envelope = callback.or_else(|| raw.get("message"))?;
    let message = if callback.is_some() {
        &envelope["message"]
    } else {
        envelope
    };
    let from = &envelope["from"];
    let id = from["id"].as_i64()?;
    if id <= 0
        || from["is_bot"] == true
        || message["chat"]["type"] != "private"
        || message["chat"]["id"] != id
    {
        return None;
    }
    let name = ["first_name", "last_name"]
        .iter()
        .filter_map(|key| from[key].as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let name = if name.is_empty() {
        from["username"].as_str().unwrap_or_default().into()
    } else {
        name
    };
    let message_id = message_id(message).ok()?;
    let (key, input) = if let Some(query) = callback {
        let query_id = query["id"].as_str()?;
        (
            format!("c{query_id}"),
            Input::Button {
                query: query_id.into(),
                message: message_id.clone(),
                data: query["data"].as_str().unwrap_or_default().into(),
            },
        )
    } else {
        let input = if photo(message).is_some() {
            Input::Photos {
                text: message["caption"].as_str().unwrap_or_default().into(),
                images: Vec::new(),
                problem: None,
            }
        } else if [
            "photo",
            "document",
            "voice",
            "sticker",
            "video",
            "audio",
            "animation",
            "video_note",
        ]
        .iter()
        .any(|k| message.get(k).is_some())
        {
            Input::Other
        } else {
            message["text"]
                .as_str()
                .map_or(Input::Other, |s| Input::Text(s.into()))
        };
        (message_id, input)
    };
    Some((
        Account {
            id: id.to_string(),
            name,
            language: from["language_code"].as_str().map(str::to_owned),
        },
        Incoming {
            id: key,
            input,
            received: 0,
            sent: message["date"]
                .as_u64()
                .unwrap_or_default()
                .saturating_mul(1000),
            reply: message["reply_to_message"]["message_id"]
                .as_u64()
                .map(|id| id.to_string()),
        },
    ))
}

fn album(raw: &Value) -> Option<&str> {
    raw["message"]["media_group_id"].as_str()
}

fn keyboard(buttons: &[Button]) -> Value {
    let row: Vec<_> = buttons
        .iter()
        .map(|b| json!({"text":b.label,"callback_data":b.data}))
        .collect();
    if row.is_empty() {
        json!({"inline_keyboard":[]})
    } else if buttons.iter().any(|b| b.data.starts_with("choice-")) {
        // Whole answers are too long to stand side by side.
        let rows: Vec<_> = row.into_iter().map(|button| vec![button]).collect();
        json!({"inline_keyboard":rows})
    } else {
        json!({"inline_keyboard":[row]})
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn html(spans: &[Span]) -> String {
    let mut text = String::new();
    for s in spans {
        if s.bold {
            text.push_str("<b>");
        }
        if let Some(url) = &s.link {
            text.push_str(&format!("<a href=\"{}\">", escape(url)));
        }
        text.push_str(&escape(&s.text));
        if s.link.is_some() {
            text.push_str("</a>");
        }
        if s.bold {
            text.push_str("</b>");
        }
    }
    text
}

impl Platform for Telegram {
    async fn start(&self) -> Result<(), Failure> {
        Ok(())
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            update: true,
            buttons: true,
            max_length: 4096,
            any_time: true,
            links_inside_text: true,
            albums: true,
            spacing: 0,
            messages_per_window: 0,
            ordered_ids: true,
            typing_interval: 4000,
        }
    }

    async fn receive(&self, position: &str) -> Result<Batch, Failure> {
        let offset = position.parse::<i64>().unwrap_or(0);
        let mut count = 0;
        // Asking again from the same place confirms nothing, so nothing gets lost.
        let data = loop {
            let data=Self::request(self.post("getUpdates").timeout(Duration::from_secs(45)).json(
                &json!({"offset":offset,"timeout":30,"allowed_updates":["message","callback_query"]})
            )).await?;
            let updates = data.as_array().ok_or(Failure::Network)?;
            let album = (updates.last()).is_some_and(|raw| album(raw).is_some());
            if !album || updates.len() <= count {
                break data;
            }
            count = updates.len();
            tokio::time::sleep(ALBUM_GAP).await;
        };
        let mut batch = Batch {
            position: position.into(),
            context_token: None,
            items: Vec::new(),
            files: Vec::new(),
        };
        let mut albums = std::collections::HashMap::new();
        for raw in data.as_array().ok_or(Failure::Network)? {
            let Some(id) = raw["update_id"].as_i64().filter(|id| *id >= offset) else {
                continue;
            };
            if batch.position.parse::<i64>().unwrap_or(0) < id + 1 {
                batch.position = id.saturating_add(1).to_string();
            }
            let Some((account, incoming)) = update(raw) else {
                continue;
            };
            let Some(file) = photo(&raw["message"]) else {
                batch.items.push((account, incoming));
                continue;
            };
            let first = album(raw).map(|id| (account.id.clone(), id.to_owned()));
            if let Some(&place) = first.as_ref().and_then(|key| albums.get(key)) {
                let (index, files): &mut (usize, Vec<File>) = &mut batch.files[place];
                files.push(file);
                if let (Input::Photos { text, .. }, Input::Photos { text: more, .. }) =
                    (&mut batch.items[*index].1.input, incoming.input)
                {
                    if text.is_empty() {
                        *text = more;
                    }
                }
                continue;
            }
            if let Some(key) = first {
                albums.insert(key, batch.files.len());
            }
            batch.files.push((batch.items.len(), vec![file]));
            batch.items.push((account, incoming));
        }
        Ok(batch)
    }

    async fn photo(&self, file: &File) -> Result<Vec<u8>, Failure> {
        if file.size > MAX_FILE as u64 {
            return Err(Failure::Rejected);
        }
        let info = self
            .call("getFile", json!({"file_id":file.address}))
            .await?;
        let path = info["file_path"]
            .as_str()
            .filter(|path| {
                !path.contains("..")
                    && path
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
            })
            .ok_or(Failure::Rejected)?;
        download(self.client.get(format!("{}/{path}", self.files)), MAX_FILE).await
    }

    async fn text(
        &self,
        to: &Destination,
        _client: &str,
        spans: &[Span],
        buttons: &[Button],
        silent: bool,
    ) -> Result<String, Failure> {
        let chat = to.account.parse::<i64>().map_err(|_| Failure::Rejected)?;
        let mut body = json!({"chat_id":chat,"text":html(spans),"parse_mode":"HTML","disable_notification":silent,
            "link_preview_options":{"is_disabled":true}});
        if !buttons.is_empty() {
            body["reply_markup"] = keyboard(buttons);
        }
        let result = match self.call("sendMessage", body.clone()).await {
            Err(Failure::Markup) => {
                body.as_object_mut().unwrap().remove("parse_mode");
                body["text"] = Value::String(spans.iter().map(|s| s.text.as_str()).collect());
                self.call("sendMessage", body).await?
            }
            other => other?,
        };
        message_id(&result)
    }

    async fn pictures(
        &self,
        to: &Destination,
        _client: &str,
        photos: &[Photo],
    ) -> Result<Vec<String>, Failure> {
        let chat = to.account.parse::<i64>().map_err(|_| Failure::Rejected)?;
        match self.upload(chat, photos, false).await {
            Err(Failure::Rejected | Failure::Markup) => self.upload(chat, photos, true).await,
            other => other,
        }
    }

    async fn edit(
        &self,
        to: &Destination,
        id: &str,
        text: &str,
        buttons: &[Button],
        pictured: bool,
    ) -> Result<(), Failure> {
        let chat = to.account.parse::<i64>().map_err(|_| Failure::Rejected)?;
        let message = id.parse::<i64>().map_err(|_| Failure::Rejected)?;
        let edit = |pictured: bool| {
            let mut body = json!({"chat_id":chat,"message_id":message,
                "reply_markup":keyboard(buttons)});
            if pictured {
                body["caption"] = caption(text).into();
                self.call("editMessageCaption", body)
            } else {
                body["text"] = text.into();
                body["link_preview_options"] = json!({"is_disabled":true});
                self.call("editMessageText", body)
            }
        };
        match edit(pictured).await {
            // A picture may have arrived although its upload was given up.
            Err(Failure::Rejected) => edit(!pictured).await,
            other => other,
        }
        .map(drop)
    }

    async fn progress(
        &self,
        to: &Destination,
        _client: &str,
        edit: Option<&str>,
        photo: &Photo,
        buttons: &[Button],
        give_up: impl Future<Output = ()> + Send,
    ) -> Result<String, Failure> {
        let id = edit.ok_or(Failure::Rejected)?;
        tokio::select! {
            result = self.replace(to, id, photo, buttons) => result,
            _ = give_up => Err(Failure::Abandoned),
        }
    }

    async fn typing(&self, to: &Destination, active: bool) -> Result<(), Failure> {
        if !active {
            return Ok(());
        }
        let chat = to.account.parse::<i64>().map_err(|_| Failure::Rejected)?;
        self.call("sendChatAction", json!({"chat_id":chat,"action":"typing"}))
            .await
            .map(drop)
    }

    async fn callback(&self, query: &str, text: &str) -> Result<(), Failure> {
        self.call(
            "answerCallbackQuery",
            json!({"callback_query_id":query,"text":text}),
        )
        .await
        .map(drop)
    }

    async fn commands(&self) -> Result<(), Failure> {
        for zh in [false, true] {
            let commands: Vec<_> = [
                ("status", "Status", "状态"),
                ("stop", "Stop", "停止"),
                ("continue", "Continue", "继续"),
                ("screen", "Show screen", "看画面"),
                ("new", "New conversation", "新对话"),
                ("help", "Help", "帮助"),
            ]
            .iter()
            .map(|(name, en, cn)| json!({"command":name,"description":if zh {cn}else{en}}))
            .collect();
            let mut body = json!({"commands":commands});
            if zh {
                body["language_code"] = "zh".into();
            }
            self.call("setMyCommands", body).await?;
        }
        Ok(())
    }
}
