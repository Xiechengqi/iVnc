//! Only the attempt belongs to a visited page. The copy and search feedback
//! live on the running task, outside its history, views and continuation.
use super::*;
use crate::agent::engine::TurnRequest;

const AUTOMATIC_NOTICE: &str = "You kept going through this page, so its text is below. If the value is not in it, it is in a picture or on another page: stop scrolling here.";
const FIRST_PART_NOTICE: &str = "You kept going through this page, so the first part of its text is below. If the value is not in it, reply readall 2.";
const ZOOM_OFFER: &str = "Zooming does not show text that is cut off or too small. readall shows this page's whole text at once. Reply readall now, unless you need a button or a picture.";

#[derive(PartialEq, Eq)]
pub(super) enum ReadDue {
    Offer(&'static str),
    Automatic,
}

pub(super) struct ReadOffer {
    pub(super) windows: usize,
    pub(super) rounds: usize,
}

#[derive(Default)]
pub(super) struct PageCopy {
    text: Option<Arc<PageText>>,
    rounds_left: u8,
    find: FindBox,
    notice: Option<String>,
}

impl PageCopy {
    pub(super) fn received(
        &mut self,
        mut page: PageText,
        title: &str,
        links: &mut PageLinks,
        automatic: bool,
    ) -> CommandOutcome {
        let summary = page.summary(&sanitize_title(title, 80));
        let notice = if page.has_more() {
            FIRST_PART_NOTICE
        } else {
            AUTOMATIC_NOTICE
        };
        page.number_links(links);
        *self = Self {
            text: Some(Arc::new(page)),
            rounds_left: 3,
            find: FindBox::Closed,
            notice: automatic.then(|| notice.into()),
        };
        CommandOutcome::Listed(summary)
    }

    pub(super) fn prompt(&self, notices: &mut Vec<String>) -> Option<Arc<PageText>> {
        notices.extend(self.notice.clone());
        self.text.clone()
    }

    pub(super) fn command(&mut self, command: &Command) {
        // Track the proposed search in order, even when Ctrl+F and type
        // arrive together. Only use the query after checking the results.
        if !matches!(
            command,
            Command::Look | Command::Note { .. } | Command::Scroll { .. } | Command::Zoom { .. }
        ) && !matches!(command, Command::Key { keysyms } if scroll_key(keysyms))
            && !self.find.input(command)
        {
            *self = Self::default();
        }
    }

    pub(super) fn after_reply(&mut self, round: &Round) {
        if round
            .records
            .iter()
            .any(|r| matches!(r.command, Command::ReadAll { .. }))
        {
            // A new copy has yet to be shown.
            return;
        }
        self.notice = None;
        let Some(text) = &self.text else { return };
        for record in &round.records {
            match &record.command {
                Command::Key { .. } | Command::Type { .. }
                    if record.outcome != CommandOutcome::Ok =>
                {
                    *self = Self::default();
                    return;
                }
                Command::Type { text: query } => self.notice = text.find_notice(query),
                _ => {}
            }
        }
        self.rounds_left -= 1;
        if self.rounds_left == 0 {
            // A query on the last display still gets its result next round.
            self.text = None;
        }
    }
}

impl TaskMachine {
    pub(super) fn web_page_window(&self, scene: &SceneState) -> bool {
        // Check the registered browser directly. focused() also returns Browser
        // for an unidentified window alongside a Chrome web app.
        if page_title(scene).and_then(browser_suffix).is_some()
            || matches!(self.app_window, AppWindow::Browser)
            || matches!(self.app_window.focused(scene), AppWindow::WebApp { .. })
        {
            return true;
        }
        // Chrome's Ctrl+T creates a second window. The original app can be
        // identified by its key even while the browser is still open.
        let first = self.done_check.first_windows.get(self.target.app_id());
        matches!(self.app_window, AppWindow::WebApp { chrome: true, .. })
            && matches!(first, Some(WindowHistory(Some(title), 1, key))
                if *key == scene.focused_window_key
                    && !title.trim().is_empty() && browser_suffix(title).is_none())
    }

    fn automatic_read_window(&self, scene: &SceneState, offer: &ReadOffer, find: FindBox) -> bool {
        let focus_ok = match find {
            FindBox::Closed => !matches!(
                self.latest_text_focus,
                TextFocus::Text | TextFocus::Password
            ),
            FindBox::Ready => {
                self.latest_text_focus == scene.text_focus
                    && !matches!(self.app_window, AppWindow::WebApp { chrome: false, .. })
            }
            // Do not interrupt Ctrl+F and its query split across replies.
            _ => false,
        };
        focus_ok
            && scene.can_auto_read(find == FindBox::Ready)
            && scene.window_count == offer.windows
            && self.latest_windows == offer.windows
            && self.latest_title == scene.focused_window_title
            && !matches!(self.done_check.dialog, Some(cleanup::CloseDialog::Open(_)))
            && self.web_page_window(scene)
    }

    pub(super) fn readable_page(
        &self,
        scene: &SceneState,
        page: Option<&page_loading::Page>,
    ) -> bool {
        scene.can_read_page
            && self.latest_can_read_page
            && readall_focus(scene, self.latest_text_focus)
            && scene.window_count > 0
            && !scene.blank
            && !self.latest_blank
            && self.loading_since.is_none()
            && !self.wait_run.as_ref().is_some_and(|run| run.slow_page)
            && !page.is_some_and(page_loading::Page::loading_or_blank)
            && !page_title(scene).is_some_and(|title| {
                blank_tab(title)
                    || title.strip_suffix(browser_suffix(title).unwrap_or_default())
                        == Some("about:blank")
                    || image_file(title).is_some()
            })
    }

    pub(super) fn readall_due(&self, scene: &SceneState) -> Option<ReadDue> {
        let page = self.scroll_pages.last()?;
        if self.read_attempts.contains(&page.page) {
            return None;
        }
        let dragged = self
            .dragged_windows
            .contains(self.target.app_id(), scene.focused_window_key);
        let scrolling = page.total.rounds + page.total.other_rounds;
        match &page.read_offer {
            None if scrolling >= 2 => Some(ReadDue::Offer(READALL_NOTICE)),
            None if !dragged
                && scrolling + page.total.inspections.saturating_sub(1) >= 2
                && self.web_page_window(scene) =>
            {
                Some(ReadDue::Offer(ZOOM_OFFER))
            }
            Some(offer)
                if offer.rounds >= 3
                    && !dragged
                    && self.sites.blocked_page().is_none()
                    && !self.address_bar_possible
                    && self.lease.is_some()
                    && self.automatic_read_window(scene, offer, page.total.find) =>
            {
                Some(ReadDue::Automatic)
            }
            _ => None,
        }
    }

    pub(super) fn send_or_read(
        &mut self,
        request: TurnRequest,
        automatic: bool,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        let requested = self.round.as_ref().and_then(|r| r.seed.read_after_open);
        if automatic || requested.is_some() {
            // No model turn exists yet. Keep the original request ready to
            // send immediately if the seat cannot produce a copy.
            let Some(round) = self.round.as_mut() else {
                return;
            };
            self.timing.picture_ready = None;
            round.pending_request = Some(request);
            round.engine_terminal = true;
            round.text_started = true;
            self.start_queued_item(
                QueuedItem::Read(QueuedInput {
                    sequence: 0,
                    command: Command::ReadAll {
                        part: requested.map_or(1, |(_, part)| part),
                    },
                }),
                now,
                effects,
            );
        } else {
            effects.push(Effect::StartTurn {
                epoch: self.run_epoch,
                turn: self.next_turn,
                request,
            });
            self.next_turn += 1;
        }
    }

    pub(super) fn finish_automatic_read(
        &mut self,
        request: TurnRequest,
        outcome: CommandOutcome,
        now: Instant,
        effects: &mut Vec<Effect>,
    ) {
        self.save = true;
        let requested = self
            .round
            .as_mut()
            .and_then(|r| r.seed.read_after_open.take());
        let part = requested.map_or(1, |(_, part)| part);
        self.record_command_step(&Command::ReadAll { part }, &outcome, None, now);
        if matches!(outcome, CommandOutcome::Preempted { .. }) {
            self.pause(
                PauseReason::Takeover,
                "the person took control".into(),
                now,
                effects,
            );
            return;
        }
        self.check_step_limit(now, effects);
        let Some(round) = self.round.as_mut() else {
            return;
        };
        if round.say_pending {
            self.close_interrupted_round(now, effects);
            let seed = self.fresh_seed(Vec::new());
            self.begin_seed(seed, now, effects);
        } else if self.page_copy.text.is_some() || requested.is_some() {
            // Ctrl+Shift+Home moved the view. Fetch the top for the same
            // logical request, without synthesizing an assistant reply.
            if let Some(mut round) = self.round.take() {
                if requested.is_some() {
                    round.seed.notices.push(outcome.text());
                }
                round.seed.after_read = true;
                self.begin_seed(round.seed, now, effects);
            }
        } else {
            round.engine_terminal = false;
            round.text_started = false;
            self.timing.picture_ready = Some(now);
            self.send_or_read(request, false, now, effects);
        }
    }
}
