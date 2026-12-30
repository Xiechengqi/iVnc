use super::task::{clean_page_title, TaskView};
use crate::apps::{app::AppType, chrome, store::AppStore};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Links {
    pub pages: BTreeMap<String, String>,
    pub pictures: BTreeMap<u8, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub numbered: BTreeMap<usize, String>,
}
impl Links {
    pub fn is_empty(&self) -> bool {
        self.pages.is_empty() && self.pictures.is_empty() && self.numbered.is_empty()
    }

    // Another done during cleanup can replace the answer while a lookup runs.
    pub fn for_answer(&self, view: &TaskView) -> Self {
        let mut links = self.clone();
        // History lookups only supply page and picture URLs. Inline citations
        // already belong to the current answer, including a replacement done.
        links.numbered.clone_from(&view.links.numbered);
        links.pages.retain(|title, _| view.pages.contains(title));
        links
            .pictures
            .retain(|n, _| view.pictures.iter().any(|p| p.number == *n));
        links
    }
}
impl std::fmt::Debug for Links {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Links").finish_non_exhaustive()
    }
}

fn address(raw: &str) -> Option<String> {
    let mut url = reqwest::Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
        return None;
    }
    url.set_password(None).ok()?;
    url.set_username("").ok()?;
    Some(url.into())
}

pub(super) fn copied_address(raw: &str) -> Option<String> {
    // Do not let URL normalization repair incomplete or ambiguous hrefs.
    let (scheme, rest) = raw.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || authority.is_empty()
        || authority.contains('@')
        || raw.contains(['\\', '<', '>', '"'])
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        || raw.len() > 2048
    {
        return None;
    }
    address(raw).filter(|url| url.len() <= 2048)
}

fn history(
    profile: &Path,
    since: u64,
    titles: &BTreeSet<&str>,
) -> Option<BTreeMap<String, String>> {
    // Chrome holds an exclusive lock. Immutable mode neither takes a lock nor
    // creates journal files. NOFOLLOW also rejects a symlinked Default directory.
    let dir = profile.join("Default");
    if !dir.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let path = dir.join("History");
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut uri = reqwest::Url::from_file_path(path).ok()?;
    uri.set_query(Some("immutable=1"));
    let db = Connection::open_with_flags(
        uri.as_str(),
        OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .ok()?;
    let start = i64::try_from(since)
        .ok()?
        .checked_add(11_644_473_600_000)?
        .checked_mul(1000)?;
    let mut query = db
        .prepare(
            "SELECT title,url FROM urls WHERE last_visit_time >= ?1 ORDER BY last_visit_time DESC",
        )
        .ok()?;
    let mut rows = query.query([start]).ok()?;
    let mut found = BTreeMap::new();
    while let Some(row) = rows.next().ok()? {
        let Some(title) = row
            .get_ref(0)
            .ok()?
            .as_str()
            .ok()
            .and_then(clean_page_title)
        else {
            continue;
        };
        if titles.contains(title.as_str()) && !found.contains_key(&title) {
            if let Some(url) = row.get_ref(1).ok()?.as_str().ok().and_then(address) {
                found.insert(title, url);
            }
        }
        if found.len() == titles.len() {
            break;
        }
    }
    Some(found)
}

pub(super) fn resolve(store: &AppStore, view: &TaskView) -> Links {
    let mut links = view.links.clone();
    let mut wanted = BTreeMap::<&str, BTreeSet<&str>>::new();
    for (title, app) in &view.page_apps {
        wanted.entry(app).or_default().insert(title);
    }
    for p in &view.pictures {
        if let Some(title) = &p.page {
            wanted.entry(&p.app).or_default().insert(title);
        }
    }
    for (id, titles) in wanted {
        let Ok(app) = store.get(id) else { continue };
        if app.app_type != AppType::DesktopApp || !chrome::generated(&app) {
            continue;
        }
        let Ok(profile) = chrome::resolve(&app) else {
            continue;
        };
        let Some(found) = history(&profile.profile_dir, view.started_at, &titles) else {
            continue;
        };
        for (title, url) in found {
            for p in &view.pictures {
                if p.app == id && p.page.as_ref() == Some(&title) {
                    links.pictures.insert(p.number, url.clone());
                }
            }
            if view.page_apps.get(&title).is_some_and(|app| app == id) {
                links.pages.insert(title, url);
            }
        }
    }
    links
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn locked_history_only_yields_recent_matching_web_addresses_without_credentials() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("A profile ? #");
        let titles = BTreeSet::from(["News", "Old", "Other", "Local"]);
        assert!(history(&profile, 1000, &titles).is_none());
        fs::create_dir_all(profile.join("Default")).unwrap();
        let path = profile.join("Default/History");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE urls(title TEXT, url TEXT, last_visit_time INTEGER);
            INSERT INTO urls VALUES
              ('Old','https://old.example',11644473600999999),
              ('Different','https://wrong.example',11644473601000000),
              ('News','https://prior.example',11644473601000000),
              ('(2) News ','https://alice:pass@read.example/path?q=1',11644473601000001),
              ('Local','file:///home/user',11644473601000002),
              ('Other','javascript:alert(4)',11644473601000003);
            PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE;",
        )
        .unwrap();
        let original = fs::read(&path).unwrap();
        let found = history(&profile, 1000, &titles).unwrap();
        assert_eq!(
            found,
            BTreeMap::from([("News".into(), "https://read.example/path?q=1".into())])
        );
        assert_eq!(original, fs::read(&path).unwrap());
        assert_eq!(fs::read_dir(profile.join("Default")).unwrap().count(), 1);
        drop(db);
        fs::rename(profile.join("Default"), root.path().join("other")).unwrap();
        symlink(root.path().join("other"), profile.join("Default")).unwrap();
        assert!(history(&profile, 1000, &titles).is_none());
        fs::remove_file(profile.join("Default")).unwrap();
        fs::create_dir(profile.join("Default")).unwrap();
        symlink(root.path().join("other/History"), &path).unwrap();
        assert!(history(&profile, 1000, &titles).is_none());
        fs::remove_file(&path).unwrap();
        fs::write(&path, "not a database").unwrap();
        assert!(history(&profile, 1000, &titles).is_none());
    }
}
