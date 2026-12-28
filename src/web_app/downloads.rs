//! Downloads are local to the app HOME and never sent back over the gateway.
use super::*;
use std::{
    cell::{Cell, RefCell},
    fs::{self, File},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::Path,
};

const LIMIT: u64 = 512 << 20;

fn directory(path: &Path) -> io::Result<File> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => (),
    }
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

fn filename(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty()
        || name.len() > 200
        || name.starts_with('.')
        || name.contains(['/', '\\'])
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return None;
    }
    Some(name.to_owned())
}

// An exclusive lease separates incomplete files from user uploads. A second
// launcher sharing this HOME cannot remove an active transfer's partial file.
struct Staging {
    _lease: File,
    dir: PathBuf,
}
impl Staging {
    fn open(home: &Path) -> io::Result<Self> {
        let dir = home.join(".ivnc-web-download");
        let lease = directory(&dir)?;
        if unsafe { libc::flock(lease.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let staging = Self { _lease: lease, dir };
        staging.clear();
        Ok(staging)
    }

    fn clear(&self) {
        for name in ["partial", "partial.wkdownload"] {
            let _ = fs::remove_file(self.dir.join(name));
        }
    }
    fn publish(&self, name: &str) -> io::Result<String> {
        let name = filename(name).ok_or(io::ErrorKind::InvalidInput)?;
        let src = self.dir.join("partial");
        let input = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&src)?;
        let meta = input.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 || meta.len() > LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        input.set_permissions(fs::Permissions::from_mode(0o600))?;
        let dst = directory(&self.dir.parent().unwrap().join("Downloads"))?;
        let pinned = PathBuf::from(format!("/proc/self/fd/{}", dst.as_raw_fd()));
        let (stem, suffix) = name
            .rfind('.')
            .map(|i| name.split_at(i))
            .unwrap_or((&name, ""));
        for n in 0..1000 {
            let candidate = if n == 0 {
                name.clone()
            } else {
                format!("{stem} ({n}){suffix}")
            };
            // link(2) is atomic and refuses to replace an existing target, including symlinks.
            match fs::hard_link(&src, pinned.join(&candidate)) {
                Ok(()) => return Ok(candidate),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }
}
impl Drop for Staging {
    fn drop(&mut self) {
        self.clear();
    }
}

struct Bar {
    row: Object,
    text: Object,
    save: Object,
    cancel: Object,
    transfer: RefCell<Option<glib::WeakRef<Object>>>,
    staging: Option<Staging>,
    name: RefCell<String>,
    failed: Cell<bool>,
    stopped: Cell<bool>,
    last_mb: Cell<u64>,
    confirmation: Cell<Option<glib::SourceId>>,
}
impl Bar {
    fn clear_confirmation(&self) {
        if let Some(timer) = self.confirmation.take() {
            timer.remove();
        }
    }

    fn show(&self, text: &str, ask: bool) {
        self.text.set_property("label", text);
        self.save.set_property("visible", ask);
        self.row.set_property("visible", true);
        self.cancel.set_property(
            "label",
            if self.transfer.borrow().is_some() {
                tr("取消", "Cancel")
            } else {
                tr("关闭", "Close")
            },
        );
    }
    fn result(&self, message: &str) {
        self.clear_confirmation();
        self.transfer.replace(None);
        if let Some(s) = &self.staging {
            s.clear();
        }
        self.show(message, false);
    }
    fn finish(&self) {
        let saved = if self.failed.get() || self.stopped.get() {
            None
        } else {
            self.staging
                .as_ref()
                .and_then(|s| s.publish(&self.name.borrow()).ok())
        };
        if let Some(name) = saved {
            self.result(&format!(
                "{} Downloads/{}",
                tr("已保存到服务器", "Saved on server in"),
                name
            ));
        } else if self.stopped.get() {
            self.result(tr("已取消下载", "Download cancelled"));
        } else {
            self.result(tr(
                "下载失败，请检查磁盘空间和文件大小（最大 512 MiB）",
                "Download failed. Check disk space and file size (512 MiB limit).",
            ));
        }
    }
}

impl WebKit {
    pub(super) fn downloads(&'static self, content: &Object, view: &Object) {
        let row = self.row(false);
        let save = self.button(tr("保存", "Save"));
        let cancel = self.button(tr("取消", "Cancel"));
        let text = self.label();
        row.set_property("margin", 8i32);
        self.pack(&row, &text, true);
        self.pack(&row, &save, false);
        self.pack(&row, &cancel, false);
        self.pack(content, &row, false);
        unsafe {
            (self.gtk_widget_show_all)(row.as_ptr());
        }
        row.set_property("no-show-all", true);
        row.set_property("visible", false);
        let home = PathBuf::from(env::var_os("HOME").unwrap());
        let bar = Rc::new(Bar {
            row,
            save,
            cancel,
            text,
            staging: Staging::open(&home).ok(),
            transfer: Default::default(),
            name: Default::default(),
            failed: Cell::new(false),
            stopped: Cell::new(false),
            last_mb: Cell::new(0),
            confirmation: Cell::new(None),
        });
        let weak = Rc::downgrade(&bar);
        bar.save.connect_local("clicked", false, move |_| {
            let b = weak.upgrade()?;
            let transfer = b.transfer.borrow().as_ref()?.upgrade()?;
            if !b.save.property::<bool>("visible") {
                return None;
            }
            let path = b.staging.as_ref()?.dir.join("partial");
            let dest = glib::filename_to_uri(&path, None).ok()?;
            let uri = CString::new(dest.as_bytes()).ok()?;
            b.clear_confirmation();
            b.show(tr("正在下载到服务器…", "Downloading to server…"), false);
            unsafe {
                (self.webkit_download_set_destination)(transfer.as_ptr(), uri.as_ptr());
            }
            None
        });
        let weak = Rc::downgrade(&bar);
        let focus = view.downgrade();
        bar.cancel.connect_local("clicked", false, move |_| {
            let b = weak.upgrade()?;
            let transfer = b.transfer.borrow().as_ref().and_then(|d| d.upgrade());
            if let Some(d) = transfer {
                b.stopped.set(true);
                unsafe {
                    (self.webkit_download_cancel)(d.as_ptr());
                }
            } else {
                b.row.set_property("visible", false);
            }
            if let Some(view) = focus.upgrade() {
                unsafe {
                    (self.gtk_widget_grab_focus)(view.as_ptr());
                }
            }
            None
        });
        let context: Object = unsafe { from_glib_none((self.webkit_web_context_get_default)()) };
        context.connect_local("download-started", false, move |args| {
            let d = args[1].get::<Object>().ok()?;
            self.begin_download(&bar, &d);
            None
        });
    }

    fn begin_download(&'static self, bar: &Rc<Bar>, d: &Object) {
        // WebKit 2.40 introduced asynchronous destination selection.
        let modern = unsafe {
            (
                (self.webkit_get_major_version)(),
                (self.webkit_get_minor_version)(),
            ) >= (2, 40)
        };
        if bar.transfer.borrow().is_some() || bar.staging.is_none() || !modern {
            unsafe {
                (self.webkit_download_cancel)(d.as_ptr());
            }
            if bar.transfer.borrow().is_none() {
                bar.show(
                    tr(
                        "无法下载，请检查目录权限及 WebKit 版本（需要 2.40+）",
                        "Download unavailable. Check directory permissions and WebKit version (2.40+)."
                    ),
                    false,
                );
            } else {
                // Preserve the current file's name and confirmation controls.
                let text = bar.text.property::<String>("label");
                let busy = tr("一次只能下载一个文件", "One download at a time");
                if !text.ends_with(busy) {
                    bar.text.set_property("label", format!("{text}\n{busy}"));
                }
            }
            return;
        }
        bar.transfer.replace(Some(d.downgrade()));
        bar.stopped.set(false);
        bar.failed.set(false);
        bar.last_mb.set(0);
        bar.name.borrow_mut().clear();
        let b = bar.clone();
        d.connect_local("decide-destination", false, move |args| {
            let d = args[0].get::<Object>().unwrap();
            let name = args[1].get::<String>().ok().and_then(|s| filename(&s));
            let response = unsafe { (self.webkit_download_get_response)(d.as_ptr()) };
            let size = if response.is_null() {
                0
            } else {
                unsafe { (self.webkit_uri_response_get_content_length)(response) }
            };
            if let Some(name) = name.filter(|_| size <= LIMIT) {
                let host = if response.is_null() {
                    None
                } else {
                    web_config::origin(&string(unsafe {
                        (self.webkit_uri_response_get_uri)(response)
                    }))
                }
                .unwrap_or_default();
                b.name.replace(name.clone());
                b.show(
                    &format!(
                        "{}  {} → Downloads/{}\n{}",
                        tr("保存到服务器？", "Save on server?"),
                        host,
                        name,
                        tr(
                            "所有访问者共享，清理应用数据时删除",
                            "Shared with app viewers. Clearing app data deletes this file."
                        )
                    ),
                    true,
                );
                // An unattended prompt must not occupy the only slot forever.
                let weak = Rc::downgrade(&b);
                let download = d.downgrade();
                let timer =
                    glib::timeout_add_local_once(std::time::Duration::from_secs(120), move || {
                        if let Some(b) = weak.upgrade() {
                            b.confirmation.take();
                            if let Some(d) = download.upgrade() {
                                b.stopped.set(true);
                                unsafe { (self.webkit_download_cancel)(d.as_ptr()) };
                            }
                        }
                    });
                b.confirmation.set(Some(timer));
            } else {
                b.failed.set(true);
                unsafe {
                    (self.webkit_download_cancel)(d.as_ptr());
                }
            }
            Some(true.to_value())
        });
        let b = bar.clone();
        d.connect_local("received-data", false, move |args| {
            let d = args[0].get::<Object>().ok()?;
            let bytes = unsafe { (self.webkit_download_get_received_data_length)(d.as_ptr()) };
            if bytes > LIMIT {
                b.failed.set(true);
                unsafe {
                    (self.webkit_download_cancel)(d.as_ptr());
                }
            } else if b.last_mb.replace(bytes >> 20) != (bytes >> 20) {
                b.show(
                    &format!("{} {} MiB", tr("已下载", "Downloaded"), bytes >> 20),
                    false,
                );
            }
            None
        });
        let b = bar.clone();
        d.connect_local("failed", false, move |_| {
            b.failed.set(true);
            None
        });
        let b = bar.clone();
        d.connect_local("finished", false, move |_| {
            b.finish();
            None
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn an_upload_still_writing_the_same_name_keeps_its_file() {
        use std::io::Write;

        let home = env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let downloads = home.join("Downloads");
        fs::create_dir_all(&downloads).unwrap();
        let staging = Staging::open(&home).unwrap();
        let mut upload = File::create(downloads.join("report.txt")).unwrap();
        upload.write_all(b"first").unwrap();
        fs::write(staging.dir.join("partial"), "download").unwrap();
        let saved = staging.publish("report.txt").unwrap();
        upload.write_all(b"last").unwrap();
        drop(staging);
        assert_eq!(saved, "report (1).txt");
        assert_eq!(fs::read(downloads.join(saved)).unwrap(), b"download");
        assert_eq!(
            fs::read(downloads.join("report.txt")).unwrap(),
            b"firstlast"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn downloads_are_atomic_private_and_confined() {
        for name in [
            "",
            ".",
            "..",
            "../name",
            "bad/name",
            "bad\\name",
            "hidden\u{202e}exe",
            "bad\0",
        ] {
            assert!(filename(name).is_none());
        }
        let home = env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&home).unwrap();
        let downloads = home.join("Downloads");
        let staging = Staging::open(&home).unwrap();
        assert!(Staging::open(&home).is_err());
        let src = staging.dir.join("partial");
        fs::write(&src, "new").unwrap();
        symlink(&home, &downloads).unwrap();
        assert!(staging.publish("中文.txt").is_err());
        fs::remove_file(&downloads).unwrap();
        fs::create_dir(&downloads).unwrap();
        symlink(home.join("other"), downloads.join("中文.txt")).unwrap();
        assert_eq!(staging.publish("中文.txt").unwrap(), "中文 (1).txt");
        let file = downloads.join("中文 (1).txt");
        drop(staging);
        assert!(!src.exists());
        assert_eq!(fs::read_to_string(&file).unwrap(), "new");
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
        assert!(!home.join("other").exists());
        fs::File::create(&src).unwrap().set_len(LIMIT + 1).unwrap();
        let staging = Staging::open(&home).unwrap();
        assert!(!src.exists());
        fs::File::create(&src).unwrap().set_len(LIMIT + 1).unwrap();
        assert!(staging.publish("too-large").is_err());
        drop(staging);
        fs::remove_dir_all(home).unwrap();
    }
}
