//! Only the attempt belongs to a visited page. The copy and search feedback
//! live on the running task, outside its history, views and continuation.
use super::*;
use crate::agent::engine::TurnRequest;

const AUTOMATIC_NOTICE: &str = "You kept going through this page, so its text is below. If the value is not in it, it is not on this page.";

#[derive(PartialEq, Eq)]
pub(super) enum ReadDue {
    Offer,
    Automatic,
}

#[derive(Default)]
pub(super) struct PageCopy {
    text: Option<Arc<PageText>>,
    rounds_left: u8,
    find_open: bool,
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
        page.number_links(links);
        *self = Self {
            text: Some(Arc::new(page)),
            rounds_left: 3,
            find_open: false,
            notice: automatic.then(|| AUTOMATIC_NOTICE.into()),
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
            && !find_input(&mut self.find_open, command)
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
    pub(super) fn readall_due(&self, scene: &SceneState) -> Option<ReadDue> {
        let page = self.scroll_pages.last()?;
        if self.read_attempts.contains(&page.page)
            || !scene.can_read_page
            || !self.latest_can_read_page
            || !readall_focus(scene, self.latest_text_focus)
            || scene.window_count == 0
            || scene.blank
            || self.latest_blank
            || page_title(scene)
                .is_some_and(|title| blank_tab(title) || image_file(title).is_some())
        {
            return None;
        }
        match page.rounds_after_offer {
            None if page.total.rounds + page.total.other_rounds >= 2 => Some(ReadDue::Offer),
            Some(n)
                if n >= 3
                    && !page.total.find_open
                    && !self.address_bar_possible
                    && self.lease.is_some()
                    && scene.can_auto_read()
                    && self.latest_windows == 1
                    && !matches!(
                        self.latest_text_focus,
                        TextFocus::Text | TextFocus::Password
                    )
                    && self.latest_title == scene.focused_window_title =>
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
        if automatic {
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
                    command: Command::ReadAll { part: 1 },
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
        self.record_command_step(&Command::ReadAll { part: 1 }, &outcome, None, now);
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
        } else if self.page_copy.text.is_some() {
            // Ctrl+Shift+Home moved the view. Fetch the top for the same
            // logical request, without synthesizing an assistant reply.
            if let Some(mut round) = self.round.take() {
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
