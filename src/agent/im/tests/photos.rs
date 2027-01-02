use super::*;
use crate::agent::images::tests::jpeg;
use base64::engine::general_purpose::STANDARD;

fn data(jpeg: &[u8]) -> String {
    format!("data:image/jpeg;base64,{}", STANDARD.encode(jpeg))
}

fn photo(n: i64, sender: i64, file: &str, caption: &str, album: Option<&str>) -> Value {
    let mut raw = update(n, sender, "");
    let message = raw["message"].as_object_mut().unwrap();
    message.remove("text");
    message.insert(
        "photo".into(),
        json!([{"file_id":"small","width":90,"height":60},{"file_id":file,"width":900,"height":600}]),
    );
    if !caption.is_empty() {
        message.insert("caption".into(), caption.into());
    }
    if let Some(album) = album {
        message.insert("media_group_id".into(), album.into());
    }
    raw
}

async fn chat(
    replies: &'static [&'static str],
) -> (
    Fake,
    AgentService,
    mpsc::UnboundedReceiver<crate::agent::run::tests::RecordedRequest>,
    JoinHandle<()>,
) {
    let (url, requests, server) =
        mock_server(|_, n| vec![chat_response(replies[n.min(replies.len()) - 1], 1, 1)]).await;
    let store = Arc::new(AgentStore::in_memory());
    model(&store, &url);
    let service =
        AgentService::with_connector(store, Some(FakeApps::new()), Arc::new(|_| panic!("no app")));
    let link = bound();
    let now = timestamp();
    let store = &service.inner.store;
    store.im_save(&link, Changes::default(), now).unwrap();
    let fake = Fake::new().await;
    fake.attach(&service);
    service.spawn_im();
    (fake, service, requests, server)
}

#[tokio::test]
async fn a_telegram_album_is_one_request_with_its_pictures_even_when_it_comes_in_parts() {
    let (mut fake, service, mut requests, server) = chat(&["done \"two cups\"\n"]).await;
    let (one, two) = (jpeg(300, 200, 40), jpeg(200, 300, 90));
    for (name, bytes) in [("one", &one), ("two", &two), ("private", &one)] {
        fake.files
            .lock()
            .unwrap()
            .insert(name.into(), bytes.clone());
    }
    let first = photo(1, 42, "one", "what are these", Some("a"));
    let second = photo(2, 42, "two", "", Some("a"));
    let stranger = photo(3, 91, "private", "look", None);
    fake.send(json!([first]));
    fake.send(json!([first, second]));
    fake.send(json!([first, second]));
    assert_eq!(fake.ringing().await["text"], "two cups");
    let request = requests.recv().await.unwrap().json().to_string();
    assert!(request.find(&data(&one)).unwrap() < request.find(&data(&two)).unwrap());
    assert!(request.contains("what are these"));
    let task = service.im_task().unwrap();
    assert_eq!((task.images.len(), task.corrections.len()), (2, 0));

    // The picture of a stranger is not even loaded, the same message again changes nothing.
    fake.send(json!([stranger, update(4, 42, "/status")]));
    assert_eq!(fake.ringing().await["text"], "No task is running.");
    let slot = service.inner.im.platform(NAME);
    assert!(slot.images.lock().unwrap().is_empty());
    let mut again = first.clone();
    again["update_id"] = 5.into();
    fake.send(json!([again, update(6, 42, "/status")]));
    assert_eq!(fake.ringing().await["text"], "No task is running.");
    assert_eq!(service.im_task().unwrap().id, task.id);
    server.abort();
}

#[tokio::test]
async fn a_telegram_picture_without_words_waits_for_them_or_answers_the_question() {
    let replies = &["ask \"Which cup?\"\n", "done \"the blue one\"\n"];
    let (mut fake, service, mut requests, server) = chat(replies).await;
    let (one, two) = (jpeg(300, 200, 40), jpeg(200, 300, 90));
    for (name, bytes) in [
        ("one", &one),
        ("two", &two),
        ("bad", &b"no picture".to_vec()),
    ] {
        fake.files
            .lock()
            .unwrap()
            .insert(name.into(), bytes.clone());
    }
    fake.send(json!([photo(1, 42, "bad", "buy this", None)]));
    let reply = fake.ringing().await;
    assert!(reply["text"].as_str().unwrap().contains("cannot be read"));
    fake.send(json!([photo(2, 42, "one", "", None)]));
    let reply = fake.ringing().await;
    assert_eq!(reply["text"], "Got the picture. What should I do with it?");
    assert!(service.im_task().is_none());
    fake.send(json!([update(3, 42, "find this cup")]));
    assert_eq!(fake.ringing().await["text"], "Which cup?");
    let request = requests.recv().await.unwrap().json().to_string();
    assert!(request.contains(&data(&one)) && !request.contains("buy this"));
    fake.send(json!([photo(4, 42, "two", "", None)]));
    assert_eq!(fake.ringing().await["text"], "the blue one");
    let request = requests.recv().await.unwrap().json().to_string();
    assert!(request.contains("See the picture.") && request.contains(&data(&two)));
    let slot = service.inner.im.platform(NAME);
    assert!(slot.images.lock().unwrap().is_empty());
    server.abort();
}

#[tokio::test]
async fn a_wechat_picture_is_decrypted_and_goes_with_the_next_words() {
    let (url, mut requests, server) =
        mock_server(|_, _| vec![chat_response("done \"a cup\"\n", 1, 1)]).await;
    let store = Arc::new(AgentStore::in_memory());
    model(&store, &url);
    let service =
        AgentService::with_connector(store, Some(FakeApps::new()), Arc::new(|_| panic!("no app")));
    let mut fake = WeFake::new().await;
    fake.attach(&service);
    save_wechat_link(&service, wechat_bound());
    service.spawn_im();
    let cup = jpeg(300, 200, 40);
    let key = *b"0123456789abcdef";
    *fake.state.download.lock().unwrap() = wechat::aes_ecb(&key, &cup);
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    let mut message = wechat_text("p1", "");
    message["item_list"] = json!([{"type":2,"image_item":{"media":{
        "full_url":format!("{}/download", fake.url),"encrypt_query_param":"secret",
        "aes_key":STANDARD.encode(hex)}}}]);
    fake.push_update("1", json!([message, message]));
    let said = |v: Value| v["msg"]["item_list"][0]["text_item"]["text"].clone();
    let reply = said(fake.next("sendmessage").await);
    assert_eq!(reply, "Got the picture. What should I do with it?");
    fake.push_update("2", json!([wechat_text("p2", "what is this")]));
    let request = requests.recv().await.unwrap().json().to_string();
    assert_eq!(request.matches(&data(&cup)).count(), 1);
    server.abort();
}

fn photos(id: i64, text: &str, images: Vec<String>) -> Incoming {
    let mut input = super::text(id, "");
    input.input = Input::Photos {
        text: text.into(),
        images,
        problem: None,
    };
    input
}

#[test]
fn pictures_stay_with_their_words_for_ten_minutes_and_are_never_lost_silently() {
    let service = configured();
    let slot = service.inner.im.platform(NAME);
    let add = || slot.add_image(Sent::default());
    let mut link = bound();
    let handle = |link: &mut Link, mut input: Incoming, at: u64| {
        input.received = NOW + at;
        input.sent = input.sent.min(input.received);
        let replies = link.handle(&service, &mut input, CAP).unwrap();
        replies.iter().map(words).collect::<Vec<_>>()
    };
    let waiting = |link: &mut Link| link.waiting.take().unwrap().images;
    let asked = ["Got the picture. What should I do with it?"];

    // Several sent together are asked about once, a later one replaces them.
    let ids: Vec<_> = (0..4).map(|_| add()).collect();
    assert_eq!(
        handle(&mut link, photos(1, "", vec![ids[0].clone()]), 0),
        asked
    );
    assert!(handle(&mut link, photos(2, "", vec![ids[1].clone()]), 3000).is_empty());
    handle(&mut link, super::text(3, "what are these"), 60_000);
    assert_eq!(waiting(&mut link), ids[..2]);
    handle(&mut link, super::text(4, "and now"), 61_000);
    assert!(waiting(&mut link).is_empty());
    handle(&mut link, photos(5, "", vec![ids[0].clone()]), 70_000);
    assert_eq!(
        handle(&mut link, photos(6, "", vec![ids[1].clone()]), 90_000),
        asked
    );
    // A command is no request.
    handle(&mut link, super::text(7, "/status"), 91_000);
    handle(
        &mut link,
        photos(8, "compare", vec![ids[2].clone()]),
        92_000,
    );
    assert_eq!(waiting(&mut link), ids[1..3]);
    handle(&mut link, photos(9, "", vec![ids[3].clone()]), 100_000);
    handle(&mut link, super::text(10, "what is it"), 800_000);
    assert!(waiting(&mut link).is_empty());

    for n in 0..6 {
        let replies = handle(&mut link, photos(20 + n, "", vec![ids[0].clone()]), 810_000);
        match n {
            0 => assert_eq!(replies, asked),
            4 => assert!(replies[0].starts_with("Up to 4 pictures")),
            _ => assert!(replies.is_empty()),
        }
    }
    handle(&mut link, super::text(30, "which is best"), 811_000);
    assert_eq!(waiting(&mut link).len(), 4);

    // An old message keeps its picture until the user confirms it.
    let mut old = photos(11, "buy this", vec![ids[3].clone()]);
    old.sent = NOW - 2 * HOUR;
    assert!(handle(&mut link, old, 900_000)[0].contains("hours ago"));
    handle(&mut link, super::text(12, "continue"), 2_000_000);
    assert_eq!(link.waiting.as_ref().unwrap().text, "buy this");
    assert_eq!(waiting(&mut link), ids[3..]);

    // After a restart the memory is empty: ask again instead of guessing.
    handle(
        &mut link,
        photos(13, "buy this", vec!["gone".into()]),
        2_100_000,
    );
    link.start_waiting(&service, CAP, NOW, None).unwrap();
    assert!(link.waiting.is_none() && service.im_task().is_none());
    let out = service
        .inner
        .store
        .im_outgoing(NAME, true)
        .unwrap()
        .unwrap();
    assert!(words(&out).contains("pictures are gone"));
}

#[test]
fn a_picture_alone_never_gives_permission() {
    let service = configured();
    let mut link = bound();
    for (permission, answers) in [(None, true), (Some("Pay".to_owned()), false)] {
        let mut v = view(7);
        asking(&mut v, "Is this right?", &[]);
        v.im = Some(NAME.into());
        v.permission_click = permission;
        let mut input = photos(1, "", vec!["a".into()]);
        link.route(&service.inner.store, Some(&v), &mut input, CAP)
            .unwrap();
        match input.input {
            Input::Control { images, .. } => assert!(answers && images == ["a"]),
            _ => assert!(!answers && link.wordless.take().is_some()),
        }
    }
}

#[test]
fn the_page_can_show_the_picture_as_soon_as_the_chat_starts_a_task() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(AgentStore::open_at(dir.path()).unwrap());
    model(&store, "http://127.0.0.1:9");
    let service = AgentService::with_connector(
        store.clone(),
        Some(FakeApps::new()),
        Arc::new(|_| panic!("no app")),
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _in = runtime.enter();
    let id = service
        .inner
        .im
        .platform(NAME)
        .add_image(crate::agent::images::parse(&jpeg(30, 20, 9)).unwrap());
    let mut link = bound();
    link.append_waiting("what is this", vec![id], None, false, CAP.max_length);
    link.start_waiting(&service, CAP, timestamp(), None)
        .unwrap();
    let task = service.im_task().unwrap();
    assert_eq!(store.picture(task.id, 101).unwrap(), jpeg(30, 20, 9));
}
