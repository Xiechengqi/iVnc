use super::*;
use crate::apps::api::{add_app, get_app, update_app};
use axum::extract::Path;
use sha2::{Digest, Sha256};
use std::fs;

const BOTH: Engines = Engines {
    chrome: true,
    webkit: true,
};
const WEBKIT: Engines = Engines {
    chrome: false,
    webkit: true,
};

fn request(app: &str) -> Value {
    json!({"source": "official", "id": app, "lang":"zh", "creation_id": uuid::Uuid::new_v4().to_string()})
}

async fn response(response: Response, expected: StatusCode) -> Value {
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, expected, "{body}");
    body
}

fn listed<'a>(catalog: &'a Value, id: &str) -> &'a Value {
    catalog["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
        .unwrap()
}

#[tokio::test]
async fn install_records_exact_files_and_the_ai_snapshot_and_survives_edits() {
    let state = AppsState::for_test(None, None);
    let input = request("xiaohongshu");
    let id = input["creation_id"].as_str().unwrap();
    let created = response(
        install_with(state.clone(), input.clone(), BOTH).await,
        StatusCode::CREATED,
    )
    .await;
    let app = &created["app"];
    assert_eq!(app["id"], id);
    assert_eq!(app["name"], "小红书");
    assert_eq!(app["app_type"], "desktop");
    assert_eq!(app["desktop_preset"], "web");
    assert_eq!(app["web_engine"], "chrome");
    assert_eq!(app["url"], "https://www.xiaohongshu.com/explore");
    assert_eq!(app["independent_runtime"], true);

    let root = state.test_entries.parent().unwrap();
    let file = root
        .join("app-skills")
        .join(id)
        .join("search-and-plan/SKILL.md");
    let raw = fs::read(&file).unwrap();
    assert_eq!(
        raw,
        include_bytes!("../../../../market/apps/xiaohongshu/skills/search-and-plan/SKILL.md")
    );
    let listing = response(catalog(&state, BOTH), StatusCode::OK).await;
    assert_eq!(
        listing["sources"],
        json!([{"id":"official","name":{"en":"iVnc","zh":"iVnc 官方"}}])
    );
    let package = listed(&listing, "xiaohongshu");
    assert_eq!(package["installed"], json!([id]));
    assert!(package["unavailable"].is_null());
    let skill = &package["skills"][0];
    assert_eq!(skill["name"], "search-and-plan");
    assert!(skill.get("raw").is_none());
    let snapshot = state.skills.snapshot(id);
    assert_eq!(skill["body"], snapshot["search-and-plan"].body);
    assert_eq!(
        skill["description"],
        snapshot["search-and-plan"].description
    );

    let origin = json!({"source":"official","id":"xiaohongshu","version":package["version"],
        "skills":{"search-and-plan":format!("{:x}", Sha256::digest(&raw))}});
    let detail = || get_app(State(state.clone()), Path(id.to_owned()));
    assert_eq!(
        response(detail().await, StatusCode::OK).await["market"],
        origin
    );
    fs::write(&file, b"edited by owner").unwrap();
    let replay = response(
        install_with(state.clone(), input.clone(), BOTH).await,
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(replay["code"], "app_creation_exists");
    assert_eq!(fs::read(&file).unwrap(), b"edited by owner");
    let edit = update_app(
        State(state.clone()),
        Path(id.into()),
        Json(json!({"autostart":true, "market":{"source":"fake"}})),
    )
    .await;
    response(edit, StatusCode::OK).await;
    state.store.rename(id, "Renamed", 0).unwrap();
    state
        .remote
        .set_policy(id, true, Some("shared-password"))
        .unwrap();
    let mut order = state.store.order().unwrap();
    order.ordered_ids.reverse();
    state
        .store
        .reorder(&order.ordered_ids, order.order_revision)
        .unwrap();
    let detail = response(detail().await, StatusCode::OK).await;
    assert_eq!(detail["name"], "Renamed");
    assert_eq!(detail["autostart"], true);
    assert_eq!(detail["sharing"]["enabled"], true);
    assert_eq!(detail["market"], origin);
    let listing = response(catalog(&state, BOTH), StatusCode::OK).await;
    assert_eq!(listed(&listing, "xiaohongshu")["installed"], json!([id]));
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn names_share_the_normal_namespace_and_clients_cannot_claim_an_origin() {
    let state = AppsState::for_test(None, None);
    let forged = json!({"source":"official","id":"xiaohongshu","version":"2","skills":{}});
    let custom =
        json!({"name":"小红书", "app_type":"desktop","exec_command":"true","market":forged});
    let created = response(
        add_app(State(state.clone()), Json(custom)).await,
        StatusCode::CREATED,
    )
    .await;
    let id = created["app"]["id"].as_str().unwrap();
    let edit = update_app(
        State(state.clone()),
        Path(id.into()),
        Json(json!({"market":forged})),
    )
    .await;
    response(edit, StatusCode::OK).await;
    assert!(state.store.get(id).unwrap().market.is_none());
    let mut ids = Vec::new();
    for name in ["小红书 2", "小红书 3", "小红书"] {
        if name == "小红书" {
            state.store.rename(id, "Custom", 0).unwrap();
        }
        let installed = install_with(state.clone(), request("xiaohongshu"), WEBKIT).await;
        let created = response(installed, StatusCode::CREATED).await;
        assert_eq!(created["app"]["name"], name);
        assert_eq!(created["app"]["web_engine"], "webkitgtk");
        ids.push(created["app"]["id"].clone());
    }
    let listing = response(catalog(&state, WEBKIT), StatusCode::OK).await;
    assert_eq!(listed(&listing, "xiaohongshu")["installed"], json!(ids));
    fs::remove_dir_all(state.test_entries.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn chrome_has_its_own_profile_and_engine_requirements_apply_to_list_and_install() {
    let state = AppsState::for_test(None, None);
    let neither = Engines {
        chrome: false,
        webkit: false,
    };
    for (engines, id, code) in [
        (WEBKIT, "chrome", "chrome_missing"),
        (neither, "github", "web_engine_missing"),
    ] {
        let listing = response(catalog(&state, engines), StatusCode::OK).await;
        assert_eq!(listed(&listing, id)["unavailable"], code);
        let failed = install_with(state.clone(), request(id), engines).await;
        assert_eq!(response(failed, StatusCode::CONFLICT).await["code"], code);
    }
    let chrome = response(
        install_with(state.clone(), request("chrome"), BOTH).await,
        StatusCode::CREATED,
    )
    .await;
    let app = &chrome["app"];
    assert_eq!(app["desktop_preset"], "chrome");
    assert!(app["url"].is_null());
    let id = app["id"].as_str().unwrap();
    assert!(app["chrome_effective"]["profile_dir"]
        .as_str()
        .unwrap()
        .contains(id));
    assert_eq!(state.skills.snapshot(id).len(), 5);

    let mut input = request("xiaohongshu");
    input["lang"] = json!("en");
    input["exec_command"] = json!("ignore this");
    let created = response(
        install_with(state.clone(), input, BOTH).await,
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(created["app"]["name"], "Xiaohongshu");
    assert!(!created["app"]["exec_command"]
        .as_str()
        .unwrap()
        .contains("ignore this"));
    let empty = request("excalidraw");
    let id = empty["creation_id"].as_str().unwrap();
    response(
        install_with(state.clone(), empty.clone(), WEBKIT).await,
        StatusCode::CREATED,
    )
    .await;
    assert!(state
        .store
        .get(id)
        .unwrap()
        .market
        .unwrap()
        .skills
        .is_empty());
    fs::remove_dir_all(state.test_entries.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn skill_write_failure_leaves_no_record_entry_or_partial_files() {
    let state = AppsState::for_test(None, None);
    let root = state.test_entries.parent().unwrap();
    fs::create_dir_all(root).unwrap();
    let skills = root.join("app-skills");
    fs::write(&skills, "blocked").unwrap();
    let before = state.store.order().unwrap();
    let input = request("chrome");
    let failed = install_with(state.clone(), input.clone(), BOTH).await;
    assert_eq!(
        response(failed, StatusCode::INTERNAL_SERVER_ERROR).await["code"],
        "skill_io"
    );
    assert_eq!(before, state.store.order().unwrap());
    assert!(!state.test_entries.exists());
    fs::remove_file(&skills).unwrap();
    fs::write(&state.test_entries, "blocked").unwrap();
    let failed = install_with(state.clone(), input, BOTH).await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(before.ordered_ids, state.store.order().unwrap().ordered_ids);
    assert_eq!(fs::read_dir(&skills).unwrap().count(), 0);
    fs::remove_dir_all(root).unwrap();
}
