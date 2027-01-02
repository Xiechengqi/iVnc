use super::super::service::Published;
use super::*;
use crate::agent::{
    images,
    task::{StepResult, TaskPicture},
};
use tokio::time::Instant;

// A long answer takes two messages and its pictures up to four.
const WINDOW_RESERVE: usize = 6;
// Reports to a chat whose messages can't be changed, from the start of the task.
const REPORTS: [u64; 4] = [30_000, 120_000, 300_000, 600_000];
const REPORT_SPACING: u64 = 20_000;
// No other message, not even stop, is read while pictures load.
const FETCH_TIME: Duration = Duration::from_secs(30);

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
                    service.inner.store.im_waiting(platform, true).unwrap_or(0),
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
                Ok(mut batch) => {
                    if !batch.files.is_empty() {
                        self.fetch(bot, &mut batch).await?;
                    }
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

    /// Loads the pictures of the bound account before the batch is saved.
    async fn fetch(&self, bot: &impl Platform, batch: &mut Batch) -> Result<(), ApiError> {
        let bound = self
            .access(|_, l| Ok(l.account.as_ref().map(|account| account.id.clone())))
            .await?;
        let deadline = Instant::now() + FETCH_TIME;
        for (index, files) in std::mem::take(&mut batch.files) {
            let (sender, incoming) = &mut batch.items[index];
            let Input::Photos {
                images, problem, ..
            } = &mut incoming.input
            else {
                continue;
            };
            if bound.as_ref() != Some(&sender.id) {
                continue;
            }
            *problem = (files.len() > PER_MESSAGE).then_some(PhotoProblem::TooMany);
            for file in files.iter().take(PER_MESSAGE) {
                let loaded = tokio::time::timeout_at(deadline, bot.photo(file)).await;
                let sent = match loaded.unwrap_or(Err(Failure::Network)) {
                    Ok(bytes) => tokio::task::spawn_blocking(move || images::parse(&bytes))
                        .await
                        .map_err(|_| io_error())?
                        .map_err(|_| PhotoProblem::Unreadable),
                    Err(Failure::Rejected) => Err(PhotoProblem::Unreadable),
                    Err(_) => Err(PhotoProblem::Failed),
                };
                match sent {
                    Ok(image) => {
                        let inner = self.service.upgrade().ok_or_else(missing)?;
                        images.push(inner.im.platform(self.platform).add_image(image));
                    }
                    Err(why) => {
                        *problem = Some(why);
                        break;
                    }
                }
            }
        }
        Ok(())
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

    // Progress gives way to every question, answer and reply.
    async fn outbox_filled(&self, cap: Capabilities, outgoing: &mut watch::Receiver<()>) {
        while outgoing.changed().await.is_ok() {
            let now = self.now();
            let filled = self
                .access(move |s, l| Ok(l.next_outgoing(&s.inner.store, cap, now)?.is_some()))
                .await;
            if filled.unwrap_or(true) {
                return;
            }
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
                    Ok((to, l.plan(s, s.im_task(), cap, now, typing)?))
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
                    photo,
                    buttons,
                    kind,
                    ..
                } => {
                    let client = to.client_id(&format!("progress-{task}-{}", kind.client()));
                    if let Some((photo, _)) = photo {
                        let give_up = self.outbox_filled(cap, &mut outgoing);
                        let id = edit.as_ref().map(|(id, _)| id.as_str());
                        bot.progress(&to, &client, id, photo, buttons, give_up)
                            .await
                            .map(|id| vec![id])
                    } else if let Some((id, pictured)) = edit {
                        bot.edit(&to, id, text, buttons, *pictured)
                            .await
                            .map(|_| vec![id.clone()])
                    } else {
                        bot.text(&to, &client, &[Span::plain(text)], buttons, true)
                            .await
                            .map(|id| vec![id])
                    }
                }
                Plan::Close((id, pictured), text) => bot
                    .edit(&to, id, text, &[], *pictured)
                    .await
                    .map(|_| Vec::new()),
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
            let (delay, state) = if typing_failure || plan.only_picture_failed(&result) {
                (0, None)
            } else {
                match result {
                    Err(
                        Failure::Rejected
                        | Failure::Unconfirmed
                        | Failure::Markup
                        | Failure::Abandoned,
                    ) => (0, None),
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

#[derive(Clone, Copy)]
enum ProgressKind {
    Card,
    // The state before it is sent, and the last step it tells about.
    Notice(RunNotices, u64),
}

impl ProgressKind {
    fn client(self) -> String {
        match self {
            Self::Card => "card".into(),
            Self::Notice(n, _) if !n.started => "start".into(),
            Self::Notice(n, _) => format!("report-{}-{}", n.base, n.reports),
        }
    }
}

enum Plan {
    Wait(Option<u64>),
    Typing(bool),
    Progress {
        task: u64,
        edit: Option<Card>,
        text: String,
        digest: [u8; 32],
        photo: Option<(Photo, [u8; 32])>,
        buttons: Vec<Button>,
        zh: bool,
        kind: ProgressKind,
    },
    Close(Card, String),
    WindowNotice(String, String),
    Send(Outgoing, Vec<Photo>),
}

// The message and whether it carries a picture.
type Card = (String, bool);

impl Plan {
    // The words follow without the picture, so the chat isn't held up.
    fn only_picture_failed<T>(&self, result: &Result<T, Failure>) -> bool {
        matches!(self, Self::Progress { photo: Some(_), .. })
            && matches!(
                result,
                Err(Failure::Rejected | Failure::Markup | Failure::Network)
            )
    }
}

impl Progress {
    fn card(&self) -> Card {
        (self.message.clone(), self.picture.shown.is_some())
    }
}

// Picture numbers start again with every process.
fn picture_digest(p: &TaskPicture) -> [u8; 32] {
    digest(&format!("{} {} {:?}", p.number, p.jpeg.len(), p.mark))
}

fn progress_photo(p: &TaskPicture, caption: &str) -> (Photo, [u8; 32]) {
    let photo = Photo {
        jpeg: screen::render(p, screen::PROGRESS),
        caption: caption.into(),
    };
    (photo, picture_digest(p))
}

// Worth a report before its time: another app, or something the AI noted.
fn important(v: &TaskView, after: u64) -> bool {
    v.steps.iter().rev().any(|s| {
        s.number > after
            && matches!(s.kind.as_str(), "switch" | "start" | "note")
            && matches!(s.result, StepResult::Ok | StepResult::Completed)
    })
}

fn photos(store: &AgentStore, view: Option<&TaskView>, item: &Outgoing) -> Vec<Photo> {
    match &item.parts[item.next] {
        Part::Screen => view
            .filter(|v| v.id == item.task)
            .and_then(|v| {
                Some(Photo {
                    jpeg: screen::render(v.picture.as_ref()?, screen::ASKED),
                    caption: screen_words(v),
                })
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

    fn next_outgoing(
        &self,
        store: &AgentStore,
        cap: Capabilities,
        now: u64,
    ) -> Result<Option<Outgoing>, ApiError> {
        store.im_outgoing(&self.platform, self.window_left(cap, now) > WINDOW_RESERVE)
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
        view: Option<TaskView>,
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
                            edit: Some(old.card()),
                            digest: digest(&text),
                            text,
                            photo: None,
                            buttons: Vec::new(),
                            zh: old.zh,
                            kind: ProgressKind::Card,
                        });
                    }
                } else if running.is_none_or(|v| v.id != old.task) {
                    let previous = s.history(Some(old.task))?.pop();
                    return Ok(Plan::Close(old.card(), closed(previous.as_ref(), old.zh)));
                }
            }
        }
        if let Some(item) = self.next_outgoing(&s.inner.store, cap, now)? {
            if item.retry > now {
                return Ok(Plan::Wait(Some(item.retry)));
            }
            if cap.messages_per_window > 0 {
                let waiting = s.inner.store.im_waiting(&self.platform, false)?;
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
            let photos = photos(&s.inner.store, view.as_ref(), &item);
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
        // Scheduled tasks and those from elsewhere only report their result.
        let reported = v.im.as_deref() == Some(&self.platform) && v.schedule.is_none();
        if reported && cap.update {
            if self.progress_failed != Some(v.id) {
                let card = self.progress.as_ref();
                let shown = card.map(|p| p.picture).unwrap_or_default();
                let edited = card.map_or(0, |p| p.edited + 3000);
                let text = progress(v);
                let digest = progress_digest(v);
                // Words come first. The picture is added to their message.
                let photo = v
                    .picture
                    .as_ref()
                    .filter(|p| {
                        card.is_some()
                            && self.send_screens
                            && !p.private
                            && now >= shown.retry
                            && (shown.shown.is_none() || now >= edited.max(shown.sent + 5000))
                            && shown.shown != Some(picture_digest(p))
                    })
                    .map(|p| progress_photo(p, &text));
                if photo.is_some() || (now >= edited && card.is_none_or(|p| p.digest != digest)) {
                    return Ok(Plan::Progress {
                        task: v.id,
                        edit: card.map(Progress::card),
                        text,
                        digest,
                        photo,
                        buttons: if cap.buttons {
                            buttons(v.id, false, zh)
                        } else {
                            Vec::new()
                        },
                        zh,
                        kind: ProgressKind::Card,
                    });
                }
                remember(now + 1000);
            }
        } else if reported {
            let mut notices = self.run_notices(v);
            if notices.paused {
                notices = RunNotices {
                    task: v.id,
                    started: true,
                    base: now,
                    last: now,
                    step: v.step_count(),
                    no_picture: notices.no_picture,
                    ..Default::default()
                };
                self.wechat.notices = Some(notices);
                s.inner.store.im_save(self, Changes::default(), now)?;
            }
            // Too late to say that the request has arrived.
            notices.started |= now >= notices.base + REPORTS[0];
            let due = if !notices.started {
                Some(notices.base + 3000)
            } else {
                let number = notices.reports as usize;
                REPORTS.get(number).map(|regular| {
                    // Important steps bring only the next report forward, so
                    // that some are left for the rest of a long task.
                    let after = if !important(v, notices.step) {
                        *regular
                    } else if number > 0 {
                        REPORTS[number - 1]
                    } else {
                        0
                    };
                    (notices.base + after).max(notices.last + REPORT_SPACING)
                })
            };
            if let Some(due) = due.filter(|_| left > WINDOW_RESERVE) {
                if now >= due {
                    let photo = v.picture.as_ref().filter(|p| {
                        notices.started
                            && self.send_screens
                            && !p.private
                            && now >= notices.no_picture
                    });
                    return Ok(Plan::Progress {
                        task: v.id,
                        edit: None,
                        text: if notices.started {
                            progress_still(v, notices.step)
                        } else {
                            progress_start(v)
                        },
                        digest: [0; 32],
                        photo: photo.map(|p| progress_photo(p, "")),
                        buttons: Vec::new(),
                        zh,
                        kind: ProgressKind::Notice(notices, v.step_count()),
                    });
                }
                remember(due);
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
        let picture_failed = plan.only_picture_failed(&result);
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
            if let Some(notices) = &mut self.wechat.notices {
                notices.last = now;
            }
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
                digest,
                photo,
                zh,
                kind,
                ..
            } => {
                // A refused picture stays refused. The network may recover.
                let retry = if permanent { u64::MAX } else { now + 60_000 };
                match kind {
                    ProgressKind::Card if picture_failed => {
                        if let Some(card) = &mut self.progress {
                            card.picture.retry = retry;
                        }
                    }
                    ProgressKind::Card => {
                        if let Some(message) = result.iter().flatten().next() {
                            let picture = match photo {
                                Some((_, shown)) => ProgressPicture {
                                    shown: Some(shown),
                                    sent: now,
                                    retry: 0,
                                },
                                None => self
                                    .progress
                                    .as_ref()
                                    .map(|p| p.picture)
                                    .unwrap_or_default(),
                            };
                            self.progress = Some(Progress {
                                task,
                                message: message.clone(),
                                zh,
                                edited: now,
                                digest,
                                picture,
                            });
                        } else if permanent {
                            self.progress = None;
                            self.progress_failed = Some(task);
                        }
                    }
                    ProgressKind::Notice(mut n, step) => {
                        // The task may have paused while this was on its way.
                        n.paused = self
                            .wechat
                            .notices
                            .is_some_and(|old| old.task == task && old.paused);
                        if picture_failed {
                            n.no_picture = retry;
                        } else if accepted || permanent {
                            if n.started {
                                let passed = REPORTS.iter().filter(|t| n.base + **t <= now);
                                n.reports = (n.reports + 1).max(passed.count() as u8);
                            }
                            n.started = true;
                            n.last = now;
                            n.step = step;
                        }
                        self.wechat.notices = Some(n);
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
    use crate::agent::{
        pictures::{self, Kept},
        store::AgentStore,
    };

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
                    while store.im_outgoing(platform, true).unwrap().unwrap().retry == 0 {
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
                store.im_outgoing(platform, true).unwrap().unwrap().retry,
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
        let read = || Plan::Send(store.im_outgoing(NAME, true).unwrap().unwrap(), vec![]);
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
            link.plan(&service, None, cap, now + 8999, 0).unwrap(),
            Plan::Wait(Some(_))
        ));
        let plan = link.plan(&service, None, cap, now + 9000, 0).unwrap();
        let Plan::Send(ref item, _) = plan else {
            panic!()
        };
        assert_eq!(item.next, 1);
        assert_eq!(item.messages, ["101"]);
        assert!(matches!(&item.parts[item.next], Part::Text(s,_) if s[0].text=="part2"));
        link.sent(&store, plan, Ok(vec!["102".into()]), now + 9000, cap)
            .unwrap();
        assert!(store.im_outgoing(NAME, true).unwrap().is_none());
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
        let plan = Plan::Send(store.im_outgoing(NAME, true).unwrap().unwrap(), vec![]);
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
        let _ = link.plan(&service, None, cap, now, 0).unwrap();
        assert!(link.wechat.can_send);
    }

    use super::super::tests::{
        bound, configured, screen_picture, steps, text, view, wechat_account, wechat_bound,
        wechat_outgoing, words, CAP,
    };

    const START: u64 = 1_798_761_600_000;

    fn chat(link: Link) -> (AgentService, Link, TaskView) {
        let service = configured();
        let link = Link {
            send_screens: true,
            last_message: Some(START),
            ..link
        };
        let store = &service.inner.store;
        store.im_save(&link, Changes::default(), START).unwrap();
        let mut v = view(7);
        v.request = "查航班".into();
        v.im = Some(link.platform.clone());
        v.state = TaskState::Running;
        v.started_at = START;
        (service, link, v)
    }

    // The typing indication is kept out of the way.
    fn plan(service: &AgentService, link: &mut Link, v: &TaskView, at: u64) -> Plan {
        let cap = if link.platform == NAME {
            CAP
        } else {
            wechat::CAP
        };
        let now = START + at;
        let running = v.state == TaskState::Running;
        let typing = if running { now + 5000 } else { 0 };
        link.plan(service, Some(v.clone()), cap, now, typing)
            .unwrap()
    }

    fn sent(
        service: &AgentService,
        link: &mut Link,
        plan: Plan,
        result: Result<&str, Failure>,
        at: u64,
    ) {
        let cap = if link.platform == NAME {
            CAP
        } else {
            wechat::CAP
        };
        let store = &service.inner.store;
        let result = result.map(|id| vec![id.to_owned()]);
        link.sent(store, plan, result, START + at, cap).unwrap();
        // Everything must survive a restart.
        *link = store.im_link(&link.platform).unwrap().unwrap();
    }

    fn card(plan: &Plan) -> (Option<Card>, &str, Option<&str>) {
        match plan {
            Plan::Progress {
                edit, text, photo, ..
            } => (
                edit.clone(),
                text,
                photo.as_ref().map(|(p, _)| p.caption.as_str()),
            ),
            Plan::Close(card, text) => (Some(card.clone()), text, None),
            Plan::Wait(at) => panic!("waits until {:?}", at.map(|at| at - START)),
            _ => panic!("no progress"),
        }
    }

    fn quiet(service: &AgentService, link: &mut Link, v: &TaskView, at: u64) -> bool {
        matches!(plan(service, link, v, at), Plan::Wait(_))
    }

    #[test]
    fn a_picture_asked_for_is_larger_than_one_sent_while_working() {
        let (service, mut link, mut v) = chat(bound());
        let width = |photo: &Photo| image::load_from_memory(&photo.jpeg).unwrap().width();
        let mut native = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut native)
            .encode_image(&image::RgbImage::new(1920, 1080))
            .unwrap();
        v.picture = Some(TaskPicture {
            native: Some(native.into()),
            mark: Some(Default::default()),
            ..screen_picture(1)
        });
        let words = plan(&service, &mut link, &v, 0);
        sent(&service, &mut link, words, Ok("9"), 0);
        let Plan::Progress {
            photo: Some((photo, _)),
            ..
        } = plan(&service, &mut link, &v, 9000)
        else {
            panic!()
        };
        assert_eq!(width(&photo), 1280);
        let item = Outgoing {
            task: v.id,
            parts: vec![Part::Screen],
            ..Default::default()
        };
        let asked = photos(&service.inner.store, Some(&v), &item);
        assert_eq!(width(&asked[0]), 1920);
    }

    #[test]
    fn the_card_starts_with_words_then_shows_the_newest_screen_at_its_pace() {
        let (service, mut link, mut v) = chat(bound());
        let (s, l) = (&service, &mut link);
        let first = plan(s, l, &v, 0);
        assert_eq!(
            card(&first),
            (
                None,
                "正在做 · 第 1 步 · 0 秒\n→ 正在看画面，准备下一步",
                None
            )
        );
        sent(s, l, first, Ok("9"), 0);
        assert!(matches!(plan(s, l, &v, 10), Plan::Wait(Some(at)) if at == START + 1010));
        v.picture = Some(screen_picture(1));
        v.steps = steps(&[("click", "click 1 1 \"查询\"")]);
        // An upload given up for a reply changes nothing.
        let upload = plan(s, l, &v, 500);
        sent(s, l, upload, Err(Failure::Abandoned), 600);
        let upload = plan(s, l, &v, 700);
        let (edit, text, caption) = card(&upload);
        assert_eq!(edit, Some(("9".into(), false)));
        assert_eq!(caption, Some(text));
        assert!(text.ends_with("\n→ 点击 查询"));
        let Plan::Progress { buttons, .. } = &upload else {
            panic!()
        };
        assert_eq!(buttons.len(), 2);
        sent(s, l, upload, Ok("9"), 1000);

        // The same picture and steps are not sent again, whatever the clock says.
        v.elapsed_running = 60.0;
        assert!(quiet(s, l, &v, 9000));
        v.picture = Some(screen_picture(2));
        v.steps = steps(&[
            ("click", "click 1 1 \"查询\""),
            ("type", "type 2 characters"),
        ]);
        assert!(quiet(s, l, &v, 3999));
        let words = plan(s, l, &v, 4000);
        assert_eq!(card(&words).0, Some(("9".into(), true)));
        assert_eq!(card(&words).2, None);
        sent(s, l, words, Ok("9"), 4000);
        // Picture 2 was never sent: by now there is a newer one.
        v.picture = Some(screen_picture(3));
        assert!(quiet(s, l, &v, 6999));
        let upload = plan(s, l, &v, 7000);
        assert!(card(&upload).2.is_some());
        sent(s, l, upload, Ok("9"), 7000);
        v.picture = Some(screen_picture(3));
        assert!(quiet(s, l, &v, 13_000));
        // A ring on the same picture is new.
        v.picture.as_mut().unwrap().mark = Some(Default::default());
        assert!(quiet(s, l, &v, 11_999));
        assert!(card(&plan(s, l, &v, 12_000)).2.is_some());

        v.picture.as_mut().unwrap().private = true;
        assert!(quiet(s, l, &v, 13_000));
        v.picture = Some(screen_picture(4));
        l.send_screens = false;
        assert!(quiet(s, l, &v, 13_000));
        l.send_screens = true;

        v.state = TaskState::Paused;
        let pause = plan(s, l, &v, 13_000);
        assert_eq!(card(&pause), (Some(("9".into(), true)), "已暂停", None));
        sent(s, l, pause, Ok("9"), 13_000);
        assert!(quiet(s, l, &v, 40_000));
        v.state = TaskState::Running;
        let resumed = plan(s, l, &v, 41_000);
        assert!(card(&resumed).2.is_some());
        sent(s, l, resumed, Ok("9"), 41_000);
        v.state = TaskState::Done;
        v.ended_at = Some(START + 42_000);
        let close = plan(s, l, &v, 42_000);
        // The picture stays, its caption becomes the last line.
        assert!(matches!(&close, Plan::Close((id, true), _) if id == "9"));
    }

    #[test]
    fn a_failed_picture_leaves_the_words_and_never_holds_up_the_chat() {
        for (failure, later) in [(Failure::Network, true), (Failure::Rejected, false)] {
            let (service, mut link, mut v) = chat(bound());
            let (s, l) = (&service, &mut link);
            v.picture = Some(screen_picture(1));
            let first = plan(s, l, &v, 0);
            sent(s, l, first, Ok("9"), 0);
            let upload = plan(s, l, &v, 100);
            let result = Err::<(), _>(failure);
            assert!(upload.only_picture_failed(&result));
            sent(s, l, upload, Err(failure), 3100);
            assert_eq!(l.next_send, 0);
            v.steps = steps(&[("click", "click 1 1 \"查询\"")]);
            let words = plan(s, l, &v, 3100);
            assert_eq!(card(&words).0, Some(("9".into(), false)));
            assert!(card(&words).2.is_none());
            sent(s, l, words, Ok("9"), 3100);
            assert!(quiet(s, l, &v, 63_099));
            assert_eq!(!quiet(s, l, &v, 63_100), later);
        }
        // Other failures concern the whole bot.
        let (service, mut link, mut v) = chat(bound());
        v.picture = Some(screen_picture(1));
        let first = plan(&service, &mut link, &v, 0);
        assert!(!first.only_picture_failed(&Err::<(), _>(Failure::Network)));
        sent(&service, &mut link, first, Ok("9"), 0);
        let upload = plan(&service, &mut link, &v, 1);
        assert!(!upload.only_picture_failed(&Err::<(), _>(Failure::Rate(9))));
    }

    #[test]
    fn schedules_and_tasks_from_elsewhere_show_no_progress() {
        use crate::agent::schedule::{Rule, Run};
        for link in [bound(), wechat_bound()] {
            let (service, mut link, v) = chat(link);
            let mut web = v.clone();
            web.im = None;
            link.conversation = Some(v.conversation);
            let mut schedule = v.clone();
            schedule.schedule = Some(Run {
                id: "daily".into(),
                rule: Rule::Daily {
                    time: "08:00".into(),
                    weekdays: vec![1],
                },
            });
            assert!(link.owns(&web, START) && link.owns(&schedule, START));
            for other in [&web, &schedule] {
                assert!(quiet(&service, &mut link, other, 40_000));
            }
            assert!(!quiet(&service, &mut link, &v, 40_000));
        }
    }

    // Runs the sender's loop once per second and lists what is sent:
    // the second, whether it is a picture, and the words.
    fn reports(
        service: &AgentService,
        link: &mut Link,
        seconds: std::ops::Range<u64>,
        mut at: impl FnMut(u64) -> TaskView,
    ) -> Vec<(u64, bool, String)> {
        let mut list = Vec::new();
        for second in seconds {
            let now = second * 1000;
            let next = plan(service, link, &at(second), now);
            if let Plan::Progress { text, photo, .. } = &next {
                list.push((second, photo.is_some(), text.clone()));
                sent(service, link, next, Ok(&second.to_string()), now);
            }
        }
        list
    }

    #[test]
    fn wechat_reports_a_few_times_and_leaves_room_for_a_long_illustrated_answer() {
        let (service, mut link, mut v) = chat(wechat_bound());
        v.picture = Some(screen_picture(1));
        v.steps = steps(&[("click", "click 1 1 \"查询\"")]);
        let list = reports(&service, &mut link, 0..1200, |_| v.clone());
        let times: Vec<_> = list.iter().map(|r| (r.0, r.1)).collect();
        assert_eq!(times, [(3, false), (30, true), (120, true), (300, true)]);
        assert_eq!(
            list[0].2,
            "收到，正在做：点击 查询。发“画面”随时看，发“停止”停下。"
        );
        assert_eq!(link.wechat.window_used, 4);

        let mut done = v.clone();
        done.state = TaskState::Done;
        done.pictures = (1..=4)
            .map(|number| Kept {
                number,
                caption: "图".into(),
                ..Default::default()
            })
            .collect();
        let marked = "字".repeat(4001) + "[picture 1][picture 2][picture 3][picture 4]";
        let (text, placements) = pictures::marked(&marked, &done.pictures);
        done.summary = Some(text);
        done.placements = placements;
        let answer = answer::result(&done, "", wechat::CAP);
        let parts = answer.parts.len();
        assert_eq!(parts, WINDOW_RESERVE);
        let store = &service.inner.store;
        let changes = Changes {
            enqueue: vec![answer],
            ..Default::default()
        };
        store.im_save(&link, changes, START).unwrap();
        v.state = TaskState::Done;
        for n in 0..parts as u64 {
            let next = plan(&service, &mut link, &v, 1_200_000 + n * 3000);
            assert!(matches!(&next, Plan::Send(item, _)
                if item.task == done.id && item.next as u64 == n));
            sent(&service, &mut link, next, Ok("1"), 1_200_000 + n * 3000);
        }
    }

    #[test]
    fn wechat_tells_important_steps_early_but_never_two_within_twenty_seconds() {
        let (service, mut link, v) = chat(wechat_bound());
        let notes = |second: u64| {
            let mut v = v.clone();
            let list = vec![("note", "note \"G2\""); second as usize];
            v.steps = steps(&list);
            v
        };
        let list = reports(&service, &mut link, 0..1200, notes);
        let times: Vec<_> = list.iter().map(|r| r.0).collect();
        assert_eq!(times, [3, 23, 43, 120]);
        assert!(list[1].2.starts_with("还在做 · 第 23 步"));
        assert!(list[1].2.ends_with("\n→ 记下：G2 ×20"), "{}", list[1].2);

        // A reply counts as well.
        let (service, mut link, v) = chat(wechat_bound());
        let started = reports(&service, &mut link, 0..25, |_| v.clone());
        assert_eq!(started.len(), 1);
        let store = &service.inner.store;
        let changes = Changes {
            enqueue: vec![notice("状态", 4000)],
            ..Default::default()
        };
        store.im_save(&link, changes, START).unwrap();
        let reply = plan(&service, &mut link, &v, 25_000);
        assert!(matches!(reply, Plan::Send(..)));
        sent(&service, &mut link, reply, Ok("1"), 25_000);
        let list = reports(&service, &mut link, 26..100, |_| v.clone());
        assert_eq!(list.iter().map(|r| r.0).collect::<Vec<_>>(), [45]);
    }

    #[test]
    fn wechat_uses_words_when_a_picture_must_not_or_cannot_be_sent() {
        for case in ["private", "off", "failed", "none"] {
            let (service, mut link, mut v) = chat(wechat_bound());
            v.picture = Some(screen_picture(1));
            v.steps = steps(&[("click", "click 1 1 \"查询\"")]);
            match case {
                "private" => v.picture.as_mut().unwrap().private = true,
                "off" => link.send_screens = false,
                "none" => v.picture = None,
                _ => {}
            }
            let mut from = 0;
            if case == "failed" {
                reports(&service, &mut link, 0..30, |_| v.clone());
                let upload = plan(&service, &mut link, &v, 30_000);
                assert!(card(&upload).2.is_some());
                sent(&service, &mut link, upload, Err(Failure::Network), 30_000);
                assert_eq!(link.wechat.window_used, 1);
                from = 30;
            }
            let list = reports(&service, &mut link, from..31, |_| v.clone());
            let (second, picture, text) = list.last().unwrap();
            assert_eq!((*second, *picture), (30, false), "{case}");
            assert_eq!(text, "还在做 · 第 1 步 · 0 秒\n→ 正在看画面，准备下一步");
        }
    }

    #[test]
    fn wechat_reports_go_on_after_a_pause_without_a_second_greeting() {
        let (service, mut link, mut v) = chat(wechat_bound());
        reports(&service, &mut link, 0..31, |_| v.clone());
        v.state = TaskState::Paused;
        v.reason = Some(PauseReason::Question);
        v.question = Some("哪天？".into());
        // The question goes out while a report may still be on its way.
        let store = &service.inner.store;
        assert!(link.view(&v, wechat::CAP, &[], START + 31_000).is_some());
        store.im_save(&link, Changes::default(), START).unwrap();
        assert!(reports(&service, &mut link, 31..400, |_| v.clone()).is_empty());
        v.state = TaskState::Running;
        v.question = None;
        let list = reports(&service, &mut link, 400..600, |_| v.clone());
        let times: Vec<_> = list.iter().map(|r| r.0).collect();
        assert_eq!(times, [430, 520]);
        assert!(list[0].2.starts_with("还在做"));
    }

    #[test]
    fn what_waits_in_wechat_goes_own_answers_first_and_keeps_the_latest_three() {
        let service = configured();
        let store = &service.inner.store;
        let now = timestamp();
        let mut link = wechat_bound();
        link.receive_answers = true;
        let plan = |link: &mut Link| match link.plan(&service, None, wechat::CAP, now, 0).unwrap() {
            Plan::Send(item, _) => words(&item),
            Plan::WindowNotice(text, _) => text,
            _ => String::new(),
        };
        let answer = |text: &str| Outgoing {
            shared: true,
            ..wechat_outgoing(text)
        };
        let mut long = answer("first");
        long.parts.push(long.parts[0].clone());
        let enqueue = vec![long, answer("second"), wechat_outgoing("own")];
        let changes = Changes {
            enqueue,
            ..Default::default()
        };
        store.im_save(&link, changes, now).unwrap();
        assert_eq!(plan(&mut link), "own");
        link.wechat.window_used = 9;
        assert_eq!(plan(&mut link), "own", "no note about what must wait");
        let mut own = store.im_outgoing(WECHAT, true).unwrap().unwrap();
        own.state = Delivery::Sent;
        let finish = |item: &Outgoing, link: &Link| {
            let changes = Changes {
                delivery: Some(item),
                ..Default::default()
            };
            store.im_save(link, changes, now).unwrap();
        };
        finish(&own, &link);
        // Six messages are left for the questions and answers of this account.
        link.wechat.window_used = 4;
        assert_eq!(plan(&mut link), "");
        link.wechat.window_used = 3;
        assert_eq!(plan(&mut link), "firstfirst");
        // An answer that has begun is finished, before anything else.
        let mut begun = store.im_outgoing(WECHAT, true).unwrap().unwrap();
        begun.next = 1;
        finish(&begun, &link);
        let changes = Changes {
            enqueue: vec![wechat_outgoing("own"), answer("third"), answer("fourth")],
            ..Default::default()
        };
        store.im_save(&link, changes, now).unwrap();
        link.wechat.window_used = 4;
        assert_eq!(plan(&mut link), "firstfirst");
        begun.state = Delivery::Sent;
        finish(&begun, &link);

        let changes = Changes {
            enqueue: vec![answer("fifth")],
            ..Default::default()
        };
        store.im_save(&link, changes, now).unwrap();
        link.wechat.window_used = 10;
        let batch = Batch {
            files: Vec::new(),
            position: "2".into(),
            context_token: None,
            items: vec![(
                wechat_account(),
                Incoming {
                    received: now,
                    sent: now,
                    ..text(7, "你好")
                },
            )],
        };
        link.receive(store, batch, wechat::CAP, now).unwrap();
        let mut left = Vec::new();
        while let Some(mut item) = store.im_outgoing(WECHAT, true).unwrap() {
            left.push(words(&item));
            item.state = Delivery::Sent;
            finish(&item, &link);
        }
        let note = "1 earlier results were not sent. Open iVnc to see them.";
        assert_eq!(left, ["own", note, "third", "fourth", "fifth"]);
    }
}
