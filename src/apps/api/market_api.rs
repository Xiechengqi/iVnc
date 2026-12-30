use super::{create_app, desktop_draft, detect_browsers, err_response, with_skill_lock, AppsState};
use crate::apps::{
    error::ApiError,
    market::{self, Kind, Package},
};
use axum::{extract::State, http::StatusCode, response::Response, Json};
use serde::Serialize;
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Copy)]
struct Engines {
    chrome: bool,
    webkit: bool,
}

impl Engines {
    async fn detect(state: &AppsState) -> Self {
        let draft = desktop_draft(state, &json!({})).expect("default desktop draft");
        let (chrome, webkit) = detect_browsers(draft).await;
        Self {
            chrome: chrome.is_some_and(|v| v.status == "installed"),
            webkit: webkit == "installed",
        }
    }

    fn unavailable(self, package: &Package) -> Option<&'static str> {
        match package.manifest.kind {
            Kind::Chrome if !self.chrome => Some("chrome_missing"),
            Kind::Web if !self.chrome && !self.webkit => Some("web_engine_missing"),
            _ => None,
        }
    }
}

pub(super) async fn list(State(state): State<Arc<AppsState>>) -> Response {
    let engines = Engines::detect(&state).await;
    with_skill_lock(state, move |state| catalog(state, engines)).await
}

#[derive(Serialize)]
struct Listing<'a> {
    #[serde(flatten)]
    package: &'a Package,
    installed: Vec<Value>,
    matching: Vec<Value>,
    unavailable: Option<&'static str>,
}

fn catalog(state: &AppsState, engines: Engines) -> Result<Value, ApiError> {
    let market = market::builtin()?;
    let mut apps = BTreeMap::new();
    for package in &market.apps {
        apps.insert(
            &package.manifest.id,
            Listing {
                package,
                installed: Vec::new(),
                matching: Vec::new(),
                unavailable: engines.unavailable(package),
            },
        );
    }
    for app in state.store.list()? {
        if let Some(origin) = &app.market {
            if let Some(item) = apps
                .get_mut(&origin.id)
                .filter(|item| item.package.source == origin.source)
            {
                item.installed.push(json!({"id": app.id, "name": app.name}));
            }
        } else if let Some(package) = market.matching(&app) {
            let missing = package.missing(&state.skills.names(&app.id)?).count();
            let item = apps.get_mut(&package.manifest.id).unwrap();
            item.matching
                .push(json!({"id": app.id, "name": app.name, "missing_skills": missing}));
        }
    }
    let apps: Vec<_> = apps.into_values().collect();
    Ok(json!({"sources": [market.source], "apps": apps}))
}

fn requested<'a>(market: &'a market::Catalog, input: &Value) -> Result<&'a Package, ApiError> {
    market
        .apps
        .iter()
        .find(|p| input["source"] == p.source && input["id"] == p.manifest.id)
        .ok_or_else(|| ApiError::new("market_app_missing", "Application not found in the market"))
}

pub(super) async fn adopt(
    State(state): State<Arc<AppsState>>,
    Json(input): Json<Value>,
) -> Response {
    with_skill_lock(state, move |state| {
        let market = market::builtin()?;
        let package = requested(market, &input)?;
        let id = input["app_id"]
            .as_str()
            .ok_or_else(|| ApiError::new("app_id_required", "Expected app_id"))?;
        let app = state.store.get(id)?;
        if market
            .matching(&app)
            .is_none_or(|p| p.manifest.id != package.manifest.id)
        {
            return Err(ApiError::new(
                "market_mismatch",
                "Application no longer matches this package",
            ));
        }
        package.adopt(&state.store, &state.skills, id)?;
        Ok(json!({"ok": true}))
    })
    .await
}

pub(super) async fn install(
    State(state): State<Arc<AppsState>>,
    Json(input): Json<Value>,
) -> Response {
    let engines = Engines::detect(&state).await;
    install_with(state, input, engines).await
}

async fn install_with(state: Arc<AppsState>, input: Value, engines: Engines) -> Response {
    let market = match market::builtin() {
        Ok(market) => market,
        Err(e) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let package = match requested(market, &input) {
        Ok(package) => package,
        Err(e) => return err_response(StatusCode::NOT_FOUND, e),
    };
    if let Some(code) = engines.unavailable(package) {
        return err_response(
            StatusCode::CONFLICT,
            ApiError::new(code, "Required browser is unavailable"),
        );
    }

    // Only pass validated package settings to the common creation path.
    let manifest = &package.manifest;
    let name = if input["lang"] == "zh" {
        &manifest.name.zh
    } else {
        &manifest.name.en
    };
    let mut body = json!({"app_type": "desktop", "name": name, "desktop_preset": manifest.kind});
    if let Some(id) = input.get("creation_id") {
        body["creation_id"] = id.clone();
    }
    if manifest.kind == Kind::Web {
        body["url"] = json!(manifest.url);
        body["web_engine"] = json!(if engines.chrome {
            "chrome"
        } else {
            "webkitgtk"
        });
        if !engines.chrome && package.icon.is_some() {
            body["web_config"] = json!({"icon": package.icon});
        }
    }
    create_app(state, body, Some(package)).await
}

#[cfg(test)]
mod tests;
