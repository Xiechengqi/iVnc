use super::*;
use crate::agent::schedule::{self, Disabled, Schedule, Status, HOUR};
use serde_json::json;

#[derive(Default, Debug, PartialEq)]
struct Wake {
    at: Option<u64>,
    task: bool,
}

impl Wake {
    fn before(&mut self, at: u64) {
        self.at = Some(self.at.map_or(at, |old| old.min(at)));
    }
}

// Tokio sleeps use a monotonic clock which stops during suspend on Linux.
async fn wall_alarm(at: Option<u64>) {
    let Some(at) = at else {
        return std::future::pending().await;
    };
    if at <= timestamp() {
        return;
    }
    if let Ok(timer) = realtime_timer(at) {
        if timer.readable().await.is_ok() {
            return;
        }
    }
    tokio::time::sleep(Duration::from_millis(
        at.saturating_sub(timestamp()).min(60_000),
    ))
    .await;
}

fn realtime_timer(at: u64) -> std::io::Result<tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let spec = libc::itimerspec {
        it_interval: libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        },
        it_value: libc::timespec {
            tv_sec: (at / 1000) as _,
            tv_nsec: ((at % 1000) * 1_000_000) as _,
        },
    };
    // SAFETY: a successful timerfd_create returns a new descriptor owned here.
    let fd = unsafe {
        libc::timerfd_create(libc::CLOCK_REALTIME, libc::TFD_NONBLOCK | libc::TFD_CLOEXEC)
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: spec is initialized and the old timer value is optional.
    if unsafe {
        libc::timerfd_settime(
            fd.as_raw_fd(),
            libc::TFD_TIMER_ABSTIME,
            &spec,
            std::ptr::null_mut(),
        )
    } < 0
    {
        return Err(std::io::Error::last_os_error());
    }
    tokio::io::unix::AsyncFd::new(fd)
}

impl AgentService {
    pub(super) fn spawn_scheduler(&self) {
        let weak = Arc::downgrade(&self.inner);
        let mut changes = self.inner.store.schedule_changes.subscribe();
        let mut views = self.inner.views.subscribe();
        tokio::spawn(async move {
            let key = |v: &Published| v.as_ref().map(|(t, _)| (t.id, t.state, t.reason));
            loop {
                let Some(inner) = weak.upgrade() else { break };
                changes.borrow_and_update();
                let before = key(&views.borrow_and_update());
                let wake = match tokio::task::spawn_blocking(move || {
                    AgentService { inner }.tick(timestamp())
                })
                .await
                {
                    Ok(Ok(wake)) => wake,
                    _ => {
                        log::warn!("Cannot update agent schedules");
                        Wake {
                            at: Some(timestamp() + 60_000),
                            task: false,
                        }
                    }
                };
                tokio::select! {
                    _ = wall_alarm(wake.at) => {}
                    result = changes.changed() => if result.is_err() { break },
                    result = views.wait_for(|v| key(v) != before), if wake.task => if result.is_err() { break },
                }
            }
        });
    }

    fn schedule(&self, id: &str) -> Result<Schedule, ApiError> {
        self.inner
            .store
            .schedules()?
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(schedule::unknown)
    }

    pub(in crate::agent) fn schedules(&self) -> Result<Value, ApiError> {
        let schedules = self.inner.store.schedules()?;
        let apps = self.inner.targets.app_choices(false)?;
        Ok(json!({"schedules": schedules, "apps": apps}))
    }

    pub(in crate::agent) fn edit_schedule(
        &self,
        id: Option<&str>,
        body: Value,
        now: u64,
    ) -> Result<Schedule, ApiError> {
        let _change = self.inner.history_change.lock().unwrap();
        let previous = id.map(|id| self.schedule(id)).transpose()?;
        let mut s = Schedule::edit(previous, body, now)?;
        if let Some(id) = s.app.clone().filter(|_| s.enabled) {
            let apps = self.inner.targets.apps.as_ref().ok_or_else(app_missing)?;
            if id == crate::proxy_panel::BUILTIN_MIAO_ID || apps.runtime(&id).1 == Some(false) {
                return Err(app_missing());
            }
            apps.store()
                .with_desktop(&id, |_| self.inner.store.save_schedule(&mut s))?
                .ok_or_else(app_missing)?;
        } else {
            self.inner.store.save_schedule(&mut s)?;
        }
        Ok(s)
    }

    pub(in crate::agent) fn delete_schedule(&self, id: &str) -> Result<(), ApiError> {
        let _change = self.inner.history_change.lock().unwrap();
        self.inner.store.delete_schedule(id)
    }

    pub(super) fn seen(&self, conversation: u64, task: u64) -> Result<(), ApiError> {
        let _change = self.inner.history_change.lock().unwrap();
        let Some(mut s) = self
            .inner
            .store
            .schedules()?
            .into_iter()
            .find(|s| s.conversation == Some(conversation) && s.seen < task)
        else {
            return Ok(());
        };
        if self.inner.store.tasks(true, Some(task))?.iter().any(|r| {
            r.view.conversation == conversation
                && r.view.schedule.as_ref().is_some_and(|run| run.id == s.id)
        }) {
            s.seen = task;
            self.inner.store.save_schedule(&mut s)?;
        }
        Ok(())
    }

    pub(in crate::agent) fn run_now(&self, id: &str, now: u64) -> Result<TaskView, ApiError> {
        let _change = self.inner.history_change.lock().unwrap();
        let mut s = self.schedule(id)?;
        if self.inner.state.lock().unwrap().live_task().is_ok() {
            return Err(ApiError::new(
                "task_running",
                "Another agent task is already running",
            ));
        }
        self.finish_run(&mut s, now)?;
        self.run_schedule(&mut s, None, now)
    }

    fn run_schedule(
        &self,
        s: &mut Schedule,
        due: Option<u64>,
        now: u64,
    ) -> Result<TaskView, ApiError> {
        let store = &self.inner.store;
        let target = if let Some(id) = &s.app {
            let apps = self.inner.targets.apps.as_ref().ok_or_else(app_missing)?;
            let app = apps.store().get_optional(id)?;
            let Some(app) = app.filter(|app| eligible(app, apps.runtime(id).1).is_ok()) else {
                s.disable(Disabled::AppDeleted);
                store.save_schedule(s)?;
                return Err(app_missing());
            };
            Target::App {
                id: app.id,
                name: app.name,
            }
        } else {
            Target::None
        };
        if let Some(due) = due {
            s.advance(due)?;
        }
        let (settings, engine) = match self.model(None) {
            Ok(model) => model,
            Err(error) => {
                s.result(now, Status::NoModel);
                store.save_schedule(s)?;
                return Err(error);
            }
        };
        let mut prior = Vec::new();
        if let Some(conversation) = s.conversation {
            prior = store.tasks(true, None)?;
            prior.retain(|r| r.view.conversation == conversation);
            if prior.is_empty() {
                s.conversation = None;
            }
        }
        let id = store.reserve_task()?;
        let mut machine =
            TaskMachine::for_target(id, settings, target, self.inner.targets.apps.is_some(), now);
        machine.set_utc_offset(Some(s.offset(now)?));
        machine.scheduled(s, &prior);
        s.conversation.get_or_insert(id);
        s.active = Some(id);
        s.result(now, Status::Running);
        // Claim the slot durably before the runner can perform any desktop action.
        store.save_schedule(s)?;
        let mut state = self.inner.state.lock().unwrap();
        Ok(self.launch(
            &mut state,
            machine,
            Input::Start {
                text: s.text.clone(),
            },
            engine,
        ))
    }

    fn finish_run(&self, s: &mut Schedule, now: u64) -> Result<(), ApiError> {
        let Some(id) = s.active else { return Ok(()) };
        let current = self
            .inner
            .state
            .lock()
            .unwrap()
            .task
            .as_ref()
            .filter(|entry| entry.id() == id)
            .map(|entry| entry.read(|v| (v.state, v.ended_at)));
        let result = match current {
            Some(view) => Some(view),
            None => self
                .inner
                .store
                .tasks(true, Some(id))?
                .pop()
                .map(|r| (r.view.state, r.view.ended_at)),
        };
        let (state, ended) = result.unwrap_or((TaskState::Stopped, Some(now)));
        if let Some(at) = ended {
            s.active = None;
            s.result(
                at,
                if state == TaskState::Done {
                    Status::Done
                } else {
                    Status::Stopped
                },
            );
            if result.is_none() && s.conversation == Some(id) {
                s.conversation = None;
            }
            self.inner.store.save_schedule(s)?;
        }
        Ok(())
    }

    fn check_wait(
        &self,
        now: u64,
        schedules: &mut [Schedule],
        wake: &mut Wake,
    ) -> Result<bool, ApiError> {
        let mut state = self.inner.state.lock().unwrap();
        let Ok(task) = state.live_task() else {
            return Ok(false);
        };
        let (id, scheduled, paused) =
            task.read(|v| (v.id, v.unattended(), v.state == TaskState::Paused));
        if !scheduled {
            return Ok(true);
        }
        wake.task = true;
        if !paused {
            state.scheduled_deadline = None;
            return Ok(true);
        }
        let deadline = *state.scheduled_deadline.get_or_insert(now + HOUR / 2);
        if now < deadline {
            wake.before(deadline);
            return Ok(true);
        }
        let task = state.live_task()?;
        let (reason, detail) =
            task.read(|v| (v.reason, v.question.clone().or_else(|| v.detail.clone())));
        if let Some(s) = schedules.iter_mut().find(|s| s.active == Some(id)) {
            s.active = None;
            s.result(now, Status::Attention);
            if let Some(result) = &mut s.last_run {
                result.reason = reason;
                result.detail = detail;
            }
            self.inner.store.save_schedule(s)?;
        }
        self.stop_locked(&mut state, now)?;
        Ok(true)
    }

    fn tick(&self, now: u64) -> Result<Wake, ApiError> {
        let _change = self.inner.history_change.lock().unwrap();
        let store = &self.inner.store;
        let mut schedules = store.schedules()?;
        let mut wake = Wake::default();
        let mut busy = self.check_wait(now, &mut schedules, &mut wake)?;
        let mut ready = Vec::new();
        for s in &mut schedules {
            self.finish_run(s, now)?;
            let before = s.clone();
            let due = s.due(now)?;
            if *s != before {
                store.save_schedule(s)?;
            }
            if let Some(due) = due {
                ready.push((due, s));
            } else if let Some(next) = s.next_run {
                wake.before(next);
            }
        }
        ready.sort_by_key(|(due, _)| *due);
        for (due, s) in ready {
            if busy {
                if !s.waiting {
                    s.waiting = true;
                    store.save_schedule(s)?;
                }
                wake.task = true;
                wake.before(s.expires(due)?);
            } else {
                match self.run_schedule(s, Some(due), now) {
                    Ok(_) => {
                        busy = true;
                        wake.task = true;
                    }
                    Err(e)
                        if matches!(
                            e.code,
                            "agent_not_configured" | "agent_engine_invalid" | "schedule_app"
                        ) => {}
                    Err(e) => return Err(e),
                }
                if let Some(next) = s.next_run {
                    wake.before(next);
                }
            }
        }
        Ok(wake)
    }
}

fn app_missing() -> ApiError {
    ApiError::new("schedule_app", "Choose an available local desktop app")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{run::tests::FakeApps, store::parse_patch, task::PauseReason};

    const NOW: u64 = 1_798_761_600_000;

    fn service(store: Arc<AgentStore>) -> AgentService {
        AgentService::with_connector(
            store,
            None,
            Arc::new(|_| Arc::new(|| Box::pin(std::future::pending()))),
        )
    }

    fn configured() -> Arc<AgentStore> {
        let store = Arc::new(AgentStore::in_memory());
        let patch =
            parse_patch(&json!({"base_url":"http://127.0.0.1:1","model":"test","key":"secret"}))
                .unwrap();
        store.save(&patch).unwrap();
        store
    }

    fn daily(service: &AgentService, text: &str, time: &str) -> Schedule {
        service.edit_schedule(None, json!({
            "text":text, "zone":"Asia/Shanghai", "rule":{"kind":"daily","time":time,"weekdays":[1,2,3,4,5,6,7]}
        }), NOW).unwrap()
    }

    // Capture the initial save before yielding to the asynchronous desktop runner.
    fn restore(service: &AgentService) -> Box<TaskRecord> {
        let record = service.inner.store.recover(NOW).unwrap().unwrap();
        service.inner.state.lock().unwrap().task = Some(TaskEntry::Restored(record.clone()));
        record
    }

    fn finish(service: &AgentService, now: u64) {
        let mut record = restore(service);
        record.stop(now);
        record.view.state = TaskState::Done;
        record.view.summary = Some("an answer".into());
        service.inner.store.enqueue(record.clone());
        service.inner.state.lock().unwrap().task = Some(TaskEntry::Restored(record));
        service.tick(now).unwrap();
    }

    #[tokio::test]
    async fn idle_has_no_alarm_and_unconfigured_runs_count_once_per_slot() {
        let service = service(Arc::new(AgentStore::in_memory()));
        assert_eq!(service.tick(NOW).unwrap(), Wake::default());
        let id = daily(&service, "news", "09:00").id;
        assert_eq!(service.tick(NOW).unwrap().at, Some(NOW + HOUR));
        service
            .edit_schedule(Some(&id), json!({"enabled":false}), NOW)
            .unwrap();
        assert_eq!(service.tick(NOW).unwrap(), Wake::default());
        service
            .edit_schedule(Some(&id), json!({"enabled":true}), NOW)
            .unwrap();
        for day in 0..3 {
            let due = NOW + (1 + day * 24) * HOUR;
            service.tick(due).unwrap();
            service.tick(due - HOUR).unwrap();
            service.tick(due).unwrap();
            let s = service.schedule(&id).unwrap();
            assert_eq!(s.failures, day as u8 + 1);
            assert_eq!(s.enabled, day < 2);
            assert_eq!(s.last_run.unwrap().status, Status::NoModel);
        }
        assert_eq!(
            service.schedule(&id).unwrap().disabled_reason,
            Some(Disabled::Failures)
        );
        assert_eq!(service.tick(NOW + 100 * HOUR).unwrap(), Wake::default());
        assert!(service.history(None).unwrap().is_empty());
    }

    #[tokio::test]
    async fn overdue_tasks_wait_in_order_and_never_stop_the_users_task() {
        let service = service(configured());
        service
            .start("mine".into(), Some(&json!({"desktop":true})), None)
            .unwrap();
        restore(&service);
        let later = daily(&service, "later", "09:30");
        let first = daily(&service, "first", "09:00");
        let due = NOW + HOUR;
        let wake = service.tick(due + HOUR).unwrap();
        assert_eq!(
            wake,
            Wake {
                task: true,
                at: Some(due + 24 * HOUR)
            }
        );
        assert_eq!(
            service.run_now(&later.id, due).unwrap_err().code,
            "task_running"
        );
        service.tick(due + 5 * HOUR).unwrap();
        assert_eq!(service.snapshot().task.unwrap().state, TaskState::Paused);
        service.stop().unwrap();
        service.tick(due + 5 * HOUR).unwrap();
        assert_eq!(service.snapshot().task.unwrap().request, "first");
        assert_eq!(
            service.schedule(&first.id).unwrap().next_run,
            Some(due + 24 * HOUR)
        );
        finish(&service, due + 6 * HOUR);
        assert_eq!(service.snapshot().task.unwrap().request, "later");
        assert_eq!(
            service.schedule(&later.id).unwrap().next_run,
            Some(due + 24 * HOUR + HOUR / 2)
        );
    }

    #[tokio::test]
    async fn wait_expires_at_next_slot_or_twelve_hours_for_once() {
        let service = service(configured());
        service
            .start("mine".into(), Some(&json!({"desktop":true})), None)
            .unwrap();
        restore(&service);
        let once = service.edit_schedule(None, json!({
            "text":"once","zone":"UTC","rule":{"kind":"once","date":"2027-01-01","time":"01:00"}
        }), NOW).unwrap();
        let repeating = daily(&service, "repeat", "09:00");
        assert_eq!(service.tick(NOW + HOUR).unwrap().at, Some(NOW + 13 * HOUR));
        assert_eq!(
            service.tick(NOW + 13 * HOUR).unwrap().at,
            Some(NOW + 25 * HOUR)
        );
        let once = service.schedule(&once.id).unwrap();
        assert_eq!(once.last_run.unwrap().status, Status::MissedBusy);
        assert!(!once.enabled);
        service.tick(NOW + 25 * HOUR).unwrap();
        let s = service.schedule(&repeating.id).unwrap();
        assert_eq!(s.last_run.unwrap().status, Status::MissedBusy);
        assert!(s.waiting);
        assert_eq!(s.next_run, Some(NOW + 25 * HOUR));
    }

    #[tokio::test]
    async fn restored_assistant_keeps_its_scope_and_times_out_without_schedules() {
        let apps = FakeApps::new();
        apps.add("mail", "Mail", AppStatus::Running);
        apps.add("other", "Other", AppStatus::Running);
        let store = configured();
        let make = || {
            AgentService::with_connector(
                store.clone(),
                Some(apps.clone()),
                Arc::new(|_| Arc::new(|| Box::pin(std::future::pending()))),
            )
        };
        let original = make();
        original
            .edit_assistant(None, Some(json!({"name":"Helper","apps":["mail"]})))
            .unwrap();
        let assistant = store.assistants().unwrap().pop().unwrap();
        let started = original
            .assistant_start(&assistant, "read", "mail", Some("mail-1"))
            .unwrap();
        assert!(store.tasks(false, None).unwrap()[0]
            .view
            .assistant
            .is_some());
        assert!(store.has_schedule_work().unwrap());
        drop(original);
        let service = make();
        let task = service.snapshot().task.unwrap();
        assert_eq!(task.assistant, started.assistant);
        assert_eq!(task.state, TaskState::Paused);
        service.resume().unwrap();
        let targets = Targets {
            allowed: service.inner.state.lock().unwrap().allowed.clone(),
            ..service.inner.targets.clone()
        };
        assert!(targets.resolve("mail").is_ok() && targets.resolve("other").is_err());
        restore(&service);
        assert_eq!(service.tick(NOW).unwrap().at, Some(NOW + HOUR / 2));
        service.tick(NOW + HOUR / 2 - 1).unwrap();
        assert_eq!(service.snapshot().task.unwrap().state, TaskState::Paused);
        service.tick(NOW + HOUR / 2).unwrap();
        assert_eq!(service.snapshot().task.unwrap().state, TaskState::Stopped);
    }

    #[tokio::test]
    async fn restart_claim_is_durable_and_only_one_catch_up_runs() {
        let store = configured();
        let original = service(store.clone());
        let s = daily(&original, "first", "09:00");
        let due = NOW + 241 * HOUR;
        original.tick(due + 1000).unwrap();
        let started = original.snapshot().task.unwrap();
        assert_eq!(started.started_at, due + 1000);
        assert_eq!(started.conversation, started.id);
        assert!(store.has_schedule_work().unwrap());
        let recovered = service(store.clone());
        assert_eq!(
            recovered.tick(due + 2000).unwrap().at,
            Some(due + 2000 + HOUR / 2)
        );
        let view = recovered.snapshot().task.unwrap();
        assert_eq!(view.id, started.id);
        assert_eq!(view.reason, Some(PauseReason::Restarted));
        let at = due + 2000 + HOUR / 2;
        recovered.tick(at - 1).unwrap();
        assert_eq!(recovered.snapshot().task.unwrap().state, TaskState::Paused);
        recovered.tick(at).unwrap();
        let result = recovered.schedule(&s.id).unwrap().last_run.unwrap();
        assert_eq!(result.status, Status::Attention);
        assert_eq!(result.reason, Some(PauseReason::Restarted));
        assert_eq!(recovered.tick(due).unwrap().at, Some(due + 24 * HOUR));
        assert_eq!(recovered.history(None).unwrap().len(), 1);
        assert_eq!(recovered.snapshot().task.unwrap().state, TaskState::Stopped);
        assert_eq!(store.tasks(true, None).unwrap()[0].utc_offset, Some(480));
    }

    #[tokio::test]
    async fn replies_and_resume_reset_the_wait_and_keep_the_question_on_timeout() {
        let service = service(configured());
        let s = daily(&service, "check", "16:00");
        let started = service.run_now(&s.id, NOW).unwrap();
        assert_eq!(service.schedule(&s.id).unwrap().next_run, s.next_run);
        let mut paused = restore(&service);
        paused.view.reason = Some(PauseReason::Question);
        paused.view.question = Some("Which folder?".into());
        for i in 0..=2 {
            let at = NOW + i * HOUR / 3;
            service.inner.state.lock().unwrap().task = Some(TaskEntry::Restored(paused.clone()));
            assert_eq!(service.tick(at).unwrap().at, Some(at + HOUR / 2));
            if i == 0 {
                service.say("inbox".into()).unwrap();
            } else if i == 1 {
                service.resume().unwrap();
            } else {
                service.tick(at + HOUR / 2).unwrap();
            }
        }
        let s = service.schedule(&s.id).unwrap();
        let result = s.last_run.unwrap();
        assert_eq!(result.detail.as_deref(), Some("Which folder?"));
        assert_eq!(result.status, Status::Attention);
        assert_eq!(s.failures, 1);
        let second = service.run_now(&s.id, NOW + 2 * HOUR).unwrap();
        assert_eq!(second.conversation, started.conversation);
        finish(&service, NOW + 2 * HOUR + 10);
        assert_eq!(service.schedule(&s.id).unwrap().failures, 0);
    }

    #[tokio::test]
    async fn seen_is_shared_and_deleting_either_side_keeps_the_other() {
        let store = configured();
        let service = service(store.clone());
        let s = daily(&service, "news", "18:00");
        let view = service.run_now(&s.id, NOW).unwrap();
        finish(&service, NOW + 100);
        assert!(service.conversations().unwrap().0[0].unread);
        service.seen(view.conversation, u64::MAX / 2).unwrap();
        assert!(service.conversations().unwrap().0[0].unread);
        service.seen(view.conversation, view.id).unwrap();
        assert!(!service.conversations().unwrap().0[0].unread);
        assert_eq!(store.schedules().unwrap()[0].seen, view.id);
        let follow = service
            .start("more".into(), None, Some(view.conversation))
            .unwrap();
        assert!(follow.schedule.is_none() && follow.schedule_follow_up);
        finish(&service, NOW + 200);
        service.delete_conversation(view.conversation).unwrap();
        assert!(service.schedule(&s.id).unwrap().conversation.is_none());
        let next = service.run_now(&s.id, NOW + 300).unwrap();
        assert_ne!(next.conversation, view.conversation);
        finish(&service, NOW + 400);
        service.delete_schedule(&s.id).unwrap();
        assert_eq!(
            service.conversation_tasks(next.conversation).unwrap().len(),
            1
        );
        assert_eq!(service.tick(NOW + 500).unwrap(), Wake::default());
    }

    #[test]
    fn unavailable_app_allows_disabling_and_editing_but_not_reenabling() {
        let apps = FakeApps::new();
        apps.add("mail", "Mail", AppStatus::Stopped);
        let service = AgentService::with_connector(
            configured(),
            Some(apps.clone()),
            Arc::new(|_| Arc::new(|| Box::pin(std::future::pending()))),
        );
        let id = daily(&service, "inbox", "09:00").id;
        let edit = |body| service.edit_schedule(Some(&id), body, NOW);
        edit(json!({"app":"mail"})).unwrap();
        apps.set("mail", AppStatus::Running, Some(false));
        edit(json!({"enabled":false})).unwrap();
        edit(json!({"text":"updated"})).unwrap();
        assert_eq!(
            edit(json!({"enabled":true})).unwrap_err().code,
            "schedule_app"
        );
        let saved = service.schedule(&id).unwrap();
        assert!(!saved.enabled);
        assert_eq!(saved.next_run, None);
        assert_eq!(saved.app.as_deref(), Some("mail"));
        assert_eq!(saved.text, "updated");
    }

    #[tokio::test]
    async fn selected_desktop_app_may_be_stopped_and_deletion_prevents_running() {
        let store = configured();
        let apps = FakeApps::new();
        apps.add("mail", "Mail", AppStatus::Stopped);
        let service = AgentService::with_connector(
            store.clone(),
            Some(apps.clone()),
            Arc::new(|_| Arc::new(|| Box::pin(std::future::pending()))),
        );
        let s = daily(&service, "inbox", "09:00");
        service
            .edit_schedule(Some(&s.id), json!({"app":"mail"}), NOW)
            .unwrap();
        let view = service.run_now(&s.id, NOW).unwrap();
        assert_eq!(view.start_app.as_deref(), Some("mail"));
        finish(&service, NOW + 100);
        apps.store.delete("mail").unwrap();
        store.app_deleted("mail").unwrap();
        assert_eq!(
            service.run_now(&s.id, NOW).unwrap_err().code,
            "schedule_app"
        );
        assert_eq!(service.tick(NOW + HOUR).unwrap(), Wake::default());
        assert_eq!(
            service.schedule(&s.id).unwrap().disabled_reason,
            Some(Disabled::AppDeleted)
        );
    }
}
