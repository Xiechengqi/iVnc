use super::{
    create_app, desktop_draft, detect_browsers, err_response, skill_response, with_skill_lock,
    AppsState,
};
use crate::apps::{
    error::ApiError,
    market::{self, Kind, Package},
};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::Response,
    Json,
};
use serde::{Deserialize, Serialize};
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
    let market = state.market.snapshot()?;
    let mut apps = Vec::new();
    let mut index = BTreeMap::new();
    for package in market.catalogs().flat_map(|c| &c.apps) {
        index.insert(
            (package.source.as_str(), package.manifest.id.as_str()),
            apps.len(),
        );
        apps.push(Listing {
            package,
            installed: Vec::new(),
            matching: Vec::new(),
            unavailable: engines.unavailable(package),
        });
    }
    for app in state.store.list()? {
        if let Some(origin) = &app.market {
            if let Some(&i) = index.get(&(origin.source.as_str(), origin.id.as_str())) {
                let mut installed = json!({"id":app.id,"name":app.name});
                if origin.source != "official" {
                    installed["updates"] = json!([]);
                    match apps[i].package.plan(&state.skills, &app.id, origin) {
                        Ok(plan) if !plan.changes.is_empty() => {
                            installed["updates"] =
                                json!(plan.changes.iter().map(|c| &c.name).collect::<Vec<_>>());
                            installed["changes"] = json!(plan.changes);
                        }
                        Err(e) => log::warn!("Cannot check skills for {}: {e}", app.id),
                        _ => {}
                    }
                }
                apps[i].installed.push(installed);
            }
        } else if let Some((_, package)) = market.matching(&app) {
            let missing = package.missing(&state.skills.names(&app.id)?).count();
            let i = index[&(package.source.as_str(), package.manifest.id.as_str())];
            apps[i]
                .matching
                .push(json!({"id":app.id,"name":app.name,"missing_skills":missing}));
        }
    }
    Ok(json!({"sources":market.list(),"apps":apps}))
}

fn requested<'a>(market: &'a market::Snapshot, input: &Value) -> Result<&'a Package, ApiError> {
    // Install, adopt and update all write from this same immutable snapshot,
    // even if a refresh publishes a different package during the operation.
    let package = market
        .catalogs()
        .find(|c| input["source"] == c.source.id)
        .and_then(|c| c.apps.iter().find(|p| input["id"] == p.manifest.id))
        .ok_or_else(|| {
            ApiError::new("market_app_missing", "Application not found in the market")
        })?;
    if package
        .digest
        .as_deref()
        .is_some_and(|digest| input["digest"].as_str() != Some(digest))
    {
        return Err(ApiError::new(
            "market_changed",
            "This app was just updated. Review it again before you continue.",
        ));
    }
    Ok(package)
}

#[derive(Deserialize)]
pub(super) struct PreviewInput {
    url: String,
}

pub(super) async fn preview(
    State(state): State<Arc<AppsState>>,
    Json(input): Json<PreviewInput>,
) -> Response {
    skill_response(state.market.preview(input.url.trim().to_owned()).await)
}

#[derive(Deserialize)]
pub(super) struct AddInput {
    token: String,
}

pub(super) async fn add(
    State(state): State<Arc<AppsState>>,
    Json(input): Json<AddInput>,
) -> Response {
    with_skill_lock(state, move |state| state.market.add(&input.token)).await
}

pub(super) async fn remove(
    State(state): State<Arc<AppsState>>,
    Path(id): Path<String>,
) -> Response {
    with_skill_lock(state, move |state| state.market.remove(&id)).await
}

#[derive(Deserialize)]
pub(super) struct RefreshInput {
    id: Option<String>,
}

pub(super) async fn refresh(
    State(state): State<Arc<AppsState>>,
    Json(input): Json<RefreshInput>,
) -> Response {
    skill_response(state.market.refresh(input.id.as_deref()).await)
}

pub(super) async fn update(
    State(state): State<Arc<AppsState>>,
    Json(input): Json<Value>,
) -> Response {
    with_skill_lock(state, move |state| {
        let market = state.market.snapshot()?;
        let package = requested(&market, &input)?;
        let app = state.store.get(
            input["app_id"]
                .as_str()
                .ok_or_else(|| ApiError::new("app_id_required", "Expected app_id"))?,
        )?;
        let origin = app
            .market
            .as_ref()
            .filter(|origin| {
                origin.source != "official"
                    && origin.source == package.source
                    && origin.id == package.manifest.id
            })
            .ok_or_else(|| {
                ApiError::new(
                    "market_mismatch",
                    "Application does not belong to this package",
                )
            })?;
        package.update(&state.store, &state.skills, &app.id, origin)?;
        Ok(json!({"ok":true}))
    })
    .await
}

pub(super) async fn adopt(
    State(state): State<Arc<AppsState>>,
    Json(input): Json<Value>,
) -> Response {
    with_skill_lock(state, move |state| {
        let market = state.market.snapshot()?;
        let package = requested(&market, &input)?;
        let id = input["app_id"]
            .as_str()
            .ok_or_else(|| ApiError::new("app_id_required", "Expected app_id"))?;
        let app = state.store.get(id)?;
        if market
            .matching(&app)
            .is_none_or(|(_, p)| p.source != package.source || p.manifest.id != package.manifest.id)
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
    let market = match state.market.snapshot() {
        Ok(market) => market,
        Err(e) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let package = match requested(&market, &input) {
        Ok(package) => package,
        Err(e) => return skill_response(Err(e)),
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
