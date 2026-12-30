use super::*;
use parse::parse;
use std::os::unix::fs::symlink;

fn document(name: &str) -> String {
    format!("---\nname: {name}\ndescription: Works here\n---\nRead me.\n")
}

#[test]
fn market_install_discards_partially_written_skills_and_never_replaces_an_app() {
    let root = tempfile::tempdir().unwrap();
    let store = SkillStore::new(root.path());
    let raw = document("first");
    let skill = ("first", raw.as_str());
    let error = store.install("id", [skill, skill].into_iter()).unwrap_err();
    assert_eq!(error.code, "skill_exists");
    assert_eq!(fs::read_dir(&store.root).unwrap().count(), 0);

    store.save("id", "owner", &document("owner"), true).unwrap();
    assert!(store.install("id", [skill].into_iter()).is_err());
    assert_eq!(fs::read_dir(&store.root).unwrap().count(), 1);
    let snapshot = store.snapshot("id");
    assert_eq!(snapshot.len(), 1);
    assert!(snapshot.contains_key("owner"));
}

#[test]
fn strict_frontmatter_limits_and_optional_fields() {
    let full = "---\nname: test-1\ndescription: >-\n  first\n  second\nlicense: MIT\ncompatibility: desktop\nmetadata: {author: Example, version: '1'}\nallowed-tools: Shell\nextra: [x, {nested: y}]\n---\n **Hello** \n";
    let doc = parse(full, true).unwrap();
    assert_eq!(doc.description, "first second");
    assert_eq!(doc.body, "**Hello**");
    for name in [
        "Upper",
        "-bad",
        "bad-",
        "bad--name",
        "a_b",
        "../x",
        "",
        &"x".repeat(65),
    ] {
        assert!(parse(&document(name), true).is_err(), "{name}");
    }
    assert!(parse(&document(&"y".repeat(64)), true).is_ok());
    for desc in ["", "''", "null", "[]", &"界".repeat(1025)] {
        assert!(
            parse(&document("test").replace("Works here", desc), true).is_err(),
            "{desc}"
        );
    }
    assert!(parse(
        &document("test").replace("Works here", &"字".repeat(1024)),
        true
    )
    .is_ok());
    assert!(parse(&full.replace("desktop", &"界".repeat(500)), true).is_ok());
    assert!(parse(&full.replace("desktop", &"界".repeat(501)), true).is_err());
    assert!(parse(&full.replace(" **Hello** ", ""), true).is_err());
    assert!(parse(&full.replace("name: test-1", "name: x\nname: y"), true).is_err());
    let max = format!("{full}{}", "a".repeat(MAX_BYTES - full.len()));
    assert!(parse(&max, true).is_ok());
    assert!(parse(&(max + "!"), true).is_err());
}

#[test]
fn save_preserves_community_frontmatter_byte_for_byte() {
    let root = tempfile::tempdir().unwrap();
    let store = SkillStore::new(root.path());
    let raw = r#"---
name: demo
description: Use when: it's needed
metadata: {"openclaw": {"requires": {"bins": ["curl"]}}}
allowed-tools:
  - Read
  - Write
license: {id: MIT}
compatibility: [desktop, mobile]
---
Read me.
"#
    .replace('\n', "\r\n");
    store.save("id", "demo", &raw, true).unwrap();
    let list = store.list("id").unwrap();
    assert_eq!(list[0].raw, raw);
    assert_eq!(list[0].description, "Use when: it's needed");
    assert_eq!(store.snapshot("id")["demo"].body, "Read me.");
}

#[test]
fn hidden_skill_directories_are_skipped_and_do_not_use_slots() {
    let root = tempfile::tempdir().unwrap();
    let store = SkillStore::new(root.path());
    let app = store.app("id", true).unwrap();
    for name in [".ivnc-stale", ".draft"] {
        let dir = app.child(name, true).unwrap();
        fs::write(dir.path().join(DOCUMENT), document("hidden")).unwrap();
    }
    assert!(store.list("id").unwrap().is_empty());
    assert!(store.snapshot("id").is_empty());
    for i in 0..MAX_SKILLS {
        let name = format!("skill-{i}");
        store.save("id", &name, &document(&name), true).unwrap();
    }
    assert_eq!(store.list("id").unwrap().len(), MAX_SKILLS);
    assert_eq!(store.snapshot("id").len(), MAX_SKILLS);
}

#[test]
fn import_warns_or_skips_with_raw_text_and_reason() {
    let root = tempfile::tempdir().unwrap();
    let store = SkillStore::new(root.path());
    let app = store.app("id", true).unwrap();
    app.child(".git", true).unwrap();
    assert!(store.delete("id", ".git").is_err());
    app.child("unrelated", true).unwrap();
    assert!(store
        .save("id", "unrelated", &document("unrelated"), false)
        .is_err());
    assert!(store.delete("id", "unrelated").is_err());
    let cases = [
        (
            "a",
            document("Wrong").replace("Works here", "Use when: it's needed"),
        ),
        ("b", document("b").replace("description", "extra")),
        ("c", document("c").replace("Works here", "[unfinished")),
    ];
    for (name, raw) in &cases {
        fs::write(app.child(name, true).unwrap().path().join(DOCUMENT), raw).unwrap();
    }
    let list = store.list("id").unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].name, "a");
    assert_eq!(list[0].warning, Some("skill_name_mismatch"));
    assert_eq!(list[0].description, "Use when: it's needed");
    assert_eq!(list[0].body_chars, 8);
    assert_eq!(list[1].problem, Some("skill_description"));
    assert_eq!(list[2].problem, Some("skill_yaml"));
    assert_eq!(list[2].raw, cases[2].1);
    let snapshot = store.snapshot("id");
    assert_eq!(snapshot.len(), 1);
    assert_eq!(snapshot["a"].body, "Read me.");
}

#[test]
fn rejects_aliases_anchors_and_deep_yaml_even_on_import() {
    for extra in [
        "x: &s value",
        "x: &seq [1, 2]",
        "x: &map {a: b}",
        "x: *missing",
        "x: &a [one]\ny: [*a, *a]",
        &format!("x: {}0{}", "[".repeat(30), "]".repeat(30)),
    ] {
        let raw = document("test").replace("Works here", &format!("Works here\n{extra}"));
        for strict in [true, false] {
            assert!(parse(&raw, strict).is_err(), "{extra}");
        }
    }
    assert!(parse(
        &document("test").replace("Works here", "'*name &anchor'"),
        true
    )
    .is_ok());
}

#[test]
fn atomic_rename_preserves_bundle_conflicts_and_count() {
    let root = tempfile::tempdir().unwrap();
    let store = SkillStore::new(root.path());
    let raw = document("old")
        .replace("Works here", "Works here\nextra: [1, 2]")
        .replace('\n', "\r\n");
    store.save("id", "old", &raw, false).unwrap();
    let dir = root.path().join("app-skills/id/old");
    fs::create_dir(dir.join("scripts")).unwrap();
    fs::write(dir.join("scripts/script.sh"), "exit 1").unwrap();
    let original = File::open(dir.join(DOCUMENT)).unwrap();
    let list = store.list("id").unwrap();
    assert_eq!(list[0].raw, raw);
    assert!(list[0].has_scripts);
    for i in 1..MAX_SKILLS {
        let name = format!("skill-{i}");
        store.save("id", &name, &document(&name), false).unwrap();
    }
    assert_eq!(
        store
            .save("id", "more", &document("more"), false)
            .unwrap_err()
            .code,
        "skill_limit"
    );
    assert_eq!(
        store
            .save("id", "old", &document("skill-1"), false)
            .unwrap_err()
            .code,
        "skill_exists"
    );
    assert_eq!(
        store
            .save("id", "old", &document("old"), true)
            .unwrap_err()
            .code,
        "skill_exists"
    );
    store.save("id", "old", &document("new"), false).unwrap();
    assert_eq!(io::read_to_string(original).unwrap(), raw);
    assert!(!dir.exists());
    let new = dir.with_file_name("new");
    assert_eq!(
        fs::read_to_string(new.join("scripts/script.sh")).unwrap(),
        "exit 1"
    );
    store.delete("id", "new").unwrap();
    assert!(!new.exists());
}

#[test]
fn refuses_unsafe_paths_links_nonregular_and_oversize_files() {
    let root = tempfile::tempdir().unwrap();
    let store = SkillStore::new(root.path());
    let save = |name: &str| store.save("id", name, &document("test"), false);
    for invalid in [".", "..", "../other", "/tmp", "dir/file"] {
        assert!(save(invalid).is_err());
        assert!(store.delete("id", invalid).is_err());
        assert!(store.snapshot(invalid).is_empty());
    }
    save("test").unwrap();
    let base = root.path().join("app-skills/id/test");
    let outside = root.path().join("secret.md");
    fs::write(&outside, document("outside")).unwrap();
    assert!(store
        .app("id", false)
        .unwrap()
        .read("../secret.md")
        .is_err());
    let refs = base.join("references");
    fs::create_dir(&refs).unwrap();
    fs::write(refs.join("good.md"), "OK").unwrap();
    fs::write(refs.join("large.txt"), vec![b'x'; MAX_BYTES + 1]).unwrap();
    fs::write(refs.join("bad.js"), "no").unwrap();
    symlink(root.path(), refs.join("escape")).unwrap();
    symlink(&outside, refs.join("link.md")).unwrap();
    fs::hard_link(&outside, refs.join("hard.md")).unwrap();
    rustix::fs::mkfifoat(
        rustix::fs::CWD,
        refs.join("pipe.md"),
        rustix::fs::Mode::RUSR,
    )
    .unwrap();
    assert_eq!(
        store.snapshot("id")["test"].files,
        BTreeMap::from([("references/good.md".into(), "OK".into())])
    );
    for name in ["link.md", "pipe.md", "large.txt"] {
        fs::rename(refs.join(name), base.join(DOCUMENT)).unwrap();
        assert!(store.list("id").unwrap()[0].problem.is_some());
        assert!(store.snapshot("id").is_empty());
        if name != "large.txt" {
            assert!(save("test").is_err());
        }
    }
    store.delete("id", "test").unwrap();
    symlink(root.path(), &base).unwrap();
    assert!(save("test").is_err());
    assert!(store.delete("id", "test").is_err());
    store.delete_app("id").unwrap();
    assert_eq!(fs::read_to_string(&outside).unwrap(), document("outside"));
    symlink(root.path(), root.path().join("app-skills/id")).unwrap();
    assert!(save("test").is_err());
    assert!(store.list("id").is_err());
}
