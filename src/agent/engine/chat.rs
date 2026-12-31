use super::{error_from_value, protocol, EngineError, Part, Role, StreamStep, TurnRequest, Usage};
use base64::Engine as _;
use serde_json::{json, Value};

pub(crate) fn request_body(
    request: &TurnRequest,
    model: &str,
    effort: Option<&str>,
    include_usage: bool,
) -> Result<Vec<u8>, EngineError> {
    let mut messages = vec![json!({"role":"system","content":request.instructions})];
    messages.extend(request.messages.iter().map(message_json));
    let mut body = json!({
        "model": model,
        "messages": messages,
        "stream": true,
    });
    if include_usage {
        body["stream_options"] = json!({"include_usage": true});
    }
    if let Some(effort) = effort {
        body["reasoning_effort"] = json!(effort);
    }
    serde_json::to_vec(&body).map_err(|e| protocol(format!("cannot encode request: {e}")))
}

fn message_json(message: &super::Message) -> Value {
    // Many self-hosted chat templates only accept a list when there is a picture.
    let texts: Option<Vec<&str>> = message
        .parts
        .iter()
        .map(|part| match part {
            Part::Text(text) => Some(text.as_str()),
            Part::Jpeg(_) | Part::Page(_) => None,
        })
        .collect();
    let parts = message
        .parts
        .iter()
        .map(|part| match part {
            Part::Page(page) => json!({"type":"text","text":page.prompt()}),
            Part::Text(text) => json!({"type":"text","text":text}),
            Part::Jpeg(bytes) => json!({
                "type":"image_url",
                "image_url":{"url":format!("data:image/jpeg;base64,{}",base64::engine::general_purpose::STANDARD.encode(bytes.as_ref()))}
            }),
        })
        .collect::<Vec<Value>>();
    let content = texts.map_or_else(|| json!(parts), |texts| json!(texts.join("\n")));
    json!({
        "role": match message.role {
            Role::User => "user",
            Role::Assistant => "assistant",
        },
        "content": content,
    })
}

pub(crate) struct ChatStream {
    usage: Usage,
    finish_truncated: Option<bool>,
    done: bool,
}

impl Default for ChatStream {
    fn default() -> Self {
        Self {
            usage: Usage::default(),
            finish_truncated: None,
            done: false,
        }
    }
}

impl ChatStream {
    pub(crate) fn event(&mut self, data: &str) -> Result<StreamStep, EngineError> {
        if data.trim() == "[DONE]" {
            self.done = true;
            return Ok(StreamStep::complete(
                self.finish_truncated.unwrap_or(false),
                self.usage.clone(),
            ));
        }
        let value: Value = serde_json::from_str(data)
            .map_err(|_| protocol("malformed JSON in chat stream".to_string()))?;
        if value.get("error").is_some_and(|error| !error.is_null()) {
            return Err(error_from_value(&value, None));
        }
        if let Some(usage) = value.get("usage").filter(|usage| usage.is_object()) {
            self.usage = chat_usage(usage);
        }
        let Some(choice) = value
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
        else {
            return Ok(StreamStep::default());
        };
        let delta = &choice["delta"];
        let mut step = StreamStep {
            text: delta["content"].as_str().unwrap_or_default().to_owned(),
            reasoning: has_reasoning(delta),
            ..Default::default()
        };
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            let truncated = reason == "length";
            self.finish_truncated = Some(truncated);
            step.text_done = Some(truncated);
        }
        Ok(step)
    }

    pub(crate) fn terminal(&self) -> Option<(bool, Usage)> {
        (self.done || self.finish_truncated.is_some())
            .then(|| (self.finish_truncated.unwrap_or(false), self.usage.clone()))
    }
}

fn has_reasoning(delta: &Value) -> bool {
    ["reasoning_content", "reasoning", "reasoning_text"]
        .iter()
        .any(|field| delta[field].as_str().is_some_and(|s| !s.is_empty()))
}

pub(crate) fn plain(value: &Value) -> Result<StreamStep, EngineError> {
    if value.get("error").is_some_and(|error| !error.is_null()) {
        return Err(error_from_value(value, None));
    }
    let usage = value
        .get("usage")
        .filter(|usage| usage.is_object())
        .map(chat_usage)
        .unwrap_or_default();
    let Some(choice) = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
    else {
        return Err(protocol("chat reply has no choice".to_string()));
    };
    let text = choice
        .get("message")
        .and_then(|message| message.get("content"))
        .map(content_text)
        .unwrap_or_default();
    let truncated = choice
        .get("finish_reason")
        .and_then(Value::as_str)
        .is_some_and(|reason| reason == "length");
    Ok(StreamStep {
        text,
        reasoning: has_reasoning(&choice["message"]),
        ..StreamStep::complete(truncated, usage)
    })
}

fn content_text(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.to_string();
    }
    content
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default()
}

fn chat_usage(value: &Value) -> Usage {
    Usage {
        input: value.get("prompt_tokens").and_then(Value::as_u64),
        cached_input: value
            .get("prompt_tokens_details")
            .and_then(|details| details.get("cached_tokens"))
            .and_then(Value::as_u64),
        output: value.get("completion_tokens").and_then(Value::as_u64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::engine::{Message, Part};
    use std::sync::Arc;

    #[test]
    fn request_contains_system_images_and_assistant_parts() {
        let request = TurnRequest {
            has_tab_strip: true,
            has_memories: false,
            instructions: "rules".into(),
            messages: vec![
                Message {
                    role: Role::User,
                    parts: vec![
                        Part::Text("look".into()),
                        Part::Jpeg(Arc::from(&[1, 2][..])),
                        Part::Jpeg(Arc::from(&[3, 4][..])),
                    ],
                },
                Message {
                    role: Role::Assistant,
                    parts: vec![Part::Text("click 1 2".into())],
                },
            ],
            effort: None,
        };
        let body: Value =
            serde_json::from_slice(&request_body(&request, "model", Some("low"), true).unwrap())
                .unwrap();
        assert_eq!(body["model"], "model");
        assert_eq!(body["stream"], true);
        assert_eq!(body["stream_options"]["include_usage"], true);
        assert_eq!(body["reasoning_effort"], "low");
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["content"][0]["type"], "text");
        assert_eq!(
            body["messages"][1]["content"][1]["image_url"]["url"],
            "data:image/jpeg;base64,AQI="
        );
        assert_eq!(
            body["messages"][1]["content"][2]["image_url"]["url"],
            "data:image/jpeg;base64,AwQ="
        );
        assert_eq!(body["messages"][2]["role"], "assistant");
        assert_eq!(body["messages"][2]["content"], "click 1 2");
    }
}
