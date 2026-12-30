use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppType {
    BackgroundApp,
    DesktopApp,
    CliApp,
    RemoteApp,
}

impl AppType {
    pub fn as_str(&self) -> &'static str {
        match self {
            AppType::BackgroundApp => "background",
            AppType::DesktopApp => "desktop",
            AppType::CliApp => "cli",
            AppType::RemoteApp => "remote",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "background" => Some(AppType::BackgroundApp),
            "desktop" => Some(AppType::DesktopApp),
            "cli" => Some(AppType::CliApp),
            "remote" => Some(AppType::RemoteApp),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppStatus {
    Running,
    /// Alive but its runtime is not ready yet.
    Starting,
    Stopped,
    Crashed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedApp {
    pub id: String,
    pub name: String,
    /// Name changes are independent of launch settings and display order.
    #[serde(default)]
    pub name_revision: u64,
    pub app_type: AppType,
    pub autostart: bool,

    /// Optional service address for background apps, or the start URL for a
    /// desktop web app. A regular desktop command has no URL.
    pub url: Option<String>,

    // BackgroundApp fields
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch_command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch_env_vars: Option<HashMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch_cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch_wait_timeout_secs: Option<u64>,

    // Installed by the server and immutable across configuration edits.
    #[serde(skip)]
    pub(crate) market: Option<super::market::Origin>,

    // DesktopApp fields
    pub exec_command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_vars: Option<HashMap<String, String>>,
    #[serde(default)]
    pub desktop_launch: super::compat::LaunchOptions,
    /// Desktop apps always run in their own view. Kept so older databases and
    /// clients still round-trip the field; launch no longer consults it.
    #[serde(default)]
    pub independent_runtime: bool,
    /// Only the Chrome browser and web apps explicitly using Chrome need a profile lease.
    #[serde(default, rename = "chrome_config")]
    pub chrome: Option<super::chrome::ChromeConfig>,
    #[serde(
        default,
        rename = "web_config",
        skip_serializing_if = "Option::is_none"
    )]
    pub web: Option<super::web_config::WebConfig>,
    /// Optional browser proxy URL (e.g. socks5://127.0.0.1:1080).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_url: Option<String>,

    // CliApp fields
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cli_binary_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cli_env_vars: Option<HashMap<String, String>>,

    pub created_at: String,
    /// Persistent display position. Launch order is independent of this field.
    #[serde(default)]
    pub sort_order: i64,
}

impl ManagedApp {
    pub(super) fn is_browser(&self) -> bool {
        self.app_type == AppType::DesktopApp && (self.url.is_some() || self.chrome.is_some())
    }

    pub(super) fn desktop_preset(&self) -> &'static str {
        if self.app_type == AppType::DesktopApp && self.url.is_some() {
            "web"
        } else if self.chrome.is_some() {
            "chrome"
        } else {
            "custom"
        }
    }

    pub(crate) fn webkit_url(&self) -> Option<&str> {
        if self.app_type == AppType::DesktopApp && self.chrome.is_none() {
            self.url.as_deref()
        } else {
            None
        }
    }

    /// Desktop apps always have their own compositor, so each browser can stay
    /// on a different application. Sharing still uses that same runtime.
    pub(super) fn uses_worker(&self, _sharing_enabled: bool) -> bool {
        self.app_type == AppType::DesktopApp
    }
}

#[cfg(test)]
impl ManagedApp {
    /// An application with only its identity set, for tests.
    pub fn for_test(id: &str, app_type: AppType) -> Self {
        Self {
            id: id.into(),
            name: "App".into(),
            name_revision: 0,
            app_type,
            autostart: false,
            url: None,
            launch_command: None,
            launch_env_vars: None,
            launch_cwd: None,
            launch_wait_timeout_secs: None,
            exec_command: (app_type == AppType::DesktopApp).then(|| "true".into()),
            env_vars: None,
            desktop_launch: Default::default(),
            independent_runtime: app_type == AppType::DesktopApp,
            market: None,
            web: None,
            chrome: None,
            proxy_url: None,
            cli_binary_path: None,
            cli_env_vars: None,
            created_at: String::new(),
            sort_order: 0,
        }
    }
}
