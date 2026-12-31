use super::*;
use crate::apps::{
    api::{add_app, get_app, list_skills, router, update_app},
    app::{AppType, ManagedApp},
    datadir::BUILTIN_CHROME_ID,
};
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
    let listing = catalog(&state, BOTH).unwrap();
    assert_eq!(
        listing["sources"],
        json!([{"id":"official","name":{"en":"iVnc","zh":"iVnc 官方"},"url":null,"checked_at":null,"error":null,"builtin":true}])
    );
    let package = listed(&listing, "xiaohongshu");
    assert_eq!(package["installed"], json!([{"id": id, "name": "小红书"}]));
    assert_eq!(package["matching"], json!([]));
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
    let before = response(detail().await, StatusCode::OK).await;
    assert_eq!(before["market"], origin);
    let skills = skill_list(&state, id).await;
    let memories = state.memory_store(true).unwrap().unwrap();
    memories
        .save_memory(id, None, "private name", "private meaning")
        .unwrap();
    memories.save_memory(id, None, "", "private habit").unwrap();
    assert_eq!(response(detail().await, StatusCode::OK).await, before);
    assert_eq!(skill_list(&state, id).await, skills);
    let after = state.skills.snapshot(id);
    assert_eq!(after.len(), snapshot.len());
    assert_eq!(
        after["search-and-plan"].body,
        snapshot["search-and-plan"].body
    );
    assert_eq!(fs::read(&file).unwrap(), raw);
    assert_eq!(catalog(&state, BOTH).unwrap(), listing);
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
    let listing = catalog(&state, BOTH).unwrap();
    assert_eq!(
        listed(&listing, "xiaohongshu")["installed"],
        json!([{"id": id, "name": "Renamed"}])
    );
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
        ids.push(json!({"id": created["app"]["id"], "name": name}));
    }
    let listing = catalog(&state, WEBKIT).unwrap();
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
        let listing = catalog(&state, engines).unwrap();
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

fn custom(state: &AppsState, id: &str, url: Option<&str>) {
    let mut app = ManagedApp::for_test(id, AppType::DesktopApp);
    app.name = format!("My {id}");
    app.autostart = true;
    app.url = url.map(str::to_owned);
    state.store.add(&app).unwrap();
}

async fn adopt_request(
    state: &Arc<AppsState>,
    id: &str,
    app_id: &str,
    status: StatusCode,
) -> Value {
    use tower::Service;
    let body = json!({"source": "official", "id": id, "app_id": app_id});
    let req = axum::http::Request::post("/api/market/adopt")
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    response(router(state.clone()).call(req).await.unwrap(), status).await
}

async fn skill_list(state: &Arc<AppsState>, id: &str) -> Value {
    response(
        list_skills(State(state.clone()), Path(id.into())).await,
        StatusCode::OK,
    )
    .await
}

fn save(state: &AppsState, id: &str, name: &str) {
    let raw = format!("---\nname: {name}\ndescription: Personal\n---\nMy own instructions.");
    state.skills.save(id, name, &raw, true).unwrap();
}

#[tokio::test]
async fn adopt_builtin_keeps_existing_skills_and_settings_and_cannot_repeat() {
    let state = AppsState::for_test(None, None);
    let id = BUILTIN_CHROME_ID;
    custom(&state, id, None);
    save(&state, id, "bilibili");
    save(&state, id, "personal");
    let before = state.store.get(id).unwrap();
    let order = state.store.order().unwrap();
    let listing = catalog(&state, BOTH).unwrap();
    assert_eq!(
        listed(&listing, "chrome")["matching"],
        json!([{"id": id, "name": before.name, "missing_skills": 4}])
    );
    assert_eq!(
        skill_list(&state, id).await["market"],
        json!({"source": "official", "id": "chrome", "missing": 4})
    );
    assert_eq!(state.skills.names(id).unwrap().len(), 2);
    assert!(state.store.get(id).unwrap().market.is_none());

    adopt_request(&state, "chrome", id, StatusCode::OK).await;
    let after = state.store.get(id).unwrap();
    assert_eq!(json!(after), json!(before));
    assert_eq!(state.store.order().unwrap(), order);
    let origin = after.market.unwrap();
    let mut expected = market::builtin()
        .unwrap()
        .matching(&before)
        .unwrap()
        .origin();
    expected.skills.remove("bilibili");
    assert_eq!(origin, expected);
    let snapshot = state.skills.snapshot(id);
    assert_eq!(snapshot.len(), 6);
    assert_eq!(snapshot["bilibili"].body, "My own instructions.");
    assert_eq!(snapshot["personal"].body, "My own instructions.");
    let listing = catalog(&state, BOTH).unwrap();
    let chrome = listed(&listing, "chrome");
    assert_eq!(chrome["matching"], json!([]));
    assert_eq!(
        chrome["installed"],
        json!([{"id": id, "name": before.name}])
    );
    assert_eq!(skill_list(&state, id).await["market"], Value::Null);
    state.skills.delete(id, "github").unwrap();
    adopt_request(&state, "chrome", id, StatusCode::CONFLICT).await;
    assert!(!state.skills.snapshot(id).contains_key("github"));
    assert_eq!(state.store.get(id).unwrap().market.unwrap(), origin);
    fs::remove_dir_all(state.test_entries.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn matching_web_apps_are_independent_and_rechecked_on_adopt() {
    let state = AppsState::for_test(None, None);
    custom(&state, "first", Some("http://xiaohongshu.com:80/feed"));
    custom(&state, "other", Some("https://WWW.XIAOHONGSHU.COM/"));
    custom(&state, "command", None);
    let mut remote = ManagedApp::for_test("remote", AppType::RemoteApp);
    remote.url = Some("https://xiaohongshu.com".into());
    state.store.add(&remote).unwrap();
    save(&state, "first", "search-and-plan");
    let listing = catalog(&state, BOTH).unwrap();
    assert_eq!(
        listed(&listing, "xiaohongshu")["matching"],
        json!([
            {"id": "first", "name": "My first", "missing_skills": 0},
            {"id": "other", "name": "My other", "missing_skills": 1}
        ])
    );
    assert_eq!(skill_list(&state, "first").await["market"]["missing"], 0);
    assert!(skill_list(&state, "command").await["market"].is_null());
    for (pkg, app) in [
        ("github", "other"),
        ("xiaohongshu", "command"),
        ("xiaohongshu", "remote"),
    ] {
        let err = adopt_request(&state, pkg, app, StatusCode::CONFLICT).await;
        assert_eq!(err["code"], "market_mismatch");
        assert!(state.store.get(app).unwrap().market.is_none());
        assert!(state.skills.names(app).unwrap().is_empty());
    }
    adopt_request(&state, "xiaohongshu", "other", StatusCode::OK).await;
    assert_eq!(state.skills.snapshot("other").len(), 1);
    let listing = catalog(&state, BOTH).unwrap();
    let pkg = listed(&listing, "xiaohongshu");
    assert_eq!(pkg["installed"], json!([{"id":"other","name":"My other"}]));
    assert_eq!(pkg["matching"].as_array().unwrap().len(), 1);
    let mut app = state.store.get("first").unwrap();
    app.url = Some("https://m.xiaohongshu.com".into());
    state.store.update(&app).unwrap();
    adopt_request(&state, "xiaohongshu", "first", StatusCode::CONFLICT).await;
    fs::remove_dir_all(state.test_entries.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn adopt_checks_capacity_before_writes_and_rolls_back_only_its_own_files() {
    let state = AppsState::for_test(None, None);
    let id = BUILTIN_CHROME_ID;
    custom(&state, id, None);
    for i in 0..16 {
        save(&state, id, &format!("own-{i}"));
    }
    let root = state.test_entries.parent().unwrap();
    let dir = root.join("app-skills").join(id);
    // A collision on the first write would produce a different error.
    fs::write(dir.join("bilibili"), "blocked").unwrap();
    let error = adopt_request(&state, "chrome", id, StatusCode::CONFLICT).await;
    assert_eq!(error["code"], "skill_limit");
    assert!(state.store.get(id).unwrap().market.is_none());
    assert_eq!(state.skills.names(id).unwrap().len(), 16);
    fs::remove_file(dir.join("bilibili")).unwrap();
    state.skills.delete(id, "own-15").unwrap();

    // The last skill cannot be published after the first four succeed.
    let blocked = dir.join("web-search");
    fs::write(&blocked, "owner").unwrap();
    let before = state.skills.names(id).unwrap();
    let error = adopt_request(&state, "chrome", id, StatusCode::CONFLICT).await;
    assert_eq!(error["code"], "skill_exists");
    assert!(state.store.get(id).unwrap().market.is_none());
    assert_eq!(state.skills.names(id).unwrap(), before);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 16);
    assert_eq!(fs::read_to_string(&blocked).unwrap(), "owner");
    fs::remove_file(blocked).unwrap();
    adopt_request(&state, "chrome", id, StatusCode::OK).await;
    assert_eq!(state.skills.names(id).unwrap().len(), 20);
    fs::remove_dir_all(root).unwrap();
}

async fn market_request(
    state: &Arc<AppsState>,
    path: &str,
    input: Value,
    expected: StatusCode,
) -> Value {
    use axum::{body::Body, http::Request};
    use tower::Service;
    let method = if input.is_null() { "DELETE" } else { "POST" };
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/market/{path}"))
        .header("content-type", "application/json")
        .body(Body::from(input.to_string()))
        .unwrap();
    response(router(state.clone()).call(request).await.unwrap(), expected).await
}

#[tokio::test]
async fn source_ids_can_be_the_same_as_action_names() {
    use market::test_support::{archive, Server};
    let state = AppsState::for_test(None, None);
    let server = Server::new().await;
    state.market.test_client(&server.client);
    for id in ["preview", "refresh"] {
        server.ok(archive(id, "Initial"));
        let preview = state.market.preview(server.url.clone()).await.unwrap();
        state
            .market
            .add(preview["token"].as_str().unwrap())
            .unwrap();
        market_request(
            &state,
            &format!("sources/{id}"),
            Value::Null,
            StatusCode::OK,
        )
        .await;
        assert_eq!(state.market.snapshot().unwrap().list().len(), 1);
    }
    fs::remove_dir_all(state.test_entries.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn community_preview_install_adopt_review_update_and_remove_are_source_scoped() {
    use market::test_support::{pack, source, Server};
    let state = AppsState::for_test(None, None);
    let home = state.test_entries.parent().unwrap();
    let server = Server::new().await;
    state.market.test_client(&server.client);
    let mut files = source("friends", "Original");
    files.insert("apps/broken/app.json".into(), b"{}".to_vec());
    let archive = pack(&files, &[]);
    server.ok(archive.clone());
    let preview = market_request(
        &state,
        "sources/preview",
        json!({"url":server.url}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        preview["source"],
        json!({"id":"friends","name":{"zh":"社区","en":"Community"}})
    );
    assert_eq!(preview["skipped"], 1);
    assert_eq!(preview["apps"][0]["skills"], json!(["guide"]));
    assert_eq!(preview["apps"][0]["url"], "https://example.test/");
    assert!(!home.join("market").exists());
    let token = json!({"token":preview["token"]});
    market_request(&state, "sources", token.clone(), StatusCode::OK).await;
    market_request(&state, "sources", token, StatusCode::CONFLICT).await;
    assert_eq!(
        fs::read(home.join("market/friends.tar.gz")).unwrap(),
        archive
    );
    let friends = || {
        catalog(&state, BOTH).unwrap()["apps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["source"] == "friends" && p["id"] == "github")
            .unwrap()
            .clone()
    };
    custom(&state, "mine", Some("https://example.test/custom"));
    let reviewed = |id: &str| json!({"source":"friends","id":"github","app_id":id,"digest":friends()["digest"]});
    let pair = reviewed("mine");
    assert_eq!(
        skill_list(&state, "mine").await["market"],
        json!({"source":"friends","id":"github","missing":1,"digest":pair["digest"],
            "source_name":preview["source"]["name"],"skills":[{"name":"guide","description":"Test","body":"Original"}]})
    );
    adopt_request(&state, "github", "mine", StatusCode::CONFLICT).await;
    market_request(&state, "adopt", pair.clone(), StatusCode::OK).await;
    let input = json!({"source":"friends","id":"github","lang":"en","digest":friends()["digest"]});
    let installed = response(
        install_with(state.clone(), input, BOTH).await,
        StatusCode::CREATED,
    )
    .await;
    let id = installed["app"]["id"].as_str().unwrap();
    assert_eq!(installed["app"]["url"], "https://example.test/");
    assert_eq!(friends()["installed"].as_array().unwrap().len(), 2);
    assert!(
        listed(&catalog(&state, BOTH).unwrap(), "github")["installed"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let new = |name: &str| format!("---\nname: {name}\ndescription: Test\n---\nNew\n");
    files.insert(
        "apps/github/skills/guide/SKILL.md".into(),
        new("guide").into_bytes(),
    );
    files.insert(
        "apps/github/skills/extra/SKILL.md".into(),
        new("extra").into_bytes(),
    );
    server.ok(pack(&files, &[]));
    market_request(
        &state,
        "sources/refresh",
        json!({"id":"friends"}),
        StatusCode::OK,
    )
    .await;
    market::update_official_skills(&state.store, &state.skills);
    let guide = |id: &str| state.skills.document(id, "guide").unwrap().unwrap();
    assert!(guide(id).contains("Original"));
    let copy = |id: &str| {
        friends()["installed"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(copy(id)["updates"], json!(["extra", "guide"]));
    assert_eq!(
        copy(id)["changes"][1],
        json!({"name":"guide","installed":guide(id),"new":new("guide")})
    );
    let path = home.join("app-skills/mine/guide/SKILL.md");
    fs::write(&path, "owner edit").unwrap();
    assert_eq!(copy("mine")["updates"], json!(["extra"]));
    market_request(
        &state,
        "update",
        json!({"source":"official","id":"github","app_id":id}),
        StatusCode::CONFLICT,
    )
    .await;
    market_request(&state, "update", reviewed("mine"), StatusCode::OK).await;
    assert_eq!(guide("mine"), "owner edit");
    assert_eq!(guide(id).lines().last(), Some("Original"));
    market_request(&state, "update", reviewed(id), StatusCode::OK).await;
    assert_eq!(guide(id), new("guide"));
    assert_eq!(copy(id)["updates"], json!([]));
    // Retire an unchanged skill but leave an edited skill and a manual deletion alone.
    state.skills.delete("mine", "extra").unwrap();
    files.remove("apps/github/skills/guide/SKILL.md");
    server.ok(pack(&files, &[]));
    market_request(
        &state,
        "sources/refresh",
        json!({"id":"friends"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(copy("mine")["updates"], json!([]));
    assert_eq!(copy(id)["updates"], json!(["guide"]));
    assert_eq!(copy(id)["changes"][0]["new"], Value::Null);
    market_request(&state, "update", reviewed(id), StatusCode::OK).await;
    assert!(state.skills.document(id, "guide").unwrap().is_none());

    let before = state.store.list().unwrap().len();
    market_request(&state, "sources/friends", Value::Null, StatusCode::OK).await;
    assert!(!home.join("market/friends.tar.gz").exists());
    assert_eq!(
        catalog(&state, BOTH).unwrap()["sources"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(state.store.list().unwrap().len(), before);
    assert_eq!(
        state.store.get(id).unwrap().market.unwrap().source,
        "friends"
    );
    assert_eq!(guide("mine"), "owner edit");
    assert_eq!(
        state.skills.document(id, "extra").unwrap().unwrap(),
        new("extra")
    );
    market_request(&state, "update", pair, StatusCode::NOT_FOUND).await;
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn missing_or_superseded_digest_cannot_install_adopt_or_update() {
    use market::test_support::{pack, source, Server};
    let state = AppsState::for_test(None, None);
    let home = state.test_entries.parent().unwrap();
    let server = Server::new().await;
    state.market.test_client(&server.client);
    server.ok(pack(&source("friends", "Reviewed"), &[]));
    let preview = state.market.preview(server.url.clone()).await.unwrap();
    state
        .market
        .add(preview["token"].as_str().unwrap())
        .unwrap();
    let listing = catalog(&state, BOTH).unwrap();
    assert!(listed(&listing, "github").get("digest").is_none());
    let old = &listing["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pkg| pkg["source"] == "friends")
        .unwrap()["digest"];
    assert_eq!(old.as_str().unwrap().len(), 64);
    for id in ["owned", "candidate"] {
        custom(&state, id, Some("https://example.test/"));
    }
    market_request(
        &state,
        "adopt",
        json!({"source":"friends","id":"github","app_id":"owned","digest":old}),
        StatusCode::OK,
    )
    .await;
    save(&state, "candidate", "guide");
    let before = state.store.order().unwrap();
    let origin = state.store.get("owned").unwrap().market.unwrap();
    let document = |id: &str| state.skills.document(id, "guide").unwrap().unwrap();
    let personal = document("candidate");
    let original = document("owned");

    // Same version, different skill bytes. The editor should offer only the
    // missing document, bound to the digest of the entire current package.
    let mut changed = source("friends", "Unseen");
    changed.insert(
        "apps/github/skills/extra/SKILL.md".into(),
        b"---
name: extra
description: Added
---
Unseen too"
            .to_vec(),
    );
    server.ok(pack(&changed, &[]));
    state.market.refresh(Some("friends")).await.unwrap();
    let editor = &skill_list(&state, "candidate").await["market"];
    assert_ne!(editor["digest"], *old);
    assert_eq!(editor["missing"], 1);
    assert_eq!(
        editor["skills"],
        json!([{"name":"extra","description":"Added","body":"Unseen too"}])
    );
    let creation_id = uuid::Uuid::new_v4().to_string();
    for digest in [None, Some(old), Some(&json!(123))] {
        for (route, mut input) in [
            ("install", json!({"creation_id":creation_id,"lang":"zh"})),
            ("adopt", json!({"app_id":"candidate"})),
            ("update", json!({"app_id":"owned"})),
        ] {
            input["source"] = json!("friends");
            input["id"] = json!("github");
            if let Some(digest) = digest {
                input["digest"] = digest.clone();
            }
            let error = market_request(&state, route, input, StatusCode::CONFLICT).await;
            assert_eq!(error["code"], "market_changed", "{route}");
            assert_eq!(state.store.order().unwrap(), before);
            assert!(state.store.get_optional(&creation_id).unwrap().is_none());
            assert!(!home.join("app-skills").join(&creation_id).exists());
            assert!(!state.test_entries.exists());
            assert!(state.store.get("candidate").unwrap().market.is_none());
            assert_eq!(
                state.store.get("owned").unwrap().market.as_ref(),
                Some(&origin)
            );
            assert_eq!(document("candidate"), personal);
            assert_eq!(document("owned"), original);
            for id in ["candidate", "owned"] {
                assert!(state.skills.document(id, "extra").unwrap().is_none());
            }
        }
    }
    fs::remove_dir_all(home).unwrap();
}
