use super::*;
use serde_json::{json, Value};
use std::collections::BTreeSet;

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
