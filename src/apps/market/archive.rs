//! Never extract an archive. Find the common root first, then read only the
//! catalogue and package files, regardless of their order in the tar.
use super::{read, Catalog, Files};
use crate::apps::error::ApiError;
use flate2::read::MultiGzDecoder;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

pub(super) const COMPRESSED: u64 = 10 << 20;
const UNPACKED: u64 = 40 << 20;
const ENTRIES: usize = 5000;

pub(super) fn too_large() -> ApiError {
    ApiError::new(
        "market_too_large",
        "The source exceeds 10 MiB compressed, 40 MiB unpacked or 5000 entries",
    )
}

fn missing() -> ApiError {
    ApiError::new("market_missing_json", "No market.json found in the source")
}

fn invalid(error: impl std::fmt::Display) -> ApiError {
    ApiError::new("market_invalid", format!("Invalid market archive: {error}"))
}

// Iterate raw headers so the entry and size limits apply *before* tar reads
// extensions or expands sparse files. Only names and sizes affect our reader.
#[derive(Default)]
struct Extensions {
    path: Option<Vec<u8>>,
    size: Option<u64>,
    pax: bool,
    link: bool,
}

impl Extensions {
    fn path<R: Read>(
        &mut self,
        entry: &mut tar::Entry<'_, R>,
    ) -> Result<Option<Vec<u8>>, ApiError> {
        let kind = entry.header().entry_type();
        if kind.is_pax_global_extensions() {
            // git archive includes a global comment outside the top folder.
            return Ok(None);
        }
        if kind.is_gnu_longlink() {
            // Never follow a link or use its target as the entry name.
            if self.link {
                return Err(invalid("duplicate link header"));
            }
            self.link = true;
            return Ok(None);
        }
        if kind.is_gnu_longname() {
            let mut path = Vec::new();
            entry.read_to_end(&mut path).map_err(invalid)?;
            if path.last() == Some(&0) {
                path.pop();
            }
            if self.path.replace(path).is_some() {
                return Err(invalid("duplicate path header"));
            }
            return Ok(None);
        }
        if kind.is_pax_local_extensions() {
            if self.pax {
                return Err(invalid("duplicate PAX header"));
            }
            self.pax = true;
            for field in entry
                .pax_extensions()
                .map_err(invalid)?
                .into_iter()
                .flatten()
            {
                let field = field.map_err(invalid)?;
                match field.key_bytes() {
                    b"path" => {
                        if self.path.replace(field.value_bytes().to_vec()).is_some() {
                            return Err(invalid("duplicate path header"));
                        }
                    }
                    b"size" => {
                        let size = field
                            .value()
                            .map_err(invalid)?
                            .parse::<u64>()
                            .map_err(invalid)?;
                        if size > UNPACKED {
                            return Err(too_large());
                        }
                        if self.size.replace(size).is_some() {
                            return Err(invalid("duplicate size header"));
                        }
                    }
                    _ => {}
                }
            }
            return Ok(None);
        }
        // Extra GNU sparse blocks aren't tar entries and can't be skipped
        // using the declared file size. Never interpret them as headers.
        if kind.is_gnu_sparse() && entry.header().as_gnu().is_some_and(|gnu| gnu.is_extended()) {
            return Err(invalid("unsupported extended sparse file"));
        }
        let metadata = std::mem::take(self);
        if metadata.size.is_some_and(|size| size != entry.size()) {
            return Err(invalid("conflicting entry sizes"));
        }
        Ok(Some(
            metadata
                .path
                .unwrap_or_else(|| entry.path_bytes().into_owned()),
        ))
    }
}

fn scan(
    bytes: &[u8],
    mut visit: impl FnMut(&[u8], tar::EntryType, &mut dyn Read) -> Result<(), ApiError>,
) -> Result<(), ApiError> {
    if bytes.len() as u64 > COMPRESSED {
        return Err(too_large());
    }
    // Bound the decoder itself, including skipped files, extended headers,
    // zero padding and any additional gzip members. Read through the CRC.
    let mut stream = MultiGzDecoder::new(bytes).take(UNPACKED + 1);
    let mut tar = tar::Archive::new(&mut stream);
    tar.set_ignore_zeros(true);
    let result = (|| {
        let mut extensions = Extensions::default();
        for (index, entry) in tar.entries().map_err(invalid)?.raw(true).enumerate() {
            let mut entry = entry.map_err(invalid)?;
            if index >= ENTRIES || entry.raw_file_position().saturating_add(entry.size()) > UNPACKED
            {
                return Err(too_large());
            }
            if let Some(path) = extensions.path(&mut entry)? {
                visit(&path, entry.header().entry_type(), &mut entry)?;
            }
        }
        if extensions.path.is_some() || extensions.pax || extensions.link {
            return Err(invalid("missing entry after extended header"));
        }
        Ok(())
    })();
    if stream.limit() == 0 {
        Err(too_large())
    } else {
        result
    }
}

fn safe(path: &str) -> bool {
    !path.contains(['\\', '\0']) && !path.split('/').any(|s| matches!(s, "" | "." | ".."))
}

fn root(bytes: &[u8]) -> Result<String, ApiError> {
    let mut prefix = None;
    let mut first = None;
    let mut mixed = false;
    scan(bytes, |path, kind, _| {
        let Ok(path) = std::str::from_utf8(path) else {
            return Ok(());
        };
        let path = path.trim_start_matches("./").trim_end_matches('/');
        if !safe(path) {
            return Ok(());
        }
        let top = path.split_once('/').map_or(path, |(top, _)| top);
        mixed |= first.get_or_insert_with(|| top.to_owned()) != top;
        if let Some(folder) = path
            .strip_suffix("market.json")
            .filter(|p| kind.is_file() && (p.is_empty() || p.ends_with('/')))
        {
            // Only the optional "market" directory may follow the wrapper.
            if folder
                .trim_end_matches('/')
                .split_once('/')
                .is_some_and(|(_, rest)| rest != "market")
            {
                return Ok(());
            }
            if prefix.replace(folder.to_owned()).is_some() {
                return Err(invalid("multiple market.json files"));
            }
        }
        Ok(())
    })?;
    let prefix = prefix.ok_or_else(missing)?;
    if mixed && !matches!(prefix.as_str(), "" | "market/") {
        return Err(invalid("expected one common top folder"));
    }
    Ok(prefix)
}

#[derive(Default)]
struct Tree {
    files: Files,
    rejected: BTreeMap<String, String>,
    folders: Vec<String>,
}

impl Tree {
    // Attribute unsafe names to their package without ever resolving them as
    // filesystem paths. A link alongside a valid app.json rejects both.
    fn entry(&mut self, path: &[u8], prefix: &str, file: bool, dir: bool) -> Option<String> {
        let path = String::from_utf8_lossy(path);
        let name = path.trim_start_matches("./");
        let name = if dir {
            name.trim_end_matches('/')
        } else {
            name
        };
        if !safe(name) || matches!(path, std::borrow::Cow::Owned(_)) {
            // A leading slash or traversal may come before the wrapper, or
            // between it and apps/. Use the ID only to reject, never to read.
            let mut components = name.split(['/', '\\']);
            if components.any(|part| part == "apps") {
                if let Some(id) = components.next() {
                    self.rejected
                        .insert(id.into(), "Unsafe or non-UTF-8 package path".into());
                }
            }
            return None;
        }
        let relative = name.strip_prefix(prefix)?;
        if relative == "market.json" && file {
            return Some(relative.to_owned());
        }
        let rest = relative.strip_prefix("apps/")?;
        let id = rest.split('/').next()?;
        let error = if dir {
            if rest == id {
                self.folders.push(id.to_owned());
            }
            return None;
        } else if !file {
            "Only regular package files are allowed"
        } else if self.files.contains_key(relative) {
            "Duplicate package file"
        } else if rest == id {
            "Expected a package directory"
        } else {
            return Some(relative.to_owned());
        };
        self.rejected.insert(id.to_owned(), error.to_owned());
        None
    }

    fn finish(mut self) -> Result<Catalog, ApiError> {
        if !self.files.contains_key("market.json") {
            return Err(missing());
        }
        for id in self.folders {
            if !self.files.contains_key(&format!("apps/{id}/app.json")) {
                self.rejected
                    .entry(id)
                    .or_insert_with(|| "Missing app.json".into());
            }
        }
        self.files.retain(|path, _| {
            !path
                .strip_prefix("apps/")
                .and_then(|p| p.split_once('/'))
                .is_some_and(|(id, _)| self.rejected.contains_key(id))
        });
        let mut catalog = read(&self.files).map_err(invalid)?;
        for (id, reason) in self.rejected {
            log::warn!("Skipping market package {id:?}: {reason}");
            catalog.skipped.insert(id, reason);
        }
        Ok(catalog)
    }
}

pub(super) fn parse(bytes: &[u8]) -> Result<Catalog, ApiError> {
    let prefix = root(bytes)?;
    let mut tree = Tree::default();
    scan(bytes, |path, kind, reader| {
        if let Some(key) = tree.entry(path, &prefix, kind.is_file(), kind.is_dir()) {
            let mut data = Vec::new();
            reader.read_to_end(&mut data).map_err(invalid)?;
            tree.files.insert(key, data);
        }
        Ok(())
    })?;
    tree.finish()
}

pub(super) fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, ApiError> {
    let file = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(invalid)?;
    let metadata = file.metadata().map_err(invalid)?;
    if !metadata.is_file() {
        return Err(invalid("expected a regular file"));
    }
    if metadata.len() > limit {
        return Err(too_large());
    }
    let mut data = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut data)
        .map_err(invalid)?;
    if data.len() as u64 > limit {
        return Err(too_large());
    }
    Ok(data)
}

fn folder(path: &Path) -> Result<Catalog, ApiError> {
    let root = if path.join("market.json").is_file() {
        path.to_owned()
    } else if path.join("market/market.json").is_file() {
        path.join("market")
    } else {
        return Err(missing());
    };
    if root.is_symlink() {
        return Err(invalid("linked market folder"));
    }
    let mut tree = Tree::default();
    let mut remaining = UNPACKED;
    let entries = walkdir::WalkDir::new(&root)
        .min_depth(1)
        .into_iter()
        .filter_entry(|e| {
            e.depth() != 1 || e.file_name() == "market.json" || e.file_name() == "apps"
        });
    for (index, entry) in entries.enumerate() {
        if index >= ENTRIES {
            return Err(too_large());
        }
        let entry = entry.map_err(invalid)?;
        let relative = entry.path().strip_prefix(&root).map_err(invalid)?;
        let kind = entry.file_type();
        if let Some(key) = tree.entry(
            relative.as_os_str().as_encoded_bytes(),
            "",
            kind.is_file(),
            kind.is_dir(),
        ) {
            let data = read_limited(entry.path(), remaining)?;
            remaining -= data.len() as u64;
            tree.files.insert(key, data);
        }
    }
    tree.finish()
}

fn report(path: &Path, mut output: impl Write) -> Result<(), String> {
    let catalog = if path.is_dir() {
        folder(path)?
    } else {
        parse(&read_limited(path, COMPRESSED)?)?
    };
    for app in catalog.apps {
        writeln!(output, "{}: ok", app.manifest.id).map_err(|e| e.to_string())?;
    }
    for (id, reason) in &catalog.skipped {
        writeln!(output, "{}: {reason}", id.escape_default()).map_err(|e| e.to_string())?;
    }
    if !catalog.skipped.is_empty() {
        return Err(format!("{} invalid package(s)", catalog.skipped.len()));
    }
    Ok(())
}

pub fn check(path: &Path) -> Result<(), String> {
    report(path, io::stdout().lock())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::market::{test_support::*, Builtin};
    use tar::EntryType::*;

    fn code(bytes: &[u8]) -> &'static str {
        parse(bytes).err().expect("rejected archive").code
    }

    #[test]
    fn recognizes_only_one_root_and_skips_unrelated_files() {
        for folder in ["", "./", "market/", "repo-main/", "repo-main/market/"] {
            let mut files: Files = source("friends", "text")
                .into_iter()
                .map(|(p, bytes)| (format!("{folder}{p}"), bytes))
                .collect();
            files.insert(format!("{folder}docs/guide.txt"), vec![0; 1 << 20]);
            let parsed = parse(&pack(&files, &[(b"pax_global_header", XGlobalHeader)])).unwrap();
            assert_eq!(parsed.source.id, "friends");
            assert_eq!(parsed.apps.len(), 1);
            assert!(parsed.skipped.is_empty());
        }
        let mut bad = Files::new();
        bad.insert(
            "one/two/market.json".into(),
            source("a", "")["market.json"].clone(),
        );
        assert_eq!(code(&pack(&bad, &[])), "market_missing_json");
        bad.clear();
        bad.insert(
            "one/market.json".into(),
            source("a", "")["market.json"].clone(),
        );
        bad.insert("two/apps/x/app.json".into(), vec![]);
        assert_eq!(code(&pack(&bad, &[])), "market_invalid");
        bad.insert(
            "two/market.json".into(),
            source("b", "")["market.json"].clone(),
        );
        assert_eq!(code(&pack(&bad, &[])), "market_invalid");
        assert_eq!(
            code(&pack(&Files::new(), &[(b"market.json", Symlink)])),
            "market_missing_json"
        );
    }

    #[test]
    fn hostile_entries_discard_the_entire_package_but_not_its_neighbors() {
        let mut files = source("friends", "test");
        files.insert(
            "apps/chrome/app.json".into(),
            Builtin::get("apps/chrome/app.json")
                .unwrap()
                .data
                .into_owned(),
        );
        for (name, kind) in [
            (b"apps/github/link".as_slice(), Symlink),
            (b"apps/github/link", Link),
            (b"apps/github/dev", Char),
            (b"apps/github/fifo", Fifo),
            (b"apps/github/../danger", Regular),
            (b"apps/github/skills/../guide/SKILL.md", Regular),
            (b"/apps/github/x", Regular),
            (b"../apps/github/x", Regular),
            (b"apps/github/bad\xff", Regular),
            (b"apps/github/app.json", Regular),
        ] {
            let catalog = parse(&pack(&files, &[(name, kind)])).unwrap();
            assert_eq!(catalog.apps.len(), 1, "{name:?}");
            assert_eq!(catalog.apps[0].manifest.id, "chrome");
            assert!(catalog.skipped.contains_key("github"));
        }
        let wrapped = files
            .into_iter()
            .map(|(path, data)| (format!("repo/market/{path}"), data))
            .collect();
        for path in [
            "/repo/market/apps/github/link",
            "repo/market/../apps/github/file",
        ] {
            let catalog = parse(&pack(&wrapped, &[(path.as_bytes(), Regular)])).unwrap();
            assert_eq!(catalog.apps.len(), 1);
            assert!(catalog.skipped.contains_key("github"));
        }
    }

    #[test]
    fn bounds_entries_headers_decoder_and_compressed_input_even_outside_packages() {
        let files = source("friends", "test");
        let mut extras = vec![(b"unrelated".as_slice(), Regular); ENTRIES - files.len()];
        assert!(parse(&pack(&files, &extras)).is_ok());
        extras.push((b"unused", Directory));
        assert_eq!(code(&pack(&files, &extras)), "market_too_large");
        let huge = header(b"apps/github/app.json", Regular, 1 << 42);
        assert_eq!(code(&gzip(huge.as_bytes())), "market_too_large");
        assert_eq!(code(&vec![0; COMPRESSED as usize + 1]), "market_too_large");
        let mut bomb = pack(&files, &[]);
        bomb.extend(gzip(&vec![0; UNPACKED as usize]));
        assert!(bomb.len() < COMPRESSED as usize);
        assert_eq!(code(&bomb), "market_too_large");
        let mut truncated = pack(&files, &[]);
        truncated.pop();
        assert_eq!(code(&truncated), "market_invalid");
    }

    #[test]
    fn bounds_extension_headers_before_reading_their_contents() {
        for kind in [GNULongName, XHeader, GNUSparse] {
            let huge = header(b"entry", kind, UNPACKED);
            assert_eq!(code(&gzip(huge.as_bytes())), "market_too_large");
        }
        let mut sparse = header(b"sparse", GNUSparse, 0);
        sparse.as_gnu_mut().unwrap().set_is_extended(true);
        sparse.set_cksum();
        assert_eq!(code(&gzip(sparse.as_bytes())), "market_invalid");

        let size = |size: &[u8]| {
            let mut tar = tar::Builder::new(Vec::new());
            tar.append_pax_extensions([("size", size)]).unwrap();
            tar.append(&header(b"entry", Regular, 0), io::empty())
                .unwrap();
            gzip(&tar.into_inner().unwrap())
        };
        assert_eq!(code(&size(b"18446744073709551615")), "market_too_large");
        assert_eq!(code(&size(b"1")), "market_invalid");
    }

    #[test]
    fn uses_extended_names_for_both_the_root_and_package_paths() {
        let folder = "a".repeat(120);
        for pax in [true, false] {
            let mut tar = tar::Builder::new(Vec::new());
            for (path, bytes) in source("friends", "test") {
                let name = format!("{folder}/{path}");
                let mut h = header(b"short", Regular, bytes.len() as u64);
                if pax {
                    tar.append_pax_extensions([("path", name.as_bytes())])
                        .unwrap();
                    tar.append(&h, bytes.as_slice()).unwrap();
                } else {
                    tar.append_data(&mut h, name, bytes.as_slice()).unwrap();
                }
            }
            let parsed = parse(&gzip(&tar.into_inner().unwrap())).unwrap();
            assert_eq!(parsed.apps.len(), 1);
            assert_eq!(parsed.apps[0].skills[0].body, "test");
        }
    }

    #[test]
    fn checker_reports_each_package_for_both_inputs_and_fails_on_any_error() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut files = source("demo", "test");
        for (path, bytes) in &files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let mut text = Vec::new();
        report(root, &mut text).unwrap();
        assert_eq!(text, b"github: ok\n");
        files.insert("apps/bad/app.json".into(), b"{}".to_vec());
        fs::create_dir_all(root.join("apps/bad")).unwrap();
        fs::write(root.join("apps/bad/app.json"), b"{}").unwrap();
        let archive = root.join("repo.tar.gz");
        fs::write(&archive, pack(&files, &[])).unwrap();
        for path in [root, &archive] {
            text.clear();
            assert!(report(path, &mut text).is_err());
            let out = std::str::from_utf8(&text).unwrap();
            assert!(out.contains("github: ok"));
            assert!(out.contains("bad: missing field"));
        }
        std::os::unix::fs::symlink(root.join("market.json"), root.join("apps/github/link"))
            .unwrap();
        text.clear();
        assert!(report(root, &mut text).is_err());
        assert!(String::from_utf8(text)
            .unwrap()
            .contains("github: Only regular"));
    }
}
