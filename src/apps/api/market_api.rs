use super::{create_app, desktop_draft, detect_browsers, err_response, json_response, AppsState};
use crate::apps::{
    error::ApiError,
    market::{self, Kind, Package},
};
use axum::{extract::State, http::StatusCode, response::Response, Json};
use serde_json::{json, Value};
use std::sync::Arc;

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
    catalog(&state, Engines::detect(&state).await)
}

fn catalog(state: &AppsState, engines: Engines) -> Response {
    let market = match market::builtin() {
        Ok(market) => market,
        Err(e) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let existing = match state.store.list() {
        Ok(apps) => apps,
        Err(e) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let apps: Vec<_> = market
        .apps
        .iter()
        .map(|package| {
            let mut item = json!(package);
            let installed: Vec<_> = existing
                .iter()
                .filter(|app| {
                    app.market
                        .as_ref()
                        .is_some_and(|m| m.source == package.source && m.id == package.manifest.id)
                })
                .map(|app| &app.id)
                .collect();
            item["installed"] = json!(installed);
            item["unavailable"] = json!(engines.unavailable(package));
            item
        })
        .collect();
    json_response(
        StatusCode::OK,
        json!({"sources": [market.source], "apps": apps}),
    )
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
    let Some(package) = market
        .apps
        .iter()
        .find(|p| input["source"] == p.source && input["id"] == p.manifest.id)
    else {
        return err_response(
            StatusCode::NOT_FOUND,
            ApiError::new("market_app_missing", "Application not found in the market"),
        );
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
