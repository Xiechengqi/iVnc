//! Only routing, order and retention keys are searchable. Even the cursor,
//! task ids and the mapping back from a reply are inside authenticated rows.
use super::*;
use crate::agent::{im::answer::Span, schedule::HOUR, task::PauseReason};
use rusqlite::OptionalExtension;
use std::collections::BTreeMap;

pub(super) fn create_tables(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS im_links (
            platform TEXT PRIMARY KEY, data BLOB NOT NULL
         );
         CREATE TABLE IF NOT EXISTS im_inbox (
            platform TEXT NOT NULL, id TEXT NOT NULL, done INTEGER, data BLOB,
            PRIMARY KEY(platform,id)
         );
         CREATE INDEX IF NOT EXISTS im_new ON im_inbox(platform,done);
         CREATE TABLE IF NOT EXISTS im_outbox (
            id INTEGER PRIMARY KEY AUTOINCREMENT, platform TEXT NOT NULL,
            finished INTEGER, data BLOB NOT NULL
         );
         CREATE INDEX IF NOT EXISTS im_pending ON im_outbox(platform,finished);",
    )
}

pub(in crate::agent) fn io_error() -> ApiError {
    ApiError::new("im_io", "Cannot access chat messages")
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub(in crate::agent) enum State {
    #[default]
    Pairing,
    Ok,
    Offline,
    TokenInvalid,
    InUse,
    Expired,
}

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::agent) struct Pairing {
    pub nonce: String,
    pub digest: [u8; 32],
    pub expires: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::agent) struct Account {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub language: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::agent) struct Waiting {
    pub text: String,
    #[serde(default)]
    pub images: Vec<String>,
    pub notified: bool,
    #[serde(default)]
    pub paused_notice: bool,
    pub conversation: Option<u64>,
}

/// Pictures that came without a word. Their ids name bytes kept in memory only.
#[derive(Clone, Serialize, Deserialize)]
pub(in crate::agent) struct Wordless {
    pub at: u64,
    pub images: Vec<String>,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug)]
pub(in crate::agent) struct LeftTask {
    pub task: u64,
    #[serde(default)]
    pub silent_end: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(in crate::agent) struct Progress {
    pub task: u64,
    pub message: String,
    pub edited: u64,
    pub digest: [u8; 32],
    pub zh: bool,
    #[serde(default)]
    pub picture: ProgressPicture,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub(in crate::agent) struct ProgressPicture {
    pub shown: Option<[u8; 32]>,
    pub sent: u64,
    // Words only until then, after a picture failed.
    pub retry: u64,
}

fn enabled() -> bool {
    true
}

pub(in crate::agent) type ScheduleStamp = (Option<u64>, Option<crate::agent::schedule::Disabled>);

#[derive(Clone, Default, Serialize, Deserialize)]
pub(in crate::agent) struct Link {
    pub platform: String,
    pub token: String,
    pub proxy: String,
    pub bot_id: String,
    pub bot_name: String,
    pub account: Option<Account>,
    pub zone: String,
    pub send_schedules: bool,
    #[serde(default = "enabled")]
    pub send_screens: bool,
    /// Also send the answers to questions from the other linked accounts.
    #[serde(default = "enabled")]
    pub receive_answers: bool,
    pub state: State,
    pub position: String,
    pub pairing: Option<Pairing>,
    #[serde(default)]
    pub zh: bool,
    pub conversation: Option<u64>,
    pub last_message: Option<u64>,
    pub held: Option<String>,
    #[serde(default)]
    pub wordless: Option<Wordless>,
    pub waiting: Option<Waiting>,
    // Keep controls and delivery tied to this task after /new clears the conversation.
    #[serde(default)]
    pub left: Option<LeftTask>,
    // Starts are serialized and task ids increase. Only an ended task
    // advances this cursor; an answer shown during tidying is tracked apart.
    #[serde(default)]
    pub early_answer: Option<(u64, [u8; 32])>,
    pub through: u64,
    pub bound_after: u64,
    pub promoted: u64,
    pub pause: Option<(u64, Option<PauseReason>, u64)>,
    /// Answered questions before that pause. It tells the next question from this one.
    #[serde(default)]
    pub answered: usize,
    pub prompt: Option<(u64, Option<String>, u64)>,
    #[serde(default)]
    pub wechat: WechatLink,
    pub progress: Option<Progress>,
    pub progress_failed: Option<u64>,
    pub schedules: BTreeMap<String, ScheduleStamp>,
    pub next_send: u64,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(default)]
pub(in crate::agent) struct RunNotices {
    pub task: u64,
    pub paused: bool,
    pub started: bool,
    // The reports are due at fixed times from here. It is the start of the
    // task, or the moment it went on after a pause.
    pub base: u64,
    pub reports: u8,
    // Last message of any kind and the last step it could tell about.
    pub last: u64,
    pub step: u64,
    pub no_picture: u64,
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq, Debug)]
pub(in crate::agent) struct WechatLink {
    pub base: String,
    pub context_token: String,
    pub window_used: u8,
    pub window_notice: bool,
    #[serde(default)]
    pub window_client: String,
    pub rate_blocked: bool,
    pub rate_retries: Option<(i64, u8)>,
    pub unconfirmed: bool,
    #[serde(default)]
    pub can_send: bool,
    pub notices: Option<RunNotices>,
    #[serde(default)]
    pub client_prefix: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::agent) enum Action {
    Stop,
    StopForNew,
    Continue(Option<String>),
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(in crate::agent) enum PhotoProblem {
    Failed,
    Unreadable,
    TooMany,
}

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::agent) enum Input {
    Text(String),
    Photos {
        text: String,
        images: Vec<String>,
        problem: Option<PhotoProblem>,
    },
    Other,
    Button {
        query: String,
        data: String,
        message: String,
    },
    Control {
        task: u64,
        action: Action,
        zh: bool,
        #[serde(default)]
        correction: bool,
        #[serde(default)]
        conversation: Option<u64>,
        #[serde(default)]
        images: Vec<String>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::agent) struct Incoming {
    pub id: String,
    pub received: u64,
    pub sent: u64,
    pub reply: Option<String>,
    pub input: Input,
}

// The runner owns this receipt until its next checkpoint has been
// committed. It carries no request text, credentials or service reference.
#[derive(Debug)]
pub(in crate::agent) struct Receipt {
    pub platform: String,
    pub id: String,
    pub received: u64,
    pub wake: tokio::sync::watch::Sender<()>,
}

impl Drop for Receipt {
    fn drop(&mut self) {
        self.wake.send_replace(());
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::agent) struct Button {
    pub label: String,
    pub data: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::agent) enum Part {
    Text(Vec<Span>, Vec<Button>),
    Pictures(Vec<u8>),
    Screen,
    Commands,
    Callback(String, String),
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Debug)]
pub(in crate::agent) enum Delivery {
    #[default]
    Waiting,
    Sent,
    Unconfirmed,
    GivenUp,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(in crate::agent) struct Outgoing {
    #[serde(skip)]
    pub id: i64,
    pub task: u64,
    pub conversation: Option<u64>,
    pub prompt: Option<u64>,
    pub parts: Vec<Part>,
    // Frozen with the text so retries and later albums keep its numbering.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub picture_labels: BTreeMap<u8, String>,
    pub next: usize,
    pub state: Delivery,
    pub retry: u64,
    #[serde(default)]
    pub created: u64,
    #[serde(default)]
    pub unconfirmed: bool,
    pub messages: Vec<String>,
    #[serde(default)]
    pub failed: bool,
    #[serde(default)]
    pub media_failed: bool,
    /// The answer to a question from another account.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
}

impl Outgoing {
    /// Everything of this account goes first, unless a part is already there.
    fn gives_way(&self) -> bool {
        self.shared && self.next == 0
    }
}

#[derive(Default)]
pub(in crate::agent) struct Changes<'a> {
    pub received: Vec<Incoming>,
    pub routed: Option<&'a Incoming>,
    pub done: Option<&'a str>,
    pub enqueue: Vec<Outgoing>,
    pub delivery: Option<&'a Outgoing>,
    pub start: Option<&'a TaskRecord>,
    pub retry_reset: Option<u64>,
    pub retry_cap: Option<u64>,
}

impl AgentStore {
    pub(crate) fn has_im_link(&self) -> Result<bool, ApiError> {
        self.db
            .lock()
            .unwrap()
            .query_row("SELECT EXISTS(SELECT 1 FROM im_links)", [], |row| {
                row.get(0)
            })
            .map_err(|_| io_error())
    }

    fn im_seal(&self, key: &str, value: &impl Serialize) -> Result<Vec<u8>, ApiError> {
        self.secrets
            .seal(
                format!("agent.im.{key}").as_bytes(),
                &serde_json::to_vec(value).map_err(|_| io_error())?,
            )
            .map_err(|_| io_error())
    }

    fn im_open<T: serde::de::DeserializeOwned>(
        &self,
        key: &str,
        data: &[u8],
    ) -> Result<T, ApiError> {
        self.secrets
            .unseal(format!("agent.im.{key}").as_bytes(), data)
            .and_then(|json| serde_json::from_str(&json).ok())
            .ok_or_else(io_error)
    }

    pub(in crate::agent) fn im_link(&self, platform: &str) -> Result<Option<Link>, ApiError> {
        let data: Option<Vec<u8>> = self
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT data FROM im_links WHERE platform=?1",
                [platform],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| io_error())?;
        data.map(|data| self.im_open(&format!("link.{platform}"), &data))
            .transpose()
    }

    pub(in crate::agent) fn im_links(&self) -> Result<Vec<Link>, ApiError> {
        let rows: Vec<(String, Vec<u8>)> = {
            let db = self.db.lock().unwrap();
            let mut stmt = db
                .prepare("SELECT platform,data FROM im_links ORDER BY rowid")
                .map_err(|_| io_error())?;
            let rows = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|_| io_error())?;
            rows.collect::<rusqlite::Result<_>>()
                .map_err(|_| io_error())?
        };
        rows.iter()
            .map(|(platform, data)| self.im_open(&format!("link.{platform}"), data))
            .collect()
    }

    pub(in crate::agent) fn im_unlink(&self, platform: &str) -> Result<(), ApiError> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction().map_err(|_| io_error())?;
        for table in ["im_inbox", "im_outbox", "im_links"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE platform=?1"),
                [platform],
            )
            .map_err(|_| io_error())?;
        }
        tx.commit().map_err(|_| io_error())
    }

    fn im_done(db: &Connection, p: &str, id: &str, now: u64) -> rusqlite::Result<()> {
        db.execute(
            "UPDATE im_inbox SET data=NULL,done=?3 WHERE platform=?1 AND id=?2 AND done IS NULL",
            params![p, id, now],
        )?;
        db.execute(
            "DELETE FROM im_inbox WHERE rowid IN
                (SELECT rowid FROM im_inbox WHERE platform=?1 AND done IS NOT NULL
                 ORDER BY done DESC,rowid DESC LIMIT -1 OFFSET 5000)",
            [p],
        )?;
        Ok(())
    }

    pub(super) fn im_checkpoint(&self, db: &Connection, receipt: &Receipt) -> Result<(), ()> {
        // A slow control may finish after unlink and a different pairing.
        let p = &receipt.platform;
        let id = &receipt.id;
        let data: Option<Vec<u8>> = db
            .query_row(
                "SELECT data FROM im_inbox WHERE platform=?1 AND id=?2 AND done IS NULL",
                params![p, id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| ())?;
        if let Some(data) = data {
            let incoming: Incoming = self
                .im_open(&format!("in.{p}.{id}"), &data)
                .map_err(|_| ())?;
            if incoming.received == receipt.received {
                Self::im_done(db, p, id, receipt.received).map_err(|_| ())?;
            }
        }
        Ok(())
    }

    pub(in crate::agent) fn im_save(
        &self,
        link: &Link,
        changes: Changes<'_>,
        now: u64,
    ) -> Result<(), ApiError> {
        let p = &link.platform;
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction().map_err(|_| io_error())?;
        let data = self.im_seal(&format!("link.{p}"), link)?;
        tx.execute(
            "INSERT OR REPLACE INTO im_links(platform,data) VALUES(?1,?2)",
            params![p, data],
        )
        .map_err(|_| io_error())?;
        if !changes.received.is_empty() {
            tx.execute(
                "DELETE FROM im_inbox WHERE platform=?1 AND done<?2",
                params![p, now.saturating_sub(7 * 24 * HOUR)],
            )
            .map_err(|_| io_error())?;
        }
        for item in changes.received {
            let data = self.im_seal(&format!("in.{p}.{}", item.id), &item)?;
            tx.execute(
                "INSERT OR IGNORE INTO im_inbox(platform,id,data) VALUES(?1,?2,?3)",
                params![p, item.id, data],
            )
            .map_err(|_| io_error())?;
        }
        if let Some(item) = changes.routed {
            let data = self.im_seal(&format!("in.{p}.{}", item.id), item)?;
            tx.execute(
                "UPDATE im_inbox SET data=?3 WHERE platform=?1 AND id=?2 AND done IS NULL",
                params![p, item.id, data],
            )
            .map_err(|_| io_error())?;
        }
        if let Some(id) = changes.done {
            Self::im_done(&tx, p, id, now).map_err(|_| io_error())?;
        }
        if let Some(record) = changes.start {
            let data = self.seal_task(record).map_err(|_| io_error())?;
            if tx
                .execute(
                    "UPDATE tasks SET data=?2 WHERE id=?1 AND data IS NULL",
                    params![record.view.id, data],
                )
                .map_err(|_| io_error())?
                != 1
            {
                return Err(io_error());
            }
        }
        for mut item in changes.enqueue {
            if item.created == 0 {
                item.created = now;
            }
            let id: i64 = tx
                .query_row(
                    "INSERT INTO im_outbox(platform,data) VALUES(?1,X'') RETURNING id",
                    [p],
                    |r| r.get(0),
                )
                .map_err(|_| io_error())?;
            let data = self.im_seal(&format!("out.{p}.{id}"), &item)?;
            tx.execute(
                "UPDATE im_outbox SET data=?2 WHERE id=?1",
                params![id, data],
            )
            .map_err(|_| io_error())?;
        }
        if let Some(item) = changes.delivery {
            let finished = (item.state != Delivery::Waiting).then_some(now);
            let data = self.im_seal(&format!("out.{p}.{}", item.id), item)?;
            tx.execute(
                "UPDATE im_outbox SET data=?3,finished=?4 WHERE platform=?1 AND id=?2",
                params![p, item.id, data, finished],
            )
            .map_err(|_| io_error())?;
            if finished.is_some() {
                tx.execute(
                    "DELETE FROM im_outbox WHERE platform=?1 AND (finished<?2 OR id IN
                        (SELECT id FROM im_outbox WHERE platform=?1 AND finished IS NOT NULL
                         ORDER BY id DESC LIMIT -1 OFFSET 2000))",
                    params![p, now.saturating_sub(30 * 24 * HOUR)],
                )
                .map_err(|_| io_error())?;
            }
        }
        if changes.retry_reset.is_some() || changes.retry_cap.is_some() {
            let rows: Vec<(i64, Vec<u8>)> = {
                let mut stmt = tx
                    .prepare("SELECT id,data FROM im_outbox WHERE platform=?1 AND finished IS NULL")
                    .map_err(|_| io_error())?;
                let rows = stmt
                    .query_map([p], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(|_| io_error())?;
                rows.collect::<rusqlite::Result<_>>()
                    .map_err(|_| io_error())?
            };
            for (id, data) in rows {
                let key = format!("out.{p}.{id}");
                let mut item: Outgoing = self.im_open(&key, &data)?;
                let before = item.retry;
                if changes.retry_reset.is_some_and(|at| item.retry == at) {
                    item.retry = 0;
                }
                if let Some(cap) = changes.retry_cap {
                    item.retry = item.retry.min(cap);
                }
                if item.retry != before {
                    let data = self.im_seal(&key, &item)?;
                    tx.execute(
                        "UPDATE im_outbox SET data=?3 WHERE platform=?1 AND id=?2",
                        params![p, id, data],
                    )
                    .map_err(|_| io_error())?;
                }
            }
        }
        tx.commit().map_err(|_| io_error())
    }

    pub(in crate::agent) fn im_incoming(
        &self,
        platform: &str,
    ) -> Result<Option<Incoming>, ApiError> {
        let row: Option<(String, Vec<u8>)> = self.db.lock().unwrap().query_row(
            "SELECT id,data FROM im_inbox WHERE platform=?1 AND done IS NULL ORDER BY rowid LIMIT 1",
            [platform],
            |r| Ok((r.get(0)?,r.get(1)?)),
        ).optional().map_err(|_|io_error())?;
        row.map(|(id, data)| self.im_open(&format!("in.{platform}.{id}"), &data))
            .transpose()
    }

    fn im_pending(&self, platform: &str) -> Result<Vec<Outgoing>, ApiError> {
        let rows: Vec<(i64, Vec<u8>)> = {
            let db = self.db.lock().unwrap();
            let mut stmt = db
                .prepare(
                    "SELECT id,data FROM im_outbox WHERE platform=?1 AND finished IS NULL
                     ORDER BY id",
                )
                .map_err(|_| io_error())?;
            let rows = stmt
                .query_map([platform], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|_| io_error())?;
            rows.collect::<rusqlite::Result<_>>()
                .map_err(|_| io_error())?
        };
        rows.into_iter()
            .map(|(id, data)| {
                let mut item: Outgoing = self.im_open(&format!("out.{platform}.{id}"), &data)?;
                item.id = id;
                Ok(item)
            })
            .collect()
    }

    /// What to send next. `all` includes answers that may have to give way.
    pub(in crate::agent) fn im_outgoing(
        &self,
        platform: &str,
        all: bool,
    ) -> Result<Option<Outgoing>, ApiError> {
        Ok(self
            .im_pending(platform)?
            .into_iter()
            .filter(|item| all || !item.gives_way())
            .min_by_key(|item| (item.gives_way(), !item.shared, item.id)))
    }

    pub(in crate::agent) fn im_reply(
        &self,
        platform: &str,
        message: &str,
        now: u64,
    ) -> Result<Option<u64>, ApiError> {
        let db = self.db.lock().unwrap();
        let mut stmt = db
            .prepare(
                "SELECT id,data FROM im_outbox WHERE platform=?1
                AND (finished IS NULL OR finished>=?2) ORDER BY id DESC",
            )
            .map_err(|_| io_error())?;
        let mut rows = stmt
            .query(params![platform, now.saturating_sub(30 * 24 * HOUR)])
            .map_err(|_| io_error())?;
        while let Some(row) = rows.next().map_err(|_| io_error())? {
            let id: i64 = row.get(0).map_err(|_| io_error())?;
            let item: Outgoing = self.im_open(
                &format!("out.{platform}.{id}"),
                &row.get::<_, Vec<u8>>(1).map_err(|_| io_error())?,
            )?;
            if item.messages.iter().any(|id| id.as_str() == message) {
                return Ok(item.conversation);
            }
        }
        Ok(None)
    }

    pub(in crate::agent) fn im_waiting(
        &self,
        platform: &str,
        all: bool,
    ) -> Result<usize, ApiError> {
        Ok(self
            .im_pending(platform)?
            .iter()
            .filter(|item| all || !item.gives_way())
            .map(|item| item.parts.len().saturating_sub(item.next))
            .sum())
    }

    /// Gives up what is older than `before`, and all but the latest `shared`
    /// answers to other accounts.
    pub(in crate::agent) fn im_expire_waiting(
        &self,
        platform: &str,
        before: u64,
        mut shared: usize,
        now: u64,
    ) -> Result<usize, ApiError> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction().map_err(|_| io_error())?;
        let rows: Vec<(i64, Vec<u8>)> = {
            let mut stmt = tx
                .prepare(
                    "SELECT id,data FROM im_outbox WHERE platform=?1 AND finished IS NULL
                     ORDER BY id DESC",
                )
                .map_err(|_| io_error())?;
            let rows = stmt
                .query_map([platform], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|_| io_error())?;
            rows.collect::<rusqlite::Result<_>>()
                .map_err(|_| io_error())?
        };
        let mut count = 0;
        for (id, data) in rows {
            let mut item: Outgoing = self.im_open(&format!("out.{platform}.{id}"), &data)?;
            let recent = item.created == 0 || item.created >= before;
            if recent && !(item.gives_way() && shared == 0) {
                if item.gives_way() {
                    shared -= 1;
                }
                continue;
            }
            count += 1;
            item.state = Delivery::GivenUp;
            item.parts.clear();
            let data = self.im_seal(&format!("out.{platform}.{id}"), &item)?;
            tx.execute(
                "UPDATE im_outbox SET data=?3,finished=?4 WHERE platform=?1 AND id=?2",
                params![platform, id, data, now],
            )
            .map_err(|_| io_error())?;
        }
        tx.commit().map_err(|_| io_error())?;
        Ok(count)
    }

    pub(in crate::agent) fn im_latest(&self) -> Result<u64, ApiError> {
        self.db
            .lock()
            .unwrap()
            .query_row("SELECT COALESCE(MAX(id),0) FROM tasks", [], |row| {
                row.get(0)
            })
            .map_err(|_| io_error())
    }

    // A watch receiver can miss a terminal view, even a whole short task.
    pub(in crate::agent) fn im_ended(&self, after: u64) -> Result<Vec<TaskView>, ApiError> {
        let mut db = self.db.lock().unwrap();
        self.flush(&mut db);
        let mut stmt = db
            .prepare("SELECT id,data FROM tasks WHERE ended=1 AND id>?1 ORDER BY id")
            .map_err(|_| io_error())?;
        let mut rows = stmt.query([after]).map_err(|_| io_error())?;
        let mut views = Vec::new();
        while let Some(row) = rows.next().map_err(|_| io_error())? {
            let id = row.get(0).map_err(|_| io_error())?;
            let data: Vec<u8> = row.get(1).map_err(|_| io_error())?;
            if let Some(mut record) = self.decode_task(id, true, &data) {
                record.view.corrections.clone_from(&record.corrections);
                views.push(record.view);
            }
        }
        Ok(views)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_and_inbox_are_atomic_rows_cannot_be_swapped_and_done_drops_the_text() {
        let store = AgentStore::in_memory();
        let mut link = Link {
            platform: "test".into(),
            token: "secret bot token".into(),
            ..Default::default()
        };
        let incoming = |id: &str| Incoming {
            id: id.into(),
            sent: 1,
            received: 2,
            reply: None,
            input: Input::Text("private request".into()),
        };
        let save = |link: &Link| {
            store.im_save(
                link,
                Changes {
                    received: vec![incoming("1"), incoming("2")],
                    ..Default::default()
                },
                2,
            )
        };
        store.im_save(&link, Changes::default(), 1).unwrap();
        link.position = "3".into();
        store
            .db
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER fail_inbox BEFORE INSERT ON im_inbox
            WHEN NEW.id='2' BEGIN SELECT RAISE(ABORT,'simulated failure'); END;",
            )
            .unwrap();
        assert_eq!(save(&link).unwrap_err().code, "im_io");
        assert_eq!(store.im_link("test").unwrap().unwrap().position, "");
        assert!(store.im_incoming("test").unwrap().is_none());
        store
            .db
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_inbox")
            .unwrap();
        save(&link).unwrap();
        assert_eq!(store.im_link("test").unwrap().unwrap().position, "3");
        let data: Vec<u8> = store
            .db
            .lock()
            .unwrap()
            .query_row("SELECT data FROM im_inbox WHERE id='1'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert!(!String::from_utf8_lossy(&data).contains("private request"));
        assert!(store.im_open::<Incoming>("in.test.2", &data).is_err());
        assert!(store.im_open::<Incoming>("out.test.1", &data).is_err());
        store
            .im_save(
                &link,
                Changes {
                    done: Some("1"),
                    ..Default::default()
                },
                3,
            )
            .unwrap();
        save(&link).unwrap();
        assert_eq!(store.im_incoming("test").unwrap().unwrap().id, "2");
        assert!(store
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT data IS NULL FROM im_inbox WHERE id='1'",
                [],
                |row| row.get::<_, bool>(0)
            )
            .unwrap());
        store.im_unlink("test").unwrap();
        assert!(store.im_incoming("test").unwrap().is_none());
    }

    #[test]
    fn delivery_keeps_only_bounded_reply_history() {
        let store = AgentStore::in_memory();
        let link = Link {
            platform: "test".into(),
            ..Default::default()
        };
        let item = Outgoing {
            parts: vec![Part::Text(
                vec![Span {
                    text: "private answer".into(),
                    ..Default::default()
                }],
                Vec::new(),
            )],
            conversation: Some(7),
            ..Default::default()
        };
        store
            .im_save(
                &link,
                Changes {
                    enqueue: vec![item],
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        let mut sent = store.im_outgoing("test", true).unwrap().unwrap();
        sent.messages = vec!["50".into()];
        sent.state = Delivery::Sent;
        sent.parts.clear();
        store
            .im_save(
                &link,
                Changes {
                    delivery: Some(&sent),
                    ..Default::default()
                },
                2,
            )
            .unwrap();
        let data: Vec<u8> = store
            .db
            .lock()
            .unwrap()
            .query_row("SELECT data FROM im_outbox WHERE id=?1", [sent.id], |row| {
                row.get(0)
            })
            .unwrap();
        let stored: Outgoing = store
            .im_open(&format!("out.test.{}", sent.id), &data)
            .unwrap();
        assert!(stored.parts.is_empty());
        assert!(store.im_open::<Outgoing>("out.test.0", &data).is_err());
        assert_eq!(store.im_reply("test", "50", 3).unwrap(), Some(7));
        assert_eq!(store.im_reply("test", "50", 31 * 24 * HOUR).unwrap(), None);
        store.im_unlink("test").unwrap();
        assert_eq!(store.im_reply("test", "50", 3).unwrap(), None);
    }
}
