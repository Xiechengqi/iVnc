use super::{store::parse_patch, task::TaskView};
use crate::{apps::error::ApiError, web::shared::SharedState};
use axum::{
    body::{Body, Bytes},
    extract::{Path, State},
    http::{header, HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::mpsc;

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| ApiError::from("Agent storage unavailable"))?
}

pub(super) fn task_json(view: TaskView, detail: bool) -> Value {
    let mut value = serde_json::json!({
        "id": view.id,
        "conversation": view.conversation,
        "state": view.state,
        "reason": view.reason,
        "detail": view.detail,
        "question": view.question,
        "request": view.request,
        "corrections": view.corrections,
        "summary": view.summary,
        "target": view.target.json(),
        "started_at": view.started_at,
        "ended_at": view.ended_at,
        "step_count": view.step_count(),
        "usage": view.usage,
        "elapsed_running": view.elapsed_running,
    });
    if let Some(app) = view.start_app {
        value["start_app"] = app.into();
    }
    if let Some(im) = view.im {
        value["im"] = im.into();
    }
    if let Some(assistant) = view.assistant {
        value["assistant"] = serde_json::json!(assistant);
    }
    if let Some(label) = view.permission_click {
        value["permission_click"] = label.into();
        if view.permission_repeat {
            value["permission_repeat"] = true.into();
        }
    }
    if !view.choices.is_empty() {
        value["choices"] = serde_json::json!(view.choices);
    }
    if let Some(schedule) = view.schedule {
        value["schedule"] = serde_json::json!(schedule);
    }
    if let Some(picture) = view.picture {
        value["picture"] = picture.number.into();
    }
    if let Some(error) = view.error {
        value["error"] = serde_json::json!(error);
    }
    if detail {
        if !view.answered.is_empty() {
            value["answered"] = serde_json::json!(view.answered);
        }
        if !view.schedules.is_empty() {
            value["schedules"] = serde_json::json!(view.schedules);
        }
        if !view.memories.is_empty() {
            value["memories"] = serde_json::json!(view.memories);
        }
        if let Some(offer) = view.memory_offer {
            value["memory_offer"] = serde_json::json!(offer);
        }
        if view.tidying {
            value["tidying"] = true.into();
        }
        if !view.pictures.is_empty() {
            value["pictures"] = serde_json::json!(view.pictures);
            value["placements"] = serde_json::json!(view.placements);
        }
        if !view.images.is_empty() {
            value["images"] = serde_json::json!(view.images);
        }
        if !view.links.is_empty() {
            value["links"] = serde_json::json!(view.links);
        }
        if !view.pages.is_empty() {
            value["pages"] = view.pages.into();
        }
        value["steps"] = serde_json::json!(view.steps);
        value["last_round"] = serde_json::json!(view.last_round);
        value["activity"] = serde_json::json!(view.activity);
        value["revision"] = view.revision.into();
    }
    value
}

pub async fn picture(
    State(state): State<Arc<SharedState>>,
    path: Option<Path<(u64, u8)>>,
) -> Response {
    if !state.config.agent.enabled || crate::remote::worker::is_worker() {
        return not_found();
    }
    match blocking(move || match path {
        Some(Path((id, n))) => Ok(state.agent_store()?.picture(id, n).map(Bytes::from)),
        None => Ok(state.agent_service()?.picture().map(Bytes::from_owner)),
    })
    .await
    {
        Ok(Some(picture)) => (
            [
                (header::CONTENT_TYPE, "image/jpeg"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            picture,
        )
            .into_response(),
        Ok(None) => not_found(),
        Err(error) => error_response(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

pub async fn tasks(
    State(state): State<Arc<SharedState>>,
    path: Option<Path<String>>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    if !state.config.agent.enabled || crate::remote::worker::is_worker() {
        return not_found();
    }
    if method == Method::DELETE && !crate::remote::gateway::same_origin(&headers) {
        return (StatusCode::FORBIDDEN, "Invalid request origin").into_response();
    }
    let result = blocking(move || {
        let unknown = || ApiError::new("task_not_found", "Unknown agent task");
        let id = path
            .map(|Path(id)| {
                id.parse::<u64>()
                    .ok()
                    .filter(|id| *id <= i64::MAX as u64)
                    .ok_or_else(unknown)
            })
            .transpose()?;
        let service = state.agent_service()?;
        if method == Method::DELETE {
            if !service.delete_tasks(id)? {
                return Err(unknown());
            }
            return Ok(serde_json::json!({"ok":true}));
        }
        let mut tasks = service.history(id)?;
        if id.is_some() {
            return tasks
                .pop()
                .map(|view| task_json(view, true))
                .ok_or_else(unknown);
        }
        let tasks: Vec<_> = tasks
            .into_iter()
            .map(|view| task_json(view, false))
            .collect();
        Ok(serde_json::json!({"tasks":tasks}))
    })
    .await;
    match result {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(error) => {
            let status = match error.code {
                "task_not_found" => StatusCode::NOT_FOUND,
                "task_running" => StatusCode::CONFLICT,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            error_response(status, error)
        }
    }
}

pub async fn undo_schedule(
    State(state): State<Arc<SharedState>>,
    Path((id, entry)): Path<(u64, String)>,
    headers: HeaderMap,
) -> Response {
    change_task(state, headers, move |service| {
        service.undo_schedule(id, &entry)?;
        Ok(serde_json::json!({"ok":true}))
    })
    .await
}

pub async fn undo_memory(
    State(state): State<Arc<SharedState>>,
    Path((id, entry)): Path<(u64, String)>,
    headers: HeaderMap,
) -> Response {
    change_task(state, headers, move |service| {
        service.undo_memory(id, &entry)?;
        Ok(serde_json::json!({"ok":true}))
    })
    .await
}

pub async fn save_memory(
    State(state): State<Arc<SharedState>>,
    Path((id, offer)): Path<(u64, String)>,
    headers: HeaderMap,
) -> Response {
    change_task(state, headers, move |service| {
        let memory = service.save_memory(id, &offer)?;
        Ok(serde_json::json!({"ok":true,"memory":memory}))
    })
    .await
}

pub async fn add_image(
    State(state): State<Arc<SharedState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    change_task(state, headers, move |service| {
        Ok(serde_json::json!({"id": service.add_image(&body)?}))
    })
    .await
}

async fn change_task(
    state: Arc<SharedState>,
    headers: HeaderMap,
    change: impl FnOnce(&super::service::AgentService) -> Result<Value, ApiError> + Send + 'static,
) -> Response {
    if !state.config.agent.enabled || crate::remote::worker::is_worker() {
        return not_found();
    }
    if !crate::remote::gateway::same_origin(&headers) {
        return (StatusCode::FORBIDDEN, "Invalid request origin").into_response();
    }
    match blocking(move || change(state.agent_service()?.as_ref())).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(error) => {
            let status = match error.code {
                "task_not_found" | "memory_missing" | "app_not_found" | "schedule_unknown" => {
                    StatusCode::NOT_FOUND
                }
                "image_invalid" => StatusCode::BAD_REQUEST,
                "memory_changed" | "memory_limit" | "schedule_changed" => StatusCode::CONFLICT,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            error_response(status, error)
        }
    }
}

pub async fn schedules(
    State(state): State<Arc<SharedState>>,
    path: Option<Path<String>>,
    method: Method,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<std::collections::HashMap<String, String>>,
    body: Bytes,
) -> Response {
    management(state, method, headers, move |service, method| {
        let now = super::service::timestamp();
        match (method, path.as_ref().map(|Path(id)| id.as_str())) {
            (Method::GET, None) if query.contains_key("rule") => {
                let rule: super::schedule::Rule = serde_json::from_str(&query["rule"])
                    .map_err(|_| ApiError::new("schedule_rule", "Invalid schedule rule"))?;
                let zone = query.get("zone").ok_or_else(super::schedule::invalid)?;
                Ok(serde_json::json!({"next_run":rule.preview(zone, now)?}))
            }
            (Method::GET, None) => service.schedules(),
            (Method::POST, Some(id)) => {
                let task = service.run_now(id, now)?;
                Ok(serde_json::json!({"conversation":task.conversation, "task":task.id}))
            }
            (Method::DELETE, Some(id)) => {
                service.delete_schedule(id)?;
                Ok(serde_json::json!({"ok":true}))
            }
            (Method::POST, None) | (Method::PUT, Some(_)) => {
                let body = serde_json::from_slice(&body).map_err(|_| super::schedule::invalid())?;
                let id = path.as_ref().map(|Path(id)| id.as_str());
                Ok(serde_json::json!({"schedule":service.edit_schedule(id, body, now)?}))
            }
            _ => Err(super::schedule::invalid()),
        }
    })
    .await
}

pub async fn im(
    State(state): State<Arc<SharedState>>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !state.config.agent.enabled || crate::remote::worker::is_worker() {
        return not_found();
    }
    if method != Method::GET && !crate::remote::gateway::same_origin(&headers) {
        return error_response(
            StatusCode::FORBIDDEN,
            ApiError::new("im_origin", "Invalid request origin"),
        );
    }
    let result = async {
        let service = blocking(move || {
            state
                .agent_service()
                .map_err(|_| super::store::im::io_error())
        })
        .await?;
        let tail = uri
            .path()
            .strip_prefix("/api/agent/im")
            .unwrap_or_default()
            .trim_matches('/');
        let parts: Vec<String> = tail
            .split('/')
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect();
        let part_refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        match (method.clone(), part_refs.as_slice()) {
            (Method::GET, []) => return blocking(move || service.im_get()).await,
            (Method::POST, ["telegram"]) => return service.im_link_telegram(&body).await,
            (Method::POST, ["wechat"]) => return service.im_link_wechat(&body).await,
            (Method::POST, ["wechat", "digits"]) => {
                return blocking(move || service.im_wechat_digits(&body)).await
            }
            (Method::DELETE, ["wechat", "login"]) => {
                return blocking(move || service.im_wechat_cancel_login()).await
            }
            _ => {}
        }
        let (platform, action) = match (method, part_refs.as_slice()) {
            (Method::PUT, [platform]) => ((*platform).to_owned(), "edit"),
            (Method::DELETE, [platform]) => ((*platform).to_owned(), "delete"),
            (Method::POST, [platform, "code"]) => ((*platform).to_owned(), "code"),
            (Method::POST, [platform, "test"]) => ((*platform).to_owned(), "test"),
            _ => return Err(super::im::invalid()),
        };
        blocking(move || service.im_manage(&platform, action, &body)).await
    }
    .await;
    let mut response = match result {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(e) => {
            let status = match e.code {
                "im_unlinked" => StatusCode::NOT_FOUND,
                "im_linked" | "im_webhook" | "im_in_use" | "im_window" => StatusCode::CONFLICT,
                "im_io" | "internal" => StatusCode::INTERNAL_SERVER_ERROR,
                "im_rate_limited" => StatusCode::TOO_MANY_REQUESTS,
                "im_offline" => StatusCode::BAD_GATEWAY,
                _ => StatusCode::BAD_REQUEST,
            };
            error_response(status, e)
        }
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

pub async fn assistants(
    State(state): State<Arc<SharedState>>,
    path: Option<Path<String>>,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    use super::store::assistants::invalid;
    management(state, method, headers, move |service, method| {
        let id = path.as_ref().map(|Path(id)| id.as_str());
        match (method, id) {
            (Method::GET, None) => service.assistants(),
            (Method::POST, Some(id)) => service.edit_assistant(Some(id), None),
            (Method::DELETE, Some(id)) => {
                service.delete_assistant(id)?;
                Ok(serde_json::json!({"ok":true}))
            }
            (Method::POST, None) | (Method::PUT, Some(_)) => {
                let body = serde_json::from_slice(&body).map_err(|_| invalid())?;
                service.edit_assistant(id, Some(body))
            }
            _ => Err(invalid()),
        }
    })
    .await
}

async fn management(
    state: Arc<SharedState>,
    method: Method,
    headers: HeaderMap,
    action: impl FnOnce(&super::service::AgentService, Method) -> Result<Value, ApiError>
        + Send
        + 'static,
) -> Response {
    let response = if !state.config.agent.enabled || crate::remote::worker::is_worker() {
        not_found()
    } else if method != Method::GET && !crate::remote::gateway::same_origin(&headers) {
        (StatusCode::FORBIDDEN, "Invalid request origin").into_response()
    } else {
        let result = blocking(move || action(state.agent_service()?.as_ref(), method)).await;
        match result {
            Ok(body) => json_response(StatusCode::OK, body),
            Err(error) => {
                let status = match error.code {
                    "schedule_unknown" | "assistant_unknown" => StatusCode::NOT_FOUND,
                    "task_running"
                    | "schedule_changed"
                    | "schedule_limit"
                    | "assistant_limit"
                    | "assistant_duplicate" => StatusCode::CONFLICT,
                    "schedule_io" | "assistant_io" | "internal" => {
                        StatusCode::INTERNAL_SERVER_ERROR
                    }
                    _ => StatusCode::BAD_REQUEST,
                };
                error_response(status, error)
            }
        }
    };
    let mut response = response;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

pub async fn conversations(
    State(state): State<Arc<SharedState>>,
    path: Option<Path<String>>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    if !state.config.agent.enabled || crate::remote::worker::is_worker() {
        return not_found();
    }
    if method == Method::DELETE && !crate::remote::gateway::same_origin(&headers) {
        return (StatusCode::FORBIDDEN, "Invalid request origin").into_response();
    }
    let result = blocking(move || {
        let unknown = || ApiError::new("conversation_unknown", "Unknown agent conversation");
        let id = path
            .map(|Path(id)| {
                id.parse::<u64>()
                    .ok()
                    .filter(|id| *id <= i64::MAX as u64)
                    .ok_or_else(unknown)
            })
            .transpose()?;
        let service = state.agent_service()?;
        match (method, id) {
            (Method::GET, None) => {
                let (conversations, enabled) = service.conversations()?;
                Ok(serde_json::json!({"conversations": conversations, "enabled_schedules": enabled}))
            }
            (Method::GET, Some(id)) => {
                let tasks: Vec<_> = service
                    .conversation_tasks(id)?
                    .into_iter()
                    .map(|view| task_json(view, true))
                    .collect();
                Ok(serde_json::json!({"id":id,"tasks":tasks}))
            }
            (Method::DELETE, Some(id)) => {
                if !service.delete_conversation(id)? {
                    return Err(unknown());
                }
                Ok(serde_json::json!({"ok":true}))
            }
            _ => Err(unknown()),
        }
    })
    .await;
    match result {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(error) => {
            let status = match error.code {
                "conversation_unknown" => StatusCode::NOT_FOUND,
                "conversation_running" => StatusCode::CONFLICT,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            error_response(status, error)
        }
    }
}

pub async fn config_get(State(state): State<Arc<SharedState>>) -> Response {
    if !state.config.agent.enabled {
        return not_found();
    }
    match blocking(move || Ok(state.agent_store()?.settings()?)).await {
        Ok(settings) => json_response(StatusCode::OK, settings.response_json()),
        Err(error) => error_response(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

pub async fn config_put(
    State(state): State<Arc<SharedState>>,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    if !state.config.agent.enabled {
        return not_found();
    }
    let patch = match parse_patch(&body) {
        Ok(patch) => patch,
        Err(error) => return error_response(StatusCode::BAD_REQUEST, error),
    };
    let result = blocking(move || {
        let settings = state.agent_store()?.save(&patch)?;
        if let Ok(service) = state.agent_service() {
            service.settings_changed(&settings);
        }
        Ok(settings)
    })
    .await;
    match result {
        Ok(settings) => json_response(StatusCode::OK, settings.response_json()),
        Err(error) => {
            let status = if error.code == "key_required" || error.code.starts_with("agent_") {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            error_response(status, error)
        }
    }
}

pub async fn test_post(State(state): State<Arc<SharedState>>, body: Bytes) -> Response {
    if !state.config.agent.enabled {
        return not_found();
    }
    let body = if body.is_empty() {
        Value::Object(serde_json::Map::new())
    } else {
        match serde_json::from_slice(&body) {
            Ok(body) => body,
            Err(_) => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    ApiError::new("agent_config_invalid", "agent test settings must be JSON"),
                );
            }
        }
    };
    let patch = match parse_patch(&body) {
        Ok(patch) => patch,
        Err(error) => return error_response(StatusCode::BAD_REQUEST, error),
    };
    let shared = Arc::clone(&state);
    let stored = match blocking(move || shared.agent_store()?.merged(&patch)).await {
        Ok(stored) => stored,
        Err(error) => {
            let status = if error.code == "key_required" || error.code.starts_with("agent_") {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            return error_response(status, error);
        }
    };
    let Some(permit) = state.try_acquire_agent_test() else {
        return error_response(
            StatusCode::CONFLICT,
            ApiError::new("test_running", "model test is already running"),
        );
    };
    let (events, receiver) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        crate::agent::probe::run_test(stored, move |value| {
            let mut line = value.to_string().into_bytes();
            line.push(b'\n');
            let _ = events.send(Bytes::from(line));
        })
        .await;
    });
    let guard = TestBodyGuard {
        task,
        _permit: permit,
    };
    let stream = futures::stream::unfold((receiver, guard), |(mut receiver, guard)| async move {
        receiver
            .recv()
            .await
            .map(|bytes| (Ok::<Bytes, std::io::Error>(bytes), (receiver, guard)))
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

struct TestBodyGuard {
    task: tokio::task::JoinHandle<()>,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl Drop for TestBodyGuard {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn json_response(status: StatusCode, body: Value) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

fn error_response(status: StatusCode, error: ApiError) -> Response {
    json_response(status, error.body())
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "Not found").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::time::Duration;

    fn test_state(enabled: bool) -> Arc<SharedState> {
        let mut config = crate::config::Config::default();
        config.agent.enabled = enabled;
        let (input_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let state = Arc::new(SharedState::new(
            config.clone(),
            crate::config::ui::UiConfig::from_env(&config),
            input_tx,
            Arc::new(crate::runtime_settings::RuntimeSettings::new(&config)),
            None,
            Some(false),
        ));
        state.set_agent_store(Arc::new(crate::agent::store::AgentStore::in_memory()));
        state
    }

    async fn body_json(response: Response) -> Value {
        let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    #[tokio::test]
    async fn schedule_api_checks_origins_and_keeps_partial_edits_private() {
        let state = test_state(true);
        let create = json!({"text":"inbox", "zone":"UTC", "enabled":false,
            "rule":{"kind":"hourly","hours":2,"minute":15}});
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "localhost".parse().unwrap());
        headers.insert(header::ORIGIN, "https://other.example".parse().unwrap());
        let request = |method, path: Option<String>, headers, value: Value| {
            schedules(
                State(state.clone()),
                path.map(Path),
                method,
                headers,
                axum::extract::Query(Default::default()),
                Bytes::from(value.to_string()),
            )
        };
        let rejected = request(Method::POST, None, headers, create.clone()).await;
        assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
        assert_eq!(rejected.headers()[header::CACHE_CONTROL], "no-store");
        let saved = request(Method::POST, None, HeaderMap::new(), create).await;
        assert_eq!(saved.status(), StatusCode::OK);
        let id = body_json(saved).await["schedule"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let updated = request(
            Method::PUT,
            Some(id.clone()),
            HeaderMap::new(),
            json!({"text":"mail"}),
        )
        .await;
        let updated = body_json(updated).await;
        assert_eq!(updated["schedule"]["rule"]["hours"], 2);
        assert_eq!(updated["schedule"]["enabled"], false);
        let list = request(Method::GET, None, HeaderMap::new(), Value::Null).await;
        assert_eq!(list.headers()[header::CACHE_CONTROL], "no-store");
        let list = body_json(list).await;
        assert_eq!(list["schedules"].as_array().unwrap().len(), 1);
        assert_eq!(list["schedules"][0]["text"], "mail");
        let run = request(
            Method::POST,
            Some(id.clone()),
            HeaderMap::new(),
            Value::Null,
        )
        .await;
        assert_eq!(body_json(run).await["code"], "agent_not_configured");
        let delete = request(
            Method::DELETE,
            Some(id.clone()),
            HeaderMap::new(),
            Value::Null,
        )
        .await;
        assert_eq!(delete.status(), StatusCode::OK);
        let missing = request(Method::DELETE, Some(id), HeaderMap::new(), Value::Null).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert_eq!(body_json(missing).await["code"], "schedule_unknown");
    }

    #[tokio::test]
    async fn config_round_trip_never_returns_the_key() {
        let state = test_state(true);
        let response = config_get(State(Arc::clone(&state))).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        assert_eq!(body["configured"], false);
        assert_eq!(body["key_set"], false);
        assert_eq!(body["coordinates"], "image_pixels");
        assert!(body.get("key").is_none());

        let response = config_put(
            State(Arc::clone(&state)),
            axum::Json(json!({
                "api":"responses",
                "base_url":"https://models.example/v1",
                "key":"secret-key",
                "model":"vision-model",
                "effort":"low",
                "coordinates":"normalized",
                "max_side":1024,
                "mode":"careful",
                "instructions":"Check before deleting",
                "max_steps":50,
                "max_minutes":10
            })),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        assert_eq!(body["configured"], true);
        assert_eq!(body["key_set"], true);
        assert_eq!(body["api"], "responses");
        assert_eq!(body["model"], "vision-model");
        assert_eq!(body["coordinates"], "normalized");
        assert!(!body.to_string().contains("secret-key"));

        let response = config_put(
            State(Arc::clone(&state)),
            axum::Json(json!({"model":"other-model"})),
        )
        .await;
        assert_eq!(body_json(response).await["key_set"], true);
        let response = config_get(State(Arc::clone(&state))).await;
        let body = body_json(response).await;
        assert_eq!(body["model"], "other-model");
        assert_eq!(body["coordinates"], "normalized");
        assert_eq!(body["key_set"], true);
        assert!(!body.to_string().contains("secret-key"));

        let response = config_put(State(state), axum::Json(json!({"key":""}))).await;
        assert_eq!(body_json(response).await["key_set"], false);
    }

    #[tokio::test]
    async fn config_validation_errors_use_api_error_shape_and_name_the_field() {
        let state = test_state(true);
        let response = config_put(
            State(Arc::clone(&state)),
            axum::Json(json!({"max_side":100})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = body_json(response).await;
        assert_eq!(body["code"], "agent_max_side_invalid");
        assert_eq!(body["params"]["field"], "max_side");
        assert!(body["error"].as_str().unwrap().contains("max_side"));

        let response = config_put(
            State(state),
            axum::Json(json!({"proxy":"http://user:pass@proxy.example"})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = body_json(response).await;
        assert_eq!(body["code"], "agent_proxy_invalid");
        assert!(body["error"].as_str().unwrap().contains("proxy"));
    }

    #[tokio::test]
    async fn key_required_is_a_bad_request_with_the_stable_code() {
        let state = test_state(true);
        config_put(
            State(Arc::clone(&state)),
            axum::Json(json!({"base_url":"http://models.example:8080/v1","key":"secret-key"})),
        )
        .await;
        let response = config_put(
            State(state),
            axum::Json(json!({"base_url":"https://models.example:8080/v1"})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = body_json(response).await;
        assert_eq!(body["code"], "key_required");
        assert_eq!(body["params"]["field"], "key");
    }

    #[tokio::test]
    async fn disabled_feature_answers_not_found_without_using_the_store() {
        let state = test_state(false);
        let response = config_get(State(Arc::clone(&state))).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let response = config_put(State(state), axum::Json(json!({"model":"vision"}))).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    async fn body_bytes(response: Response) -> Bytes {
        axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap()
    }

    fn ndjson(bytes: &[u8]) -> Vec<Value> {
        String::from_utf8(bytes.to_vec())
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn test_validation_and_key_required_do_not_start_a_test_or_save() {
        let state = test_state(true);
        config_put(
            State(Arc::clone(&state)),
            axum::Json(json!({"base_url":"http://models.example:8080/v1","key":"secret-key"})),
        )
        .await;
        let response = test_post(
            State(Arc::clone(&state)),
            Bytes::from(json!({"base_url":"https://models.example:8080/v1"}).to_string()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body_json(response).await["code"], "key_required");

        let response = test_post(
            State(Arc::clone(&state)),
            Bytes::from(json!({"max_side":100}).to_string()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body_json(response).await["code"], "agent_max_side_invalid");

        let response = test_post(State(Arc::clone(&state)), Bytes::from("not json")).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body_json(response).await["code"], "agent_config_invalid");

        let stored = state.agent_store().unwrap().settings().unwrap();
        assert_eq!(stored.settings.base_url, "http://models.example:8080/v1");
        assert!(stored.settings.max_side != 100);
    }

    #[tokio::test]
    async fn test_reply_is_newline_delimited_json_even_when_unconfigured() {
        let state = test_state(true);
        let response = test_post(State(Arc::clone(&state)), Bytes::new()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/x-ndjson"
        );
        let lines = ndjson(&body_bytes(response).await);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["step"], "connect");
        assert_eq!(lines[0]["ok"], false);
        assert_eq!(lines[0]["detail"]["kind"], "config");
        assert_eq!(lines[1]["step"], "end");
        assert!(lines[1]["suggested"].is_object());
    }

    struct HeldModel {
        base_url: String,
        requested: Arc<tokio::sync::Notify>,
        disconnected: Arc<tokio::sync::Notify>,
        bodies: Arc<std::sync::Mutex<Vec<Value>>>,
        server: tokio::task::JoinHandle<()>,
    }

    async fn read_held_request(stream: &mut tokio::net::TcpStream) -> Option<Vec<u8>> {
        use tokio::io::AsyncReadExt;
        let mut bytes = Vec::new();
        let mut scratch = [0u8; 4096];
        let header_end = loop {
            if let Some(position) = bytes
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .map(|position| position + 4)
            {
                break position;
            }
            let read = stream.read(&mut scratch).await.ok()?;
            if read == 0 {
                return None;
            }
            bytes.extend_from_slice(&scratch[..read]);
        };
        let head = std::str::from_utf8(&bytes[..header_end]).ok()?.to_string();
        let length = head
            .split("\r\n")
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
            .and_then(|(_, value)| value.trim().parse::<usize>().ok())?;
        while bytes.len() < header_end + length {
            let read = stream.read(&mut scratch).await.ok()?;
            if read == 0 {
                return None;
            }
            bytes.extend_from_slice(&scratch[..read]);
        }
        Some(bytes[header_end..header_end + length].to_vec())
    }

    async fn held_model() -> HeldModel {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let requested = Arc::new(tokio::sync::Notify::new());
        let disconnected = Arc::new(tokio::sync::Notify::new());
        let bodies = Arc::new(std::sync::Mutex::new(Vec::new()));
        let server = tokio::spawn({
            let requested = Arc::clone(&requested);
            let disconnected = Arc::clone(&disconnected);
            let bodies = Arc::clone(&bodies);
            async move {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let Some(body) = read_held_request(&mut stream).await else {
                        return;
                    };
                    if let Ok(body) = serde_json::from_slice::<Value>(&body) {
                        bodies.lock().unwrap().push(body);
                    }
                    requested.notify_one();
                    let mut byte = [0u8; 1];
                    let _ = stream.read(&mut byte).await;
                    disconnected.notify_one();
                });
            }
        });
        HeldModel {
            base_url: format!("http://127.0.0.1:{port}"),
            requested,
            disconnected,
            bodies,
            server,
        }
    }

    #[tokio::test]
    async fn second_test_conflicts_and_dropping_the_body_cancels_the_model_request() {
        let model = held_model().await;
        let state = test_state(true);
        let patch = json!({
            "base_url": model.base_url,
            "model": "patch-model",
            "key": "unsaved-key"
        });
        let response = test_post(State(Arc::clone(&state)), Bytes::from(patch.to_string())).await;
        assert_eq!(response.status(), StatusCode::OK);
        tokio::time::timeout(Duration::from_secs(1), model.requested.notified())
            .await
            .unwrap();
        assert_eq!(model.bodies.lock().unwrap()[0]["model"], "patch-model");

        let conflict = test_post(State(Arc::clone(&state)), Bytes::new()).await;
        assert_eq!(conflict.status(), StatusCode::CONFLICT);
        assert_eq!(body_json(conflict).await["code"], "test_running");

        drop(response.into_body());
        tokio::time::timeout(Duration::from_secs(1), model.disconnected.notified())
            .await
            .unwrap();
        model.server.abort();
        let stored = state.agent_store().unwrap().settings().unwrap();
        assert_eq!(stored.settings.base_url, "");
        assert_eq!(stored.key, None);
    }

    #[tokio::test]
    async fn disabled_feature_also_hides_the_test_route() {
        let state = test_state(false);
        let response = test_post(State(state), Bytes::new()).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}
