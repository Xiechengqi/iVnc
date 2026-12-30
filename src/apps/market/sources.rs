//! The registry contains immutable, already validated catalogues. A listing
//! takes an inexpensive snapshot and never waits for a download or re-parse.
use super::{
    archive, builtin,
    download::{self, Download},
    skills, Catalog, ManagedApp, Package, Source,
};
use crate::apps::error::ApiError;
use futures::{stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::time::Instant;

const MAX_SOURCES: usize = 20;
const PREVIEW_TTL: Duration = Duration::from_secs(600);
const CHECK_INTERVAL: i64 = 3600;

fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

#[derive(Clone, Deserialize, Serialize)]
struct Record {
    id: String,
    url: String,
    added_at: i64,
    checked_at: i64,
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    etag: Option<String>,
}

struct Entry {
    record: Record,
    // Keep a broken cache visible so it can be refreshed or removed.
    catalog: Option<Arc<Catalog>>,
    checking: tokio::sync::Mutex<()>,
}

impl Entry {
    fn new(record: Record, catalog: Option<Arc<Catalog>>) -> Arc<Self> {
        Arc::new(Self {
            record,
            catalog,
            checking: Default::default(),
        })
    }
}

pub(in crate::apps) struct Snapshot {
    builtin: &'static Catalog,
    entries: Vec<Arc<Entry>>,
}

impl Snapshot {
    pub fn catalogs(&self) -> impl Iterator<Item = &Catalog> {
        std::iter::once(self.builtin)
            .chain(self.entries.iter().filter_map(|e| e.catalog.as_deref()))
    }

    pub fn matching(&self, app: &ManagedApp) -> Option<(&Source, &Package)> {
        self.catalogs()
            .find_map(|c| c.matching(app).map(|package| (&c.source, package)))
    }

    pub fn list(&self) -> Vec<Value> {
        let mut sources = vec![
            json!({"id":self.builtin.source.id,"name":self.builtin.source.name,
            "url":null,"checked_at":null,"error":null,"builtin":true}),
        ];
        for entry in &self.entries {
            let r = &entry.record;
            let name = entry
                .catalog
                .as_ref()
                .map_or_else(|| json!({"zh":r.id,"en":r.id}), |c| json!(c.source.name));
            let mut source = json!({"id":r.id,"name":name,"url":r.url,"checked_at":r.checked_at,
                "error":r.error,"builtin":false});
            if let Some(code) = &r.error_code {
                source["error_code"] = json!(code);
            }
            sources.push(source);
        }
        sources
    }
}

struct Preview {
    token: String,
    expires: Instant,
    url: String,
    download: Download,
}

#[derive(Default)]
struct Registry {
    entries: Vec<Arc<Entry>>,
    preview: Option<Preview>,
}

impl Registry {
    fn available(&self, id: &str) -> Result<(), ApiError> {
        if id == "official" || self.entries.iter().any(|e| e.record.id == id) {
            return Err(ApiError::new(
                "market_id_taken",
                "This source ID is already in use",
            ));
        }
        if self.entries.len() >= MAX_SOURCES {
            return Err(ApiError::new(
                "market_source_limit",
                "You can add up to 20 sources",
            ));
        }
        Ok(())
    }
}

pub(in crate::apps) struct Sources {
    dir: PathBuf,
    registry: Mutex<Registry>,
    previewing: tokio::sync::Mutex<()>,
    client: OnceLock<reqwest::Client>,
}

fn storage(error: impl std::fmt::Display) -> ApiError {
    log::warn!("Cannot save market sources: {error}");
    ApiError::new("market_storage", "Could not save market sources")
}

fn not_found() -> ApiError {
    ApiError::new("market_source_missing", "Source not found")
}

fn changed_id() -> ApiError {
    ApiError::new("market_id_changed", "The source ID has changed")
}

impl Sources {
    pub fn new(home: &Path) -> Arc<Self> {
        let dir = home.join("market");
        let mut registry = Registry::default();
        let path = dir.join("sources.json");
        if !matches!(path.try_exists(), Ok(false)) {
            let loaded = archive::read_limited(&path, archive::COMPRESSED).and_then(|raw| {
                serde_json::from_slice::<Vec<Record>>(&raw)
                    .map_err(|e| ApiError::from(e.to_string()))
            });
            for mut record in loaded.unwrap_or_else(|e| {
                log::warn!("Cannot read {}: {e}", path.display());
                Vec::new()
            }) {
                if !skills::parse::valid_name(&record.id)
                    || registry.available(&record.id).is_err()
                    || download::address(&record.url).is_err()
                {
                    log::warn!("Ignoring invalid market source {:?}", record.id);
                    continue;
                }
                let cache = dir.join(format!("{}.tar.gz", record.id));
                let catalog = archive::read_limited(&cache, archive::COMPRESSED)
                    .and_then(|bytes| archive::parse(&bytes))
                    .and_then(|catalog| {
                        if catalog.source.id == record.id {
                            Ok(Arc::new(catalog))
                        } else {
                            Err(changed_id())
                        }
                    })
                    .map_err(|e| {
                        log::warn!("Cannot load {}: {e}", cache.display());
                        record.error = Some(e.message);
                        record.error_code = Some(e.code.into());
                        record.etag = None;
                    })
                    .ok();
                registry.entries.push(Entry::new(record, catalog));
            }
        }
        Arc::new(Self {
            dir,
            registry: Mutex::new(registry),
            previewing: Default::default(),
            client: OnceLock::new(),
        })
    }

    pub fn snapshot(&self) -> Result<Snapshot, ApiError> {
        Ok(Snapshot {
            builtin: builtin()?,
            entries: self.registry.lock().unwrap().entries.clone(),
        })
    }

    fn client(&self) -> Result<&reqwest::Client, ApiError> {
        if self.client.get().is_none() {
            let client = download::client()
                .build()
                .map_err(|e| ApiError::from(e.to_string()))?;
            let _ = self.client.set(client);
        }
        Ok(self.client.get().unwrap())
    }

    pub async fn preview(self: &Arc<Self>, url: String) -> Result<Value, ApiError> {
        let _guard = self.previewing.lock().await;
        let download = download::fetch(self.client()?, &url, None)
            .await?
            .ok_or_else(|| ApiError::new("market_unreachable", "The source returned no archive"))?;
        let catalog = &download.catalog;
        let token = uuid::Uuid::new_v4().to_string();
        let apps: Vec<_> = catalog
            .apps
            .iter()
            .map(|p| {
                let m = &p.manifest;
                json!({"name":m.name,"summary":m.summary,"kind":m.kind,"url":m.url,
                "skills":p.skills.iter().map(|s| &s.name).collect::<Vec<_>>()})
            })
            .collect();
        let result = json!({"token":token,"source":catalog.source,"apps":apps,"skipped":catalog.skipped.len()});
        let expires = Instant::now() + PREVIEW_TTL;
        let mut registry = self.registry.lock().unwrap();
        registry.available(&catalog.source.id)?;
        registry.preview = Some(Preview {
            token,
            expires,
            url,
            download,
        });
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep_until(expires).await;
            if let Some(sources) = weak.upgrade() {
                let mut registry = sources.registry.lock().unwrap();
                if registry
                    .preview
                    .as_ref()
                    .is_some_and(|p| p.expires <= Instant::now())
                {
                    registry.preview = None;
                }
            }
        });
        Ok(result)
    }

    fn write(&self, filename: &str, data: &[u8]) -> Result<(), ApiError> {
        fs::create_dir_all(&self.dir).map_err(storage)?;
        // NamedTempFile uses 0600 and persist renames within this directory.
        let mut file = tempfile::NamedTempFile::new_in(&self.dir).map_err(storage)?;
        file.write_all(data).map_err(storage)?;
        file.as_file().sync_all().map_err(storage)?;
        file.persist(self.dir.join(filename)).map_err(storage)?;
        Ok(())
    }

    fn save(&self, entries: &[Arc<Entry>]) -> Result<(), ApiError> {
        let records: Vec<_> = entries.iter().map(|e| &e.record).collect();
        self.write(
            "sources.json",
            &serde_json::to_vec(&records).map_err(storage)?,
        )
    }

    pub fn add(&self, token: &str) -> Result<Value, ApiError> {
        let mut registry = self.registry.lock().unwrap();
        let preview = registry
            .preview
            .take_if(|p| p.token == token)
            .filter(|p| Instant::now() < p.expires)
            .ok_or_else(|| {
                ApiError::new(
                    "market_preview_expired",
                    "Check the source again before adding it",
                )
            })?;
        let Download {
            catalog,
            bytes,
            etag,
        } = preview.download;
        let id = catalog.source.id.clone();
        registry.available(&id)?;
        let now = now();
        let filename = format!("{id}.tar.gz");
        let record = Record {
            id,
            url: preview.url,
            added_at: now,
            checked_at: now,
            error: None,
            error_code: None,
            etag,
        };
        let mut entries = registry.entries.clone();
        entries.push(Entry::new(record, Some(Arc::new(catalog))));
        self.write(&filename, &bytes)?;
        if let Err(e) = self.save(&entries) {
            let _ = fs::remove_file(self.dir.join(&filename));
            return Err(e);
        }
        registry.entries = entries;
        Ok(json!({"ok":true}))
    }

    pub fn remove(&self, id: &str) -> Result<Value, ApiError> {
        let mut registry = self.registry.lock().unwrap();
        let mut entries = registry.entries.clone();
        let index = entries
            .iter()
            .position(|e| e.record.id == id)
            .ok_or_else(not_found)?;
        entries.remove(index);
        self.save(&entries)?;
        registry.entries = entries;
        if let Err(e) = fs::remove_file(self.dir.join(format!("{id}.tar.gz"))) {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!("Cannot remove cached market source {id}: {e}");
            }
        }
        Ok(json!({"ok":true}))
    }

    pub async fn refresh(self: &Arc<Self>, id: Option<&str>) -> Result<Value, ApiError> {
        let mut entries = self.registry.lock().unwrap().entries.clone();
        let cutoff = now() - CHECK_INTERVAL;
        entries.retain(|e| id.map_or(e.record.checked_at <= cutoff, |id| e.record.id == id));
        if id.is_some() && entries.is_empty() {
            return Err(not_found());
        }
        let mut requests = stream::iter(entries)
            .map(|entry| async move {
                let Ok(_guard) = entry.checking.try_lock() else {
                    return Ok(false);
                };
                let result = download::fetch(
                    self.client()?,
                    &entry.record.url,
                    entry.record.etag.as_deref(),
                )
                .await;
                let sources = self.clone();
                let original = entry.clone();
                tokio::task::spawn_blocking(move || sources.finish_check(&original, result))
                    .await
                    .map_err(|_| storage("refresh task failed"))?
            })
            .buffer_unordered(3);
        let mut checked = 0;
        while let Some(result) = requests.next().await {
            match result {
                Ok(false) => continue,
                Err(e) if id.is_some() => return Err(e),
                Err(e) => log::warn!("Market refresh failed: {e}"),
                Ok(true) => {}
            }
            checked += 1;
        }
        Ok(json!({"checked":checked}))
    }

    fn finish_check(
        &self,
        original: &Arc<Entry>,
        result: Result<Option<Download>, ApiError>,
    ) -> Result<bool, ApiError> {
        let mut registry = self.registry.lock().unwrap();
        // A removal (even followed by re-adding the same ID) wins over any
        // download that was in flight at the time.
        let Some(index) = registry
            .entries
            .iter()
            .position(|e| Arc::ptr_eq(e, original))
        else {
            return Ok(false);
        };
        let mut record = original.record.clone();
        record.checked_at = now();
        let mut catalog = original.catalog.clone();
        let result = result.and_then(|download| {
            if let Some(download) = download {
                if download.catalog.source.id != record.id {
                    return Err(changed_id());
                }
                if catalog.as_ref().is_some_and(|old| {
                    old.apps
                        .iter()
                        .any(|p| download.catalog.skipped.contains_key(&p.manifest.id))
                }) {
                    return Err(ApiError::new(
                        "market_invalid",
                        "A previously available package is invalid",
                    ));
                }
                self.write(&format!("{}.tar.gz", record.id), &download.bytes)?;
                catalog = Some(Arc::new(download.catalog));
                record.etag = download.etag;
            }
            Ok(true)
        });
        record.error = result.as_ref().err().map(|e| e.message.clone());
        record.error_code = result.as_ref().err().map(|e| e.code.to_owned());
        let mut entries = registry.entries.clone();
        entries[index] = Entry::new(record, catalog);
        self.save(&entries)?;
        registry.entries = entries;
        result
    }
}

#[cfg(test)]
impl Sources {
    pub fn test_client(&self, client: &reqwest::Client) {
        self.client.set(client.clone()).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::market::test_support::{archive as sample, pack, source, Server};
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn one_preview_at_a_time_single_use_deadline_clashes_and_capacity() {
        let home = tempfile::tempdir().unwrap();
        let server = Server::new().await;
        let sources = Sources::new(home.path());
        sources.test_client(&server.client);
        let preview = async |id: &str| {
            server.ok(sample(id, "initial"));
            sources.preview(server.url.clone()).await
        };
        let add = |value: &Value| sources.add(value["token"].as_str().unwrap());
        assert_eq!(
            preview("official").await.unwrap_err().code,
            "market_id_taken"
        );
        let first = preview("one").await.unwrap();
        let second = preview("two").await.unwrap();
        assert!(!home.path().join("market").exists());
        assert_eq!(add(&first).unwrap_err().code, "market_preview_expired");
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(600)).await;
        assert_eq!(add(&second).unwrap_err().code, "market_preview_expired");
        tokio::time::resume();
        for i in 0..20 {
            let current = preview(&format!("test-{i}")).await.unwrap();
            add(&current).unwrap();
            assert_eq!(add(&current).unwrap_err().code, "market_preview_expired");
        }
        assert_eq!(preview("test-0").await.unwrap_err().code, "market_id_taken");
        assert_eq!(
            preview("another").await.unwrap_err().code,
            "market_source_limit"
        );
        assert_eq!(
            Sources::new(home.path()).snapshot().unwrap().list().len(),
            21
        );
    }

    #[tokio::test]
    async fn conditional_refresh_restart_failures_and_removal_while_downloading() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("market");
        let cache = dir.join("friends.tar.gz");
        let records = dir.join("sources.json");
        let mut server = Server::new().await;
        let original = sample("friends", "old");
        server.ok(original.clone());
        let sources = Sources::new(home.path());
        sources.test_client(&server.client);
        let preview = sources.preview(server.url.clone()).await.unwrap();
        assert!(!server
            .requests
            .recv()
            .await
            .unwrap()
            .contains("if-none-match"));
        sources.add(preview["token"].as_str().unwrap()).unwrap();
        assert_eq!(fs::read(&cache).unwrap(), original);
        for path in [&records, &cache] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert_eq!(sources.refresh(None).await.unwrap()["checked"], 0);
        let mut saved: Value = serde_json::from_slice(&fs::read(&records).unwrap()).unwrap();
        saved[0]["checked_at"] = json!(now() - 3600);
        fs::write(&records, saved.to_string()).unwrap();
        let sources = Sources::new(home.path());
        sources.test_client(&server.client);
        server.reply("304 Not Modified", vec![]);
        assert_eq!(sources.refresh(None).await.unwrap()["checked"], 1);
        assert!(server
            .requests
            .recv()
            .await
            .unwrap()
            .contains("if-none-match: \"test\""));
        let mut broken = source("friends", "broken");
        broken.insert("apps/github/app.json".into(), b"{}".to_vec());
        for (code, body) in [
            ("market_id_changed", sample("other", "wrong")),
            ("market_invalid", b"not gzip".to_vec()),
            ("market_invalid", pack(&broken, &[])),
            ("market_missing_json", pack(&Default::default(), &[])),
            ("market_unreachable", vec![]),
        ] {
            if body.is_empty() {
                server.reply("503 Unavailable", vec![]);
            } else {
                server.ok(body);
            }
            assert_eq!(
                sources.refresh(Some("friends")).await.unwrap_err().code,
                code
            );
            server.requests.recv().await.unwrap();
            assert_eq!(fs::read(&cache).unwrap(), original);
            let loaded = Sources::new(home.path()).snapshot().unwrap();
            assert_eq!(loaded.list()[1]["error_code"], code);
            assert_eq!(
                loaded.catalogs().nth(1).unwrap().apps[0].skills[0].body,
                "old"
            );
        }
        let new = sample("friends", "new");
        server.ok(new.clone());
        sources.refresh(Some("friends")).await.unwrap();
        server.requests.recv().await.unwrap();
        assert_eq!(fs::read(&cache).unwrap(), new);
        assert!(sources.snapshot().unwrap().list()[1]["error"].is_null());

        let clone = sources.clone();
        let request = tokio::spawn(async move { clone.refresh(Some("friends")).await });
        server.requests.recv().await.unwrap();
        assert_eq!(sources.snapshot().unwrap().catalogs().count(), 2);
        sources.remove("friends").unwrap();
        server.ok(original);
        request.await.unwrap().unwrap();
        assert!(!cache.exists());
        assert_eq!(
            Sources::new(home.path()).snapshot().unwrap().list().len(),
            1
        );
    }

    #[test]
    fn unreadable_caches_and_invalid_records_do_not_disable_the_builtin() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("market");
        fs::create_dir(&dir).unwrap();
        let records = dir.join("sources.json");
        fs::write(&records, b"{").unwrap();
        assert_eq!(
            Sources::new(home.path())
                .snapshot()
                .unwrap()
                .catalogs()
                .count(),
            1
        );
        let entries: Vec<Value> = ["../bad","official","friends","friends"].iter().map(|id|
            json!({"id":id, "url":"https://example.org/x.tgz","added_at":1,"checked_at":1,"error":null})).collect();
        fs::write(&records, serde_json::to_vec(&entries).unwrap()).unwrap();
        fs::write(dir.join("friends.tar.gz"), b"corrupt").unwrap();
        let snapshot = Sources::new(home.path()).snapshot().unwrap();
        assert_eq!(snapshot.list().len(), 2);
        assert_eq!(snapshot.list()[0]["id"], "official");
        assert!(snapshot.list()[1]["error"].is_string());
        assert_eq!(snapshot.catalogs().count(), 1);
    }
}
