//! Sends the first request of a task to a real model and tells what it would do.
//! Started by hand: the cases are in `ASK_CASES`, the service is in `API`,
//! `BASE_URL`, `KEY`, `MODEL` and `EFFORT`, as for `scripts/ai_scoring`.
use super::*;
use crate::{
    agent::{
        command::{Command, Line, LineParser},
        run::tests::{mock_server, soon, FakeApps},
        store::parse_patch,
    },
    apps::app::AppStatus,
};
use futures::StreamExt;
use serde::Deserialize;
use serde_json::json;
use std::env;

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Expected {
    Ask,
    Own,
    Go,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    text: String,
    expected: Expected,
    /// Names of the applications. The first ones are running.
    apps: Vec<String>,
    #[serde(default)]
    running: usize,
    /// What iVnc runs every day at 08:00, in the first application.
    #[serde(default)]
    schedules: Vec<String>,
    #[serde(default)]
    habits: Vec<String>,
    /// Words that an answer without another look must contain.
    #[serde(default)]
    answer: Vec<String>,
}

/// The path and the body of the request that the service itself builds.
async fn first_request(case: &Case, api: &str, model: &str, effort: &str) -> (String, Value) {
    let (base, mut requests, server) = mock_server(|_, _| Vec::new()).await;
    let store = Arc::new(AgentStore::in_memory());
    let patch = json!({"api":api, "base_url":base, "model":model, "effort":effort, "key":"none"});
    store.save(&parse_patch(&patch).unwrap()).unwrap();
    let apps = FakeApps::new();
    for (i, name) in case.apps.iter().enumerate() {
        let status = if i < case.running {
            AppStatus::Running
        } else {
            AppStatus::Stopped
        };
        apps.add(&format!("app{i}"), name, status);
    }
    for habit in &case.habits {
        store.save_memory("app0", None, "", habit).unwrap();
    }
    let service = AgentService::with_connector(
        store,
        Some(apps),
        Arc::new(|_| Arc::new(|| Box::pin(std::future::pending()))),
    );
    for text in &case.schedules {
        let body = json!({"app":"app0", "text":text, "zone":"Asia/Shanghai",
            "rule":{"kind":"daily", "time":"08:00", "weekdays":[1, 2, 3, 4, 5, 6, 7]}});
        service.edit_schedule(None, body, timestamp()).unwrap();
    }
    let zone = Some("Asia/Shanghai".into());
    service
        .start_task(case.text.clone().into(), None, None, false, Some(480), zone)
        .unwrap();
    let request = soon(requests.recv()).await.unwrap();
    service.stop().unwrap();
    server.abort();
    (request.path.clone(), request.json())
}

/// Errors carry neither the address nor the key.
async fn reply(
    client: &reqwest::Client,
    url: &str,
    key: &str,
    body: &Value,
) -> Result<String, String> {
    let response = client
        .post(url)
        .bearer_auth(key)
        .json(body)
        .send()
        .await
        .map_err(|error| error.without_url().to_string())?;
    if !response.status().is_success() {
        return Err(response.status().to_string());
    }
    let stream = response.text();
    let stream = stream
        .await
        .map_err(|error| error.without_url().to_string())?;
    let text: String = stream
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line.strip_prefix("data:")?).ok())
        .filter_map(|event| {
            let delta = if event["type"] == "response.output_text.delta" {
                &event["delta"]
            } else {
                &event["choices"][0]["delta"]["content"]
            };
            delta.as_str().map(str::to_owned)
        })
        .collect();
    if text.trim().is_empty() {
        return Err("empty reply".into());
    }
    Ok(text)
}

/// The first command that does something, and whether that is right.
fn judge(case: &Case, reply: &str) -> (bool, String) {
    let mut parser = LineParser::default();
    let mut lines = parser.push(reply);
    lines.extend(parser.finish(false));
    let command = lines
        .into_iter()
        .filter_map(|line| match line {
            Line::Command(command) => Some(command),
            Line::Invalid { .. } => None,
        })
        .find(|command| !matches!(command, Command::Note { .. } | Command::Remember { .. }));
    let Some(command) = command else {
        return (false, format!("no command: {reply:?}"));
    };
    let asks = matches!(command, Command::Ask { .. });
    let right = match (case.expected, &command) {
        (Expected::Ask, Command::Ask { choices, .. }) => choices.len() > 1,
        (Expected::Ask, _) => false,
        (Expected::Go, _) => !asks,
        (Expected::Own, Command::Ivnc) => true,
        (Expected::Own, Command::Done { text: Some(text) }) => {
            case.answer.iter().all(|word| text.contains(word))
        }
        (Expected::Own, _) => false,
    };
    (right, command.source())
}

#[tokio::test]
#[ignore = "needs a model service"]
async fn first_round() {
    let var = |name: &str| env::var(name).unwrap_or_default();
    let cases: Vec<Case> = serde_json::from_str(&var("ASK_CASES")).expect("ASK_CASES");
    let repeat = var("ASK_REPEAT").parse().unwrap_or(1);
    let (api, base, key) = (var("API"), var("BASE_URL"), var("KEY"));
    let (model, effort) = (var("MODEL"), var("EFFORT"));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(180))
        .build()
        .unwrap();
    let mut score = [(0, 0); 3];
    let runs = cases
        .iter()
        .flat_map(|case| std::iter::repeat_n(case, repeat));
    let mut results = futures::stream::iter(runs)
        .map(|case| {
            let (client, api, base, key) = (&client, &api, &base, &key);
            let (model, effort) = (&model, &effort);
            async move {
                let (path, body) = first_request(case, api, model, effort).await;
                let url = format!("{}{path}", base.trim_end_matches('/'));
                (case, reply(client, &url, key, &body).await)
            }
        })
        .buffered(4);
    while let Some((case, reply)) = results.next().await {
        let (name, slot) = match case.expected {
            Expected::Ask => ("ask", 0),
            Expected::Own => ("own", 1),
            Expected::Go => ("go", 2),
        };
        // A failed request says nothing about the rules and is not counted.
        let (mark, command) = match reply {
            Ok(reply) => {
                let (right, command) = judge(case, &reply);
                score[slot].0 += usize::from(right);
                score[slot].1 += 1;
                (if right { "ok" } else { "WRONG" }, command)
            }
            Err(error) => ("FAILED", error),
        };
        println!("{mark:6} {name:3} {} {:?} -> {command}", case.id, case.text);
    }
    let [ask, own, go] = score;
    println!(
        "asked when ambiguous {}/{}, iVnc's own list used {}/{}, asked although clear {}/{}",
        ask.0,
        ask.1,
        own.0,
        own.1,
        go.1 - go.0,
        go.1
    );
}
