//! Agent Skills live outside app data, so clearing a profile leaves them intact.
pub(super) mod parse;

use super::error::ApiError;
use rustix::fs::{renameat_with, RenameFlags};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::RwLock,
};

pub(crate) const MAX_BYTES: usize = 64 * 1024;
pub(super) const MAX_SKILLS: usize = 20;
const DOCUMENT: &str = "SKILL.md";

#[derive(Debug, Default, Serialize)]
pub(crate) struct Entry {
    pub(super) name: String,
    description: String,
    body_chars: usize,
    has_scripts: bool,
    problem: Option<&'static str>,
    warning: Option<&'static str>,
    raw: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Skill {
    pub description: String,
    pub body: String,
    pub files: BTreeMap<String, String>,
}

pub(crate) type Snapshot = BTreeMap<String, Skill>;

fn error(code: &'static str, message: &str) -> ApiError {
    ApiError::new(code, message)
}

fn bad_name() -> ApiError {
    error(
        "skill_name",
        "Use 1–64 lowercase letters or digits, separated by single hyphens",
    )
}

pub(crate) fn too_large() -> ApiError {
    error("skill_size", "A skill file cannot exceed 64 KiB")
}

fn io_error(e: io::Error) -> ApiError {
    match e.kind() {
        ErrorKind::NotFound => error("skill_missing", "Skill not found"),
        ErrorKind::AlreadyExists => error("skill_exists", "A skill with this name already exists"),
        _ => error("skill_io", "Cannot access the skill files"),
    }
}

pub(super) fn check_count(count: usize) -> Result<(), ApiError> {
    if count > MAX_SKILLS {
        return Err(error(
            "skill_limit",
            "An application can have at most 20 skills",
        ));
    }
    Ok(())
}

fn component(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\\'])
        && !name.contains(char::is_control)
}

// Open one component at a time. Pin every directory until its child is open so
// swapping in a symlink between a check and a read/rename cannot redirect it.
struct Directory(File);

impl Directory {
    fn open(path: &Path, create: bool) -> io::Result<Self> {
        if create {
            if let Err(e) = fs::DirBuilder::new().mode(0o700).create(path) {
                if e.kind() != ErrorKind::AlreadyExists {
                    return Err(e);
                }
            }
        }
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map(Self)
    }

    fn path(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.0.as_raw_fd()))
    }

    fn child(&self, name: &str, create: bool) -> io::Result<Self> {
        if !component(name) {
            return Err(ErrorKind::InvalidInput.into());
        }
        Self::open(&self.path().join(name), create)
    }

    fn skill_dir(&self, name: &str) -> io::Result<Self> {
        let dir = self.child(name, false)?;
        fs::symlink_metadata(dir.path().join(DOCUMENT))?;
        Ok(dir)
    }

    fn skill_names(&self) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for item in fs::read_dir(self.path())?.take(2048) {
            let item = item?;
            if !item.file_type()?.is_dir() {
                continue;
            }
            let Ok(name) = item.file_name().into_string() else {
                continue;
            };
            // A staging directory can contain a complete SKILL.md before publication.
            if !name.starts_with('.')
                && component(&name)
                && !self
                    .skill_dir(&name)
                    .is_err_and(|e| e.kind() == ErrorKind::NotFound)
            {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    fn read(&self, name: &str) -> Result<String, ApiError> {
        if !component(name) {
            return Err(bad_name());
        }
        // O_PATH lets us check for devices, pipes and links before opening
        // anything for reading. Re-open only the pinned, regular inode.
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
            .open(self.path().join(name))
            .map_err(io_error)?;
        let meta = file.metadata().map_err(io_error)?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(error(
                "skill_file",
                "Only regular text files without links are supported",
            ));
        }
        if meta.len() > MAX_BYTES as u64 {
            return Err(too_large());
        }
        let mut raw = Vec::new();
        File::open(format!("/proc/self/fd/{}", file.as_raw_fd()))
            .map_err(io_error)?
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut raw)
            .map_err(io_error)?;
        if raw.len() > MAX_BYTES {
            return Err(too_large());
        }
        String::from_utf8(raw).map_err(|_| error("skill_utf8", "Use a UTF-8 text file"))
    }

    fn stage(&self, raw: &str) -> Result<tempfile::NamedTempFile, ApiError> {
        let mut tmp = tempfile::NamedTempFile::new_in(self.path()).map_err(io_error)?;
        tmp.write_all(raw.as_bytes()).map_err(io_error)?;
        tmp.as_file().sync_all().map_err(io_error)?;
        Ok(tmp)
    }

    fn resources(
        &self,
        prefix: &str,
        files: &mut BTreeMap<String, String>,
        budget: &mut ScanBudget,
    ) {
        if prefix.matches('/').count() >= 8 || budget.entries == 0 || budget.bytes < MAX_BYTES {
            return;
        }
        let Ok(items) = fs::read_dir(self.path()) else {
            return;
        };
        for entry in items.flatten() {
            if budget.entries == 0 || budget.bytes < MAX_BYTES {
                break;
            }
            budget.entries -= 1;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !component(&name) || (prefix.is_empty() && name == DOCUMENT) {
                continue;
            }
            let key = format!("{prefix}{name}");
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if let Ok(dir) = self.child(&name, false) {
                    dir.resources(&format!("{key}/"), files, budget);
                }
            } else if name.ends_with(".md") || name.ends_with(".txt") {
                if let Ok(text) = self.read(&name) {
                    if !text.contains('\0') {
                        budget.bytes -= text.len();
                        files.insert(key, text);
                    }
                }
            }
        }
    }
}

struct ScanBudget {
    entries: usize,
    bytes: usize,
}

pub(crate) struct SkillStore {
    root: PathBuf,
    // AI snapshots do not take the async application configuration lock.
    publication: RwLock<()>,
}

impl SkillStore {
    pub(crate) fn new(home: &Path) -> Self {
        Self {
            root: home.join("app-skills"),
            publication: RwLock::new(()),
        }
    }

    fn app(&self, id: &str, create: bool) -> io::Result<Directory> {
        if create {
            fs::create_dir_all(self.root.parent().unwrap())?;
        }
        Directory::open(&self.root, create)?.child(id, create)
    }

    pub(super) fn names(&self, id: &str) -> Result<Vec<String>, ApiError> {
        match self.app(id, false) {
            Ok(app) => app.skill_names().map_err(io_error),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(io_error(e)),
        }
    }

    pub(super) fn document(&self, id: &str, name: &str) -> Result<Option<String>, ApiError> {
        let result = self
            .app(id, false)
            .and_then(|app| app.child(name, false))
            .map_err(io_error)
            .and_then(|dir| dir.read(DOCUMENT));
        match result {
            Err(e) if e.code == "skill_missing" => Ok(None),
            other => other.map(Some),
        }
    }

    // A retired skill may have left a directory of user resources. Only
    // publish a new document there if the name is still free. Return whether
    // we created the directory so a failed batch can restore an empty one.
    pub(super) fn add_document(&self, id: &str, name: &str, raw: &str) -> Result<bool, ApiError> {
        if let Ok(dir) = self.app(id, false).and_then(|app| app.child(name, false)) {
            dir.stage(raw)?
                .persist_noclobber(dir.path().join(DOCUMENT))
                .map_err(|e| io_error(e.error))?;
            return Ok(false);
        }
        self.save(id, name, raw, true)?;
        Ok(true)
    }

    // Retiring a market document must leave any user resources in place.
    pub(super) fn remove_document(
        &self,
        id: &str,
        name: &str,
        remove_empty: bool,
    ) -> Result<(), ApiError> {
        let app = self.app(id, false).map_err(io_error)?;
        let dir = app.child(name, false).map_err(io_error)?;
        fs::remove_file(dir.path().join(DOCUMENT)).map_err(io_error)?;
        if remove_empty {
            let _ = fs::remove_dir(app.path().join(name));
        }
        Ok(())
    }

    /// Keep a partial adoption out of snapshots, including during rollback.
    pub(super) fn add_batch<'a>(
        &self,
        id: &str,
        documents: impl Iterator<Item = (&'a str, &'a str)>,
        commit: impl FnOnce() -> Result<(), ApiError>,
    ) -> Result<(), ApiError> {
        let _guard = self.publication.write().unwrap();
        let new_app_dir = self
            .app(id, false)
            .is_err_and(|e| e.kind() == ErrorKind::NotFound);
        let mut written = Vec::new();
        let result = (|| {
            for (name, raw) in documents {
                let created = self.add_document(id, name, raw)?;
                written.push((name, created));
            }
            commit()
        })();
        if result.is_err() {
            for (name, created) in written {
                if let Err(e) = self.remove_document(id, name, created) {
                    log::warn!("Cannot roll back skill {id}/{name}: {e}");
                }
            }
            if new_app_dir && component(id) {
                if let Ok(root) = Directory::open(&self.root, false) {
                    let _ = fs::remove_dir(root.path().join(id));
                }
            }
        }
        result
    }

    pub(crate) fn list(&self, id: &str) -> Result<Vec<Entry>, ApiError> {
        self.scan(id, None)
    }

    pub(crate) fn snapshot(&self, id: &str) -> Snapshot {
        let _guard = self.publication.read().unwrap();
        let mut skills = Snapshot::new();
        if let Err(e) = self.scan(id, Some(&mut skills)) {
            log::warn!("Cannot load skills for {id}: {e}");
        }
        skills
    }

    fn scan(&self, id: &str, mut snapshot: Option<&mut Snapshot>) -> Result<Vec<Entry>, ApiError> {
        let app = match self.app(id, false) {
            Ok(dir) => dir,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io_error(e)),
        };
        let mut entries = Vec::new();
        // Bound discovery even if an imported bundle contains a very large tree.
        let mut budget = ScanBudget {
            entries: 2048,
            bytes: 8 * 1024 * 1024,
        };
        for name in app
            .skill_names()
            .map_err(io_error)?
            .into_iter()
            .take(MAX_SKILLS)
        {
            let mut entry = Entry {
                name,
                ..Default::default()
            };
            let loaded = (|| {
                let dir = app.child(&entry.name, false).map_err(io_error)?;
                entry.has_scripts = dir
                    .child("scripts", false)
                    .ok()
                    .and_then(|scripts| fs::read_dir(scripts.path()).ok())
                    .is_some_and(|mut entries| entries.next().is_some());
                entry.raw = dir.read(DOCUMENT)?;
                let doc = parse::parse(&entry.raw, false)?;
                if doc.name != entry.name || !parse::valid_name(&doc.name) {
                    entry.warning = Some("skill_name_mismatch");
                    log::warn!(
                        "Using skill directory {:?} despite an invalid or mismatched name",
                        entry.name
                    );
                }
                entry.description = doc.description;
                entry.body_chars = doc.body.chars().count();
                if let Some(snapshot) = snapshot.as_deref_mut() {
                    let mut files = BTreeMap::new();
                    dir.resources("", &mut files, &mut budget);
                    snapshot.insert(
                        entry.name.clone(),
                        Skill {
                            body: doc.body.to_owned(),
                            description: entry.description.clone(),
                            files,
                        },
                    );
                }
                Ok::<_, ApiError>(())
            })();
            if let Err(e) = loaded {
                entry.problem = Some(e.code);
                log::warn!("Skipping skill {:?}: {e}", entry.name);
            }
            entries.push(entry);
        }
        Ok(entries)
    }

    /// Stage a complete set for a new application. Never merge with or
    /// overwrite an existing directory, even if a creation ID is reused.
    pub(super) fn install<'a>(
        &self,
        id: &str,
        documents: impl Iterator<Item = (&'a str, &'a str)>,
    ) -> Result<(), ApiError> {
        if !component(id) {
            return Err(bad_name());
        }
        fs::create_dir_all(self.root.parent().unwrap()).map_err(io_error)?;
        let root = Directory::open(&self.root, true).map_err(io_error)?;
        let temp = crate::paths::private_temp_dir(&root.path()).map_err(io_error)?;
        let staging = temp.path().file_name().unwrap().to_str().unwrap();
        for (name, raw) in documents {
            self.save(staging, name, raw, true)?;
        }
        renameat_with(&root.0, staging, &root.0, id, RenameFlags::NOREPLACE)
            .map_err(|e| io_error(e.into()))?;
        let _ = temp.keep();
        Ok(())
    }

    pub(crate) fn save(
        &self,
        id: &str,
        old: &str,
        raw: &str,
        create_only: bool,
    ) -> Result<String, ApiError> {
        if !component(old) {
            return Err(bad_name());
        }
        let name = parse::parse(raw, true)?.name;
        let app = self.app(id, true).map_err(io_error)?;
        let existing = if create_only {
            None
        } else {
            match app.skill_dir(old) {
                Ok(dir) => Some(dir),
                Err(e) if e.kind() == ErrorKind::NotFound => None,
                Err(e) => return Err(io_error(e)),
            }
        };
        let rename = existing.is_some() && old != name;
        let mut staging = None;
        let dir = if let Some(dir) = existing {
            dir
        } else {
            if !parse::valid_name(old) {
                return Err(bad_name());
            }
            if fs::symlink_metadata(app.path().join(&name)).is_ok() {
                return Err(io_error(ErrorKind::AlreadyExists.into()));
            }
            check_count(app.skill_names().map_err(io_error)?.len() + 1)?;
            // Publish a complete directory only after the file is ready.
            let temp = crate::paths::private_temp_dir(&app.path()).map_err(io_error)?;
            let dir = Directory::open(temp.path(), false).map_err(io_error)?;
            staging = Some(temp);
            dir
        };
        let path = dir.path().join(DOCUMENT);
        match fs::symlink_metadata(&path) {
            Ok(meta) if !meta.is_file() || meta.nlink() != 1 => {
                return Err(error("skill_file", "Expected a regular SKILL.md file"))
            }
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(io_error(e)),
            _ => {}
        }
        let tmp = dir.stage(raw)?;
        let move_dir = |from: &str, to: &str| {
            renameat_with(&app.0, from, &app.0, to, RenameFlags::NOREPLACE)
                .map_err(|e| io_error(e.into()))
        };
        if rename {
            move_dir(old, &name)?;
        }
        if let Err(e) = tmp.persist(path) {
            if rename {
                move_dir(&name, old)?;
            }
            return Err(io_error(e.error));
        }
        if let Some(temp) = staging {
            renameat_with(&app.0, temp.path(), &app.0, &name, RenameFlags::NOREPLACE)
                .map_err(|e| io_error(e.into()))?;
            let _ = temp.keep();
        }
        Ok(name)
    }

    pub(crate) fn delete(&self, id: &str, name: &str) -> Result<(), ApiError> {
        if !component(name) {
            return Err(bad_name());
        }
        let app = self.app(id, false).map_err(io_error)?;
        app.skill_dir(name).map_err(io_error)?;
        fs::remove_dir_all(app.path().join(name)).map_err(io_error)
    }

    pub(crate) fn delete_app(&self, id: &str) -> Result<(), ApiError> {
        if !component(id) {
            return Err(bad_name());
        }
        let remove = || {
            let root = Directory::open(&self.root, false)?;
            fs::remove_dir_all(root.path().join(id))
        };
        match remove() {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(io_error(e)),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests;
