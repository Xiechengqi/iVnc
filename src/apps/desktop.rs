//! Desktop form and API input. Only custom and manual commands come from
//! the caller. Web apps derive their launch parameters from a validated URL.
use super::{app::ManagedApp, chrome, error::ApiError};
use std::process::{Command, Stdio};

pub fn shell_quote(value: &str) -> String {
    if !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'))
    {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

pub fn validate_proxy(proxy: Option<&str>) -> Result<(), ApiError> {
    let Some(proxy) = proxy.filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let valid = reqwest::Url::parse(proxy).is_ok_and(|url| {
        matches!(
            url.scheme(),
            "http" | "https" | "socks4" | "socks5" | "socks5h"
        ) && url.host_str().is_some()
            && url.query().is_none()
            && url.fragment().is_none()
            && matches!(url.path(), "" | "/")
    }) && !proxy.chars().any(|c| c.is_control() || c.is_whitespace());
    if !valid {
        return Err(ApiError::new(
            "chrome_proxy_invalid",
            "Enter a valid http, https, socks4, socks5 or socks5h proxy URL",
        ));
    }
    Ok(())
}

// Both GIO and Chromium use "socks5" for proxies that resolve hostnames.
pub(crate) fn browser_proxy(proxy: &str) -> String {
    if proxy
        .get(..10)
        .is_some_and(|s| s.eq_ignore_ascii_case("socks5h://"))
    {
        format!("socks5://{}", &proxy[10..])
    } else {
        proxy.to_owned()
    }
}

// Only recognize a URL at the start of the input. A command taking a URL
// argument is still a command. Malformed URLs must fail before reaching sh.
fn looks_like_url(value: &str) -> bool {
    let Some((scheme, rest)) = value.split_once(':') else {
        return false;
    };
    if !scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return false;
    }
    rest.starts_with("//")
        || matches!(
            scheme.to_ascii_lowercase().as_str(),
            "http" | "https" | "file" | "javascript" | "data" | "blob" | "about" | "mailto"
        )
}

fn invalid_web_url() -> ApiError {
    ApiError::new(
        "desktop_url_invalid",
        "Enter a complete HTTP or HTTPS URL without credentials or whitespace",
    )
}

pub(crate) fn validate_web_url(value: &str) -> Result<(), ApiError> {
    // URL parsers repair missing slashes and remove some control characters.
    // Require an explicit authority and retain the user's query and fragment.
    let (scheme, rest) = value.split_once("://").ok_or_else(invalid_web_url)?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(invalid_web_url());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty()
        || authority.contains('@')
        || value
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        || !reqwest::Url::parse(value).is_ok_and(|url| url.host().is_some())
    {
        return Err(invalid_web_url());
    }
    Ok(())
}

fn select_preset(app: &mut ManagedApp, body: &serde_json::Value) -> Result<(), ApiError> {
    let current = app.desktop_preset();
    let requested = match body.get("desktop_preset") {
        Some(value) => value.as_str().unwrap_or(""),
        None if current == "custom"
            && body["url"].is_string()
            && body.get("exec_command").is_none() =>
        {
            "web"
        }
        None => current,
    };
    let command_url = body["exec_command"]
        .as_str()
        .map(str::trim)
        .filter(|s| requested == "custom" && looks_like_url(s));
    let preset = if command_url.is_some() {
        "web"
    } else {
        requested
    };
    if preset != "chrome" && app.id == super::datadir::BUILTIN_CHROME_ID {
        return Err(ApiError::new(
            "desktop_preset_invalid",
            "Built-in Chrome keeps its preset",
        ));
    }
    match preset {
        "web" => {
            if let Some(url) = command_url {
                app.url = Some(url.to_owned());
            } else if body.get("url").is_some() || current != "web" {
                app.url = Some(
                    body["url"]
                        .as_str()
                        .ok_or_else(invalid_web_url)?
                        .trim()
                        .to_owned(),
                );
            }
            // Only retain the engine for an existing web app. A new URL
            // defaults to WebKitGTK even when switching from regular Chrome.
            let engine = match body.get("web_engine") {
                Some(value) => value.as_str().unwrap_or(""),
                None if current == "web" && app.chrome.is_some() => "chrome",
                None => "webkitgtk",
            };
            match engine {
                "webkitgtk" => app.chrome = None,
                "chrome" => {
                    app.chrome.get_or_insert_default().mode = chrome::CommandMode::Generated
                }
                _ => {
                    return Err(ApiError::new(
                        "web_engine_invalid",
                        "Choose WebKitGTK or Chrome",
                    ))
                }
            }
        }
        "chrome" => {
            app.url = None;
            app.chrome.get_or_insert_default();
        }
        "custom" => {
            app.url = None;
            app.chrome = None;
        }
        _ => {
            return Err(ApiError::new(
                "desktop_preset_invalid",
                "Choose custom, Chrome or web",
            ))
        }
    }
    if current != preset {
        // A generated command must never become an implicit custom command.
        app.exec_command = None;
    }
    Ok(())
}

pub fn apply_input(app: &mut ManagedApp, body: &serde_json::Value) -> Result<(), ApiError> {
    let previous_origin = app.webkit_url().and_then(super::web_config::origin);
    select_preset(app, body)?;
    super::web_config::WebConfig::apply(app, previous_origin, body)?;
    if let Some(current) = app.chrome.as_ref() {
        if let Some(value) = body.get("chrome_config") {
            let mut merged = serde_json::to_value(current).unwrap();
            let fields = value.as_object().ok_or_else(|| {
                ApiError::new("chrome_config_invalid", "Expected Chrome configuration")
            })?;
            for (key, value) in fields {
                merged[key] = value.clone();
            }
            app.chrome = Some(serde_json::from_value(merged).map_err(|e| {
                ApiError::new(
                    "chrome_config_invalid",
                    format!("Invalid Chrome configuration: {e}"),
                )
            })?);
        }
    } else if body.get("chrome_config").is_some_and(|v| !v.is_null()) {
        return Err(ApiError::new(
            "desktop_preset_invalid",
            "Select Chrome before setting Chrome configuration",
        ));
    }
    if app.url.is_some() && app.chrome.is_some() && !chrome::generated(app) {
        return Err(ApiError::new(
            "chrome_config_invalid",
            "Web apps require generated Chrome configuration",
        ));
    }
    if body.get("proxy_url").is_some() {
        if !body["proxy_url"].is_null() && !body["proxy_url"].is_string() {
            return Err(ApiError::new(
                "chrome_proxy_invalid",
                "Expected a proxy URL or null",
            ));
        }
        app.proxy_url = body["proxy_url"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
    }
    if app.webkit_url().is_some() {
        refresh_web_command(app)?;
    } else if chrome::generated(app) {
        chrome::refresh_command(app)?;
    } else if let Some(value) = body.get("exec_command") {
        app.exec_command = value
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
    }
    if app
        .exec_command
        .as_ref()
        .is_none_or(|s| s.trim().is_empty())
    {
        return Err(ApiError::new(
            "exec_command_required",
            "Enter a launch command",
        ));
    }
    Ok(())
}

// This string is for the generated .desktop launcher and diagnostics. The
// managed worker passes the URL directly as argv, without involving a shell.
pub(super) fn refresh_web_command(app: &mut ManagedApp) -> Result<(), ApiError> {
    let url = app.webkit_url().ok_or_else(invalid_web_url)?;
    validate_web_url(url)?;
    validate_proxy(app.proxy_url.as_deref())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    app.exec_command = Some(format!(
        "exec {} --web-app {}",
        shell_quote(exe.to_str().ok_or("Invalid iVnc executable path")?),
        shell_quote(url)
    ));
    Ok(())
}

// Loading WebKit into the manager would register GTK types and native process
// hooks for its entire lifetime. Probe the same symbol set in a short-lived
// copy of the executable instead. This does not open a display or a web view.
pub(super) fn webkit_status() -> &'static str {
    match Command::new("/proc/self/exe")
        .arg("--check-webkit")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(status) if status.success() => "installed",
        Ok(status) if status.code() == Some(1) => "missing",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::{app::AppType, compat};
    use serde_json::json;

    #[test]
    fn web_urls_require_http_authority_and_never_fall_back_to_a_command() {
        for value in [
            "https://",
            "https:///example.org",
            "http:example.org",
            "http://user:pw@host/",
            "https://host:65536/",
            "https://bad\\host",
            "https://host/\nexit",
            "https://host/ --flag",
            "javascript:alert(1)",
            "file:///tmp/index.html",
            "data:text/html,x",
            "ftp://example.org/",
        ] {
            for input in [
                json!({"desktop_preset":"web", "url":value}),
                json!({"desktop_preset":"custom", "exec_command":value}),
            ] {
                let mut app = ManagedApp::for_test("app", AppType::DesktopApp);
                assert_eq!(
                    apply_input(&mut app, &input).unwrap_err().code,
                    "desktop_url_invalid",
                    "{input}"
                );
            }
        }
        for url in [
            "http://localhost:8080",
            "HTTPS://[::1]:8080/a?user=a@b#hash",
            "https://例子.测试/页面",
        ] {
            validate_web_url(url).unwrap();
        }
        let mut custom = ManagedApp::for_test("custom", AppType::DesktopApp);
        let command = "env LANG=C my-program https://example.org/";
        apply_input(&mut custom, &json!({"exec_command":command})).unwrap();
        assert_eq!(custom.desktop_preset(), "custom");
        assert_eq!(custom.exec_command.as_deref(), Some(command));
        let mut builtin = ManagedApp::for_test(
            super::super::datadir::BUILTIN_CHROME_ID,
            AppType::DesktopApp,
        );
        builtin.chrome = Some(chrome::ChromeConfig::builtin());
        let web = json!({"desktop_preset":"web","url":"https://example.org"});
        assert_eq!(
            apply_input(&mut builtin, &web).unwrap_err().code,
            "desktop_preset_invalid"
        );
    }

    #[test]
    fn webkit_url_is_a_literal_argument_even_with_a_shell_profile() {
        let url = "https://example.org/a'b?x=1&y=$HOME;$(printf>unexpected)#/inbox";
        let mut app = ManagedApp::for_test("web", AppType::DesktopApp);
        apply_input(&mut app, &json!({"exec_command":url})).unwrap();
        assert_eq!(app.webkit_url(), Some(url));
        assert!(chrome::acquire(&mut app, &[]).unwrap().is_none());
        app.exec_command = Some("stale command".into());
        app.desktop_launch.compatibility = compat::Compatibility::Electron;
        let mut plan = compat::plan(&app, &Default::default(), 0).unwrap();
        plan.profile_homes.push("/tmp".into());
        let command = plan.command();
        assert_eq!(command.get_program(), "/proc/self/exe");
        assert!(command.get_args().eq(["--web-app", url]));
        assert!(plan.added_args.is_empty());
    }

    #[test]
    fn service_urls_are_never_interpreted_as_web_views() {
        let mut app = ManagedApp::for_test("service", AppType::BackgroundApp);
        app.url = Some("https://example.org".into());
        assert!(app.webkit_url().is_none());
        assert_eq!(app.desktop_preset(), "custom");
    }
}
