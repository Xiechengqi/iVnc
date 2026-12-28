//! Operations on the focused native view. The page never receives a native API.
use super::*;
use glib::{gobject_ffi, translate::ToGlibPtr, Value};
use std::{cell::RefCell, rc::Rc};

// Only WebKitGTK 2.40+ can distinguish a top-level response from a
// subresource. Earlier versions still report navigation actions, including
// redirects. Do not block ordinary subresources based on a navigation rule.
fn main_response(api: &WebKit, decision: Obj) -> bool {
    type IsMain = unsafe extern "C" fn(Obj) -> c_int;
    static IS_MAIN: OnceLock<Option<IsMain>> = OnceLock::new();
    let is_main = IS_MAIN.get_or_init(|| unsafe {
        api._library
            .get::<IsMain>(b"webkit_response_policy_decision_is_main_frame_main_resource\0")
            .ok()
            .map(|symbol| *symbol)
    });
    // SAFETY: The caller passes a response decision. The library stays loaded.
    is_main.is_some_and(|check| unsafe { check(decision) != 0 })
}

pub(super) fn enum_arg(arg: &Value) -> i32 {
    // SAFETY: Only used for the enum parameters of WebKit signals.
    unsafe { gobject_ffi::g_value_get_enum(arg.to_glib_none().0) }
}

fn key_action(arg: &Value) -> Option<Action> {
    let api = api().ok()?;
    let (mut key, mut state) = (0, 0);
    // SAFETY: key-press-event has a borrowed GdkEventKey for this callback.
    unsafe {
        let event = gobject_ffi::g_value_get_boxed(arg.to_glib_none().0);
        if (api.gdk_event_get_keyval)(event, &mut key) == 0
            || (api.gdk_event_get_state)(event, &mut state) == 0
        {
            return None;
        }
    }
    // Ignore lock states, not shift/control/alt/super.
    match (key, state & (1 | 4 | 8 | (1 << 26) | (1 << 28))) {
        (0xffc2, 0) | (0x72 | 0x52, 4) => Some(Action::Reload),
        (0xff51, 8) => Some(Action::Back),
        (0xff53, 8) => Some(Action::Forward),
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum Action {
    Back,
    Forward,
    Reload,
    OpenHere,
}

#[derive(Default)]
struct Load {
    get: Option<String>,
    retry: Option<String>,
    pending: Option<String>,
    blocked: bool,
}

struct Navigation {
    view: glib::WeakRef<Object>,
    bar: Object,
    label: Object,
    retry: Object,
    open: Object,
    start: String,
    config: Rc<WebConfig>,
    load: RefCell<Load>,
}

fn canonical(url: &str) -> Option<String> {
    desktop::validate_web_url(url).ok()?;
    Some(reqwest::Url::parse(url).ok()?.to_string())
}

fn host(url: &str) -> String {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default()
}

impl Navigation {
    fn notice(&self, message: &str, url: &str, retry: Option<String>) {
        self.load.borrow_mut().pending = None;
        self.open.set_property("visible", false);
        self.retry.set_property(
            "label",
            if retry.as_deref() == Some(&self.start) && canonical(url) != canonical(&self.start) {
                tr("返回启动页", "Open start page")
            } else {
                tr("重试", "Retry")
            },
        );
        self.retry.set_property("visible", retry.is_some());
        self.load.borrow_mut().retry = retry;
        self.label
            .set_property("label", format!("{}  {}", message, host(url)));
        self.bar.set_property("visible", true);
    }

    // Top-level links normally navigate in place. A remaining new-window
    // request can also come from an iframe. WebKitGTK 4.1 can't identify
    // the issuing frame, so don't promote it to top-level navigation silently.
    fn new_window(&self, api: &WebKit, action: *mut c_void) {
        // Don't swap a destination under a user who is about to confirm.
        if self.load.borrow().pending.is_some() {
            return;
        }
        // SAFETY: The signal owns the navigation action and its request.
        // Copy only the URI, never retain pointers or replay a submission.
        let (url, method) = unsafe {
            if action.is_null() || (api.webkit_navigation_action_is_user_gesture)(action) == 0 {
                return;
            }
            let request = (api.webkit_navigation_action_get_request)(action);
            if request.is_null() {
                return;
            }
            (
                string((api.webkit_uri_request_get_uri)(request)),
                string((api.webkit_uri_request_get_http_method)(request)),
            )
        };
        if !self.config.allows(&self.start, &url) {
            self.notice(tr("已拦截未允许的网页", "Navigation blocked"), &url, None);
        } else if let Some(origin) = web_config::origin(&url).filter(|_| method == "GET") {
            let prompt = tr("在当前页打开链接？", "Open link in this page?");
            self.notice(&format!("{prompt}  {origin}"), "", None);
            self.load.borrow_mut().pending = Some(url);
            self.open.set_property("visible", true);
        } else {
            self.notice(
                tr(
                    "无法在当前页打开此请求",
                    "Cannot open this request in the current page",
                ),
                &url,
                None,
            );
        }
    }

    fn failure(&self, url: &str, tls: bool) {
        if self.load.borrow().blocked {
            return;
        }
        let message = if tls {
            tr("无法验证网站证书", "Cannot verify this site's certificate")
        } else {
            tr(
                "无法打开网页，请检查网络或代理",
                "Cannot open page. Check your network or proxy.",
            )
        };
        let retry = canonical(url)
            .filter(|u| Some(u) == self.load.borrow().get.as_ref())
            .unwrap_or_else(|| self.start.clone());
        self.notice(message, url, Some(retry));
    }

    fn navigate(&self, api: &WebKit, action: Action) {
        let Some(view) = self.view.upgrade() else {
            return;
        };
        let ptr = view.as_ptr();
        // SAFETY: The GTK thread holds a strong reference throughout.
        unsafe {
            match action {
                Action::Back if (api.webkit_web_view_can_go_back)(ptr) != 0 => {
                    (api.webkit_web_view_go_back)(ptr)
                }
                Action::Forward if (api.webkit_web_view_can_go_forward)(ptr) != 0 => {
                    (api.webkit_web_view_go_forward)(ptr)
                }
                Action::OpenHere => {
                    let pending = self.load.borrow_mut().pending.take();
                    if let Some(uri) = pending.and_then(|url| CString::new(url).ok()) {
                        self.bar.set_property("visible", false);
                        (api.webkit_web_view_load_uri)(ptr, uri.as_ptr());
                    }
                }
                Action::Reload => {
                    let retry = self.load.borrow_mut().retry.take();
                    if let Some(url) = retry {
                        self.retry.set_property("sensitive", false);
                        if let Ok(uri) = CString::new(url) {
                            (api.webkit_web_view_load_uri)(ptr, uri.as_ptr());
                        }
                    } else if !self.bar.property::<bool>("visible") {
                        (api.webkit_web_view_reload)(ptr);
                    }
                }
                _ => (),
            }
            (api.gtk_widget_grab_focus)(ptr);
        }
    }

    fn policy(&self, api: &WebKit, decision: &Object, kind: i32) -> bool {
        // SAFETY: WebKitPolicyDecisionType selects the subclass. Requests
        // and navigation actions are borrowed for the duration of the signal.
        let (url, method) = unsafe {
            let d = decision.as_ptr();
            let request = match kind {
                1 => {
                    self.new_window(
                        api,
                        (api.webkit_navigation_policy_decision_get_navigation_action)(d),
                    );
                    (api.webkit_policy_decision_ignore)(d);
                    return true;
                }
                0 => {
                    let action = (api.webkit_navigation_policy_decision_get_navigation_action)(d);
                    (api.webkit_navigation_action_get_request)(action)
                }
                2 if main_response(api, d) => (api.webkit_response_policy_decision_get_request)(d),
                _ => return false,
            };
            (
                string((api.webkit_uri_request_get_uri)(request)),
                string((api.webkit_uri_request_get_http_method)(request)),
            )
        };
        if !self.config.allows(&self.start, &url) {
            unsafe {
                (api.webkit_policy_decision_ignore)(decision.as_ptr());
            }
            self.load.borrow_mut().blocked = true;
            self.notice(tr("已拦截未允许的网页", "Navigation blocked"), &url, None);
            return true;
        }
        self.load.borrow_mut().get = if method == "GET" {
            canonical(&url)
        } else {
            None
        };
        false
    }
}

impl WebKit {
    pub(super) fn row(&self, vertical: bool) -> Object {
        unsafe {
            from_glib_none((self.gtk_box_new)(
                vertical as i32,
                if vertical { 0 } else { 6 },
            ))
        }
    }
    pub(super) fn button(&self, label: &str) -> Object {
        let label = CString::new(label).unwrap();
        let button: Object =
            unsafe { from_glib_none((self.gtk_button_new_with_label)(label.as_ptr())) };
        // Hidden buttons must not keep the keyboard after a click.
        button.set_property("focus-on-click", false);
        button
    }
    pub(super) fn label(&self) -> Object {
        let label: Object = unsafe { from_glib_none((self.gtk_label_new)(ptr::null())) };
        label.set_property("wrap", true);
        label.set_property("max-width-chars", 56i32);
        label
    }
    pub(super) fn pack(&self, row: &Object, child: &Object, expand: bool) {
        unsafe { (self.gtk_box_pack_start)(row.as_ptr(), child.as_ptr(), expand as i32, 1, 0) }
    }

    pub(super) fn warning(&self, content: &Object, text: &str) {
        let row = self.row(false);
        let label = self.label();
        label.set_property("label", text);
        self.pack(&row, &label, true);
        let button = self.button("×");
        self.pack(&row, &button, false);
        let weak = row.downgrade();
        button.connect_local("clicked", false, move |_| {
            weak.upgrade()?.set_property("visible", false);
            None
        });
        self.pack(content, &row, false);
    }

    pub(super) fn navigation(
        &'static self,
        window: &Object,
        view: &Object,
        start: &str,
        config: Rc<WebConfig>,
    ) -> Object {
        let content = self.row(true);
        let bar = self.row(false);
        bar.set_property("margin", 8i32);
        let label = self.label();
        let retry = self.button(tr("重试", "Retry"));
        let open = self.button(tr("在此打开", "Open here"));
        let back = self.button(tr("后退", "Back"));
        let dismiss = self.button("×");
        self.pack(&bar, &label, true);
        for button in [&back, &retry, &open, &dismiss] {
            self.pack(&bar, button, false);
        }
        unsafe { (self.gtk_widget_show_all)(bar.as_ptr()) };
        bar.set_property("no-show-all", true);
        bar.set_property("visible", false);
        self.pack(&content, &bar, false);
        self.downloads(&content, view);
        self.pack(&content, view, true);
        let nav = Rc::new(Navigation {
            view: view.downgrade(),
            bar,
            label,
            retry,
            open,
            start: start.into(),
            config,
            load: Default::default(),
        });
        for (btn, action) in [
            (&back, Action::Back),
            (&nav.retry, Action::Reload),
            (&nav.open, Action::OpenHere),
        ] {
            let weak = Rc::downgrade(&nav);
            btn.connect_local("clicked", false, move |_| {
                if let Some(nav) = weak.upgrade() {
                    nav.navigate(self, action);
                }
                None
            });
        }
        let weak = Rc::downgrade(&nav);
        dismiss.connect_local("clicked", false, move |_| {
            if let Some(nav) = weak.upgrade() {
                nav.load.borrow_mut().pending = None;
                nav.bar.set_property("visible", false);
                if let Some(view) = nav.view.upgrade() {
                    unsafe {
                        (self.gtk_widget_grab_focus)(view.as_ptr());
                    }
                }
            }
            None
        });
        // Some window.open paths reach create without NEW_WINDOW_ACTION.
        // A typed null declines creation. Never return the original view,
        // which WebKit expects to be a fresh, related browsing context.
        let n = nav.clone();
        let view_type = view.type_();
        view.connect_local("create", false, move |args| {
            let action = unsafe { gobject_ffi::g_value_get_boxed(args[1].to_glib_none().0) };
            n.new_window(self, action);
            Some(Value::from_type(view_type))
        });
        let n = nav.clone();
        view.connect_local("close", false, move |_| {
            n.notice(
                tr(
                    "当前应用只有一个页面，可使用后退返回",
                    "This app has one page. Use Back to return.",
                ),
                "",
                None,
            );
            None
        });
        let n = nav.clone();
        window.connect_local("key-press-event", false, move |args| {
            let action = key_action(&args[1]);
            if let Some(a) = action {
                n.navigate(self, a);
            }
            Some(action.is_some().to_value())
        });
        let n = nav.clone();
        view.connect_local("decide-policy", false, move |args| {
            let handled = args[1]
                .get::<Object>()
                .is_ok_and(|d| n.policy(self, &d, enum_arg(&args[2])));
            Some(handled.to_value())
        });
        let n = nav.clone();
        view.connect_local("load-changed", false, move |args| {
            if enum_arg(&args[1]) == 0 {
                // WEBKIT_LOAD_STARTED, not FINISHED after a failure.
                n.bar.set_property("visible", false);
                n.retry.set_property("sensitive", true);
                let mut load = n.load.borrow_mut();
                load.retry = None;
                load.pending = None;
                load.blocked = false;
            }
            None
        });
        let n = nav.clone();
        view.connect_local("load-failed-with-tls-errors", false, move |args| {
            n.failure(&args[1].get::<String>().unwrap_or_default(), true);
            // Keep TLS verification enabled. Suppress the generic follow-up.
            Some(true.to_value())
        });
        view.connect_local("load-failed", false, move |args| {
            // SAFETY: GError is borrowed from the load-failed signal.
            let error = unsafe {
                &*gobject_ffi::g_value_get_boxed(args[3].to_glib_none().0)
                    .cast::<glib::ffi::GError>()
            };
            let domain =
                unsafe { CStr::from_ptr(glib::ffi::g_quark_to_string(error.domain)) }.to_bytes();
            let cancelled = matches!(
                (domain, error.code),
                (b"WebKitNetworkError", 302)
                    | (b"WebKitPolicyError", 102)
                    | (b"WebKitPluginError", 203 | 204)
                    | (b"g-io-error-quark", 19)
            );
            if !cancelled {
                nav.failure(&args[2].get::<String>().unwrap_or_default(), false);
            }
            Some(true.to_value())
        });
        content
    }
}
