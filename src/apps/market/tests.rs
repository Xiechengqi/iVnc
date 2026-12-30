use super::*;
use crate::apps::{skills::SkillStore, store::AppStore};
use serde_json::{json, Value};
use std::{collections::BTreeSet, fs, os::unix::fs::MetadataExt};

#[test]
fn every_builtin_package_and_skill_is_valid() {
    let market = builtin().unwrap();
    assert_eq!(market.source.id, "official");
    let directories: BTreeSet<_> = Builtin::iter()
        .filter(|path| *path != "market.json")
        .map(|path| {
            path.strip_prefix("apps/")
                .unwrap()
                .split_once('/')
                .unwrap()
                .0
                .to_owned()
        })
        .collect();
    assert_eq!(directories.len(), 15);
    assert_eq!(
        market
            .apps
            .iter()
            .map(|p| p.manifest.id.clone())
            .collect::<BTreeSet<_>>(),
        directories
    );
    assert_eq!(
        market.apps.iter().map(|p| p.skills.len()).sum::<usize>(),
        19
    );
}

fn fixture() -> Files {
    [
        "market.json",
        "apps/github/app.json",
        "apps/chrome/app.json",
    ]
    .into_iter()
    .map(|name| {
        (
            name.to_owned(),
            Builtin::get(name).unwrap().data.into_owned(),
        )
    })
    .collect()
}

fn only_chrome(files: &Files) {
    let market = read(files).unwrap();
    assert_eq!(market.apps.len(), 1);
    assert_eq!(market.apps[0].manifest.id, "chrome");
}

#[test]
fn bad_manifests_are_isolated_and_unknown_fields_are_ignored() {
    let mut files = fixture();
    let path = "apps/github/app.json";
    let original: Value = serde_json::from_slice(&files[path]).unwrap();
    files.insert(path.into(), b"{".to_vec());
    only_chrome(&files);
    for (key, value) in [
        ("id", json!("wrong")),
        ("id", json!("../github")),
        ("category", json!("unknown")),
        ("kind", json!("native")),
        ("color", json!("#abcdex")),
        ("color", json!("red")),
        ("url", json!("http://github.com")),
        ("url", json!("javascript:alert(1)")),
        ("url", json!("https://user@host/")),
        ("url", Value::Null),
        ("homepage", json!("http://example.com/")),
        ("version", json!(1)),
        ("name", json!({"en":"a".repeat(257),"zh":"图"})),
        ("summary", json!({"zh":"图"})),
    ] {
        let mut app = original.clone();
        app[key] = value;
        files.insert(path.into(), app.to_string().into_bytes());
        only_chrome(&files);
    }
    let mut app = original;
    app["extra"] = json!(true);
    files.insert(path.into(), app.to_string().into_bytes());
    assert_eq!(read(&files).unwrap().apps.len(), 2);
    files.remove(path);
    for id in ["..", "bad--id", "Upper", &"a".repeat(65), "a/b", "a\\b"] {
        app["id"] = json!(id);
        let path = format!("apps/{id}/app.json");
        files.insert(path.clone(), app.to_string().into_bytes());
        only_chrome(&files);
        files.remove(&path);
    }
}

#[test]
fn invalid_skill_or_icon_rejects_the_whole_package() {
    let skill =
        |name: &str| format!("---\nname: {name}\ndescription: Works\n---\nRead this.").into_bytes();
    for (path, data) in [
        ("skills/demo/SKILL.md", b"bad".to_vec()),
        ("skills/demo/SKILL.md", skill("other")),
        ("skills/demo/SKILL.md", vec![0xff]),
        ("skills/../SKILL.md", skill("demo")),
        ("skills/demo/../demo/SKILL.md", skill("demo")),
        (
            "skills/demo/SKILL.md",
            [skill("demo"), vec![b'x'; skills::MAX_BYTES]].concat(),
        ),
        ("icon.png", b"not a png".to_vec()),
    ] {
        let mut files = fixture();
        files.insert(format!("apps/github/{path}"), data);
        only_chrome(&files);
    }
    let mut files = fixture();
    for i in 0..=skills::MAX_SKILLS {
        files.insert(
            format!("apps/github/skills/a-{i}/SKILL.md"),
            skill(&format!("a-{i}")),
        );
    }
    only_chrome(&files);
}

#[test]
fn web_matches_only_the_normalized_launch_or_homepage_host_and_port() {
    let mut files = fixture();
    let path = "apps/github/app.json";
    let mut manifest: Value = serde_json::from_slice(&files[path]).unwrap();
    manifest["url"] = json!("https://www.GitHub.com:443/explore");
    manifest["homepage"] = json!("https://docs.example.org:8443/");
    files.insert(path.into(), manifest.to_string().into_bytes());
    let catalog = read(&files).unwrap();
    let mut app = ManagedApp::for_test("own", AppType::DesktopApp);
    // A Chrome-backed web app should never match the Chrome browser package.
    app.chrome = Some(Default::default());
    for (url, matches) in [
        ("https://github.com/", true),
        ("https://WWW.GITHUB.COM:443/account?tab=1", true),
        ("http://github.com", true),
        ("http://www.github.com:80/my-account", true),
        ("https://github.com:80/", false),
        ("http://github.com:443/", false),
        ("https://github.com:8443", false),
        ("https://www.docs.example.org:8443/work", true),
        ("https://docs.example.org", false),
        ("https://other.com/github.com", false),
        ("https://m.github.com", false),
        ("https://www.www.github.com", false),
        ("https://github.com.example.org", false),
        ("https://other@github.com", false),
        ("file://github.com", false),
        ("not a url", false),
    ] {
        app.url = Some(url.into());
        assert_eq!(
            catalog.matching(&app).map(|p| p.manifest.id.as_str()),
            matches.then_some("github"),
            "{url}"
        );
    }
    app.url = Some("https://github.com".into());
    for kind in [AppType::RemoteApp, AppType::BackgroundApp, AppType::CliApp] {
        app.app_type = kind;
        assert!(catalog.matching(&app).is_none());
    }
    app.app_type = AppType::DesktopApp;
    app.market = Some(catalog.apps[0].origin());
    assert!(catalog.matching(&app).is_none());
}

#[test]
fn chrome_matches_builtin_and_generated_presets_only() {
    let market = builtin().unwrap();
    let mut app = ManagedApp::for_test("custom", AppType::DesktopApp);
    app.name = "Chrome".into();
    app.exec_command = Some("google-chrome https://github.com".into());
    assert!(market.matching(&app).is_none());
    app.chrome = Some(Default::default());
    assert_eq!(market.matching(&app).unwrap().manifest.id, "chrome");
    app.chrome.as_mut().unwrap().mode = chrome::CommandMode::Manual;
    assert!(market.matching(&app).is_none());
    app.id = BUILTIN_CHROME_ID.into();
    assert_eq!(market.matching(&app).unwrap().manifest.id, "chrome");
    app.app_type = AppType::RemoteApp;
    assert!(market.matching(&app).is_none());
}

#[test]
fn only_first_package_by_id_matches() {
    let mut files = fixture();
    let mut other: Value = serde_json::from_slice(&files["apps/github/app.json"]).unwrap();
    other["id"] = json!("another");
    files.insert(
        "apps/another/app.json".into(),
        other.to_string().into_bytes(),
    );
    let market = read(&files).unwrap();
    let mut app = ManagedApp::for_test("own", AppType::DesktopApp);
    app.url = Some("https://github.com".into());
    assert_eq!(market.matching(&app).unwrap().manifest.id, "another");
}

fn release(docs: &[(&str, &str)]) -> Catalog {
    let mut files = fixture();
    for (name, text) in docs {
        let raw = format!("---\nname: {name}\ndescription: Help\n---\n{text}\n");
        files.insert(
            format!("apps/github/skills/{name}/SKILL.md"),
            raw.into_bytes(),
        );
    }
    read(&files).unwrap()
}

fn github(catalog: &Catalog) -> &Package {
    catalog
        .apps
        .iter()
        .find(|p| p.manifest.id == "github")
        .unwrap()
}

#[test]
fn startup_reconciles_exact_bytes_even_at_same_version_and_preserves_resources() {
    let root = tempfile::tempdir().unwrap();
    let store = AppStore::in_memory();
    let skills = SkillStore::new(root.path());
    let id = "my-github";
    let mut app = ManagedApp::for_test(id, AppType::DesktopApp);
    app.url = Some("https://github.com".into());
    store.add(&app).unwrap();
    let old = release(&[
        ("replace", "old"),
        ("repaired", "old"),
        ("edited", "old"),
        ("deleted", "old"),
        ("retire", "old"),
        ("keep", "old"),
        ("gone", "old"),
    ]);
    let new = release(&[
        ("replace", "new"),
        ("repaired", "new"),
        ("edited", "new"),
        ("deleted", "new"),
        ("fresh", "new"),
        ("collision", "new"),
        ("identical", "new"),
    ]);
    let old_package = github(&old);
    let package = github(&new);
    assert_eq!(old_package.manifest.version, package.manifest.version);
    old.update_apps(&store, &skills).unwrap();
    assert!(store.get(id).unwrap().market.is_none());
    assert!(!root.path().join("app-skills").exists());

    old_package.adopt(&store, &skills, id).unwrap();
    let original = old_package.origin();
    let dir = root.path().join("app-skills").join(id);
    let path = |name: &str| dir.join(name).join("SKILL.md");
    let inode = |name: &str| fs::metadata(path(name)).unwrap().ino();
    let previous = fs::File::open(path("replace")).unwrap();
    for name in ["replace", "retire"] {
        fs::write(dir.join(name).join("notes.md"), "notes").unwrap();
    }
    let raw = |name: &str| &package.skills.iter().find(|s| s.name == name).unwrap().raw;
    fs::write(path("repaired"), raw("repaired")).unwrap();
    let repaired = inode("repaired");
    for name in ["edited", "keep"] {
        fs::write(path(name), "mine, even without YAML").unwrap();
    }
    for name in ["deleted", "gone"] {
        skills.delete(id, name).unwrap();
    }
    for name in ["collision", "identical"] {
        skills.save(id, name, raw(name), true).unwrap();
    }
    fs::write(path("collision"), "owner's file").unwrap();

    new.update_apps(&store, &skills).unwrap();
    assert_eq!(
        fs::read_to_string(path("replace")).unwrap(),
        *raw("replace")
    );
    assert_ne!(previous.metadata().unwrap().ino(), inode("replace"));
    assert_eq!(inode("repaired"), repaired);
    assert_eq!(fs::read_to_string(path("fresh")).unwrap(), *raw("fresh"));
    assert!(!path("deleted").exists());
    assert!(!path("retire").exists());
    assert!(!path("gone").exists());
    for name in ["edited", "keep"] {
        assert_eq!(
            fs::read_to_string(path(name)).unwrap(),
            "mine, even without YAML"
        );
    }
    for name in ["replace", "retire"] {
        assert_eq!(
            fs::read_to_string(dir.join(name).join("notes.md")).unwrap(),
            "notes"
        );
    }
    assert_eq!(
        fs::read_to_string(path("collision")).unwrap(),
        "owner's file"
    );
    assert_eq!(
        fs::read_to_string(path("identical")).unwrap(),
        *raw("identical")
    );
    let mut expected = package.origin();
    for name in ["deleted", "edited"] {
        expected
            .skills
            .insert(name.into(), original.skills[name].clone());
    }
    expected.skills.remove("collision");
    expected.skills.remove("identical");
    assert_eq!(store.get(id).unwrap().market.unwrap(), expected);
    assert_eq!(skills.snapshot(id)["replace"].files["notes.md"], "notes");

    // Restoring the old bytes opts this skill back into updates. A deleted
    // skill stays deleted and an unsupported version string is just a label.
    let old_text = &old_package
        .skills
        .iter()
        .find(|s| s.name == "edited")
        .unwrap()
        .raw;
    fs::write(path("edited"), old_text).unwrap();
    let mut later = release(&[
        ("edited", "later"),
        ("deleted", "later"),
        ("retire", "back"),
    ]);
    later
        .apps
        .iter_mut()
        .find(|p| p.manifest.id == "github")
        .unwrap()
        .manifest
        .version = "preview".into();
    later.update_apps(&store, &skills).unwrap();
    let current = store.get(id).unwrap().market.unwrap();
    assert_eq!(current.version, "preview");
    assert_eq!(current.skills["deleted"], original.skills["deleted"]);
    assert!(!path("deleted").exists());
    let snapshot = skills.snapshot(id);
    assert_eq!(snapshot["edited"].body, "later");
    assert_eq!(snapshot["retire"].body, "back");
    assert_eq!(snapshot["retire"].files["notes.md"], "notes");
}

#[test]
fn startup_isolates_broken_files_and_ignores_other_sources_and_missing_packages() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let store = AppStore::in_memory();
    let skills = SkillStore::new(root.path());
    let old = release(&[("read", "original")]);
    let new = release(&[("read", "updated")]);
    let doc = &github(&old).skills[0];
    let path = |id: &str| {
        root.path()
            .join("app-skills")
            .join(id)
            .join("read/SKILL.md")
    };
    let outside = root.path().join("outside");
    fs::write(&outside, &doc.raw).unwrap();
    for id in [
        "link",
        "invalid",
        "oversize",
        "community",
        "missing",
        "healthy",
    ] {
        let mut app = ManagedApp::for_test(id, AppType::DesktopApp);
        app.name = id.into();
        let mut origin = github(&old).origin();
        if id == "community" {
            origin.source = "other".into();
        }
        if id == "missing" {
            origin.id = "removed".into();
        }
        app.market = Some(origin);
        store.add(&app).unwrap();
        skills.save(id, "read", &doc.raw, true).unwrap();
    }
    fs::remove_file(path("link")).unwrap();
    symlink(&outside, path("link")).unwrap();
    fs::write(path("invalid"), [0xff]).unwrap();
    fs::write(path("oversize"), vec![b'a'; skills::MAX_BYTES + 1]).unwrap();
    new.update_apps(&store, &skills).unwrap();
    for id in ["link", "invalid", "oversize"] {
        assert_eq!(
            store.get(id).unwrap().market.unwrap(),
            github(&old).origin()
        );
    }
    assert!(path("link").is_symlink());
    assert_eq!(fs::read_to_string(outside).unwrap(), doc.raw);
    assert_eq!(fs::read(path("invalid")).unwrap(), [0xff]);
    assert_eq!(
        fs::metadata(path("oversize")).unwrap().len(),
        skills::MAX_BYTES as u64 + 1
    );
    for id in ["community", "missing"] {
        assert_eq!(fs::read_to_string(path(id)).unwrap(), doc.raw);
    }
    assert_eq!(skills.snapshot("healthy")["read"].body, "updated");
    assert_eq!(
        store.get("healthy").unwrap().market.unwrap(),
        github(&new).origin()
    );
}

#[test]
fn digest_covers_parsed_manifest_and_all_exact_documents_in_name_order() {
    let mut files = test_support::source("friends", "Guide");
    let skill = "apps/github/skills/alpha/SKILL.md";
    files.insert(
        skill.into(),
        b"---\nname: alpha\ndescription: First\n---\nInstructions".to_vec(),
    );
    let digest = |files: &Files| github(&read(files).unwrap()).digest.clone().unwrap();
    let initial = digest(&files);
    let app = "apps/github/app.json";
    let mut manifest: Value = serde_json::from_slice(&files[app]).unwrap();
    manifest["ignored"] = json!(true);
    files.insert(app.into(), serde_json::to_vec(&manifest).unwrap());
    assert_eq!(digest(&files), initial);
    manifest["summary"]["en"] = json!("Revised description");
    files.insert(app.into(), serde_json::to_vec(&manifest).unwrap());
    let changed = digest(&files);
    assert_ne!(changed, initial);
    for path in [skill, "apps/github/skills/guide/SKILL.md"] {
        let mut edited = files.clone();
        // Even an extra trailing newline that the rendered body trims matters.
        edited.get_mut(path).unwrap().push(b'\n');
        assert_ne!(digest(&edited), changed);
        edited.remove(path);
        assert_ne!(digest(&edited), changed);
    }
}
