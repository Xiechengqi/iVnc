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
            let slot = hub.slot.lock().unwrap();
            if slot.generation != generation {
                return Err(missing());
            }
            let mut link = service.inner.store.im_link(platform)?.ok_or_else(missing)?;
            let visible = |l: &Link| {
                (
                    l.state,
                    l.last_message,
                    l.account.is_some(),
                    l.pairing.is_some(),
                )
            };
            let before = visible(&link);
            let result = work(&service, &mut link)?;
            if before != visible(&link) {
                hub.changes.send_replace(());
            }
            Ok(result)
        })
        .await
        .map_err(|_| io_error())?
    }

    async fn poll(&self, bot: &impl Platform) -> Result<(), ApiError> {
        let mut offset = self.access(|_, l| Ok(l.offset)).await?;
        let cap = bot.capabilities();
        let mut backoff = Backoff::default();
        loop {
            let result = bot.receive(offset).await;
            let now = self.now();
            match result {
                Ok(batch) => {
                    let changed = offset != batch.offset || !batch.items.is_empty();
                    offset = batch.offset;
                    backoff = Backoff::default();
                    self.access(move |s, l| {
                        let online = if l.account.is_some() {
                            State::Ok
                        } else {
                            State::Pairing
                        };
                        if changed || l.state != online {
                            l.state = online;
                            l.receive(&s.inner.store, batch, cap, now)?;
                            s.inner.im.wake.send_replace(());
                        }
                        Ok(())
                    })
                    .await?;
                }
                Err(err) => {
                    let (delay, state) = backoff.failed(err, now);
                    if let Some(state) = state {
                        self.access(move |s, l| {
                            if l.state != state {
                                l.state = state;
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
                .map(|(v, _)| (v.id, v.state, v.reason, v.tidying))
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
                    scan = key(&after).is_none_or(|(id, state, _, _)| {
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
        let mut typing = 0;
        loop {
            outgoing.borrow_and_update();
            let now = self.now();
            let (chat, plan) = self
                .access(move |s, l| {
                    let Some(account) = &l.account else {
                        return Ok((0, Plan::Wait(None)));
                    };
                    Ok((account.id, l.plan(s, cap, now, typing)?))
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
                Plan::Typing => {
                    typing = now + 4000;
                    bot.typing(chat).await.map(|_| Vec::new())
                }
                Plan::Progress {
                    edit,
                    text,
                    buttons,
                    ..
                } => {
                    if let Some(id) = edit {
                        bot.edit(chat, *id, text, buttons).await.map(|_| vec![*id])
                    } else {
                        bot.text(chat, &[Span::plain(text)], buttons, true)
                            .await
                            .map(|id| vec![id])
                    }
                }
                Plan::Close(id, text) => bot.edit(chat, *id, text, &[]).await.map(|_| Vec::new()),
                Plan::Send(item, photos) => match &item.parts[item.next] {
                    Part::Text(spans, buttons) => bot
                        .text(chat, spans, buttons, false)
                        .await
                        .map(|id| vec![id]),
                    Part::Screen | Part::Pictures(_) if photos.is_empty() => Err(Failure::Rejected),
                    Part::Screen | Part::Pictures(_) => bot.pictures(chat, photos).await,
                    Part::Callback(query, text) => {
                        bot.callback(query, text).await.map(|_| Vec::new())
                    }
                    Part::Commands => bot.commands().await.map(|_| Vec::new()),
                },
            };
            let now = self.now();
            let invalid = matches!(result, Err(Failure::Invalid));
            let (delay, state) = match result {
                Err(Failure::Rejected | Failure::Unconfirmed | Failure::Markup) => (0, None),
                Err(err) => backoff.failed(err, now),
                Ok(_) => {
                    backoff = Backoff::default();
                    (0, None)
                }
            };
            self.access(move |s, l| {
                if let Some(state) = state {
                    l.state = state;
                } else if result.is_ok() && l.state == State::Offline {
                    l.state = State::Ok;
                    s.inner.store.im_save(l, Changes::default(), now)?;
                }
                if delay > 0 {
                    l.next_send = now.saturating_add(delay);
                }
                l.sent(&s.inner.store, plan, result, now)
            })
            .await?;
            if invalid {
                return Ok(());
            }
        }
    }
}

enum Plan {
    Wait(Option<u64>),
    Typing,
    Progress {
        task: u64,
        edit: Option<i64>,
        text: String,
        buttons: Vec<Button>,
        zh: bool,
    },
    Close(i64, String),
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
                    let mut caption = pic.caption.clone();
                    if let Some(url) = v
                        .links
                        .pictures
                        .get(n)
                        .or_else(|| pic.page.as_ref().and_then(|title| v.links.pages.get(title)))
                        .and_then(|url| super::super::sources::copied_address(url))
                    {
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
    fn plan(
        &self,
        s: &AgentService,
        cap: Capabilities,
        now: u64,
        typing: u64,
    ) -> Result<Plan, ApiError> {
        if !cap.any_time
            && self
                .last_message
                .is_none_or(|t| now.saturating_sub(t) >= 24 * HOUR)
        {
            return Ok(Plan::Wait(None));
        }
        if self.next_send > now {
            return Ok(Plan::Wait(Some(self.next_send)));
        }
        let view = s.im_task();
        let running = view
            .as_ref()
            .filter(|v| v.state == TaskState::Running && !v.tidying && self.owns(v, now));
        if let Some(old) = &self.progress {
            let paused = view
                .as_ref()
                .filter(|v| v.id == old.task && v.state == TaskState::Paused && self.owns(v, now));
            if let Some(v) = paused {
                // Keep the same card across questions, takeovers and resumes.
                let text = closed(Some(v), old.zh);
                if old.digest != digest(&text) {
                    return Ok(Plan::Progress {
                        task: old.task,
                        edit: Some(old.message),
                        text,
                        buttons: Vec::new(),
                        zh: old.zh,
                    });
                }
            } else if running.is_none_or(|v| v.id != old.task) {
                let previous = s.history(Some(old.task))?.pop();
                return Ok(Plan::Close(old.message, closed(previous.as_ref(), old.zh)));
            }
        }
        if let Some(item) = s.inner.store.im_outgoing(&self.platform)? {
            if item.retry > now {
                return Ok(Plan::Wait(Some(item.retry)));
            }
            let photos = photos(s, &item);
            return Ok(Plan::Send(item, photos));
        }
        let Some(v) = running else {
            return Ok(Plan::Wait(None));
        };
        let text = progress(v);
        let zh = chinese(&v.request);
        let edit = self.progress.as_ref().map(|p| p.message);
        let due = self.progress.as_ref().map_or(0, |p| p.edited + 3000);
        if cap.update
            && self.progress_failed != Some(v.id)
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
            });
        }
        if typing <= now {
            return Ok(Plan::Typing);
        }
        Ok(Plan::Wait(Some(if due > now {
            due.min(typing)
        } else {
            typing
        })))
    }

    fn sent(
        &mut self,
        store: &AgentStore,
        plan: Plan,
        result: Result<Vec<i64>, Failure>,
        now: u64,
    ) -> Result<(), ApiError> {
        let permanent = matches!(
            result,
            Err(Failure::Rejected | Failure::Markup | Failure::Unconfirmed)
        );
        match plan {
            Plan::Send(mut item, photos) => {
                let media_missing = match &item.parts[item.next] {
                    Part::Screen => photos.is_empty(),
                    Part::Pictures(numbers) => photos.len() < numbers.len(),
                    _ => false,
                };
                let media_part = matches!(item.parts[item.next], Part::Screen | Part::Pictures(_));
                let mut advance = false;
                match result {
                    Ok(ids) => {
                        item.messages.extend(ids);
                        item.failed |= media_missing;
                        item.media_failed |= media_missing;
                        advance = true;
                    }
                    Err(Failure::Unconfirmed) => item.state = Delivery::Unconfirmed,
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
                        } else {
                            Delivery::Sent
                        };
                        if let Some(revision) = item.prompt {
                            if let Some(&message) = item.messages.last().filter(|_| {
                                self.pause
                                    .is_some_and(|(id, _, rev)| id == item.task && rev == revision)
                            }) {
                                self.prompt = Some((item.task, message, now));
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
                            4096,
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
            Plan::Progress { task, text, zh, .. } => {
                if let Ok(ids) = result {
                    if let Some(&message) = ids.first() {
                        self.progress = Some(Progress {
                            task,
                            message,
                            zh,
                            edited: now,
                            digest: digest(&text),
                        });
                    }
                } else if permanent {
                    self.progress = None;
                    self.progress_failed = Some(task);
                }
                store.im_save(self, Changes::default(), now)
            }
            Plan::Close(..) if result.is_ok() || permanent => {
                self.progress = None;
                store.im_save(self, Changes::default(), now)
            }
            _ if result.is_err() => store.im_save(self, Changes::default(), now),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::store::AgentStore;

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
        link.sent(&store, read(), Ok(vec![101]), now).unwrap();
        link.next_send = now + 9000;
        link.sent(&store, read(), Err(Failure::Rate(9)), now)
            .unwrap();
        drop(store);
        let store = open();
        let mut link = store.im_link(NAME).unwrap().unwrap();
        let service = AgentService::with_connector(
            store.clone(),
            None,
            Arc::new(|_| Arc::new(|| Box::pin(std::future::pending()))),
        );
        let cap = Capabilities {
            update: true,
            buttons: true,
            max_length: 4096,
            any_time: true,
        };
        assert!(matches!(
            link.plan(&service, cap, now + 8999, 0).unwrap(),
            Plan::Wait(Some(_))
        ));
        let plan = link.plan(&service, cap, now + 9000, 0).unwrap();
        let Plan::Send(ref item, _) = plan else {
            panic!()
        };
        assert_eq!(item.next, 1);
        assert_eq!(item.messages, [101]);
        assert!(matches!(&item.parts[item.next], Part::Text(s,_) if s[0].text=="part2"));
        link.sent(&store, plan, Ok(vec![102]), now + 9000).unwrap();
        assert!(store.im_outgoing(NAME).unwrap().is_none());
        for id in [101, 102] {
            assert_eq!(store.im_reply(NAME, id, now + 10000).unwrap(), Some(17));
            assert_eq!(
                store.im_reply(NAME, id, now + 31 * 24 * HOUR).unwrap(),
                None
            );
        }
    }
}
