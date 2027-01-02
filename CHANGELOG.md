# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- [AI operation](docs/AI_OPERATION.md#在对话页交代任务) asks before it starts when a request can mean different applications, objects or results, or lacks a detail that only you know. It asks one question at a time with up to four choices, shown as buttons on the page and in Telegram and as numbers in WeChat. Scheduled tasks and tasks of other assistants take the most likely meaning and say so. Before it orders, pays, books, sends, publishes or deletes something it chose for you, it asks once more with the item, price and recipient. Scheduled tasks stop before buying something their text does not name.
- Send [pictures to AI operation](docs/AI_OPERATION.md#在对话页交代任务) with a request, a correction or an answer: pick, paste or drop up to four per message. The model sees them together with the screen, and they stay in the conversation. In Telegram and WeChat, send a photo with a caption, or the photo first and the words after it.
- AI operation answers questions about iVnc's own scheduled tasks, memories and chat connections directly instead of searching applications for them.
- Connect private Telegram and WeChat ClawBot (iLink) chats to [AI operation](docs/IM.md) to start and continue tasks, answer questions, and receive scheduled results and pictures.
- With both Telegram and WeChat linked, the final answer to a question from one of them also [arrives in the other](docs/IM.md#2-用起来是什么样), with the question above it. Progress, questions and approvals stay with the account that asked. “Receive answers to other accounts” turns it off for each account.
- While a task started from Telegram or WeChat runs, the chat shows [the screen with the last action marked and the last steps in words](docs/IM.md#2-用起来是什么样). “Send the screen while working” on the connection card turns the pictures off.
- [Fit to this screen](docs/DISPLAY_ADAPTATION.md) keeps oversized windows and dialogs fully visible on phones and gives Chrome enough space to open its file chooser.
- Phones and tablets can [paste text into applications and the web terminal](docs/CLIPBOARD.md#手机和平板粘贴) from the round tool menu, also over plain HTTP.
- The [built-in Chinese keyboard](docs/MOBILE_INPUT.md#内置键盘) recognizes modern words and everyday phrases. Tap the arrow beside the suggestions to browse up to 200 candidates without moving the keys.
- The x86_64 Linux binary now reports missing libraries and GStreamer encoders in English or Chinese, with a single installation command for recognized distributions. The check recognizes legacy OpenH264 plugins on Enterprise Linux 9 and preserves existing PipeWire-Pulse installations. Unsupported systems get compatibility details and a Docker example. The release requires glibc 2.34+. On arm64 the kernel returns `Exec format error` before diagnostics can run. [Deployment guide](docs/DEPLOYMENT.md#依赖安装)
- Accepting the [Fit to this screen](docs/DISPLAY_ADAPTATION.md) prompt turns on automatic fitting for the main desktop and all local apps on that device. Settings includes a switch for this preference and shows both the current and saved sizes. Other devices use their own fit or the saved size. A new prompt helps recover portrait layouts saved by earlier releases.
- [Download files to this computer](docs/REMOTE_APPS.md#文件下载) from a ready notification or the toolbar. The browser handles large files and HTTP range requests. Remote viewers can fetch the shared app’s Downloads by default. Set `[input].file_transfers = ["upload"]` on the source to disable downloads.
- Toolbar hover previews: hovering an inactive application tab with a mouse shows a small live view ([docs/TOOLBAR.md](docs/TOOLBAR.md#悬停预览))
  - Desktop windows, including covered and minimized ones, use `GET /api/windows/{window_key}/preview` (single-window off-screen render, ~5 fps JPEG, 204 when unchanged)
  - Local desktop apps and remote apps with `preview_supported` reuse or open a muted, read-only view; other remote apps show a status card
  - Settings → Advanced → Toolbar switch, on by default
- Bidirectional clipboard sync between browser and remote Wayland applications
  - Browser → remote: `set_data_device_selection()` with 500ms echo suppression
  - Remote → browser: deferred `request_data_device_client_selection()` with non-blocking pipe read
- Taskbar window list broadcast via DataChannel (`taskbar,{json}`)
  - Window focus/close control from browser (`focus,{id}`, `close,{id}`)
  - `display_name` resolution from `.desktop` files
  - Automatic resend on new DataChannel open (`datachannel_open_count`)
- Cursor state broadcast (`cursor,{"override":"..."}`)
- Text input injection via `zwp_text_input_v3` protocol
- Keyboard reset command (`kr`) to release stuck modifier keys
- Dynamic display resize from browser (`r,{width}x{height}`)
- GTK CSS injection to hide headerbars on fullscreen windows (preserving dialog controls)
- `gtk3-nocsd` LD_PRELOAD for GTK3 CSD suppression
- Dialog window detection (skip fullscreen, preserve headerbar)
- Application-level remote access for desktop apps ([docs/REMOTE_APPS.md](docs/REMOTE_APPS.md))
  - Configured in the app's Edit dialog: on/off switch, viewable access password, share address
  - Apps with remote access run in their own runtime (worker compositor + private PulseAudio) as a plain child process; files, network and environment are the same as in the main desktop
  - Remote apps on A are started/stopped (connect/disconnect) and shown as toolbar tabs; started state is restored after a quick restart, and remote apps honour the autostart flag like local apps
  - B issues short-lived session tokens bound to the policy revision, capped per app; disabling sharing or changing the password disconnects all remote sessions
- Toolbar stream tabs: taskbar message `apps` field (`id`, `name`, `kind`, `status`) and embedded app views (`/app-view/{token}/?embed=1`) driven over same-origin postMessage (with an `ivnc-view-ready` handshake); while a stream tab is active the page reports the main desktop as not visible so its compositor can idle
- `GET /api/apps` reports `starting`, desktop `sharing {enabled, restart_required}` and remote `started` / `remote_state` (including `starting` while B's runtime starts) / `remote_detail`

### Changed
- Pictures in [AI operation](docs/AI_OPERATION.md) answers have twice the detail of the screen, where the application supports fractional scaling. iVnc asks the window for a sharper picture for a moment and only uses it if it still shows what the AI saw. Small pictures are no longer stretched in the chat, and the screen shown with an answer keeps all pixels of a larger desktop.
- [Web terminal sessions](docs/TERMINAL.md) survive disconnects, reloads and sign-out until the idle timeout or server shutdown. A tab can take a session back explicitly. Freshly opened terminals replay about the last 256 KiB from a safe terminal boundary, while a live page resumes exactly where it parsed. Hidden tabs can acknowledge bounded arrivals before xterm catches up, with an 8 MiB page backlog cap and a 112 KiB server window, and input is bounded at 16 MiB so large pastes still work.
- File uploads now limit outstanding data to keep typing responsive. Progress reflects bytes written by the receiving server, and success requires its confirmation. Empty files are supported, failed uploads are cleaned up, and older remote servers show an unconfirmed result.
- Uploads from both current and legacy clients now replace an existing file atomically after the complete upload passes validation. An interrupted upload leaves the original file intact.
- Slow links now use end-to-end picture delivery feedback to skip frames and adapt video bitrate without changing saved settings. Input stays responsive during blocked writes, and the network badge reports picture delay and reduced quality.
- x264 now sharpens text after scrolling or viewer recovery and defers periodic keyframes while the picture is still.
- WebRTC migrated from webrtc-rs to str0m Sans-I/O library
  - ICE-lite mode with TCP passive candidates
  - RTP mode with NullPacer (no BWE)
  - Bounded per-session output with nonblocking, chunked TCP writes
  - RFC 4571 TCP framing for all WebRTC traffic
- HTTP/WebSocket signaling/ICE-TCP share single port (default 8008)
  - First-byte classification to distinguish HTTP from ICE-TCP
- Clipboard `new_selection()` uses deferred read pattern
  - smithay updates seat selection AFTER `new_selection()` returns
  - Mime type saved to `clipboard_pending_mime`, actual read happens in main loop
  - `flush_clients()` after `request_data_device_client_selection()` for immediate fd delivery
- Taskbar resend trigger changed from `receiver_count()` to `datachannel_open_count`
  - `receiver_count()` increases at `subscribe_text()` time (before DC is open)
  - `datachannel_open_count` bumps on actual `Event::ChannelOpen`
- Architecture documentation completely rewritten for current implementation
- Protocol documentation updated for WebRTC DataChannel protocol
- Desktop apps without remote access run again as Wayland clients of the main compositor (toolbar windows); Chrome DevTools listens on `0.0.0.0:9222` again
- `GET/PUT /api/apps/{id}/sharing` reduced to `{enabled, password}`; `PUT` returns `{ok, revoked, restart_required}`
- `remote.db` migrates to `user_version` 1: saved connections (grants) are dropped, B keeps an encrypted copy of the access password, and A stores remote-app passwords in a new column, so remote apps saved by the previous version need the password re-entered
- Docker no longer needs `--security-opt` flags; the image drops the sandbox, Xwayland and Openbox packages and `IVNC_SECCOMP`

### Removed
- Application isolation: bubblewrap sandbox, namespaces, slirp4netns, nftables firewall, seccomp filters, allowed host paths/networks/background services, D-Bus session bus, SOCKS bridge and X11 compatibility (Xwayland/Openbox)
- Control model (single controller, viewer restrictions, owner takeover); every connection may control
- Saved-connection list and per-connection revocation, per-session disconnect, `remote-audit.log`, the downloads panel and worker `/app/files`
- Endpoints `/api/desktop/services`, `DELETE /api/apps/{id}/sessions/{session}`, `DELETE /api/apps/{id}/grants/{grant}`, `DELETE /remote/v1/apps/{id}/credential`
- `apps.before-isolation.db` backup, `public-ipv4` probe and `scripts/remote_isolation_smoke.py`

### Fixed
- Fixed slow taps doing nothing on phones and tablets. Lifting the finger before the long press now always clicks.
- Fixed the first click or tap after choosing from a list landing at the list's old position instead of the new target.
- Submenus that would open mostly or completely outside a narrow screen are now visible, for example in Chrome's menu on phones and tablets. A tap is now held long enough for the application to place the submenu, so the same tap does not also choose an entry.
- Fixed a rare startup race that left an independent app running while every connection to it failed with “Connection refused”.
- The [built-in mobile keyboard](docs/MOBILE_INPUT.md#内置键盘) keeps the keys in place while typing Chinese. Pinyin and candidates stay readable over any background, and the toolbar is accessible when there are no candidates.
- The [web terminal](docs/TERMINAL.md) opens with the default settings for non-root users, skips inaccessible working directories and unusable shells, and shows the reason below the retry prompt if startup fails.
- Independent apps can start without sound or microphone input when the `pulseaudio` program is missing. They keep their private audio settings so they cannot fall back to the host PulseAudio server.
- Fixed an application freezing on the next click after one of its popup menus closed. GTK 3 menus triggered it reliably.
- Fixed lost or duplicated text in back-to-back [pastes](docs/CLIPBOARD.md) by tracking late clipboard reads separately for plain and rich content. If the application ignores the paste shortcut, queued keys and clicks resume after one second.
- [Recover the desktop and application views](docs/WEAK_NETWORK.md#断网恢复) after network changes and server restarts without losing open panels or reloading offline. The toolbar and picture report the same outage. Updated servers discard stale input queued during a long interruption.
- Prevented delayed key releases from typing extra characters or deleting text when both ends support browser key repeat. Holds follow the local keyboard settings and stale repeats expire after a stall.
- Fixed delayed audio on playback start and resume by requesting 20 ms PulseAudio fragments and dropping stale audio before WebRTC transmission.
- Remote app clipboard not syncing to browser (deferred read pattern)
- Browser clipboard requiring two copies to update remote app (echo suppression)
- Taskbar not showing after WebRTC migration (datachannel_open_count fix)
- Dialog windows losing headerbar controls when fullscreened
- Keyboard focus not working until first pointer enter (Chromium Ozone/Wayland)

## [0.3.0] - 2026-02-16

### Added
- str0m Sans-I/O WebRTC implementation
- Single-port multiplexing (HTTP + WebSocket + ICE-TCP)
- Keyframe caching for fast first-frame display
- Per-session tokio task with `tokio::select!` event loop
- Ping/pong keepalive (15s interval, 45s timeout)
- Client statistics forwarding (`_f`, `_l`, `_stats_video`, `_stats_audio`)
- Runtime settings adjustment via DataChannel (`SETTINGS,{json}`)

### Changed
- Replaced webrtc-rs with str0m for WebRTC
- Simplified ICE to TCP-only passive candidates

## [0.2.0] - 2026-01-18

### Added
- Initial WebRTC + GStreamer implementation
- Hardware-accelerated encoding (VA-API, NVENC, QSV)
- Multiple video codec support (H.264, VP8, VP9, AV1)
- WebRTC signaling server
- DataChannel for input events
- Session management with automatic cleanup
- Comprehensive configuration options for WebRTC
- Build scripts (build.sh)
- Detailed documentation (DEPLOYMENT.md, PROTOCOL.md)

### Changed
- Architecture migrated from WebSocket+TurboJPEG to WebRTC+GStreamer
- HTTP server now includes WebRTC signaling endpoint
- Configuration format extended with WebRTC options

## [0.1.0] - Previous

### Added
- WebSocket streaming with TurboJPEG encoding
- X11 screen capture with XShm
- Input injection (keyboard, mouse, clipboard)
- Audio streaming support
- HTTP health check endpoints
