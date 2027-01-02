use super::{
    command::CoordinateSpace,
    engine::{ApiKind, EngineConfig},
    images::{Sent, FIRST, PER_TASK},
    memory::{self, Change, Failure, Offer, Outcome},
    pictures::{Kept, LIMIT, MAX_BYTES},
    sources::Links,
    task::{DraggedWindows, Target, TaskMode, TaskRecord, TaskSettings, TaskView},
};
use crate::apps::error::ApiError;
use rusqlite::{params, Connection, TransactionBehavior};
use rustix::fs::{openat, renameat, unlinkat, AtFlags, Dir, Mode, OFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

pub(crate) mod assistants;
pub(super) mod im;
mod schedules;

const KEY_AAD: &str = "agent.settings.key";
const TASK_VERSION: u8 = 1;
const HISTORY_LIMIT: usize = 200;
pub(crate) const PICTURE_DIR: &str = "agent-pictures";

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
            coordinates: CoordinateSpace::ImagePixels,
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
    pub(super) assistant_changes: tokio::sync::watch::Sender<()>,
    pub(super) schedule_changes: tokio::sync::watch::Sender<()>,
    db: Mutex<Connection>,
    secrets: crate::secrets::SecretBox,
    pending: Mutex<HashMap<u64, Box<TaskRecord>>>,
    warned: Mutex<HashSet<u64>>,
    pictures: Option<fs::File>,
    // Late model usage and cleanup saves must preserve resolved links and user edits.
    links: Mutex<HashMap<u64, Links>>,
    accepted: Mutex<HashMap<u64, (Offer, Change)>>,
    undone: Mutex<HashSet<(u64, String, u64)>>,
    undone_schedules: Mutex<HashSet<(u64, String)>>,
    dragged_windows: Mutex<(VecDeque<u64>, HashMap<u64, DraggedWindows>)>,
}

#[derive(Serialize)]
pub(crate) struct Memory {
    pub id: String,
    pub app: String,
    pub name: String,
    pub value: String,
    pub updated: u64,
}

impl Memory {
    pub(super) fn key(&self) -> String {
        memory::key(&self.name, &self.value)
    }

    fn change(self, app_name: String, previous: Option<&Memory>) -> Change {
        Change {
            id: self.id,
            app: self.app,
            app_name,
            name: self.name,
            value: self.value,
            updated: self.updated,
            previous: previous.map(|m| m.value.clone()),
            ..Change::default()
        }
    }
}

pub(crate) fn memory_io() -> ApiError {
    ApiError::new("memory_io", "Cannot access application memories")
}

fn memory_missing() -> ApiError {
    ApiError::new("memory_missing", "Memory not found")
}

fn memory_limit() -> ApiError {
    ApiError::new("memory_limit", "An application can have up to 50 memories")
}

fn habits_full(entries: &[Memory], editing: Option<&str>) -> bool {
    entries
        .iter()
        .filter(|m| m.name.is_empty() && Some(m.id.as_str()) != editing)
        .count()
        >= 20
}

pub(super) fn memory_text(
    text: &str,
    length: std::ops::RangeInclusive<usize>,
    code: &'static str,
) -> Result<String, ApiError> {
    if text.chars().any(|c| {
        (c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
            || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) {
        return Err(ApiError::new(
            "memory_characters",
            "Remove control and bidirectional formatting characters",
        ));
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if !length.contains(&text.chars().count()) {
        return Err(ApiError::new(
            code,
            format!("Use {} to {} characters", length.start(), length.end()),
        ));
    }
    Ok(text)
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
        let mut store =
            Self::open_connection(Connection::open(path).map_err(|e| e.to_string())?, secrets)?;
        let dir = root.join(PICTURE_DIR);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|e| e.to_string())?;
        let fd = rustix::fs::open(
            &dir,
            OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| e.to_string())?;
        store.pictures = Some(fd.into());
        store.sweep_pictures()?;
        Ok(store)
    }

    fn open_connection(
        mut db: Connection,
        secrets: crate::secrets::SecretBox,
    ) -> Result<Self, String> {
        db.busy_timeout(Duration::from_secs(5))
            .map_err(|e| e.to_string())?;
        // Clear old encrypted task data in SQLite's free space on updates and deletions.
        db.execute_batch(
            "PRAGMA secure_delete=ON;
             CREATE TABLE IF NOT EXISTS settings (
               id INTEGER PRIMARY KEY CHECK(id=1),
               data TEXT NOT NULL,
               key BLOB
             );
             CREATE TABLE IF NOT EXISTS tasks (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               ended INTEGER NOT NULL DEFAULT 0,
               data BLOB
             );
             CREATE TABLE IF NOT EXISTS assistants (
               id TEXT PRIMARY KEY,
               data BLOB NOT NULL
             );
             CREATE TABLE IF NOT EXISTS assistant_calls (
               id TEXT PRIMARY KEY,
               data BLOB NOT NULL
             );
             CREATE TABLE IF NOT EXISTS schedules (
               id TEXT PRIMARY KEY,
               version INTEGER NOT NULL,
               data BLOB NOT NULL
             );
             CREATE TABLE IF NOT EXISTS memories (
               id TEXT PRIMARY KEY,
               app TEXT NOT NULL,
               updated INTEGER NOT NULL,
               data BLOB NOT NULL
             );
             DELETE FROM tasks WHERE data IS NULL;",
        )
        .map_err(|e| e.to_string())?;
        im::create_tables(&db).map_err(|e| e.to_string())?;
        migrate_coordinates(&mut db).map_err(|e| e.to_string())?;
        let data = serde_json::to_string(&AgentSettings::default()).map_err(|e| e.to_string())?;
        db.execute(
            "INSERT OR IGNORE INTO settings(id,data) VALUES(1,?1)",
            [data],
        )
        .map_err(|e| e.to_string())?;
        Ok(Self {
            assistant_changes: tokio::sync::watch::channel(()).0,
            schedule_changes: tokio::sync::watch::channel(()).0,
            db: Mutex::new(db),
            secrets,
            pending: Mutex::default(),
            warned: Mutex::default(),
            pictures: None,
            links: Mutex::default(),
            accepted: Mutex::default(),
            undone: Mutex::default(),
            undone_schedules: Mutex::default(),
            dragged_windows: Mutex::default(),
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

    pub(crate) fn memories(&self, app: Option<&str>) -> Result<Vec<Memory>, ApiError> {
        let db = self.db.lock().unwrap();
        self.read_memories(&db, app)
    }

    fn read_memories(&self, db: &Connection, app: Option<&str>) -> Result<Vec<Memory>, ApiError> {
        let mut stmt = db
            .prepare("SELECT id,app,updated,data FROM memories WHERE ?1 IS NULL OR app=?1 ORDER BY updated DESC,id")
            .map_err(|_| memory_io())?;
        let mut rows = stmt.query([app]).map_err(|_| memory_io())?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next().map_err(|_| memory_io())? {
            let decode = || {
                let id: String = row.get(0).ok()?;
                let app: String = row.get(1).ok()?;
                let updated = row.get(2).ok()?;
                let data: Vec<u8> = row.get(3).ok()?;
                let aad = format!("agent.memory.{id}.{app}");
                let text = self.secrets.unseal(aad.as_bytes(), &data)?;
                let (name, value) = serde_json::from_str(&text).ok()?;
                Some(Memory {
                    id,
                    app,
                    name,
                    value,
                    updated,
                })
            };
            if let Some(entry) = decode() {
                entries.push(entry);
            } else {
                log::warn!("Skipping an unreadable application memory");
            }
        }
        Ok(entries)
    }

    pub(crate) fn save_memory(
        &self,
        app: &str,
        entry: Option<&str>,
        name: &str,
        value: &str,
    ) -> Result<Memory, ApiError> {
        let mut db = self.db.lock().unwrap();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| memory_io())?;
        let entries = self.read_memories(&tx, Some(app))?;
        if entry.is_some_and(|id| !entries.iter().any(|m| m.id == id)) {
            return Err(memory_missing());
        }
        let (name, value) = if name.is_empty() {
            (String::new(), memory_text(value, 4..=200, "memory_value")?)
        } else {
            (
                memory_text(name, 1..=40, "memory_name")?,
                memory_text(value, 1..=200, "memory_value")?,
            )
        };
        let key = memory::key(&name, &value);
        if entries
            .iter()
            .any(|m| Some(m.id.as_str()) != entry && m.key() == key)
        {
            return Err(ApiError::new(
                "memory_exists",
                if name.is_empty() {
                    "This habit already exists in the application"
                } else {
                    "This name is already used in the application"
                },
            ));
        }
        if entry.is_none() && entries.len() >= 50 {
            return Err(memory_limit());
        }
        if name.is_empty() && habits_full(&entries, entry) {
            return Err(ApiError::new(
                "habit_limit",
                "An application can have up to 20 habits",
            ));
        }
        let saved = self.write_memory(&tx, app, entry, name, value)?;
        tx.commit().map_err(|_| memory_io())?;
        Ok(saved)
    }

    fn write_memory(
        &self,
        tx: &Connection,
        app: &str,
        entry: Option<&str>,
        name: String,
        value: String,
    ) -> Result<Memory, ApiError> {
        let id = entry
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let aad = format!("agent.memory.{id}.{app}");
        let text = serde_json::to_vec(&(&name, &value)).map_err(|_| memory_io())?;
        let data = self
            .secrets
            .seal(aad.as_bytes(), &text)
            .map_err(|_| memory_io())?;
        // Edits in the same millisecond must also sort newest first across apps.
        let updated: u64 = tx
            .query_row(
                "SELECT MAX(?1,COALESCE(MAX(updated),0)+1) FROM memories",
                [super::service::timestamp()],
                |row| row.get(0),
            )
            .map_err(|_| memory_io())?;
        let sql = if entry.is_some() {
            "UPDATE memories SET updated=?3,data=?4 WHERE id=?1 AND app=?2"
        } else {
            "INSERT INTO memories(id,app,updated,data) VALUES(?1,?2,?3,?4)"
        };
        tx.execute(sql, params![id, app, updated, data])
            .map_err(|_| memory_io())?;
        Ok(Memory {
            id,
            app: app.to_owned(),
            name,
            value,
            updated,
        })
    }

    pub(super) fn remember(
        &self,
        write: &memory::Write,
        app_name: String,
    ) -> Result<Outcome, ApiError> {
        let mut db = self.db.lock().map_err(|_| memory_io())?;
        db.busy_timeout(Duration::from_secs(1))
            .map_err(|_| memory_io())?;
        let result = self.remember_in(&mut db, write, app_name);
        let _ = db.busy_timeout(Duration::from_secs(5));
        result
    }

    fn remember_in(
        &self,
        db: &mut Connection,
        write: &memory::Write,
        app_name: String,
    ) -> Result<Outcome, ApiError> {
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| memory_io())?;
        let entries = self.read_memories(&tx, Some(&write.app))?;
        let candidate = &write.candidate;
        let key = memory::key(&candidate.name, &candidate.value);
        let old = entries.iter().find(|m| m.key() == key);
        if old.is_some_and(|entry| candidate.name.is_empty() || entry.value == candidate.value) {
            return Ok(Outcome::Already);
        }
        if write.handled || (old.is_none() && write.seen) {
            return Ok(Outcome::Refused("the user changed or removed this memory"));
        }
        if candidate.offer {
            if old.is_some() {
                return Ok(Outcome::Refused("a memory with this name already exists"));
            }
            return Ok(Outcome::Offered(Offer {
                id: uuid::Uuid::new_v4().to_string(),
                app: write.app.clone(),
                app_name,
                name: candidate.name.clone(),
                value: candidate.value.clone(),
                accepted: None,
            }));
        }
        if write.at_limit {
            return Ok(Outcome::Refused(
                "three memories already saved in this task",
            ));
        }
        if old.is_none() && entries.len() >= 50 {
            return Ok(Outcome::Failed(Failure::MemoryLimit));
        }
        if candidate.name.is_empty() && habits_full(&entries, None) {
            return Ok(Outcome::Failed(Failure::HabitLimit));
        }
        let saved = self.write_memory(
            &tx,
            &write.app,
            old.map(|m| m.id.as_str()),
            old.map_or(&candidate.name, |m| &m.name).clone(),
            candidate.value.clone(),
        )?;
        tx.commit().map_err(|_| memory_io())?;
        Ok(Outcome::Saved(saved.change(app_name, old)))
    }

    fn task_for_change(
        &self,
        tx: &Connection,
        task: u64,
        io: fn() -> ApiError,
    ) -> Result<TaskRecord, ApiError> {
        let read = |ended| self.read_tasks(tx, ended, Some(task)).map_err(|_| io());
        match read(true)?.pop() {
            Some(record) => Ok(record),
            None => read(false)?
                .pop()
                .ok_or_else(|| ApiError::new("task_not_found", "Unknown agent task")),
        }
    }

    fn update_task_data(
        &self,
        tx: &Connection,
        record: &TaskRecord,
        io: fn() -> ApiError,
    ) -> Result<(), ApiError> {
        let sealed = self.seal_task(record).map_err(|_| io())?;
        tx.execute(
            "UPDATE tasks SET data=?2 WHERE id=?1",
            params![record.view.id, sealed],
        )
        .map_err(|_| io())?;
        Ok(())
    }

    pub(super) fn accept_memory(&self, task: u64, app: &str, id: &str) -> Result<Change, ApiError> {
        let mut db = self.db.lock().map_err(|_| memory_io())?;
        self.flush(&mut db);
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| memory_io())?;
        let mut record = self.task_for_change(&tx, task, memory_io)?;
        let view = &mut record.view;
        let offer = view
            .memory_offer
            .as_mut()
            .filter(|o| o.id == id && o.app == app)
            .ok_or_else(memory_missing)?;
        if let Some(entry) = &offer.accepted {
            return view
                .memories
                .iter()
                .find(|m| m.id == *entry)
                .cloned()
                .ok_or_else(memory_missing);
        }
        let entries = self.read_memories(&tx, Some(app))?;
        let key = offer.name.to_lowercase();
        let old = entries.iter().find(|m| m.name.to_lowercase() == key);
        if old.is_none() && entries.len() >= 50 {
            return Err(memory_limit());
        }
        let saved = self.write_memory(
            &tx,
            app,
            old.map(|m| m.id.as_str()),
            offer.name.clone(),
            offer.value.clone(),
        )?;
        let change = saved.change(offer.app_name.clone(), old);
        offer.accepted = Some(change.id.clone());
        let accepted = offer.clone();
        view.memories.push(change.clone());
        self.update_task_data(&tx, &record, memory_io)?;
        tx.commit().map_err(|_| memory_io())?;
        self.accepted
            .lock()
            .unwrap()
            .insert(task, (accepted, change.clone()));
        Ok(change)
    }

    pub(super) fn undo_memory(&self, task: u64, entry: &str) -> Result<(), ApiError> {
        let mut db = self.db.lock().map_err(|_| memory_io())?;
        self.flush(&mut db);
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| memory_io())?;
        let mut record = self.task_for_change(&tx, task, memory_io)?;
        let change = record
            .view
            .memories
            .iter_mut()
            .find(|m| m.error.is_none() && m.id == entry)
            .ok_or_else(memory_missing)?;
        if change.undone {
            return Ok(());
        }
        let current = self.read_memories(&tx, Some(&change.app))?;
        if !current.iter().any(|m| {
            m.id == entry
                && m.updated == change.updated
                && m.name == change.name
                && m.value == change.value
        }) {
            return Err(ApiError::new(
                "memory_changed",
                "The memory has changed or was deleted",
            ));
        }
        if let Some(previous) = &change.previous {
            self.write_memory(
                &tx,
                &change.app,
                Some(entry),
                change.name.clone(),
                previous.clone(),
            )?;
        } else {
            tx.execute(
                "DELETE FROM memories WHERE app=?1 AND id=?2",
                params![change.app, entry],
            )
            .map_err(|_| memory_io())?;
        }
        change.undone = true;
        let version = change.updated;
        self.update_task_data(&tx, &record, memory_io)?;
        tx.commit().map_err(|_| memory_io())?;
        self.undone
            .lock()
            .unwrap()
            .insert((task, entry.to_owned(), version));
        Ok(())
    }

    pub(crate) fn delete_memory(&self, app: &str, entry: Option<&str>) -> Result<(), ApiError> {
        let changed = self
            .db
            .lock()
            .unwrap()
            .execute(
                "DELETE FROM memories WHERE app=?1 AND (?2 IS NULL OR id=?2)",
                params![app, entry],
            )
            .map_err(|_| memory_io())?;
        if entry.is_some() && changed == 0 {
            return Err(memory_missing());
        }
        Ok(())
    }

    pub(super) fn reserve_task(&self) -> Result<u64, String> {
        let db = self.db.lock().unwrap();
        db.query_row("INSERT INTO tasks DEFAULT VALUES RETURNING id", [], |row| {
            row.get(0)
        })
        .map_err(|_| "Cannot allocate agent task id".into())
    }

    pub(super) fn enqueue(self: &Arc<Self>, mut record: Box<TaskRecord>) {
        if !record.dragged_windows.is_empty() {
            let mut dragged = self.dragged_windows.lock().unwrap();
            let (order, windows) = &mut *dragged;
            if let Some(position) = order.iter().position(|id| *id == record.view.conversation) {
                order.remove(position);
            }
            order.push_back(record.view.conversation);
            windows
                .entry(record.view.conversation)
                .or_default()
                .merge(&record.dragged_windows);
            while order.len() > HISTORY_LIMIT + 1 {
                if let Some(old) = order.pop_front() {
                    windows.remove(&old);
                }
            }
        }
        let mut pending = self.pending.lock().unwrap();
        let idle = pending.is_empty();
        if let Some(previous) = pending.get(&record.view.id) {
            record.discard_zoom_files |= previous.discard_zoom_files;
            if previous.im_receipt.is_some() {
                record.im_receipt.clone_from(&previous.im_receipt);
            }
        }
        pending.insert(record.view.id, record);
        if idle {
            let store = Arc::clone(self);
            tokio::task::spawn_blocking(move || {
                store.flush(&mut store.db.lock().unwrap());
            });
        }
    }

    // Take the batch only after locking the connection. A later batch or a
    // history read can then never overtake a write already in progress.
    fn flush(&self, db: &mut Connection) {
        let pending = std::mem::take(&mut *self.pending.lock().unwrap());
        for mut record in pending.into_values() {
            self.attach_updates(&mut record.view);
            self.save_task(db, &record);
        }
    }

    pub(super) fn attach_updates(&self, view: &mut TaskView) {
        if let Some((offer, change)) = self.accepted.lock().unwrap().get(&view.id) {
            view.memory_offer = Some(offer.clone());
            if !view.memories.iter().any(|m| m.id == change.id) {
                view.memories.push(change.clone());
            }
        }
        if !view.schedules.is_empty() {
            let undone = self.undone_schedules.lock().unwrap();
            for created in &mut view.schedules {
                created.undone |= undone.contains(&(view.id, created.id.clone()));
            }
        }
        if !view.memories.is_empty() {
            let undone = self.undone.lock().unwrap();
            for change in &mut view.memories {
                change.undone |= undone.contains(&(view.id, change.id.clone(), change.updated));
            }
        }
        if !view.tidying && view.state != super::task::TaskState::Done {
            return;
        }
        if let Some(links) = self.links.lock().unwrap().get(&view.id) {
            view.links = links.for_answer(view);
        }
    }

    pub(super) fn answer(&self, id: u64) -> Option<TaskRecord> {
        let mut db = self.db.lock().unwrap();
        self.flush(&mut db);
        self.read_answer(&db, id)
    }

    fn read_answer(&self, db: &Connection, id: u64) -> Option<TaskRecord> {
        [true, false]
            .into_iter()
            .find_map(|ended| self.read_tasks(db, ended, Some(id)).ok()?.pop())
            .filter(|r| r.view.tidying || r.view.state == super::task::TaskState::Done)
    }

    pub(super) fn save_links(&self, id: u64, links: Links) -> bool {
        let mut db = self.db.lock().unwrap();
        self.flush(&mut db);
        let Some(mut record) = self.read_answer(&db, id) else {
            return false;
        };
        let links = links.for_answer(&record.view);
        if record.view.links == links {
            return false;
        }
        record.view.links = links.clone();
        self.links.lock().unwrap().insert(id, links);
        self.save_task(&mut db, &record);
        true
    }

    fn save_task(&self, db: &mut Connection, record: &TaskRecord) {
        let id = record.view.id;
        if self.write_task(db, record).is_err() && self.warned.lock().unwrap().insert(id) {
            log::warn!("Cannot save agent task {id}");
        }
    }

    fn seal_task(&self, record: &TaskRecord) -> Result<Vec<u8>, ()> {
        let id = record.view.id;
        // The WebSocket sends the target alongside the view.
        let data =
            serde_json::to_vec(&(TASK_VERSION, &record.view.target, record)).map_err(|_| ())?;
        self.secrets
            .seal(format!("agent.task.{id}").as_bytes(), &data)
            .map_err(|_| ())
    }

    fn write_task(&self, db: &mut Connection, record: &TaskRecord) -> Result<(), ()> {
        let id = record.view.id;
        let ended = record.view.ended_at.is_some();
        let sealed = self.seal_task(record)?;
        let tx = db.transaction().map_err(|_| ())?;
        // Never insert here. Usage may arrive after deletion or pruning.
        let changed = tx
            .execute(
                "UPDATE tasks SET ended=?2,data=?3 WHERE id=?1 AND ended<=?2",
                params![id, ended, sealed],
            )
            .map_err(|_| ())?;
        if let Some(receipt) = &record.im_receipt {
            self.im_checkpoint(&tx, receipt)?;
        }
        if changed == 0 {
            return Ok(());
        }
        let mut pruned = Vec::new();
        if ended {
            self.prune_ended_tx(
                &tx,
                &mut pruned,
                record.view.schedule.is_some() || record.view.schedule_follow_up,
            )
            .map_err(|_| ())?;
        }
        tx.commit().map_err(|_| ())?;
        self.remove_tasks(&pruned);
        if pruned.contains(&id) {
            return Ok(());
        }
        if record.discard_zoom_files {
            self.discard_unused(id, &[]);
        }
        self.write_pictures(record)?;
        if ended {
            self.discard_unused(id, record.pictures());
        }
        Ok(())
    }

    pub(super) fn write_pictures(&self, record: &TaskRecord) -> Result<(), ()> {
        let id = record.view.id;
        if let Some(dir) = &self.pictures {
            let kept = record.pictures().iter().map(|p| (p.number, &p.jpeg));
            let sent = record.view.images.iter().map(|i| (i.number, &i.jpeg));
            for (number, jpeg) in kept.chain(sent).filter(|(_, jpeg)| !jpeg.is_empty()) {
                if self.read_picture(id, number).as_deref() == Some(jpeg) {
                    continue;
                }
                // A replacement reuses the marker and filename. Publish the new
                // bytes together and never follow or truncate an existing link.
                let name = picture_name(id, number);
                let temp = format!("{}.jpg", uuid::Uuid::new_v4());
                let flags = OFlags::CREATE
                    | OFlags::EXCL
                    | OFlags::WRONLY
                    | OFlags::NOFOLLOW
                    | OFlags::CLOEXEC;
                let fd =
                    openat(dir, temp.as_str(), flags, Mode::RUSR | Mode::WUSR).map_err(|_| ())?;
                if fs::File::from(fd).write_all(jpeg).is_err()
                    || renameat(dir, temp.as_str(), dir, name.as_str()).is_err()
                {
                    let _ = unlinkat(dir, temp.as_str(), AtFlags::empty());
                    return Err(());
                }
            }
        }
        Ok(())
    }

    fn decode_task(&self, id: u64, ended: bool, data: &[u8]) -> Option<TaskRecord> {
        let json = self
            .secrets
            .unseal(format!("agent.task.{id}").as_bytes(), data)?;
        let (version, target, mut record): (u8, Target, TaskRecord) =
            serde_json::from_str(&json).ok()?;
        if version != TASK_VERSION || !record.valid(id, ended) {
            return None;
        }
        record.view.target = target;
        if record.view.conversation == 0 {
            record.view.conversation = id;
        }
        Some(record)
    }

    fn discard_unused(&self, id: u64, keep: &[Kept]) {
        self.discard(
            id,
            (1..=LIMIT as u8).filter(|n| !keep.iter().any(|p| p.number == *n)),
        );
    }

    fn discard(&self, id: u64, numbers: impl Iterator<Item = u8>) {
        if let Some(dir) = &self.pictures {
            for n in numbers {
                let _ = unlinkat(dir, picture_name(id, n).as_str(), AtFlags::empty());
            }
        }
    }

    /// The pictures the user sent, with their files loaded.
    pub(super) fn sent_images(&self, view: &TaskView) -> Vec<Sent> {
        let mut images = view.images.clone();
        images.retain_mut(|image| {
            let bytes = self.read_picture(view.id, image.number);
            image.jpeg = bytes.unwrap_or_default().into();
            !image.jpeg.is_empty()
        });
        images
    }

    fn remove_tasks(&self, ids: &[u64]) {
        if !ids.is_empty() {
            self.accepted
                .lock()
                .unwrap()
                .retain(|id, _| !ids.contains(id));
            self.undone_schedules
                .lock()
                .unwrap()
                .retain(|(id, _)| !ids.contains(id));
            self.undone
                .lock()
                .unwrap()
                .retain(|(id, ..)| !ids.contains(id));
        }
        for &id in ids {
            self.links.lock().unwrap().remove(&id);
            self.discard(id, (1..=LIMIT as u8).chain(FIRST..FIRST + PER_TASK as u8));
        }
    }

    fn sweep_pictures(&self) -> Result<(), String> {
        let Some(dir) = &self.pictures else {
            return Ok(());
        };
        let files = Dir::read_from(dir).map_err(|e| e.to_string())?;
        let mut names = HashSet::new();
        for file in files {
            let file = file.map_err(|e| e.to_string())?;
            if let Ok(name) = file.file_name().to_str() {
                if name.ends_with(".jpg") {
                    names.insert(name.to_owned());
                }
            }
        }
        if names.is_empty() {
            return Ok(());
        }
        for ended in [true, false] {
            for task in self.tasks(ended, None)? {
                let kept = task.pictures().iter().map(|p| p.number);
                for number in kept.chain(task.view.images.iter().map(|i| i.number)) {
                    names.remove(&picture_name(task.view.id, number));
                }
            }
        }
        for name in names {
            let _ = unlinkat(dir, name.as_str(), AtFlags::empty());
        }
        Ok(())
    }

    pub(super) fn picture(&self, id: u64, number: u8) -> Option<Vec<u8>> {
        let mut db = self.db.lock().unwrap();
        self.flush(&mut db);
        if number >= FIRST {
            let record = [true, false]
                .into_iter()
                .find_map(|ended| self.read_tasks(&db, ended, Some(id)).ok()?.pop())?;
            record.view.images.iter().find(|i| i.number == number)?;
            return self.read_picture(id, number);
        }
        let record = self.read_answer(&db, id)?;
        // Pending crops are private even if the number can be guessed.
        record.view.pictures.iter().find(|p| p.number == number)?;
        self.read_picture(id, number)
    }

    fn read_picture(&self, id: u64, number: u8) -> Option<Vec<u8>> {
        let dir = self.pictures.as_ref()?;
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let file = fs::File::from(
            openat(dir, picture_name(id, number).as_str(), flags, Mode::empty()).ok()?,
        );
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        (bytes.len() <= MAX_BYTES && bytes.starts_with(&[0xff, 0xd8])).then_some(bytes)
    }

    fn prune_ended_tx(
        &self,
        tx: &rusqlite::Transaction<'_>,
        pruned: &mut Vec<u64>,
        scheduled: bool,
    ) -> rusqlite::Result<()> {
        let mut count: usize =
            tx.query_row("SELECT COUNT(*) FROM tasks WHERE ended=1", [], |row| {
                row.get(0)
            })?;
        if count <= HISTORY_LIMIT && (!scheduled || count <= 30) {
            return Ok(());
        }
        let mut active = HashSet::new();
        let mut runs: HashMap<u64, Vec<u64>> = HashMap::new();
        let mut groups: HashMap<u64, Vec<u64>> = HashMap::new();
        let mut query =
            tx.prepare("SELECT id,ended,data FROM tasks WHERE data IS NOT NULL ORDER BY id")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let id = row.get(0)?;
            let ended = row.get(1)?;
            let Some(record) = self.decode_task(id, ended, &row.get::<_, Vec<u8>>(2)?) else {
                continue;
            };
            if ended && (record.view.schedule.is_some() || record.view.schedule_follow_up) {
                runs.entry(record.view.conversation).or_default().push(id);
                count -= 1;
            } else if ended {
                groups.entry(record.view.conversation).or_default().push(id);
            } else {
                active.insert(record.view.conversation);
            }
        }
        // Scheduled conversations have their own quota so they cannot evict user tasks.
        for ids in runs.values() {
            let old = &ids[..ids.len().saturating_sub(30)];
            Self::delete_ids(tx, old)?;
            pruned.extend(old);
        }
        let mut groups: Vec<_> = groups.into_iter().collect();
        groups.sort_by_key(|(_, ids)| ids.last().copied());
        // Even a single conversation longer than the limit must stay intact.
        groups.pop();
        for (conversation, ids) in groups {
            if count <= HISTORY_LIMIT {
                break;
            }
            if active.contains(&conversation) {
                continue;
            }
            Self::delete_ids(tx, &ids)?;
            count -= ids.len();
            pruned.extend(ids);
        }
        Ok(())
    }

    fn delete_ids(tx: &rusqlite::Transaction<'_>, ids: &[u64]) -> rusqlite::Result<()> {
        let mut delete = tx.prepare("DELETE FROM tasks WHERE ended=1 AND id=?1")?;
        for id in ids {
            delete.execute([id])?;
        }
        Ok(())
    }

    pub(super) fn dragged_windows(&self, conversation: u64) -> DraggedWindows {
        self.dragged_windows
            .lock()
            .unwrap()
            .1
            .get(&conversation)
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn delete_conversation(&self, conversation: u64) -> Result<Vec<u64>, String> {
        let mut dragged = self.dragged_windows.lock().unwrap();
        dragged.1.remove(&conversation);
        dragged.0.retain(|id| *id != conversation);
        drop(dragged);
        let mut db = self.db.lock().unwrap();
        self.flush(&mut db);
        let tx = db.transaction().map_err(|e| e.to_string())?;
        let ids: Vec<_> = self
            .read_tasks(&tx, true, None)?
            .into_iter()
            .filter(|record| record.view.conversation == conversation)
            .map(|record| record.view.id)
            .collect();
        Self::delete_ids(&tx, &ids).map_err(|e| e.to_string())?;
        self.detach_schedules(&tx, &ids)?;
        tx.commit().map_err(|e| e.to_string())?;
        self.remove_tasks(&ids);
        Ok(ids)
    }

    pub(super) fn tasks(&self, ended: bool, id: Option<u64>) -> Result<Vec<TaskRecord>, String> {
        let mut db = self.db.lock().unwrap();
        self.flush(&mut db);
        self.read_tasks(&db, ended, id)
    }

    fn read_tasks(
        &self,
        db: &Connection,
        ended: bool,
        id: Option<u64>,
    ) -> Result<Vec<TaskRecord>, String> {
        let mut query = db
            .prepare(
                "SELECT id,data FROM tasks WHERE ended=?1 AND (?2 IS NULL OR id=?2)
             AND data IS NOT NULL ORDER BY id DESC",
            )
            .map_err(|e| e.to_string())?;
        let mut rows = query.query(params![ended, id]).map_err(|e| e.to_string())?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let id = row.get(0).map_err(|e| e.to_string())?;
            let data = row.get::<_, Vec<u8>>(1);
            match data
                .ok()
                .and_then(|data| self.decode_task(id, ended, &data))
            {
                Some(record) => records.push(record),
                None if self.warned.lock().unwrap().insert(id) => {
                    log::warn!("Skipping unreadable agent task {id}");
                }
                None => {}
            }
        }
        Ok(records)
    }

    pub(super) fn recover(&self, timestamp: u64) -> Result<Option<Box<TaskRecord>>, String> {
        let mut records = self.tasks(false, None)?.into_iter();
        let Some(mut current) = records.next() else {
            return Ok(None);
        };
        let mut db = self.db.lock().unwrap();
        current.restart();
        if self.pictures.is_some() {
            // A crash can interrupt the file write after the database commit.
            let id = current.view.id;
            current.retain_kept(|number| self.read_picture(id, number).is_some());
        }
        current.view.images = self.sent_images(&current.view);
        self.save_task(&mut db, &current);
        for mut record in records {
            record.stop(timestamp);
            self.save_task(&mut db, &record);
        }
        Ok(Some(Box::new(current)))
    }

    pub(super) fn delete_tasks(&self, id: Option<u64>) -> Result<Vec<u64>, String> {
        let mut db = self.db.lock().unwrap();
        self.flush(&mut db);
        let tx = db.transaction().map_err(|e| e.to_string())?;
        let mut stmt = tx
            .prepare("DELETE FROM tasks WHERE ended=1 AND (?1 IS NULL OR id=?1) RETURNING id")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([id], |row| row.get(0))
            .map_err(|e| e.to_string())?;
        let ids = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        drop(stmt);
        self.detach_schedules(&tx, &ids)?;
        tx.commit().map_err(|e| e.to_string())?;
        self.remove_tasks(&ids);
        Ok(ids)
    }
}

fn picture_name(id: u64, number: u8) -> String {
    format!("{id}-{number}.jpg")
}

fn migrate_coordinates(db: &mut Connection) -> rusqlite::Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version == 0 {
        // Old settings always included the grid, even when nobody chose it.
        tx.execute_batch(
            "UPDATE settings SET data=json_set(data, '$.coordinates', 'image_pixels')
             WHERE id=1 AND json_valid(data) AND json_extract(data, '$.coordinates')='normalized';
             PRAGMA user_version=1;",
        )?;
    }
    tx.commit()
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
    use crate::agent::{
        engine::{EngineEvent, TurnTiming},
        run::tests::picture,
        schedule,
        task::{AcquireInput, Effect, FetchSuccess, Input, PauseReason, TaskMachine, TaskState},
    };
    use serde_json::json;
    use std::time::Instant;

    fn tempdir() -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("ivnc-agent-store-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        path
    }

    fn save(store: &AgentStore, body: Value) -> Result<StoredSettings, ApiError> {
        let patch = parse_patch(&body).unwrap();
        store.save(&patch)
    }

    fn task(store: &AgentStore, now: Instant) -> TaskMachine {
        let id = store.reserve_task().unwrap();
        let mut task = TaskMachine::for_target(
            id,
            TaskSettings::default(),
            Target::App {
                id: "mail".into(),
                name: "Private inbox".into(),
            },
            false,
            1000,
        );
        task.handle(
            Input::Start {
                text: "confidential request".into(),
            },
            now,
        );
        task
    }

    fn record(task: &mut TaskMachine, input: Input, now: Instant) -> Box<TaskRecord> {
        task.handle(input, now)
            .into_iter()
            .find_map(|effect| match effect {
                Effect::Save(record) => Some(record),
                _ => None,
            })
            .unwrap()
    }

    fn write(store: &AgentStore, input: Input) -> Box<TaskRecord> {
        let now = Instant::now();
        let record = record(&mut task(store, now), input, now);
        store
            .write_task(&mut store.db.lock().unwrap(), &record)
            .unwrap();
        record
    }

    fn chat_schedule(text: &str) -> schedule::Schedule {
        schedule::Schedule::edit(
            None,
            json!({"text":text, "zone":"Asia/Shanghai", "rule":{"kind":"daily","time":"08:00","weekdays":[5,2]}}),
            1_798_675_200_000,
        ).unwrap()
    }

    #[test]
    fn chat_schedules_and_their_undo_entries_are_sealed_and_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let store = AgentStore::open_at(dir.path()).unwrap();
        let task = write(&store, Input::Stop).view.id;
        let other = write(&store, Input::Stop).view.id;
        let created = store
            .create_schedule(task, chat_schedule("private mail"))
            .unwrap();
        assert_eq!(
            store.undo_schedule(other, &created.id).unwrap_err().code,
            "schedule_unknown"
        );
        let mut edited = chat_schedule("private event");
        let edit = store.create_schedule(task, edited.clone()).unwrap();
        edited.version = 1;
        edited.text = "updated".into();
        store.save_schedule(&mut edited).unwrap();
        let mut ran = chat_schedule("private review");
        let run = store.create_schedule(task, ran.clone()).unwrap();
        ran.version = 1;
        ran.result(1_798_675_200_000, schedule::Status::Running);
        store.save_schedule(&mut ran).unwrap();
        drop(store);
        let bytes = fs::read(dir.path().join("agent.db")).unwrap();
        for plain in [
            "private mail",
            "private event",
            "private review",
            "Asia/Shanghai",
        ] {
            assert!(!String::from_utf8_lossy(&bytes).contains(plain));
        }
        let store = AgentStore::open_at(dir.path()).unwrap();
        let mut stale = store.tasks(true, Some(task)).unwrap().pop().unwrap();
        assert_eq!(
            stale.view.schedules,
            [created.clone(), edit.clone(), run.clone()]
        );
        let mut changes = store.schedule_changes.subscribe();
        store.undo_schedule(task, &created.id).unwrap();
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();
        store.undo_schedule(task, &created.id).unwrap();
        assert!(!changes.has_changed().unwrap());
        for id in [edit.id, run.id] {
            assert_eq!(
                store.undo_schedule(task, &id).unwrap_err().code,
                "schedule_changed"
            );
        }
        assert_eq!(store.schedules().unwrap(), [edited, ran]);
        store.attach_updates(&mut stale.view);
        assert!(stale.view.schedules[0].undone);
        drop(store);
        let store = AgentStore::open_at(dir.path()).unwrap();
        store.undo_schedule(task, &created.id).unwrap();
        assert_eq!(
            store.tasks(true, Some(task)).unwrap()[0].view.schedules,
            stale.view.schedules
        );
    }

    #[test]
    fn chat_schedule_duplicates_capacity_and_failed_task_write() {
        let store = AgentStore::in_memory();
        let task = write(&store, Input::Stop).view.id;
        let mut original = chat_schedule("My Mail");
        original.app = Some("mail".into());
        store.save_schedule(&mut original).unwrap();
        assert_eq!(
            store
                .create_schedule(task, chat_schedule("mY  mA IL"))
                .unwrap_err()
                .message,
            "already scheduled"
        );
        original.enabled = false;
        store.save_schedule(&mut original).unwrap();
        store
            .create_schedule(task, chat_schedule("my MAIL"))
            .unwrap();
        store.db.lock().unwrap().execute_batch("CREATE TRIGGER fail_update BEFORE UPDATE ON tasks BEGIN SELECT RAISE(FAIL, 'write'); END;").unwrap();
        assert_eq!(
            store
                .create_schedule(task, chat_schedule("another"))
                .unwrap_err()
                .code,
            "schedule_io"
        );
        assert_eq!(store.schedules().unwrap().len(), 2);
        store
            .db
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_update")
            .unwrap();
        for i in 2..schedule::LIMIT {
            store
                .save_schedule(&mut chat_schedule(&i.to_string()))
                .unwrap();
        }
        assert_eq!(
            store
                .create_schedule(task, chat_schedule("another"))
                .unwrap_err()
                .code,
            "schedule_limit"
        );
        assert_eq!(
            store.tasks(true, Some(task)).unwrap()[0]
                .view
                .schedules
                .len(),
            1
        );
    }

    #[test]
    fn remembered_changes_are_sealed_and_only_the_task_that_wrote_them_can_undo() {
        let dir = tempfile::tempdir().unwrap();
        let store = AgentStore::open_at(dir.path()).unwrap();
        let mut task = write(&store, Input::Stop);
        let id = task.view.id;
        let other = write(&store, Input::Stop);
        store
            .save_memory("x", None, "Old Alias", "previous private meaning")
            .unwrap();
        for name in ["old alias", "new private alias", "edited", "deleted"] {
            let write = memory::Write {
                app: "x".into(),
                candidate: memory::Candidate {
                    name: name.into(),
                    value: "@private-account".into(),
                    source: 0,
                    offer: false,
                },
                handled: false,
                seen: false,
                at_limit: false,
            };
            let Outcome::Saved(change) = store.remember(&write, "Private App".into()).unwrap()
            else {
                panic!()
            };
            let before = change.updated;
            assert!(matches!(
                store.remember(&write, "X".into()).unwrap(),
                Outcome::Already
            ));
            assert_eq!(store.memories(None).unwrap()[0].updated, before);
            task.view.memories.push(change);
        }
        store
            .write_task(&mut store.db.lock().unwrap(), &task)
            .unwrap();
        drop(store);
        let bytes = fs::read(dir.path().join("agent.db")).unwrap();
        for plain in [
            "previous private meaning",
            "new private alias",
            "@private-account",
            "Private App",
        ] {
            assert!(!bytes.windows(plain.len()).any(|w| w == plain.as_bytes()));
        }
        let store = AgentStore::open_at(dir.path()).unwrap();
        let loaded = store.tasks(true, Some(id)).unwrap().pop().unwrap();
        assert_eq!(loaded.view.memories, task.view.memories);
        let [old, new, edited, deleted] = loaded.view.memories.as_slice() else {
            panic!()
        };
        assert_eq!(old.name, "Old Alias");
        assert_eq!(old.previous.as_deref(), Some("previous private meaning"));
        assert_eq!(
            store.undo_memory(other.view.id, &new.id).unwrap_err().code,
            "memory_missing"
        );
        store.delete_memory("x", Some(&deleted.id)).unwrap();
        assert_eq!(
            store.undo_memory(id, &deleted.id).unwrap_err().code,
            "memory_changed"
        );
        for value in ["manual edit", "@private-account"] {
            store
                .save_memory("x", Some(&edited.id), "edited", value)
                .unwrap();
            assert_eq!(
                store.undo_memory(id, &edited.id).unwrap_err().code,
                "memory_changed"
            );
            assert_eq!(store.memories(None).unwrap()[0].value, value);
        }
        for _ in 0..2 {
            store.undo_memory(id, &new.id).unwrap();
            store.undo_memory(id, &old.id).unwrap();
        }
        let rows = store.memories(None).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, old.id);
        assert_eq!(rows[0].value, "previous private meaning");
        drop(store);
        let store = AgentStore::open_at(dir.path()).unwrap();
        let saved = store.tasks(true, Some(id)).unwrap().pop().unwrap();
        assert_eq!(
            saved
                .view
                .memories
                .iter()
                .map(|m| m.undone)
                .collect::<Vec<_>>(),
            [true, true, false, false]
        );
        store.undo_memory(id, &old.id).unwrap();
    }

    #[test]
    fn remember_at_capacity_can_replace_but_never_resurrects_a_deleted_entry() {
        let store = AgentStore::in_memory();
        for n in 0..50 {
            store
                .save_memory("x", None, &n.to_string(), "first")
                .unwrap();
        }
        let mut write = memory::Write {
            app: "x".into(),
            candidate: memory::Candidate {
                name: "extra".into(),
                value: "second".into(),
                source: 0,
                offer: false,
            },
            handled: false,
            seen: false,
            at_limit: false,
        };
        assert!(matches!(
            store.remember(&write, "X".into()).unwrap(),
            Outcome::Failed(Failure::MemoryLimit)
        ));
        write.candidate.name = "12".into();
        let Outcome::Saved(change) = store.remember(&write, "X".into()).unwrap() else {
            panic!()
        };
        store.delete_memory("x", Some(&change.id)).unwrap();
        write.seen = true;
        assert!(matches!(
            store.remember(&write, "X".into()).unwrap(),
            Outcome::Refused(_)
        ));
        assert_eq!(store.memories(None).unwrap().len(), 49);
        store
            .db
            .lock()
            .unwrap()
            .execute_batch("DROP TABLE memories")
            .unwrap();
        assert_eq!(
            store.remember(&write, "X".into()).err().unwrap().code,
            "memory_io"
        );
    }

    #[test]
    fn memory_limits_use_normalized_characters_and_names_are_unique_per_app() {
        let store = AgentStore::in_memory();
        let save =
            |id: Option<&str>, name: &str, value: &str| store.save_memory("a", id, name, value);
        let first = save(None, "  天气\r\n  Été\t", " \n A\u{2003} B\u{2028}C  ").unwrap();
        assert_eq!(first.name, "天气 Été");
        assert_eq!(first.value, "A B C");
        let other = save(None, &"名".repeat(40), &"🌙".repeat(200)).unwrap();
        for id in [None, Some(other.id.as_str())] {
            assert_eq!(
                save(id, " 天气 \t ÉTÉ ", "other").err().unwrap().code,
                "memory_exists"
            );
        }
        for (name, value, code) in [
            ("  ", "v", "memory_name"),
            (&"名".repeat(41), "v", "memory_name"),
            ("n", "\n", "memory_value"),
            ("n", &"🌙".repeat(201), "memory_value"),
            ("n\0", "v", "memory_characters"),
            ("n", "\u{7f}v", "memory_characters"),
            ("\u{202d}n", "v", "memory_characters"),
            ("n", "v\u{202e}", "memory_characters"),
        ] {
            assert_eq!(save(None, name, value).err().unwrap().code, code);
        }
        for n in 2..50 {
            save(None, &n.to_string(), "v").unwrap();
        }
        assert_eq!(save(None, "extra", "v").err().unwrap().code, "memory_limit");
        store
            .save_memory("b", None, &first.name, "another app")
            .unwrap();
        let changed = save(Some(&first.id), "天气 été", "new").unwrap();
        let entries = store.memories(Some("a")).unwrap();
        assert_eq!(entries.len(), 50);
        assert_eq!(entries[0].id, first.id);
        assert_eq!(entries[0].value, "new");
        assert!(changed.updated > other.updated);
        assert_eq!(entries.last().unwrap().name, other.name);
    }

    #[test]
    fn habits_share_the_application_limit_and_never_replace_one_another() {
        let store = AgentStore::in_memory();
        let save = |id: Option<&str>, words: &str| store.save_memory("a", id, "", words);
        let first = save(None, "I\tlike   Books.").unwrap();
        let write = |words: &str| {
            let write = memory::Write {
                app: "a".into(),
                candidate: memory::check_habit([words].into_iter(), words).unwrap(),
                handled: false,
                seen: false,
                at_limit: false,
            };
            store.remember(&write, "A".into()).unwrap()
        };
        assert!(matches!(write("I LIKE books!"), Outcome::Already));
        assert_eq!(
            save(None, " “i like books”！ ").err().unwrap().code,
            "memory_exists"
        );
        let row = store.memories(None).unwrap().pop().unwrap();
        assert_eq!(
            (row.value.as_str(), row.updated),
            ("I like Books.", first.updated)
        );
        store.save_memory("b", None, "", "I like books").unwrap();
        let name = store
            .save_memory("a", None, "I like books", "club")
            .unwrap();
        for i in 1..20 {
            assert!(matches!(write(&format!("I prefer {i}")), Outcome::Saved(_)));
        }
        assert!(matches!(
            write("I prefer 20"),
            Outcome::Failed(Failure::HabitLimit)
        ));
        for entry in [None, Some(name.id.as_str())] {
            assert_eq!(save(entry, "one more").err().unwrap().code, "habit_limit");
        }
        for i in 1..30 {
            store
                .save_memory("a", None, &i.to_string(), "name")
                .unwrap();
        }
        let edited = save(Some(&first.id), &"书".repeat(200)).unwrap();
        assert_eq!(store.memories(Some("a")).unwrap()[0].id, edited.id);
        assert_eq!(
            store
                .save_memory("a", None, "extra", "v")
                .err()
                .unwrap()
                .code,
            "memory_limit"
        );
        store.delete_memory("a", Some(&edited.id)).unwrap();
        store.save_memory("a", None, "extra", "v").unwrap();
        assert_eq!(save(None, "one more").err().unwrap().code, "memory_limit");
        assert!(matches!(
            write("one more"),
            Outcome::Failed(Failure::MemoryLimit)
        ));
    }

    #[test]
    fn memories_are_sealed_per_row_and_survive_history_and_damaged_neighbors() {
        let root = tempfile::tempdir().unwrap();
        let store = AgentStore::open_at(root.path()).unwrap();
        let good = store
            .save_memory("a", None, "private nickname", "@private-account")
            .unwrap();
        let moved = store.save_memory("a", None, "second", "value").unwrap();
        let replaced = store.save_memory("b", None, "third", "value").unwrap();
        let record = write(&store, Input::Stop);
        store.delete_conversation(record.view.conversation).unwrap();
        write(&store, Input::Stop);
        store.delete_tasks(None).unwrap();
        drop(store);

        let bytes = fs::read(root.path().join("agent.db")).unwrap();
        for plain in [&good.name, &good.value] {
            assert!(!bytes.windows(plain.len()).any(|w| w == plain.as_bytes()));
        }
        let store = AgentStore::open_at(root.path()).unwrap();
        assert_eq!(store.memories(None).unwrap().len(), 3);
        let sealed = || {
            store
                .db
                .lock()
                .unwrap()
                .query_row("SELECT data FROM memories WHERE id=?1", [&good.id], |row| {
                    row.get::<_, Vec<u8>>(0)
                })
                .unwrap()
        };
        let before = sealed();
        {
            let db = store.db.lock().unwrap();
            db.execute("UPDATE memories SET app='b' WHERE id=?1", [&moved.id])
                .unwrap();
            db.execute(
                "UPDATE memories SET id='different' WHERE id=?1",
                [&replaced.id],
            )
            .unwrap();
        }
        let entries = store.memories(None).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, good.name);
        assert_eq!(entries[0].value, good.value);
        let habit = store
            .save_memory("a", None, "", "My private habit")
            .unwrap();
        let new = store.save_memory("a", None, "new", "v").unwrap();
        store
            .save_memory("a", Some(&new.id), "edited", "v")
            .unwrap();
        store.delete_memory("a", Some(&new.id)).unwrap();
        assert_eq!(sealed(), before);
        drop(store);
        let bytes = fs::read(root.path().join("agent.db")).unwrap();
        assert!(!bytes
            .windows(habit.value.len())
            .any(|w| w == habit.value.as_bytes()));
        let reopened = AgentStore::open_at(root.path()).unwrap();
        let rows = reopened.memories(Some("a")).unwrap();
        assert!(rows[0].name.is_empty());
        assert_eq!(rows[0].value, habit.value);
        assert_eq!(
            (&rows[1].name, &rows[1].value, rows[1].updated),
            (&good.name, &good.value, good.updated)
        );
    }

    #[test]
    fn task_text_and_target_are_sealed_and_only_unfinished_tasks_keep_context() {
        let root = tempdir();
        let store = AgentStore::open_at(&root).unwrap();
        let now = Instant::now();
        let mut task = task(&store, now);
        task.handle(
            Input::Acquire {
                epoch: 1,
                result: AcquireInput::Acquired { lease: 1 },
            },
            now,
        );
        task.handle(
            Input::Fetch {
                epoch: 1,
                round: 1,
                result: Ok(FetchSuccess {
                    picture: picture(1),
                    zoom: None,
                    running_apps: None,
                }),
            },
            now,
        );
        task.handle(
            Input::Engine {
                epoch: 1,
                turn: 1,
                timing: TurnTiming::default(),
                event: EngineEvent::Text(
                    "note \"private note\"\ntype \"private password\"\n".into(),
                ),
            },
            now,
        );
        task.handle(
            Input::Say {
                text: "private correction".into(),
            },
            now,
        );
        let paused = record(&mut task, Input::Pause, now + Duration::from_millis(125));
        store
            .write_task(&mut store.db.lock().unwrap(), &paused)
            .unwrap();
        drop(store);
        let raw = fs::read(root.join("agent.db")).unwrap();
        assert!(!raw.windows(16).any(|w| w == b"private password"));
        let store = AgentStore::open_at(&root).unwrap();
        let mut read = store.tasks(false, None).unwrap().pop().unwrap();
        assert_eq!(read.view, paused.view);
        let text = serde_json::to_string(&read).unwrap();
        assert!(text.contains("private password"));
        assert!(!text.contains("jpeg"));
        read.stop(1234);
        read.view.summary = Some("private summary".into());
        store
            .write_task(&mut store.db.lock().unwrap(), &read)
            .unwrap();
        let ended = store
            .tasks(true, Some(read.view.id))
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(ended.view, read.view);
        assert_eq!(ended.notes, ["private note"]);
        assert_eq!(ended.corrections, ["private correction"]);
        assert!(!serde_json::to_string(&ended)
            .unwrap()
            .contains("private password"));
        drop(store);
        let data = fs::read(root.join("agent.db")).unwrap();
        for text in [
            "confidential request",
            "private password",
            "Private inbox",
            "private summary",
            "private note",
            "private correction",
        ] {
            assert!(!data.windows(text.len()).any(|w| w == text.as_bytes()));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scheduled_conversations_keep_thirty_including_follow_ups_and_leave_user_history_intact() {
        let store = AgentStore::in_memory();
        for _ in 0..200 {
            write(&store, Input::Stop);
        }
        let run = crate::agent::schedule::Run {
            id: "mail".into(),
            rule: crate::agent::schedule::Rule::Hourly {
                weekdays: (1..=7).collect(),
                hours: 1,
                minute: 0,
                window: None,
            },
        };
        for i in 0..34 {
            let now = Instant::now();
            let mut r = record(&mut task(&store, now), Input::Stop, now);
            r.view.conversation = 201;
            if i % 2 == 0 {
                r.view.schedule = Some(run.clone());
            } else {
                r.view.schedule_follow_up = true;
            }
            store.write_task(&mut store.db.lock().unwrap(), &r).unwrap();
        }
        let ids: Vec<_> = store
            .tasks(true, None)
            .unwrap()
            .into_iter()
            .map(|r| r.view.id)
            .collect();
        assert_eq!(ids, (1..=200).chain(205..=234).rev().collect::<Vec<_>>());
    }

    #[test]
    fn pruning_and_deletion_keep_unfinished_tasks_and_never_reuse_ids() {
        let root = tempfile::tempdir().unwrap();
        let store = AgentStore::open_at(root.path()).unwrap();
        let pictures = root.path().join("agent-pictures");
        let paused = write(&store, Input::Pause);
        write(&store, Input::Stop);
        fs::write(pictures.join("2-1.jpg"), b"old").unwrap();
        for _ in 1..202 {
            write(&store, Input::Stop);
        }
        assert!(!pictures.join("2-1.jpg").exists());
        let ended = store.tasks(true, None).unwrap();
        assert_eq!(ended.len(), 200);
        assert_eq!(ended[0].view.id, 203);
        assert_eq!(ended[199].view.id, 4);
        fs::write(pictures.join("203-12.jpg"), b"new").unwrap();
        assert_eq!(store.delete_tasks(None).unwrap().len(), 200);
        assert!(!pictures.join("203-12.jpg").exists());
        assert_eq!(store.tasks(false, None).unwrap()[0].view.id, paused.view.id);
        assert!(store.reserve_task().unwrap() > 203);
    }

    #[test]
    fn pruning_keeps_or_drops_whole_conversations_without_middle_holes() {
        let store = AgentStore::in_memory();
        for _ in 0..200 {
            write(&store, Input::Stop);
        }
        let mut straddling = store.tasks(true, Some(3)).unwrap().pop().unwrap();
        straddling.view.conversation = 2;
        store
            .write_task(&mut store.db.lock().unwrap(), &straddling)
            .unwrap();
        for _ in 0..2 {
            write(&store, Input::Stop);
        }
        let ids: Vec<u64> = store
            .tasks(true, None)
            .unwrap()
            .into_iter()
            .map(|record| record.view.id)
            .collect();
        assert_eq!(ids.len(), 199);
        assert!(!ids.contains(&1) && !ids.contains(&2) && !ids.contains(&3));

        write(&store, Input::Stop);
        let ids: Vec<u64> = store
            .tasks(true, None)
            .unwrap()
            .into_iter()
            .map(|record| record.view.id)
            .collect();
        assert_eq!(ids.len(), 200);
        assert_eq!(ids[0], 203);
        assert_eq!(ids[199], 4);
        assert!(!ids.contains(&2) && !ids.contains(&3));
    }

    #[test]
    fn pruning_keeps_a_conversation_while_any_task_in_it_is_unfinished() {
        let store = AgentStore::in_memory();
        let paused = write(&store, Input::Pause);
        for _ in 0..200 {
            write(&store, Input::Stop);
        }
        let mut linked = store.tasks(true, Some(2)).unwrap().pop().unwrap();
        linked.view.conversation = paused.view.conversation;
        store
            .write_task(&mut store.db.lock().unwrap(), &linked)
            .unwrap();
        for _ in 0..5 {
            write(&store, Input::Stop);
        }
        let ids: Vec<u64> = store
            .tasks(true, None)
            .unwrap()
            .into_iter()
            .map(|record| record.view.id)
            .collect();
        assert!(ids.contains(&2));
        assert_eq!(store.tasks(false, None).unwrap()[0].view.id, paused.view.id);
    }

    #[test]
    fn old_records_load_as_separate_conversations_and_disconnected_tasks_can_resume() {
        let store = AgentStore::in_memory();
        let ended = write(&store, Input::Stop);
        let paused = write(&store, Input::Pause);
        for record in [ended, paused] {
            let id = record.view.id;
            let mut old = serde_json::to_value(&record).unwrap();
            old["view"].as_object_mut().unwrap().remove("conversation");
            for key in ["corrections", "notes", "end_question", "started_apps"] {
                old.as_object_mut().unwrap().remove(key);
            }
            if record.view.state == TaskState::Paused {
                old["view"]["reason"] = json!("disconnected");
                old["continuation"]["cleanup"]
                    .as_object_mut()
                    .unwrap()
                    .remove("inherited");
            }
            let data = serde_json::to_vec(&(TASK_VERSION, record.view.target, old)).unwrap();
            let sealed = store
                .secrets
                .seal(format!("agent.task.{id}").as_bytes(), &data)
                .unwrap();
            store
                .db
                .lock()
                .unwrap()
                .execute("UPDATE tasks SET data=? WHERE id=?", params![sealed, id])
                .unwrap();
        }
        let read = store.tasks(true, None).unwrap().pop().unwrap();
        assert!(read.view.memories.is_empty());
        assert!(read.view.memory_offer.is_none());
        assert_eq!(read.view.conversation, 1);
        let restored = store.recover(2000).unwrap().unwrap();
        assert_eq!(restored.view.conversation, 2);
        assert_eq!(restored.view.reason, Some(PauseReason::Restarted));
        let now = Instant::now();
        let mut machine =
            TaskMachine::restore(*restored, TaskSettings::default(), false, now, 2000).unwrap();
        machine.handle(Input::Resume, now);
        assert_eq!(machine.view(now).state, TaskState::Running);
    }

    #[test]
    fn delete_conversation_removes_every_task_in_it_only() {
        let store = AgentStore::in_memory();
        let first = write(&store, Input::Stop);
        let second = write(&store, Input::Stop);
        let mut shared = second.clone();
        shared.view.conversation = first.view.conversation;
        store
            .write_task(&mut store.db.lock().unwrap(), &shared)
            .unwrap();
        let deleted = store.delete_conversation(first.view.conversation).unwrap();
        assert_eq!(deleted, vec![second.view.id, first.view.id]);
        assert!(store.tasks(true, None).unwrap().is_empty());
    }

    #[tokio::test]
    async fn save_failures_are_reported_once_and_do_not_prevent_the_last_write() {
        let store = Arc::new(AgentStore::in_memory());
        let now = Instant::now();
        let mut task = task(&store, now);
        store
            .db
            .lock()
            .unwrap()
            .execute_batch("PRAGMA query_only=ON")
            .unwrap();
        for input in [Input::Pause, Input::Resume] {
            store.enqueue(record(&mut task, input, now));
            assert!(store.tasks(false, None).unwrap().is_empty());
        }
        assert_eq!(*store.warned.lock().unwrap(), HashSet::from([1]));
        {
            let db = store.db.lock().unwrap();
            db.execute_batch("PRAGMA query_only=OFF").unwrap();
            store.enqueue(record(&mut task, Input::Pause, now));
            store.enqueue(record(&mut task, Input::Stop, now));
        }
        let tasks = store.tasks(true, None).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].view.state, TaskState::Stopped);
    }

    #[test]
    fn recovery_skips_corrupt_swapped_and_unknown_versions_and_stops_older_tasks() {
        let store = AgentStore::in_memory();
        for _ in 0..5 {
            write(&store, Input::Pause);
        }
        let record = store.tasks(false, Some(5)).unwrap().pop().unwrap();
        let data = serde_json::to_vec(&(2, &record.view.target, &record)).unwrap();
        let future = store.secrets.seal(b"agent.task.5", &data).unwrap();
        {
            let db = store.db.lock().unwrap();
            db.execute("UPDATE tasks SET data=? WHERE id=5", [future])
                .unwrap();
            db.execute(
                "UPDATE tasks SET data=(SELECT data FROM tasks WHERE id=1) WHERE id=4",
                [],
            )
            .unwrap();
            db.execute("UPDATE tasks SET data=x'0102' WHERE id=3", [])
                .unwrap();
        }
        let current = store.recover(2000).unwrap().unwrap();
        assert_eq!(current.view.id, 2);
        assert_eq!(current.view.reason, Some(PauseReason::Restarted));
        assert_eq!(store.tasks(false, None).unwrap().len(), 1);
        let stopped = store.tasks(true, None).unwrap();
        assert_eq!(stopped.len(), 1);
        assert_eq!(stopped[0].view.id, 1);
        assert_eq!(stopped[0].view.state, TaskState::Stopped);
    }

    #[test]
    fn adding_tasks_preserves_an_existing_settings_database() {
        let root = tempdir();
        let db = Connection::open(root.join("agent.db")).unwrap();
        db.execute_batch(
            r#"CREATE TABLE settings(id INTEGER PRIMARY KEY, data TEXT NOT NULL, key BLOB);
            INSERT INTO settings VALUES(1,'{"model":"previous"}',NULL);"#,
        )
        .unwrap();
        drop(db);
        let store = AgentStore::open_at(&root).unwrap();
        assert_eq!(store.settings().unwrap().settings.model, "previous");
        write(&store, Input::Pause);
        drop(store);
        fs::remove_file(root.join("agent.key")).unwrap();
        let store = AgentStore::open_at(&root).unwrap();
        assert!(store.recover(2000).unwrap().is_none());
        write(&store, Input::Stop);
        assert_eq!(store.tasks(true, None).unwrap().len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn migrate_the_old_default_once_without_changing_the_key_or_other_fields() {
        let root = tempdir();
        let secrets = crate::secrets::SecretBox::open_key_file(&root.join("agent.key")).unwrap();
        let key = secrets.seal(KEY_AAD.as_bytes(), b"secret-key").unwrap();
        let mut data = json!({
            "coordinates":"normalized", "model":"previous", "instructions":"normalized",
            "max_side":1536, "other":42
        });
        let db = Connection::open(root.join("agent.db")).unwrap();
        db.execute(
            "CREATE TABLE settings(id INTEGER PRIMARY KEY, data TEXT NOT NULL, key BLOB)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO settings VALUES(1,?1,?2)",
            params![data.to_string(), key],
        )
        .unwrap();
        drop(db);

        let store = AgentStore::open_at(&root).unwrap();
        let stored = store.settings().unwrap();
        assert_eq!(stored.settings.coordinates, CoordinateSpace::ImagePixels);
        assert_eq!(stored.key.as_deref(), Some("secret-key"));
        let (updated, sealed): (String, Vec<u8>) = store
            .db
            .lock()
            .unwrap()
            .query_row("SELECT data,key FROM settings WHERE id=1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        data["coordinates"] = json!("image_pixels");
        assert_eq!(serde_json::from_str::<Value>(&updated).unwrap(), data);
        assert_eq!(sealed, key);

        save(&store, json!({"coordinates":"normalized"})).unwrap();
        drop(store);
        let store = AgentStore::open_at(&root).unwrap();
        let stored = store.settings().unwrap();
        assert_eq!(stored.settings.coordinates, CoordinateSpace::Normalized);
        assert_eq!(stored.key.as_deref(), Some("secret-key"));
        drop(store);
        fs::remove_dir_all(root).unwrap();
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
        assert_eq!(task.coordinate_space, CoordinateSpace::ImagePixels);
        assert_eq!(
            TaskSettings::default().coordinate_space,
            CoordinateSpace::ImagePixels
        );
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
                json!({"base_url":"http://models.example","model":"vision","key":"secret-key","coordinates":"normalized"}),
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
        assert_eq!(stored.settings.coordinates, CoordinateSpace::Normalized);
        assert_eq!(stored.key.as_deref(), Some("secret-key"));
        let _ = fs::remove_dir_all(root);
    }
}
