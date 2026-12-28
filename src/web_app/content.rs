//! Single-window navigation and optional site customization. No native bridge.
use super::*;
use glib::translate::{from_glib_full, ToGlibPtr};
use sha2::{Digest, Sha256};
use std::{cell::Cell, fs, time::Duration};

type Handle = *mut c_void;
type Ready = unsafe extern "C" fn(Obj, Handle, Handle);
type Finish = unsafe extern "C" fn(Obj, Handle, *mut *mut glib::ffi::GError) -> Handle;

webkit_api! { Scripts,
    webkit_user_script_new: fn(Str, c_int, c_int, *const Str, *const Str) -> Handle,
    webkit_user_script_new_for_world: fn(Str, c_int, c_int, Str, *const Str, *const Str) -> Handle,
    webkit_user_content_manager_add_script: fn(Obj,Handle),
    webkit_user_script_unref: fn(Handle),
}

webkit_api! { Filters,
    webkit_user_content_filter_store_new: fn(Str) -> Obj,
    webkit_user_content_filter_store_load: fn(Obj,Str,Handle,Ready,Handle),
    webkit_user_content_filter_store_save: fn(Obj,Str,*mut glib::ffi::GBytes,Handle,Ready,Handle),
    webkit_user_content_filter_store_load_finish: fn(Obj,Handle,*mut *mut glib::ffi::GError) -> Handle,
    webkit_user_content_filter_store_save_finish: fn(Obj,Handle,*mut *mut glib::ffi::GError) -> Handle,
    webkit_user_content_manager_add_filter: fn(Obj,Handle),
    webkit_user_content_filter_unref: fn(Handle),
}

pub(super) fn install(view: &Object, start: &str, config: &WebConfig) -> bool {
    let manager: Object = view.property("user-content-manager");
    let mut ok = install_navigation(&manager);
    if !ok {
        eprintln!("[iVnc] Single-window navigation script unavailable");
    }
    if (config.js.is_some() || config.css.is_some()) && !install_script(&manager, start, config) {
        eprintln!("[iVnc] WebKit user scripts are unavailable");
        ok = false;
    }
    if config.block_ads && !install_filter(&manager) {
        eprintln!("[iVnc] WebKit ad filter could not be updated");
        ok = false;
    }
    ok
}

fn install_navigation(manager: &Object) -> bool {
    let Ok(api) = Scripts::load() else {
        return false;
    };
    // Top frame, document start, page world. This fixed script has no site
    // settings or privileges. Custom code stays in its own world below.
    let source = concat!(include_str!("single_window.js"), "\0");
    unsafe {
        let script =
            (api.webkit_user_script_new)(source.as_ptr().cast(), 1, 0, ptr::null(), ptr::null());
        if script.is_null() {
            return false;
        }
        (api.webkit_user_content_manager_add_script)(manager.as_ptr(), script);
        (api.webkit_user_script_unref)(script);
    }
    true
}

fn install_script(manager: &Object, start: &str, config: &WebConfig) -> bool {
    let Some(origin) = web_config::origin(start) else {
        return false;
    };
    let Ok(api) = Scripts::load() else {
        return false;
    };
    // URL pattern matching alone can ignore port numbers. Check the actual
    // document origin inside a separate JS world, before evaluating ANY user code.
    // JSON strings keep syntax errors and closing braces inside the user script.
    let source = format!(
        r#"(() => {{
        if (location.origin !== {} || !/^https?:$/.test(location.protocol) ||
            window !== window.top || window.opener) return;
        const css = {};
        if (css) {{
            const style = document.createElement('style');
            style.textContent = css;
            (document.head || document.documentElement).appendChild(style);
        }}
        const script = {};
        if (script) (0, eval)(script);
    }})()"#,
        serde_json::json!(origin),
        serde_json::json!(config.css),
        serde_json::json!(config.js)
    );
    let source = CString::new(source).unwrap();
    // SAFETY: 1 = top frame, 1 = document end. The manager takes a reference.
    unsafe {
        let script = (api.webkit_user_script_new_for_world)(
            source.as_ptr(),
            1,
            1,
            c"ivnc-site".as_ptr(),
            ptr::null(),
            ptr::null(),
        );
        if script.is_null() {
            return false;
        }
        (api.webkit_user_content_manager_add_script)(manager.as_ptr(), script);
        (api.webkit_user_script_unref)(script);
    }
    true
}

// Small, locally maintained rules for ad serving hosts. No list downloads.
// The compiled cache key changes with the serialized rules.
fn rules() -> Vec<u8> {
    let domains = [
        "doubleclick.net",
        "googlesyndication.com",
        "googleadservices.com",
        "adnxs.com",
        "adsrvr.org",
        "adservice.google.com",
        "amazon-adsystem.com",
        "ads.yahoo.com",
        "ads.twitter.com",
        "ads.linkedin.com",
        "taboola.com",
        "outbrain.com",
    ];
    let rules = domains
        .iter()
        .map(|host| {
            let pattern = format!(r"^https?://([^/]+\.)?{}[/:]", host.replace('.', r"\."));
            serde_json::json!({
                "trigger": { "url-filter": pattern },
                "action": { "type": "block" }
            })
        })
        .collect::<Vec<_>>();
    serde_json::to_vec(&rules).unwrap()
}

struct Pending {
    finish: Finish,
    loop_: glib::MainLoop,
    result: Rc<Cell<Handle>>,
    unref: unsafe extern "C" fn(Handle),
    timed_out: Rc<Cell<bool>>,
}

// SAFETY: GIO gives this callback ownership of exactly one Box on the GTK thread.
unsafe extern "C" fn ready(store: Obj, result: Handle, user: Handle) {
    let work = unsafe { Box::from_raw(user.cast::<Pending>()) };
    let filter = unsafe { (work.finish)(store, result, ptr::null_mut()) };
    if work.timed_out.get() {
        if !filter.is_null() {
            unsafe { (work.unref)(filter) };
        }
    } else {
        work.result.set(filter);
        work.loop_.quit();
    }
}

impl Filters {
    fn attach(
        &'static self,
        store: &Object,
        manager: &Object,
        key: &str,
        source: Option<&[u8]>,
    ) -> bool {
        let key = CString::new(key).unwrap();
        let loop_ = glib::MainLoop::new(None, false);
        let result = Rc::new(Cell::new(ptr::null_mut()));
        let timed_out = Rc::new(Cell::new(false));
        let work = Box::new(Pending {
            finish: if source.is_some() {
                self.webkit_user_content_filter_store_save_finish
            } else {
                self.webkit_user_content_filter_store_load_finish
            },
            result: result.clone(),
            loop_: loop_.clone(),
            unref: self.webkit_user_content_filter_unref,
            timed_out: timed_out.clone(),
        });
        let data = Box::into_raw(work).cast();
        // Store operations are async. Run them before the first navigation,
        // with a deadline so unavailable storage cannot keep the window blank.
        unsafe {
            if let Some(source) = source {
                let bytes = glib::Bytes::from(source);
                (self.webkit_user_content_filter_store_save)(
                    store.as_ptr(),
                    key.as_ptr(),
                    bytes.to_glib_none().0,
                    ptr::null_mut(),
                    ready,
                    data,
                );
            } else {
                (self.webkit_user_content_filter_store_load)(
                    store.as_ptr(),
                    key.as_ptr(),
                    ptr::null_mut(),
                    ready,
                    data,
                );
            }
        }
        let timer = glib::timeout_add_local_once(Duration::from_secs(3), {
            let loop_ = loop_.clone();
            let timed_out = timed_out.clone();
            move || {
                timed_out.set(true);
                loop_.quit();
            }
        });
        loop_.run();
        if !timed_out.get() {
            timer.remove();
        }
        let filter = result.get();
        if filter.is_null() {
            return false;
        }
        unsafe {
            (self.webkit_user_content_manager_add_filter)(manager.as_ptr(), filter);
            (self.webkit_user_content_filter_unref)(filter);
        }
        true
    }
}

fn install_filter(manager: &Object) -> bool {
    static API: OnceLock<Option<Filters>> = OnceLock::new();
    let Some(api) = API.get_or_init(|| Filters::load().ok()) else {
        return false;
    };
    let dir = PathBuf::from(env::var_os("XDG_CACHE_HOME").unwrap()).join("ivnc-web-filters");
    if fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .is_err()
    {
        return false;
    }
    let path = CString::new(dir.as_os_str().as_encoded_bytes()).unwrap();
    let store: Object =
        unsafe { from_glib_full((api.webkit_user_content_filter_store_new)(path.as_ptr())) };
    let rules = rules();
    let key = format!("{:x}", Sha256::digest(&rules));
    let last = dir.join("last-good");
    if api.attach(&store, manager, &key, None) || api.attach(&store, manager, &key, Some(&rules)) {
        let _ = crate::remote::store::private_write(&last, key.as_bytes());
        return true;
    }
    if let Ok(old) = fs::read_to_string(last) {
        if old != key && old.len() == 64 && old.bytes().all(|b| b.is_ascii_hexdigit()) {
            api.attach(&store, manager, &old, None);
        }
    }
    false
}
