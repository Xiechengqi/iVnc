//! Private, single-threaded GTK entry point of the iVnc executable. Loading
//! the Linux WebKitGTK ABI here keeps GTK out of the compositor and lets the
//! rest of iVnc run on machines without a web view.
mod downloads;
mod navigation;

use crate::apps::{
    desktop,
    web_config::{self, WebConfig},
};
use ::gstreamer::glib::{
    self, gobject_ffi::GObject, prelude::*, translate::from_glib_none, Object,
};
use std::rc::Rc;
use std::{
    env,
    ffi::{c_char, c_int, c_void, CStr, CString},
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    ptr,
    sync::OnceLock,
};

type Obj = *mut GObject;
type Str = *const c_char;

// GTK 3 and WebKitGTK 4.1 C ABI. GTK is a dependency of libwebkit2gtk-4.1.
// Keep the library loaded until process exit: GObject registers its types
// globally, and signal callbacks can run until the last window is destroyed.
macro_rules! webkit_api {
    ($api:ident, $($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?),* $(,)?) => {
        struct $api {
            _library: libloading::Library,
            $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
        }
        impl $api {
            fn load() -> Result<Self, libloading::Error> {
                // SAFETY: We load only the 4.1 ABI and resolve every required
                // function with its C signature before using any of them.
                unsafe {
                    let lib = libloading::Library::new("libwebkit2gtk-4.1.so.0")?;
                    Ok(Self {
                        $($name: *lib.get(concat!(stringify!($name), "\0").as_bytes())?,)*
                        _library: lib,
                    })
                }
            }
        }
    };
}

mod content;

webkit_api! { WebKit,
    webkit_get_major_version: fn() -> u32,
    webkit_get_minor_version: fn() -> u32,
    gtk_init_check: fn(*mut c_int, *mut *mut *mut c_char) -> c_int,
    gtk_window_new: fn(c_int) -> Obj,
    gtk_window_maximize: fn(Obj),
    gtk_window_set_transient_for: fn(Obj, Obj),
    gtk_box_new: fn(c_int, c_int) -> Obj,
    gtk_box_pack_start: fn(Obj, Obj, c_int, c_int, u32),
    gtk_label_new: fn(Str) -> Obj,
    gtk_button_new_with_label: fn(Str) -> Obj,
    gdk_event_get_keyval: fn(*const c_void, *mut u32) -> c_int,
    gdk_event_get_state: fn(*const c_void, *mut u32) -> c_int,
    gtk_container_add: fn(Obj, Obj),
    gtk_widget_show_all: fn(Obj),
    gtk_widget_destroy: fn(Obj),
    gtk_widget_grab_focus: fn(Obj),
    webkit_web_context_get_default: fn() -> Obj,
    webkit_web_context_set_sandbox_enabled: fn(Obj, c_int),
    webkit_web_context_get_website_data_manager: fn(Obj) -> Obj,
    webkit_website_data_manager_get_cookie_manager: fn(Obj) -> Obj,
    webkit_cookie_manager_set_persistent_storage: fn(Obj, Str, c_int),
    webkit_network_proxy_settings_new: fn(Str, *const Str) -> *mut c_void,
    webkit_network_proxy_settings_free: fn(*mut c_void),
    webkit_website_data_manager_set_network_proxy_settings: fn(Obj, c_int, *mut c_void),
    webkit_web_view_new: fn() -> Obj,
    webkit_user_content_manager_new: fn() -> Obj,
    webkit_permission_request_deny: fn(Obj),
    webkit_download_cancel: fn(Obj),
    webkit_download_set_destination: fn(Obj, Str),
    webkit_download_get_response: fn(Obj) -> Obj,
    webkit_download_get_received_data_length: fn(Obj) -> u64,
    webkit_uri_response_get_content_length: fn(Obj) -> u64,
    webkit_uri_response_get_uri: fn(Obj) -> Str,
    webkit_web_view_get_settings: fn(Obj) -> Obj,
    webkit_settings_set_user_agent: fn(Obj,Str),
    webkit_web_view_reload: fn(Obj),
    webkit_web_view_can_go_back: fn(Obj) -> c_int,
    webkit_web_view_can_go_forward: fn(Obj) -> c_int,
    webkit_web_view_go_back: fn(Obj),
    webkit_web_view_go_forward: fn(Obj),
    webkit_navigation_policy_decision_get_navigation_action: fn(Obj) -> *mut c_void,
    webkit_navigation_action_get_request: fn(*mut c_void) -> Obj,
    webkit_response_policy_decision_get_request: fn(Obj) -> Obj,
    webkit_uri_request_get_uri: fn(Obj) -> Str,
    webkit_uri_request_get_http_method: fn(Obj) -> Str,
    webkit_policy_decision_ignore: fn(Obj),
    webkit_web_view_load_uri: fn(Obj, Str),
}

fn api() -> Result<&'static WebKit, String> {
    static API: OnceLock<Result<WebKit, String>> = OnceLock::new();
    API.get_or_init(|| WebKit::load().map_err(|e| format!("WebKitGTK 4.1 unavailable: {e}")))
        .as_ref()
        .map_err(Clone::clone)
}

fn string(ptr: Str) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // All callers pass strings owned by WebKit on the GTK thread.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

fn tr(zh: &'static str, en: &'static str) -> &'static str {
    static CHINESE: OnceLock<bool> = OnceLock::new();
    if *CHINESE.get_or_init(|| {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|key| env::var(key).ok().filter(|v| !v.is_empty()))
            .is_some_and(|s| s.starts_with("zh"))
    }) {
        zh
    } else {
        en
    }
}

pub fn check() -> Result<(), String> {
    api().map(|_| ())
}

fn prepare_storage() -> Result<CString, String> {
    let home = PathBuf::from(env::var_os("HOME").ok_or("Missing application HOME")?);
    if !home.is_absolute() {
        return Err("Application HOME must be absolute".into());
    }
    // GLib caches XDG paths on first use. Override inherited paths before
    // loading the library so even two views of the same origin stay isolated.
    let data = home.join(".local/share");
    env::set_var("XDG_DATA_HOME", &data);
    env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    env::set_var("XDG_CACHE_HOME", home.join(".cache"));
    let dir = data.join("ivnc-web");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|e| format!("Cannot prepare WebKit data directory: {e}"))?;
    CString::new(dir.join("cookies.sqlite").as_os_str().as_encoded_bytes())
        .map_err(|e| e.to_string())
}

fn prepare_renderer(webkit: &WebKit) {
    // Smithay uses CPU buffers here. On WebKit 2.52+ prefer the shared-memory
    // backing store, which also keeps the video compositing path available.
    if [
        "WEBKIT_DMABUF_RENDERER_FORCE_SHM",
        "WEBKIT_DISABLE_DMABUF_RENDERER",
        "WEBKIT_DISABLE_COMPOSITING_MODE",
    ]
    .iter()
    .any(|key| env::var_os(key).is_some())
    {
        return;
    }
    // SAFETY: These version getters require no GTK initialization.
    let version = unsafe {
        (
            (webkit.webkit_get_major_version)(),
            (webkit.webkit_get_minor_version)(),
        )
    };
    if version >= (2, 52) {
        env::set_var("WEBKIT_DMABUF_RENDERER_FORCE_SHM", "1");
    } else {
        env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        env::set_var("WEBKIT_DISABLE_COMPOSITING_MODE", "1");
    }
}

impl WebKit {
    fn configure(&self, cookies: &CString, proxy: Option<&str>) -> Result<(), String> {
        const SQLITE: c_int = 1;
        const CUSTOM_PROXY: c_int = 2;
        // SAFETY: GTK was initialized on this thread. The default context
        // owns its data and cookie managers. WebKit copies both settings.
        unsafe {
            let context = (self.webkit_web_context_get_default)();
            // The GTK 3 API can default to an unsandboxed web process.
            // Make the request before WebKit creates its first web process.
            (self.webkit_web_context_set_sandbox_enabled)(context, 1);
            let data = (self.webkit_web_context_get_website_data_manager)(context);
            let manager = (self.webkit_website_data_manager_get_cookie_manager)(data);
            (self.webkit_cookie_manager_set_persistent_storage)(manager, cookies.as_ptr(), SQLITE);
            if let Some(proxy) = proxy {
                let uri = CString::new(desktop::browser_proxy(proxy)).map_err(|e| e.to_string())?;
                let settings = (self.webkit_network_proxy_settings_new)(uri.as_ptr(), ptr::null());
                if settings.is_null() {
                    return Err("Invalid WebKit proxy URL".into());
                }
                (self.webkit_website_data_manager_set_network_proxy_settings)(
                    data,
                    CUSTOM_PROXY,
                    settings,
                );
                (self.webkit_network_proxy_settings_free)(settings);
            }
        }
        Ok(())
    }

    fn permissions(&'static self, view: &Object) {
        let settings: Object =
            unsafe { from_glib_none((self.webkit_web_view_get_settings)(view.as_ptr())) };
        for key in ["enable-media-stream", "enable-webrtc"] {
            if settings.find_property(key).is_some() {
                settings.set_property(key, true);
            }
        }
        view.connect_local("permission-request", false, move |args| {
            let Ok(request) = args[1].get::<Object>() else {
                return Some(false.to_value());
            };
            if request.type_().name() == "WebKitUserMediaPermissionRequest" {
                eprintln!("[iVnc] Media permission denied: WebKitGTK 4.1 cannot verify the requesting frame");
            }
            // WebKitGTK 4.1 exposes device kinds, but no authenticated requesting
            // frame or origin. The top-level URI and a separate permission-state
            // query cannot identify an iframe. Never prompt a shared viewer.
            unsafe { (self.webkit_permission_request_deny)(request.as_ptr()); }
            Some(true.to_value())
        });
    }

    // The top-level GTK window owns its child. Popup views must be related to
    // their opener so a sign-in flow can use window.opener and window.close().
    fn window(
        &'static self,
        start: &str,
        config: Rc<WebConfig>,
        parent: Option<(&Object, &Object)>,
    ) -> (Object, Object) {
        // SAFETY: Called on the GTK thread. from_glib_none takes a reference
        // to the GtkWindow and sinks the new view's floating reference.
        let (window, view): (Object, Object) = unsafe {
            let window = (self.gtk_window_new)(0); // GTK_WINDOW_TOPLEVEL
            let view = if let Some((owner, opener)) = parent {
                (self.gtk_window_set_transient_for)(window, owner.as_ptr());
                // A related view retains the opener's session. Give it its own
                // content manager so sign-in windows never inherit user code.
                let manager: Object =
                    glib::translate::from_glib_full((self.webkit_user_content_manager_new)());
                Object::builder_with_type(opener.type_())
                    .property("related-view", opener)
                    .property("user-content-manager", manager)
                    .build()
            } else {
                from_glib_none((self.webkit_web_view_new)())
            };
            (from_glib_none(window), view)
        };

        window.set_property("decorated", parent.is_some());
        view.bind_property("title", &window, "title").build();
        let weak = window.downgrade();
        view.connect_local("close", false, move |_| {
            if let Some(window) = weak.upgrade() {
                // SAFETY: The weak reference was upgraded on the GTK thread.
                unsafe { (self.gtk_widget_destroy)(window.as_ptr()) };
            }
            None
        });
        let start = start.to_owned();
        if let Some(agent) = config.user_agent.as_ref() {
            let agent = CString::new(agent.as_str()).unwrap();
            unsafe {
                (self.webkit_settings_set_user_agent)(
                    (self.webkit_web_view_get_settings)(view.as_ptr()),
                    agent.as_ptr(),
                )
            }
        }
        self.permissions(&view);
        let settings_error = parent.is_none() && !content::install(&view, &start, &config);
        let content = self.navigation(&window, &view, &start, config.clone(), parent.is_none());
        if settings_error {
            self.warning(
                &content,
                tr(
                    "部分站点设置未生效，请检查应用日志",
                    "Some site settings could not be applied. Check the app log.",
                ),
            );
        }
        let weak = window.downgrade();
        view.connect_local("create", false, move |args| {
            let owner = weak.upgrade();
            let opener = args[0].get::<Object>().ok();
            let popup = owner.zip(opener).map(|(owner, opener)| {
                self.window(&start, config.clone(), Some((&owner, &opener)))
                    .1
            });
            Some(popup.to_value())
        });
        if parent.is_some() {
            let weak = window.downgrade();
            view.connect_local("ready-to-show", false, move |_| {
                if let Some(window) = weak.upgrade() {
                    // SAFETY: Only a live GtkWindow reaches this callback.
                    unsafe { (self.gtk_widget_show_all)(window.as_ptr()) };
                }
                None
            });
        }
        // SAFETY: Both objects are live GTK widgets of the expected types.
        unsafe {
            (self.gtk_container_add)(window.as_ptr(), content.as_ptr());
            (self.gtk_window_maximize)(window.as_ptr());
        }
        (window, view)
    }
}

pub fn run(url: &str) -> Result<(), String> {
    desktop::validate_web_url(url)?;
    let home = PathBuf::from(env::var_os("HOME").ok_or("Missing application HOME")?);
    let revision = env::var_os("IVNC_WEB_CONFIG")
        .unwrap_or_default()
        .into_string()
        .map_err(|_| "Invalid web app configuration revision")?;
    env::remove_var("IVNC_WEB_CONFIG");
    let config = Rc::new(web_config::read_snapshot(
        home.parent().ok_or("Invalid HOME")?,
        &revision,
        url,
    )?);
    let url = CString::new(url).map_err(|e| e.to_string())?;
    let proxy = env::var("IVNC_WEB_PROXY").ok().filter(|v| !v.is_empty());
    env::remove_var("IVNC_WEB_PROXY");
    desktop::validate_proxy(proxy.as_deref())?;
    let cookies = prepare_storage()?;
    // /proc/self/exe and the installed launcher can have different basenames.
    // WebKit uses GLib's program name to choose its default storage directory.
    glib::set_prgname(Some("ivnc-web"));
    let webkit = api()?;
    prepare_renderer(webkit);
    // SAFETY: This entry point runs before the server, Tokio or GStreamer
    // initialize. GTK permits null argc/argv when no options should be parsed.
    if unsafe { (webkit.gtk_init_check)(ptr::null_mut(), ptr::null_mut()) } == 0 {
        return Err("Failed to initialize Wayland platform for WebKitGTK".into());
    }
    webkit.configure(&cookies, proxy.as_deref())?;
    let main_loop = glib::MainLoop::new(None, false);
    let (window, view) = webkit.window(url.to_str().unwrap(), config, None);
    let handle = main_loop.clone();
    window.connect_local("destroy", false, move |_| {
        handle.quit();
        None
    });
    // Let the existing supervisor handle restart backoff if WebKit loses
    // its renderer. An empty GtkWindow would otherwise look healthy forever.
    let handle = main_loop.clone();
    view.connect_local("web-process-terminated", false, move |_| {
        eprintln!("[iVnc] WebKit web process terminated");
        handle.quit();
        None
    });
    // SAFETY: Both GTK objects and the nul-terminated URI remain alive
    // until the main loop exits, and all GTK operations use the main thread.
    unsafe {
        (webkit.gtk_widget_show_all)(window.as_ptr());
        (webkit.gtk_widget_grab_focus)(view.as_ptr());
        (webkit.webkit_web_view_load_uri)(view.as_ptr(), url.as_ptr());
    }
    main_loop.run();
    Ok(())
}
