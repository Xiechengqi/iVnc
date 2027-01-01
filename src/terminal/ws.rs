use super::session::{AttachError, Attachment, Output};
use crate::web::shared::SharedState;
use axum::extract::ws::{Message, WebSocket};
use futures::{SinkExt, StreamExt};
use log::warn;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use tokio::time::{interval_at, timeout, timeout_at, Duration, Instant};

const PING: Duration = Duration::from_secs(15);
const DEAD: Duration = Duration::from_secs(40);

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum ClientMessage {
    Attach {
        id: Option<String>,
        offset: u64,
        previous: Option<u64>,
        owner: String,
    },
    Ack {
        offset: u64,
    },
    Input {
        data: String,
    },
    Resize {
        cols: u16,
        rows: u16,
    },
    Pong,
}

fn control(value: serde_json::Value) -> Message {
    Message::Text(value.to_string().into())
}

fn startup_error(message: &str) -> serde_json::Value {
    let detail: String = message.chars().take(300).collect();
    json!({"type":"error","detail":detail})
}

pub async fn handle_terminal_websocket(mut socket: WebSocket, state: Arc<SharedState>) {
    let Ok(Some(Ok(Message::Text(text)))) = timeout(Duration::from_secs(10), socket.recv()).await
    else {
        return;
    };
    let Ok(ClientMessage::Attach {
        id,
        offset,
        previous,
        owner,
    }) = serde_json::from_str(&text)
    else {
        return;
    };
    let attachment = match state.terminals.attach(
        &state.config.terminal,
        id.as_deref(),
        offset,
        previous,
        &owner,
    ) {
        Ok(attachment) => attachment,
        Err(err) => {
            let reply = match err {
                AttachError::Full => json!({"type":"full"}),
                AttachError::Displaced => json!({"type":"displaced"}),
                AttachError::Failed(message) => {
                    warn!("cannot start terminal: {message}");
                    startup_error(&message)
                }
            };
            let _ = socket.send(control(reply)).await;
            return;
        }
    };

    // Both halves borrow the same lease. Cancelling auth.run drops it immediately,
    // including while a socket write is blocked.
    let (sender, receiver) = socket.split();
    tokio::select! {
        _ = send_output(sender, &attachment) => {}
        _ = receive_input(receiver, &attachment) => {}
    }
}

async fn send_output(
    mut sender: futures::stream::SplitSink<WebSocket, Message>,
    attachment: &Attachment,
) {
    let mut changed = attachment.subscribe();
    let ready = control(json!({
        "type": "ready", "id": attachment.id(), "generation": attachment.generation,
        "shell": attachment.shell(),
        "start": attachment.start, "replay": attachment.replay, "modes": attachment.modes,
    }));
    if sender.send(ready).await.is_err() {
        return;
    }
    let mut heartbeat = interval_at(Instant::now() + PING, PING);
    loop {
        let message = tokio::select! {
            biased;
            _ = heartbeat.tick() => control(json!({"type":"ping"})),
            output = async {
                loop {
                    if let Some(output) = attachment.next() {
                        return output;
                    }
                    let _ = changed.changed().await;
                }
            } => match output {
                Output::Bytes(frame) => Message::Binary(frame.into()),
                Output::Exit => {
                    let _ = sender.send(control(json!({"type":"exit"}))).await;
                    return;
                }
                Output::Displaced => {
                    let _ = sender.send(control(json!({"type":"displaced"}))).await;
                    return;
                }
            }
        };
        if sender.send(message).await.is_err() {
            return;
        }
    }
}

async fn receive_input(
    mut receiver: futures::stream::SplitStream<WebSocket>,
    attachment: &Attachment,
) {
    let mut deadline = Instant::now() + DEAD;
    let mut redraw = true;
    while let Ok(Some(Ok(message))) = timeout_at(deadline, receiver.next()).await {
        match message {
            Message::Text(text) => match serde_json::from_str(&text) {
                Ok(ClientMessage::Input { data }) => {
                    if !attachment.input(data.as_bytes()) {
                        return;
                    }
                }
                Ok(ClientMessage::Resize { cols, rows }) => {
                    attachment.resize(cols, rows, redraw);
                    redraw = false;
                }
                Ok(ClientMessage::Ack { offset }) => {
                    attachment.ack(offset);
                    deadline = Instant::now() + DEAD;
                }
                Ok(ClientMessage::Pong) => deadline = Instant::now() + DEAD,
                _ => return,
            },
            Message::Binary(data) if !attachment.input(&data) => return,
            Message::Close(_) => return,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_detail_is_limited_to_300_characters() {
        let message = "错".repeat(301);
        assert_eq!(
            startup_error(&message),
            json!({"type":"error","detail":"错".repeat(300)})
        );
    }
}
