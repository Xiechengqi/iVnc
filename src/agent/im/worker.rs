use super::super::service::Published;
use super::*;
use tokio::time::Instant;

struct Worker {
    service: Weak<ServiceInner>,
    generation: u64,
    platform: &'static str,
    epoch: u64,
    started: Instant,
}

pub(super) fn spawn(
    service: &AgentService,
    generation: u64,
    platform: &'static str,
    bot: impl Platform,
) -> JoinHandle<()> {
    let ctx = Worker {
        service: Arc::downgrade(&service.inner),
        generation,
        platform,
        epoch: timestamp(),
        started: Instant::now(),
    };
    tokio::spawn(async move {
        let _ = bot.start().await;
        loop {
            let Some(inner) = ctx.service.upgrade() else {
                return;
            };
            let views = inner.views.subscribe();
            let schedules = inner.store.schedule_changes.subscribe();
            let wake = inner.im.wake.subscribe();
            drop(inner);
            let (send, outgoing) = watch::channel(());
            // A slow send must never stall stop, or reset a long poll.
            let result = tokio::select! {
                r=ctx.poll(&bot)=>r,
                r=ctx.events(bot.capabilities(),views,schedules,wake,send)=>r,
                r=ctx.sender(&bot,outgoing)=>r,
            };
            if result.is_ok() {
                break;
            }
            log::warn!("Cannot update chat storage");
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    })
}

#[derive(Default)]
struct Backoff {
    since: Option<u64>,
    delay: u64,
}

impl Backoff {
    fn failed(&mut self, err: Failure, now: u64) -> (u64, Option<State>) {
        match err {
            Failure::Invalid => (0, Some(State::TokenInvalid)),
            Failure::InUse => (60_000, Some(State::InUse)),
            Failure::Rate(seconds) => (seconds.saturating_mul(1000), None),
            Failure::Throttled => (90_000, None),
            Failure::Expired => (HOUR, Some(State::Expired)),
            _ => {
                let elapsed = now.saturating_sub(*self.since.get_or_insert(now));
                self.delay = (self.delay * 2).clamp(2000, 60_000);
                (self.delay, (elapsed >= 60_000).then_some(State::Offline))
            }
        }
    }
}

impl Worker {
    fn now(&self) -> u64 {
        // Wall time advances over system suspend. Keep retry deadlines
        // monotonic across a backwards clock adjustment.
        timestamp().max(self.epoch + self.started.elapsed().as_millis() as u64)
    }

    // A blocking job queued before unlink must not recreate the deleted link
    // or apply a previous account's messages to its successor.
    async fn access<T: Send + 'static>(
        &self,
        work: impl FnOnce(&AgentService, &mut Link) -> Result<T, ApiError> + Send + 'static,
    ) -> Result<T, ApiError> {
        let inner = self.service.upgrade().ok_or_else(missing)?;
        let generation = self.generation;
        let platform = self.platform;
        tokio::task::spawn_blocking(move || {
            let service = AgentService { inner };
            let hub = &service.inner.im;
            let slot = hub.platform(platform).slot.lock().unwrap();
            if slot.generation != generation {
                return Err(missing());
            }
            let mut link = service.inner.store.im_link(platform)?.ok_or_else(missing)?;
            let visible = |service: &AgentService, l: &Link| {
                (
                    l.state,
                    l.last_message,
                    l.account.is_some(),
                    l.pairing.is_some(),
                    l.next_send,
                    l.wechat.clone(),
                    service.inner.store.im_waiting(platform).unwrap_or(0),
                )
            };
            let before = visible(&service, &link);
            let result = work(&service, &mut link)?;
            if before != visible(&service, &link) {
                hub.changes.send_replace(());
            }
            Ok(result)
        })
        .await
        .map_err(|_| io_error())?
    }

    async fn poll(&self, bot: &impl Platform) -> Result<(), ApiError> {
        let mut position = self.access(|_, l| Ok(l.position.clone())).await?;
        let cap = bot.capabilities();
        let mut backoff = Backoff::default();
        let mut empty_position_save = 0;
        loop {
            let result = bot.receive(&position).await;
            let now = self.now();
            match result {
                Ok(batch) => {
                    let messages = !batch.items.is_empty();
                    let changed = position != batch.position || messages;
                    position.clone_from(&batch.position);
                    backoff = Backoff::default();
                    let save_empty = !messages && now >= empty_position_save;
                    self.access(move |s, l| {
                        let online = if l.account.is_some() {
                            State::Ok
                        } else {
                            State::Pairing
                        };
                        if (changed && (messages || save_empty)) || l.state != online {
                            l.receive(&s.inner.store, batch, cap, now)?;
                            s.inner.im.wake.send_replace(());
                        }
                        Ok(())
                    })
                    .await?;
                    if save_empty {
                        empty_position_save = now + HOUR;
                    }
                }
                Err(err) => {
                    let (delay, state) = backoff.failed(err, now);
                    if let Some(state) = state {
                        self.access(move |s, l| {
                            if l.state != state {
                                l.state = state;
                                l.refresh_wechat_can_send(cap, now);
                                s.inner.store.im_save(l, Changes::default(), now)?;
                            }
                            Ok(())
                        })
                        .await?;
                    }
                    if err == Failure::Invalid {
                        return Ok(());
                    }
                    // Count the wait from the response, including time spent saving state.
                    let remaining = now.saturating_add(delay).saturating_sub(self.now());
                    tokio::time::sleep(Duration::from_millis(remaining)).await;
                }
            }
        }
    }

    async fn events(
        &self,
        cap: Capabilities,
        mut views: watch::Receiver<Published>,
        mut schedules: watch::Receiver<()>,
        mut wake: watch::Receiver<()>,
        send: watch::Sender<()>,
    ) -> Result<(), ApiError> {
        let key = |p: &Published| {
            p.as_ref()
                .map(|(v, _)| (v.id, v.state, v.reason, v.tidying, v.answered.len()))
        };
        let mut scan = true;
        loop {
            let before = key(&views.borrow_and_update());
            schedules.borrow_and_update();
            wake.borrow_and_update();
            let now = self.now();
            let expires = self
                .access(move |s, l| {
                    if l.account.is_some() {
                        l.reconcile(s, cap, now, scan)?;
                        l.drain(s, cap, now)?;
                    } else if l.pairing.as_ref().is_some_and(|pair| pair.expires <= now) {
                        l.pairing = None;
                        s.inner.store.im_save(l, Changes::default(), now)?;
                    }
                    Ok(l.pairing.as_ref().map(|pair| pair.expires))
                })
                .await?;
            send.send_replace(());
            tokio::select! {
                r = views.wait_for(|v| key(v) != before) => {
                    let Ok(after) = r else { return Ok(()) };
                    scan = key(&after).is_none_or(|(id, state, ..)| {
                        before.is_none_or(|v| id != v.0)
                            || matches!(state, TaskState::Done | TaskState::Stopped)
                    });
                }
                r = schedules.changed() => {
                    if r.is_err() { return Ok(()) }
                    scan = true;
                }
                r = wake.changed() => {
                    if r.is_err() { return Ok(()) }
                    scan = true;
                }
                _ = self.wait(expires) => scan = false,
            }
        }
    }

    async fn wait(&self, at: Option<u64>) {
        if let Some(at) = at {
            tokio::time::sleep(Duration::from_millis(at.saturating_sub(self.now()))).await;
        } else {
            std::future::pending::<()>().await;
        }
    }

    async fn sender(
        &self,
        bot: &impl Platform,
        mut outgoing: watch::Receiver<()>,
    ) -> Result<(), ApiError> {
        let cap = bot.capabilities();
        let mut backoff = Backoff::default();
        // Zero means that no typing indication is active. Otherwise this is
        // both the next renewal time and proof that a final status is owed.
        let mut typing = 0;
        loop {
            outgoing.borrow_and_update();
            let now = self.now();
            let (to, plan) = self
                .access(move |s, l| {
                    let Some(account) = &l.account else {
                        return Ok((Destination::default(), Plan::Wait(None)));
                    };
                    let to = Destination {
                        account: account.id.clone(),
                        context: l.wechat.context_token.clone(),
                        client_prefix: l.wechat.client_prefix.clone(),
                    };
                    Ok((to, l.plan(s, cap, now, typing)?))
                })
                .await?;
            let result = match &plan {
                Plan::Wait(at) => {
                    tokio::select! {
                        _ = self.wait(*at) => {}
                        r = outgoing.changed() => if r.is_err() { return Ok(()) }
                    }
                    continue;
                }
                Plan::Typing(active) => {
                    if *active {
                        typing = now + cap.typing_interval;
                    } else {
                        typing = 0;
                    }
                    bot.typing(&to, *active).await.map(|_| Vec::new())
                }
                Plan::Progress {
                    task,
                    edit,
                    text,
                    buttons,
                    kind,
                    ..
                } => {
                    let client = to.client_id(&format!("progress-{task}-{}", kind.as_str()));
                    if let Some(id) = edit {
                        bot.edit(&to, id, text, buttons)
                            .await
                            .map(|_| vec![id.clone()])
                    } else {
                        bot.text(&to, &client, &[Span::plain(text)], buttons, true)
                            .await
                            .map(|id| vec![id])
                    }
                }
                Plan::Close(id, text) => bot.edit(&to, id, text, &[]).await.map(|_| Vec::new()),
                Plan::WindowNotice(text, client) => bot
                    .text(&to, &to.client_id(client), &[Span::plain(text)], &[], false)
                    .await
                    .map(|id| vec![id]),
                Plan::Send(item, photos) => {
                    let client = to.client_id(&format!("out-{}-{}", item.id, item.next));
                    match &item.parts[item.next] {
                        Part::Text(spans, buttons) => bot
                            .text(&to, &client, spans, buttons, false)
                            .await
                            .map(|id| vec![id]),
                        Part::Screen | Part::Pictures(_) if photos.is_empty() => {
                            Err(Failure::Rejected)
                        }
                        Part::Screen | Part::Pictures(_) => {
                            bot.pictures(&to, &client, photos).await
                        }
                        Part::Callback(query, text) => {
                            bot.callback(query, text).await.map(|_| Vec::new())
                        }
                        Part::Commands => bot.commands().await.map(|_| Vec::new()),
                    }
                }
            };
            let now = self.now();
            let invalid =
                matches!(result, Err(Failure::Invalid)) && !matches!(plan, Plan::Typing(_));
            let typing_failure = matches!(plan, Plan::Typing(_)) && result.is_err();
            let (delay, state) = if typing_failure {
                (0, None)
            } else {
                match result {
                    Err(Failure::Rejected | Failure::Unconfirmed | Failure::Markup) => (0, None),
                    Err(err) => backoff.failed(err, now),
                    Ok(_) => {
                        backoff = Backoff::default();
                        (0, None)
                    }
                }
            };
            self.access(move |s, l| {
                if !typing_failure {
                    if let Some(state) = state {
                        l.state = state;
                    } else if result.is_ok() && l.state == State::Offline {
                        l.state = State::Ok;
                        s.inner.store.im_save(l, Changes::default(), now)?;
                    }
                    if delay > 0 {
                        // The platform may have received the send before the connection failed.
                        l.next_send = now.saturating_add(delay.max(cap.spacing));
                    }
                }
                l.sent(&s.inner.store, plan, result, now, cap)
            })
            .await?;
            if invalid {
                return Ok(());
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProgressKind {
    Card,
    Started,
    Still,
}

impl ProgressKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Card => "card",
            Self::Started => "start",
            Self::Still => "still",
        }
    }
}

enum Plan {
    Wait(Option<u64>),
    Typing(bool),
    Progress {
        task: u64,
        edit: Option<String>,
        text: String,
        buttons: Vec<Button>,
        zh: bool,
        kind: ProgressKind,
    },
    Close(String, String),
    WindowNotice(String, String),
    Send(Outgoing, Vec<Photo>),
}

fn photos(service: &AgentService, item: &Outgoing) -> Vec<Photo> {
    let store = &service.inner.store;
    match &item.parts[item.next] {
        Part::Screen => service
            .im_task()
            .filter(|v| v.id == item.task)
            .and_then(|v| v.picture)
            .map(|p| Photo {
                jpeg: p.jpeg.to_vec(),
                caption: String::new(),
            })
            .into_iter()
            .collect(),
        Part::Pictures(numbers) => {
            let Some(record) = store.answer(item.task) else {
                return Vec::new();
            };
            let v = record.view;
            numbers
                .iter()
                .filter_map(|n| {
                    let pic = v.pictures.iter().find(|p| p.number == *n)?;
                    let mut caption = item.picture_labels.get(n).cloned().unwrap_or_default();
                    caption.push_str(&pic.caption);
                    if let Some(url) = answer::picture_address(&v, *n) {
                        caption.push('\n');
                        caption.push_str(&url);
                    }
                    Some(Photo {
                        jpeg: store.picture(item.task, *n)?,
                        caption,
                    })
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

impl Link {
    fn window_left(&self, cap: Capabilities, now: u64) -> usize {
        if cap.messages_per_window == 0 {
            return usize::MAX;
        }
        if !cap.any_time
            && self
                .last_message
                .is_none_or(|t| now.saturating_sub(t) >= 24 * HOUR)
        {
            return 0;
        }
        if self.wechat.rate_blocked {
            return 0;
        }
        cap.messages_per_window
            .saturating_sub(self.wechat.window_used as usize)
    }

    fn window_close(&self, cap: Capabilities, now: u64) -> Option<u64> {
        if cap.messages_per_window == 0 || cap.any_time {
            return None;
        }
        self.last_message
            .map(|at| at.saturating_add(24 * HOUR))
            .filter(|at| *at > now)
    }

    fn plan(
        &mut self,
        s: &AgentService,
        cap: Capabilities,
        now: u64,
        typing: u64,
    ) -> Result<Plan, ApiError> {
        if self.refresh_wechat_can_send(cap, now) {
            s.inner.store.im_save(self, Changes::default(), now)?;
        }
        if self.state == State::Expired {
            return Ok(Plan::Wait(None));
        }
        let view = s.im_task();
        let running = view
            .as_ref()
            .filter(|v| v.state == TaskState::Running && !v.tidying && self.owns(v, now));
        if typing != 0 && running.is_none() {
            return Ok(Plan::Typing(false));
        }
        let left = self.window_left(cap, now);
        if left == 0 {
            return Ok(Plan::Wait(None));
        }
        if self.next_send > now {
            return Ok(Plan::Wait(Some(self.next_send)));
        }
        if cap.update {
            if let Some(old) = &self.progress {
                let paused = view.as_ref().filter(|v| {
                    v.id == old.task && v.state == TaskState::Paused && self.owns(v, now)
                });
                if let Some(v) = paused {
                    // Keep the same card across questions, takeovers and resumes.
                    let text = closed(Some(v), old.zh);
                    if old.digest != digest(&text) {
                        return Ok(Plan::Progress {
                            task: old.task,
                            edit: Some(old.message.clone()),
                            text,
                            buttons: Vec::new(),
                            zh: old.zh,
                            kind: ProgressKind::Card,
                        });
                    }
                } else if running.is_none_or(|v| v.id != old.task) {
                    let previous = s.history(Some(old.task))?.pop();
                    return Ok(Plan::Close(
                        old.message.clone(),
                        closed(previous.as_ref(), old.zh),
                    ));
                }
            }
        }
        if let Some(item) = s.inner.store.im_outgoing(&self.platform)? {
            if item.retry > now {
                return Ok(Plan::Wait(Some(item.retry)));
            }
            if cap.messages_per_window > 0 {
                let waiting = s.inner.store.im_waiting(&self.platform)?;
                if left == 1 && waiting > 1 && !self.wechat.window_notice {
                    let client = if self.wechat.window_client.is_empty() {
                        format!("window-{}", item.id)
                    } else {
                        format!("window-{}", self.wechat.window_client)
                    };
                    return Ok(Plan::WindowNotice(
                        tr(
                            self.zh,
                            "还有内容没发完，回复“继续”接着收。",
                            "More to come. Reply “continue” to get the rest.",
                        )
                        .into(),
                        client,
                    ));
                }
            }
            let photos = photos(s, &item);
            return Ok(Plan::Send(item, photos));
        }
        let Some(v) = running else {
            let close = (cap.messages_per_window > 0 && platform_can_send(self, cap, now))
                .then(|| self.window_close(cap, now))
                .flatten();
            return Ok(Plan::Wait(close));
        };
        let zh = chinese(&v.request);
        let mut wake = (typing > now).then_some(typing);
        let mut remember = |at: u64| {
            if at > now {
                wake = Some(wake.map_or(at, |old| old.min(at)));
            }
        };
        if cap.update {
            let text = progress(v);
            let edit = self.progress.as_ref().map(|p| p.message.clone());
            let due = self.progress.as_ref().map_or(0, |p| p.edited + 3000);
            if self.progress_failed != Some(v.id)
                && now >= due
                && self
                    .progress
                    .as_ref()
                    .is_none_or(|p| p.digest != digest(&text))
            {
                return Ok(Plan::Progress {
                    task: v.id,
                    edit,
                    text,
                    buttons: if cap.buttons {
                        buttons(v.id, false, zh)
                    } else {
                        Vec::new()
                    },
                    zh,
                    kind: ProgressKind::Card,
                });
            }
            remember(due);
        } else {
            let notices = self.run_notices(v.id);
            if !notices.paused && left >= 4 {
                let ten = v.started_at.saturating_add(10_000);
                let five = v.started_at.saturating_add(5 * 60_000);
                if !notices.ten_seconds {
                    if now >= ten {
                        return Ok(Plan::Progress {
                            task: v.id,
                            edit: None,
                            text: progress_start(v),
                            buttons: Vec::new(),
                            zh,
                            kind: ProgressKind::Started,
                        });
                    }
                    remember(ten);
                } else if !notices.five_minutes {
                    if now >= five {
                        return Ok(Plan::Progress {
                            task: v.id,
                            edit: None,
                            text: progress_still(v),
                            buttons: Vec::new(),
                            zh,
                            kind: ProgressKind::Still,
                        });
                    }
                    remember(five);
                }
            }
        }
        if typing <= now {
            return Ok(Plan::Typing(true));
        }
        Ok(Plan::Wait(wake.or(Some(typing))))
    }

    fn sent(
        &mut self,
        store: &AgentStore,
        plan: Plan,
        result: Result<Vec<String>, Failure>,
        now: u64,
        cap: Capabilities,
    ) -> Result<(), ApiError> {
        let permanent = matches!(result, Err(Failure::Rejected | Failure::Markup));
        let unconfirmed = matches!(result, Err(Failure::Unconfirmed));
        let accepted = result.is_ok() || unconfirmed;
        let counts_window = cap.messages_per_window > 0
            && match &plan {
                Plan::Progress { edit, .. } => {
                    edit.is_none() && (unconfirmed || matches!(&result, Ok(ids) if !ids.is_empty()))
                }
                Plan::WindowNotice(..) | Plan::Send(..) => {
                    unconfirmed || matches!(&result, Ok(ids) if !ids.is_empty())
                }
                _ => false,
            };
        if counts_window {
            self.wechat.window_used = self.wechat.window_used.saturating_add(1);
            self.wechat.unconfirmed = unconfirmed;
            if cap.spacing > 0 {
                self.next_send = self.next_send.max(now.saturating_add(cap.spacing));
            }
        }
        let outcome = match plan {
            Plan::Send(mut item, photos) => {
                let final_part = item.next + 1 == item.parts.len();
                let mut final_message = None;
                let media_missing = match &item.parts[item.next] {
                    Part::Screen => photos.is_empty(),
                    Part::Pictures(numbers) => photos.len() < numbers.len(),
                    _ => false,
                };
                let media_part = matches!(item.parts[item.next], Part::Screen | Part::Pictures(_));
                let mut advance = false;
                match result {
                    Ok(ids) => {
                        if final_part {
                            final_message = ids.last().cloned();
                        }
                        item.messages.extend(ids);
                        item.failed |= media_missing;
                        item.media_failed |= media_missing;
                        self.wechat.rate_retries = None;
                        advance = true;
                    }
                    Err(Failure::Unconfirmed) => {
                        item.unconfirmed = true;
                        advance = true;
                    }
                    Err(Failure::Throttled) if cap.messages_per_window > 0 => {
                        let count = match self.wechat.rate_retries {
                            Some((id, count)) if id == item.id => count + 1,
                            _ => 1,
                        };
                        if count >= 3 {
                            self.wechat.rate_blocked = true;
                            self.wechat.rate_retries = None;
                            item.retry = 0;
                        } else {
                            self.wechat.rate_retries = Some((item.id, count));
                            item.retry = self.next_send.max(now.saturating_add(90_000));
                        }
                    }
                    Err(_) if permanent => {
                        item.failed = true;
                        item.media_failed |= media_part || media_missing;
                        advance = true;
                    }
                    Err(_) => item.retry = self.next_send,
                }
                if advance {
                    // A later photo may be offline for days. Retain no
                    // already delivered text in the remaining payload.
                    item.parts[item.next] = Part::Text(Vec::new(), Vec::new());
                    item.next += 1;
                    if item.next == item.parts.len() {
                        item.state = if item.failed {
                            Delivery::GivenUp
                        } else if item.unconfirmed {
                            Delivery::Unconfirmed
                        } else {
                            Delivery::Sent
                        };
                        if let Some(revision) = item.prompt {
                            if self
                                .pause
                                .is_some_and(|(id, _, rev)| id == item.task && rev == revision)
                                && item.state != Delivery::GivenUp
                            {
                                self.prompt = Some((item.task, final_message, now));
                            }
                        }
                    }
                }
                let mut enqueue = Vec::new();
                if item.state != Delivery::Waiting {
                    let explain = item.state == Delivery::GivenUp && item.media_failed;
                    item.parts.clear();
                    if explain {
                        enqueue.push(notice(
                            tr(
                                self.zh,
                                "图片没能发出，可以在 iVnc 里看",
                                "A picture could not be sent. Open iVnc to see it.",
                            ),
                            cap.max_length,
                        ));
                    }
                }
                store.im_save(
                    self,
                    Changes {
                        delivery: Some(&item),
                        enqueue,
                        ..Default::default()
                    },
                    now,
                )
            }
            Plan::WindowNotice(..) => {
                if accepted || permanent {
                    self.wechat.window_notice = true;
                }
                store.im_save(self, Changes::default(), now)
            }
            Plan::Progress {
                task,
                text,
                zh,
                kind,
                ..
            } => {
                if accepted {
                    match kind {
                        ProgressKind::Card => {
                            if let Ok(ids) = &result {
                                if let Some(message) = ids.first() {
                                    self.progress = Some(Progress {
                                        task,
                                        message: message.clone(),
                                        zh,
                                        edited: now,
                                        digest: digest(&text),
                                    });
                                }
                            }
                        }
                        ProgressKind::Started | ProgressKind::Still => {
                            let mut notice = self.run_notices(task);
                            if kind == ProgressKind::Started {
                                notice.ten_seconds = true;
                            } else {
                                notice.five_minutes = true;
                            }
                            self.wechat.notices = Some(notice);
                        }
                    }
                } else if permanent {
                    match kind {
                        ProgressKind::Card => {
                            self.progress = None;
                            self.progress_failed = Some(task);
                        }
                        ProgressKind::Started | ProgressKind::Still => {
                            let mut notice = self.run_notices(task);
                            if kind == ProgressKind::Started {
                                notice.ten_seconds = true;
                            } else {
                                notice.five_minutes = true;
                            }
                            self.wechat.notices = Some(notice);
                        }
                    }
                }
                store.im_save(self, Changes::default(), now)
            }
            Plan::Close(..) if result.is_ok() || permanent => {
                self.progress = None;
                store.im_save(self, Changes::default(), now)
            }
            Plan::Typing(_) | Plan::Wait(_) => Ok(()),
            _ if result.is_err() => store.im_save(self, Changes::default(), now),
            _ => Ok(()),
        };
        if outcome.is_ok() && self.refresh_wechat_can_send(cap, now) {
            store.im_save(self, Changes::default(), now)?;
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::store::AgentStore;

    #[tokio::test(start_paused = true)]
    async fn a_failed_send_keeps_the_platform_spacing_and_the_outbox_retry_in_sync() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let unavailable = axum::Router::new().fallback(|| async {
                (
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    axum::Json(json!({})),
                )
            });
            axum::serve(listener, unavailable).await.unwrap();
        });
        let store = Arc::new(AgentStore::in_memory());
        let service = AgentService::with_connector(
            store.clone(),
            None,
            Arc::new(|_| Arc::new(|| Box::pin(std::future::pending()))),
        );
        let hub = &service.inner.im;
        hub.telegram_api.set(url.clone()).unwrap();
        hub.wechat_api.set(url).unwrap();
        for (platform, delay) in [(NAME, 2000), (WECHAT, 3000)] {
            // Keep the worker on the paused monotonic clock.
            let epoch = timestamp() + 60_000;
            let link = Link {
                platform: platform.into(),
                state: State::Ok,
                account: Some(Account {
                    id: "42".into(),
                    name: String::new(),
                    language: None,
                }),
                last_message: Some(epoch),
                ..Default::default()
            };
            store
                .im_save(
                    &link,
                    Changes {
                        enqueue: vec![notice("test", 4000)],
                        ..Default::default()
                    },
                    epoch,
                )
                .unwrap();
            let worker = Worker {
                service: Arc::downgrade(&service.inner),
                generation: 0,
                platform,
                epoch,
                started: Instant::now(),
            };
            let (_send, outgoing) = watch::channel(());
            let run = async {
                if platform == NAME {
                    worker
                        .sender(&Telegram::new(hub, "token", "").unwrap(), outgoing)
                        .await
                } else {
                    worker
                        .sender(&Wechat::new(hub, &link).unwrap(), outgoing)
                        .await
                }
            };
            tokio::select! {
                result = run => panic!("sender exited: {result:?}"),
                _ = async {
                    let started = std::time::Instant::now();
                    while store.im_outgoing(platform).unwrap().unwrap().retry == 0 {
                        assert!(started.elapsed() < Duration::from_secs(8), "{platform} did not schedule a retry");
                        tokio::task::yield_now().await;
                    }
                } => {}
            }
            assert_eq!(
                store.im_link(platform).unwrap().unwrap().next_send,
                epoch + delay
            );
            assert_eq!(
                store.im_outgoing(platform).unwrap().unwrap().retry,
                epoch + delay
            );
        }
        server.abort();
    }

    #[test]
    fn network_backoff_offline_and_platform_limits() {
        let mut state = Backoff::default();
        for (i, delay) in [2000, 4000, 8000, 16000, 32000, 60000, 60000]
            .into_iter()
            .enumerate()
        {
            let at = 1000 + 10000 * i as u64;
            let (wait, offline) = state.failed(Failure::Network, at);
            assert_eq!(wait, delay);
            assert_eq!(offline, (i == 6).then_some(State::Offline));
        }
        assert_eq!(state.failed(Failure::Rate(8), 0), (8000, None));
        assert_eq!(
            state.failed(Failure::InUse, 0),
            (60_000, Some(State::InUse))
        );
        assert_eq!(Backoff::default().failed(Failure::Network, 0), (2000, None));
    }

    #[tokio::test]
    async fn crash_after_first_part_failed_second_and_restart_sends_only_the_remainder() {
        let dir = tempfile::tempdir().unwrap();
        let open = || Arc::new(AgentStore::open_at(dir.path()).unwrap());
        let now = HOUR;
        let mut link = Link {
            platform: NAME.into(),
            ..Default::default()
        };
        let store = open();
        let out = Outgoing {
            parts: answer::plain("part1part2", Vec::new(), 5),
            task: 22,
            conversation: Some(17),
            ..Default::default()
        };
        store
            .im_save(
                &link,
                Changes {
                    enqueue: vec![out],
                    ..Default::default()
                },
                now,
            )
            .unwrap();
        let read = || Plan::Send(store.im_outgoing(NAME).unwrap().unwrap(), vec![]);
        let cap = Capabilities {
            update: true,
            buttons: true,
            max_length: 4096,
            any_time: true,
            links_inside_text: true,
            albums: true,
            spacing: 0,
            messages_per_window: 0,
            ordered_ids: true,
            typing_interval: 4000,
        };
        link.sent(&store, read(), Ok(vec!["101".into()]), now, cap)
            .unwrap();
        link.next_send = now + 9000;
        link.sent(&store, read(), Err(Failure::Rate(9)), now, cap)
            .unwrap();
        drop(store);
        let store = open();
        let mut link = store.im_link(NAME).unwrap().unwrap();
        let service = AgentService::with_connector(
            store.clone(),
            None,
            Arc::new(|_| Arc::new(|| Box::pin(std::future::pending()))),
        );
        assert!(matches!(
            link.plan(&service, cap, now + 8999, 0).unwrap(),
            Plan::Wait(Some(_))
        ));
        let plan = link.plan(&service, cap, now + 9000, 0).unwrap();
        let Plan::Send(ref item, _) = plan else {
            panic!()
        };
        assert_eq!(item.next, 1);
        assert_eq!(item.messages, ["101"]);
        assert!(matches!(&item.parts[item.next], Part::Text(s,_) if s[0].text=="part2"));
        link.sent(&store, plan, Ok(vec!["102".into()]), now + 9000, cap)
            .unwrap();
        assert!(store.im_outgoing(NAME).unwrap().is_none());
        for id in ["101", "102"] {
            assert_eq!(store.im_reply(NAME, id, now + 10000).unwrap(), Some(17));
            assert_eq!(
                store.im_reply(NAME, id, now + 31 * 24 * HOUR).unwrap(),
                None
            );
        }
    }
    #[test]
    fn an_unconfirmed_question_still_accepts_the_next_answer_without_a_message_id() {
        let store = AgentStore::in_memory();
        let now = HOUR;
        let mut link = Link {
            platform: NAME.into(),
            pause: Some((22, None, 7)),
            ..Default::default()
        };
        let out = Outgoing {
            parts: answer::plain("question?", Vec::new(), 100),
            task: 22,
            conversation: Some(17),
            prompt: Some(7),
            ..Default::default()
        };
        store
            .im_save(
                &link,
                Changes {
                    enqueue: vec![out],
                    ..Default::default()
                },
                now,
            )
            .unwrap();
        let cap = Capabilities {
            update: false,
            buttons: false,
            max_length: 4000,
            any_time: false,
            links_inside_text: false,
            albums: false,
            spacing: 3000,
            messages_per_window: 10,
            ordered_ids: false,
            typing_interval: 5000,
        };
        let plan = Plan::Send(store.im_outgoing(NAME).unwrap().unwrap(), vec![]);
        link.sent(&store, plan, Err(Failure::Unconfirmed), now, cap)
            .unwrap();
        assert_eq!(link.prompt, Some((22, None, now)));
    }

    #[test]
    fn an_unlimited_platform_does_not_refresh_wechat_can_send() {
        let store = Arc::new(AgentStore::in_memory());
        let service = AgentService::with_connector(
            store,
            None,
            Arc::new(|_| Arc::new(|| Box::pin(std::future::pending()))),
        );
        let now = timestamp();
        let mut link = Link {
            platform: NAME.into(),
            account: Some(Account {
                id: "42".into(),
                name: String::new(),
                language: None,
            }),
            state: State::Ok,
            last_message: Some(now.saturating_sub(25 * HOUR)),
            ..Default::default()
        };
        link.wechat.can_send = true;
        let cap = Capabilities {
            update: true,
            buttons: true,
            max_length: 4096,
            any_time: true,
            links_inside_text: true,
            albums: true,
            spacing: 0,
            messages_per_window: 0,
            ordered_ids: true,
            typing_interval: 4000,
        };
        let _ = link.plan(&service, cap, now, 0).unwrap();
        assert!(link.wechat.can_send);
    }
}
