//! Validated WebKit settings. Only the application manager accepts edits.
//! The worker and desktop launcher pass a revision, never user code, via env.
use super::{app::ManagedApp, desktop, error::ApiError};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Cursor, Read},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct WebConfig {
    pub user_agent: Option<String>,
    pub icon: Option<String>,
    /// None leaves normal browsing enabled. An empty list means start origin only.
    pub navigation_origins: Option<Vec<String>>,
    pub css: Option<String>,
    pub js: Option<String>,
    pub block_ads: bool,
}

fn invalid() -> ApiError {
    ApiError::new("web_config_invalid", "Invalid WebKit settings")
}

pub fn origin(url: &str) -> Option<String> {
    desktop::validate_web_url(url).ok()?;
    Some(Url::parse(url).ok()?.origin().ascii_serialization())
}

pub(super) fn normalize_icon(data: &str) -> Result<String, ApiError> {
    let bad = || {
        ApiError::new(
            "web_icon_invalid",
            "Choose a PNG up to 256 KiB and 1024 by 1024 pixels",
        )
    };
    if data.len() > 350_000 {
        return Err(bad());
    }
    let bytes = STANDARD.decode(data).map_err(|_| bad())?;
    if bytes.len() > 256 * 1024 {
        return Err(bad());
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    limits.max_alloc = Some(16 << 20);
    reader.limits(limits);
    let image = reader.decode().map_err(|_| bad())?;
    let mut out = Cursor::new(Vec::new());
    image
        .thumbnail(96, 96)
        .to_rgba8()
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|_| bad())?;
    Ok(STANDARD.encode(out.into_inner()))
}

impl WebConfig {
    pub fn icon_version(&self) -> Option<String> {
        self.icon
            .as_ref()
            .map(|b| format!("{:x}", Sha256::digest(b.as_bytes()))[..16].to_owned())
    }

    pub fn icon_bytes(&self) -> Option<Vec<u8>> {
        STANDARD.decode(self.icon.as_deref()?).ok()
    }

    pub fn allows(&self, start: &str, url: &str) -> bool {
        let Some(extra) = &self.navigation_origins else {
            return true;
        };
        if url == "about:blank" {
            return true;
        }
        origin(url).is_some_and(|o| origin(start).as_ref() == Some(&o) || extra.contains(&o))
    }

    fn validate(&mut self) -> Result<(), ApiError> {
        if let Some(ua) = &self.user_agent {
            if ua.len() > 512 || !ua.is_ascii() || ua.chars().any(char::is_control) {
                return Err(ApiError::new(
                    "web_agent_invalid",
                    "User-Agent must contain at most 512 printable ASCII characters",
                ));
            }
        }
        for field in [&mut self.user_agent, &mut self.css, &mut self.js] {
            if let Some(value) = field {
                if value.len() > 65536 || value.contains('\0') {
                    return Err(invalid());
                }
                if value.trim().is_empty() {
                    *field = None;
                }
            }
        }
        if let Some(origins) = &mut self.navigation_origins {
            let bad = || {
                ApiError::new(
                    "web_origins_invalid",
                    "Enter at most 32 HTTP(S) origins, without paths or credentials",
                )
            };
            if origins.len() > 32 {
                return Err(bad());
            }
            for item in origins.iter_mut() {
                // Check the original input before the URL parser normalizes
                // paths such as /login/.. back to an empty path.
                let (_, rest) = item.split_once("://").ok_or_else(bad)?;
                let authority = rest.strip_suffix('/').unwrap_or(rest);
                if item.len() > 512 || authority.contains(['/', '?', '#']) {
                    return Err(bad());
                }
                *item = origin(item).ok_or_else(bad)?;
            }
            origins.sort();
            origins.dedup();
        }
        Ok(())
    }

    pub fn apply(
        app: &mut ManagedApp,
        previous_origin: Option<String>,
        body: &Value,
    ) -> Result<(), ApiError> {
        let Some(url) = app.webkit_url() else {
            if body.get("web_config").is_some_and(|v| !v.is_null()) {
                return Err(invalid());
            }
            app.web = None;
            return Ok(());
        };
        let old = app.web.clone().unwrap_or_default();
        let mut merged = serde_json::to_value(&old).unwrap();
        if let Some(value) = body.get("web_config") {
            if value.is_null() {
                app.web = None;
                return Ok(());
            }
            for (key, value) in value.as_object().ok_or_else(invalid)? {
                merged[key] = value.clone();
            }
        }
        let mut config: WebConfig = serde_json::from_value(merged).map_err(|_| invalid())?;
        config.validate()?;
        if let Some(icon) = config.icon.as_ref().filter(|_| config.icon != old.icon) {
            config.icon = Some(normalize_icon(icon)?);
        }
        let site = origin(url);
        let changed = previous_origin.is_some() && previous_origin != site;
        let scoped =
            config.navigation_origins.is_some() || config.css.is_some() || config.js.is_some();
        if ((changed && scoped) || (config.js.is_some() && config.js != old.js))
            && (site.is_none() || body["confirm_web_origin"].as_str() != site.as_deref())
        {
            return Err(ApiError::new(
                "web_origin_confirmation",
                "Confirm the target origin for the site's settings and scripts",
            ));
        }
        app.web = (config != Self::default()).then_some(config);
        Ok(())
    }
}

// Keep separate snapshots for the running generation and the editable launcher.
// Bind each revision to the URL so a racing edit cannot apply code to another site.
pub fn snapshot(app: &ManagedApp, dir: Option<&Path>, runtime: bool) -> Result<String, String> {
    let file = if runtime {
        "web-runtime.json"
    } else {
        "web-settings.json"
    };
    let path = dir.map(|d| d.join(file));
    let mut config = app.web.clone().unwrap_or_default();
    config.icon = None;
    if config == WebConfig::default() {
        if let Some(path) = path {
            let _ = fs::remove_file(path);
        }
        return Ok(String::new());
    }
    let bytes = serde_json::to_vec(&(app.webkit_url(), config)).map_err(|e| e.to_string())?;
    if let Some(path) = path {
        crate::remote::store::private_write(&path, &bytes)?;
    }
    Ok(format!("{file}:{:x}", Sha256::digest(bytes)))
}

pub fn read_snapshot(dir: &Path, revision: &str, url: &str) -> Result<WebConfig, String> {
    if revision.is_empty() {
        return Ok(WebConfig::default());
    }
    let bad = "Web app settings changed or unavailable. Restart the application.";
    let (file, hash) = revision.split_once(':').ok_or(bad)?;
    if !matches!(file, "web-runtime.json" | "web-settings.json") {
        return Err(bad.into());
    }
    let mut bytes = Vec::new();
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(file))
        .map_err(|_| bad)?
        .take(2 << 20)
        .read_to_end(&mut bytes)
        .map_err(|_| bad)?;
    if format!("{:x}", Sha256::digest(&bytes)) != hash {
        return Err(bad.into());
    }
    let (start, mut config): (String, WebConfig) =
        serde_json::from_slice(&bytes).map_err(|_| bad)?;
    if start != url {
        return Err(bad.into());
    }
    config.validate().map_err(|_| bad)?;
    // The worker creates a new revision on each launch. The independent
    // .desktop launcher, by contrast, needs its persistent copy on every run.
    if file == "web-runtime.json" {
        fs::remove_file(dir.join(file)).map_err(|_| bad)?;
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::app::AppType;
    use serde_json::json;

    fn app() -> ManagedApp {
        let mut a = ManagedApp::for_test("site", AppType::DesktopApp);
        desktop::apply_input(
            &mut a,
            &json!({"desktop_preset":"web","url":"https://example.org/"}),
        )
        .unwrap();
        a
    }

    #[test]
    fn checks_headers_and_normalizes_exact_origins() {
        let mut a = app();
        for config in [
            json!({"user_agent":"Good\r\nX: bad"}),
            json!({"user_agent":"a".repeat(513)}),
            json!({"navigation_origins":["https://bad/path"]}),
            json!({"navigation_origins":["https://bad/path/.."]}),
            json!({"navigation_origins":["https://bad?"]}),
            json!({"navigation_origins":["https://bad//"]}),
            json!({"navigation_origins":["http://a@b"]}),
            json!({"navigation_origins":["ftp://host"]}),
            json!({"javascript":"bad"}),
            json!({"css":"a".repeat(65537)}),
            json!({"icon":"not a png"}),
        ] {
            assert!(desktop::apply_input(&mut a, &json!({"web_config":config})).is_err());
        }
        let update = json!({"web_config":{
            "navigation_origins":["https://LOGIN.test:443/"], "user_agent":"ok"
        }});
        desktop::apply_input(&mut a, &update).unwrap();
        let c = a.web.as_ref().unwrap();
        let start = a.webkit_url().unwrap();
        for ok in [
            "https://example.org/a",
            "https://LOGIN.test/oauth",
            "about:blank",
        ] {
            assert!(c.allows(start, ok));
        }
        for bad in [
            "https://login.test.evil",
            "http://login.test",
            "https://login.test:4433",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "https://example.org@evil",
        ] {
            assert!(!c.allows(start, bad));
        }
        desktop::apply_input(&mut a, &json!({"web_config":{"user_agent":null}})).unwrap();
        assert_eq!(a.web.as_ref().unwrap().user_agent, None);
        assert!(a.web.as_ref().unwrap().navigation_origins.is_some());
        desktop::apply_input(&mut a, &json!({"web_engine":"chrome"})).unwrap();
        assert!(a.web.is_none());
        assert!(desktop::apply_input(&mut a, &json!({"web_config":{"user_agent":"a"}})).is_err());
    }

    #[test]
    fn script_approval_bound_to_origin_and_snapshot() {
        let mut a = app();
        let mut update = json!({"web_config":{"js":"document.title='secret'"}});
        assert_eq!(
            desktop::apply_input(&mut a, &update).unwrap_err().code,
            "web_origin_confirmation"
        );
        update["confirm_web_origin"] = json!("https://example.org");
        desktop::apply_input(&mut a, &update).unwrap();
        desktop::apply_input(&mut a, &json!({"url":"https://example.org/inbox"})).unwrap();
        assert!(
            desktop::apply_input(&mut a.clone(), &json!({"url":"https://example.org:4433/"}))
                .is_err()
        );
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let start = a.webkit_url().unwrap();
        for runtime in [true, false] {
            let rev = snapshot(&a, Some(&root), runtime).unwrap();
            assert!(!rev.contains("secret"));
            assert!(read_snapshot(&root, &rev, "https://other.example/").is_err());
            assert!(read_snapshot(&root, &format!("{rev}a"), start).is_err());
            assert_eq!(
                read_snapshot(&root, &rev, start).unwrap(),
                *a.web.as_ref().unwrap()
            );
            assert_eq!(read_snapshot(&root, &rev, start).is_err(), runtime);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn png_is_reencoded_with_bounded_dimensions() {
        let mut buf = Cursor::new(Vec::new());
        image::RgbaImage::new(512, 128)
            .write_to(&mut buf, image::ImageFormat::Png)
            .unwrap();
        let img = normalize_icon(&STANDARD.encode(buf.into_inner())).unwrap();
        let bytes = STANDARD.decode(img).unwrap();
        let img = image::load_from_memory(&bytes).unwrap();
        assert_eq!((img.width(), img.height()), (96, 24));
    }
}
