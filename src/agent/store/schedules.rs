use super::*;
use crate::agent::schedule::{self, Disabled, Schedule};

fn io_error() -> ApiError {
    ApiError::new("schedule_io", "Cannot access schedules")
}

impl AgentStore {
    pub(crate) fn has_schedule_work(&self) -> Result<bool, ApiError> {
        let db = self.db.lock().unwrap();
        if self
            .read_schedules(&db)?
            .iter()
            .any(|s| s.enabled || s.active.is_some())
        {
            return Ok(true);
        }
        // A schedule can be deleted while its last task is still running.
        Ok(self
            .read_tasks(&db, false, None)?
            .iter()
            .any(|r| r.view.schedule.is_some()))
    }

    pub(in crate::agent) fn schedules(&self) -> Result<Vec<Schedule>, ApiError> {
        self.read_schedules(&self.db.lock().unwrap())
    }

    fn read_schedules(&self, db: &Connection) -> Result<Vec<Schedule>, ApiError> {
        let mut query = db
            .prepare("SELECT id,data FROM schedules ORDER BY rowid")
            .map_err(|_| io_error())?;
        let mut rows = query.query([]).map_err(|_| io_error())?;
        let mut schedules = Vec::new();
        while let Some(row) = rows.next().map_err(|_| io_error())? {
            let decoded = (|| {
                let id: String = row.get(0).ok()?;
                let data: Vec<u8> = row.get(1).ok()?;
                let json = self
                    .secrets
                    .unseal(format!("agent.schedule.{id}").as_bytes(), &data)?;
                let schedule: Schedule = serde_json::from_str(&json).ok()?;
                (schedule.id == id && schedule.valid()).then_some(schedule)
            })();
            if let Some(schedule) = decoded {
                schedules.push(schedule);
            } else {
                log::warn!("Skipping unreadable agent schedule");
            }
        }
        Ok(schedules)
    }

    fn write_schedule(&self, db: &Connection, s: &mut Schedule) -> Result<(), ApiError> {
        let previous = s.version;
        s.version = previous.checked_add(1).ok_or_else(io_error)?;
        let json = serde_json::to_vec(s).map_err(|_| io_error())?;
        let sealed = self
            .secrets
            .seal(format!("agent.schedule.{}", s.id).as_bytes(), &json)
            .map_err(|_| io_error())?;
        if previous == 0 {
            let count: usize = db
                .query_row("SELECT COUNT(*) FROM schedules", [], |r| r.get(0))
                .map_err(|_| io_error())?;
            if count >= schedule::LIMIT {
                return Err(ApiError::new("schedule_limit", "At most 20 schedules"));
            }
            db.execute(
                "INSERT INTO schedules(id,version,data) VALUES(?1,?2,?3)",
                params![s.id, s.version, sealed],
            )
            .map_err(|_| io_error())?;
        } else {
            // An app deletion can race a scheduler wake-up without taking the service lock.
            let changed = db
                .execute(
                    "UPDATE schedules SET version=?2,data=?3 WHERE id=?1 AND version=?4",
                    params![s.id, s.version, sealed, previous],
                )
                .map_err(|_| io_error())?;
            if changed == 0 {
                return Err(ApiError::new("schedule_changed", "Schedule changed"));
            }
        }
        Ok(())
    }

    pub(in crate::agent) fn create_schedule(
        &self,
        task: u64,
        mut s: Schedule,
    ) -> Result<schedule::Created, ApiError> {
        let mut db = self.db.lock().map_err(|_| io_error())?;
        self.flush(&mut db);
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| io_error())?;
        let key = |text: &str| text.split_whitespace().collect::<String>().to_lowercase();
        let text = key(&s.text);
        if self.read_schedules(&tx)?.iter().any(|other| {
            other.enabled
                && other.rule == s.rule
                && other.zone.eq_ignore_ascii_case(&s.zone)
                && key(&other.text) == text
        }) {
            return Err(ApiError::new("schedule_duplicate", "already scheduled"));
        }
        let mut record = self.task_for_change(&tx, task, io_error)?;
        self.write_schedule(&tx, &mut s)?;
        let created = schedule::Created {
            id: s.id,
            rule: s.rule,
            zone: s.zone,
            text: s.text,
            next_run: s.next_run.ok_or_else(io_error)?,
            undone: false,
        };
        // A restart must never leave a saved schedule without its undo entry.
        record.view.schedules.push(created.clone());
        self.update_task_data(&tx, &record, io_error)?;
        tx.commit().map_err(|_| io_error())?;
        self.schedule_changes.send_replace(());
        Ok(created)
    }

    pub(in crate::agent) fn undo_schedule(&self, task: u64, id: &str) -> Result<(), ApiError> {
        let mut db = self.db.lock().map_err(|_| io_error())?;
        self.flush(&mut db);
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| io_error())?;
        let mut record = self.task_for_change(&tx, task, io_error)?;
        let created = record
            .view
            .schedules
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or_else(schedule::unknown)?;
        if created.undone {
            return Ok(());
        }
        let changed = || {
            ApiError::new(
                "schedule_changed",
                "The schedule was edited, ran or was deleted",
            )
        };
        let s = self
            .read_schedules(&tx)?
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(changed)?;
        // Waiting for the first run also bumps the version, without an edit or a run.
        if s.version != 1 + u64::from(s.waiting) || s.last_run.is_some() {
            return Err(changed());
        }
        if tx
            .execute(
                "DELETE FROM schedules WHERE id=?1 AND version=?2",
                params![id, s.version],
            )
            .map_err(|_| io_error())?
            == 0
        {
            return Err(changed());
        }
        created.undone = true;
        self.update_task_data(&tx, &record, io_error)?;
        tx.commit().map_err(|_| io_error())?;
        self.undone_schedules
            .lock()
            .unwrap()
            .insert((task, id.to_owned()));
        self.schedule_changes.send_replace(());
        Ok(())
    }

    pub(in crate::agent) fn save_schedule(&self, s: &mut Schedule) -> Result<(), ApiError> {
        self.write_schedule(&self.db.lock().unwrap(), s)?;
        self.schedule_changes.send_replace(());
        Ok(())
    }

    pub(in crate::agent) fn delete_schedule(&self, id: &str) -> Result<(), ApiError> {
        let deleted = self
            .db
            .lock()
            .unwrap()
            .execute("DELETE FROM schedules WHERE id=?1", [id])
            .map_err(|_| io_error())?;
        if deleted == 0 {
            return Err(schedule::unknown());
        }
        self.schedule_changes.send_replace(());
        Ok(())
    }

    pub(crate) fn app_deleted(&self, id: &str) -> Result<(), ApiError> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction().map_err(|_| memory_io())?;
        tx.execute("DELETE FROM memories WHERE app=?1", [id])
            .map_err(|_| memory_io())?;
        let mut changed = false;
        for mut s in self.read_schedules(&tx)? {
            if s.app.as_deref() == Some(id) {
                s.disable(Disabled::AppDeleted);
                self.write_schedule(&tx, &mut s)?;
                changed = true;
            }
        }
        tx.commit().map_err(|_| memory_io())?;
        if changed {
            self.schedule_changes.send_replace(());
        }
        Ok(())
    }

    pub(super) fn detach_schedules(&self, db: &Connection, deleted: &[u64]) -> Result<(), String> {
        if deleted.is_empty() {
            return Ok(());
        }
        let schedules = self.read_schedules(db)?;
        if schedules.is_empty() {
            return Ok(());
        }
        let mut remaining = HashSet::new();
        for ended in [true, false] {
            remaining.extend(
                self.read_tasks(db, ended, None)?
                    .into_iter()
                    .map(|r| r.view.conversation),
            );
        }
        for mut s in schedules {
            if s.conversation.is_some_and(|id| !remaining.contains(&id))
                && s.active.is_none_or(|id| deleted.contains(&id))
            {
                s.conversation = None;
                s.seen = 0;
                self.write_schedule(db, &mut s)?;
                self.schedule_changes.send_replace(());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sealed_rows_reject_swaps_and_app_deletion_keeps_a_disabled_schedule() {
        let store = AgentStore::in_memory();
        let mut rows = Vec::new();
        for _ in 0..=schedule::LIMIT {
            let mut s = Schedule::edit(
                None,
                json!({
                    "text":"a private request", "zone":"Asia/Shanghai", "app":"mail",
                    "rule":{"kind":"hourly","hours":1,"minute":0}
                }),
                1_800_000_000_000,
            )
            .unwrap();
            if rows.len() == schedule::LIMIT {
                assert_eq!(
                    store.save_schedule(&mut s).unwrap_err().code,
                    "schedule_limit"
                );
                break;
            }
            store.save_schedule(&mut s).unwrap();
            rows.push(s);
        }
        assert_eq!(store.schedules().unwrap(), rows);
        {
            let db = store.db.lock().unwrap();
            let bytes: Vec<u8> = db
                .query_row(
                    "SELECT data FROM schedules WHERE id=?1",
                    [&rows[0].id],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains("private"));
            assert!(store
                .secrets
                .unseal(format!("agent.task.{}", rows[0].id).as_bytes(), &bytes)
                .is_none());
            db.execute(
                "UPDATE schedules SET data=?1 WHERE id=?2",
                params![bytes, rows[1].id],
            )
            .unwrap();
        }
        assert_eq!(store.schedules().unwrap().len(), schedule::LIMIT - 1);
        let mut changes = store.schedule_changes.subscribe();
        store.app_deleted("mail").unwrap();
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();
        assert_eq!(
            store.save_schedule(&mut rows[0]).unwrap_err().code,
            "schedule_changed"
        );
        let disabled = store.schedules().unwrap();
        assert_eq!(disabled.len(), schedule::LIMIT - 1);
        assert!(disabled.iter().all(|s| !s.enabled
            && s.next_run.is_none()
            && s.disabled_reason == Some(Disabled::AppDeleted)));
    }
}
