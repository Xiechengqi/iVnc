use super::*;
use crate::web::auth::{digest, equal_digest};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand_core::{OsRng, RngCore};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::agent) struct Assistant {
    pub id: String,
    pub name: String,
    pub apps: Vec<String>,
    pub enabled: bool,
    pub created: u64,
    pub last_used: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct Record {
    assistant: Assistant,
    digest: [u8; 32],
}

#[derive(Clone)]
pub(crate) struct Access {
    id: String,
    digest: [u8; 32],
}

#[derive(Serialize, Deserialize)]
pub(in crate::agent) struct Call {
    pub time: u64,
    pub assistant_id: String,
    pub name: String,
    pub tool: String,
    pub app: Option<String>,
    pub task_id: Option<u64>,
    pub text: String,
    pub result: String,
}

pub(in crate::agent) fn invalid() -> ApiError {
    ApiError::new("assistant_invalid", "Invalid assistant")
}

fn unknown() -> ApiError {
    ApiError::new("assistant_unknown", "Assistant not found")
}

fn io_error() -> ApiError {
    ApiError::new("assistant_io", "Cannot access assistants")
}

fn denied() -> ApiError {
    ApiError::new("assistant_disabled", "Assistant access denied")
}

impl AgentStore {
    fn sealed_rows<T: serde::de::DeserializeOwned>(
        &self,
        db: &Connection,
        sql: &str,
        kind: &str,
    ) -> Result<Vec<T>, ApiError> {
        let mut query = db.prepare(sql).map_err(|_| io_error())?;
        let mut rows = query.query([]).map_err(|_| io_error())?;
        let mut items = Vec::new();
        while let Some(row) = rows.next().map_err(|_| io_error())? {
            let id: String = row.get(0).map_err(|_| io_error())?;
            let data: Vec<u8> = row.get(1).map_err(|_| io_error())?;
            if let Some(item) = self
                .secrets
                .unseal(format!("agent.{kind}.{id}").as_bytes(), &data)
                .and_then(|json| serde_json::from_str(&json).ok())
            {
                items.push(item);
            } else {
                log::warn!("Skipping unreadable agent {kind}");
            }
        }
        Ok(items)
    }

    fn read_assistants(&self, db: &Connection) -> Result<Vec<Record>, ApiError> {
        self.sealed_rows(
            db,
            "SELECT id,data FROM assistants ORDER BY rowid",
            "assistant",
        )
    }

    fn write_assistant(&self, db: &Connection, record: &Record) -> Result<(), ApiError> {
        let id = &record.assistant.id;
        let json = serde_json::to_vec(record).map_err(|_| io_error())?;
        let sealed = self
            .secrets
            .seal(format!("agent.assistant.{id}").as_bytes(), &json)
            .map_err(|_| io_error())?;
        db.execute(
            "INSERT INTO assistants(id,data) VALUES(?1,?2)
                    ON CONFLICT(id) DO UPDATE SET data=excluded.data",
            params![id, sealed],
        )
        .map_err(|_| io_error())?;
        Ok(())
    }

    pub(in crate::agent) fn assistants(&self) -> Result<Vec<Assistant>, ApiError> {
        Ok(self
            .read_assistants(&self.db.lock().unwrap())?
            .into_iter()
            .map(|r| r.assistant)
            .collect())
    }

    pub(crate) fn authenticate_assistant(
        &self,
        key: Option<&str>,
    ) -> Result<Option<Access>, ApiError> {
        let records = self.read_assistants(&self.db.lock().unwrap())?;
        if records.is_empty() {
            return Ok(None);
        }
        let digest = digest(key.ok_or_else(denied)?);
        let record = records
            .into_iter()
            .find(|r| r.assistant.enabled && equal_digest(&r.digest, &digest))
            .ok_or_else(denied)?;
        Ok(Some(Access {
            id: record.assistant.id,
            digest,
        }))
    }

    pub(in crate::agent) fn authorized(&self, access: &Access) -> Result<Assistant, ApiError> {
        self.read_assistants(&self.db.lock().unwrap())?
            .into_iter()
            .find(|r| {
                r.assistant.id == access.id
                    && r.assistant.enabled
                    && equal_digest(&r.digest, &access.digest)
            })
            .map(|r| r.assistant)
            .ok_or_else(denied)
    }

    pub(in crate::agent) fn edit_assistant(
        &self,
        id: Option<&str>,
        body: Option<Value>,
        apps: &[String],
        now: u64,
    ) -> Result<(Assistant, Option<String>), ApiError> {
        let db = self.db.lock().unwrap();
        let mut records = self.read_assistants(&db)?;
        let mut record = if let Some(id) = id {
            let index = records
                .iter()
                .position(|r| r.assistant.id == id)
                .ok_or_else(unknown)?;
            records.swap_remove(index)
        } else {
            if records.len() >= 20 {
                return Err(ApiError::new("assistant_limit", "At most 20 assistants"));
            }
            Record {
                assistant: Assistant {
                    id: Uuid::new_v4().to_string(),
                    name: String::new(),
                    apps: Vec::new(),
                    enabled: true,
                    created: now,
                    last_used: None,
                },
                digest: [0; 32],
            }
        };
        let renew = id.is_none() || body.is_none();
        if let Some(body) = body {
            let fields = body.as_object().ok_or_else(invalid)?;
            if fields.is_empty()
                || fields
                    .keys()
                    .any(|k| !matches!(k.as_str(), "name" | "apps" | "enabled"))
            {
                return Err(invalid());
            }
            let a = &mut record.assistant;
            if let Some(name) = fields.get("name") {
                a.name = name.as_str().ok_or_else(invalid)?.trim().to_owned();
            }
            if a.name.is_empty() || a.name.chars().count() > 40 {
                return Err(ApiError::new("assistant_name", "Use 1 to 40 characters"));
            }
            let name = a.name.to_lowercase();
            if records
                .iter()
                .any(|r| r.assistant.name.to_lowercase() == name)
            {
                return Err(ApiError::new("assistant_duplicate", "Name already in use"));
            }
            if let Some(enabled) = fields.get("enabled") {
                a.enabled = enabled.as_bool().ok_or_else(invalid)?;
            }
            if let Some(ids) = fields.get("apps") {
                a.apps = serde_json::from_value(ids.clone()).map_err(|_| invalid())?;
            }
            let mut seen = HashSet::new();
            a.apps
                .retain(|id| apps.contains(id) && seen.insert(id.clone()));
        }
        let key = if renew {
            let mut bytes = [0; 32];
            OsRng.try_fill_bytes(&mut bytes).map_err(|_| io_error())?;
            let key = format!("ivnc_mcp_{}", URL_SAFE_NO_PAD.encode(bytes));
            record.digest = digest(&key);
            Some(key)
        } else {
            None
        };
        self.write_assistant(&db, &record)?;
        self.assistant_changes.send_replace(());
        Ok((record.assistant, key))
    }

    pub(in crate::agent) fn delete_assistant(&self, id: &str) -> Result<(), ApiError> {
        if self
            .db
            .lock()
            .unwrap()
            .execute("DELETE FROM assistants WHERE id=?1", [id])
            .map_err(|_| io_error())?
            == 0
        {
            return Err(unknown());
        }
        self.assistant_changes.send_replace(());
        Ok(())
    }

    pub(in crate::agent) fn log_call(&self, mut call: Call) -> Result<(), ApiError> {
        call.text = call.text.chars().take(200).collect();
        // Replacing a poll gives it a new rowid without exposing the task or result.
        let id = match (call.tool.as_str(), call.task_id) {
            ("get_task", Some(task)) => URL_SAFE_NO_PAD.encode(digest(&format!(
                "{}:{task}:{}",
                call.assistant_id, call.result
            ))),
            _ => Uuid::new_v4().to_string(),
        };
        let json = serde_json::to_vec(&call).map_err(|_| io_error())?;
        let sealed = self
            .secrets
            .seal(format!("agent.call.{id}").as_bytes(), &json)
            .map_err(|_| io_error())?;
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction().map_err(|_| io_error())?;
        if let Some(mut record) = self
            .read_assistants(&tx)?
            .into_iter()
            .find(|r| r.assistant.id == call.assistant_id)
        {
            record.assistant.last_used = Some(call.time);
            self.write_assistant(&tx, &record)?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO assistant_calls(id,data) VALUES(?1,?2)",
            params![id, sealed],
        )
        .map_err(|_| io_error())?;
        tx.execute(
            "DELETE FROM assistant_calls WHERE rowid IN
            (SELECT rowid FROM assistant_calls ORDER BY rowid DESC LIMIT -1 OFFSET 200)",
            [],
        )
        .map_err(|_| io_error())?;
        tx.commit().map_err(|_| io_error())?;
        self.assistant_changes.send_replace(());
        Ok(())
    }

    pub(in crate::agent) fn calls(&self) -> Result<Vec<Call>, ApiError> {
        self.sealed_rows(
            &self.db.lock().unwrap(),
            "SELECT id,data FROM assistant_calls ORDER BY rowid DESC LIMIT 50",
            "call",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_digest_survives_and_new_keys_revoke_old_requests() {
        let dir = tempfile::tempdir().unwrap();
        let store = AgentStore::open_at(dir.path()).unwrap();
        let body = json!({"name":"  Private assistant ", "apps":["mail","mail","gone"]});
        let (a, key) = store
            .edit_assistant(None, Some(body), &["mail".into()], 1)
            .unwrap();
        let key = key.unwrap();
        assert_eq!(
            URL_SAFE_NO_PAD
                .decode(key.strip_prefix("ivnc_mcp_").unwrap())
                .unwrap()
                .len(),
            32
        );
        assert_eq!(a.apps, ["mail"]);
        assert_eq!(a.name, "Private assistant");
        assert!(!serde_json::to_string(&a).unwrap().contains("digest"));
        let data: Vec<u8> = store
            .db
            .lock()
            .unwrap()
            .query_row("SELECT data FROM assistants", [], |r| r.get(0))
            .unwrap();
        let json = store
            .secrets
            .unseal(format!("agent.assistant.{}", a.id).as_bytes(), &data)
            .unwrap();
        assert!(!json.contains(&key));
        assert_eq!(
            serde_json::from_str::<Record>(&json).unwrap().digest,
            digest(&key)
        );
        drop(store);
        let store = AgentStore::open_at(dir.path()).unwrap();
        assert!(store
            .edit_assistant(None, Some(json!({"name":"private ASSISTANT"})), &[], 2)
            .is_err());
        assert!(store.authenticate_assistant(Some("bad")).is_err());
        let access = store.authenticate_assistant(Some(&key)).unwrap().unwrap();
        let (_, next) = store.edit_assistant(Some(&a.id), None, &[], 2).unwrap();
        assert!(store.authorized(&access).is_err());
        assert!(store.authenticate_assistant(Some(&key)).is_err());
        assert!(store
            .authenticate_assistant(next.as_deref())
            .unwrap()
            .is_some());
        store
            .edit_assistant(Some(&a.id), Some(json!({"enabled":false})), &[], 3)
            .unwrap();
        assert!(store.authenticate_assistant(next.as_deref()).is_err());
        assert!(store.assistants().unwrap()[0].apps.is_empty());
    }

    #[test]
    fn repeated_polls_move_to_the_front_and_share_one_global_limit() {
        let store = AgentStore::in_memory();
        let log = |time, name: &str, task, result: &str| {
            store
                .log_call(Call {
                    time,
                    assistant_id: name.into(),
                    name: name.into(),
                    tool: "get_task".into(),
                    app: None,
                    task_id: Some(task),
                    text: "消息".repeat(120),
                    result: result.into(),
                })
                .unwrap();
        };
        log(1, "A", 1, "ok");
        log(2, "B", 1, "ok");
        log(3, "A", 1, "task_unknown");
        log(4, "A", 1, "ok");
        let calls = store.calls().unwrap();
        assert_eq!(calls.iter().map(|c| c.time).collect::<Vec<_>>(), [4, 3, 2]);
        assert_eq!(calls[0].text.chars().count(), 200);
        for i in 5..210 {
            log(i, if i % 2 == 0 { "A" } else { "B" }, i, "ok");
        }
        let calls = store.calls().unwrap();
        assert_eq!(calls.len(), 50);
        assert_eq!(calls[0].time, 209);
        assert_eq!(
            store
                .db
                .lock()
                .unwrap()
                .query_row("SELECT count(*) FROM assistant_calls", [], |row| row
                    .get::<_, usize>(0))
                .unwrap(),
            200
        );
    }
}
