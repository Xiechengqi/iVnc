//! Checks for the session an application joins, and bounded diagnostics for
//! one launch attempt. Argument adaptation lives in `compat`.
use super::error::ApiError;
use serde::Serialize;
use std::ffi::{CStr, CString, OsString};
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;

#[derive(Serialize)]
pub struct Identity {
    pub uid: u32,
    pub gid: u32,
    pub user: String,
}

pub fn identity() -> Identity {
    let uid = unsafe { libc::geteuid() };
    let gid = unsafe { libc::getegid() };
    let mut user = uid.to_string();
    let mut buffer = vec![0u8; 16384];
    unsafe {
        let mut entry: libc::passwd = std::mem::zeroed();
        let mut result = std::ptr::null_mut();
        if libc::getpwuid_r(
            uid,
            &mut entry,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        ) == 0
            && !result.is_null()
            && !entry.pw_name.is_null()
        {
            user = CStr::from_ptr(entry.pw_name).to_string_lossy().into_owned();
        }
    }
    Identity { uid, gid, user }
}

fn path_error(code: &'static str, message: &str, path: &Path) -> ApiError {
    ApiError::new(code, format!("{message}: {}", path.display()))
        .param("path", path.to_string_lossy().into_owned())
}

pub(super) fn accessible(path: &Path, mode: i32) -> bool {
    CString::new(path.as_os_str().as_bytes()).is_ok_and(|p| unsafe {
        libc::faccessat(libc::AT_FDCWD, p.as_ptr(), mode, libc::AT_EACCESS) == 0
    })
}

pub fn validate_runtime(path: &Path) -> Result<(), ApiError> {
    let metadata = fs::symlink_metadata(path).map_err(|_| {
        path_error(
            "desktop_runtime_invalid",
            "Cannot access the Wayland runtime directory",
            path,
        )
    })?;
    if !path.is_absolute()
        || !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o777 != 0o700
        || !accessible(path, libc::R_OK | libc::W_OK | libc::X_OK)
    {
        return Err(path_error(
            "desktop_runtime_invalid",
            "Wayland runtime must be an absolute directory owned by the running user with mode 0700",
            path,
        ));
    }
    Ok(())
}

pub fn validate_home(home: &Path) -> Result<(), ApiError> {
    if !home.is_dir() || !accessible(home, libc::R_OK | libc::W_OK | libc::X_OK) {
        return Err(path_error(
            "desktop_home_unavailable",
            "Application HOME must be a readable, writable and searchable directory",
            home,
        ));
    }
    Ok(())
}

pub fn validate_session(home: &Path, session: &[(OsString, OsString)]) -> Result<(), ApiError> {
    validate_home(home)?;
    let get = |key: &str| session.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    let runtime = get("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            ApiError::new(
                "desktop_runtime_missing",
                "Missing XDG_RUNTIME_DIR; start iVnc in the application's user session",
            )
        })?;
    validate_runtime(Path::new(runtime))?;
    let display = get("WAYLAND_DISPLAY")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            ApiError::new(
                "desktop_display_missing",
                "Missing WAYLAND_DISPLAY; the application's display is not ready",
            )
        })?;
    let socket = Path::new(runtime).join(display);
    if !fs::metadata(&socket).is_ok_and(|m| m.file_type().is_socket())
        || !accessible(&socket, libc::W_OK)
    {
        return Err(path_error(
            "desktop_display_unavailable",
            "Wayland socket is missing or inaccessible",
            &socket,
        ));
    }
    Ok(())
}

/// A stopped supervisor is alive but cannot launch or manage its application.
/// Read the state without waitpid(WUNTRACED), which would consume child events.
/// This is a live diagnostic: resuming the process clears it automatically.
pub(super) fn stopped_failure(pid: u32) -> Option<ApiError> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // comm may contain spaces or parentheses. Uppercase T means job-control
    // suspension; lowercase t is a debugger stop and is not a launch failure.
    let state = stat.rsplit_once(')')?.1.split_whitespace().next()?;
    (state == "T").then(|| {
        ApiError::new(
            "app_process_stopped",
            "Application process is suspended. Resume it or restart the application.",
        )
    })
}

/// Marks the start of this generation, after log rotation and before spawning.
pub struct LogCursor {
    path: PathBuf,
    offset: u64,
    identity: Option<(u64, u64)>,
}

impl LogCursor {
    pub fn new(path: PathBuf) -> Self {
        let metadata = fs::symlink_metadata(&path).ok();
        Self {
            path,
            offset: metadata.as_ref().map_or(0, |m| m.len()),
            identity: metadata.map(|m| (m.dev(), m.ino())),
        }
    }

    // Older supervisors have no application status. In that case only the
    // original, specific startup signatures are evidence of a failure.
    pub fn failure(&self) -> Option<ApiError> {
        diagnose(attempt(&self.read()?))
    }

    pub fn exited(&self, status: ExitStatus, window_seen: bool) -> Option<ApiError> {
        if status.success() && window_seen {
            return None;
        }
        let log = self.read().unwrap_or_default();
        Some(exit_error(status, window_seen, attempt(&log)))
    }

    pub fn read(&self) -> Option<String> {
        Self::tail(&self.path, Some(self))
    }

    fn tail(path: &Path, cursor: Option<&Self>) -> Option<String> {
        // The app can change its log path. Never follow a symlink or block on a FIFO.
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() {
            return None;
        }
        let offset = cursor
            .filter(|c| {
                c.identity == Some((metadata.dev(), metadata.ino())) && metadata.len() >= c.offset
            })
            .map_or(0, |c| c.offset);
        let start = offset.max(metadata.len().saturating_sub(64 * 1024));
        file.seek(SeekFrom::Start(start)).ok()?;
        let mut bytes = Vec::new();
        file.take(64 * 1024).read_to_end(&mut bytes).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

pub fn read_tail(path: &Path) -> Option<String> {
    LogCursor::tail(path, None)
}

fn attempt(log: &str) -> &str {
    // The compatibility retry appends to the same file.
    log.rsplit_once(super::compat::RETRY_MARKER)
        .map_or(log, |(_, tail)| tail)
}

pub const START_MARKER: &str = "[iVnc] Starting application";

/// Discard terminal control sequences including their parameters (CSI) and
/// payloads (e.g. OSC hyperlinks). Input is already a bounded, lossy UTF-8 tail.
fn plain(log: &str) -> String {
    let mut out = String::with_capacity(log.len());
    let mut chars = log.chars();
    while let Some(c) = chars.next() {
        let escape = match c {
            '\x1b' => chars.next(),
            '\u{9b}' => Some('['),
            '\u{9d}' => Some(']'),
            '\n' => {
                out.push(c);
                continue;
            }
            _ if c.is_control() => continue,
            _ => {
                out.push(c);
                continue;
            }
        };
        match escape {
            Some('[') => {
                chars.find(|c| ('@'..='~').contains(c));
            }
            Some(']' | 'P' | 'X' | '^' | '_') => {
                let mut esc = false;
                for ch in chars.by_ref() {
                    if matches!(ch, '\x07' | '\u{9c}') || (esc && ch == '\\') {
                        break;
                    }
                    esc = ch == '\x1b';
                }
            }
            Some(' '..='/') => {
                chars.find(|c| ('0'..='~').contains(c));
            }
            _ => {}
        }
    }
    out
}

fn shell_notice(line: &str) -> bool {
    if let Some((job, message)) = line.strip_prefix('[').and_then(|s| s.split_once(']')) {
        // Bash prints "[1] 1234" at launch and "[1]+ Done ..." on exit.
        if job.parse::<u32>().is_ok()
            && (message.starts_with(['+', '-']) || message.trim().parse::<u32>().is_ok())
        {
            return true;
        }
    }
    matches!(line, "exit" | "logout") || no_terminal(line)
}

/// What an interactive shell without a terminal prints at every start.
fn no_terminal(line: &str) -> bool {
    line.contains("cannot set terminal process group")
        || line.contains("no job control in this shell")
        || line.contains("tcsetattr: Inappropriate ioctl")
        || line.contains("无法设置终端进程组")
        || line.contains("此 shell 中无任务控制")
}

/// The log as shown, without the shell's notices about a missing terminal.
pub fn shown(log: &str) -> impl DoubleEndedIterator<Item = &str> {
    log.lines().filter(|line| !no_terminal(line))
}

fn output_lines(log: &str) -> impl Iterator<Item = &str> {
    log.lines().rev().map(str::trim).filter(|line| {
        !line.is_empty()
            && !shell_notice(line)
            && !line.starts_with("[iVnc]")
            && !line.contains("[pulseaudio]")
            && !line.contains("pulseaudio[")
            && !(line.starts_with('[') && (line.contains(" ivnc") || line.contains(" smithay")))
    })
}

pub fn has_output(log: &str) -> bool {
    // Keep historical, mixed logs readable, even when no new marker exists.
    match log.rsplit_once(START_MARKER) {
        Some((_, start)) => start
            .split_once('\n')
            .is_some_and(|(_, body)| output_lines(&plain(attempt(body))).next().is_some()),
        None => !log.trim().is_empty(),
    }
}

// Shell prefixes vary: "sh: 1:", "bash: line 2:", or even the entire
// command including arguments. Only name the program in the diagnostic.
fn command_in(line: &str, suffixes: &[&str]) -> Option<String> {
    let prefix = suffixes
        .iter()
        .find_map(|suffix| line.strip_suffix(suffix))?;
    let name = prefix
        .rsplit(": ")
        .next()?
        .trim()
        .trim_matches(['\'', '"', '‘', '’']);
    (!name.is_empty()).then(|| name.chars().take(300).collect())
}

fn exit_error(status: ExitStatus, window_seen: bool, log: &str) -> ApiError {
    let log = plain(log);
    if let Some(error) = diagnose(&log) {
        return error;
    }
    // Helpers can print these while the app itself works. Once it had a
    // window they do not explain its exit, and must not prevent a restart.
    if !window_seen {
        if let Some(error) = startup_error(&log) {
            return error;
        }
    }
    if status.code().is_some_and(|code| code != 0) {
        if let Some(name) = output_lines(&log).find_map(|line| {
            let name = command_in(
                line,
                &[
                    ": command not found",
                    ": not found",
                    ": No such file or directory",
                    ": 未找到命令",
                    ": 找不到命令",
                    ": 没有那个文件或目录",
                    ": 没有该文件或目录",
                ],
            )?;
            // Wrappers may replace the shell's exit code. An explicit shell
            // diagnostic for a missing path still identifies the executable.
            let missing_path = name.starts_with('/') && line.contains(": exec: ");
            (status.code() == Some(127) || missing_path).then_some(name)
        }) {
            return ApiError::new(
                "desktop_command_not_found",
                format!(
                    "Command “{name}” not found. Check the launch command or install the program."
                ),
            )
            .param("command", name);
        }
    }
    if status.code() == Some(126) {
        if let Some(name) = output_lines(&log).find_map(|line| {
            command_in(
                line,
                &[
                    ": Permission denied",
                    ": 权限不够",
                    ": 权限不足",
                    ": 拒绝访问",
                    ": cannot execute binary file: Exec format error",
                ],
            )
        }) {
            return ApiError::new(
                "desktop_not_executable",
                format!("“{name}” is not executable."),
            )
            .param("command", name);
        }
        return ApiError::new("desktop_not_executable", "The app is not executable.");
    }
    // A shell reports a crash of its command as 128 + the signal number.
    let crash = status.code().map(|code| code - 128).filter(|signal| {
        matches!(
            *signal,
            libc::SIGILL
                | libc::SIGABRT
                | libc::SIGBUS
                | libc::SIGFPE
                | libc::SIGKILL
                | libc::SIGSEGV
                | libc::SIGTERM
        )
    });
    let mut error = if let Some(number) = status.signal().or(crash) {
        let signal = nix::sys::signal::Signal::try_from(number)
            .map_or_else(|_| number.to_string(), |s| s.to_string());
        ApiError::new(
            "desktop_signal",
            format!("The app was terminated by {signal}."),
        )
        .param("signal", signal)
    } else if status.success() {
        ApiError::new(
            "desktop_no_window",
            "The app exited without opening a window.",
        )
    } else {
        let code = status.code().unwrap();
        ApiError::new("desktop_exit", format!("The app exited with code {code}."))
            .param("exit_code", code)
    };
    if let Some(line) = output_lines(&log).next() {
        let detail: String = line.chars().take(300).collect();
        error.message = format!("{}: {detail}", error.message.trim_end_matches('.'));
        error = error.param("detail", detail);
    }
    error
}

const X11_ONLY: &str = "This app selected X11, but iVnc only supports Wayland. Use its native Wayland backend (for Electron: --ozone-platform=wayland).";

fn startup_error(log: &str) -> Option<ApiError> {
    if let Some(lib) = log.lines().rev().find_map(|line| {
        let (_, tail) = line.split_once("error while loading shared libraries:")?;
        tail.trim()
            .split([':', ' '])
            .next()
            .filter(|s| !s.is_empty())
    }) {
        let lib: String = lib.chars().take(300).collect();
        return Some(
            ApiError::new(
                "desktop_library_missing",
                format!("Missing shared library “{lib}”."),
            )
            .param("library", lib),
        );
    }
    let log = log.to_ascii_lowercase();
    [
        "cannot open display",
        "can't open display",
        "could not connect to display",
        "cannot connect to display",
        "cannot connect to x server",
    ]
    .iter()
    .any(|s| log.contains(s))
    .then(|| ApiError::new("desktop_x11_backend", X11_ONLY))
}

fn diagnose(log: &str) -> Option<ApiError> {
    // These are fatal startup signatures, not all ERROR messages: Electron
    // frequently prints harmless D-Bus / GPU warnings even when fully working.
    let (code, message) = if log.contains("[iVnc] WebKitGTK 4.1 unavailable:") {
        (
            "webkitgtk_unavailable",
            "Install WebKitGTK 4.1 (libwebkit2gtk-4.1-0) on the iVnc host",
        )
    } else if log.contains("Running as root without --no-sandbox is not supported") {
        ("desktop_root_sandbox", "Electron refuses to run as root with its sandbox. Run iVnc and the app as the same non-root user, or explicitly add --no-sandbox for this app.")
    } else if log.contains("Failed to initialize Wayland platform") {
        ("desktop_wayland_connect", "The app cannot connect to iVnc's Wayland session. Avoid su/sudo login wrappers: they change the user or remove the display environment. Check the runtime directory and socket permissions.")
    } else if log.contains("Missing X server or $DISPLAY") {
        ("desktop_x11_backend", X11_ONLY)
    } else if log.contains("No usable sandbox!")
        || log.contains("bwrap: Creating new namespace failed")
        || log.contains("bwrap: No permissions to create new namespace")
        || log.contains("The SUID sandbox helper binary was found, but is not configured correctly")
    {
        ("desktop_sandbox_unavailable", "The app's sandbox is unavailable. Check its installation and the host's user namespace / AppArmor policy; do not disable sandboxing globally.")
    } else {
        return None;
    };
    Some(ApiError::new(code, message))
}

/// A corrected configuration or explicit manual restart is needed. Unknown
/// crashes and transient display failures retain the regular retry policy.
/// Missing commands, permissions and libraries require a host/config change.
/// A clean exit without a window is still a clean exit for the watchdog.
pub fn permanent(error: &ApiError) -> bool {
    matches!(
        error.code,
        "desktop_root_sandbox"
            | "desktop_command_not_found"
            | "desktop_not_executable"
            | "desktop_library_missing"
            | "desktop_x11_backend"
            | "desktop_sandbox_unavailable"
            | "desktop_runtime_invalid"
            | "desktop_runtime_missing"
            | "desktop_home_unavailable"
            | "desktop_backend_conflict"
            | "desktop_sandbox_conflict"
            | "desktop_command_unsupported"
            | "desktop_url_invalid"
            | "webkitgtk_unavailable"
            | "chrome_path_invalid"
            | "chrome_directory_conflict"
            | "chrome_directory_unavailable"
            | "chrome_profile_busy"
            | "chrome_port_conflict"
            | "chrome_port_invalid"
            | "chrome_proxy_invalid"
            | "chrome_binary_unavailable"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("ivnc-launch-{}", crate::remote::token()));
            fs::create_dir(&dir).unwrap();
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
            Self(dir)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn validates_the_session_socket_home_and_runtime_permissions() {
        let dir = Temp::new();
        let socket = dir.0.join("wayland-test");
        let _listener = UnixListener::bind(&socket).unwrap();
        let mut env = vec![
            ("XDG_RUNTIME_DIR".into(), dir.0.as_os_str().to_owned()),
            ("WAYLAND_DISPLAY".into(), "wayland-test".into()),
        ];
        validate_session(&dir.0, &env).unwrap();
        env[1].1 = socket.into_os_string();
        validate_session(&dir.0, &env).unwrap();
        fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            validate_session(&dir.0, &env).unwrap_err().code,
            "desktop_runtime_invalid"
        );
        fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            validate_session(&dir.0.join("absent"), &env)
                .unwrap_err()
                .code,
            "desktop_home_unavailable"
        );
        env[1].1 = "missing".into();
        assert_eq!(
            validate_session(&dir.0, &env).unwrap_err().code,
            "desktop_display_unavailable"
        );
        env.pop();
        assert_eq!(
            validate_session(&dir.0, &env).unwrap_err().code,
            "desktop_display_missing"
        );
        assert_eq!(
            validate_session(&dir.0, &[]).unwrap_err().code,
            "desktop_runtime_missing"
        );
    }

    #[test]
    fn unavailable_webkit_and_blocked_sandbox_need_operator_attention() {
        for (log, code) in [
            (
                "[iVnc] WebKitGTK 4.1 unavailable: missing library",
                "webkitgtk_unavailable",
            ),
            (
                "bwrap: Creating new namespace failed: Operation not permitted",
                "desktop_sandbox_unavailable",
            ),
        ] {
            let error = diagnose(log).unwrap();
            assert_eq!(error.code, code);
            assert!(permanent(&error));
        }
    }

    #[test]
    fn fatal_signatures_and_corrected_attempts_have_priority_over_exit_codes() {
        for (line, code) in [
            ("Running as root without --no-sandbox is not supported", "desktop_root_sandbox"),
            ("[iVnc] WebKitGTK 4.1 unavailable: error while loading shared libraries: libtest", "webkitgtk_unavailable"),
            ("No usable sandbox!", "desktop_sandbox_unavailable"),
            ("Missing X server or $DISPLAY", "desktop_x11_backend"),
            ("Gtk-WARNING **: cannot open display: :0", "desktop_x11_backend"),
            ("qt.qpa.xcb: could not connect to display", "desktop_x11_backend"),
            ("Error: Can't open display: localhost", "desktop_x11_backend"),
            ("x: error while loading shared libraries: libfoo.so.1: cannot open shared object file: No such file or directory", "desktop_library_missing"),
            ("sh: 1: exec: gedti: not found", "desktop_command_not_found"),
        ] {
            let error = exit_error(ExitStatus::from_raw(127 << 8), false, line);
            assert_eq!(error.code, code, "{line}");
            assert!(permanent(&error));
            if code == "desktop_library_missing" {
                assert_eq!(error.params["library"], "libfoo.so.1");
            }
        }
        let log = format!(
            "No usable sandbox!\n{}\nnew failure",
            super::super::compat::RETRY_MARKER
        );
        let error = exit_error(ExitStatus::from_raw(3 << 8), false, attempt(&log));
        assert_eq!(error.params["detail"], "new failure");
        assert!(!permanent(&error));
    }

    #[test]
    fn a_shell_reporting_a_crash_of_its_command_names_the_signal() {
        for (code, signal) in [(139, "SIGSEGV"), (134, "SIGABRT"), (137, "SIGKILL")] {
            let error = exit_error(ExitStatus::from_raw(code << 8), false, "");
            assert_eq!(error.params["signal"], signal);
        }
        for code in [1, 128, 130, 200, 255] {
            let error = exit_error(ExitStatus::from_raw(code << 8), false, "");
            assert_eq!(error.params["exit_code"], code);
        }
    }

    #[test]
    fn a_helpers_startup_warning_does_not_explain_a_later_crash() {
        for line in [
            "xset: unable; cannot open display",
            "helper: error while loading shared libraries: libfoo.so.1: cannot open",
        ] {
            let log = format!("{line}\ndatabase is locked");
            let error = exit_error(ExitStatus::from_raw(4 << 8), true, &log);
            assert_eq!(error.code, "desktop_exit");
            assert_eq!(error.params["detail"], "database is locked");
            assert!(!permanent(&error));
            assert!(permanent(&exit_error(
                ExitStatus::from_raw(4 << 8),
                false,
                &log
            )));
        }
    }

    #[test]
    fn names_the_reported_executable_but_not_a_missing_data_file() {
        let error = |code, line| exit_error(ExitStatus::from_raw(code << 8), false, line);
        assert_eq!(
            error(127, "bash: gedti: 未找到命令").params["command"],
            "gedti"
        );
        assert_eq!(error(126, "bash: /x/y: 权限不够").params["command"], "/x/y");
        assert_eq!(
            error(1, "sh: 1: exec: /opt/none/app: not found").params["command"],
            "/opt/none/app"
        );
        assert_eq!(
            error(1, "cat: /data/file: No such file or directory").code,
            "desktop_exit"
        );
    }

    #[test]
    fn detail_is_clean_bounded_and_only_from_the_current_start() {
        let dir = Temp::new();
        let log = dir.0.join("app.log");
        fs::write(&log, "old: command not found\n").unwrap();
        let cursor = LogCursor::new(log.clone());
        let mut file = OpenOptions::new().append(true).open(&log).unwrap();
        let fail = || {
            cursor
                .exited(ExitStatus::from_raw(127 << 8), false)
                .unwrap()
        };
        assert_eq!(fail().code, "desktop_exit");
        assert!(!fail().params.contains_key("detail"));
        writeln!(
            file,
            "first\n \x1b[31m配置\x1b[0m\x00\x07\x1b]8;;secret\x1b\\错误\x1b]8;;\x07\r\n
            [iVnc] warning\n[2026-12-01 INFO ivnc::web] Done
            W: [pulseaudio] main.c: test
            [1] 123
            [1]+ Done  helper
            bash: 此 shell 中无任务控制
            bash: no job control in this shell
            bash: cannot set terminal process group (-1): test\n  "
        )
        .unwrap();
        assert_eq!(fail().params["detail"], "配置错误");
        write!(file, "{}", "界".repeat(350)).unwrap();
        assert_eq!(fail().params["detail"], "界".repeat(300));
        assert!(has_output("old mixed log\n[INFO ivnc] runtime"));
        assert!(!has_output(&format!(
            "old mixed log\n{START_MARKER} at 10:00\nbash: no job control in this shell\n"
        )));
    }

    #[test]
    fn diagnoses_only_this_attempt_and_ignores_nonfatal_warnings() {
        let dir = Temp::new();
        let log = dir.0.join("app.log");
        let root = "Running as root without --no-sandbox is not supported";
        fs::write(&log, root).unwrap();
        let cursor = LogCursor::new(log.clone());
        assert!(cursor.failure().is_none());
        writeln!(
            OpenOptions::new().append(true).open(&log).unwrap(),
            "\nERROR: Failed to connect to the bus"
        )
        .unwrap();
        assert!(cursor.failure().is_none());
        writeln!(
            OpenOptions::new().append(true).open(&log).unwrap(),
            "{root}"
        )
        .unwrap();
        let error = cursor.failure().unwrap();
        assert_eq!(error.code, "desktop_root_sandbox");
        assert!(permanent(&error));
        fs::rename(&log, dir.0.join("old")).unwrap();
        fs::write(&log, "Failed to initialize Wayland platform").unwrap();
        let error = cursor.failure().unwrap();
        assert_eq!(error.code, "desktop_wayland_connect");
        assert!(!permanent(&error));
        fs::remove_file(&log).unwrap();
        std::os::unix::fs::symlink(dir.0.join("old"), &log).unwrap();
        assert!(cursor.failure().is_none());
    }
}
