// Site failures are keyed only by host. Keep fingerprints, not the URL
// or tab title, to recognize a repeated submission in the current tab.
use super::{
    address_shortcut, blank_tab, browser_suffix, clean_page_title, page_title, plain_left_click,
    screen_returns::{self, reload},
    web_address, web_error_title, AppWindow, Command, CommandOutcome, KEY_Escape, KEY_Return,
    Round, SceneState, TaskMachine, ALT_L, CTRL_L,
};
use std::collections::VecDeque;

const CAPACITY: usize = 8;

// These edit the focused field without establishing which field it is.
// In particular, don't treat Alt+Left or Ctrl+Shift+A as field edits.
pub(super) fn field_edit(keys: &[u32]) -> bool {
    use xkbcommon::xkb::keysyms::{
        KEY_BackSpace as BACK, KEY_Delete as DELETE, KEY_End as END, KEY_Home as HOME,
        KEY_Left as LEFT, KEY_Right as RIGHT, KEY_Shift_L as SHIFT, KEY_a as A, KEY_c as C,
        KEY_v as V, KEY_x as X, KEY_z as Z,
    };
    matches!(keys, [CTRL_L, A | C | V | X | Z])
        || matches!(
            keys.strip_prefix(&[SHIFT]).unwrap_or(keys),
            [BACK | DELETE | HOME | END | LEFT | RIGHT]
        )
}

pub(super) fn changes_tab(keys: &[u32]) -> bool {
    use xkbcommon::xkb::keysyms::{
        KEY_Page_Down as DOWN, KEY_Page_Up as UP, KEY_Shift_L as SHIFT, KEY_Tab as TAB, KEY_t as T,
        KEY_1 as ONE, KEY_9 as NINE, KEY_T as UPPER_T,
    };
    matches!(
        keys,
        [ALT_L | CTRL_L, ONE..=NINE]
            | [CTRL_L, T | TAB | UP | DOWN]
            | [CTRL_L, SHIFT, T | UPPER_T | TAB | UP | DOWN]
    )
}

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

pub(super) fn search_words(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty()
        && host(trimmed).is_none()
        && (trimmed.contains(char::is_whitespace) || trimmed.chars().all(|c| c.is_alphanumeric()))
}

pub(super) fn registrable_site(host: &str) -> Option<&str> {
    if host.contains(':') || host.parse::<std::net::Ipv4Addr>().is_ok() {
        return Some(host);
    }
    if !host.contains('.') {
        return (!psl::suffix(host.as_bytes()).is_some_and(|s| s.is_known())).then_some(host);
    }
    // Include private suffixes so two tenants of a shared host are different sites.
    psl::domain_str(host)
}

pub(super) fn site(host: &str) -> &str {
    registrable_site(host).unwrap_or(host)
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
    pub running: bool,
    pub site: String,
}

enum Typed {
    Text(Option<String>),
    Search,
}

#[derive(Default)]
pub(super) struct Sites {
    failures: VecDeque<(String, usize)>,
    current: Option<String>,
    // A form or search submission leaves the site too. A bare Enter without
    // any typing does not establish a change of address.
    typed: Option<Typed>,
    typed_in_bar: bool,
    pub(super) cancel_completion: bool,
    typed_address: Option<u64>,
    address: Option<u64>,
    address_title: Option<u64>,
    pub(super) own_tab: bool,
    bar_typed: bool,
    unopened: Option<String>,
    pub(super) focus: Option<uuid::Uuid>,
    // Consume a successful submission or reload at most once, even when
    // the resulting picture is fetched repeatedly.
    pending: bool,
    // The failure consumes pending, but results can arrive late in this tab.
    search_page: bool,
    search_failed: bool,
    search_site_counted: bool,
    // One address submission or reload can explain only one failure. Initial
    // application pages count as their first submission too.
    failure_counted: bool,
}

impl Sites {
    pub(super) fn leave(&mut self) {
        self.own_tab = false;
        self.address = None;
        self.address_title = None;
        self.typed_address = None;
        self.cancel_completion = false;
        self.typed = None;
        self.typed_in_bar = false;
        self.bar_typed = false;
        self.unopened = None;
        self.current = None;
        self.pending = false;
        self.search_page = false;
        self.search_site_counted = false;
        self.failure_counted = false;
    }

    pub(super) fn opened(&mut self, focus: uuid::Uuid) {
        self.leave();
        self.focus = Some(focus);
        self.own_tab = true;
    }

    pub(super) fn already_open(&self, command: &Command) -> bool {
        self.address.is_some() && self.address == screen_returns::address(command)
    }

    pub(super) fn blocked(&self, site: &str) -> bool {
        self.failures.iter().any(|(s, n)| s == site && *n >= 2)
    }

    pub(super) fn known_page(&self) -> bool {
        self.current.is_some() || self.search_page
    }

    pub(super) fn blocked_page(&self) -> Option<&str> {
        self.current.as_deref().filter(|site| self.blocked(site))
    }

    pub(super) fn unopened_blocked(&self) -> Option<&str> {
        self.unopened.as_deref().filter(|site| self.blocked(site))
    }

    pub(super) fn bar_blocked(&self) -> Option<&str> {
        if self.bar_typed {
            self.unopened_blocked()
        } else {
            self.blocked_page()
        }
    }

    pub(super) fn search_notice(&self) -> Option<&'static str> {
        self.search_refusal().filter(|_| self.search_page)
    }

    pub(super) fn search_refusal(&self) -> Option<&'static str> {
        if !self.search_failed {
            return None;
        }
        Some(if self.blocked("bing.com") {
            "Searching by typing words in the address bar does not work here. Type the full address of another search engine instead."
        } else {
            "Searching by typing words in the address bar does not work here. Type a full search address instead, e.g. https://www.bing.com/search?q=WORDS."
        })
    }

    pub(super) fn notice(&self, site: &str) -> Option<String> {
        let (_, n) = self.failures.iter().find(|(s, n)| s == site && *n >= 2)?;
        Some(format!("{site} does not answer from here ({n} tries, also other addresses and apps). It will not be opened again in this task. If another site can have the answer, look it up there now without asking. The answer must name that site and say that {site} could not be reached. Reply done without an answer only when only {site} can have it."))
    }

    fn record_failure(&mut self, site: &str) {
        let n = self
            .failures
            .iter()
            .position(|(s, _)| s == site)
            .and_then(|i| self.failures.remove(i))
            .map_or(0, |(_, n)| n);
        if self.failures.len() == CAPACITY {
            self.failures.pop_front();
        }
        self.failures.push_back((site.to_owned(), n + 1));
    }

    pub(super) fn failed(&mut self) {
        self.address = None;
        if self.pending {
            self.pending = false;
        } else if self.failure_counted {
            return;
        }
        if self.search_page {
            self.search_failed = true;
        }
        let Some(site) = self.current.clone() else {
            return;
        };
        if self.failure_counted || (self.search_page && self.search_site_counted) {
            return;
        }
        self.record_failure(&site);
        self.failure_counted = true;
        self.search_site_counted |= self.search_page;
    }

    pub(super) fn acted(
        &mut self,
        command: &Command,
        address: Option<&str>,
        tab_click: bool,
        search: bool,
        in_bar: bool,
    ) {
        if super::input_command(command)
            && !matches!(command, Command::Move { .. } | Command::Scroll { .. })
        {
            self.cancel_completion = in_bar;
        }
        match command {
            Command::Type { text } | Command::Open { address: text } => {
                let open = matches!(command, Command::Open { .. });
                self.typed_address = (open || in_bar)
                    .then(|| screen_returns::address(command))
                    .flatten();
                self.typed = Some(if search {
                    Typed::Search
                } else {
                    Typed::Text(address.map(|host| site(host).to_owned()))
                });
                self.typed_in_bar = in_bar;
                if in_bar {
                    self.bar_typed = true;
                    self.unopened = address.map(|host| site(host).to_owned());
                }
                if open || (text.ends_with('\n') && !in_bar) {
                    self.own_tab |= open;
                    self.submit();
                }
            }
            Command::Key { keysyms } if keysyms.as_slice() == [KEY_Return] => self.submit(),
            Command::Key { keysyms } if address_shortcut(keysyms) => self.focus_bar(),
            Command::Key { keysyms } if reload(keysyms) => self.reload(),
            Command::Click {
                label: Some(label), ..
            } if plain_left_click(command)
                && (label.eq_ignore_ascii_case("reload")
                    || matches!(label.as_str(), "重新加载" | "刷新")) =>
            {
                self.reload()
            }
            Command::Key { keysyms } if changes_tab(keysyms) => self.leave(),
            _ if command.closes_window() || tab_click => self.leave(),
            Command::Key { keysyms } if keysyms.as_slice() == [KEY_Escape] && self.typed_in_bar => {
            }
            Command::Key { .. } | Command::Click { .. } | Command::Drag { .. } => {
                self.address = None;
                self.typed_address = None;
                self.typed = None;
                self.typed_in_bar = false;
            }
            _ => {}
        }
    }

    fn focus_bar(&mut self) {
        if let Some(address) = self.unopened.clone() {
            self.typed = Some(Typed::Text(Some(address)));
            self.typed_in_bar = true;
        } else if !self.typed_in_bar {
            self.typed = None;
        }
    }

    fn submit(&mut self) {
        self.address = self.typed_address.take();
        self.address_title = None;
        let in_bar = self.typed_in_bar;
        self.typed_in_bar = false;
        match self.typed.take() {
            Some(Typed::Text(site)) => {
                if in_bar {
                    self.bar_typed = false;
                    self.unopened = None;
                }
                self.current = site;
                self.pending = self.current.is_some();
                self.search_page = false;
                self.search_site_counted = false;
                self.failure_counted = false;
            }
            Some(Typed::Search) => {
                if in_bar {
                    self.bar_typed = false;
                    self.unopened = None;
                }
                self.current = None;
                self.pending = true;
                self.search_page = true;
                self.search_site_counted = false;
                self.failure_counted = false;
            }
            None => {}
        }
    }

    fn reload(&mut self) {
        self.typed = None;
        self.typed_in_bar = false;
        self.bar_typed = false;
        self.unopened = None;
        self.pending = true;
        self.failure_counted = false;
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
        if self.address.is_some() && !loading && !blank_tab(title) && !title.is_empty() {
            // Bind a submission to its first settled title. A later navigation
            // must not suppress a return to that address.
            let title = xxhash_rust::xxh64::xxh64(super::without_unread_count(title).as_bytes(), 0);
            if *self.address_title.get_or_insert(title) != title {
                self.address = None;
            }
        }
        let suffix = browser_suffix(title);
        let browser = suffix.is_some() || matches!(window, AppWindow::Browser);
        let web_app = matches!(window.focused(scene), AppWindow::WebApp { .. })
            || (matches!(window, AppWindow::WebApp { .. })
                && scene.window_count == 1
                && scene.blank
                && suffix.is_none());
        if web_app {
            let app = app.map(str::to_owned);
            if self.current != app {
                self.current = app;
                self.failure_counted = false;
            }
        }
        // Chrome can keep "New Tab" throughout a failed navigation, even
        // after the loading indicator stops. A title alone isn't a tab switch.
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
                    self.bar_typed = false;
                    self.unopened = None;
                    self.current = Some(key.to_owned());
                }
            }
        }
        if self.search_page && self.search_failed && !self.search_site_counted {
            if let Some(site) = key {
                self.record_failure(site);
                self.search_site_counted = true;
            }
        }
        if !self.known_page() || loading || scene.blank || (!web_app && !browser) {
            return;
        }
        // Chrome's sparse error page may look blank to the toolbar detector.
        // Only count a whole host, never a URL with a path or query.
        let bare = !tab.contains(['/', '?', '#', '@'])
            && self
                .current
                .as_deref()
                .is_some_and(|s| matches_host(s, key.unwrap_or(tab)));
        if web_error_title(tab) || bare {
            self.address = None;
            if self.pending {
                self.failed();
            }
        } else if !blank && address.is_none() && clean_page_title(tab).is_some() {
            if self.search_page {
                self.search_failed = false;
                self.search_page = false;
                self.search_site_counted = false;
            }
            if let Some(current) = &self.current {
                self.failures.retain(|(s, _)| s != current);
            }
            self.pending = false;
            self.bar_typed = false;
            self.unopened = None;
            if !web_app {
                self.current = None;
            }
        }
    }
}

impl TaskMachine {
    pub(super) fn web_app_named(&self, name: &str) -> Option<&WebApp> {
        self.web_apps.iter().find(|app| app.id == name).or_else(|| {
            if self.listed_apps.iter().any(|app| app.id == name) {
                return None;
            }
            let key = name.to_lowercase();
            self.web_apps
                .iter()
                .find(|app| app.name.as_ref().is_some_and(|n| n.to_lowercase() == key))
        })
    }

    fn app_for_site(&self, site: &str) -> Option<(&str, bool)> {
        // The initial list is capped. Before selection use the full inventory,
        // except for assistants whose list is also pruned on permission changes.
        let listed_only = self.assistant.is_some() || self.target != super::Target::None;
        let mut apps = self.web_apps.iter().filter_map(|app| {
            if app.site != site || (listed_only && !self.listed_apps.iter().any(|a| a.id == app.id))
            {
                return None;
            }
            Some((app.name.as_deref()?, app.running))
        });
        let app = apps.next()?;
        if apps.next().is_some() || self.sites.blocked(site) {
            return None;
        }
        Some(app)
    }

    pub(super) fn open_before_selection(&self, address: &str) -> String {
        let site = super::web_app_site(address);
        match site.as_deref().and_then(|site| self.app_for_site(site)) {
            Some((name, true)) => format!("Switch {name:?} first, then use open."),
            Some((name, false)) => format!("Start {name:?} first, then use open."),
            None => "Start a browser application first, then use open.".into(),
        }
    }

    pub(super) fn suggest_web_app(&mut self, address: &str) -> Option<String> {
        if !matches!(self.app_window, AppWindow::Browser)
            || (self.explicit_target && self.target.app_id() == self.cleanup.original.app_id())
        {
            return None;
        }
        let site = super::web_app_site(address)?;
        let (name, running) = self.app_for_site(&site)?;
        let action = if running { "switch" } else { "start" };
        let notice =
            format!("{name:?} is the application for this site. Use {action} {name:?}, then open.");
        self.web_apps_seen.insert(site).then_some(notice)
    }

    pub(super) fn site_refusal(&self, round: &Round, command: &Command) -> Option<CommandOutcome> {
        if self.sites.failures.is_empty() && !self.sites.search_failed {
            return None;
        }
        match command {
            Command::Start { name } | Command::Switch { name } => {
                let app = self.web_app_named(name)?;
                self.sites.blocked(&app.site).then(|| app.site.clone())
            }
            Command::Type { .. } | Command::Open { .. } => {
                let line = if let Command::Open { address } = command {
                    address
                } else {
                    self.address_in_bar(round, command, round.next_sequence)?
                };
                let Some(host) = host(line) else {
                    return if search_words(line) {
                        self.sites
                            .search_refusal()
                            .map(CommandOutcome::SearchUnavailable)
                    } else {
                        None
                    };
                };
                let site = site(&host);
                self.sites.blocked(site).then(|| site.to_owned())
            }
            Command::Key { keysyms }
                if keysyms.as_slice() == [KEY_Return] && self.bar_key_before_enter(round) =>
            {
                self.sites.bar_blocked().map(str::to_owned)
            }
            // The picture describes the page *before* this reply's inputs.
            // An earlier queued Enter or click may already be taking us away.
            Command::Wait { ms } if *ms > 1000 && round.input_lines_seen == 0 => {
                self.sites.blocked_page().map(str::to_owned)
            }
            Command::Key { keysyms } if reload(keysyms) && round.input_lines_seen == 0 => {
                self.sites.blocked_page().map(str::to_owned)
            }
            _ => None,
        }
        .map(CommandOutcome::Unreachable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn browser_scene(title: &str) -> SceneState {
        SceneState {
            focused_window_title: Some(title.into()),
            focused_window_key: Some(uuid::Uuid::from_u128(1)),
            window_count: 1,
            ..SceneState::default()
        }
    }

    #[test]
    fn a_redirect_does_not_start_a_new_failure_submission() {
        let mut sites = Sites::default();
        let command = Command::Type {
            text: "https://example.org/\n".into(),
        };
        sites.acted(&command, Some("example.org"), false, false, false);
        sites.failed();
        let scene = browser_scene("other.net - Google Chrome");
        let window = AppWindow::Browser;
        for _ in 0..3 {
            sites.observe(&scene, &window, None, false, false);
            sites.failed();
        }
        assert!(!sites.blocked("example.org"));
        assert!(!sites.blocked("other.net"));
    }
}
