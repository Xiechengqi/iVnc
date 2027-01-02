use super::*;
use crate::agent::{
    run::tests::{
        chat_response, factory_connector, mock_server, picture, FakeApps, PortFactory,
        ScriptControls,
    },
    store::parse_patch,
    task::{
        ActivityKind, ActivityView, StepResult, StepView, Target, TaskMachine, TaskPicture,
        TaskSettings,
    },
};
use crate::{apps::app::AppStatus, compositor::agent_seat::ActionResult};
use axum::{
    body::Bytes,
    extract::Path,
    http::{HeaderMap, StatusCode},
    routing::post,
    Json, Router,
};
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicI64, Ordering},
};
use tokio::sync::mpsc;

mod accounts;
mod photos;

const TOKEN: &str = "12245:PRIVATE_bot_token";
const NOW: u64 = 1_798_761_600_000;
pub(super) const CAP: Capabilities = Capabilities {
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
};

fn account() -> Account {
    Account {
        id: "42".into(),
        name: "Alex".into(),
        language: None,
    }
}

fn target() -> Destination {
    Destination {
        account: "42".into(),
        context: String::new(),
        client_prefix: String::new(),
    }
}
pub(super) fn bound() -> Link {
    Link {
        platform: NAME.into(),
        bot_id: "12245".into(),
        bot_name: "test_bot".into(),
        token: TOKEN.into(),
        zone: "Asia/Shanghai".into(),
        state: State::Ok,
        send_schedules: true,
        account: Some(account()),
        ..Default::default()
    }
}
pub(super) fn text(id: i64, s: &str) -> Incoming {
    Incoming {
        id: id.to_string(),
        input: Input::Text(s.into()),
        received: NOW,
        sent: NOW,
        reply: None,
    }
}
fn accept(link: &mut Link, service: &AgentService, input: Incoming) {
    let cap = if link.platform == WECHAT {
        wechat::CAP
    } else {
        CAP
    };
    let sender = link.account.clone().unwrap();
    let offset = link.position.parse::<i64>().unwrap_or(0) + 1;
    let now = input.received;
    link.receive(
        &service.inner.store,
        Batch {
            files: Vec::new(),
            position: offset.to_string(),
            context_token: None,
            items: vec![(sender, input)],
        },
        cap,
        now,
    )
    .unwrap();
    link.drain(service, cap, now).unwrap();
}
// A task asked for in the chat, on a desktop that never answers.
fn started(service: &AgentService, mut link: Link, request: &str) -> (TaskView, Link) {
    let mut input = text(900, request);
    input.received = timestamp();
    input.sent = input.received;
    accept(&mut link, service, input);
    (service.im_task().unwrap(), link)
}
pub(super) fn words(out: &Outgoing) -> String {
    out.parts
        .iter()
        .filter_map(|part| match part {
            Part::Text(spans, _) => Some(spans.iter().map(|s| s.text.as_str()).collect::<String>()),
            _ => None,
        })
        .collect()
}
fn model(store: &AgentStore, url: &str) {
    store
        .save(&parse_patch(&json!({"base_url":url,"model":"test"})).unwrap())
        .unwrap();
}
fn idle(store: Arc<AgentStore>) -> AgentService {
    AgentService::with_connector(
        store,
        None,
        Arc::new(|_| Arc::new(|| Box::pin(std::future::pending()))),
    )
}
pub(super) fn configured() -> AgentService {
    let store = Arc::new(AgentStore::in_memory());
    model(&store, "http://127.0.0.1:1");
    idle(store)
}
pub(super) fn view(id: u64) -> TaskView {
    TaskMachine::for_target(id, TaskSettings::default(), Target::None, true, NOW)
        .view(std::time::Instant::now())
}

async fn eventually<T>(mut f: impl FnMut() -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some(t) = f() {
                return t;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("event was not observed")
}

type Faults = Arc<Mutex<VecDeque<(String, u16, Value)>>>;
type ProxyAuth = Arc<Mutex<Vec<(String, Option<String>)>>>;
type Files = Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>>;
struct Fake {
    url: String,
    updates: mpsc::UnboundedSender<Value>,
    calls: mpsc::UnboundedReceiver<(String, Value)>,
    faults: Faults,
    proxy_auth: ProxyAuth,
    files: Files,
    server: JoinHandle<()>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fake {
    async fn new() -> Self {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (observed, calls) = mpsc::unbounded_channel();
        let (updates, rx) = mpsc::unbounded_channel();
        let inbox = Arc::new(tokio::sync::Mutex::new(rx));
        let faults: Faults = Default::default();
        let script = faults.clone();
        let proxy_auth: ProxyAuth = Default::default();
        let auth_log = proxy_auth.clone();
        let files = Files::default();
        let (known, served) = (files.clone(), files.clone());
        let ids = Arc::new(AtomicI64::new(1000));
        let router = Router::new().route(
            "/{token}/{method}",
            post(
                move |Path((_token, method)): Path<(String, String)>,
                      headers: HeaderMap,
                      bytes: Bytes| {
                    let known = known.clone();
                    let (observed, inbox, script, ids, auth_log) = (
                        observed.clone(),
                        inbox.clone(),
                        script.clone(),
                        ids.clone(),
                        auth_log.clone(),
                    );
                    async move {
                        let body = serde_json::from_slice::<Value>(&bytes).unwrap_or_else(
                            |_| json!({"multipart":String::from_utf8_lossy(&bytes)}),
                        );
                        auth_log.lock().unwrap().push((
                            method.clone(),
                            headers
                                .get(axum::http::header::PROXY_AUTHORIZATION)
                                .and_then(|v| v.to_str().ok().map(str::to_owned)),
                        ));
                        observed.send((method.clone(), body.clone())).ok();
                        let fault = {
                            let mut q = script.lock().unwrap();
                            let hit = q.front().is_some_and(|(name, _, _)| name == &method);
                            hit.then(|| q.pop_front().unwrap())
                        };
                        if let Some((_, code, json)) = fault {
                            if code == 0 {
                                std::future::pending::<()>().await;
                            }
                            return (StatusCode::from_u16(code).unwrap(), Json(json));
                        }
                        let result = match method.as_str() {
                            "getMe" => json!({"id":12245,"username":"test_bot","is_bot":true}),
                            "getWebhookInfo" => json!({"url":""}),
                            "getUpdates" => inbox.lock().await.recv().await.unwrap_or(json!([])),
                            "sendMessage" | "sendPhoto" | "sendDocument" => {
                                json!({"message_id":ids.fetch_add(1,Ordering::SeqCst)})
                            }
                            "getFile" => {
                                let id = body["file_id"].as_str().unwrap();
                                let size = known.lock().unwrap()[id].len();
                                json!({"file_path":format!("photos/{id}"),"file_size":size})
                            }
                            "sendMediaGroup" => json!([{"message_id":31},{"message_id":32}]),
                            _ => json!(true),
                        };
                        (StatusCode::OK, Json(json!({"ok":true,"result":result})))
                    }
                },
            ),
        );
        let router = router.route(
            "/file/{token}/photos/{id}",
            axum::routing::get(move |Path((token, id)): Path<(String, String)>| {
                let served = served.clone();
                async move {
                    assert_eq!(token, format!("bot{TOKEN}"));
                    served.lock().unwrap()[&id].clone()
                }
            }),
        );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Self {
            url,
            updates,
            calls,
            faults,
            proxy_auth,
            files,
            server,
        }
    }

    fn attach(&self, s: &AgentService) {
        s.inner.im.telegram_api.set(self.url.clone()).unwrap();
    }
    fn fault(&self, method: &str, code: u16, body: Value) {
        self.faults
            .lock()
            .unwrap()
            .push_back((method.to_owned(), code, body));
    }
    async fn next(&mut self, method: &str) -> Value {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let (name, value) = self.calls.recv().await.unwrap();
                if name == method {
                    return value;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("did not receive {method}"))
    }
    async fn ringing(&mut self) -> Value {
        loop {
            let v = self.next("sendMessage").await;
            if v["disable_notification"] == false {
                return v;
            }
        }
    }
    fn send(&self, items: Value) {
        self.updates.send(items).unwrap();
    }
}

fn update(n: i64, id: i64, text: &str) -> Value {
    json!({"update_id":n,"message":{"message_id":n,"date":timestamp()/1000,
        "chat":{"id":id,"type":"private"},"from":{"id":id,"first_name":"Alex","is_bot":false},"text":text}})
}

fn pair(link: &Value) -> String {
    format!(
        "/start {}",
        link["pairing_link"]
            .as_str()
            .unwrap()
            .strip_prefix("https://t.me/test_bot?start=")
            .unwrap()
    )
}

#[tokio::test]
async fn private_pairing_webhook_wrong_senders_unsupported_media_and_unlink() {
    let mut fake = Fake::new().await;
    let service = configured();
    fake.attach(&service);
    service.spawn_im();
    let hub = &service.inner.im;
    assert!(hub.telegram.slot.lock().unwrap().worker.is_none());
    assert!(!service.inner.store.has_im_link().unwrap());
    assert_eq!(
        service.im_manage(NAME, "get", &[]).unwrap()["telegram"]["state"],
        "off"
    );
    let mut changes = hub.changes.subscribe();
    for remove in [false, true] {
        fake.fault(
            "getWebhookInfo",
            200,
            json!({"ok":true,"result":{"url":"https://private.invalid/"}}),
        );
        let body = json!({"token":TOKEN,"zone":"UTC","remove_webhook":remove}).to_string();
        let result = service.im_link_telegram(body.as_bytes()).await;
        if !remove {
            assert_eq!(result.unwrap_err().code, "im_webhook");
            continue;
        }
        let data = result.unwrap();
        assert!(!data.to_string().contains(TOKEN));
        assert_eq!(data["state"], "pairing");
        changes.changed().await.unwrap();
        fake.next("deleteWebhook").await;
        let poll = fake.next("getUpdates").await;
        assert_eq!(poll["timeout"], 30);
        assert_eq!(
            poll["allowed_updates"],
            json!(["message", "callback_query"])
        );
        let start = pair(&data);
        let mut group = update(1, 99, &start);
        group["message"]["chat"]["type"] = "group".into();
        let mut bot = update(2, 99, &start);
        bot["message"]["from"]["is_bot"] = true.into();
        fake.send(json!([group,bot,{"update_id":3,"edited_message":update(3,99,&start)["message"]},
            {"update_id":4,"channel_post":{}},update(5,91,"/start wrong"),update(6,99,"private request")]));
        let (method, poll) = fake.calls.recv().await.unwrap();
        assert_eq!(method, "getUpdates");
        assert_eq!(poll["offset"], 7);
        assert!(service.im_task().is_none());
        let fresh = service.im_manage(NAME, "code", &[]).unwrap();
        assert_ne!(start, pair(&fresh));
        fake.send(json!([
            update(7, 91, &start),
            update(8, 42, &pair(&fresh)),
            update(9, 91, &pair(&fresh)),
            update(10, 99, "stranger")
        ]));
        let hello = fake.ringing().await;
        assert_eq!(hello["chat_id"], 42);
        assert!(hello["text"].as_str().unwrap().contains("Connected"));
        for lang in [Value::Null, json!("zh")] {
            let cmd = fake.next("setMyCommands").await;
            assert_eq!(cmd["commands"].as_array().unwrap().len(), 6);
            assert_eq!(cmd["language_code"], lang);
        }
        let data = service.im_manage(NAME, "get", &[]).unwrap();
        let info = &data["telegram"];
        assert_eq!(info["account_name"], "Alex");
        assert_eq!(info["state"], "ok");
        assert!(info.get("pairing_link").is_none());
        assert!(service.im_manage(NAME, "code", &[]).is_err());
        assert!(!info.to_string().contains(TOKEN));
        assert!(service.im_task().is_none());
        let mut media = update(11, 42, "danger");
        media["message"]["photo"] = json!([{}]);
        media["message"]["caption"] = "danger".into();
        fake.send(json!([media, update(12, 9999, "stop")]));
        assert!(fake.ringing().await["text"]
            .as_str()
            .unwrap()
            .contains("text"));
        assert!(service.im_task().is_none());
        service.im_manage(NAME, "test", &[]).unwrap();
        assert!(fake.ringing().await["text"]
            .as_str()
            .unwrap()
            .contains("Test"));
        let data = service
            .im_manage(NAME, "edit", br#"{"send_schedules":false}"#)
            .unwrap();
        assert_eq!(data["send_schedules"], false);
        assert_eq!(data["send_screens"], true);
        let data = service
            .im_manage(NAME, "edit", br#"{"send_screens":false}"#)
            .unwrap();
        assert_eq!(data["send_screens"], false);
        service.im_manage(NAME, "delete", &[]).unwrap();
        assert!(hub.telegram.slot.lock().unwrap().worker.is_none());
        assert!(!service.inner.store.has_im_link().unwrap());
        assert!(service
            .inner
            .store
            .im_outgoing(NAME, true)
            .unwrap()
            .is_none());
    }
}

#[test]
fn pairing_code_lifetime_and_wrong_codes_are_ignored_without_database_writes() {
    let mut link = Link {
        platform: "test".into(),
        token: TOKEN.into(),
        bot_name: "test_bot".into(),
        ..Default::default()
    };
    link.renew(NOW).unwrap();
    let first = link.public(NOW);
    let code = pair(&first);
    assert!(
        URL_SAFE_NO_PAD
            .decode(code.strip_prefix("/start ").unwrap())
            .unwrap()
            .len()
            >= 16
    );
    assert_eq!(first["expires"], NOW + 600_000);
    assert!(!link.accepts(&code, NOW + 600_000));
    assert!(link.public(NOW + 600_000).get("pairing_link").is_none());
    let store = AgentStore::in_memory();
    let now = NOW + 700_000;
    link.renew(now).unwrap();
    for n in 1..=8 {
        link.receive(
            &store,
            Batch {
                files: Vec::new(),
                position: n.to_string(),
                context_token: None,
                items: vec![(
                    Account {
                        id: n.to_string(),
                        name: String::new(),
                        language: None,
                    },
                    text(n, "/start bad"),
                )],
            },
            CAP,
            now,
        )
        .unwrap();
    }
    assert!(store.im_link("test").unwrap().is_none());
    assert!(store.im_outgoing("test", true).unwrap().is_none());
    let start = pair(&link.public(now));
    assert!(link.accepts(&start, now));
    assert!(!link.accepts(&start, now));
}

#[tokio::test]
async fn a_successful_poll_saves_the_recovered_pairing_state() {
    let fake = Fake::new().await;
    let service = configured();
    fake.attach(&service);
    let store = &service.inner.store;
    let mut link = Link {
        platform: NAME.into(),
        token: TOKEN.into(),
        bot_id: "12245".into(),
        bot_name: "test_bot".into(),
        zone: "UTC".into(),
        state: State::InUse,
        ..Default::default()
    };
    link.renew(NOW).unwrap();
    store.im_save(&link, Changes::default(), NOW).unwrap();
    service.spawn_im();
    fake.send(json!([]));
    eventually(|| {
        store
            .im_link(NAME)
            .unwrap()
            .filter(|link| link.state == State::Pairing)
    })
    .await;
    service.im_manage(NAME, "delete", &[]).unwrap();
}

#[tokio::test]
async fn from_chat_without_a_browser_uses_list_then_app_sends_only_the_placed_picture() {
    let mut fake = Fake::new().await;
    let (url,mut requests,model_server)=mock_server(|_,n|{
        let response=match n {
            1=>"switch \"Gallery\"\n",
            2=>"keep 0 0 100 80 \"Painting\"\nkeep 60 0 150 90 \"Unused\"\ndone \"**Blue** [picture 1]\"\n",
            _=>"done \"Next\"\n",
        };
        vec![chat_response(response,1,1)]
    }).await;
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(AgentStore::open_at(dir.path()).unwrap());
    model(&store, &url);
    store
        .im_save(&bound(), Changes::default(), timestamp())
        .unwrap();
    let apps = FakeApps::new();
    apps.add("gallery", "Gallery", AppStatus::Running);
    let controls = ScriptControls::default();
    let mut screen = picture(1);
    screen.width = 160;
    screen.height = 100;
    screen.image_width = 160;
    screen.image_height = 100;
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut bytes)
        .encode_image(&image::RgbImage::new(160, 100))
        .unwrap();
    screen.jpeg = bytes.into();
    controls.pictures.lock().unwrap().push_back(screen);
    let factory = Arc::new(PortFactory::new(controls));
    let service =
        AgentService::with_connector(store.clone(), Some(apps), factory_connector(&factory));
    fake.attach(&service);
    service.spawn_im();
    fake.send(json!([
        update(1, 42, "Show art"),
        update(1, 42, "Show art")
    ]));
    let first = fake.ringing().await;
    assert!(
        first["text"].as_str().unwrap().contains("<b>Blue</b>"),
        "{first}"
    );
    let photo = fake.next("sendPhoto").await;
    assert!(photo["multipart"].as_str().unwrap().contains("Painting"));
    assert!(!photo["multipart"]
        .as_str()
        .unwrap()
        .contains("Picture 1 · "));
    assert!(!photo["multipart"].as_str().unwrap().contains("Unused"));
    let request = requests.recv().await.unwrap().json().to_string();
    assert!(request.contains("Show art") && request.contains("Gallery"));
    assert!(!request.contains("telegram"));
    let view = service.im_task().unwrap();
    assert_eq!(view.im.as_deref(), Some(NAME));
    assert!(!view.unattended());
    assert_eq!(view.request, "Show art");
    let (list, _) = service.conversations().unwrap();
    assert_eq!(serde_json::to_value(list).unwrap()[0]["im"], NAME);
    fake.send(json!([update(3, 42, "/screen")]));
    let asked = fake.next("sendPhoto").await["multipart"].to_string();
    assert!(
        asked.contains("Done · ") && asked.contains("Switch to Gallery"),
        "{asked}"
    );
    // Exercise the same saved crop with an inline placement. The sender
    // reloads the original picture after the text part has been discarded.
    let mut inline = view.clone();
    inline.summary = Some("See .".into());
    inline.placements = vec![(4, 1)];
    {
        let _slot = service.inner.im.telegram.slot.lock().unwrap();
        let link = store.im_link(NAME).unwrap().unwrap();
        store
            .im_save(
                &link,
                Changes {
                    enqueue: vec![answer::result(&inline, "", CAP)],
                    ..Default::default()
                },
                timestamp(),
            )
            .unwrap();
    }
    service.inner.im.wake.send_replace(());
    assert_eq!(fake.ringing().await["text"], "See picture 1.");
    let photo = fake.next("sendPhoto").await;
    assert!(photo["multipart"]
        .as_str()
        .unwrap()
        .contains("Picture 1 · Painting"));
    service.im_manage(NAME, "delete", &[]).unwrap();
    assert_eq!(service.history(None).unwrap().len(), 1);
    model_server.abort();
}

#[tokio::test]
async fn recovery_after_inbox_and_start_duplicate_and_restarted_pause() {
    let dir = tempfile::tempdir().unwrap();
    let open = || Arc::new(AgentStore::open_at(dir.path()).unwrap());
    {
        let store = open();
        model(&store, "http://127.0.0.1:1");
        let mut link = bound();
        link.receive(
            &store,
            Batch {
                files: Vec::new(),
                position: "19".into(),
                context_token: None,
                items: vec![(account(), text(18, "only once"))],
            },
            CAP,
            NOW,
        )
        .unwrap();
    }
    let id = {
        let store = open();
        let service = idle(store.clone());
        let mut link = store.im_link(NAME).unwrap().unwrap();
        assert_eq!(link.position, "19");
        assert_eq!(store.im_incoming(NAME).unwrap().unwrap().id, "18");
        link.drain(&service, CAP, NOW).unwrap();
        let v = service.im_task().unwrap();
        assert_eq!(v.request, "only once");
        assert!(store.im_incoming(NAME).unwrap().is_none());
        assert!(store.im_link(NAME).unwrap().unwrap().waiting.is_none());
        v.id
    };
    let store = open();
    let service = idle(store.clone());
    let mut link = store.im_link(NAME).unwrap().unwrap();
    accept(&mut link, &service, text(18, "only once"));
    let v = service.im_task().unwrap();
    assert_eq!(v.id, id);
    assert_eq!(v.reason, Some(PauseReason::Restarted));
    assert_eq!(v.im.as_deref(), Some(NAME));
    assert!(v.corrections.is_empty());
    let records = store.tasks(false, None).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].zone.as_deref(), Some("Asia/Shanghai"));
    link.reconcile(&service, CAP, NOW, true).unwrap();
    assert!(words(&store.im_outgoing(NAME, true).unwrap().unwrap()).contains("restarted"));
    assert!(!std::fs::read(dir.path().join("agent.db"))
        .unwrap()
        .windows(TOKEN.len())
        .any(|s| s == TOKEN.as_bytes()));
}

fn take_reply(service: &AgentService, link: &Link) -> String {
    let store = &service.inner.store;
    let mut out = store.im_outgoing(&link.platform, true).unwrap().unwrap();
    let reply = words(&out);
    out.state = Delivery::Sent;
    out.parts.clear();
    store
        .im_save(
            link,
            Changes {
                delivery: Some(&out),
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    reply
}

async fn chat_task(second: &'static str) -> (AgentService, JoinHandle<()>) {
    let (url, _, server) = mock_server(move |_, n| {
        let response = match n {
            1 => "switch \"Mail\"\n",
            2 => second,
            _ if second == "invalid\n" => second,
            _ => "done \"Result\"\n",
        };
        vec![chat_response(response, 1, 1)]
    })
    .await;
    let store = Arc::new(AgentStore::in_memory());
    model(&store, &url);
    let apps = FakeApps::new();
    apps.add("mail", "Mail", AppStatus::Running);
    let port = Arc::new(PortFactory::new(ScriptControls::default()));
    (
        AgentService::with_connector(store, Some(apps), factory_connector(&port)),
        server,
    )
}

#[tokio::test]
async fn new_ends_a_stuck_task_once_and_the_next_request_starts_fresh() {
    for (mut link, cap) in [(bound(), CAP), (wechat_bound(), wechat::CAP)] {
        let (service, server) = chat_task("invalid\n").await;
        let store = &service.inner.store;
        accept(&mut link, &service, text(1, "查天气"));
        let old = eventually(|| {
            service
                .im_task()
                .filter(|v| v.reason == Some(PauseReason::Stuck))
        })
        .await;
        link.reconcile(&service, cap, NOW, true).unwrap();
        assert!(take_reply(&service, &link).contains("操作连续没有进展"));
        accept(&mut link, &service, text(2, "新对话"));
        accept(&mut link, &service, text(2, "新对话"));
        accept(&mut link, &service, text(3, "查邮件"));
        eventually(|| (!service.inner.im.awaiting_checkpoint(&link.platform)).then_some(())).await;
        let mut link = store.im_link(&link.platform).unwrap().unwrap();
        link.reconcile(&service, cap, NOW, true).unwrap();
        link.drain(&service, cap, NOW).unwrap();
        let ended = service.history(Some(old.id)).unwrap().pop().unwrap();
        assert_eq!(ended.state, TaskState::Stopped);
        assert!(ended.corrections.is_empty());
        let new = service.im_task().unwrap();
        assert_eq!(new.request, "查邮件");
        assert_ne!(new.conversation, old.conversation);
        assert_eq!(new.conversation, new.id);
        assert!(link.left.is_none());
        assert_eq!(
            take_reply(&service, &link),
            "前面停下的事已结束。下一条将开始新对话。"
        );
        assert!(store.im_outgoing(&link.platform, true).unwrap().is_none());
        assert!(store.im_incoming(&link.platform).unwrap().is_none());
        server.abort();
    }
}

#[tokio::test]
async fn new_leaves_a_running_task_delivers_its_result_and_starts_the_queue() {
    for (mut link, cap) in [(bound(), CAP), (wechat_bound(), wechat::CAP)] {
        let (service, server) = chat_task("done \"Result\"\n").await;
        let store = &service.inner.store;
        accept(&mut link, &service, text(1, "check mail"));
        let old = service.im_task().unwrap();
        for id in [2, 2, 3] {
            accept(&mut link, &service, text(id, "/new"));
        }
        for _ in 0..2 {
            assert_eq!(
                take_reply(&service, &link),
                "The current task will go on. Your next request starts a new conversation."
            );
        }
        let mut link = store.im_link(&link.platform).unwrap().unwrap();
        assert!(link.is_left(&old));
        assert_eq!(link.current(NOW), None);
        accept(&mut link, &service, text(4, "cancel this"));
        assert_eq!(
            take_reply(&service, &link),
            "Another task is running. Your request is queued."
        );
        accept(&mut link, &service, text(5, "stop"));
        assert_eq!(take_reply(&service, &link), "Waiting request cancelled.");
        assert!(link.waiting.is_none());
        for id in [6, 6, 7] {
            accept(
                &mut link,
                &service,
                text(id, if id == 6 { "next" } else { "details" }),
            );
        }
        assert_eq!(link.waiting.as_ref().unwrap().conversation, None);
        assert!(take_reply(&service, &link).contains("queued"));
        let done = eventually(|| service.im_task().filter(|v| v.state == TaskState::Done)).await;
        assert_eq!(done.id, old.id);
        assert!(done.corrections.is_empty());
        link.reconcile(&service, cap, NOW, true).unwrap();
        assert_eq!(take_reply(&service, &link), "Result");
        assert!(link.left.is_none());
        link.drain(&service, cap, NOW).unwrap();
        let new = service.im_task().unwrap();
        assert_eq!(new.request, "next\ndetails");
        assert_ne!(new.conversation, old.conversation);
        assert_eq!(new.conversation, new.id);
        assert!(store.im_outgoing(&link.platform, true).unwrap().is_none());
        server.abort();
    }
}

#[tokio::test]
async fn a_left_task_that_pauses_after_queueing_explains_stop_once_even_across_restart() {
    for (mut link, cap) in [(bound(), CAP), (wechat_bound(), wechat::CAP)] {
        let dir = tempfile::tempdir().unwrap();
        let open = || Arc::new(AgentStore::open_at(dir.path()).unwrap());
        let task = {
            let store = open();
            model(&store, "http://127.0.0.1:1");
            let service = idle(store.clone());
            accept(&mut link, &service, text(1, "work"));
            let task = service.im_task().unwrap();
            accept(&mut link, &service, text(2, "新对话"));
            assert_eq!(
                take_reply(&service, &link),
                "正在做的事会继续做完。下一条将开始新对话。"
            );
            accept(&mut link, &service, text(3, "下一件"));
            assert_eq!(take_reply(&service, &link), "前面还有一件事在做，已排队。");
            task
        };
        let store = open();
        let service = idle(store.clone());
        let mut link = store.im_link(&link.platform).unwrap().unwrap();
        assert!(link.is_left(&task));
        assert_eq!(
            service.im_task().unwrap().reason,
            Some(PauseReason::Restarted)
        );
        link.reconcile(&service, cap, NOW, true).unwrap();
        assert_eq!(
            take_reply(&service, &link),
            "前面的事停住了。回复“继续”接着做，回复“停止”结束它；这句已排队。"
        );
        let mut link = store.im_link(&link.platform).unwrap().unwrap();
        link.reconcile(&service, cap, NOW, true).unwrap();
        accept(&mut link, &service, text(4, "补充"));
        assert!(store.im_outgoing(&link.platform, true).unwrap().is_none());
        accept(&mut link, &service, text(5, "停止"));
        eventually(|| (!service.inner.im.awaiting_checkpoint(&link.platform)).then_some(())).await;
        link.reconcile(&service, cap, NOW, true).unwrap();
        link.drain(&service, cap, NOW).unwrap();
        assert_eq!(take_reply(&service, &link), "Stopped.");
        let new = service.im_task().unwrap();
        assert_ne!(new.conversation, task.conversation);
        assert_eq!(new.request, "下一件\n补充");
        assert!(link.waiting.is_none() && link.left.is_none());
    }
}

#[tokio::test]
async fn a_left_question_accepts_only_a_quote_and_stop_cancels_the_queue() {
    for (mut link, cap) in [(bound(), CAP), (wechat_bound(), wechat::CAP)] {
        let (service, server) = chat_task("ask \"Where?\"\n").await;
        accept(&mut link, &service, text(1, "ask"));
        accept(&mut link, &service, text(2, "new"));
        take_reply(&service, &link);
        let question = eventually(|| service.im_task().filter(|v| v.question.is_some())).await;
        assert!(words(&link.view(&question, cap, &[], NOW).unwrap()).contains("Where?"));
        link.prompt = Some((question.id, Some("71".into()), NOW));
        let mut wrong = text(3, "新的要求");
        wrong.reply = Some("70".into());
        accept(&mut link, &service, wrong);
        assert_eq!(
            take_reply(&service, &link),
            "前面的任务在等你回答，回复（引用）那条消息就能接着做。这句已排队。"
        );
        accept(&mut link, &service, text(4, "停止"));
        assert_eq!(take_reply(&service, &link), "已取消排队。");
        assert_eq!(service.im_task().unwrap().state, TaskState::Paused);
        accept(&mut link, &service, text(5, "new request"));
        assert!(take_reply(&service, &link).contains("waiting for your answer"));
        let mut reply = text(6, "here");
        reply.reply = Some("71".into());
        accept(&mut link, &service, reply);
        let done = eventually(|| service.im_task().filter(|v| v.state == TaskState::Done)).await;
        assert_eq!(done.corrections, ["here"]);
        assert_eq!(link.waiting.as_ref().unwrap().text, "new request");
        server.abort();
    }
}

#[test]
fn new_preserves_controls_and_does_not_let_a_quiet_result_promote_the_old_conversation() {
    use crate::agent::schedule::{Rule, Run};
    let store = AgentStore::in_memory();
    for (mut link, cap) in [(bound(), CAP), (wechat_bound(), wechat::CAP)] {
        let mut v = view(5);
        v.request = "work".into();
        v.state = TaskState::Running;
        v.schedule = Some(Run {
            id: "daily".into(),
            rule: Rule::Daily {
                time: "08:00".into(),
                weekdays: vec![1],
            },
        });
        v.picture = Some(TaskPicture {
            number: 1,
            jpeg: vec![1].into(),
            native: None,
            private: false,
            mark: None,
        });
        link.conversation = Some(v.conversation);
        link.last_message = Some(NOW);
        link.route(&store, Some(&v), &mut text(1, "new"), cap)
            .unwrap();
        let route = |link: &mut Link, incoming: &mut Incoming| {
            link.route(&store, Some(&v), incoming, cap).unwrap()
        };
        assert!(words(&route(&mut link, &mut text(2, "status"))[0]).contains("Working"));
        assert!(matches!(
            route(&mut link, &mut text(3, "screen"))[0].parts[0],
            Part::Screen
        ));
        for (word, resume) in [("stop", false), ("continue", true)] {
            let mut input = text(4, word);
            route(&mut link, &mut input);
            let Input::Control { task, action, .. } = input.input else {
                panic!()
            };
            assert_eq!(task, v.id);
            assert_eq!(matches!(action, Action::Continue(None)), resume);
        }
        if cap.buttons {
            link.progress = Some(Progress {
                task: v.id,
                message: "31".into(),
                edited: NOW,
                digest: digest(""),
                ..Default::default()
            });
            let mut stop = text(5, "");
            stop.input = Input::Button {
                query: "q".into(),
                message: "31".into(),
                data: "stop:5".into(),
            };
            route(&mut link, &mut stop);
            assert!(matches!(
                stop.input,
                Input::Control {
                    task: 5,
                    action: Action::Stop,
                    ..
                }
            ));
        }
        let later = NOW + HOUR;
        v.state = TaskState::Done;
        v.ended_at = Some(later);
        v.summary = Some("Result".into());
        assert!(words(&link.view(&v, cap, &[], later).unwrap()).contains("Result"));
        assert!(link.left.is_none() && link.conversation.is_none());
        link.route(&store, Some(&v), &mut text(6, "next"), cap)
            .unwrap();
        assert_eq!(link.waiting.unwrap().conversation, None);
    }
}

#[test]
fn new_ignores_unrelated_tasks_including_a_notified_schedule_and_an_assistant() {
    use crate::agent::{
        schedule::{Rule, Run},
        task::TaskAssistant,
    };
    let store = AgentStore::in_memory();
    for (link, cap) in [(bound(), CAP), (wechat_bound(), wechat::CAP)] {
        for source in ["web", "assistant", "schedule", "other chat"] {
            let mut link = link.clone();
            let mut v = view(42);
            v.state = TaskState::Paused;
            v.reason = Some(PauseReason::Question);
            v.question = Some("Where?".into());
            match source {
                "assistant" => {
                    link.conversation = Some(v.conversation);
                    link.last_message = Some(NOW);
                    v.assistant = Some(TaskAssistant {
                        id: "private".into(),
                        name: "other".into(),
                        request_id: None,
                    });
                }
                "schedule" => {
                    v.schedule = Some(Run {
                        id: "daily".into(),
                        rule: Rule::Daily {
                            time: "08:00".into(),
                            weekdays: vec![1],
                        },
                    });
                    link.pause = Some((v.id, v.reason, v.revision));
                    link.prompt = Some((v.id, Some("3".into()), NOW - 1));
                }
                "other chat" => v.im = Some(if cap.buttons { WECHAT } else { NAME }.into()),
                _ => {}
            }
            let mut input = text(4, "/new");
            let replies = link.route(&store, Some(&v), &mut input, cap).unwrap();
            assert!(matches!(input.input, Input::Text(_)));
            assert_eq!(
                words(&replies[0]),
                "Your next request starts a new conversation."
            );
            assert!(link.left.is_none());
        }
    }
}

#[test]
fn a_left_permission_prompt_accepts_its_buttons_but_does_not_take_unquoted_yes() {
    let store = AgentStore::in_memory();
    let mut link = bound();
    let mut v = view(9);
    v.im = Some(NAME.into());
    v.state = TaskState::Running;
    link.route(&store, Some(&v), &mut text(1, "new"), CAP)
        .unwrap();
    v.state = TaskState::Paused;
    v.reason = Some(PauseReason::Question);
    v.question = Some("Proceed?".into());
    v.permission_click = Some("Send".into());
    let prompt = link.view(&v, CAP, &[], NOW).unwrap();
    link.prompt = Some((9, Some("71".into()), NOW));
    link.route(&store, Some(&v), &mut text(2, "yes"), CAP)
        .unwrap();
    let Part::Text(_, buttons) = &prompt.parts[0] else {
        panic!()
    };
    assert_eq!(buttons.len(), 2);
    for button in buttons {
        let mut input = text(3, "");
        input.input = Input::Button {
            query: "q".into(),
            message: "71".into(),
            data: button.data.clone(),
        };
        link.route(&store, Some(&v), &mut input, CAP).unwrap();
        assert!(
            matches!(input.input, Input::Control { task: 9, action: Action::Continue(Some(value)), .. } if value == button.label)
        );
    }
    assert_eq!(link.waiting.unwrap().text, "yes");
}

#[tokio::test]
async fn replaying_a_new_stop_cannot_stop_a_newer_task_or_send_another_reply() {
    let service = configured();
    let store = &service.inner.store;
    let mut link = bound();
    let old = service
        .start("first".into(), Some(&json!({"desktop":true})), None)
        .unwrap();
    link.conversation = Some(old.conversation);
    link.last_message = Some(NOW);
    service.pause().unwrap();
    eventually(|| service.im_task().filter(|v| v.state == TaskState::Paused)).await;
    // Crash after routing. The task ends separately before the receipt is saved.
    let mut input = text(1, "new");
    let enqueue = link.handle(&service, &mut input, CAP).unwrap();
    store
        .im_save(
            &link,
            Changes {
                received: vec![input],
                enqueue,
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    assert!(store.im_link(NAME).unwrap().unwrap().is_left(&old));
    service.stop().unwrap();
    eventually(|| service.im_task().filter(|v| v.state == TaskState::Stopped)).await;
    let newer = service
        .start("second".into(), Some(&json!({"desktop":true})), None)
        .unwrap();
    let mut link = store.im_link(NAME).unwrap().unwrap();
    link.reconcile(&service, CAP, NOW, true).unwrap();
    link.drain(&service, CAP, NOW).unwrap();
    assert!(store.im_incoming(NAME).unwrap().is_none());
    assert_eq!(
        take_reply(&service, &link),
        "The paused task has ended. Your next request starts a new conversation."
    );
    assert!(store.im_outgoing(NAME, true).unwrap().is_none());
    assert_eq!(service.im_task().unwrap().id, newer.id);
    assert_eq!(service.im_task().unwrap().state, TaskState::Running);
    assert!(link.left.is_none() && link.conversation.is_none());
}

#[tokio::test]
async fn old_messages_only_hold_the_latest_text_and_commands_are_whole_words() {
    let service = configured();
    let mut link = bound();
    for (n, request) in [(1, "earlier"), (2, "查天气")] {
        let mut input = text(n, request);
        input.sent -= 2 * HOUR;
        accept(&mut link, &service, input);
        assert!(service.im_task().is_none());
        assert_eq!(link.held.as_deref(), Some(request));
    }
    accept(&mut link, &service, text(3, " /CoNTinue "));
    assert_eq!(service.im_task().unwrap().request, "查天气");
    assert!(link.held.is_none());
    assert_eq!(command("/停止"), Some(Command::Stop));
    assert_eq!(command(" Stop tomorrow "), None);
    assert_eq!(command("新对话"), Some(Command::New));
    let service = configured();
    let mut link = bound();
    accept(&mut link, &service, text(1, "继续"));
    assert!(service.im_task().is_none());
    assert_eq!(
        words(
            &service
                .inner
                .store
                .im_outgoing(NAME, true)
                .unwrap()
                .unwrap()
        ),
        "没有可以继续的任务。"
    );
}

#[test]
fn confirmed_correction_survives_a_crash_before_the_runner_receives_it() {
    let dir = tempfile::tempdir().unwrap();
    let open = || Arc::new(AgentStore::open_at(dir.path()).unwrap());
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    let task = runtime().block_on(async {
        let store = open();
        model(&store, "http://127.0.0.1:1");
        let service = idle(store.clone());
        let task = service
            .start("web".into(), Some(&json!({"desktop":true})), None)
            .unwrap();
        let mut link = bound();
        link.conversation = Some(task.conversation);
        link.last_message = Some(NOW);
        let mut old = text(1, "correction");
        old.sent -= 2 * HOUR;
        accept(&mut link, &service, old);
        accept(&mut link, &service, text(2, "continue"));
        // No yield to the runner. The resolved text is still in the inbox.
        assert!(service.inner.im.awaiting_checkpoint(NAME));
        assert!(store.im_link(NAME).unwrap().unwrap().held.is_none());
        assert!(matches!(store.im_incoming(NAME).unwrap().unwrap().input,
            Input::Control { task: id, action: Action::Continue(Some(value)), .. }
            if id == task.id && value == "correction"));
        task.id
    });
    runtime().block_on(async {
        let store = open();
        let service = idle(store.clone());
        let mut link = store.im_link(NAME).unwrap().unwrap();
        link.drain(&service, CAP, NOW).unwrap();
        eventually(|| (!service.inner.im.awaiting_checkpoint(NAME)).then_some(())).await;
        assert!(store.im_incoming(NAME).unwrap().is_none());
    });
    runtime().block_on(async {
        let store = open();
        let service = idle(store.clone());
        let mut link = store.im_link(NAME).unwrap().unwrap();
        accept(&mut link, &service, text(2, "continue"));
        let v = service.im_task().unwrap();
        assert_eq!(v.id, task);
        assert_eq!(v.reason, Some(PauseReason::Restarted));
        assert_eq!(v.corrections, ["correction"]);
    });
}

#[tokio::test]
async fn waiting_merges_once_survives_restart_and_stop_never_crosses_task_ids() {
    let service = configured();
    let other = service
        .start("web".into(), Some(&json!({"desktop":true})), None)
        .unwrap();
    let mut link = bound();
    accept(&mut link, &service, text(1, "first"));
    accept(&mut link, &service, text(2, "second"));
    let store = &service.inner.store;
    let mut link = store.im_link(NAME).unwrap().unwrap();
    assert_eq!(link.waiting.as_ref().unwrap().text, "first\nsecond");
    assert!(words(&store.im_outgoing(NAME, true).unwrap().unwrap()).contains("queued"));
    accept(&mut link, &service, text(3, "/STOP"));
    assert!(link.waiting.is_none());
    accept(&mut link, &service, text(4, "停止"));
    assert_eq!(service.im_task().unwrap().id, other.id);
    let receipt = || service.inner.im.receipt(NAME, &text(9, "stop"));
    assert!(service.im_stop(other.id + 1, receipt()).is_err());
    assert!(service
        .continue_checked(Some((other.id + 1, receipt())), Some("hazard".into()), None)
        .is_err());
    accept(&mut link, &service, text(5, "start after"));
    accept(&mut link, &service, text(6, "restart"));
    let store = store.clone();
    store.tasks(false, None).unwrap();
    drop(service);
    let restored = idle(store.clone());
    let fake = Fake::new().await;
    fake.attach(&restored);
    restored.spawn_im();
    let page = restored.im_task().unwrap();
    assert_eq!(page.id, other.id);
    assert!(page.corrections.is_empty());
    restored.stop().unwrap();
    let chat = eventually(|| restored.im_task().filter(|v| v.id != page.id)).await;
    assert_eq!(chat.request, "start after\nrestart");
    assert!(store.im_link(NAME).unwrap().unwrap().waiting.is_none());
    restored.im_manage(NAME, "delete", &[]).unwrap();
    assert_eq!(restored.im_task().unwrap().id, chat.id);
}

#[tokio::test]
async fn live_corrections_pause_continue_old_buttons_and_stop_target_the_right_task() {
    let mut fake = Fake::new().await;
    let service = configured();
    let (v, link) = started(&service, bound(), "web");
    let store = &service.inner.store;
    store
        .im_save(&link, Changes::default(), timestamp())
        .unwrap();
    fake.attach(&service);
    service.spawn_im();
    let initial = fake.next("sendMessage").await;
    assert_eq!(initial["disable_notification"], true);
    let stop = initial["reply_markup"]["inline_keyboard"][0][0]["callback_data"].clone();
    assert_eq!(stop, format!("stop:{}", v.id));
    assert_eq!(fake.next("sendChatAction").await["action"], "typing");
    fake.send(json!([update(1, 42, "change this")]));
    eventually(|| {
        service
            .im_task()
            .filter(|v| v.corrections == ["change this"])
    })
    .await;
    let callback = |n, id, data: Value| {
        json!({"update_id":n,"callback_query":{
            "from":{"id":id,"is_bot":false},"id":format!("q{n}"),"data":data,
            "message":{"message_id":1000,"chat":{"type":"private","id":id}}
        }})
    };
    fake.send(json!([
        callback(2, 33, stop.clone()),
        callback(3, 42, json!("stop:99999"))
    ]));
    let old = fake.next("answerCallbackQuery").await;
    assert_eq!(old["callback_query_id"], "q3");
    assert_eq!(old["text"], "This task has ended.");
    assert_eq!(service.im_task().unwrap().state, TaskState::Running);
    service.pause().unwrap();
    assert!(fake.ringing().await["text"]
        .as_str()
        .unwrap()
        .contains("continue"));
    fake.send(json!([update(4, 42, "继续")]));
    eventually(|| service.im_task().filter(|v| v.state == TaskState::Running)).await;
    fake.send(json!([update(5, 42, "stop")]));
    eventually(|| service.im_task().filter(|v| v.state == TaskState::Stopped)).await;
    assert_eq!(fake.ringing().await["text"], "Stopped.");
    service.im_manage(NAME, "delete", &[]).unwrap();
}

#[test]
fn scheduled_prompt_rules_and_result_priority_exclude_other_web_and_mcp_tasks() {
    use crate::agent::{
        engine::EngineErrorKind,
        schedule::{Rule, Run},
        task::{TaskAssistant, TaskError},
    };
    let mut link = bound();
    link.last_message = Some(NOW);
    link.conversation = Some(23);
    let mut v = view(42);
    v.request = "查天气".into();
    v.state = TaskState::Paused;
    v.reason = Some(PauseReason::Question);
    v.question = Some("哪里？".into());
    assert!(link.view(&v, CAP, &[], NOW).is_none());
    v.assistant = Some(TaskAssistant {
        id: "private".into(),
        name: "Private".into(),
        request_id: None,
    });
    v.conversation = 23;
    assert!(link.view(&v, CAP, &[], NOW).is_none());
    v.assistant = None;
    v.conversation = 42;
    v.schedule = Some(Run {
        id: "daily".into(),
        rule: Rule::Daily {
            time: "08:00".into(),
            weekdays: vec![1],
        },
    });
    link.send_schedules = false;
    assert!(link.view(&v, CAP, &[], NOW).is_none());
    link.send_schedules = true;
    v.permission_click = Some("确认".into());
    let prompt = link.view(&v, CAP, &[], NOW).unwrap();
    assert!(words(&prompt).contains("查天气\n哪里？"));
    assert!(matches!(prompt.parts.last(),Some(Part::Text(_,keys)) if keys.len()==2));
    assert!(link.view(&v, CAP, &[], NOW).is_none());
    link.prompt = Some((42, Some("71".into()), NOW));
    let mut message = text(72, "answer");
    assert!(!link.addressed(&v, &message, CAP));
    message.reply = Some("71".into());
    assert!(link.addressed(&v, &message, CAP));
    link.conversation = None;
    assert!(!link.addressed(&v, &text(70, "before"), CAP));
    assert!(link.addressed(&v, &text(72, "after"), CAP));
    v.question = None;
    v.reason = Some(PauseReason::Takeover);
    assert!(words(&link.view(&v, CAP, &[], NOW).unwrap()).contains("接手"));
    v.reason = Some(PauseReason::Error);
    v.error = Some(TaskError::Model {
        kind: EngineErrorKind::Auth,
        status: Some(401),
    });
    v.detail = Some(format!("https://{TOKEN}"));
    let error = words(&link.view(&v, CAP, &[], NOW).unwrap());
    assert!(error.contains("密钥") && !error.contains(TOKEN));
    v.state = TaskState::Running;
    v.tidying = true;
    v.summary = Some("晴".into());
    link.conversation = Some(23);
    let mut quiet = link.clone();
    assert!(words(&link.view(&v, CAP, &[], NOW + 1).unwrap()).contains("晴"));
    assert_eq!(link.conversation, Some(23));
    quiet.view(&v, CAP, &[], NOW + HOUR / 2).unwrap();
    assert_eq!(quiet.current(NOW + HOUR / 2), Some(42));
    v.tidying = false;
    v.state = TaskState::Done;
    v.ended_at = Some(NOW + HOUR);
    assert!(link.view(&v, CAP, &[], NOW + HOUR).is_none());
    assert!(quiet.view(&v, CAP, &[], NOW + HOUR).is_none());
}

#[tokio::test]
async fn question_reply_and_lost_final_view_are_recovered_once_from_history() {
    let (url, _requests, server) = mock_server(|_, n| {
        vec![chat_response(
            match n {
                1 => "switch \"Mail\"\n",
                2 => "ask \"Where?\"\n",
                _ => "done \"Arrived\"\n",
            },
            1,
            1,
        )]
    })
    .await;
    let store = Arc::new(AgentStore::in_memory());
    model(&store, &url);
    let apps = FakeApps::new();
    apps.add("mail", "Mail", AppStatus::Running);
    let port = Arc::new(PortFactory::new(ScriptControls::default()));
    let service = AgentService::with_connector(store.clone(), Some(apps), factory_connector(&port));
    let mut link = bound();
    accept(&mut link, &service, text(1, "Plan"));
    let task = eventually(|| service.im_task().filter(|v| v.question.is_some())).await;
    let question = link.view(&task, CAP, &[], NOW).unwrap();
    assert_eq!(words(&question), "Where?");
    accept(&mut link, &service, text(2, "here"));
    let done = eventually(|| service.im_task().filter(|v| v.state == TaskState::Done)).await;
    assert_eq!(done.corrections, ["here"]);
    // The browser replaces the watch value before the hub observes Done.
    service
        .start("other".into(), Some(&json!({"desktop":true})), None)
        .unwrap();
    let mut link = store.im_link(NAME).unwrap().unwrap();
    link.reconcile(&service, CAP, NOW, true).unwrap();
    let mut answer = store.im_outgoing(NAME, true).unwrap().unwrap();
    assert_eq!(answer.task, task.id);
    assert_eq!(words(&answer), "Arrived");
    answer.state = Delivery::Sent;
    answer.parts.clear();
    answer.messages.push("555".into());
    store
        .im_save(
            &link,
            Changes {
                delivery: Some(&answer),
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    let mut link = store.im_link(NAME).unwrap().unwrap();
    link.reconcile(&service, CAP, NOW, true).unwrap();
    assert!(store.im_outgoing(NAME, true).unwrap().is_none());
    assert_eq!(
        store.im_reply(NAME, "555", NOW).unwrap(),
        Some(task.conversation)
    );
    server.abort();
}

#[tokio::test]
async fn html_tables_nested_links_emoji_boundaries_and_plain_fallback() {
    let mut fake = Fake::new().await;
    let service = configured();
    fake.attach(&service);
    let bot = Telegram::new(&service.inner.im, TOKEN, "").unwrap();
    let mut v = view(1);
    v.summary =
        Some("# **A & <B>**\n- **[go](link 1)**\n|Size|Cost|\n|:---|---:|\n|M|4|\n|L|5|".into());
    v.links
        .numbered
        .insert(1, "https://example.test/x?a=1&b=2".into());
    let parts = answer::result(&v, "", CAP).parts;
    let Part::Text(spans, _) = &parts[0] else {
        panic!()
    };
    fake.fault(
        "sendMessage",
        400,
        json!({"ok":false,"error_code":400,"description":"Bad Request: can't parse entities"}),
    );
    bot.text(&target(), "", spans, &[], false).await.unwrap();
    let html = fake.next("sendMessage").await;
    let plain = fake.next("sendMessage").await;
    let html = html["text"].as_str().unwrap();
    assert!(html.contains("<b>A &amp; &lt;B&gt;</b>"));
    assert!(html
        .contains("<b><a href=\"https://example.test/x?a=1&amp;b=2\">go (example.test)</a></b>"));
    assert!(plain.get("parse_mode").is_none());
    assert_eq!(
        plain["text"],
        "A & <B>\n• go (example.test)\nSize: M, Cost: 4\n\nSize: L, Cost: 5"
    );
    let long = "🖼&".repeat(3200);
    v.summary = Some(format!("**[{long}](link 1)**"));
    let parts = answer::result(&v, "", CAP).parts;
    assert_eq!(parts.len(), 3);
    let mut joined = String::new();
    for part in parts {
        let Part::Text(spans, _) = part else { panic!() };
        let text: String = spans.iter().map(|s| s.text.as_str()).collect();
        assert!(text.encode_utf16().count() <= 4096);
        joined.push_str(&text);
        bot.text(&target(), "", &spans, &[], false).await.unwrap();
        let msg = fake.next("sendMessage").await;
        let html = msg["text"].as_str().unwrap();
        assert!(html.starts_with("<b><a href=") && html.ends_with("</a></b>"));
        assert!(!html.replace("&amp;", "").contains('&'));
    }
    assert_eq!(joined, format!("{long} (example.test)"));
    assert_eq!(answer::plain("a\n\nxy z 00", vec![], 7).len(), 2);
    assert!(answer::plain(" \n\t", vec![], 4096).is_empty());
    assert!(answer::plain("x \n\n y", vec![], 3)
        .iter()
        .all(|part| !matches!(part, Part::Text(spans, _)
            if spans.iter().all(|span| span.text.chars().all(char::is_whitespace)))));
}

fn illustrated(marked: &str) -> TaskView {
    use crate::agent::pictures::{self, Kept};
    let mut v = view(12);
    v.pictures = [(2, "Second"), (7, "**[商品](link 1)**")]
        .into_iter()
        .map(|(number, caption)| Kept {
            number,
            caption: caption.into(),
            ..Default::default()
        })
        .collect();
    v.links
        .numbered
        .insert(1, "https://example.test/store".into());
    v.links
        .pictures
        .insert(7, "https://example.test/item".into());
    let (text, positions) = pictures::marked(marked, &v.pictures);
    v.summary = Some(text);
    v.placements = positions;
    v
}

// (kind, text) of every step, numbered from 1.
pub(super) fn steps(list: &[(&str, &str)]) -> Vec<StepView> {
    list.iter()
        .zip(1..)
        .map(|((kind, text), number)| StepView {
            number,
            kind: (*kind).into(),
            text: (*text).into(),
            site: None,
            result: StepResult::Ok,
            time_offset: 0.0,
        })
        .collect()
}

pub(super) fn screen_picture(number: u64) -> TaskPicture {
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .encode_image(&image::RgbImage::new(160, 100))
        .unwrap();
    TaskPicture {
        number,
        jpeg: jpeg.into(),
        native: None,
        private: false,
        mark: None,
    }
}

#[test]
fn steps_are_told_in_words_without_what_was_typed() {
    let mut v = view(3);
    v.request = "查航班".into();
    v.state = TaskState::Running;
    v.elapsed_running = 32.4;
    assert_eq!(
        progress(&v),
        "正在做 · 第 1 步 · 32 秒\n→ 正在看画面，准备下一步"
    );
    v.steps = steps(&[
        ("switch", "switch \"Chrome\""),
        ("open", "open"),
        ("look", "look"),
        ("click", "click 300 200 \"出发地\""),
        ("key", "key ctrl+a"),
        ("type", "type 3 characters"),
        ("scroll", "scroll 500 500 down 0.8"),
        ("scroll", "scroll 500 500 down 1"),
        ("wait", "wait 500"),
        ("scroll", "scroll 500 500 down 0.8"),
        ("click", "click 1 1 \"广告\""),
        ("note", "note \"G2 06:30\\n另有 G4\""),
    ]);
    v.steps[1].site = Some("example.com".into());
    v.steps[10].result = StepResult::Stale;
    v.elapsed_running = 125.0;
    assert_eq!(
        progress(&v),
        "正在做 · 第 12 步 · 2 分 5 秒\n按 ctrl+a\n在 出发地 输入\n向下滚动 ×3\n→ 记下：G2 06:30"
    );
    assert!(screen_words(&v).contains("切换到 Chrome\n打开 example.com\n点击 出发地\n"));
    assert_eq!(
        progress_still(&v, 10),
        "还在做 · 第 12 步 · 2 分 5 秒\n→ 记下：G2 06:30"
    );
    v.activity = Some(ActivityView {
        kind: ActivityKind::Command,
        label: Some("click 8 8 \"查询\"".into()),
        site: None,
    });
    let digest = progress_digest(&v);
    assert!(progress(&v).ends_with("向下滚动 ×3\n记下：G2 06:30\n→ 点击 查询"));
    assert_eq!(
        progress_start(&v),
        "收到，正在做：点击 查询。发“画面”随时看，发“停止”停下。"
    );
    v.elapsed_running += 9.0;
    assert_eq!(progress_digest(&v), digest);
    v.state = TaskState::Done;
    v.activity = None;
    assert!(screen_words(&v).starts_with("完成 · 12 步 · 用时 2 分 14 秒\n"));

    v.request = "Book it".into();
    v.state = TaskState::Running;
    for (list, expected) in [
        (
            &[("key", "key ctrl+l"), ("type", "type 9 characters")][..],
            "Type in the address bar",
        ),
        (
            &[("click", "click 1 1"), ("type", "type 9 characters")],
            "Type text",
        ),
        (
            &[("key", "key tab"), ("type", "type 9 characters")],
            "Type text",
        ),
        (
            &[("key", "key 7"), ("key", "key shift+a"), ("key", "key +")],
            "Press a key ×3",
        ),
        (
            &[("click", "click 1 1 \"4\""), ("click", "click 1 1 \"7\"")],
            "Click a digit ×2",
        ),
        (&[("key", "key enter")], "Press enter"),
        (&[("note", "note \"password: hunter\"")], "Note"),
        (&[("note", "note \"card 4111 1111 1111 1111\"")], "Note"),
        (&[("schedule", "schedule")], "Set up a schedule"),
        (&[("draw", "draw circle 5 5 5 \"Here\"")], "Mark Here"),
    ] {
        v.steps = steps(list);
        v.activity = (list[0].0 == "draw").then(|| ActivityView {
            kind: ActivityKind::Command,
            label: Some(list[0].1.into()),
            site: None,
        });
        assert_eq!(
            progress(&v).lines().last().unwrap(),
            format!("→ {expected}")
        );
    }
}

#[test]
fn picture_numbers_follow_appearance_and_wechat_details_follow_the_paragraph() {
    let v = illustrated(
        "😀**商品页截图见  [picture 7] 。**\n这一张[picture 7]是原图。\n\n[picture 2]\n末尾",
    );
    let tg = answer::result(&v, "", CAP);
    assert_eq!(
        words(&tg),
        "😀商品页截图见图 1。\n这一张图 1是原图。\n\n\n末尾"
    );
    assert!(
        matches!(&tg.parts[0], Part::Text(spans, _) if spans.iter().any(|s| s.bold && s.text == "商品页截图见图 1。"))
    );
    assert!(matches!(&tg.parts[1], Part::Pictures(ids) if ids == &[7, 2]));
    assert_eq!(tg.picture_labels[&7], "图 1 · ");
    assert_eq!(tg.picture_labels[&2], "图 2 · ");
    let wc = answer::result(&v, "", wechat::CAP);
    assert_eq!(words(&wc), "😀商品页截图见图 1。\n这一张图 1是原图。\n图 1：**[商品](link 1)** https://example.test/item\n\n图 2：Second\n末尾");
    assert!(
        matches!(&wc.parts[1..], [Part::Pictures(a), Part::Pictures(b)] if a == &[7] && b == &[2])
    );
    assert_eq!(
        v.summary.as_deref(),
        Some("😀**商品页截图见   。**\n这一张是原图。\n\n\n末尾")
    );
}

#[test]
fn pictures_next_to_links_keep_bold_utf16_offsets_and_english_spacing() {
    let v = illustrated(
        "First\n[picture 7]\n**See 😀  [picture 2][store](link 1)** and[picture 2] again.",
    );
    let tg = answer::result(&v, "", CAP);
    assert_eq!(
        words(&tg),
        "First\n\nSee 😀 picture 2 store (example.test) and picture 2 again."
    );
    assert_eq!(tg.picture_labels[&7], "Picture 1 · ");
    assert_eq!(tg.picture_labels[&2], "Picture 2 · ");
    assert!(
        matches!(&tg.parts[0], Part::Text(spans, _) if spans.iter().any(|s|
        s.text == "store (example.test)" && s.bold && s.link.as_deref() == Some("https://example.test/store")))
    );
    let wc = answer::result(&v, "", wechat::CAP);
    assert_eq!(words(&wc), "First\nPicture 1: **[商品](link 1)** https://example.test/item\nSee 😀 picture 2 store (example.test) https://example.test/store and picture 2 again.\nPicture 2: Second");
    let v = illustrated("See [picture 2] .\r\n\r\nNext");
    assert_eq!(
        words(&answer::result(&v, "", wechat::CAP)),
        "See picture 1.\nPicture 1: Second\n\nNext"
    );
    for (source, expected) in [
        (
            "See [picture 2]**[shop](link 1)**",
            "See picture 1 shop (example.test)",
        ),
        (
            "**见** [picture 2]**[商店](link 1)**",
            "见图 1商店 (example.test)",
        ),
    ] {
        let tg = answer::result(&illustrated(source), "", CAP);
        assert_eq!(words(&tg), expected);
        assert!(
            matches!(&tg.parts[0], Part::Text(spans, _) if spans.iter().any(|s| s.bold && s.link.is_some()))
        );
    }
}

#[test]
fn pictures_at_line_edges_keep_unnumbered_telegram_captions() {
    let v = illustrated("[picture 2]First\nAlone\n[picture 7]\nLast [picture 2]");
    let tg = answer::result(&v, "", CAP);
    assert!(tg.picture_labels.is_empty());
    assert_eq!(words(&tg), "First\nAlone\n\nLast ");
    let wc = answer::result(&v, "", wechat::CAP);
    assert_eq!(words(&wc), "Picture 1: Second\nFirst\nAlone\nPicture 2: **[商品](link 1)** https://example.test/item\nLast\nPicture 1: Second");
}

#[tokio::test]
async fn telegram_upload_limits_numbered_captions_without_splitting_an_emoji() {
    let mut fake = Fake::new().await;
    let service = configured();
    fake.attach(&service);
    let bot = Telegram::new(&service.inner.im, TOKEN, "").unwrap();
    let prefix = "Picture 1 · ";
    let text = format!(
        "{prefix}{}",
        "x".repeat(1023 - prefix.encode_utf16().count())
    );
    assert_eq!(text.encode_utf16().count(), 1023);
    let photo = || Photo {
        jpeg: vec![1],
        caption: format!("{text}😀tail"),
    };
    bot.pictures(&target(), "", &[photo()]).await.unwrap();
    bot.pictures(&target(), "", &[photo(), photo()])
        .await
        .unwrap();
    for method in ["sendPhoto", "sendMediaGroup"] {
        let sent = fake.next(method).await;
        let wire = sent["multipart"].as_str().unwrap();
        assert!(wire.contains(&text));
        assert!(!wire.contains("😀") && !wire.contains("tail"));
    }
}

#[tokio::test]
async fn photos_use_albums_and_document_fallback_and_need_explicit_placements() {
    let mut fake = Fake::new().await;
    let service = configured();
    fake.attach(&service);
    let bot = Telegram::new(&service.inner.im, TOKEN, "").unwrap();
    let mut v = view(1);
    v.summary = Some("literal [picture 1]".into());
    for number in 1..=12 {
        v.pictures.push(crate::agent::pictures::Kept {
            number,
            ..Default::default()
        });
    }
    assert_eq!(answer::result(&v, "", CAP).parts.len(), 1);
    v.placements = (1..=12).map(|n| (0, n)).collect();
    let parts = answer::result(&v, "", CAP).parts;
    assert!(matches!(&parts[1],Part::Pictures(numbers) if numbers.len()==10));
    assert!(matches!(&parts[2],Part::Pictures(numbers) if numbers==&[11,12]));
    let photo = || Photo {
        jpeg: vec![1, 2],
        caption: "Cat\nhttps://local.test".into(),
    };
    assert_eq!(
        bot.pictures(&target(), "", &[photo(), photo()])
            .await
            .unwrap(),
        ["31", "32"]
    );
    let album = fake.next("sendMediaGroup").await;
    assert!(album["multipart"]
        .as_str()
        .unwrap()
        .contains("attach://image1"));
    fake.fault(
        "sendPhoto",
        400,
        json!({"ok":false,"error_code":400,"description":"photo too small"}),
    );
    bot.pictures(&target(), "", &[photo()]).await.unwrap();
    let doc = fake.next("sendDocument").await;
    assert!(doc["multipart"]
        .as_str()
        .unwrap()
        .contains("Cat\nhttps://local.test"));
}

#[tokio::test]
async fn transport_and_bot_errors_never_expose_the_request_address_or_body() {
    struct Capture;
    thread_local! { static LINES:std::cell::RefCell<String>=const{std::cell::RefCell::new(String::new())}; }
    impl log::Log for Capture {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }
        fn log(&self, record: &log::Record<'_>) {
            LINES.with(|log| log.borrow_mut().push_str(&record.args().to_string()));
        }
        fn flush(&self) {}
    }
    let fake = Fake::new().await;
    let service = configured();
    fake.attach(&service);
    let bot = Telegram::new(&service.inner.im, TOKEN, "").unwrap();
    let before = log::max_level();
    log::set_logger(&Capture).unwrap();
    log::set_max_level(log::LevelFilter::Debug);
    for (status, want) in [
        (401, Failure::Invalid),
        (404, Failure::Invalid),
        (409, Failure::InUse),
        (429, Failure::Rate(9)),
        (503, Failure::Network),
    ] {
        fake.fault("sendMessage",status,json!({"ok":false,"error_code":status,"description":format!("bot{TOKEN} sensitive text"),"parameters":{"retry_after":9}}));
        let err = bot
            .text(&target(), "", &[Span::plain("sensitive text")], &[], false)
            .await
            .unwrap_err();
        assert_eq!(err, want);
        for secret in [TOKEN, "sensitive text"] {
            assert!(!err.api().body().to_string().contains(secret));
        }
    }
    fake.fault("sendMessage", 200, json!({"ok":true,"result":{}}));
    assert_eq!(
        bot.text(&target(), "", &[Span::plain("test")], &[], false)
            .await
            .unwrap_err(),
        Failure::Unconfirmed
    );
    let mut link = bound();
    link.proxy = "http://name:secretpass@127.0.0.1:1".into();
    let proxy = Telegram::new(&service.inner.im, TOKEN, &link.proxy).unwrap();
    let error = proxy.identify(false).await.unwrap_err();
    log::set_max_level(before);
    for secret in [TOKEN, "secretpass", "sensitive text"] {
        assert!(!format!("{error:?}{}", link.public(NOW)).contains(secret));
        LINES.with(|log| assert!(!log.borrow().contains(secret)));
    }
}

#[tokio::test]
async fn bot_conflict_retries_and_invalid_token_stops_polling() {
    let mut fake = Fake::new().await;
    let service = configured();
    fake.attach(&service);
    service
        .inner
        .store
        .im_save(&bound(), Changes::default(), timestamp())
        .unwrap();
    fake.fault("getUpdates", 409, json!({"ok":false,"error_code":409}));
    fake.fault("getUpdates", 401, json!({"ok":false,"error_code":401}));
    let state = || service.inner.store.im_link(NAME).unwrap().unwrap().state;
    service.spawn_im();
    fake.next("getUpdates").await;
    eventually(|| (state() == State::InUse).then_some(())).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(59)).await;
    assert!(fake.calls.try_recv().is_err());
    tokio::time::advance(Duration::from_secs(2)).await;
    tokio::time::resume();
    fake.next("getUpdates").await;
    eventually(|| (state() == State::TokenInvalid).then_some(())).await;
    eventually(|| {
        service
            .inner
            .im
            .telegram
            .slot
            .lock()
            .unwrap()
            .worker
            .as_ref()
            .filter(|w| w.is_finished())
            .map(|_| ())
    })
    .await;
    assert!(fake.calls.try_recv().is_err());
}

#[tokio::test]
async fn reply_switches_back_and_new_expired_or_deleted_conversations_start_fresh() {
    let service = configured();
    let store = &service.inner.store;
    let mut link = bound();
    let mut stopped = Vec::new();
    for n in [1, 2] {
        let v = service
            .start(format!("web {n}"), Some(&json!({"desktop":true})), None)
            .unwrap();
        service.stop().unwrap();
        eventually(|| service.im_task().filter(|t| t.state == TaskState::Stopped)).await;
        stopped.push(v.id);
    }
    link.conversation = Some(stopped[1]);
    link.last_message = Some(NOW);
    let item = Outgoing {
        task: stopped[0],
        conversation: Some(stopped[0]),
        ..notice("first", 4096)
    };
    store
        .im_save(
            &link,
            Changes {
                enqueue: vec![item],
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    let mut delivered = store.im_outgoing(NAME, true).unwrap().unwrap();
    delivered.messages = vec!["51".into()];
    delivered.parts.clear();
    delivered.state = Delivery::Sent;
    store
        .im_save(
            &link,
            Changes {
                delivery: Some(&delivered),
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    let mut reply = text(3, "follow up");
    reply.reply = Some("51".into());
    accept(&mut link, &service, reply);
    let follow = service.im_task().unwrap();
    assert_eq!(follow.conversation, stopped[0]);
    service.stop().unwrap();
    eventually(|| service.im_task().filter(|v| v.state == TaskState::Stopped)).await;
    service.delete_conversation(stopped[0]).unwrap();
    accept(&mut link, &service, text(4, "after deletion"));
    let fresh = service.im_task().unwrap();
    assert_eq!(fresh.id, fresh.conversation);
    assert_eq!(link.current(NOW + 8 * HOUR), None);
    assert_eq!(link.current(NOW + 8 * HOUR - 1), Some(fresh.conversation));
    accept(&mut link, &service, text(5, "/new"));
    assert_eq!(link.current(NOW), None);
}

#[tokio::test]
async fn schedule_gives_up_with_a_safe_reason_and_never_repeats_the_same_failure() {
    let service = configured();
    let store = &service.inner.store;
    let mut link = bound();
    let mut schedule = service
        .edit_schedule(
            None,
            json!({
                "text":"check mail","zone":"UTC","rule":{"kind":"daily","time":"08:00","weekdays":[1,2,3,4,5,6,7]}
            }),
            NOW,
        )
        .unwrap();
    for n in 1..=3 {
        schedule.result(NOW + n, Status::NoModel);
    }
    store.save_schedule(&mut schedule).unwrap();
    link.reconcile(&service, CAP, NOW + 10, true).unwrap();
    let mut failure = store.im_outgoing(NAME, true).unwrap().unwrap();
    let shown = words(&failure);
    assert!(shown.contains("check mail") && shown.contains("model") && shown.contains("disabled"));
    failure.state = Delivery::Sent;
    failure.parts.clear();
    store
        .im_save(
            &link,
            Changes {
                delivery: Some(&failure),
                ..Default::default()
            },
            NOW + 11,
        )
        .unwrap();
    link.reconcile(&service, CAP, NOW + 12, true).unwrap();
    assert!(store.im_outgoing(NAME, true).unwrap().is_none());
}

#[tokio::test]
async fn restart_closes_the_saved_progress_card_before_delivering_the_reply() {
    let mut fake = Fake::new().await;
    let service = configured();
    fake.attach(&service);
    let mut link = bound();
    link.progress = Some(Progress {
        task: 22,
        message: "91".into(),
        edited: NOW,
        zh: true,
        digest: digest("running"),
        ..Default::default()
    });
    service
        .inner
        .store
        .im_save(
            &link,
            Changes {
                enqueue: vec![notice("answer", 4096)],
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    service.spawn_im();
    let close = fake.next("editMessageText").await;
    assert_eq!(close["message_id"], 91);
    assert_eq!(close["reply_markup"]["inline_keyboard"], json!([]));
    assert_eq!(fake.ringing().await["text"], "answer");
    service.im_manage(NAME, "delete", &[]).unwrap();
}

#[test]
fn a_link_from_the_last_version_sends_screens_and_keeps_its_progress() {
    let mut old = serde_json::to_value(wechat_bound()).unwrap();
    for added_since in ["send_screens", "receive_answers"] {
        old.as_object_mut().unwrap().remove(added_since);
    }
    old["progress"] = json!({"task":22,"message":"91","edited":NOW,"digest":digest("a"),"zh":true});
    old["wechat"]["notices"] =
        json!({"task":22,"ten_seconds":true,"five_minutes":false,"paused":true});
    let link: Link = serde_json::from_value(old).unwrap();
    assert!(link.send_screens && link.receive_answers);
    assert!(link.progress.unwrap().picture.shown.is_none());
    let notices = link.wechat.notices.unwrap();
    assert!(notices.task == 22 && notices.paused);
}

#[tokio::test]
async fn the_progress_message_becomes_a_picture_and_gives_way_to_a_reply_and_the_result() {
    let mut fake = Fake::new().await;
    let (url, _, model_server) = mock_server(|_, n| {
        let response = match n {
            1 => "switch \"Mail\"\n",
            2 => "click 500 500 \"Search\"\ntype \"hunter2\"\nwait 2500\n",
            _ => "done \"Result\"\n",
        };
        vec![chat_response(response, 1, 1)]
    })
    .await;
    let store = Arc::new(AgentStore::in_memory());
    model(&store, &url);
    let link = Link {
        send_screens: true,
        ..bound()
    };
    store
        .im_save(&link, Changes::default(), timestamp())
        .unwrap();
    let apps = FakeApps::new();
    apps.add("mail", "Mail", AppStatus::Running);
    let port = Arc::new(PortFactory::new(ScriptControls::default()));
    let service = AgentService::with_connector(store.clone(), Some(apps), factory_connector(&port));
    fake.attach(&service);
    // The first upload never ends.
    fake.fault("editMessageMedia", 0, json!({}));
    service.spawn_im();
    fake.send(json!([update(1, 42, "Find it")]));
    let card = fake.next("sendMessage").await;
    assert_eq!(card["disable_notification"], true);
    assert!(card["text"].as_str().unwrap().starts_with("Working · "));
    fake.next("editMessageMedia").await;
    assert!(store.im_outgoing(NAME, true).unwrap().is_none());
    let script = port.script(port.connect_count() - 1);
    for command in 1..=2 {
        script.wait_actions(command).await;
        script.result(command as u64, ActionResult::Ok);
    }
    eventually(|| service.im_task().filter(|v| v.step_count() >= 3)).await;
    fake.send(json!([update(2, 42, "status")]));
    let status = fake.ringing().await;
    assert!(
        status["text"]
            .as_str()
            .unwrap()
            .ends_with("Switch to Mail\nClick Search\n→ Type in Search"),
        "{status}"
    );
    let form = fake.next("editMessageMedia").await["multipart"].to_string();
    for part in [
        "name=\\\"message_id\\\"\\r\\n\\r\\n1000",
        "attach://photo",
        "name=\\\"photo\\\"; filename=\\\"screen.jpg\\\"",
        "Type in Search",
        "stop:",
        "screen:",
    ] {
        assert!(form.contains(part), "{part} {form}");
    }
    let (mut closed, mut answered) = (false, false);
    while !closed || !answered {
        let (method, body) = fake.calls.recv().await.unwrap();
        assert!(!body.to_string().contains("hunter2") && !body.to_string().contains(TOKEN));
        match method.as_str() {
            "editMessageCaption" => {
                let caption = body["caption"].as_str().unwrap();
                closed |= caption.starts_with("Done · ") && !caption.contains('\n');
            }
            "sendMessage" => answered = body["text"] == "Result",
            "editMessageText" => panic!("the message is a picture"),
            _ => {}
        }
    }
    service.im_manage(NAME, "delete", &[]).unwrap();
    model_server.abort();
}

#[tokio::test]
async fn an_edit_finds_out_whether_the_message_became_a_picture() {
    let mut fake = Fake::new().await;
    let service = configured();
    fake.attach(&service);
    let bot = Telegram::new(&service.inner.im, TOKEN, "").unwrap();
    let refusal = json!({"ok":false,"error_code":400,"description":"Bad Request: wrong kind"});
    for (pictured, first, second) in [
        (false, "editMessageText", "editMessageCaption"),
        (true, "editMessageCaption", "editMessageText"),
    ] {
        fake.fault(first, 400, refusal.clone());
        bot.edit(&target(), "9", "words", &[], pictured)
            .await
            .unwrap();
        assert_eq!(fake.calls.recv().await.unwrap().0, first);
        let (method, body) = fake.calls.recv().await.unwrap();
        assert_eq!(method, second);
        let key = if pictured { "text" } else { "caption" };
        assert_eq!(body[key], "words");
    }
    let photo = Photo {
        jpeg: vec![1],
        caption: "words".into(),
    };
    fake.fault("editMessageMedia", 400, refusal);
    let wait = std::future::pending();
    assert_eq!(
        bot.progress(&target(), "", Some("9"), &photo, &[], wait)
            .await,
        Err(Failure::Rejected)
    );
}

#[tokio::test]
async fn a_wechat_report_is_one_picture_and_costs_nothing_when_given_up() {
    let fake = WeFake::new().await;
    let service = configured();
    fake.attach(&service);
    let mut link = wechat_bound();
    link.wechat.base = fake.url.clone();
    let bot = Wechat::new(&service.inner.im, &link).unwrap();
    let photo = Photo {
        jpeg: vec![1, 2, 3],
        caption: String::new(),
    };
    let to = wechat_target();
    let given_up = bot
        .progress(&to, "a", None, &photo, &[], std::future::ready(()))
        .await;
    assert_eq!(given_up, Err(Failure::Abandoned));
    assert!(fake.state.send_requests.lock().unwrap().is_empty());
    bot.progress(&to, "b", None, &photo, &[], std::future::pending())
        .await
        .unwrap();
    let sent = fake.state.send_requests.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["msg"]["client_id"], "b");
    let items = sent[0]["msg"]["item_list"].as_array().unwrap();
    assert!(items.len() == 1 && items[0]["type"] == 2);
}

#[test]
fn asking_for_the_screen_or_the_state_tells_the_steps() {
    let store = AgentStore::in_memory();
    for (mut link, cap) in [(bound(), CAP), (wechat_bound(), wechat::CAP)] {
        let mut v = view(5);
        v.request = "查航班".into();
        v.im = Some(link.platform.clone());
        v.state = TaskState::Running;
        v.picture = Some(screen_picture(1));
        v.picture.as_mut().unwrap().private = true;
        v.steps = steps(&[
            ("switch", "switch \"Chrome\""),
            ("click", "click 1 1 \"查询\""),
        ]);
        let ask = |link: &mut Link, v: &TaskView, word| {
            link.route(&store, Some(v), &mut text(1, word), cap)
                .unwrap()
                .remove(0)
        };
        let told = "正在做 · 第 2 步 · 0 秒\n切换到 Chrome\n→ 点击 查询";
        assert_eq!(words(&ask(&mut link, &v, "状态")), told);
        // Telegram puts the words under the picture, WeChat needs a message.
        let screen = ask(&mut link, &v, "画面");
        assert!(matches!(screen.parts[0], Part::Screen));
        let separate = if cap.albums { "" } else { told };
        assert_eq!(words(&screen), separate);
        v.state = TaskState::Paused;
        v.reason = Some(PauseReason::Question);
        v.question = Some("哪天？".into());
        assert_eq!(
            words(&ask(&mut link, &v, "状态")),
            "已暂停\n切换到 Chrome\n点击 查询\n哪天？"
        );
    }
}

#[tokio::test]
async fn interrupted_delivery_retries_the_failed_part_without_resending_the_first() {
    let mut fake = Fake::new().await;
    let service = configured();
    fake.attach(&service);
    let store = &service.inner.store;
    let item = Outgoing {
        conversation: Some(99),
        parts: answer::plain("firstagain", vec![], 5),
        ..Default::default()
    };
    store
        .im_save(
            &bound(),
            Changes {
                enqueue: vec![item],
                ..Default::default()
            },
            timestamp(),
        )
        .unwrap();
    fake.fault(
        "sendMessage",
        200,
        json!({"ok":true,"result":{"message_id":444}}),
    );
    fake.fault("sendMessage", 503, json!({"ok":false}));
    service.spawn_im();
    assert_eq!(fake.ringing().await["text"], "first");
    assert_eq!(fake.ringing().await["text"], "again");
    let retry = eventually(|| {
        store
            .im_outgoing(NAME, true)
            .unwrap()
            .filter(|o| o.retry != 0)
    })
    .await;
    assert_eq!(retry.next, 1);
    assert_eq!(retry.messages, ["444"]);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(3)).await;
    tokio::time::resume();
    assert_eq!(fake.ringing().await["text"], "again");
    eventually(|| {
        store
            .im_outgoing(NAME, true)
            .unwrap()
            .is_none()
            .then_some(())
    })
    .await;
    assert_eq!(store.im_reply(NAME, "444", timestamp()).unwrap(), Some(99));
    assert_eq!(store.im_reply(NAME, "1000", timestamp()).unwrap(), Some(99));
    service.im_manage(NAME, "delete", &[]).unwrap();
}

#[test]
fn early_answer_is_not_final_and_a_withdrawn_answer_is_sent_again_when_changed() {
    let mut link = bound();
    let mut v = view(9);
    v.im = Some(NAME.into());
    v.conversation = 71;
    v.request = "task".into();
    v.tidying = true;
    v.summary = Some("first".into());
    let first = link.view(&v, CAP, &[], NOW).unwrap();
    assert_eq!(words(&first), "first");
    assert_eq!(link.through, 0);
    assert!(link.view(&v, CAP, &[], NOW).is_none());
    v.tidying = false;
    v.summary = None;
    assert!(link.view(&v, CAP, &[], NOW).is_none());
    v.corrections.push("change it".into());
    v.tidying = true;
    v.summary = Some("second".into());
    let second = link.view(&v, CAP, &[], NOW).unwrap();
    assert_eq!(words(&second), "second");
    assert!(link.view(&v, CAP, &[], NOW).is_none());
    v.tidying = false;
    v.state = TaskState::Done;
    v.ended_at = Some(NOW + 1);
    assert!(link.view(&v, CAP, &[], NOW + 1).is_none());
    assert_eq!(link.through, 9);
}

#[test]
fn picture_and_page_links_resolved_after_the_early_answer_do_not_duplicate_it() {
    let mut link = bound();
    let mut v = view(11);
    v.im = Some(NAME.into());
    v.conversation = 73;
    v.tidying = true;
    v.summary = Some("Answer".into());
    v.placements = vec![(0, 1), (0, 2)];
    v.pictures = vec![
        crate::agent::pictures::Kept {
            number: 1,
            caption: "Direct".into(),
            width: 100,
            height: 100,
            jpeg: vec![1].into(),
            ..Default::default()
        },
        crate::agent::pictures::Kept {
            number: 2,
            caption: "Page".into(),
            width: 100,
            height: 100,
            page: Some("Results".into()),
            jpeg: vec![2].into(),
            ..Default::default()
        },
    ];
    assert!(link.view(&v, CAP, &[], NOW).is_some());
    v.links
        .pictures
        .insert(1, "https://example.test/direct".into());
    v.links
        .pages
        .insert("Results".into(), "https://example.test/results".into());
    v.tidying = false;
    v.state = TaskState::Done;
    v.ended_at = Some(NOW + 1);
    assert!(link.view(&v, CAP, &[], NOW + 1).is_none());
    assert_eq!(link.through, 11);
}

#[test]
fn coalesced_final_answer_is_compared_with_the_early_answer_after_a_restart() {
    let store = AgentStore::in_memory();
    let mut link = bound();
    let mut v = view(10);
    v.im = Some(NAME.into());
    v.conversation = 72;
    v.tidying = true;
    v.summary = Some("same".into());
    assert!(link.view(&v, CAP, &[], NOW).is_some());
    store.im_save(&link, Changes::default(), NOW).unwrap();
    let restored = store.im_link(NAME).unwrap().unwrap();
    let mut end = v.clone();
    end.tidying = false;
    end.state = TaskState::Done;
    end.ended_at = Some(NOW + 1);
    let mut same = restored.clone();
    assert!(same.view(&end, CAP, &[], NOW + 1).is_none());
    assert_eq!(same.through, 10);
    let mut changed = restored.clone();
    let mut different = end.clone();
    different.summary = Some("different".into());
    assert_eq!(
        words(&changed.view(&different, CAP, &[], NOW + 1).unwrap()),
        "different"
    );
    let mut corrected = restored;
    let mut corrected_end = end;
    corrected_end.corrections.push(" correction ".into());
    assert_eq!(
        words(&corrected.view(&corrected_end, CAP, &[], NOW + 1).unwrap()),
        "same"
    );
}

#[tokio::test]
async fn ended_views_read_for_im_keep_the_answer_identity() {
    let service = configured();
    let task = service
        .start("web".into(), Some(&json!({"desktop":true})), None)
        .unwrap();
    let mut link = bound();
    link.conversation = Some(task.conversation);
    link.last_message = Some(NOW);
    accept(&mut link, &service, text(1, "change it"));
    let live = eventually(|| service.im_task().filter(|v| v.corrections.len() == 1)).await;
    service.stop().unwrap();
    let store = service.inner.store.clone();
    let ended = eventually(|| {
        store
            .im_ended(0)
            .unwrap()
            .into_iter()
            .find(|v| v.id == task.id)
    })
    .await;
    assert_eq!(answer_digest(&ended), answer_digest(&live));
}

fn control(id: &str, task: u64, text: &str, correction: bool, conversation: u64) -> Incoming {
    Incoming {
        id: id.into(),
        input: Input::Control {
            images: Vec::new(),
            task,
            action: Action::Continue(Some(text.into())),
            zh: false,
            correction,
            conversation: Some(conversation),
        },
        received: NOW,
        sent: NOW,
        reply: None,
    }
}

#[tokio::test]
async fn a_correction_that_arrives_after_the_end_becomes_a_follow_up_in_that_conversation() {
    let service = configured();
    let original = service
        .start("web".into(), Some(&json!({"desktop":true})), None)
        .unwrap();
    service.stop().unwrap();
    eventually(|| service.im_task().filter(|v| v.state == TaskState::Stopped)).await;
    let mut link = bound();
    let store = &service.inner.store;
    store
        .im_save(
            &link,
            Changes {
                received: vec![control(
                    "late",
                    original.id,
                    "late correction",
                    true,
                    original.conversation,
                )],
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    link.drain(&service, CAP, NOW).unwrap();
    assert!(store.im_incoming(NAME).unwrap().is_none());
    let follow = service.im_task().unwrap();
    assert_ne!(follow.id, original.id);
    assert_eq!(follow.conversation, original.conversation);
    assert_eq!(follow.request, "late correction");
    service.stop().unwrap();
}

#[tokio::test]
async fn a_late_correction_appends_to_the_waiting_request() {
    let service = configured();
    let busy = service
        .start("web".into(), Some(&json!({"desktop":true})), None)
        .unwrap();
    let mut link = bound();
    link.waiting = Some(Waiting {
        images: Vec::new(),
        text: "first".into(),
        notified: true,
        paused_notice: false,
        conversation: Some(77),
    });
    let store = &service.inner.store;
    store
        .im_save(
            &link,
            Changes {
                received: vec![control("late", busy.id + 1, "late correction", true, 77)],
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    link.drain(&service, CAP, NOW).unwrap();
    assert!(store.im_incoming(NAME).unwrap().is_none());
    let link = store.im_link(NAME).unwrap().unwrap();
    assert_eq!(
        link.waiting.as_ref().unwrap().text,
        "first\nlate correction"
    );
    service.stop().unwrap();
}

#[tokio::test]
async fn an_oversized_late_correction_keeps_the_waiting_request_and_finishes_the_row() {
    let service = configured();
    let busy = service
        .start("web".into(), Some(&json!({"desktop":true})), None)
        .unwrap();
    let long = "x".repeat(7990);
    let mut link = bound();
    link.waiting = Some(Waiting {
        images: Vec::new(),
        text: long.clone(),
        notified: false,
        paused_notice: false,
        conversation: Some(77),
    });
    let store = &service.inner.store;
    store
        .im_save(
            &link,
            Changes {
                received: vec![control("late", busy.id + 1, "01234567890", true, 77)],
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    link.drain(&service, CAP, NOW).unwrap();
    assert!(store.im_incoming(NAME).unwrap().is_none());
    let link = store.im_link(NAME).unwrap().unwrap();
    assert_eq!(link.waiting.as_ref().unwrap().text, long);
    assert!(words(&store.im_outgoing(NAME, true).unwrap().unwrap()).contains("8000"));
    service.stop().unwrap();
}

#[tokio::test]
async fn start_waiting_finishes_the_inbox_row_when_the_notice_was_already_sent() {
    let service = configured();
    service
        .start("web".into(), Some(&json!({"desktop":true})), None)
        .unwrap();
    let mut link = bound();
    link.waiting = Some(Waiting {
        images: Vec::new(),
        text: "first".into(),
        notified: true,
        paused_notice: false,
        conversation: None,
    });
    let store = &service.inner.store;
    store
        .im_save(
            &link,
            Changes {
                received: vec![text(1, "row")],
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    link.start_waiting(&service, CAP, NOW, Some("1")).unwrap();
    assert!(store.im_incoming(NAME).unwrap().is_none());
    service.stop().unwrap();
}

#[test]
fn a_paused_answer_that_arrives_after_the_end_keeps_the_ended_notice() {
    let service = configured();
    let mut link = bound();
    let store = &service.inner.store;
    store
        .im_save(
            &link,
            Changes {
                received: vec![control("late", 99, "answer", false, 99)],
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    link.drain(&service, CAP, NOW).unwrap();
    assert!(service.im_task().is_none());
    assert_eq!(
        words(&store.im_outgoing(NAME, true).unwrap().unwrap()),
        "This task has ended."
    );
}

#[tokio::test]
async fn only_telegram_error_json_controls_what_a_status_means() {
    let fake = Fake::new().await;
    let service = configured();
    fake.attach(&service);
    let bot = Telegram::new(&service.inner.im, TOKEN, "").unwrap();
    for status in [401, 403, 404, 409] {
        for body in [
            json!("captive portal"),
            json!({"ok":false,"error_code":status.to_string()}),
            json!({"ok":true,"error_code":status}),
        ] {
            fake.fault("sendMessage", status, body);
            assert_eq!(
                bot.text(&target(), "", &[Span::plain("test")], &[], false)
                    .await
                    .unwrap_err(),
                Failure::Network
            );
        }
    }
    for (code, want) in [
        (401, Failure::Invalid),
        (403, Failure::Rejected),
        (404, Failure::Invalid),
        (409, Failure::InUse),
    ] {
        fake.fault(
            "sendMessage",
            code,
            json!({"ok":false,"error_code":code,"description":"Telegram error"}),
        );
        assert_eq!(
            bot.text(&target(), "", &[Span::plain("test")], &[], false)
                .await
                .unwrap_err(),
            want
        );
    }
    let _ = fake;
}

#[test]
fn chat_language_is_kept_for_commands_media_old_buttons_and_age_notices() {
    assert!(chinese("停止"));
    assert!(!chinese("日本語です"));
    assert!(!chinese("한국어"));
    assert_eq!(text_language("/status"), None);
    assert_eq!(text_language("status"), None);
    assert_eq!(text_language("停止"), Some(true));
    assert_eq!(text_language("hello"), Some(false));
    let service = configured();
    let mut link = bound();
    link.zh = true;
    let mut input = text(1, "/status");
    let replies = link.handle(&service, &mut input, CAP).unwrap();
    assert_eq!(words(&replies[0]), "当前没有任务。");
    assert!(link.zh);
    let mut media = text(2, "");
    media.input = Input::Other;
    let replies = link.handle(&service, &mut media, CAP).unwrap();
    assert_eq!(words(&replies[0]), "抱歉，目前只支持文字和图片。");
    let mut button = text(3, "");
    button.input = Input::Button {
        query: "q".into(),
        data: "stop:99".into(),
        message: "1".into(),
    };
    let replies = link.handle(&service, &mut button, CAP).unwrap();
    assert!(matches!(&replies[0].parts[0], Part::Callback(_, text) if text=="这件事已经结束了"));
    let mut english = text(4, "ordinary English");
    link.handle(&service, &mut english, CAP).unwrap();
    assert!(!link.zh);
    link.waiting = None;
    let mut input = text(5, "/status");
    let replies = link.handle(&service, &mut input, CAP).unwrap();
    assert_eq!(words(&replies[0]), "No task is running.");
    let mut old = text(6, "older");
    old.sent = NOW - HOUR - 1;
    let replies = link.handle(&service, &mut old, CAP).unwrap();
    assert!(words(&replies[0]).contains("1 hour ago"));
    assert!(!words(&replies[0]).contains("1 hours ago"));
    let mut pairing = Link {
        token: TOKEN.into(),
        bot_name: "test_bot".into(),
        ..Default::default()
    };
    pairing.renew(NOW).unwrap();
    let start = pair(&pairing.public(NOW));
    let mut sender = account();
    sender.language = Some("zh-CN".into());
    let store = AgentStore::in_memory();
    pairing
        .receive(
            &store,
            Batch {
                files: Vec::new(),
                position: "1".into(),
                context_token: None,
                items: vec![(sender, text(1, &start))],
            },
            CAP,
            NOW,
        )
        .unwrap();
    assert!(pairing.zh);
}

#[test]
fn start_unknown_and_mentioned_slash_commands_are_help_not_tasks() {
    assert_eq!(command("/stop@botname"), Some(Command::Stop));
    assert_eq!(command("stop。"), Some(Command::Stop));
    assert_eq!(command("/continue！"), Some(Command::Continue));
    let service = configured();
    let mut link = bound();
    for (n, command) in [
        "/start",
        "/start pairing-code",
        "/start@botname pairing-code",
        "/unknown",
        "/unknown@botname。",
    ]
    .into_iter()
    .enumerate()
    {
        let mut input = text(n as i64 + 1, command);
        let replies = link.handle(&service, &mut input, CAP).unwrap();
        assert!(words(&replies[0]).contains("Send a request"));
        assert!(link.waiting.is_none());
    }
    let mut request = text(10, "/unknown words");
    link.handle(&service, &mut request, CAP).unwrap();
    assert_eq!(link.waiting.as_ref().unwrap().text, "/unknown words");
}

#[test]
fn bare_continue_reports_nothing_without_context_but_stays_text_in_a_conversation() {
    let service = configured();
    let mut link = bound();
    let mut input = text(1, "continue");
    let replies = link.handle(&service, &mut input, CAP).unwrap();
    assert_eq!(words(&replies[0]), "Nothing to continue.");
    assert!(link.waiting.is_none());
    link.conversation = Some(17);
    link.last_message = Some(NOW);
    let mut input = text(2, "continue");
    link.handle(&service, &mut input, CAP).unwrap();
    assert_eq!(link.waiting.as_ref().unwrap().text, "continue");
}

#[tokio::test]
async fn proxy_is_public_without_credentials_and_a_bare_same_address_keeps_them() {
    let service = configured();
    let mut link = bound();
    link.proxy = "http://user:pass@127.0.0.1:9".into();
    service
        .inner
        .store
        .im_save(&link, Changes::default(), NOW)
        .unwrap();
    let public = service.im_manage(NAME, "get", &[]).unwrap()["telegram"].clone();
    assert_eq!(public["proxy"], "http://127.0.0.1:9");
    assert_eq!(public["proxy_auth"], true);
    assert!(!public.to_string().contains("user") && !public.to_string().contains("pass"));
    service
        .im_manage(NAME, "edit", br#"{"proxy":"http://127.0.0.1:9"}"#)
        .unwrap();
    assert_eq!(
        service.inner.store.im_link(NAME).unwrap().unwrap().proxy,
        "http://user:pass@127.0.0.1:9"
    );
    service
        .im_manage(NAME, "edit", br#"{"proxy":"http://127.0.0.1:8"}"#)
        .unwrap();
    let link = service.inner.store.im_link(NAME).unwrap().unwrap();
    assert_eq!(link.proxy, "http://127.0.0.1:8");
    assert_eq!(link.public(NOW)["proxy_auth"], false);
    service.im_manage(NAME, "delete", &[]).unwrap();
}

#[tokio::test]
async fn posting_the_same_bot_with_the_public_proxy_keeps_saved_credentials() {
    let fake = Fake::new().await;
    let service = configured();
    fake.attach(&service);
    let authority = fake.url.strip_prefix("http://").unwrap();
    let authenticated = format!("http://user:pass@{authority}");
    let mut existing = bound();
    existing.proxy = authenticated.clone();
    let store = &service.inner.store;
    store.im_save(&existing, Changes::default(), NOW).unwrap();
    let body =
        json!({"token":"12245:NEW_bot_token","zone":"UTC","proxy":fake.url.clone()}).to_string();
    let public = service.im_link_telegram(body.as_bytes()).await.unwrap();
    assert_eq!(public["proxy"], fake.url);
    assert_eq!(public["proxy_auth"], true);
    assert_eq!(store.im_link(NAME).unwrap().unwrap().proxy, authenticated);
    let auth = {
        let log = fake.proxy_auth.lock().unwrap();
        log.iter()
            .find(|(method, _)| method == "getMe")
            .and_then(|(_, auth)| auth.clone())
    };
    assert_eq!(auth, Some("Basic dXNlcjpwYXNz".into()));
    service.im_manage(NAME, "delete", &[]).unwrap();
}

#[test]
fn scheduled_questions_promote_only_after_quiet_time_and_otherwise_say_to_quote() {
    use crate::agent::schedule::{Rule, Run};
    let mut v = view(50);
    v.request = "查天气".into();
    v.conversation = 88;
    v.state = TaskState::Paused;
    v.reason = Some(PauseReason::Question);
    v.question = Some("哪里？".into());
    v.schedule = Some(Run {
        id: "daily".into(),
        rule: Rule::Daily {
            time: "08:00".into(),
            weekdays: vec![1],
        },
    });
    let mut busy = bound();
    busy.last_message = Some(NOW);
    let prompt = busy.view(&v, CAP, &[], NOW).unwrap();
    assert!(words(&prompt).contains("回复（引用）这条消息来回答。"));
    assert_eq!(busy.conversation, None);
    let mut quiet = bound();
    quiet.last_message = Some(NOW - HOUR / 2);
    let prompt = quiet.view(&v, CAP, &[], NOW).unwrap();
    assert!(!words(&prompt).contains("回复（引用）"));
    assert_eq!(quiet.conversation, Some(88));
    assert!(quiet.addressed(&v, &text(1, "可以"), CAP));
    let mut takeover = v.clone();
    takeover.reason = Some(PauseReason::Takeover);
    takeover.question = None;
    let mut quiet_pause = bound();
    quiet_pause.last_message = Some(NOW - HOUR / 2);
    quiet_pause.view(&takeover, CAP, &[], NOW).unwrap();
    assert_eq!(quiet_pause.conversation, Some(88));
}

#[tokio::test]
async fn a_request_queued_behind_a_question_is_told_how_to_answer_it() {
    let (url, _requests, server) = mock_server(|_, n| {
        vec![chat_response(
            match n {
                1 => "switch \"Mail\"\n",
                2 => "ask \"Where?\"\n",
                _ => "wait 1\n",
            },
            1,
            1,
        )]
    })
    .await;
    let store = Arc::new(AgentStore::in_memory());
    model(&store, &url);
    let apps = FakeApps::new();
    apps.add("mail", "Mail", AppStatus::Running);
    let port = Arc::new(PortFactory::new(ScriptControls::default()));
    let service = AgentService::with_connector(store.clone(), Some(apps), factory_connector(&port));
    service
        .start("web".into(), Some(&json!({"desktop":true})), None)
        .unwrap();
    let task = eventually(|| service.im_task().filter(|v| v.question.is_some())).await;
    let mut link = bound();
    link.pause = Some((task.id, task.reason, task.revision));
    accept(&mut link, &service, text(1, "新的要求"));
    let notice = store.im_outgoing(NAME, true).unwrap().unwrap();
    assert_eq!(
        words(&notice),
        "前面的任务在等你回答，回复（引用）那条消息就能接着做。这句已排队。"
    );
    service.stop().unwrap();
    server.abort();
}

#[tokio::test]
async fn command_words_reach_the_paused_task_shown_here_despite_another_conversation() {
    let (url, _requests, server) = mock_server(|_, n| {
        vec![chat_response(
            match n {
                1 => "switch \"Mail\"\n",
                2 => "ask \"Where?\"\n",
                _ => "wait 1\n",
            },
            1,
            1,
        )]
    })
    .await;
    let store = Arc::new(AgentStore::in_memory());
    model(&store, &url);
    let apps = FakeApps::new();
    apps.add("mail", "Mail", AppStatus::Running);
    let port = Arc::new(PortFactory::new(ScriptControls::default()));
    let service = AgentService::with_connector(store.clone(), Some(apps), factory_connector(&port));
    service
        .start("web".into(), Some(&json!({"desktop":true})), None)
        .unwrap();
    let task = eventually(|| service.im_task().filter(|v| v.question.is_some())).await;
    assert!(task.picture.is_some());
    let mut link = bound();
    link.conversation = Some(task.conversation + 1000);
    link.last_message = Some(NOW);
    link.pause = Some((task.id, task.reason, task.revision));
    link.prompt = Some((task.id, Some("55".into()), NOW - 1));

    let mut status = text(1, "状态");
    let replies = link.handle(&service, &mut status, CAP).unwrap();
    assert!(words(&replies[0]).contains("Where?"));
    let mut screen = text(2, "画面");
    let replies = link.handle(&service, &mut screen, CAP).unwrap();
    assert_eq!(replies[0].task, task.id);
    assert!(matches!(replies[0].parts[0], Part::Screen));
    let mut resume = text(3, "继续");
    link.handle(&service, &mut resume, CAP).unwrap();
    assert!(matches!(resume.input,
        Input::Control { task: id, action: Action::Continue(None), .. } if id == task.id));
    let mut stop = text(4, "停止");
    link.handle(&service, &mut stop, CAP).unwrap();
    assert!(matches!(stop.input,
        Input::Control { task: id, action: Action::Stop, .. } if id == task.id));

    link.waiting = Some(Waiting {
        images: Vec::new(),
        text: "queued".into(),
        notified: true,
        paused_notice: false,
        conversation: None,
    });
    let mut stop_waiting = text(5, "停止");
    let replies = link.handle(&service, &mut stop_waiting, CAP).unwrap();
    assert!(link.waiting.is_none());
    assert!(matches!(stop_waiting.input, Input::Text(_)));
    assert_eq!(words(&replies[0]), "已取消排队。");
    let mut normal = text(6, "可以");
    link.handle(&service, &mut normal, CAP).unwrap();
    assert_eq!(link.waiting.as_ref().unwrap().text, "可以");
    service.stop().unwrap();
    server.abort();
}

#[tokio::test]
async fn replacing_the_token_of_the_same_bot_preserves_the_link_and_outbox() {
    let fake = Fake::new().await;
    let service = configured();
    fake.attach(&service);
    let store = &service.inner.store;
    let mut existing = bound();
    existing.state = State::TokenInvalid;
    existing.position = "77".into();
    existing.through = 20;
    existing.conversation = Some(33);
    existing.zh = true;
    store
        .im_save(
            &existing,
            Changes {
                enqueue: vec![notice("unsent", 4096)],
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    let unsent = store.im_outgoing(NAME, true).unwrap().unwrap().id;
    let body = json!({"token":"12245:NEW_bot_token","zone":"UTC","proxy":""}).to_string();
    let public = service.im_link_telegram(body.as_bytes()).await.unwrap();
    assert_eq!(public["linked"], true);
    assert_eq!(public["account_name"], "Alex");
    assert!(public.get("pairing_link").is_none());
    let replaced = store.im_link(NAME).unwrap().unwrap();
    assert_eq!(replaced.token, "12245:NEW_bot_token");
    assert_eq!(replaced.position, "77");
    assert_eq!(replaced.through, 20);
    assert_eq!(replaced.conversation, Some(33));
    assert!(replaced.zh);
    assert_eq!(replaced.account.as_ref().unwrap().id, "42");
    assert_eq!(store.im_outgoing(NAME, true).unwrap().unwrap().id, unsent);
    fake.fault(
        "getMe",
        200,
        json!({"ok":true,"result":{"id":999,"username":"other_bot","is_bot":true}}),
    );
    let body = json!({"token":"999:other_token","zone":"UTC"}).to_string();
    assert_eq!(
        service
            .im_link_telegram(body.as_bytes())
            .await
            .unwrap_err()
            .code,
        "im_linked"
    );
    service.im_manage(NAME, "delete", &[]).unwrap();
}

#[tokio::test]
async fn a_refused_part_does_not_drop_the_following_parts() {
    let mut fake = Fake::new().await;
    let service = configured();
    fake.attach(&service);
    let store = &service.inner.store;
    let parts = answer::plain("firstpart", Vec::new(), 5);
    assert!(parts.len() >= 2);
    store
        .im_save(
            &bound(),
            Changes {
                enqueue: vec![Outgoing {
                    parts,
                    ..Default::default()
                }],
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    fake.fault(
        "sendMessage",
        400,
        json!({"ok":false,"error_code":400,"description":"refused"}),
    );
    service.spawn_im();
    assert_eq!(fake.ringing().await["text"], "first");
    assert_eq!(fake.ringing().await["text"], "part");
    eventually(|| {
        store
            .im_outgoing(NAME, true)
            .unwrap()
            .is_none()
            .then_some(())
    })
    .await;
    service.im_manage(NAME, "delete", &[]).unwrap();
}

#[tokio::test]
async fn a_missing_picture_is_explained_once_and_the_explanation_does_not_loop() {
    let mut fake = Fake::new().await;
    let service = configured();
    fake.attach(&service);
    let store = &service.inner.store;
    store
        .im_save(
            &bound(),
            Changes {
                enqueue: vec![Outgoing {
                    parts: vec![
                        Part::Pictures(vec![1]),
                        Part::Text(vec![Span::plain("after")], Vec::new()),
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    service.spawn_im();
    assert_eq!(fake.ringing().await["text"], "after");
    assert_eq!(
        fake.ringing().await["text"],
        "A picture could not be sent. Open iVnc to see it."
    );
    eventually(|| {
        store
            .im_outgoing(NAME, true)
            .unwrap()
            .is_none()
            .then_some(())
    })
    .await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(fake.calls.try_recv().is_err());
    service.im_manage(NAME, "delete", &[]).unwrap();
}

#[tokio::test(start_paused = true)]
async fn picture_uploads_can_take_longer_than_the_normal_request_timeout() {
    assert_eq!(telegram::PICTURE_UPLOAD_TIMEOUT, Duration::from_secs(120));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().route(
        "/{token}/{method}",
        post(|| async {
            tokio::time::sleep(Duration::from_secs(16)).await;
            Json(json!({"ok":true,"result":{"message_id":77}}))
        }),
    );
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let service = configured();
    service.inner.im.telegram_api.set(url).unwrap();
    let bot = Telegram::new(&service.inner.im, TOKEN, "").unwrap();
    let photo = Photo {
        jpeg: vec![1, 2, 3],
        caption: String::new(),
    };
    let upload = tokio::spawn(async move { bot.pictures(&target(), "", &[photo]).await });
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(Duration::from_secs(16)).await;
    assert_eq!(upload.await.unwrap().unwrap(), ["77"]);
    server.abort();
}

// ---- WeChat iLink fake and tests ----

struct WeState {
    inbox: tokio::sync::Mutex<mpsc::UnboundedReceiver<Value>>,
    statuses: Mutex<VecDeque<Value>>,
    update_results: Mutex<VecDeque<Value>>,
    send_results: Mutex<VecDeque<Value>>,
    qrcodes: Mutex<Vec<Value>>,
    status_queries: Mutex<Vec<(String, Option<String>)>>,
    status_times: Mutex<Vec<tokio::time::Instant>>,
    uploads: Mutex<Vec<(Value, Vec<u8>)>>,
    download: Mutex<Vec<u8>>,
    upload_requests: Mutex<Vec<Value>>,
    send_requests: Mutex<Vec<Value>>,
    typing: Mutex<Vec<Value>>,
    notifystarts: std::sync::atomic::AtomicUsize,
    ids: AtomicI64,
}

struct WeFake {
    url: String,
    host: String,
    updates: mpsc::UnboundedSender<Value>,
    calls: mpsc::UnboundedReceiver<(String, Value)>,
    state: Arc<WeState>,
    server: JoinHandle<()>,
}

impl Drop for WeFake {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl WeFake {
    async fn new() -> Self {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let host = listener.local_addr().unwrap().to_string();
        let (observed, calls) = mpsc::unbounded_channel();
        let (updates, inbox) = mpsc::unbounded_channel();
        let state = Arc::new(WeState {
            inbox: tokio::sync::Mutex::new(inbox),
            statuses: Mutex::new(VecDeque::new()),
            update_results: Mutex::new(VecDeque::new()),
            send_results: Mutex::new(VecDeque::new()),
            qrcodes: Mutex::new(Vec::new()),
            status_queries: Mutex::new(Vec::new()),
            status_times: Mutex::new(Vec::new()),
            uploads: Mutex::new(Vec::new()),
            download: Mutex::default(),
            upload_requests: Mutex::new(Vec::new()),
            send_requests: Mutex::new(Vec::new()),
            typing: Mutex::new(Vec::new()),
            notifystarts: std::sync::atomic::AtomicUsize::new(0),
            ids: AtomicI64::new(8000),
        });
        fn observe(observed: &mpsc::UnboundedSender<(String, Value)>, name: &str, body: Value) {
            observed.send((name.into(), body)).ok();
        }
        let qr_state = state.clone();
        let qr_observed = observed.clone();
        let status_state = state.clone();
        let status_observed = observed.clone();
        let updates_state = state.clone();
        let updates_observed = observed.clone();
        let send_state = state.clone();
        let send_observed = observed.clone();
        let upload_url_state = state.clone();
        let upload_url_observed = observed.clone();
        let upload_state = state.clone();
        let upload_observed = observed.clone();
        let config_state = state.clone();
        let config_observed = observed.clone();
        let typing_state = state.clone();
        let typing_observed = observed.clone();
        let start_state = state.clone();
        let start_observed = observed.clone();
        let upload_base = url.clone();
        let router = Router::new()
            .route(
                "/ilink/bot/get_bot_qrcode",
                post(move |body: Bytes| {
                    let state = qr_state.clone();
                    let observed = qr_observed.clone();
                    async move {
                        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                        observe(&observed, "get_bot_qrcode", body.clone());
                        state.qrcodes.lock().unwrap().push(body);
                        let n = state.qrcodes.lock().unwrap().len();
                        Json(json!({"qrcode":format!("qr{n}"),"qrcode_img_content":format!("content{n}")}))
                    }
                }),
            )
            .route(
                "/ilink/bot/get_qrcode_status",
                axum::routing::get(
                    move |axum::extract::Query(query): axum::extract::Query<
                        std::collections::HashMap<String, String>,
                    >| {
                        let state = status_state.clone();
                        let observed = status_observed.clone();
                        async move {
                            let qrcode = query.get("qrcode").cloned().unwrap_or_default();
                            let digits = query.get("verify_code").cloned();
                            state
                                .status_queries
                                .lock()
                                .unwrap()
                                .push((qrcode.clone(), digits.clone()));
                            state
                                .status_times
                                .lock()
                                .unwrap()
                                .push(tokio::time::Instant::now());
                            observe(
                                &observed,
                                "get_qrcode_status",
                                json!({"qrcode":qrcode,"verify_code":digits}),
                            );
                            let value = state
                                .statuses
                                .lock()
                                .unwrap()
                                .pop_front()
                                .unwrap_or_else(|| json!({"status":"wait"}));
                            Json(value)
                        }
                    },
                ),
            )
            .route(
                "/ilink/bot/getupdates",
                post(move |body: Bytes| {
                    let state = updates_state.clone();
                    let observed = updates_observed.clone();
                    async move {
                        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                        observe(&observed, "getupdates", body);
                        if let Some(value) = state.update_results.lock().unwrap().pop_front() {
                            return Json(value);
                        }
                        let value = state
                            .inbox
                            .lock()
                            .await
                            .recv()
                            .await
                            .unwrap_or_else(|| json!({"msgs":[]}));
                        Json(value)
                    }
                }),
            )
            .route(
                "/ilink/bot/sendmessage",
                post(move |body: Bytes| {
                    let state = send_state.clone();
                    let observed = send_observed.clone();
                    async move {
                        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                        state.send_requests.lock().unwrap().push(body.clone());
                        observe(&observed, "sendmessage", body);
                        if let Some(value) = state.send_results.lock().unwrap().pop_front() {
                            return Json(value);
                        }
                        let id = state.ids.fetch_add(1, Ordering::SeqCst);
                        Json(json!({"message_id":id}))
                    }
                }),
            )
            .route(
                "/ilink/bot/getuploadurl",
                post(move |body: Bytes| {
                    let state = upload_url_state.clone();
                    let observed = upload_url_observed.clone();
                    let upload_base = upload_base.clone();
                    async move {
                        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                        state.upload_requests.lock().unwrap().push(body.clone());
                        observe(&observed, "getuploadurl", body);
                        Json(json!({"upload_full_url":format!("{upload_base}/upload")}))
                    }
                }),
            )
            .route(
                "/download",
                axum::routing::get({
                    let state = state.clone();
                    move |headers: HeaderMap| async move {
                        assert!(headers.get("authorization").is_none());
                        state.download.lock().unwrap().clone()
                    }
                }),
            )
            .route(
                "/upload",
                post(move |headers: HeaderMap, body: Bytes| {
                    let state = upload_state.clone();
                    let observed = upload_observed.clone();
                    async move {
                        let meta = json!({
                            "content_type":headers.get(axum::http::header::CONTENT_TYPE).and_then(|v|v.to_str().ok()),
                        });
                        observe(&observed, "upload", meta.clone());
                        state
                            .uploads
                            .lock()
                            .unwrap()
                            .push((meta, body.to_vec()));
                        (
                            [("x-encrypted-param", "uploaded-param")],
                            Json(json!({"ret":0})),
                        )
                    }
                }),
            )
            .route(
                "/ilink/bot/getconfig",
                post(move |body: Bytes| {
                    let state = config_state.clone();
                    let observed = config_observed.clone();
                    async move {
                        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                        observe(&observed, "getconfig", body);
                        let _ = state;
                        Json(json!({"typing_ticket":"ticket"}))
                    }
                }),
            )
            .route(
                "/ilink/bot/sendtyping",
                post(move |body: Bytes| {
                    let state = typing_state.clone();
                    let observed = typing_observed.clone();
                    async move {
                        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                        state.typing.lock().unwrap().push(body.clone());
                        observe(&observed, "sendtyping", body);
                        Json(json!({"ret":0}))
                    }
                }),
            )
            .route(
                "/msg/notifystart",
                post(move |body: Bytes| {
                    let state = start_state.clone();
                    let observed = start_observed.clone();
                    async move {
                        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                        state
                            .notifystarts
                            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        observe(&observed, "notifystart", body);
                        Json(json!({"ret":0}))
                    }
                }),
            );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Self {
            url,
            host,
            updates,
            calls,
            state,
            server,
        }
    }

    fn attach(&self, service: &AgentService) {
        service.inner.im.wechat_api.set(self.url.clone()).unwrap();
    }

    fn push_status(&self, value: Value) {
        self.state.statuses.lock().unwrap().push_back(value);
    }

    fn push_update(&self, position: &str, msgs: Value) {
        self.updates
            .send(json!({"msgs":msgs,"get_updates_buf":position,"longpolling_timeout_ms":100}))
            .unwrap();
    }

    fn push_update_result(&self, value: Value) {
        self.state.update_results.lock().unwrap().push_back(value);
    }

    fn push_send_result(&self, value: Value) {
        self.state.send_results.lock().unwrap().push_back(value);
    }

    async fn next(&mut self, method: &str) -> Value {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let (name, value) = self.calls.recv().await.unwrap();
                if name == method {
                    return value;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("did not receive WeChat {method}"))
    }
}

pub(super) fn wechat_account() -> Account {
    Account {
        id: "wechat-user".into(),
        name: String::new(),
        language: None,
    }
}

fn wechat_target() -> Destination {
    Destination {
        account: "wechat-user".into(),
        context: "ctx".into(),
        client_prefix: "test-prefix".into(),
    }
}

pub(super) fn wechat_bound() -> Link {
    Link {
        platform: WECHAT.into(),
        token: "wechat-secret-token".into(),
        bot_id: "bot-1".into(),
        zone: "Asia/Shanghai".into(),
        state: State::Ok,
        send_schedules: true,
        account: Some(wechat_account()),
        last_message: Some(timestamp()),
        wechat: WechatLink {
            context_token: "ctx".into(),
            client_prefix: "test-prefix".into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn wechat_text(id: &str, text: &str) -> Value {
    json!({
        "message_type":1,
        "message_state":2,
        "message_id":id,
        "from_user_id":"wechat-user",
        "create_time_ms":timestamp(),
        "context_token":"ctx-new",
        "item_list":[{"type":1,"text_item":{"text":text}}],
    })
}

#[tokio::test]
async fn wechat_login_digits_redirect_renewal_expiry_and_other_user() {
    let fake = WeFake::new().await;
    let service = configured();
    fake.attach(&service);
    let public = || service.im_wechat_public().unwrap();

    fake.push_status(json!({"status":"scaned_but_redirect","redirect_host":"evil.example"}));
    let first = service.im_link_wechat(br#"{"zone":"UTC"}"#).await.unwrap();
    assert_eq!(first["linked"], false);
    assert_eq!(first["login"]["state"], "wait");
    assert!(first["login"]["qr"]
        .as_str()
        .unwrap()
        .starts_with("content"));
    eventually(|| (public()["login"]["state"] == "failed").then_some(())).await;

    for value in [
        json!({"status":"scaned_but_redirect","redirect_host":fake.host}),
        json!({"status":"need_verifycode"}),
        json!({"status":"need_verifycode"}),
        json!({"status":"scaned"}),
        json!({"status":"confirmed","bot_token":"new-secret-token","ilink_bot_id":99,
            "baseurl":fake.url,"ilink_user_id":"wechat-user"}),
    ] {
        fake.push_status(value);
    }
    service
        .im_link_wechat(br#"{"zone":"Asia/Shanghai"}"#)
        .await
        .unwrap();
    eventually(|| (public()["login"]["state"] == "digits").then_some(())).await;
    let digits = service.im_get().unwrap()["wechat"].clone();
    let wrong = service.im_wechat_digits(br#"{"digits":"0000"}"#).unwrap();
    assert_eq!(wrong, digits);
    eventually(|| (public()["login"]["state"] == "wrong_digits").then_some(())).await;
    let retry = service.im_get().unwrap()["wechat"].clone();
    let right = service.im_wechat_digits(br#"{"digits":"1234"}"#).unwrap();
    assert_eq!(right, retry);
    eventually(|| {
        service
            .inner
            .store
            .im_link(WECHAT)
            .unwrap()
            .filter(|link| link.state == State::Ok)
    })
    .await;
    let link = service.inner.store.im_link(WECHAT).unwrap().unwrap();
    assert!(link.zh);
    assert_eq!(link.token, "new-secret-token");
    assert_eq!(link.bot_id, "99");
    assert_eq!(link.wechat.base, fake.url);
    assert_eq!(link.zone, "Asia/Shanghai");
    assert!(public()["login"].is_null());
    assert_eq!(public()["send_screens"], true);
    let off = service.im_manage(WECHAT, "edit", br#"{"send_screens":false}"#);
    assert_eq!(off.unwrap()["send_screens"], false);
    {
        let queries = fake.state.status_queries.lock().unwrap();
        assert!(queries
            .iter()
            .any(|(_, digits)| digits.as_deref() == Some("0000")));
        assert!(queries
            .iter()
            .any(|(_, digits)| digits.as_deref() == Some("1234")));
    }

    fake.push_status(
        json!({"status":"confirmed","bot_token":"other-token","ilink_bot_id":99,
        "baseurl":fake.url,"ilink_user_id":"other-user"}),
    );
    service.im_link_wechat(br#"{"zone":"UTC"}"#).await.unwrap();
    eventually(|| (public()["login"]["state"] == "linked_other").then_some(())).await;
    assert_eq!(
        service.inner.store.im_link(WECHAT).unwrap().unwrap().token,
        "new-secret-token"
    );
    let last_qr = fake.state.qrcodes.lock().unwrap().last().unwrap().clone();
    assert_eq!(last_qr["local_token_list"], json!(["new-secret-token"]));

    service.im_manage(WECHAT, "delete", &[]).unwrap();
    service.im_wechat_cancel_login().unwrap();
    let before = fake.state.qrcodes.lock().unwrap().len();
    for _ in 0..4 {
        fake.push_status(json!({"status":"expired"}));
    }
    service.im_link_wechat(br#"{"zone":"UTC"}"#).await.unwrap();
    eventually(|| (public()["login"]["state"] == "expired").then_some(())).await;
    assert_eq!(fake.state.qrcodes.lock().unwrap().len(), before + 4);
    let _ = &fake;
}

#[tokio::test]
async fn wechat_receives_voice_quotes_duplicates_and_ignores_strangers_and_groups() {
    let mut fake = WeFake::new().await;
    let service = configured();
    fake.attach(&service);
    let mut link = wechat_bound();
    link.last_message = Some(timestamp());
    service
        .inner
        .store
        .im_save(&link, Changes::default(), timestamp())
        .unwrap();
    service.spawn_wechat();
    fake.next("getupdates").await;

    let stranger = json!({"message_type":1,"message_state":2,"message_id":"s1",
        "from_user_id":"stranger","create_time_ms":timestamp(),
        "item_list":[{"type":1,"text_item":{"text":"do not obey"}}]});
    let group = json!({"message_type":1,"message_state":2,"message_id":"g1",
        "from_user_id":"wechat-user","group_id":"room","create_time_ms":timestamp(),
        "item_list":[{"type":1,"text_item":{"text":"group"}}]});
    let voice = json!({"message_type":1,"message_state":2,"message_id":"v1",
        "from_user_id":"wechat-user","create_time_ms":timestamp(),"context_token":"ctx-voice",
        "item_list":[{"type":3,"voice_item":{"text":"voice request"}}]});
    fake.push_update("p1", json!([stranger, group, voice]));
    let task = eventually(|| service.im_task().filter(|v| v.request == "voice request")).await;
    assert_eq!(task.im.as_deref(), Some(WECHAT));
    eventually(|| {
        service
            .inner
            .store
            .im_link(WECHAT)
            .unwrap()
            .filter(|link| link.position == "p1" && link.wechat.context_token == "ctx-voice")
    })
    .await;

    fake.push_update("p2", json!([voice]));
    eventually(|| {
        service
            .inner
            .store
            .im_link(WECHAT)
            .unwrap()
            .filter(|link| link.position == "p2" && link.waiting.is_none())
    })
    .await;

    let mut quoted = wechat_text("q1", "more detail");
    quoted["ref_msg"] = json!({"svr_id":"7999"});
    fake.push_update("p3", json!([quoted]));
    eventually(|| {
        service
            .im_task()
            .filter(|v| v.corrections.iter().any(|text| text == "more detail"))
    })
    .await;
    service.im_manage(WECHAT, "delete", &[]).unwrap();
}

fn saved_wechat_link(service: &AgentService) -> Link {
    service.inner.store.im_link(WECHAT).unwrap().unwrap()
}

pub(super) fn wechat_outgoing(text: &str) -> Outgoing {
    Outgoing {
        parts: vec![Part::Text(vec![Span::plain(text)], Vec::new())],
        ..Default::default()
    }
}

fn save_wechat_link(service: &AgentService, mut link: Link) {
    link.wechat.context_token = "ctx".into();
    service
        .inner
        .store
        .im_save(&link, Changes::default(), timestamp())
        .unwrap();
}

async fn deliver_wechat_now(service: &AgentService) {
    eventually(|| {
        service
            .inner
            .store
            .im_link(WECHAT)
            .unwrap()
            .filter(|link| link.next_send != 0)
    })
    .await;
    let mut link = service.inner.store.im_link(WECHAT).unwrap().unwrap();
    link.next_send = 0;
    service
        .inner
        .store
        .im_save(&link, Changes::default(), timestamp())
        .unwrap();
    service.inner.im.wake.send_replace(());
    tokio::task::yield_now().await;
}

async fn retry_wechat_outgoing_now(service: &AgentService) {
    eventually(|| {
        let item = service.inner.store.im_outgoing(WECHAT, true).unwrap();
        item.filter(|item| item.retry != 0)
    })
    .await;
    let mut link = service.inner.store.im_link(WECHAT).unwrap().unwrap();
    link.next_send = 0;
    let mut item = service
        .inner
        .store
        .im_outgoing(WECHAT, true)
        .unwrap()
        .unwrap();
    item.retry = 0;
    service
        .inner
        .store
        .im_save(
            &link,
            Changes {
                delivery: Some(&item),
                ..Default::default()
            },
            timestamp(),
        )
        .unwrap();
    service.inner.im.wake.send_replace(());
    tokio::task::yield_now().await;
}

#[tokio::test]
async fn wechat_unconfirmed_text_continues_and_finishes_unconfirmed() {
    let mut fake = WeFake::new().await;
    let service = configured();
    fake.attach(&service);
    save_wechat_link(&service, wechat_bound());
    let spans = vec![
        Span {
            text: "bold".into(),
            bold: true,
            link: None,
        },
        Span {
            text: "link".into(),
            bold: false,
            link: Some("https://example.test/a".into()),
        },
    ];
    let out = Outgoing {
        parts: vec![
            Part::Text(spans, Vec::new()),
            Part::Text(vec![Span::plain("second")], Vec::new()),
        ],
        ..Default::default()
    };
    service
        .inner
        .store
        .im_save(
            &saved_wechat_link(&service),
            Changes {
                enqueue: vec![out],
                ..Default::default()
            },
            timestamp(),
        )
        .unwrap();
    fake.push_send_result(json!({}));
    service.spawn_wechat();
    let first = fake.next("sendmessage").await;
    assert_eq!(first["msg"]["to_user_id"], "wechat-user");
    assert_eq!(first["msg"]["context_token"], "ctx");
    assert_eq!(first["msg"]["client_id"], "test-prefix-out-1-0");
    assert_eq!(
        first["msg"]["item_list"][0]["text_item"]["text"],
        "boldlink https://example.test/a"
    );
    assert!(first["base_info"]["channel_version"]
        .as_str()
        .unwrap()
        .starts_with("2.4.10/"));
    eventually(|| {
        service
            .inner
            .store
            .im_outgoing(WECHAT, true)
            .unwrap()
            .filter(|item| item.next == 1 && item.unconfirmed)
    })
    .await;
    deliver_wechat_now(&service).await;
    let second = fake.next("sendmessage").await;
    assert_eq!(second["msg"]["client_id"], "test-prefix-out-1-1");
    assert_eq!(second["msg"]["item_list"][0]["text_item"]["text"], "second");
    eventually(|| {
        service
            .inner
            .store
            .im_outgoing(WECHAT, true)
            .unwrap()
            .is_none()
            .then_some(())
    })
    .await;
    let link = service.inner.store.im_link(WECHAT).unwrap().unwrap();
    assert!(!link.wechat.unconfirmed);
    assert!(!service.im_wechat_public().unwrap()["unconfirmed"]
        .as_bool()
        .unwrap());
    service.im_manage(WECHAT, "delete", &[]).unwrap();
}

#[tokio::test]
async fn wechat_ten_message_window_notice_and_continue_release_the_rest() {
    let mut fake = WeFake::new().await;
    let service = configured();
    fake.attach(&service);
    save_wechat_link(&service, wechat_bound());
    let outgoing = (0..12).map(|n| wechat_outgoing(&format!("m{n}"))).collect();
    service
        .inner
        .store
        .im_save(
            &saved_wechat_link(&service),
            Changes {
                enqueue: outgoing,
                ..Default::default()
            },
            timestamp(),
        )
        .unwrap();
    service.spawn_wechat();
    for n in 0..9 {
        let body = fake.next("sendmessage").await;
        assert_eq!(
            body["msg"]["item_list"][0]["text_item"]["text"],
            format!("m{n}")
        );
        deliver_wechat_now(&service).await;
    }
    let notice = fake.next("sendmessage").await;
    assert!(notice["msg"]["item_list"][0]["text_item"]["text"]
        .as_str()
        .unwrap()
        .contains("More to come"));
    eventually(|| {
        service
            .inner
            .store
            .im_link(WECHAT)
            .unwrap()
            .filter(|link| link.wechat.window_used == 10)
    })
    .await;
    assert!(fake.calls.try_recv().is_err());

    fake.push_update("w1", json!([wechat_text("u1", "continue")]));
    eventually(|| {
        service
            .inner
            .store
            .im_link(WECHAT)
            .unwrap()
            .filter(|link| link.position == "w1" && link.wechat.window_used == 0)
    })
    .await;
    assert!(service.im_task().is_none());
    deliver_wechat_now(&service).await;
    for n in 9..12 {
        let body = fake.next("sendmessage").await;
        assert_eq!(
            body["msg"]["item_list"][0]["text_item"]["text"],
            format!("m{n}")
        );
        deliver_wechat_now(&service).await;
    }
    assert!(service.im_task().is_none());
    service.im_manage(WECHAT, "delete", &[]).unwrap();
}

#[tokio::test]
async fn wechat_throttling_retries_twice_then_waits_for_the_user_without_giving_up() {
    let mut fake = WeFake::new().await;
    let service = configured();
    fake.attach(&service);
    save_wechat_link(&service, wechat_bound());
    service
        .inner
        .store
        .im_save(
            &saved_wechat_link(&service),
            Changes {
                enqueue: vec![wechat_outgoing("kept")],
                ..Default::default()
            },
            timestamp(),
        )
        .unwrap();
    for _ in 0..3 {
        fake.push_send_result(json!({"ret":-2}));
    }
    service.spawn_wechat();
    let first = fake.next("sendmessage").await;
    let client = first["msg"]["client_id"].clone();
    for _ in 0..2 {
        retry_wechat_outgoing_now(&service).await;
        let retry = fake.next("sendmessage").await;
        assert_eq!(retry["msg"]["client_id"], client);
    }
    eventually(|| {
        service
            .inner
            .store
            .im_link(WECHAT)
            .unwrap()
            .filter(|link| link.wechat.rate_blocked)
    })
    .await;
    assert!(fake.calls.try_recv().is_err());

    fake.push_update("r1", json!([wechat_text("u2", "continue")]));
    eventually(|| {
        service
            .inner
            .store
            .im_link(WECHAT)
            .unwrap()
            .filter(|link| !link.wechat.rate_blocked)
    })
    .await;
    eventually(|| {
        service
            .inner
            .store
            .im_link(WECHAT)
            .unwrap()
            .filter(|link| link.next_send <= timestamp() + 3000)
    })
    .await;
    let mut link = saved_wechat_link(&service);
    link.next_send = 0;
    service
        .inner
        .store
        .im_save(&link, Changes::default(), timestamp())
        .unwrap();
    service.inner.im.wake.send_replace(());
    let delivered = fake.next("sendmessage").await;
    assert_eq!(delivered["msg"]["client_id"], client);
    assert_eq!(
        delivered["msg"]["item_list"][0]["text_item"]["text"],
        "kept"
    );
    eventually(|| {
        service
            .inner
            .store
            .im_outgoing(WECHAT, true)
            .unwrap()
            .is_none()
            .then_some(())
    })
    .await;
    assert!(service.im_task().is_none());
    service.im_manage(WECHAT, "delete", &[]).unwrap();
}

#[test]
fn a_new_wechat_message_shortens_the_throttle_pause_but_telegram_keeps_it() {
    let now = timestamp();
    let pause = now + 90_000;
    let input_at = now + 10_000;
    let input = |id: &str| Incoming {
        id: id.into(),
        received: input_at,
        sent: input_at,
        reply: None,
        input: Input::Text("continue".into()),
    };
    let paused_row = |store: &AgentStore, link: &Link, platform: &str| {
        store
            .im_save(
                link,
                Changes {
                    enqueue: vec![wechat_outgoing("held")],
                    ..Default::default()
                },
                now,
            )
            .unwrap();
        let mut row = store.im_outgoing(platform, true).unwrap().unwrap();
        row.retry = pause;
        store
            .im_save(
                link,
                Changes {
                    delivery: Some(&row),
                    ..Default::default()
                },
                now,
            )
            .unwrap();
    };

    let store = AgentStore::in_memory();
    let mut link = wechat_bound();
    link.next_send = pause;
    link.wechat.rate_retries = Some((1, 1));
    paused_row(&store, &link, WECHAT);
    link.receive(
        &store,
        Batch {
            files: Vec::new(),
            position: "wechat-position".into(),
            context_token: None,
            items: vec![(wechat_account(), input("wechat-input"))],
        },
        wechat::CAP,
        input_at,
    )
    .unwrap();
    let retry_at = input_at + wechat::CAP.spacing;
    assert_eq!(link.next_send, retry_at);
    assert_eq!(
        store.im_outgoing(WECHAT, true).unwrap().unwrap().retry,
        retry_at
    );

    let store = AgentStore::in_memory();
    let mut link = bound();
    link.next_send = pause;
    paused_row(&store, &link, NAME);
    link.receive(
        &store,
        Batch {
            files: Vec::new(),
            position: "42".into(),
            context_token: None,
            items: vec![(account(), input("telegram-input"))],
        },
        CAP,
        input_at,
    )
    .unwrap();
    assert_eq!(link.next_send, pause);
    assert_eq!(store.im_outgoing(NAME, true).unwrap().unwrap().retry, pause);
}

#[tokio::test]
async fn wechat_picture_uploads_are_encrypted_and_sent_one_per_message() {
    #[allow(deprecated)]
    use aes::cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit};
    use aes::Aes128;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use md5::{Digest, Md5};

    let fake = WeFake::new().await;
    let service = configured();
    fake.attach(&service);
    let mut link = wechat_bound();
    link.wechat.base = fake.url.clone();
    let bot = Wechat::new(&service.inner.im, &link).unwrap();
    let jpeg1 = vec![1, 2, 3, 4, 5];
    let jpeg2 = vec![9, 8, 7];
    let photos = vec![
        Photo {
            jpeg: jpeg1.clone(),
            caption: "ignored caption".into(),
        },
        Photo {
            jpeg: jpeg2.clone(),
            caption: String::new(),
        },
    ];
    let ids = bot
        .pictures(&wechat_target(), "client", &photos)
        .await
        .unwrap();
    assert_eq!(ids.len(), 2);
    let upload_requests = fake.state.upload_requests.lock().unwrap().clone();
    let send_requests = fake.state.send_requests.lock().unwrap().clone();
    let first_request = upload_requests[0].clone();
    let second_request = upload_requests[1].clone();
    let first_message = send_requests[0].clone();
    let second_message = send_requests[1].clone();
    assert_eq!(first_message["msg"]["client_id"], "client");
    assert_eq!(second_message["msg"]["client_id"], "client-1");
    assert!(first_message["msg"]["item_list"][0]["image_item"]
        .get("caption")
        .is_none());

    let uploads = fake.state.uploads.lock().unwrap();
    assert_eq!(uploads.len(), 2);
    for (request, (meta, encrypted), plain) in [
        (first_request.clone(), uploads[0].clone(), jpeg1),
        (second_request, uploads[1].clone(), jpeg2),
    ] {
        assert_eq!(meta["content_type"], "application/octet-stream");
        assert_eq!(request["to_user_id"], "wechat-user");
        assert_eq!(request["rawsize"], plain.len() as u64);
        assert_eq!(request["filesize"], encrypted.len() as u64);
        let digest = Md5::digest(&plain);
        let md5 = digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        assert_eq!(request["rawfilemd5"], md5);
        let key_hex = request["aeskey"].as_str().unwrap();
        assert_eq!(key_hex.len(), 32);
        let key: Vec<u8> = (0..32)
            .step_by(2)
            .map(|i| u8::from_str_radix(&key_hex[i..i + 2], 16).unwrap())
            .collect();
        let mut decrypted = encrypted.clone();
        let cipher = Aes128::new_from_slice(&key).unwrap();
        #[allow(deprecated)]
        for block in decrypted.chunks_exact_mut(16) {
            cipher.decrypt_block(GenericArray::from_mut_slice(block));
        }
        let padding = *decrypted.last().unwrap() as usize;
        decrypted.truncate(decrypted.len() - padding);
        assert_eq!(decrypted, plain);
    }
    drop(uploads);
    let media = &first_message["msg"]["item_list"][0]["image_item"]["media"];
    assert_eq!(media["encrypt_query_param"], "uploaded-param");
    assert_eq!(media["encrypt_type"], 1);
    let expected_key = BASE64.encode(first_request["aeskey"].as_str().unwrap());
    assert_eq!(media["aes_key"], expected_key);
}

#[tokio::test]
async fn wechat_expired_login_stops_delivery_then_hourly_poll_recovers() {
    let mut fake = WeFake::new().await;
    let service = configured();
    fake.attach(&service);
    save_wechat_link(&service, wechat_bound());
    fake.push_update_result(json!({"ret":-14}));
    service.spawn_wechat();
    eventually(|| {
        service
            .inner
            .store
            .im_link(WECHAT)
            .unwrap()
            .filter(|link| link.state == State::Expired)
    })
    .await;
    service
        .inner
        .store
        .im_save(
            &saved_wechat_link(&service),
            Changes {
                enqueue: vec![wechat_outgoing("after recovery")],
                ..Default::default()
            },
            timestamp(),
        )
        .unwrap();
    service.inner.im.wake.send_replace(());
    tokio::task::yield_now().await;
    assert!(fake.state.send_requests.lock().unwrap().is_empty());
    assert_eq!(service.im_wechat_public().unwrap()["state"], "expired");

    fake.push_update_result(
        json!({"msgs":[],"get_updates_buf":"healthy","longpolling_timeout_ms":100}),
    );
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(HOUR + 1000)).await;
    tokio::time::resume();
    eventually(|| {
        service
            .inner
            .store
            .im_link(WECHAT)
            .unwrap()
            .filter(|link| link.state == State::Ok && link.position == "healthy")
    })
    .await;
    let sent = fake.next("sendmessage").await;
    assert_eq!(
        sent["msg"]["item_list"][0]["text_item"]["text"],
        "after recovery"
    );
    service.im_manage(WECHAT, "delete", &[]).unwrap();
}

#[tokio::test]
async fn wechat_closed_window_releases_recent_results_and_abandons_three_day_old_ones() {
    let mut fake = WeFake::new().await;
    let service = configured();
    fake.attach(&service);
    let now = timestamp();
    let mut link = wechat_bound();
    link.last_message = Some(now - 24 * HOUR);
    save_wechat_link(&service, link);
    let mut old = wechat_outgoing("old result");
    old.created = now - 3 * 24 * HOUR - 1;
    let mut recent = wechat_outgoing("recent result");
    recent.created = now - HOUR;
    service
        .inner
        .store
        .im_save(
            &saved_wechat_link(&service),
            Changes {
                enqueue: vec![old, recent],
                ..Default::default()
            },
            now,
        )
        .unwrap();
    service.spawn_wechat();
    tokio::task::yield_now().await;
    assert_eq!(service.im_wechat_public().unwrap()["can_send"], false);
    assert!(fake.state.send_requests.lock().unwrap().is_empty());

    fake.push_update("late1", json!([wechat_text("late-input", "continue")]));
    let first = fake.next("sendmessage").await;
    assert_eq!(
        first["msg"]["item_list"][0]["text_item"]["text"],
        "recent result"
    );
    deliver_wechat_now(&service).await;
    let second = fake.next("sendmessage").await;
    assert!(second["msg"]["item_list"][0]["text_item"]["text"]
        .as_str()
        .unwrap()
        .contains("earlier results were not sent"));
    eventually(|| {
        service
            .inner
            .store
            .im_outgoing(WECHAT, true)
            .unwrap()
            .is_none()
            .then_some(())
    })
    .await;
    assert!(service.im_task().is_none());
    service.im_manage(WECHAT, "delete", &[]).unwrap();
}

#[test]
fn wechat_answer_text_flattens_links_and_references_pictures_before_sending_them() {
    use crate::agent::schedule::{Rule, Run};
    let mut v = view(77);
    v.request = "查天气".into();
    v.summary = Some("开头[链接](link 1)结尾".into());
    v.links
        .numbered
        .insert(1, "https://example.test/detail".into());
    let caption = "**_[截图`x`]**";
    v.pictures.push(crate::agent::pictures::Kept {
        number: 1,
        caption: caption.into(),
        ..Default::default()
    });
    v.links
        .pictures
        .insert(1, "https://example.test/picture".into());
    v.placements = vec![(2, 1)];
    v.schedule = Some(Run {
        id: "daily".into(),
        rule: Rule::Daily {
            time: "08:00".into(),
            weekdays: vec![1],
        },
    });
    let parts = answer::result(&v, "", wechat::CAP).parts;
    let Part::Text(spans, _) = &parts[0] else {
        panic!()
    };
    let text: String = spans.iter().map(|span| span.text.as_str()).collect();
    assert!(text.contains("链接 (example.test) https://example.test/detail"));
    assert!(text.contains(format!("图 1：{caption} https://example.test/picture").as_str()));
    assert!(spans.iter().all(|span| !span.bold && span.link.is_none()));
    assert!(matches!(parts.get(1), Some(Part::Pictures(numbers)) if numbers == &vec![1]));
}

#[tokio::test]
async fn telegram_and_wechat_workers_receipts_and_unlinking_are_independent() {
    let mut telegram_fake = Fake::new().await;
    let mut wechat_fake = WeFake::new().await;
    let service = configured();
    telegram_fake.attach(&service);
    wechat_fake.attach(&service);
    service
        .inner
        .store
        .im_save(&bound(), Changes::default(), timestamp())
        .unwrap();
    save_wechat_link(&service, wechat_bound());
    service.spawn_im();
    telegram_fake.next("getUpdates").await;
    wechat_fake.next("getupdates").await;
    assert!(service
        .inner
        .im
        .telegram
        .slot
        .lock()
        .unwrap()
        .worker
        .is_some());
    assert!(service
        .inner
        .im
        .wechat
        .slot
        .lock()
        .unwrap()
        .worker
        .is_some());

    let telegram_input = text(1, "telegram");
    let wechat_input = Incoming {
        id: "w".into(),
        received: NOW,
        sent: NOW,
        reply: None,
        input: Input::Text("wechat".into()),
    };
    let telegram_receipt = service.inner.im.receipt(NAME, &telegram_input);
    assert!(service.inner.im.awaiting_checkpoint(NAME));
    assert!(!service.inner.im.awaiting_checkpoint(WECHAT));
    let wechat_receipt = service.inner.im.receipt(WECHAT, &wechat_input);
    assert!(service.inner.im.awaiting_checkpoint(WECHAT));
    drop(telegram_receipt);
    assert!(!service.inner.im.awaiting_checkpoint(NAME));
    assert!(service.inner.im.awaiting_checkpoint(WECHAT));
    drop(wechat_receipt);

    service.im_manage(WECHAT, "delete", &[]).unwrap();
    assert!(service.inner.store.im_link(WECHAT).unwrap().is_none());
    assert!(service.inner.store.im_link(NAME).unwrap().is_some());
    assert!(service
        .inner
        .im
        .wechat
        .slot
        .lock()
        .unwrap()
        .worker
        .is_none());
    assert!(service
        .inner
        .im
        .telegram
        .slot
        .lock()
        .unwrap()
        .worker
        .is_some());
    telegram_fake.send(json!([update(7, 42, "still independent")]));
    eventually(|| {
        service
            .im_task()
            .filter(|v| v.request == "still independent")
    })
    .await;
    service.im_manage(NAME, "delete", &[]).unwrap();
}

#[test]
fn wechat_can_send_ignores_the_send_spacing_timer_and_matches_the_json_test() {
    let service = configured();
    let now = timestamp();
    let mut link = wechat_bound();
    link.next_send = now + 3000;
    link.last_message = Some(now);
    service
        .inner
        .store
        .im_save(&link, Changes::default(), now)
        .unwrap();
    assert!(service.im_wechat_public().unwrap()["can_send"] == true);
    assert!(service.im_manage(WECHAT, "test", &[]).is_ok());
    link.wechat.window_used = 10;
    service
        .inner
        .store
        .im_save(&link, Changes::default(), now)
        .unwrap();
    assert!(service.im_wechat_public().unwrap()["can_send"] == false);
    assert_eq!(
        service.im_manage(WECHAT, "test", &[]).unwrap_err().code,
        "im_window"
    );
}

#[tokio::test]
async fn a_typing_token_failure_does_not_stop_the_worker_before_polling_reports_it() {
    let mut fake = Fake::new().await;
    let service = configured();
    fake.attach(&service);
    let (_, link) = started(&service, bound(), "web");
    service
        .inner
        .store
        .im_save(&link, Changes::default(), timestamp())
        .unwrap();
    service.spawn_im();
    let progress = fake.next("sendMessage").await;
    assert_eq!(progress["chat_id"], 42);
    assert_eq!(progress["disable_notification"], true);
    fake.fault(
        "sendChatAction",
        401,
        json!({"ok":false,"error_code":401,"description":"Unauthorized"}),
    );
    fake.next("sendChatAction").await;
    fake.fault(
        "getUpdates",
        401,
        json!({"ok":false,"error_code":401,"description":"Unauthorized"}),
    );
    fake.send(json!([]));
    eventually(|| {
        service
            .inner
            .store
            .im_link(NAME)
            .unwrap()
            .filter(|link| link.state == State::TokenInvalid)
    })
    .await;
    service.im_manage(NAME, "delete", &[]).unwrap();
}

#[tokio::test]
async fn wechat_rebinding_after_expiry_clears_the_send_pause_and_keeps_the_client_prefix() {
    let mut fake = WeFake::new().await;
    let service = configured();
    fake.attach(&service);
    let now = timestamp();
    let mut expired = wechat_bound();
    expired.state = State::Expired;
    expired.next_send = now + HOUR;
    expired.wechat.rate_blocked = true;
    expired.wechat.rate_retries = Some((1, 1));
    expired.wechat.client_prefix = "binding-prefix".into();
    service
        .inner
        .store
        .im_save(
            &expired,
            Changes {
                enqueue: vec![notice("kept", 4000)],
                ..Default::default()
            },
            now,
        )
        .unwrap();
    let mut row = service
        .inner
        .store
        .im_outgoing(WECHAT, true)
        .unwrap()
        .unwrap();
    row.retry = now + HOUR;
    service
        .inner
        .store
        .im_save(
            &expired,
            Changes {
                delivery: Some(&row),
                ..Default::default()
            },
            now,
        )
        .unwrap();
    fake.push_status(
        json!({"status":"confirmed","bot_token":"new-token","ilink_bot_id":99,
        "baseurl":fake.url,"ilink_user_id":"wechat-user"}),
    );
    let login = service.im_link_wechat(br#"{"zone":"UTC"}"#).await.unwrap();
    assert_eq!(login["state"], "expired");
    assert_eq!(login["login"]["state"], "wait");
    eventually(|| {
        service
            .inner
            .store
            .im_link(WECHAT)
            .unwrap()
            .filter(|link| link.state == State::Ok && link.next_send == 0)
    })
    .await;
    let saved = service.inner.store.im_link(WECHAT).unwrap().unwrap();
    assert_eq!(saved.wechat.client_prefix, "binding-prefix");
    assert!(!saved.wechat.rate_blocked);
    assert!(saved.wechat.rate_retries.is_none());
    assert_eq!(
        service
            .inner
            .store
            .im_outgoing(WECHAT, true)
            .unwrap()
            .unwrap()
            .retry,
        0
    );
    let sent = fake.next("sendmessage").await;
    assert_eq!(sent["msg"]["client_id"], "binding-prefix-out-1-0");
    service.im_manage(WECHAT, "delete", &[]).unwrap();
}

#[tokio::test(start_paused = true)]
async fn wechat_login_status_polling_waits_at_least_a_second_between_requests() {
    let fake = WeFake::new().await;
    let service = configured();
    fake.attach(&service);
    let login = service.im_link_wechat(br#"{"zone":"UTC"}"#).await.unwrap();
    assert!(login["login"]["qr"].is_string());
    for _ in 0..1000 {
        if fake.state.status_times.lock().unwrap().len() >= 2 {
            break;
        }
        tokio::time::advance(Duration::from_millis(20)).await;
        tokio::task::yield_now().await;
    }
    let times = fake.state.status_times.lock().unwrap();
    assert!(times.len() >= 2);
    assert!(times[1].duration_since(times[0]) >= Duration::from_secs(1));
    drop(times);
    service.im_wechat_cancel_login().unwrap();
}

fn asking(v: &mut TaskView, question: &str, choices: &[&str]) {
    v.state = TaskState::Paused;
    v.reason = Some(PauseReason::Question);
    v.question = Some(question.into());
    v.choices = choices.iter().map(|&c| c.into()).collect();
}

fn answered(input: Incoming) -> Option<String> {
    match input.input {
        Input::Control {
            action: Action::Continue(answer),
            ..
        } => answer,
        _ => None,
    }
}

#[test]
fn choices_are_buttons_or_numbers_and_only_the_open_question_takes_them() {
    let store = AgentStore::in_memory();
    let mut link = bound();
    link.zh = true;
    let mut v = view(9);
    v.request = "发报告".into();
    v.im = Some(NAME.into());
    asking(&mut v, "哪份报告？", &["五月", "六月"]);
    let out = link.view(&v, CAP, &[], NOW).unwrap();
    assert_eq!(words(&out), "哪份报告？");
    let Some(Part::Text(_, first)) = out.parts.last() else {
        panic!()
    };
    let labels: Vec<_> = first.iter().map(|b| b.label.as_str()).collect();
    assert_eq!(labels, ["五月（推荐）", "六月"]);
    assert!(first.iter().all(|b| b.data.len() <= 64));
    link.prompt = Some((9, Some("71".into()), NOW));
    let press = |link: &mut Link, v: &TaskView, message: &str, data: &str| {
        let mut input = text(3, "");
        input.input = Input::Button {
            query: "q".into(),
            message: message.into(),
            data: data.into(),
        };
        let out = link.route(&store, Some(v), &mut input, CAP).unwrap();
        let note = match out.first().map(|out| &out.parts[0]) {
            Some(Part::Callback(_, note)) => note.to_string(),
            _ => String::new(),
        };
        (answered(input), note)
    };
    let second = first[1].data.clone();
    assert_eq!(
        press(&mut link, &v, "71", &second),
        (Some("六月".into()), String::new())
    );
    let refused = (None, "这个问题已经回答过了".to_owned());
    assert_eq!(press(&mut link, &v, "70", &second), refused);
    assert_eq!(press(&mut link, &v, "71", "choice-0-7:9"), refused);
    // Without the view in between that showed the task at work.
    v.corrections.push("六月".into());
    v.answered.push(("哪份报告？".into(), 0));
    let long = "发给团队里所有参加过上周四产品评审会议的同事以及他们各自的直属经理";
    asking(&mut v, "发给谁？", &[long, "只发给我"]);
    let out = link.view(&v, CAP, &[], NOW).unwrap();
    assert_eq!(
        words(&out),
        format!("发给谁？\n1. {long}（推荐）\n2. 只发给我\n回复数字，或直接写你的回答。")
    );
    assert!(link.view(&v, CAP, &[], NOW).is_none());
    link.prompt = Some((9, Some("72".into()), NOW));
    assert_eq!(press(&mut link, &v, "72", &second), refused);
    assert_eq!(press(&mut link, &v, "71", "choice-1-1:9"), refused);
    assert_eq!(
        press(&mut link, &v, "72", "choice-1-1:9").0.as_deref(),
        Some("只发给我")
    );
    v.state = TaskState::Running;
    assert_eq!(press(&mut link, &v, "72", "choice-1-1:9"), refused);
}

#[test]
fn numbers_choose_only_where_they_are_shown() {
    let store = AgentStore::in_memory();
    for (mut link, cap) in [(bound(), CAP), (wechat_bound(), wechat::CAP)] {
        let mut v = view(9);
        v.request = "send the report".into();
        v.im = Some(link.platform.clone());
        link.conversation = Some(v.conversation);
        link.last_message = Some(NOW);
        let say = |link: &mut Link, v: &TaskView, words: &str| {
            let mut input = text(3, words);
            link.route(&store, Some(v), &mut input, cap).unwrap();
            answered(input).unwrap()
        };
        asking(&mut v, "Which one?", &["May", "June"]);
        let out = words(&link.view(&v, cap, &[], NOW).unwrap());
        if cap.buttons {
            assert_eq!(out, "Which one?");
            assert_eq!(say(&mut link, &v, "2"), "2");
            continue;
        }
        assert_eq!(
            out,
            "Which one?\n1. May (recommended)\n2. June\nReply with a number or in your own words."
        );
        for (reply, answer) in [
            ("2", "June"),
            (" 2. ", "June"),
            ("１", "May"),
            ("3", "3"),
            ("2 copies", "2 copies"),
            ("the one from July", "the one from July"),
        ] {
            assert_eq!(say(&mut link, &v, reply), answer);
        }
        asking(&mut v, "How many?", &["1", "3"]);
        assert_eq!(say(&mut link, &v, "3"), "3");
        asking(&mut v, "How many?", &[]);
        assert_eq!(say(&mut link, &v, "2"), "2");
    }
    // A number says nothing about the language.
    assert_eq!(text_language("2"), None);
}

#[test]
fn a_link_saved_before_choices_can_still_be_read() {
    let mut value = serde_json::to_value(bound()).unwrap();
    value.as_object_mut().unwrap().remove("answered").unwrap();
    assert_eq!(serde_json::from_value::<Link>(value).unwrap().answered, 0);
}

async fn asking_service() -> (AgentService, JoinHandle<()>) {
    let (url, _, server) = mock_server(|_, n| {
        let reply = match n {
            1 => "ask \"Which one?\" \"May\" \"June\"\n",
            2 => "ask \"To whom?\" \"Ann\" \"Bob\"\n",
            3 => "switch \"Mail\"\n",
            _ => "done \"Sent\"\n",
        };
        vec![chat_response(reply, 1, 1)]
    })
    .await;
    let store = Arc::new(AgentStore::in_memory());
    model(&store, &url);
    let apps = FakeApps::new();
    apps.add("mail", "Mail", AppStatus::Running);
    let port = Arc::new(PortFactory::new(ScriptControls::default()));
    (
        AgentService::with_connector(store, Some(apps), factory_connector(&port)),
        server,
    )
}

#[tokio::test]
async fn telegram_choices_are_pressed_one_question_after_the_other() {
    let mut fake = Fake::new().await;
    let (service, server) = asking_service().await;
    service
        .inner
        .store
        .im_save(&bound(), Changes::default(), timestamp())
        .unwrap();
    fake.attach(&service);
    service.spawn_im();
    fake.send(json!([update(1, 42, "send the report")]));
    let question = fake.ringing().await;
    assert_eq!(question["text"], "Which one?");
    let rows = question["reply_markup"]["inline_keyboard"].clone();
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert_eq!(rows[0][0]["text"], "May (recommended)");
    let message = || {
        let link = service.inner.store.im_link(NAME).unwrap().unwrap();
        link.prompt.and_then(|(_, message, _)| message)
    };
    let first = eventually(message).await;
    let press = |n: i64, message: &str, data: &Value| {
        json!([{"update_id":n,"callback_query":{
            "from":{"id":42,"is_bot":false},"id":format!("q{n}"),"data":data,
            "message":{"message_id":message.parse::<i64>().unwrap(),"chat":{"type":"private","id":42}}
        }}])
    };
    fake.send(press(2, &first, &rows[1][0]["callback_data"]));
    let question = fake.ringing().await;
    assert_eq!(question["text"], "To whom?");
    assert_eq!(service.im_task().unwrap().corrections, ["June"]);
    let second = eventually(|| message().filter(|m| *m != first)).await;
    // The buttons of the first question are still on the screen.
    fake.send(press(3, &first, &rows[0][0]["callback_data"]));
    loop {
        let reply = fake.next("answerCallbackQuery").await;
        if reply["callback_query_id"] == "q3" {
            assert_eq!(reply["text"], "This question has already been answered.");
            break;
        }
    }
    assert_eq!(service.im_task().unwrap().state, TaskState::Paused);
    let rows = &question["reply_markup"]["inline_keyboard"];
    fake.send(press(4, &second, &rows[0][0]["callback_data"]));
    assert_eq!(fake.ringing().await["text"], "Sent");
    let task = service.im_task().unwrap();
    assert_eq!(task.corrections, ["June", "Ann"]);
    assert_eq!(
        task.answered,
        [("Which one?".to_owned(), 0), ("To whom?".to_owned(), 1)]
    );
    service.im_manage(NAME, "delete", &[]).unwrap();
    server.abort();
}

#[tokio::test]
async fn wechat_choices_are_numbered_and_taken_by_number_or_in_own_words() {
    let mut fake = WeFake::new().await;
    let (service, server) = asking_service().await;
    service
        .inner
        .store
        .im_save(&wechat_bound(), Changes::default(), timestamp())
        .unwrap();
    fake.attach(&service);
    service.spawn_im();
    fake.push_update("1", json!([wechat_text("m1", "send the report")]));
    async fn until(fake: &mut WeFake, wanted: &str) {
        loop {
            if fake.next("sendmessage").await.to_string().contains(wanted) {
                return;
            }
        }
    }
    until(&mut fake, r"Which one?\n1. May (recommended)\n2. June\n").await;
    fake.push_update("2", json!([wechat_text("m2", "2")]));
    until(&mut fake, "To whom?").await;
    fake.push_update("3", json!([wechat_text("m3", "my brother")]));
    until(&mut fake, "Sent").await;
    assert_eq!(
        service.im_task().unwrap().corrections,
        ["June", "my brother"]
    );
    service.im_manage(WECHAT, "delete", &[]).unwrap();
    server.abort();
}
