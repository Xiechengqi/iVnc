use super::{
    browser_suffix, logical_click_point, page_title, screen_returns, tab_title, Command,
    KEY_Escape as ESCAPE, Modifiers, MouseButton, Page, Round, SceneState, TaskMachine,
    WindowHistory,
};
use std::collections::VecDeque;
use xkbcommon::xkb::keysyms::{
    KEY_ISO_Left_Tab as LEFT_TAB, KEY_Shift_L as SHIFT_L, KEY_Tab as TAB,
};

pub(super) fn starts_closing(command: &Command) -> bool {
    command.closes_window() || matches!(command, Command::Close { .. } | Command::CloseTabs)
}

pub(super) const UNWRITTEN_CLOSE: &str = "not pressed: you wrote nothing down from this page. Write note \"...\" with what you need or done \"answer\", then close it. If you need nothing from it, close it again.";

struct ReadClosePage {
    page: Page,
    read: bool,
    written: bool,
    refused: bool,
}

#[derive(Default)]
pub(super) struct ReadCloseGuard {
    pages: VecDeque<ReadClosePage>,
}

impl ReadCloseGuard {
    fn entry(&mut self, id: &str, scene: &SceneState) -> &mut ReadClosePage {
        let index = self
            .pages
            .iter()
            .position(|entry| entry.page.matches(id, scene))
            .unwrap_or_else(|| {
                if self.pages.len() == 8 {
                    self.pages.pop_front();
                }
                self.pages.push_back(ReadClosePage {
                    page: Page::new(id, scene),
                    read: false,
                    written: false,
                    refused: false,
                });
                self.pages.len() - 1
            });
        &mut self.pages[index]
    }

    pub(super) fn read(&mut self, id: &str, scene: &SceneState) {
        self.entry(id, scene).read = true;
    }

    pub(super) fn written(&mut self) {
        for entry in &mut self.pages {
            entry.written = true;
        }
    }

    fn unwritten(&self, id: &str, scene: &SceneState) -> bool {
        self.pages.iter().any(|entry| {
            entry.page.matches(id, scene) && entry.read && !entry.written && !entry.refused
        })
    }

    pub(super) fn refuse(&mut self, id: &str, scene: &SceneState) {
        self.entry(id, scene).refused = true;
    }

    pub(super) fn forget_app(&mut self, id: &str) {
        self.pages.retain(|entry| entry.page.id != id);
    }
}

pub(super) fn login_page(title: Option<&str>) -> bool {
    let Some(title) = title else {
        return false;
    };
    let lower = title.to_lowercase();
    lower.contains("login")
        || lower.contains("log in")
        || lower.contains("signin")
        || lower.contains("sign in")
        || title.contains("登录")
        || title.contains("登入")
}

#[derive(Clone, Debug)]
pub(super) enum CloseDialog {
    Awaiting(WindowHistory),
    Open(WindowHistory),
}

impl CloseDialog {
    pub(super) fn observe(self, scene: &SceneState) -> Option<Self> {
        let now = WindowHistory::from(scene);
        match self {
            // Switching to another tab or revealing the window underneath
            // a closed one isn't a dialog. Require a new window after a close.
            Self::Awaiting(before)
                if now.1 > before.1 && (now.2 != before.2 || now.0 != before.0) =>
            {
                Some(Self::Open(now))
            }
            Self::Open(ref dialog) if *dialog == now => Some(self),
            _ => None,
        }
    }
}

impl TaskMachine {
    pub(super) fn unwritten_close(&self, round: &Round, command: &Command) -> bool {
        if self.done_check.cleaning_up()
            || matches!(self.done_check.dialog, Some(CloseDialog::Open(_)))
        {
            return false;
        }
        let closing = if command.closes_window() {
            true
        } else if let Command::Close { name } = command {
            self.started_app(name)
                .is_some_and(|(id, _)| id == self.target.app_id())
        } else {
            false
        };
        if !closing {
            return false;
        }
        let Some(picture) = round.picture.as_ref() else {
            return false;
        };
        let scene = &picture.scene;
        !login_page(scene.focused_window_title.as_deref())
            && self.read_close.unwritten(self.target.app_id(), scene)
    }

    // The closing key can arrive before the final line of a streamed reply.
    // Only replace a known lone temporary tab, never a separate window.
    pub(super) fn replace_last_tab(&self, round: &Round) -> bool {
        let id = self.target.app_id();
        let Some((strip, picture)) = self.tab_strips.get(id).zip(round.picture.as_ref()) else {
            return false;
        };
        if round.input_started != 0 || !strip.matches(picture) || self.stale_tab_picture(picture) {
            return false;
        }
        let scene = &picture.scene;
        let blocked_blank = strip.single_blank && self.sites.blocked_page().is_some();
        if !blocked_blank
            && (self.done_check.protects_page(
                id,
                scene.focused_window_title.as_deref(),
                scene.focused_window_key,
            ) || (!strip.filled_blank_tab(picture) && !self.cleanup.started.contains_key(id)))
        {
            return false;
        }
        round
            .measure_tabs()
            .is_some_and(|tabs| tabs.layout.single_tab())
    }

    fn cleanup_switch(&self, name: &str) -> bool {
        self.done_check.to_close.iter().any(|remaining| {
            remaining.eq_ignore_ascii_case(name)
                || self
                    .started_app(remaining)
                    .zip(self.started_app(name))
                    .is_some_and(|((a, _), (b, _))| a == b)
        })
    }

    pub(super) fn cleanup_refusal(&self) -> String {
        let next = self
            .done_check
            .to_close
            .iter()
            .find(|name| {
                self.started_app(name)
                    .is_some_and(|(id, _)| id == self.target.app_id())
            })
            .or_else(|| self.done_check.to_close.first());
        match next {
            Some(name) => format!("not run: the answer is saved. Reply close {name:?}."),
            None => "not run: the answer is saved. Finish cleanup or reply done.".into(),
        }
    }

    pub(super) fn allowed_during_cleanup(&self, round: &Round, command: &Command) -> bool {
        if starts_closing(command) {
            return true;
        }
        let dialog = matches!(self.done_check.dialog, Some(CloseDialog::Open(_)))
            && round.picture.as_ref().is_some_and(|p| {
                self.same_window(&p.scene) && p.scene.window_count == self.latest_windows
            });
        match command {
            Command::Note { .. } | Command::Look | Command::Done { .. } => true,
            Command::Switch { name } => self.cleanup_switch(name),
            Command::Wait { ms } => *ms <= 2000,
            Command::Key { keysyms } => match keysyms.as_slice() {
                [ESCAPE] => true,
                [SHIFT_L, TAB | LEFT_TAB] => dialog,
                [_] => {
                    dialog && !screen_returns::reload(keysyms) && !super::address_shortcut(keysyms)
                }
                _ => false,
            },
            Command::Click { .. } => dialog || self.tab_close_click(round, command),
            _ => false,
        }
    }

    // Cleanup can ask for an individual background tab's x. Only admit a
    // close in the strip, then run the ordinary user-tab guards at dispatch.
    pub(super) fn tab_close_click(&self, round: &Round, command: &Command) -> bool {
        let Command::Click {
            x,
            y,
            button,
            count: 1,
            modifiers,
            label,
            ..
        } = command
        else {
            return false;
        };
        let Some(picture) = &round.picture else {
            return false;
        };
        if *modifiers != Modifiers::default()
            || page_title(&picture.scene)
                .and_then(browser_suffix)
                .is_none()
        {
            return false;
        }
        let Some((x, y)) = logical_click_point(*x, *y, self.settings.coordinate_space, picture)
        else {
            return false;
        };
        if !(4..36).contains(&y) || *button == MouseButton::Right {
            return false;
        }
        if *button == MouseButton::Middle {
            return true;
        }
        y.abs_diff(20) <= 8
            && (matches!(
                label.as_deref(),
                Some("x" | "X" | "×" | "Close tab" | "关闭标签页")
            ) || round.measure_tabs().is_some_and(|tabs| {
                tab_title::close_buttons(&tabs.marks).any(|close| close.abs_diff(x as usize) <= 8)
            }))
    }
}
