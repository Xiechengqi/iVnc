use super::{error_from_value, protocol, EngineError, Part, Role, StreamStep, TurnRequest, Usage};
use base64::Engine as _;
use serde_json::{json, Value};

pub(crate) fn request_body(
    request: &TurnRequest,
    model: &str,
    effort: Option<&str>,
) -> Result<Vec<u8>, EngineError> {
    let input: Vec<Value> = request.messages.iter().map(message_json).collect();
    let mut body = json!({
        "model": model,
        "stream": true,
        "store": false,
        "instructions": request.instructions,
        "input": input,
    });
    if let Some(effort) = effort {
        body["reasoning"] = json!({"effort": effort});
    }
    serde_json::to_vec(&body).map_err(|e| protocol(format!("cannot encode request: {e}")))
}

fn message_json(message: &super::Message) -> Value {
    let content: Vec<Value> = message
        .parts
        .iter()
        .filter_map(|part| match (message.role, part) {
            (_, Part::Page(page)) => Some(json!({"type":"input_text","text":page.prompt()})),
            (_, Part::Text(text)) => Some(json!({
                "type": if message.role == Role::Assistant { "output_text" } else { "input_text" },
                "text": text,
            })),
            (Role::User, Part::Jpeg(bytes)) => Some(json!({
                "type":"input_image",
                "image_url":format!("data:image/jpeg;base64,{}",base64::engine::general_purpose::STANDARD.encode(bytes.as_ref())),
            })),
            (Role::Assistant, Part::Jpeg(_)) => None,
        })
        .collect();
    json!({
        "role": match message.role {
            Role::User => "user",
            Role::Assistant => "assistant",
        },
        "content": content,
    })
}

pub(crate) struct ResponsesStream {
    usage: Usage,
    item_truncated: bool,
    has_text: bool,
    terminal: Option<bool>,
}

impl Default for ResponsesStream {
    fn default() -> Self {
        Self {
            usage: Usage::default(),
            item_truncated: false,
            has_text: false,
            terminal: None,
        }
    }
}

impl ResponsesStream {
    pub(crate) fn event(&mut self, data: &str) -> Result<StreamStep, EngineError> {
        let value: Value = serde_json::from_str(data)
            .map_err(|_| protocol("malformed JSON in responses stream".to_string()))?;
        if value.get("error").is_some_and(|error| !error.is_null()) {
            return Err(error_from_value(&value, None));
        }
        let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
        let mut step = StreamStep::default();
        match kind {
            "response.output_text.delta" => {
                if let Some(text) = value.get("delta").and_then(Value::as_str) {
                    self.has_text |= !text.is_empty();
                    step.text = text.to_owned();
                }
            }
            "response.reasoning_text.delta"
            | "response.reasoning_summary_text.delta"
            | "response.reasoning.delta" => {
                step.reasoning = value["delta"].as_str().is_some_and(|s| !s.is_empty());
            }
            "response.output_item.done" => {
                let item = value.get("item").unwrap_or(&value);
                if item.get("type").and_then(Value::as_str) == Some("message") {
                    match item.get("status").and_then(Value::as_str) {
                        Some("incomplete") => self.item_truncated = true,
                        // Another message may follow, but this one ends its last
                        // line, which can run without waiting for the usage.
                        Some("completed") if self.has_text => step.text.push('\n'),
                        _ => {}
                    }
                }
            }
            "response.completed" | "response.incomplete" => {
                let response = value.get("response").unwrap_or(&value);
                if let Some(usage) = response.get("usage").filter(|usage| usage.is_object()) {
                    self.usage = responses_usage(usage);
                }
                let truncated = kind == "response.incomplete" || self.item_truncated;
                self.terminal = Some(truncated);
                return Ok(StreamStep::complete(truncated, self.usage.clone()));
            }
            "response.failed" | "error" => {
                return Err(error_from_value(&value, None));
            }
            _ => {}
        }
        Ok(step)
    }

    pub(crate) fn terminal(&self) -> Option<(bool, Usage)> {
        self.terminal
            .map(|truncated| (truncated, self.usage.clone()))
    }
}

pub(crate) fn plain(value: &Value) -> Result<StreamStep, EngineError> {
    if value.get("error").is_some_and(|error| !error.is_null()) {
        return Err(error_from_value(value, None));
    }
    if value.get("status").and_then(Value::as_str) == Some("failed") {
        return Err(error_from_value(value, None));
    }
    let usage = value
        .get("usage")
        .filter(|usage| usage.is_object())
        .map(responses_usage)
        .unwrap_or_default();
    let mut text = String::new();
    if let Some(items) = value.get("output").and_then(Value::as_array) {
        for item in items {
            if item.get("type").and_then(Value::as_str) != Some("message") {
                continue;
            }
            if let Some(parts) = item.get("content").and_then(Value::as_array) {
                for part in parts {
                    if part.get("type").and_then(Value::as_str) == Some("output_text") {
                        if let Some(part_text) = part.get("text").and_then(Value::as_str) {
                            text.push_str(part_text);
                        }
                    }
                }
            }
        }
    }
    if text.is_empty() {
        text = value
            .get("output_text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
    }
    if text.is_empty() && value.get("output").is_none() && value.get("output_text").is_none() {
        return Err(protocol("responses reply has no output".to_string()));
    }
    let truncated = value
        .get("status")
        .and_then(Value::as_str)
        .is_some_and(|status| status == "incomplete")
        || value
            .get("incomplete_details")
            .is_some_and(|details| !details.is_null());
    Ok(StreamStep {
        text,
        ..StreamStep::complete(truncated, usage)
    })
}

fn responses_usage(value: &Value) -> Usage {
    Usage {
        input: value.get("input_tokens").and_then(Value::as_u64),
        cached_input: value
            .get("input_tokens_details")
            .and_then(|details| details.get("cached_tokens"))
            .and_then(Value::as_u64),
        output: value.get("output_tokens").and_then(Value::as_u64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::engine::Message;
    use std::sync::Arc;

    #[test]
    fn request_uses_responses_content_types() {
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
                    parts: vec![Part::Text("done".into())],
                },
            ],
            effort: None,
        };
        let body: Value =
            serde_json::from_slice(&request_body(&request, "model", Some("low")).unwrap()).unwrap();
        assert_eq!(body["stream"], true);
        assert_eq!(body["store"], false);
        assert_eq!(body["instructions"], "rules");
        assert_eq!(body["reasoning"]["effort"], "low");
        assert_eq!(body["input"][0]["content"][0]["type"], "input_text");
        assert_eq!(body["input"][0]["content"][1]["type"], "input_image");
        assert_eq!(
            body["input"][0]["content"][1]["image_url"],
            "data:image/jpeg;base64,AQI="
        );
        assert_eq!(
            body["input"][0]["content"][2]["image_url"],
            "data:image/jpeg;base64,AwQ="
        );
        assert_eq!(body["input"][1]["content"][0]["type"], "output_text");
    }
}
