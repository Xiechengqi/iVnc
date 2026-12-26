use super::{
    command::CoordinateSpace,
    engine::{ApiKind, EngineConfig},
    task::{TaskMode, TaskSettings},
};
use crate::apps::error::ApiError;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    sync::Mutex,
    time::Duration,
};

const KEY_AAD: &str = "agent.settings.key";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentSettings {
    pub api: ApiKind,
    pub base_url: String,
    pub model: String,
    pub proxy: String,
    pub effort: String,
    pub coordinates: CoordinateSpace,
    pub max_side: u32,
    pub mode: TaskMode,
    pub instructions: String,
    pub max_steps: u32,
    pub max_minutes: u32,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            api: ApiKind::Chat,
            base_url: String::new(),
            model: String::new(),
            proxy: String::new(),
            effort: String::new(),
            coordinates: CoordinateSpace::Normalized,
            max_side: 1280,
            mode: TaskMode::Balanced,
            instructions: String::new(),
            max_steps: 100,
            max_minutes: 30,
        }
    }
}

impl AgentSettings {
    pub fn configured(&self) -> bool {
        !self.base_url.trim().is_empty() && !self.model.trim().is_empty()
    }

    pub fn task_settings(&self) -> TaskSettings {
        TaskSettings {
            max_side: self.max_side,
            coordinate_space: self.coordinates,
            mode: self.mode,
            custom_instructions: non_empty(&self.instructions),
            effort: non_empty(&self.effort),
            step_limit: self.max_steps as usize,
            running_limit: Duration::from_secs(u64::from(self.max_minutes) * 60),
        }
    }
}

fn non_empty(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_string())
}

pub struct StoredSettings {
    pub settings: AgentSettings,
    pub key: Option<String>,
}

impl std::fmt::Debug for StoredSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredSettings")
            .field("settings", &self.settings)
            .field("key", &self.key.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl StoredSettings {
    pub fn engine_config(&self) -> EngineConfig {
        EngineConfig {
            api: self.settings.api,
            base_url: self.settings.base_url.clone(),
            key: self.key.clone(),
            model: self.settings.model.clone(),
            proxy: non_empty(&self.settings.proxy),
            effort: non_empty(&self.settings.effort),
        }
    }

    pub fn response_json(&self) -> Value {
        let mut body = serde_json::to_value(&self.settings).unwrap_or_else(|_| Value::Null);
        if let Value::Object(ref mut object) = body {
            object.insert("key_set".into(), Value::Bool(self.key.is_some()));
            object.insert("configured".into(), Value::Bool(self.settings.configured()));
        }
        body
    }
}

#[derive(Clone, Default)]
pub struct SettingsPatch {
    pub api: Option<ApiKind>,
    pub base_url: Option<String>,
    pub key: Option<String>,
    pub model: Option<String>,
    pub proxy: Option<String>,
    pub effort: Option<String>,
    pub coordinates: Option<CoordinateSpace>,
    pub max_side: Option<u32>,
    pub mode: Option<TaskMode>,
    pub instructions: Option<String>,
    pub max_steps: Option<u32>,
    pub max_minutes: Option<u32>,
}

impl std::fmt::Debug for SettingsPatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The key as typed by the user must not end up in a log.
        f.debug_struct("SettingsPatch").finish_non_exhaustive()
    }
}

pub struct AgentStore {
    db: Mutex<Connection>,
    secrets: crate::secrets::SecretBox,
}

impl AgentStore {
    pub fn open() -> Result<Self, String> {
        Self::open_at(&crate::paths::ivnc_home())
    }

    pub fn open_at(root: &Path) -> Result<Self, String> {
        fs::create_dir_all(root).map_err(|e| e.to_string())?;
        let secrets = crate::secrets::SecretBox::open_key_file(&root.join("agent.key"))?;
        let path = root.join("agent.db");
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .map_err(|e| e.to_string())?;
        fs::set_permissions(&path, PermissionsExt::from_mode(0o600)).map_err(|e| e.to_string())?;
        Self::open_connection(Connection::open(path).map_err(|e| e.to_string())?, secrets)
    }

    fn open_connection(db: Connection, secrets: crate::secrets::SecretBox) -> Result<Self, String> {
        db.busy_timeout(Duration::from_secs(5))
            .map_err(|e| e.to_string())?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS settings (
               id INTEGER PRIMARY KEY CHECK(id=1),
               data TEXT NOT NULL,
               key BLOB
             );",
        )
        .map_err(|e| e.to_string())?;
        let data = serde_json::to_string(&AgentSettings::default()).map_err(|e| e.to_string())?;
        db.execute(
            "INSERT OR IGNORE INTO settings(id,data) VALUES(1,?1)",
            [data],
        )
        .map_err(|e| e.to_string())?;
        Ok(Self {
            db: Mutex::new(db),
            secrets,
        })
    }

    #[cfg(test)]
    pub(crate) fn in_memory() -> Self {
        Self::open_connection(
            Connection::open_in_memory().unwrap(),
            crate::secrets::SecretBox::from_key(&[9; 32]),
        )
        .unwrap()
    }

    pub fn settings(&self) -> Result<StoredSettings, String> {
        self.read_settings(&self.db.lock().unwrap())
    }

    fn read_settings(&self, db: &Connection) -> Result<StoredSettings, String> {
        let (data, sealed): (String, Option<Vec<u8>>) = db
            .query_row("SELECT data,key FROM settings WHERE id=1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(|e| e.to_string())?;
        let settings: AgentSettings = serde_json::from_str(&data).map_err(|e| e.to_string())?;
        let key = sealed.and_then(|sealed| self.secrets.unseal(KEY_AAD.as_bytes(), &sealed));
        Ok(StoredSettings { settings, key })
    }

    fn write_settings(&self, db: &Connection, stored: &StoredSettings) -> Result<(), String> {
        let key = stored
            .key
            .as_deref()
            .map(|key| {
                self.secrets
                    .seal(KEY_AAD.as_bytes(), key.as_bytes())
                    .map_err(|_| "Cannot protect agent key".to_string())
            })
            .transpose()?;
        let data = serde_json::to_string(&stored.settings).map_err(|e| e.to_string())?;
        db.execute(
            "UPDATE settings SET data=?1,key=?2 WHERE id=1",
            params![data, key],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn merged(&self, patch: &SettingsPatch) -> Result<StoredSettings, ApiError> {
        let db = self.db.lock().unwrap();
        let current = self.read_settings(&db).map_err(ApiError::from)?;
        merge_patch(current, patch)
    }

    pub fn save(&self, patch: &SettingsPatch) -> Result<StoredSettings, ApiError> {
        let db = self.db.lock().unwrap();
        let current = self.read_settings(&db).map_err(ApiError::from)?;
        let stored = merge_patch(current, patch)?;
        self.write_settings(&db, &stored).map_err(ApiError::from)?;
        Ok(stored)
    }
}

fn merge_patch(current: StoredSettings, patch: &SettingsPatch) -> Result<StoredSettings, ApiError> {
    let mut settings = current.settings.clone();
    if let Some(value) = patch.api {
        settings.api = value;
    }
    if let Some(value) = &patch.base_url {
        settings.base_url = value.clone();
    }
    if let Some(value) = &patch.model {
        settings.model = value.clone();
    }
    if let Some(value) = &patch.proxy {
        settings.proxy = value.clone();
    }
    if let Some(value) = &patch.effort {
        settings.effort = value.clone();
    }
    if let Some(value) = patch.coordinates {
        settings.coordinates = value;
    }
    if let Some(value) = patch.max_side {
        settings.max_side = value;
    }
    if let Some(value) = patch.mode {
        settings.mode = value;
    }
    if let Some(value) = &patch.instructions {
        settings.instructions = value.clone();
    }
    if let Some(value) = patch.max_steps {
        settings.max_steps = value;
    }
    if let Some(value) = patch.max_minutes {
        settings.max_minutes = value;
    }
    validate_settings(&settings)?;

    let destination_changed = patch.base_url.is_some()
        && origin(&settings.base_url) != origin(&current.settings.base_url);
    let proxy_changed = patch.proxy.is_some() && settings.proxy != current.settings.proxy;
    // Removing the key together with the change is as safe as a new one.
    if (destination_changed || proxy_changed) && current.key.is_some() && patch.key.is_none() {
        return Err(ApiError::new(
            "key_required",
            "key: enter the API key again for the new destination",
        )
        .param("field", "key"));
    }
    let key = match &patch.key {
        Some(key) if key.is_empty() => None,
        Some(key) => Some(key.clone()),
        None => current.key,
    };
    Ok(StoredSettings { settings, key })
}

pub fn parse_patch(body: &Value) -> Result<SettingsPatch, ApiError> {
    let object = body.as_object().ok_or_else(|| {
        ApiError::new("agent_config_invalid", "agent config must be a JSON object")
    })?;
    const FIELDS: [&str; 12] = [
        "api",
        "base_url",
        "key",
        "model",
        "proxy",
        "effort",
        "coordinates",
        "max_side",
        "mode",
        "instructions",
        "max_steps",
        "max_minutes",
    ];
    for name in object.keys() {
        if !FIELDS.contains(&name.as_str()) {
            return Err(ApiError::new(
                "agent_field_unknown",
                format!("{name}: unknown agent setting"),
            )
            .param("field", name.clone()));
        }
    }
    Ok(SettingsPatch {
        api: enum_field(object, "api", |value| match value {
            "chat" => Some(ApiKind::Chat),
            "responses" => Some(ApiKind::Responses),
            _ => None,
        })?,
        base_url: string_field(object, "base_url")?.map(|value| value.trim().to_string()),
        key: string_field(object, "key")?.map(|value| value.trim().to_string()),
        model: string_field(object, "model")?.map(|value| value.trim().to_string()),
        proxy: string_field(object, "proxy")?.map(|value| value.trim().to_string()),
        effort: string_field(object, "effort")?.map(|value| value.trim().to_string()),
        coordinates: enum_field(object, "coordinates", |value| match value {
            "normalized" => Some(CoordinateSpace::Normalized),
            "image_pixels" => Some(CoordinateSpace::ImagePixels),
            _ => None,
        })?,
        max_side: number_field(object, "max_side")?,
        mode: enum_field(object, "mode", |value| match value {
            "careful" => Some(TaskMode::Careful),
            "balanced" => Some(TaskMode::Balanced),
            "fast" => Some(TaskMode::Fast),
            _ => None,
        })?,
        instructions: string_field(object, "instructions")?,
        max_steps: number_field(object, "max_steps")?,
        max_minutes: number_field(object, "max_minutes")?,
    })
}

fn string_field(
    object: &serde_json::Map<String, Value>,
    field: &'static str,
) -> Result<Option<String>, ApiError> {
    match object.get(field) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        _ => Err(invalid(field, "must be a string")),
    }
}

fn number_field(
    object: &serde_json::Map<String, Value>,
    field: &'static str,
) -> Result<Option<u32>, ApiError> {
    match object.get(field) {
        None => Ok(None),
        Some(value) => value
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .map(Some)
            .ok_or_else(|| invalid(field, "must be a positive integer")),
    }
}

fn enum_field<T>(
    object: &serde_json::Map<String, Value>,
    field: &'static str,
    parse: impl FnOnce(&str) -> Option<T>,
) -> Result<Option<T>, ApiError> {
    match object.get(field) {
        None => Ok(None),
        Some(Value::String(value)) => parse(value).map(Some).ok_or_else(|| {
            let expected = match field {
                "api" => "must be \"chat\" or \"responses\"",
                "coordinates" => "must be \"normalized\" or \"image_pixels\"",
                "mode" => "must be \"careful\", \"balanced\" or \"fast\"",
                _ => "has an invalid value",
            };
            invalid(field, expected)
        }),
        _ => Err(invalid(field, "must be a string")),
    }
}

fn validate_settings(settings: &AgentSettings) -> Result<(), ApiError> {
    if !settings.base_url.is_empty() {
        let url = reqwest::Url::parse(&settings.base_url)
            .map_err(|_| invalid("base_url", "must be a valid http or https URL"))?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(invalid(
                "base_url",
                "must be an http or https URL without credentials, query or fragment",
            ));
        }
    }
    if !settings.proxy.is_empty() {
        let url = reqwest::Url::parse(&settings.proxy)
            .map_err(|_| invalid("proxy", "must be a valid proxy URL"))?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(invalid("proxy", "must not contain credentials"));
        }
        if reqwest::Proxy::all(&settings.proxy).is_err() {
            return Err(invalid("proxy", "must be a valid proxy URL"));
        }
    }
    if !(768..=2048).contains(&settings.max_side) {
        return Err(invalid("max_side", "must be 768-2048"));
    }
    if settings.instructions.chars().count() > 4000 {
        return Err(invalid("instructions", "must be at most 4000 characters"));
    }
    if !(1..=1000).contains(&settings.max_steps) {
        return Err(invalid("max_steps", "must be 1-1000"));
    }
    if !(1..=240).contains(&settings.max_minutes) {
        return Err(invalid("max_minutes", "must be 1-240"));
    }
    Ok(())
}

fn invalid(field: &'static str, message: impl Into<String>) -> ApiError {
    let code = match field {
        "api" => "agent_api_invalid",
        "base_url" => "agent_base_url_invalid",
        "key" => "agent_key_invalid",
        "model" => "agent_model_invalid",
        "proxy" => "agent_proxy_invalid",
        "effort" => "agent_effort_invalid",
        "coordinates" => "agent_coordinates_invalid",
        "max_side" => "agent_max_side_invalid",
        "mode" => "agent_mode_invalid",
        "instructions" => "agent_instructions_invalid",
        "max_steps" => "agent_max_steps_invalid",
        "max_minutes" => "agent_max_minutes_invalid",
        _ => "agent_config_invalid",
    };
    ApiError::new(code, format!("{field}: {}", message.into())).param("field", field)
}

fn origin(value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    reqwest::Url::parse(value)
        .ok()
        .map(|url| url.origin().ascii_serialization())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tempdir() -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("ivnc-agent-store-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        path
    }

    fn save(store: &AgentStore, body: Value) -> Result<StoredSettings, ApiError> {
        let patch = parse_patch(&body).unwrap();
        store.save(&patch)
    }

    #[test]
    fn settings_round_trip_and_convert_without_exposing_the_key() {
        let store = AgentStore::in_memory();
        let stored = save(
            &store,
            json!({
                "api":"responses",
                "base_url":"https://models.example/v1",
                "key":"secret-key",
                "model":"vision-model",
                "proxy":"http://proxy.example:8080",
                "effort":"low",
                "coordinates":"image_pixels",
                "max_side":2048,
                "mode":"fast",
                "instructions":"Be careful",
                "max_steps":25,
                "max_minutes":12
            }),
        )
        .unwrap();
        assert_eq!(stored.settings.api, ApiKind::Responses);
        assert_eq!(stored.key.as_deref(), Some("secret-key"));

        let response = stored.response_json();
        assert_eq!(response["key_set"], true);
        assert_eq!(response["configured"], true);
        assert_eq!(response["api"], "responses");
        assert_eq!(response["coordinates"], "image_pixels");
        assert!(!response.to_string().contains("secret-key"));
        assert!(response.get("key").is_none());

        let stored = store.settings().unwrap();
        assert_eq!(stored.settings.model, "vision-model");
        assert_eq!(stored.key.as_deref(), Some("secret-key"));
        let engine = stored.engine_config();
        assert_eq!(engine.api, ApiKind::Responses);
        assert_eq!(engine.base_url, "https://models.example/v1");
        assert_eq!(engine.key.as_deref(), Some("secret-key"));
        assert_eq!(engine.model, "vision-model");
        assert_eq!(engine.proxy.as_deref(), Some("http://proxy.example:8080"));
        assert_eq!(engine.effort.as_deref(), Some("low"));
        let task = stored.settings.task_settings();
        assert_eq!(task.max_side, 2048);
        assert_eq!(task.coordinate_space, CoordinateSpace::ImagePixels);
        assert_eq!(task.mode, TaskMode::Fast);
        assert_eq!(task.custom_instructions.as_deref(), Some("Be careful"));
        assert_eq!(task.effort.as_deref(), Some("low"));
        assert_eq!(task.step_limit, 25);
        assert_eq!(task.running_limit, Duration::from_secs(12 * 60));
    }

    #[test]
    fn missing_key_keeps_it_and_empty_key_removes_it() {
        let store = AgentStore::in_memory();
        save(&store, json!({"key":"secret-key"})).unwrap();
        let stored = save(&store, json!({"model":"vision-model"})).unwrap();
        assert_eq!(stored.key.as_deref(), Some("secret-key"));
        let stored = save(&store, json!({"key":""})).unwrap();
        assert_eq!(stored.key, None);
        assert_eq!(store.settings().unwrap().key, None);
    }

    #[test]
    fn stored_key_requires_a_new_key_when_origin_port_scheme_or_proxy_changes() {
        let store = AgentStore::in_memory();
        save(
            &store,
            json!({"base_url":"http://models.example:8080/v1","key":"secret-key"}),
        )
        .unwrap();
        for base_url in [
            "http://models.example:8081/v1",
            "https://models.example:8080/v1",
        ] {
            let error = save(&store, json!({"base_url":base_url})).unwrap_err();
            assert_eq!(error.code, "key_required");
            assert!(error.message.contains("key"));
        }
        assert_eq!(
            store.settings().unwrap().settings.base_url,
            "http://models.example:8080/v1"
        );
        // A different path on the same origin is the same destination for this rule.
        save(
            &store,
            json!({"base_url":"http://models.example:8080/other"}),
        )
        .unwrap();
        let error = save(&store, json!({"proxy":"http://proxy.example:8080"})).unwrap_err();
        assert_eq!(error.code, "key_required");
        save(
            &store,
            json!({"proxy":"http://proxy.example:8080","key":"new-key"}),
        )
        .unwrap();
        assert_eq!(store.settings().unwrap().key.as_deref(), Some("new-key"));
        let stored = save(
            &store,
            json!({"base_url":"http://127.0.0.1:11434/v1","key":" \n"}),
        )
        .unwrap();
        assert_eq!(stored.key, None);
        save(&store, json!({"proxy":""})).unwrap();
    }

    #[test]
    fn validation_names_the_field_and_rejects_bad_values() {
        let store = AgentStore::in_memory();
        for (body, field) in [
            (json!({"api":"unknown"}), "api"),
            (json!({"coordinates":"pixels"}), "coordinates"),
            (json!({"mode":"instant"}), "mode"),
            (json!({"max_side":"1280"}), "max_side"),
        ] {
            let error = parse_patch(&body).unwrap_err();
            assert!(
                error.message.contains(field),
                "{}: {}",
                field,
                error.message
            );
            assert_eq!(error.params["field"], field);
        }
        for (body, field) in [
            (json!({"base_url":"ftp://models.example"}), "base_url"),
            (
                json!({"base_url":"https://user@models.example"}),
                "base_url",
            ),
            (
                json!({"base_url":"https://models.example/v1?x=1"}),
                "base_url",
            ),
            (json!({"proxy":"http://user:pass@proxy.example"}), "proxy"),
            (json!({"max_side":767}), "max_side"),
            (json!({"max_side":2049}), "max_side"),
            (json!({"instructions":"x".repeat(4001)}), "instructions"),
            (json!({"max_steps":0}), "max_steps"),
            (json!({"max_steps":1001}), "max_steps"),
            (json!({"max_minutes":0}), "max_minutes"),
            (json!({"max_minutes":241}), "max_minutes"),
        ] {
            let patch = parse_patch(&body).unwrap();
            let error = store.save(&patch).unwrap_err();
            assert!(
                error.message.contains(field),
                "{}: {}",
                field,
                error.message
            );
            assert_eq!(error.params["field"], field);
        }
        let error = parse_patch(&json!({"surprise":true})).unwrap_err();
        assert!(error.message.contains("surprise"));
    }

    #[test]
    fn defaults_are_unconfigured_and_empty_optional_values_are_not_sent() {
        let store = AgentStore::in_memory();
        let stored = store.settings().unwrap();
        assert!(!stored.settings.configured());
        assert_eq!(stored.response_json()["configured"], false);
        assert_eq!(stored.response_json()["key_set"], false);
        let engine = stored.engine_config();
        assert_eq!(engine.proxy, None);
        assert_eq!(engine.effort, None);
        let task = stored.settings.task_settings();
        assert_eq!(task.custom_instructions, None);
        assert_eq!(task.max_side, 1280);
        assert_eq!(task.step_limit, 100);
        save(
            &store,
            json!({"base_url":"http://localhost:11434/v1","model":"local"}),
        )
        .unwrap();
        assert!(store.settings().unwrap().settings.configured());
    }

    #[test]
    fn files_are_private_and_settings_survive_reopening() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempdir();
        {
            let store = AgentStore::open_at(&root).unwrap();
            save(
                &store,
                json!({"base_url":"http://models.example","model":"vision","key":"secret-key"}),
            )
            .unwrap();
        }
        for name in ["agent.key", "agent.db"] {
            let mode = fs::metadata(root.join(name)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{name}");
        }
        let database = fs::read(root.join("agent.db")).unwrap();
        assert!(!database.windows(10).any(|w| w == b"secret-key"));
        let store = AgentStore::open_at(&root).unwrap();
        let stored = store.settings().unwrap();
        assert_eq!(stored.settings.model, "vision");
        assert_eq!(stored.key.as_deref(), Some("secret-key"));
        let _ = fs::remove_dir_all(root);
    }
}
