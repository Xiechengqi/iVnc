use crate::config::TerminalConfig;
use log::{info, warn};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use rustix::fs::{accessat, Access, AtFlags, CWD};
use std::fs::File;
use std::io;
use std::os::fd::BorrowedFd;
use std::path::{Path, PathBuf};
use tokio::io::unix::AsyncFd;

pub(super) struct Pty {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    pid: libc::pid_t,
}

impl Pty {
    pub fn spawn(config: &TerminalConfig) -> Result<(String, Self, AsyncFd<File>), String> {
        let shell = resolve_shell(&config.shell)?;
        let cwd = resolve_cwd(&config.cwd);
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 32,
                cols: 120,
                ..PtySize::default()
            })
            .map_err(|err| format!("failed to open pty: {err}"))?;
        let io =
            async_master(&*pair.master).map_err(|err| format!("failed to register pty: {err}"))?;

        let mut command = CommandBuilder::new(&shell);
        command.env("TERM", &config.term);
        command.env("SHELL", &shell);
        command.env_remove("PROMPT_COMMAND");
        command.env_remove("BASH_ENV");
        command.env_remove("ENV");
        command.env("PS1", "\\u@\\h:\\w\\$ ");
        // Each new terminal session sources the user's profile files before
        // dropping into the interactive shell. Fall back to the plain shell if
        // the bootstrap file cannot be written.
        if !cfg!(test) && crate::shell_profile::terminal_enabled() {
            let real_home = std::env::var_os("HOME").map(PathBuf::from);
            let homes = real_home
                .as_deref()
                .map(|home| vec![home.to_path_buf()])
                .unwrap_or_default();
            match crate::shell_profile::write_terminal_profile(&homes) {
                Ok(rc) => configure_profile_shell(&mut command, &shell, &rc),
                Err(error) => {
                    warn!("Cannot prepare terminal shell profile: {error}");
                    configure_interactive_shell(&mut command, &shell);
                }
            }
        } else {
            configure_interactive_shell(&mut command, &shell);
        }
        command.cwd(cwd);

        let child = pair
            .slave
            .spawn_command(command)
            .map_err(|err| format!("failed to spawn shell '{}': {}", shell, err))?;

        let pid = child.process_id().expect("Unix child PID") as libc::pid_t;
        Ok((
            shell,
            Self {
                master: pair.master,
                child,
                pid,
            },
            io,
        ))
    }

    pub fn idle(&self) -> bool {
        self.master.process_group_leader() == Some(self.pid)
    }

    pub fn finished(&mut self) -> io::Result<bool> {
        if self.child.try_wait()?.is_none() {
            return Ok(false);
        }
        // A background job can keep the slave open after the shell exits.
        // Drain the last shell output before reporting exit even in that case.
        let mut queued: libc::c_int = 0;
        let fd = self.master.as_raw_fd().expect("registered PTY");
        unsafe {
            libc::ioctl(fd, libc::FIONREAD, &mut queued);
        }
        Ok(queued == 0)
    }

    fn signal_program(&self, signal: libc::c_int) {
        if let Some(group) = self
            .master
            .process_group_leader()
            .filter(|&p| p != self.pid)
        {
            unsafe {
                libc::kill(-group, signal);
            }
        }
    }

    pub fn resize(&self, cols: u16, rows: u16, redraw: bool) {
        let size = PtySize {
            rows: rows.clamp(5, 160),
            cols: cols.clamp(20, 400),
            ..PtySize::default()
        };
        if redraw
            && self
                .master
                .get_size()
                .is_ok_and(|s| s.cols == size.cols && s.rows == size.rows)
        {
            // TIOCSWINSZ sends no signal when the size hasn't changed.
            self.signal_program(libc::SIGWINCH);
        } else if let Err(err) = self.master.resize(size) {
            warn!("terminal resize failed: {err}");
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            // The session leader is still our unreaped child. Closing the last
            // master alone wouldn't stop a shell that ignores SIGHUP.
            self.signal_program(libc::SIGHUP);
            unsafe {
                libc::kill(self.pid, libc::SIGKILL);
            }
            let _ = self.child.wait();
        }
    }
}

fn async_master(master: &dyn MasterPty) -> io::Result<AsyncFd<File>> {
    let fd = master
        .as_raw_fd()
        .ok_or_else(|| io::Error::other("missing PTY descriptor"))?;
    // The borrowed descriptor belongs to master. The task owns the duplicate.
    let file = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()?;
    let mut enabled: libc::c_int = 1;
    if unsafe { libc::ioctl(fd, libc::FIONBIO, &mut enabled) } == -1 {
        return Err(io::Error::last_os_error());
    }
    AsyncFd::new(File::from(file))
}

// X_OK checks search permission on directories and execution permission on files.
fn check_execute(path: &Path) -> io::Result<()> {
    accessat(CWD, path, Access::EXEC_OK, AtFlags::EACCESS).map_err(Into::into)
}

fn resolve_shell(configured: &str) -> Result<String, String> {
    let candidates = [configured, "/usr/bin/bash", "/bin/bash", "/bin/sh"];
    for (index, candidate) in candidates.into_iter().enumerate() {
        let path = Path::new(candidate);
        if !candidate.trim().is_empty() && path.is_file() && check_execute(path).is_ok() {
            return Ok(candidate.to_string());
        }
        if index == 0 {
            info!("Skipping configured terminal shell {configured:?} (not an executable file)");
        }
    }
    Err("no usable shell found".to_string())
}

/// Start an interactive shell that sources the profile bootstrap in the same
/// shell the user types into, so functions and aliases from rc files survive.
fn configure_profile_shell(command: &mut CommandBuilder, shell: &str, rc: &Path) {
    let shell_name = Path::new(shell)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(shell);
    match shell_name {
        "bash" => {
            // --rcfile must precede -i; bash reads this instead of ~/.bashrc,
            // and the script itself sources both .profile and .bashrc.
            command.arg("--rcfile");
            command.arg(rc);
            command.arg("-i");
        }
        "sh" | "dash" => {
            // POSIX sh reads ENV at startup for interactive shells.
            command.env("ENV", rc);
            command.arg("-i");
        }
        _ => configure_interactive_shell(command, shell),
    }
}

fn configure_interactive_shell(command: &mut CommandBuilder, shell: &str) {
    let shell_name = std::path::Path::new(shell)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(shell);

    match shell_name {
        "bash" => command.args(["--noprofile", "--norc", "-i"]),
        "sh" | "dash" => command.arg("-i"),
        _ => {}
    }
}

fn resolve_cwd(configured: &str) -> PathBuf {
    choose_cwd(configured, dirs::home_dir().as_deref(), check_execute)
}

fn choose_cwd(
    configured: &str,
    home: Option<&Path>,
    search: impl Fn(&Path) -> io::Result<()>,
) -> PathBuf {
    let check = |path: &Path| {
        if !path.metadata()?.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        search(path)
    };
    let path = match Path::new(configured).strip_prefix("~") {
        Ok(rest) => home.map(|dir| dir.join(rest)),
        Err(_) => Some(PathBuf::from(configured)),
    };
    let reason = match path {
        Some(path) => match check(&path) {
            Ok(()) => return path,
            Err(err) => err.kind(),
        },
        None => io::ErrorKind::NotFound,
    };
    let cwd = home
        .filter(|dir| check(dir).is_ok())
        .unwrap_or_else(|| Path::new("/"));
    info!("Terminal working directory {configured:?} ({reason}), using {cwd:?}");
    cwd.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use tempfile::tempdir;

    #[test]
    fn cwd_keeps_a_searchable_directory_and_expands_home() {
        let tmp = tempdir().unwrap();
        let home = tmp.path();
        let work = home.join("work");
        fs::create_dir(&work).unwrap();
        assert_eq!(resolve_cwd(work.to_str().unwrap()), work);
        assert_eq!(choose_cwd("~", Some(home), check_execute), home);
        assert_eq!(choose_cwd("~/work", Some(home), check_execute), work);
    }

    #[test]
    fn cwd_falls_back_to_home_then_root() {
        let tmp = tempdir().unwrap();
        let home = tmp.path();
        symlink("/bin/sh", home.join("file")).unwrap();
        assert_eq!(choose_cwd("~/missing", Some(home), check_execute), home);
        assert_eq!(choose_cwd("~/file", Some(home), check_execute), home);
        let missing = home.join("missing");
        assert_eq!(
            choose_cwd("~/work", Some(&missing), check_execute),
            Path::new("/")
        );
        assert_eq!(choose_cwd("~", None, check_execute), Path::new("/"));
    }

    #[test]
    fn cwd_skips_a_directory_without_search_permission() {
        let tmp = tempdir().unwrap();
        let home = tmp.path();
        let private = home.join("private");
        fs::create_dir(&private).unwrap();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o600)).unwrap();
        let cwd = choose_cwd("~/private", Some(home), |path| {
            // Root can bypass the mode bits. Still exercise the denied search.
            if unsafe { libc::geteuid() } == 0 && path == private.as_path() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            check_execute(path)
        });
        assert_eq!(cwd, home);
    }

    #[test]
    fn shell_skips_non_executables_and_directories_and_follows_links() {
        let tmp = tempdir().unwrap();
        let file = tmp.path().join("shell");
        File::create(&file).unwrap();
        for path in [file.as_path(), tmp.path()] {
            let shell = resolve_shell(path.to_str().unwrap()).unwrap();
            assert!(matches!(
                shell.as_str(),
                "/usr/bin/bash" | "/bin/bash" | "/bin/sh"
            ));
        }
        let link = tmp.path().join("linked-shell");
        symlink("/bin/sh", &link).unwrap();
        let link = link.to_str().unwrap();
        assert_eq!(resolve_shell(link).unwrap(), link);
    }
}
