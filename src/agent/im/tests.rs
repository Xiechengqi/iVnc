use super::*;
use crate::agent::{
    run::tests::{
        chat_response, factory_connector, mock_server, picture, FakeApps, PortFactory,
        ScriptControls,
    },
    store::parse_patch,
    task::{Target, TaskMachine, TaskSettings},
};
use crate::apps::app::AppStatus;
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

const TOKEN: &str = "12245:PRIVATE_bot_token";
const NOW: u64 = 1_798_761_600_000;
const CAP: Capabilities = Capabilities {
    update: true,
    buttons: true,
    max_length: 4096,
    any_time: true,
};

fn account() -> Account {
    Account {
        id: 42,
        name: "Alex".into(),
        language: None,
    }
}
fn bound() -> Link {
    Link {
        platform: NAME.into(),
        bot_id: 12245,
        bot_name: "test_bot".into(),
        token: TOKEN.into(),
        zone: "Asia/Shanghai".into(),
        state: State::Ok,
        send_schedules: true,
        account: Some(account()),
        ..Default::default()
    }
}
fn text(id: i64, s: &str) -> Incoming {
    Incoming {
        id: id.to_string(),
        input: Input::Text(s.into()),
        received: NOW,
        sent: NOW,
        reply: None,
    }
}
fn accept(link: &mut Link, service: &AgentService, input: Incoming) {
    let offset = link.offset + 1;
    let now = input.received;
    link.receive(
        &service.inner.store,
        Batch {
            offset,
            items: vec![(account(), input)],
        },
        CAP,
        now,
    )
    .unwrap();
    link.drain(service, CAP, now).unwrap();
}
fn words(out: &Outgoing) -> String {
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
fn configured() -> AgentService {
    let store = Arc::new(AgentStore::in_memory());
    model(&store, "http://127.0.0.1:1");
    idle(store)
}
fn view(id: u64) -> TaskView {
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
struct Fake {
    url: String,
    updates: mpsc::UnboundedSender<Value>,
    calls: mpsc::UnboundedReceiver<(String, Value)>,
    faults: Faults,
    proxy_auth: ProxyAuth,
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
        let ids = Arc::new(AtomicI64::new(1000));
        let router = Router::new().route(
            "/{token}/{method}",
            post(
                move |Path((_token, method)): Path<(String, String)>,
                      headers: HeaderMap,
                      bytes: Bytes| {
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
                        observed.send((method.clone(), body)).ok();
                        {
                            let mut q = script.lock().unwrap();
                            if q.front().is_some_and(|(name, _, _)| name == &method) {
                                let (_, code, json) = q.pop_front().unwrap();
                                return (StatusCode::from_u16(code).unwrap(), Json(json));
                            }
                        }
                        let result = match method.as_str() {
                            "getMe" => json!({"id":12245,"username":"test_bot","is_bot":true}),
                            "getWebhookInfo" => json!({"url":""}),
                            "getUpdates" => inbox.lock().await.recv().await.unwrap_or(json!([])),
                            "sendMessage" | "sendPhoto" | "sendDocument" => {
                                json!({"message_id":ids.fetch_add(1,Ordering::SeqCst)})
                            }
                            "sendMediaGroup" => json!([{"message_id":31},{"message_id":32}]),
                            _ => json!(true),
                        };
                        (StatusCode::OK, Json(json!({"ok":true,"result":result})))
                    }
                },
            ),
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
            server,
        }
    }

    fn attach(&self, s: &AgentService) {
        s.inner.im.api.set(self.url.clone()).unwrap();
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
    assert!(hub.slot.lock().unwrap().worker.is_none());
    assert!(!service.inner.store.has_im_link().unwrap());
    assert_eq!(
        service.im_manage("get", &[]).unwrap()["telegram"]["state"],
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
        let fresh = service.im_manage("code", &[]).unwrap();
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
        let data = service.im_manage("get", &[]).unwrap();
        let info = &data["telegram"];
        assert_eq!(info["account_name"], "Alex");
        assert_eq!(info["state"], "ok");
        assert!(info.get("pairing_link").is_none());
        assert!(service.im_manage("code", &[]).is_err());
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
        service.im_manage("test", &[]).unwrap();
        assert!(fake.ringing().await["text"]
            .as_str()
            .unwrap()
            .contains("Test"));
        let data = service
            .im_manage("edit", br#"{"send_schedules":false}"#)
            .unwrap();
        assert_eq!(data["send_schedules"], false);
        service.im_manage("delete", &[]).unwrap();
        assert!(hub.slot.lock().unwrap().worker.is_none());
        assert!(!service.inner.store.has_im_link().unwrap());
        assert!(service.inner.store.im_outgoing(NAME).unwrap().is_none());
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
                offset: n,
                items: vec![(
                    Account {
                        id: n,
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
    assert!(store.im_outgoing("test").unwrap().is_none());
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
        bot_id: 12245,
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
    service.im_manage("delete", &[]).unwrap();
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
    fake.next("sendPhoto").await;
    service.im_manage("delete", &[]).unwrap();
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
                offset: 19,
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
        assert_eq!(link.offset, 19);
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
    assert!(words(&store.im_outgoing(NAME).unwrap().unwrap()).contains("restarted"));
    assert!(!std::fs::read(dir.path().join("agent.db"))
        .unwrap()
        .windows(TOKEN.len())
        .any(|s| s == TOKEN.as_bytes()));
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
        words(&service.inner.store.im_outgoing(NAME).unwrap().unwrap()),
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
        assert!(service.inner.im.awaiting_checkpoint());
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
        eventually(|| (!service.inner.im.awaiting_checkpoint()).then_some(())).await;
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
    assert!(words(&store.im_outgoing(NAME).unwrap().unwrap()).contains("queued"));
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
    restored.im_manage("delete", &[]).unwrap();
    assert_eq!(restored.im_task().unwrap().id, chat.id);
}

#[tokio::test]
async fn live_corrections_pause_continue_old_buttons_and_stop_target_the_right_task() {
    let mut fake = Fake::new().await;
    let service = configured();
    let v = service
        .start("web".into(), Some(&json!({"desktop":true})), None)
        .unwrap();
    let mut link = bound();
    link.conversation = Some(v.conversation);
    link.last_message = Some(timestamp());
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
    service.im_manage("delete", &[]).unwrap();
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
    link.prompt = Some((42, 71, NOW));
    let mut message = text(72, "answer");
    assert!(!link.addressed(&v, &message));
    message.reply = Some(71);
    assert!(link.addressed(&v, &message));
    link.conversation = None;
    assert!(!link.addressed(&v, &text(70, "before")));
    assert!(link.addressed(&v, &text(72, "after")));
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
    let mut answer = store.im_outgoing(NAME).unwrap().unwrap();
    assert_eq!(answer.task, task.id);
    assert_eq!(words(&answer), "Arrived");
    answer.state = Delivery::Sent;
    answer.parts.clear();
    answer.messages.push(555);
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
    assert!(store.im_outgoing(NAME).unwrap().is_none());
    assert_eq!(
        store.im_reply(NAME, 555, NOW).unwrap(),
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
    let parts = answer::result(&v, "", 4096);
    let Part::Text(spans, _) = &parts[0] else {
        panic!()
    };
    fake.fault(
        "sendMessage",
        400,
        json!({"ok":false,"error_code":400,"description":"Bad Request: can't parse entities"}),
    );
    bot.text(42, spans, &[], false).await.unwrap();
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
    let parts = answer::result(&v, "", 4096);
    assert_eq!(parts.len(), 3);
    let mut joined = String::new();
    for part in parts {
        let Part::Text(spans, _) = part else { panic!() };
        let text: String = spans.iter().map(|s| s.text.as_str()).collect();
        assert!(text.encode_utf16().count() <= 4096);
        joined.push_str(&text);
        bot.text(42, &spans, &[], false).await.unwrap();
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
    assert_eq!(answer::result(&v, "", 4096).len(), 1);
    v.placements = (1..=12).map(|n| (0, n)).collect();
    let parts = answer::result(&v, "", 4096);
    assert!(matches!(&parts[1],Part::Pictures(numbers) if numbers.len()==10));
    assert!(matches!(&parts[2],Part::Pictures(numbers) if numbers==&[11,12]));
    let photo = || Photo {
        jpeg: vec![1, 2],
        caption: "Cat\nhttps://local.test".into(),
    };
    assert_eq!(
        bot.pictures(42, &[photo(), photo()]).await.unwrap(),
        [31, 32]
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
    bot.pictures(42, &[photo()]).await.unwrap();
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
            .text(42, &[Span::plain("sensitive text")], &[], false)
            .await
            .unwrap_err();
        assert_eq!(err, want);
        for secret in [TOKEN, "sensitive text"] {
            assert!(!err.api().body().to_string().contains(secret));
        }
    }
    fake.fault("sendMessage", 200, json!({"ok":true,"result":{}}));
    assert_eq!(
        bot.text(42, &[Span::plain("test")], &[], false)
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
    let mut delivered = store.im_outgoing(NAME).unwrap().unwrap();
    delivered.messages = vec![51];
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
    reply.reply = Some(51);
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
    let mut failure = store.im_outgoing(NAME).unwrap().unwrap();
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
    assert!(store.im_outgoing(NAME).unwrap().is_none());
}

#[tokio::test]
async fn restart_closes_the_saved_progress_card_before_delivering_the_reply() {
    let mut fake = Fake::new().await;
    let service = configured();
    fake.attach(&service);
    let mut link = bound();
    link.progress = Some(Progress {
        task: 22,
        message: 91,
        edited: NOW,
        zh: true,
        digest: digest("running"),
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
    service.im_manage("delete", &[]).unwrap();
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
    let retry = eventually(|| store.im_outgoing(NAME).unwrap().filter(|o| o.retry != 0)).await;
    assert_eq!(retry.next, 1);
    assert_eq!(retry.messages, [444]);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(3)).await;
    tokio::time::resume();
    assert_eq!(fake.ringing().await["text"], "again");
    eventually(|| store.im_outgoing(NAME).unwrap().is_none().then_some(())).await;
    assert_eq!(store.im_reply(NAME, 444, timestamp()).unwrap(), Some(99));
    assert_eq!(store.im_reply(NAME, 1000, timestamp()).unwrap(), Some(99));
    service.im_manage("delete", &[]).unwrap();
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
        text: "first".into(),
        notified: true,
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
        text: long.clone(),
        notified: false,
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
    assert!(words(&store.im_outgoing(NAME).unwrap().unwrap()).contains("8000"));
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
        text: "first".into(),
        notified: true,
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
        words(&store.im_outgoing(NAME).unwrap().unwrap()),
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
                bot.text(42, &[Span::plain("test")], &[], false)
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
            bot.text(42, &[Span::plain("test")], &[], false)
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
    assert_eq!(words(&replies[0]), "抱歉，目前只支持文字消息。");
    let mut button = text(3, "");
    button.input = Input::Button {
        query: "q".into(),
        data: "stop:99".into(),
        message: 1,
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
                offset: 1,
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
    let public = service.im_manage("get", &[]).unwrap()["telegram"].clone();
    assert_eq!(public["proxy"], "http://127.0.0.1:9");
    assert_eq!(public["proxy_auth"], true);
    assert!(!public.to_string().contains("user") && !public.to_string().contains("pass"));
    service
        .im_manage("edit", br#"{"proxy":"http://127.0.0.1:9"}"#)
        .unwrap();
    assert_eq!(
        service.inner.store.im_link(NAME).unwrap().unwrap().proxy,
        "http://user:pass@127.0.0.1:9"
    );
    service
        .im_manage("edit", br#"{"proxy":"http://127.0.0.1:8"}"#)
        .unwrap();
    let link = service.inner.store.im_link(NAME).unwrap().unwrap();
    assert_eq!(link.proxy, "http://127.0.0.1:8");
    assert_eq!(link.public(NOW)["proxy_auth"], false);
    service.im_manage("delete", &[]).unwrap();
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
    service.im_manage("delete", &[]).unwrap();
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
    assert!(quiet.addressed(&v, &text(1, "可以")));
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
    let notice = store.im_outgoing(NAME).unwrap().unwrap();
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
    link.prompt = Some((task.id, 55, NOW - 1));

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
        text: "queued".into(),
        notified: true,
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
    existing.offset = 77;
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
    let unsent = store.im_outgoing(NAME).unwrap().unwrap().id;
    let body = json!({"token":"12245:NEW_bot_token","zone":"UTC","proxy":""}).to_string();
    let public = service.im_link_telegram(body.as_bytes()).await.unwrap();
    assert_eq!(public["linked"], true);
    assert_eq!(public["account_name"], "Alex");
    assert!(public.get("pairing_link").is_none());
    let replaced = store.im_link(NAME).unwrap().unwrap();
    assert_eq!(replaced.token, "12245:NEW_bot_token");
    assert_eq!(replaced.offset, 77);
    assert_eq!(replaced.through, 20);
    assert_eq!(replaced.conversation, Some(33));
    assert!(replaced.zh);
    assert_eq!(replaced.account.as_ref().unwrap().id, 42);
    assert_eq!(store.im_outgoing(NAME).unwrap().unwrap().id, unsent);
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
    service.im_manage("delete", &[]).unwrap();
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
    eventually(|| store.im_outgoing(NAME).unwrap().is_none().then_some(())).await;
    service.im_manage("delete", &[]).unwrap();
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
    eventually(|| store.im_outgoing(NAME).unwrap().is_none().then_some(())).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(fake.calls.try_recv().is_err());
    service.im_manage("delete", &[]).unwrap();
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
    service.inner.im.api.set(url).unwrap();
    let bot = Telegram::new(&service.inner.im, TOKEN, "").unwrap();
    let photo = Photo {
        jpeg: vec![1, 2, 3],
        caption: String::new(),
    };
    let upload = tokio::spawn(async move { bot.pictures(42, &[photo]).await });
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(Duration::from_secs(16)).await;
    assert_eq!(upload.await.unwrap().unwrap(), [77]);
    server.abort();
}
