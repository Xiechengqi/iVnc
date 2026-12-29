use super::*;
use futures::FutureExt;
use std::fs;
use tokio::time::advance;

const SECOND: Duration = Duration::from_secs(1);
const ANSWER: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"answer\"}}]}\n\n";
const FINISH: &str = "data: {\"choices\":[{\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n";

async fn setup(api: ApiKind, samples: &[u32]) -> (TcpListener, Engine) {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let mut engine = test_engine(
        format!("http://{}", listener.local_addr().unwrap()),
        api,
        Some("backup-secret"),
    );
    Arc::get_mut(&mut engine.inner).unwrap().timeouts = EngineTimeouts::default();
    for &seconds in samples {
        engine.history.record(SECOND * seconds);
    }
    (listener, engine)
}

// Let the loopback sockets and the turn run without advancing the paused clock.
async fn settle() {
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
}

async fn no_request(listener: &TcpListener) {
    settle().await;
    assert!(
        listener.accept().now_or_never().is_none(),
        "unexpected request"
    );
}

async fn send_chunk(stream: &mut TcpStream, chunk: &str) {
    stream
        .write_all(format!("{:x}\r\n{chunk}\r\n", chunk.len()).as_bytes())
        .await
        .unwrap();
}

fn assert_answer(events: &[EngineEvent]) {
    assert_eq!(
        events,
        [
            EngineEvent::Text("answer".into()),
            EngineEvent::TextDone { truncated: false },
            EngineEvent::Ended {
                usage: Usage {
                    input: Some(7),
                    cached_input: None,
                    output: Some(2)
                }
            },
        ]
    );
}

#[test]
fn delay_uses_only_the_last_nine_answers_and_averages_the_middle_pair() {
    let history = LatencyHistory::default();
    assert_eq!(history.backup_delay(), None);
    history.record(SECOND);
    assert_eq!(history.backup_delay(), None);
    history.record(SECOND * 7);
    assert_eq!(history.backup_delay(), Some(SECOND * 16));
    for n in [20, 15, 9, 6, 21, 1, 2, 10] {
        history.record(SECOND * n);
    }
    assert_eq!(history.backup_delay(), Some(SECOND * 36));
}

#[tokio::test(start_paused = true)]
async fn backup_wins_before_headers_or_during_silent_stream() {
    for headers in [false, true] {
        let (listener, mut engine) = setup(ApiKind::Chat, &[1, 1]).await;
        let root = trace::test_dir();
        Arc::get_mut(&mut engine.inner).unwrap().trace = trace::State::open(root.clone());
        let mut turn = engine.start_tagged(turn_request(), 42, 5);
        let mut primary = accept_request(&listener).await;
        let sent = turn.timing().request_sent.unwrap();
        if headers {
            let noise = ": keep-alive\n\ndata: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\",\"reasoning_content\":\"\"}}],\"usage\":{\"prompt_tokens\":99}}\n\n";
            primary
                .write_all(chunked_sse(noise).as_bytes())
                .await
                .unwrap();
            settle().await;
        }
        advance(SECOND * 7).await;
        no_request(&listener).await;
        advance(SECOND).await;
        let mut backup = accept_request(&listener).await;
        advance(SECOND * 2).await;
        backup
            .write_all(chunked_sse(ANSWER).as_bytes())
            .await
            .unwrap();
        assert_eq!(turn.next().await, Some(EngineEvent::Text("answer".into())));
        expect_disconnect(primary).await;
        let timing = turn.timing();
        assert_eq!(timing.request_sent, Some(sent));
        assert_eq!(timing.response_headers.unwrap() - sent, SECOND * 10);
        assert_eq!(timing.first_text, timing.response_headers);
        assert_eq!(
            *engine.history.0.lock().unwrap(),
            [SECOND, SECOND, SECOND * 2]
        );
        send_chunk(&mut backup, FINISH).await;
        backup.write_all(b"0\r\n\r\n").await.unwrap();
        let mut events = vec![EngineEvent::Text("answer".into())];
        events.extend(collect_turn(turn).await);
        assert_answer(&events);
        no_request(&listener).await;

        let read = |name: &str| fs::read(root.join(name)).unwrap();
        assert_eq!(read("1.body"), read("2.body"));
        let meta: Value = serde_json::from_slice(&read("2.meta")).unwrap();
        assert_eq!(meta["backup_of"], 1);
        assert_eq!(meta["task"], 42);
        assert_eq!(meta["turn"], 5);
        assert_eq!(read("2.selected"), b"1");
        assert_eq!(read("2.text"), b"answer");
        assert!(root.join("2.usage").is_file());
        assert!(root.join("1.end").is_file());
        for suffix in ["text", "usage", "selected"] {
            assert!(!root.join(format!("1.{suffix}")).exists());
        }
        for file in fs::read_dir(&root).unwrap() {
            let bytes = fs::read(file.unwrap().path()).unwrap();
            assert!(!bytes.windows(13).any(|w| w == b"backup-secret"));
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn original_wins_after_backup_started_and_keeps_its_stream() {
    let (listener, engine) = setup(ApiKind::Chat, &[1, 1]).await;
    let (mut primary, mut turn) = open_chunked_turn(&listener, &engine, ": hello\n\n").await;
    settle().await;
    advance(SECOND * 8).await;
    let mut backup = accept_request(&listener).await;
    backup
        .write_all(chunked_sse(": waiting\n\n").as_bytes())
        .await
        .unwrap();
    send_chunk(&mut primary, ANSWER).await;
    assert_eq!(turn.next().await, Some(EngineEvent::Text("answer".into())));
    expect_disconnect(backup).await;
    assert_eq!(turn.timing().response_headers, turn.timing().request_sent);
    advance(SECOND * 10).await;
    no_request(&listener).await;
    send_chunk(&mut primary, FINISH).await;
    primary.write_all(b"0\r\n\r\n").await.unwrap();
    let rest = collect_turn(turn).await;
    assert!(matches!(
        rest.as_slice(),
        [EngineEvent::TextDone { .. }, EngineEvent::Ended { .. }]
    ));
}

#[tokio::test(start_paused = true)]
async fn failed_backup_does_not_trigger_retry_or_end_the_original() {
    for reply in [
        http_response("429 Too Many Requests", "text/plain", &[], b"wait"),
        http_response("500 Internal Server Error", "text/plain", &[], b"oops"),
        sse_response("data: {broken\n\n"),
        json_response("bad JSON"),
        Vec::new(),
    ] {
        let (listener, engine) = setup(ApiKind::Chat, &[1, 1]).await;
        let turn = engine.start(turn_request());
        let mut primary = accept_request(&listener).await;
        advance(SECOND * 8).await;
        let mut backup = accept_request(&listener).await;
        backup.write_all(&reply).await.unwrap();
        drop(backup);
        settle().await;
        advance(SECOND * 12).await;
        no_request(&listener).await;
        primary
            .write_all(&sse_response(&format!("{ANSWER}{FINISH}")))
            .await
            .unwrap();
        assert_answer(&collect_turn(turn).await);
    }
}

#[tokio::test(start_paused = true)]
async fn both_failed_retries_only_last_error_without_another_backup() {
    let (listener, engine) = setup(ApiKind::Chat, &[1, 1]).await;
    let mut turn = engine.start(turn_request());
    let mut primary = accept_request(&listener).await;
    advance(SECOND * 8).await;
    let mut backup = accept_request(&listener).await;
    backup
        .write_all(&http_response(
            "401 Unauthorized",
            "text/plain",
            &[],
            b"ignored",
        ))
        .await
        .unwrap();
    settle().await;
    primary
        .write_all(&http_response(
            "500 Internal Server Error",
            "text/plain",
            &[("retry-after", "1")],
            b"retry",
        ))
        .await
        .unwrap();
    assert!(matches!(
        turn.next().await,
        Some(EngineEvent::Retrying {
            attempt: 1,
            delay: SECOND,
            error: EngineError {
                status: Some(500),
                ..
            }
        })
    ));
    let mut retry = accept_request(&listener).await;
    advance(SECOND * 12).await;
    no_request(&listener).await;
    retry
        .write_all(&sse_response(&format!("{ANSWER}{FINISH}")))
        .await
        .unwrap();
    assert_answer(&collect_turn(turn).await);
    assert_eq!(engine.history.0.lock().unwrap().len(), 3);
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_turn_drops_both_and_never_starts_a_third() {
    let (listener, engine) = setup(ApiKind::Chat, &[1, 1]).await;
    let turn = engine.start(turn_request());
    let primary = accept_request(&listener).await;
    advance(SECOND * 8).await;
    let backup = accept_request(&listener).await;
    advance(SECOND * 100).await;
    no_request(&listener).await;
    drop(turn);
    expect_disconnect(primary).await;
    expect_disconnect(backup).await;
    assert_eq!(engine.history.0.lock().unwrap().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn no_backup_until_two_answers_or_for_a_probe() {
    let (listener, engine) = setup(ApiKind::Chat, &[]).await;
    for probe in [false, false, true] {
        let turn = if probe {
            engine.start_probe(turn_request())
        } else {
            engine.start(turn_request())
        };
        let mut stream = accept_request(&listener).await;
        advance(SECOND * if probe { 100 } else { 20 }).await;
        no_request(&listener).await;
        stream
            .write_all(&sse_response(&format!("{ANSWER}{FINISH}")))
            .await
            .unwrap();
        assert_answer(&collect_turn(turn).await);
    }
    assert_eq!(engine.history.backup_delay(), Some(SECOND * 80));
    assert_eq!(engine.history.0.lock().unwrap().len(), 2);
    let turn = engine.start(turn_request());
    let primary = accept_request(&listener).await;
    advance(SECOND * 79).await;
    no_request(&listener).await;
    advance(SECOND).await;
    let mut backup = accept_request(&listener).await;
    backup
        .write_all(&json_response(
            r#"{"choices":[{"message":{"content":"plain"}}]}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response_text(&collect_turn(turn).await), "plain");
    expect_disconnect(primary).await;
}

#[tokio::test(start_paused = true)]
async fn reasoning_wins_without_visible_text_or_a_second_backup() {
    for (api, event) in [
        (
            ApiKind::Chat,
            r#"{"choices":[{"delta":{"reasoning_content":"thinking"}}]}"#,
        ),
        (
            ApiKind::Chat,
            r#"{"choices":[{"delta":{"reasoning":"thinking"}}]}"#,
        ),
        (
            ApiKind::Chat,
            r#"{"choices":[{"delta":{"content":"<think>thinking</think>"}}]}"#,
        ),
        (
            ApiKind::Responses,
            r#"{"type":"response.reasoning_summary_text.delta","delta":"thinking"}"#,
        ),
        (
            ApiKind::Responses,
            r#"{"type":"response.reasoning_text.delta","delta":"thinking"}"#,
        ),
    ] {
        let (listener, engine) = setup(api, &[1, 1]).await;
        let turn = engine.start(turn_request());
        let mut primary = accept_request(&listener).await;
        advance(SECOND).await;
        primary
            .write_all(chunked_sse(&format!("data: {event}\n\n")).as_bytes())
            .await
            .unwrap();
        settle().await;
        advance(SECOND * 10).await;
        no_request(&listener).await;
        assert_eq!(turn.timing().first_text, None);
        assert_eq!(*engine.history.0.lock().unwrap(), [SECOND; 3]);
        let tail = match api {
            ApiKind::Chat => format!("{ANSWER}{FINISH}"),
            ApiKind::Responses => format!("data: {{\"type\":\"response.output_text.delta\",\"delta\":\"answer\"}}\n\n{RESPONSES_DONE}"),
        };
        send_chunk(&mut primary, &tail).await;
        primary.write_all(b"0\r\n\r\n").await.unwrap();
        assert_eq!(response_text(&collect_turn(turn).await), "answer");
    }
}

#[tokio::test(start_paused = true)]
async fn reasoning_alone_closes_the_other_connection_before_visible_text() {
    let (listener, engine) = setup(ApiKind::Responses, &[1, 1]).await;
    let (primary, mut turn) = open_chunked_turn(
        &listener,
        &engine,
        "data: {\"type\":\"response.created\"}\n\ndata: {\"type\":\"response.reasoning_text.delta\",\"delta\":\"\"}\n\n",
    ).await;
    settle().await;
    advance(SECOND * 8).await;
    let mut backup = accept_request(&listener).await;
    let reasoning = "data: {\"type\":\"response.reasoning_text.delta\",\"delta\":\"thinking\"}\n\n";
    backup
        .write_all(chunked_sse(reasoning).as_bytes())
        .await
        .unwrap();
    expect_disconnect(primary).await;
    assert!(turn.next().now_or_never().is_none());
    assert!(turn.timing().first_text.is_none());
    advance(SECOND * 3).await;
    send_chunk(
        &mut backup,
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"answer\"}\n\n",
    )
    .await;
    assert_eq!(turn.next().await, Some(EngineEvent::Text("answer".into())));
    let timing = turn.timing();
    assert_eq!(
        timing.first_text.unwrap() - timing.response_headers.unwrap(),
        SECOND * 3
    );
    drop(turn);
    expect_disconnect(backup).await;
}

#[tokio::test(start_paused = true)]
async fn primary_timeout_leaves_the_backup_its_own_first_byte_and_idle_limits() {
    let (listener, engine) = setup(ApiKind::Chat, &[1, 1]).await;
    let mut turn = engine.start(turn_request());
    let primary = accept_request(&listener).await;
    advance(SECOND * 8).await;
    let mut backup = accept_request(&listener).await;
    advance(SECOND * 173).await;
    expect_disconnect(primary).await;
    backup
        .write_all(chunked_sse(ANSWER).as_bytes())
        .await
        .unwrap();
    assert_eq!(turn.next().await, Some(EngineEvent::Text("answer".into())));
    advance(SECOND * 59).await;
    assert!(turn.next().now_or_never().is_none());
    advance(SECOND * 2).await;
    let tail = collect_turn(turn).await;
    assert_eq!(failure(&tail).kind, EngineErrorKind::Timeout);
    assert_eq!(done_count(&tail), 1);
    expect_disconnect(backup).await;
}
