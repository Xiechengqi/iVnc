// Only remember hosts. In particular, neither a tab's prose nor a URL's
// path, user information or query is an identifier for the requested site.
use super::{
    address_shortcut, blank_tab, browser_suffix, clean_page_title, page_title, plain_left_click,
    screen_returns::reload, web_address, web_error_title, AppWindow, Command, KEY_Return, Round,
    SceneState, TaskMachine, TextFocus,
};
use std::collections::VecDeque;

const CAPACITY: usize = 8;

pub(super) fn host(address: &str) -> Option<String> {
    let url = web_address(address)?;
    let host = url.host_str()?.trim_end_matches('.');
    let host = host.strip_prefix("www.").unwrap_or(host);
    if host.is_empty() {
        return None;
    }
    if host.parse::<std::net::Ipv4Addr>().is_ok() || !host.contains('.') {
        // URL parsing drops default ports. Keep an explicitly specified port
        // even in that case, including for bracketed IPv6 literals.
        let authority = address
            .split_once("://")
            .map_or(address, |(_, s)| s)
            .split(['/', '?', '#'])
            .next()?;
        if let Some(port) = authority
            .rsplit_once(':')
            .and_then(|(_, s)| s.parse::<u16>().ok())
        {
            return Some(format!("{host}:{port}"));
        }
    }
    Some(host.to_owned())
}

pub(super) fn site(host: &str) -> &str {
    if host.contains(':') || host.parse::<std::net::Ipv4Addr>().is_ok() {
        return host;
    }
    let mut labels = host.rsplit('.');
    let last = labels.next().unwrap();
    let Some(second) = labels.next() else {
        return host;
    };
    let mut len = last.len() + 1 + second.len();
    if second.len() <= 3 && last.len() == 2 {
        if let Some(third) = labels.next() {
            len += 1 + third.len();
        }
    }
    &host[host.len() - len..]
}

// A bare Chrome error title may omit the port of the submitted address.
fn matches_host(current: &str, host: &str) -> bool {
    current.eq_ignore_ascii_case(host)
        || current
            .strip_prefix(host)
            .is_some_and(|s| s.starts_with(':'))
}

#[derive(Clone, Debug)]
pub(in crate::agent) struct WebApp {
    pub id: String,
    pub name: Option<String>,
    pub site: String,
}

#[derive(Default)]
pub(super) struct Sites {
    failures: VecDeque<(String, usize)>,
    current: Option<String>,
    typed: Option<String>,
    focus: Option<uuid::Uuid>,
    // Consume a successful submission or reload at most once, even when
    // the resulting picture is fetched repeatedly.
    pending: bool,
}

impl Sites {
    pub(super) fn leave(&mut self) {
        self.typed = None;
        self.current = None;
        self.pending = false;
    }

    pub(super) fn blocked(&self, site: &str) -> bool {
        self.failures.iter().any(|(s, n)| s == site && *n >= 2)
    }

    pub(super) fn known_page(&self) -> bool {
        self.current.is_some()
    }

    pub(super) fn blocked_page(&self) -> Option<&str> {
        self.current.as_deref().filter(|site| self.blocked(site))
    }

    pub(super) fn notice(&self, site: &str) -> Option<String> {
        let (_, n) = self.failures.iter().find(|(s, n)| s == site && *n >= 2)?;
        Some(format!("{site} does not answer from here ({n} tries, also other addresses and apps). It will not be opened again in this task. Use another site and name it, or reply done and say that {site} cannot be reached."))
    }

    pub(super) fn failed(&mut self) {
        self.pending = false;
        let Some(site) = &self.current else { return };
        let n = self
            .failures
            .iter()
            .position(|(s, _)| s == site)
            .and_then(|i| self.failures.remove(i))
            .map_or(0, |(_, n)| n);
        if self.failures.len() == CAPACITY {
            self.failures.pop_front();
        }
        self.failures.push_back((site.clone(), n + 1));
    }

    pub(super) fn acted(&mut self, command: &Command, address: Option<&str>) {
        match command {
            Command::Type { text } => {
                self.typed = address.map(|host| site(host).to_owned());
                if text.ends_with('\n') {
                    self.submit();
                }
            }
            Command::Key { keysyms } if keysyms.as_slice() == [KEY_Return] => self.submit(),
            Command::Key { keysyms } if address_shortcut(keysyms) => self.typed = None,
            Command::Key { keysyms } if reload(keysyms) => self.reload(),
            Command::Click {
                label: Some(label), ..
            } if plain_left_click(command)
                && (label.eq_ignore_ascii_case("reload")
                    || matches!(label.as_str(), "重新加载" | "刷新")) =>
            {
                self.reload()
            }
            Command::Key { .. }
            | Command::Click { .. }
            | Command::ReplaceTab
            | Command::Drag { .. } => self.leave(),
            _ => {}
        }
    }

    fn submit(&mut self) {
        self.current = self.typed.take();
        self.pending = self.current.is_some();
    }

    fn reload(&mut self) {
        self.typed = None;
        self.pending = true;
    }

    pub(super) fn observe(
        &mut self,
        scene: &SceneState,
        window: &AppWindow,
        app: Option<&str>,
        loading: bool,
        blank: bool,
    ) {
        if self.focus != scene.focused_window_key || scene.window_count == 0 {
            self.leave();
        }
        self.focus = scene.focused_window_key;
        if scene.window_count == 0 {
            return;
        }
        let title = page_title(scene).unwrap_or_default();
        let suffix = browser_suffix(title);
        let browser = suffix.is_some() || matches!(window, AppWindow::Browser);
        let web_app = matches!(window.focused(scene), AppWindow::WebApp { .. })
            || (matches!(window, AppWindow::WebApp { .. })
                && scene.window_count == 1
                && scene.blank
                && suffix.is_none());
        if web_app {
            self.current = app.map(str::to_owned);
        } else if blank_tab(title) && !loading && !self.pending {
            self.current = None;
        }
        let tab = suffix
            .map_or(title, |s| &title[..title.len() - s.len()])
            .trim();
        let address = host(tab).or_else(|| {
            // The bar only auto-submits a small set of bare domain endings.
            // A submitted URL can also use another ending or a local host.
            let current = self.current.as_deref()?;
            let host = host(&format!("http://{tab}"))?;
            matches_host(current, site(&host)).then_some(host)
        });
        let key = address.as_deref().map(site);
        if !web_app && browser {
            if let Some(key) = key {
                if !self
                    .current
                    .as_deref()
                    .is_some_and(|s| matches_host(s, key))
                {
                    // A different address in the title is not proof that the
                    // original submission failed (it may have redirected).
                    self.pending &= self.current.is_none();
                    self.current = Some(key.to_owned());
                }
            }
        }
        let Some(current) = self.current.as_deref() else {
            return;
        };
        if loading || scene.blank || (!web_app && !browser) {
            return;
        }
        // Chrome's sparse error page may look blank to the toolbar detector.
        // Only count a whole host, never a URL with a path or query.
        let bare = !tab.contains(['/', '?', '#', '@']) && matches_host(current, key.unwrap_or(tab));
        if web_error_title(tab) || bare {
            if self.pending {
                self.failed();
            }
        } else if !blank && address.is_none() && clean_page_title(tab).is_some() {
            self.failures.retain(|(s, _)| s != current);
            self.pending = false;
        }
    }
}

impl TaskMachine {
    pub(super) fn refused_site(&self, round: &Round, command: &Command) -> Option<String> {
        if self.sites.failures.is_empty() {
            return None;
        }
        match command {
            Command::Start { name } | Command::Switch { name } => {
                let app = self
                    .web_apps
                    .iter()
                    .find(|app| app.id == *name)
                    .or_else(|| {
                        if self.listed_apps.iter().any(|app| app.id == *name) {
                            return None;
                        }
                        let key = name.to_lowercase();
                        self.web_apps
                            .iter()
                            .find(|app| app.name.as_ref() == Some(&key))
                    })?;
                self.sites.blocked(&app.site).then(|| app.site.clone())
            }
            Command::Type { .. } => {
                let scene = &round.picture.as_ref()?.scene;
                if scene.text_focus == TextFocus::Password
                    || self.latest_focus != scene.focused_window_key
                {
                    return None;
                }
                let host = host(self.address_in_bar(round, command)?)?;
                let site = site(&host);
                self.sites.blocked(site).then(|| site.to_owned())
            }
            Command::Wait { ms } if *ms > 1000 => self.sites.blocked_page().map(str::to_owned),
            Command::Key { keysyms } if reload(keysyms) => {
                self.sites.blocked_page().map(str::to_owned)
            }
            _ => None,
        }
    }
}
