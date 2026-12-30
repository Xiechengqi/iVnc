//! Source-independent reader for a tree of package files. Only validated
//! packages reach either the catalog endpoint or desktop creation.
use super::{desktop, skills, store::validate_app_name, web_config};
use base64::{engine::general_purpose::STANDARD, Engine};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::LazyLock};

#[derive(RustEmbed)]
#[folder = "market/"]
struct Builtin;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Origin {
    pub source: String,
    pub id: String,
    pub version: String,
    pub skills: BTreeMap<String, String>,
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
    name: Localized,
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
    #[serde(flatten)]
    pub manifest: Manifest,
    pub icon: Option<String>,
    pub skills: Vec<Skill>,
}

impl Package {
    pub fn origin(&self) -> Origin {
        Origin {
            source: self.source.clone(),
            id: self.manifest.id.clone(),
            version: self.manifest.version.clone(),
            skills: self
                .skills
                .iter()
                .map(|skill| {
                    (
                        skill.name.clone(),
                        format!("{:x}", Sha256::digest(skill.raw.as_bytes())),
                    )
                })
                .collect(),
        }
    }
}

pub(super) struct Catalog {
    pub source: Source,
    pub apps: Vec<Package>,
}

fn https(url: &str) -> Result<(), String> {
    desktop::validate_web_url(url)?;
    if !url
        .split_once("://")
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("https"))
    {
        return Err("Expected an HTTPS URL".into());
    }
    Ok(())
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
    if manifest.color.len() != 7
        || !manifest.color.starts_with('#')
        || !manifest.color[1..].bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Err("Expected a #rrggbb color".into());
    }
    https(&manifest.homepage)?;
    match (&manifest.kind, &manifest.url) {
        (Kind::Web, Some(url)) => https(url)?,
        (Kind::Chrome, None) => (),
        _ => return Err("Only web apps require a launch URL".into()),
    }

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
    Ok(Package {
        source: source.into(),
        manifest,
        icon,
        skills,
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
    for (id, files) in directories {
        match package(&source.id, id, files) {
            Ok(app) => apps.push(app),
            Err(error) => log::warn!("Skipping market package {id:?}: {error}"),
        }
    }
    Ok(Catalog { source, apps })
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
