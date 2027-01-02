use super::*;
use crate::agent::{
    images::Sent,
    schedule::{Rule, Run},
};

fn save(store: &AgentStore, link: &Link) {
    store.im_save(link, Changes::default(), NOW).unwrap();
}

/// A finished task asked for by that account.
fn done(id: u64, im: Option<&str>, request: &str, summary: &str) -> TaskView {
    let mut v = view(id);
    v.request = request.into();
    v.summary = Some(summary.into());
    v.im = im.map(str::to_owned);
    v.state = TaskState::Done;
    v.ended_at = Some(NOW);
    v
}

fn told(link: &mut Link, store: &AgentStore, v: &TaskView, cap: Capabilities) -> Option<Outgoing> {
    link.report(store, v, cap, &[], NOW).unwrap()
}

fn daily() -> Run {
    Run {
        id: "daily".into(),
        rule: Rule::Daily {
            time: "08:00".into(),
            weekdays: vec![1],
        },
    }
}

#[test]
fn the_final_answer_goes_to_the_other_accounts_once_with_the_question() {
    let store = AgentStore::in_memory();
    let (mut asker, mut other) = (wechat_bound(), bound());
    other.receive_answers = true;
    save(&store, &asker);
    save(&store, &other);

    let mut v = done(
        5,
        Some(WECHAT),
        "明天上海到北京\n最早的高铁",
        "最早是 **G2**。",
    );
    v.images = vec![
        Sent::default(),
        Sent {
            at: 1,
            ..Sent::default()
        },
    ];
    // What the asking account sees before the end stays there.
    for (state, reason, tidying) in [
        (TaskState::Running, None, false),
        (TaskState::Paused, Some(PauseReason::Question), false),
        (TaskState::Running, None, true),
    ] {
        let mut early = v.clone();
        (early.state, early.reason, early.tidying, early.ended_at) = (state, reason, tidying, None);
        assert!(told(&mut other, &store, &early, CAP).is_none());
    }
    let before = (other.conversation, other.promoted, other.last_message);
    let shared = told(&mut other, &store, &v, CAP).unwrap();
    assert_eq!(
        words(&shared),
        "来自 微信 的提问：明天上海到北京 最早的高铁（附 1 张图）\n最早是 G2。"
    );
    assert!(shared.shared);
    assert_eq!(shared.conversation, Some(v.conversation));
    assert_eq!(
        (other.conversation, other.promoted, other.last_message),
        before
    );
    assert!(told(&mut other, &store, &v, CAP).is_none());
    let own = told(&mut asker, &store, &v, wechat::CAP).unwrap();
    assert_eq!(words(&own), "最早是 G2。");
    assert!(!own.shared);

    asker.receive_answers = true;
    save(&store, &asker);
    let long = "word ".repeat(40);
    let v = done(6, Some(NAME), &long, "");
    let mut v = v;
    v.summary = None;
    v.images = vec![Sent::default(), Sent::default()];
    let text = words(&told(&mut asker, &store, &v, wechat::CAP).unwrap());
    assert_eq!(
        text,
        format!(
            "Asked by Alex: {}… (with 2 pictures)\nDone.",
            "word ".repeat(20).trim_end()
        )
    );
}

#[test]
fn only_answers_to_chat_questions_are_shared() {
    let store = AgentStore::in_memory();
    let mut asker = wechat_bound();
    asker.bound_after = 3;
    save(&store, &asker);
    let other = || Link {
        receive_answers: true,
        ..bound()
    };
    let v = done(5, Some(WECHAT), "查天气", "晴");
    let shared = |v: &TaskView| told(&mut other(), &store, v, CAP);
    assert!(shared(&v).is_some());

    let mut stopped = v.clone();
    stopped.state = TaskState::Stopped;
    assert!(shared(&stopped).is_none());
    assert!(shared(&done(5, None, "查天气", "晴")).is_none());
    // Asked for by an account that has left, and its name is used again.
    assert!(shared(&done(3, Some(WECHAT), "查天气", "晴")).is_none());

    // The result of a scheduled task comes once and only the usual way.
    let mut scheduled = v.clone();
    scheduled.schedule = Some(daily());
    scheduled.im = None;
    let out = shared(&scheduled).unwrap();
    assert_eq!(words(&out), "定时任务 · 查天气\n晴");
    assert!(!out.shared);
    for im in [None, Some(WECHAT.to_owned())] {
        scheduled.im = im;
        let mut quiet = other();
        quiet.send_schedules = false;
        assert!(told(&mut quiet, &store, &scheduled, CAP).is_none());
    }

    let mut off = other();
    off.receive_answers = false;
    assert!(told(&mut off, &store, &v, CAP).is_none());
    store.im_unlink(WECHAT).unwrap();
    assert!(shared(&v).is_none());
}

#[test]
fn a_task_belongs_to_the_account_that_asked_even_in_a_common_conversation() {
    let store = AgentStore::in_memory();
    let (asker, mut other) = (wechat_bound(), bound());
    save(&store, &asker);
    let mut v = view(9);
    v.request = "买票".into();
    v.im = Some(WECHAT.into());
    v.state = TaskState::Paused;
    v.reason = Some(PauseReason::Question);
    v.permission_click = Some("付款".into());
    other.conversation = Some(v.conversation);
    other.last_message = Some(NOW);
    assert!(told(&mut other, &store, &v, CAP).is_none());

    let say = |link: &mut Link, v: &TaskView, words_: &str| {
        let mut input = text(3, words_);
        let out = link.route(&store, Some(v), &mut input, CAP).unwrap();
        assert!(matches!(input.input, Input::Text(_)));
        out.iter().map(words).collect::<String>()
    };
    let there = "正在做的事来自 微信，只能在那边停止或回答。";
    assert_eq!(say(&mut other, &v, "停止"), there);
    other.conversation = None;
    for word in ["停止", "继续", "可以", "不要"] {
        assert_eq!(say(&mut other, &v, word), there, "{word}");
        assert!(other.waiting.is_none());
    }
    assert_eq!(
        say(&mut other, &v, "/stop"),
        there,
        "a command keeps the language of the chat"
    );
    // In an own conversation these words may well be meant for it.
    other.conversation = Some(99);
    assert_eq!(say(&mut other, &v, "可以"), "");
    assert_eq!(other.waiting.take().unwrap().conversation, Some(99));
    // The queue of this account is its own.
    assert_eq!(say(&mut other, &v, "查天气"), "");
    assert_eq!(say(&mut other, &v, "停止"), "已取消排队。");

    // A task of the page is as before.
    v.im = None;
    assert_eq!(say(&mut other, &v, "停止"), "没有可停止的任务。");
}

#[test]
fn wechat_gets_shared_answers_in_words_and_turning_them_off_drops_the_waiting_ones() {
    let service = configured();
    let store = &service.inner.store;
    save(store, &bound());
    let mut link = wechat_bound();
    link.receive_answers = true;
    let mut v = done(5, Some(NAME), "Show art", "Blue.");
    v.pictures.push(crate::agent::pictures::Kept {
        number: 1,
        caption: "Painting".into(),
        ..Default::default()
    });
    v.placements = vec![(5, 1)];
    let out = told(&mut link, store, &v, wechat::CAP).unwrap();
    assert_eq!(words(&out), "Asked by Alex: Show art\nBlue.");
    assert!(!out.parts.iter().any(|p| matches!(p, Part::Pictures(_))));
    let mut telegram = Link {
        receive_answers: true,
        ..bound()
    };
    save(store, &link);
    v.im = Some(WECHAT.into());
    let out = told(&mut telegram, store, &v, CAP).unwrap();
    assert!(matches!(out.parts.last(), Some(Part::Pictures(n)) if n == &[1]));

    let changes = Changes {
        enqueue: vec![
            Outgoing {
                shared: true,
                ..wechat_outgoing("other")
            },
            wechat_outgoing("own"),
        ],
        ..Default::default()
    };
    store.im_save(&link, changes, NOW).unwrap();
    assert_eq!(service.im_wechat_public().unwrap()["receive_answers"], true);
    let off = service
        .im_manage(WECHAT, "edit", br#"{"receive_answers":false}"#)
        .unwrap();
    assert_eq!(off["receive_answers"], false);
    assert_eq!(off["waiting"], 1);
    let out = store.im_outgoing(WECHAT, true).unwrap().unwrap();
    assert_eq!(words(&out), "own");
}

#[tokio::test]
async fn both_chats_get_the_answer_and_a_reply_goes_on_with_that_conversation() {
    let (url, _, server) = mock_server(|_, n| {
        let answer = match n {
            2 => "done \"Rain\"\n",
            4 => "done \"Sun\"\n",
            _ => "switch \"Mail\"\n",
        };
        vec![chat_response(answer, 1, 1)]
    })
    .await;
    let store = Arc::new(AgentStore::in_memory());
    model(&store, &url);
    let apps = FakeApps::new();
    apps.add("mail", "Mail", AppStatus::Running);
    let port = Arc::new(PortFactory::new(ScriptControls::default()));
    let service = AgentService::with_connector(store, Some(apps), factory_connector(&port));
    let (mut telegram, mut wechat) = (Fake::new().await, WeFake::new().await);
    telegram.attach(&service);
    wechat.attach(&service);
    let others = |link| Link {
        receive_answers: true,
        ..link
    };
    save(&service.inner.store, &others(bound()));
    save_wechat_link(&service, others(wechat_bound()));
    // One account that cannot be reached holds up nobody else.
    telegram.fault("sendMessage", 502, json!({}));
    service.spawn_im();

    wechat.push_update("1", json!([wechat_text("a", "weather today")]));
    let text = |v: Value| v["msg"]["item_list"][0]["text_item"]["text"].clone();
    assert_eq!(text(wechat.next("sendmessage").await), "Rain");
    let first = service.im_task().unwrap();
    let failed = telegram.ringing().await;
    let shared = telegram.ringing().await;
    assert_eq!(shared["text"], "Asked by WeChat: weather today\nRain");
    assert_eq!(shared["text"], failed["text"]);
    eventually(|| {
        let waiting = service.inner.store.im_outgoing(NAME, true).unwrap();
        waiting.is_none().then_some(())
    })
    .await;

    let mut reply = update(2, 42, "and tomorrow");
    reply["message"]["reply_to_message"] = json!({"message_id":1000});
    telegram.send(json!([reply]));
    assert_eq!(telegram.ringing().await["text"], "Sun");
    let second = service.im_task().unwrap();
    assert_eq!(second.conversation, first.conversation);
    assert_eq!(second.im.as_deref(), Some(NAME));
    deliver_wechat_now(&service).await;
    assert_eq!(
        text(wechat.next("sendmessage").await),
        "Asked by Alex: and tomorrow\nSun"
    );
    // After a restart everything ended is read again from the saved places.
    for platform in [NAME, WECHAT] {
        let store = &service.inner.store;
        eventually(|| {
            store
                .im_outgoing(platform, true)
                .unwrap()
                .is_none()
                .then_some(())
        })
        .await;
        let mut link = store.im_link(platform).unwrap().unwrap();
        link.reconcile(&service, CAP, timestamp(), true).unwrap();
        assert!(store.im_outgoing(platform, true).unwrap().is_none());
        link.through = first.id - 1;
        link.reconcile(&service, CAP, timestamp(), true).unwrap();
        assert!(store.im_outgoing(platform, true).unwrap().is_some());
    }
    service.im_manage(NAME, "delete", &[]).unwrap();
    service.im_manage(WECHAT, "delete", &[]).unwrap();
    server.abort();
}

#[tokio::test]
async fn a_second_account_is_told_about_shared_answers_and_the_first_sees_no_change() {
    for other in [false, true] {
        let store = AgentStore::in_memory();
        if other {
            save(&store, &wechat_bound());
        }
        let mut link = bound();
        link.account = None;
        link.renew(NOW).unwrap();
        let code = link.code(&link.pairing.as_ref().unwrap().nonce);
        let batch = Batch {
            files: Vec::new(),
            position: "1".into(),
            context_token: None,
            items: vec![(account(), text(1, &format!("/start {code}")))],
        };
        link.receive(&store, batch, CAP, NOW).unwrap();
        let welcome = words(&store.im_outgoing(NAME, true).unwrap().unwrap());
        let usual = concat!(
            "已连接 iVnc。试试“查明天的天气”或“每天早上八点查邮件”。\n",
            "Connected to iVnc. Try “Check tomorrow’s weather” or “Check mail daily at 8”."
        );
        assert!(welcome.starts_with(usual));
        assert_eq!(welcome.len() > usual.len(), other, "{welcome}");
    }
}
