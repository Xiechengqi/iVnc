use super::{
    browser_suffix, sanitize_title, screen_returns, Command, Picture, SceneState, Target,
    WindowHistory, ALT_L,
};
use std::collections::BTreeMap;
use uuid::Uuid;
use xkbcommon::xkb::keysyms::KEY_Left;

fn back(command: &Command) -> bool {
    matches!(command, Command::Key { keysyms } if keysyms.as_slice() == [ALT_L, KEY_Left])
}

struct Opened {
    title: String,
    previous: String,
    count: usize,
    notified: bool,
}

#[derive(Default)]
pub(super) struct OwnWindows {
    opened: BTreeMap<Uuid, Opened>,
    click: Option<WindowHistory>,
    back: Option<(Uuid, u64)>,
}

impl OwnWindows {
    pub(super) fn owns(&self, scene: &SceneState) -> bool {
        scene
            .focused_window_key
            .is_some_and(|key| self.opened.contains_key(&key))
    }

    pub(super) fn acted(&mut self, command: &Command, picture: &Picture) {
        let scene = &picture.scene;
        self.click = matches!(command, Command::Click { .. }).then(|| scene.into());
        if let Some(key) = scene
            .focused_window_key
            .filter(|key| self.opened.contains_key(key))
        {
            if back(command) {
                self.back = Some((key, screen_returns::fingerprint(picture)));
            } else if self.back.take().is_some() {
                // Other input makes the result of Back inconclusive.
                self.opened.remove(&key);
            }
        }
    }

    // A temporary title change is also evidence of navigation, even if the
    // original title comes back by the time the next picture is ready.
    pub(super) fn observe(&mut self, scene: &SceneState, target: &Target) {
        self.opened.retain(|&key, window| {
            scene.window_count >= window.count
                && (scene.focused_window_key != Some(key)
                    || scene.focused_window_title.as_ref() == Some(&window.title))
        });
        let Some(WindowHistory(Some(previous), count, Some(from))) = &self.click else {
            return;
        };
        let (Some(key), Some(title)) = (scene.focused_window_key, &scene.focused_window_title)
        else {
            return;
        };
        if *count == 0 || scene.window_count != *count + 1 || key == *from {
            return;
        }
        // An app target has its own window list. On a shared desktop require
        // both titles to identify the same browser.
        let same_app = matches!(target, Target::App { .. })
            || browser_suffix(previous).is_some_and(|suffix| title.ends_with(suffix));
        let previous = sanitize_title(previous, 80);
        if same_app && !previous.trim().is_empty() && !title.trim().is_empty() {
            self.opened.entry(key).or_insert_with(|| Opened {
                title: title.clone(),
                previous,
                count: scene.window_count,
                notified: false,
            });
        }
        self.click = None;
    }

    pub(super) fn notice(&mut self, picture: &Picture) -> Option<String> {
        self.click = None;
        let (key, before) = self.back.take()?;
        if picture.scene.focused_window_key != Some(key)
            || screen_returns::fingerprint(picture) != before
        {
            self.opened.remove(&key);
            return None;
        }
        let window = self.opened.get_mut(&key)?;
        if std::mem::replace(&mut window.notified, true) {
            return None;
        }
        Some(format!("This page opened in its own window, so there is nothing to go back to. key ctrl+w closes it and returns to {:?}.", window.previous))
    }

    pub(super) fn blocks(&self, command: &Command, scene: &SceneState) -> bool {
        back(command)
            && scene
                .focused_window_key
                .and_then(|key| self.opened.get(&key))
                .is_some_and(|window| window.notified)
    }
}
