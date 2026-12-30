//! Source-independent reader for a tree of package files. Only validated
//! packages reach either the catalog endpoint or desktop creation.
use super::{
    app::{AppType, ManagedApp},
    chrome,
    datadir::BUILTIN_CHROME_ID,
    desktop, skills,
    store::validate_app_name,
    web_config,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::LazyLock};

mod archive;
mod download;
mod sources;
mod update;
pub use archive::check;
pub(super) use sources::{Snapshot, Sources};
pub(super) use update::update_official_skills;

#[derive(RustEmbed)]
#[folder = "market/"]
struct Builtin;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Origin {
    pub source: String,
    pub id: String,
    pub version: String,
    pub skills: BTreeMap<String, String>,
    // An interrupted update can leave new files on disk before their hashes
    // are committed. Only these additions may be claimed on the next start.
    #[serde(default, skip_serializing)]
    pending: BTreeMap<String, String>,
}

impl Origin {
    /// An unfinished update belongs in the database only. The API reports
    /// just the committed hashes, even if recovery has to wait for a restart.
    pub(super) fn storage_json(&self) -> String {
        let mut value = serde_json::json!(self);
        if !self.pending.is_empty() {
            value["pending"] = serde_json::json!(self.pending);
        }
        value.to_string()
    }
}

fn hash(raw: &str) -> String {
    format!("{:x}", Sha256::digest(raw.as_bytes()))
}

#[derive(Deserialize, Serialize)]
pub(super) struct Localized {
    pub zh: String,
    pub en: String,
}

impl Localized {
    fn validate(&self) -> Result<(), String> {
        for text in [&self.zh, &self.en] {
            if validate_app_name(text)? != *text {
                return Err("Unexpected whitespace in localized text".into());
            }
        }
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
pub(super) struct Source {
    #[serde(skip_serializing)]
    format: u32,
    pub id: String,
    pub name: Localized,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    Chrome,
    Web,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Manifest {
    pub id: String,
    pub name: Localized,
    summary: Localized,
    category: String,
    version: String,
    homepage: String,
    pub kind: Kind,
    pub url: Option<String>,
    color: String,
}

#[derive(Serialize)]
pub(super) struct Skill {
    pub name: String,
    description: String,
    body: String,
    #[serde(skip)]
    pub raw: String,
}

#[derive(Serialize)]
pub(super) struct Package {
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    #[serde(flatten)]
    pub manifest: Manifest,
    pub icon: Option<String>,
    pub skills: Vec<Skill>,
    #[serde(skip)]
    web_hosts: Vec<WebHost>,
}

impl Package {
    pub fn missing<'a>(&'a self, names: &'a [String]) -> impl Iterator<Item = &'a Skill> {
        self.skills
            .iter()
            .filter(move |skill| !names.contains(&skill.name))
    }

    pub fn origin(&self) -> Origin {
        self.origin_for(&self.skills)
    }

    fn origin_for<'a>(&self, skills: impl IntoIterator<Item = &'a Skill>) -> Origin {
        Origin {
            source: self.source.clone(),
            id: self.manifest.id.clone(),
            version: self.manifest.version.clone(),
            skills: skills
                .into_iter()
                .map(|s| (s.name.clone(), hash(&s.raw)))
                .collect(),
            pending: BTreeMap::new(),
        }
    }
}

pub(super) struct Catalog {
    pub source: Source,
    pub apps: Vec<Package>,
    skipped: BTreeMap<String, String>,
}

type WebHost = (String, Option<u16>);

// The URL parser lowercases HTTP(S) hosts and omits each scheme's default
// port. Keep any other port, and strip exactly one leading www.
fn web_host(value: &str) -> Option<WebHost> {
    desktop::validate_web_url(value).ok()?;
    let url = reqwest::Url::parse(value).ok()?;
    let host = url.host_str()?;
    Some((host.strip_prefix("www.").unwrap_or(host).into(), url.port()))
}

impl Catalog {
    pub fn matching(&self, app: &ManagedApp) -> Option<&Package> {
        if app.market.is_some() || app.app_type != AppType::DesktopApp {
            return None;
        }
        // read() collects packages in BTreeMap order, so the first ID wins.
        if app.id == BUILTIN_CHROME_ID
            || (app.desktop_preset() == "chrome" && chrome::generated(app))
        {
            return self.apps.iter().find(|p| p.manifest.kind == Kind::Chrome);
        }
        let host = web_host(app.url.as_deref()?)?;
        self.apps.iter().find(|p| p.web_hosts.contains(&host))
    }
}

fn https_host(url: &str) -> Result<WebHost, String> {
    if !url
        .split_once("://")
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("https"))
    {
        return Err("Expected an HTTPS URL".into());
    }
    web_host(url).ok_or_else(|| "Invalid HTTPS URL".into())
}

fn package(source: &str, id: &str, files: BTreeMap<&str, &[u8]>) -> Result<Package, String> {
    let manifest: Manifest =
        serde_json::from_slice(files.get("app.json").ok_or("Missing app.json")?)
            .map_err(|e| e.to_string())?;
    if !skills::parse::valid_name(id) || manifest.id != id {
        return Err("Invalid or mismatched package id".into());
    }
    manifest.name.validate()?;
    manifest.summary.validate()?;
    validate_app_name(&manifest.version)?;
    if !matches!(
        manifest.category.as_str(),
        "search" | "social" | "video" | "work" | "life"
    ) {
        return Err("Unknown category".into());
    }
    if !manifest
        .color
        .strip_prefix('#')
        .is_some_and(|rgb| rgb.len() == 6 && rgb.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Err("Expected a #rrggbb color".into());
    }
    let homepage = https_host(&manifest.homepage)?;
    let web_hosts = match (&manifest.kind, &manifest.url) {
        (Kind::Web, Some(url)) => vec![https_host(url)?, homepage],
        (Kind::Chrome, None) => Vec::new(),
        _ => return Err("Only web apps require a launch URL".into()),
    };

    let mut icon = None;
    let mut skills = Vec::new();
    for (path, bytes) in files {
        match path {
            "app.json" => continue,
            "icon.png" => icon = Some(web_config::normalize_icon(&STANDARD.encode(bytes))?),
            _ => {
                let name = path
                    .strip_prefix("skills/")
                    .and_then(|s| s.strip_suffix("/SKILL.md"))
                    .ok_or_else(|| format!("Unexpected package path {path:?}"))?;
                if !skills::parse::valid_name(name) || skills.len() >= skills::MAX_SKILLS {
                    return Err("Invalid skill directory or too many skills".into());
                }
                let raw = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
                let doc = skills::parse::parse(raw, true)?;
                if doc.name != name {
                    return Err(format!("Skill name does not match directory {name}"));
                }
                skills.push(Skill {
                    name: doc.name,
                    description: doc.description,
                    body: doc.body.to_owned(),
                    raw: raw.to_owned(),
                });
            }
        }
    }
    let digest = if source == "official" {
        None
    } else {
        // Hash the parsed fields and exact SKILL.md files. JSON frames each
        // string unambiguously and the map orders skills by name.
        let texts: BTreeMap<_, _> = skills.iter().map(|s| (&s.name, &s.raw)).collect();
        let mut hasher = Sha256::new();
        serde_json::to_writer(&mut hasher, &(&manifest, texts)).map_err(|e| e.to_string())?;
        Some(format!("{:x}", hasher.finalize()))
    };
    Ok(Package {
        source: source.into(),
        digest,
        manifest,
        icon,
        skills,
        web_hosts,
    })
}

type Files = BTreeMap<String, Vec<u8>>;

fn read(files: &Files) -> Result<Catalog, String> {
    let source: Source =
        serde_json::from_slice(files.get("market.json").ok_or("Missing market.json")?)
            .map_err(|e| e.to_string())?;
    if source.format != 1 || !skills::parse::valid_name(&source.id) {
        return Err("Invalid market format or source id".into());
    }
    source.name.validate()?;
    let mut directories = BTreeMap::<_, BTreeMap<_, _>>::new();
    for (path, bytes) in files {
        if path == "market.json" {
            continue;
        }
        if let Some((id, file)) = path
            .strip_prefix("apps/")
            .and_then(|path| path.split_once('/'))
        {
            directories
                .entry(id)
                .or_default()
                .insert(file, bytes.as_slice());
        } else {
            log::warn!("Skipping unexpected market file {path:?}");
        }
    }
    let mut apps = Vec::new();
    let mut skipped = BTreeMap::new();
    for (id, files) in directories {
        match package(&source.id, id, files) {
            Ok(app) => apps.push(app),
            Err(error) => {
                log::warn!("Skipping market package {id:?}: {error}");
                skipped.insert(id.to_owned(), error);
            }
        }
    }
    Ok(Catalog {
        source,
        apps,
        skipped,
    })
}

pub(super) fn builtin() -> Result<&'static Catalog, String> {
    static CATALOG: LazyLock<Result<Catalog, String>> = LazyLock::new(|| {
        let files = Builtin::iter()
            .map(|path| {
                let file =
                    Builtin::get(&path).ok_or_else(|| format!("Missing market file {path}"))?;
                Ok((path.into_owned(), file.data.into_owned()))
            })
            .collect::<Result<Files, String>>()?;
        read(&files)
    });
    CATALOG.as_ref().map_err(Clone::clone)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(super) mod test_support;
