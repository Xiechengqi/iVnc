# iVnc

[简体中文](README.md) · **English**

iVnc lets you use graphical apps on a Linux server from a browser on your computer, tablet, or phone. Its Rust server uses Smithay to create a headless Wayland desktop. WebRTC carries video and audio to the browser and sends your input back to the apps. Open a single Chrome window or keep several apps in view on one page.

<!-- ![An iVnc desktop in a browser with running apps in the bottom toolbar](docs/screenshots/desktop.png) -->

## Run with Docker

The official image targets x86-64 Linux (`linux/amd64`). It is based on Ubuntu 24.04 and includes WebKitGTK, Google Chrome, GStreamer, and PulseAudio by default.

Create `ivnc.toml` in an empty directory. Enter a private password between the empty quotes before exposing the server. If you sign in with the public default `mypasswd`, you must change it before opening the desktop.

```toml
[http]
basic_auth_password = ""
```

Start the container from that directory. The `ivnc-data` volume holds app settings and browser data. The `miao-data` volume holds data for the Miao proxy.

```bash
chmod 600 ivnc.toml
docker run -d --name ivnc \
  -p 8008:8008 \
  --mount "type=bind,source=$PWD/ivnc.toml,target=/etc/ivnc.toml,readonly" \
  -v ivnc-data:/root/.ivnc \
  -v miao-data:/root/.miao \
  ghcr.io/xiechengqi/ivnc:latest
```

1. Open `http://<server-ip>:8008/` in your browser and sign in with the password you just set. [Authentication and sessions](docs/AUTHENTICATION.md)
2. Select **Chrome** under **Open an app** on the desktop to start browsing.
3. Use the bottom tabs to switch apps. Drag tabs to reorder them.

Choose **Add an app** on the desktop to install and open an app from the [app market](docs/APP_MARKET.md) with its AI skills. **Settings → Apps → Add App** installs the app and leaves it stopped.

To enter your own URL or command, choose **Advanced: Custom app**. Pick an installed program under **Application**, review the suggested name and command, then click **Add** and launch it from the desktop. Editing the command keeps the program selected until you save. Reopening it shows **Custom command**. Find environment variables, remote access and advanced launch options under **More settings**.

<!-- ![The Apps page in Settings with the start and log controls for Chrome](docs/screenshots/apps.png) -->

## Watch several apps at once

To keep two chat accounts in view, for example, add **Chrome** from the market. Reopen the market, select the **Chrome** tile and choose **Add another**. Each instance has its own profile, so you can sign in to different accounts, install separate extensions, and set a proxy for each one. [Chrome app settings](docs/CHROME_APPS.md) · [Selective data cleanup](docs/CLEAR_DATA.md)

Click the four-square icon in the bottom toolbar, select **2–4 running apps**, and choose **Open group**. Each tile shows a live, muted preview. Click a tile to interact with that app, then click the four-square icon to return to the group. On narrow screens, the first app gets the larger preview and the others appear as live thumbnails. [Multi-app view and toolbar](docs/TOOLBAR.md#多应用视图)

<!-- ![Four live app previews displayed together in one browser page](docs/screenshots/multi-app-view.png) -->

## Everyday tasks

| Task | How it works |
| --- | --- |
| Open a website as a desktop app | Choose **Advanced: Custom app** and paste an HTTP or HTTPS URL into **Launch command or URL**. The form switches to **Web app**. Save and start it to open a standalone WebKitGTK window. New-tab links open in the same view. Use Back on the toolbar to return. Chrome is optional. [Web apps](docs/WEB_APPS.md) |
| Use a web app | Go back, forward or reload from the toolbar. In **Browser settings**, change the icon, proxy or User-Agent, limit navigation, block common ads or add site-specific CSS and JavaScript. Confirmed downloads go to the app’s `Downloads` folder on the server. |
| Run an Electron app | Choose **Advanced: Custom app** and enter its executable name or path. iVnc adds the Wayland launch flags for Electron apps it recognizes. The app must support native Wayland. [Electron support](docs/ELECTRON.md) |
| Open an app from another server | Enable remote access for the app on its source iVnc instance. Use the connection URL and app password to add it to your instance, then start the connection to open it from the same toolbar. [Remote apps](docs/REMOTE_APPS.md) |
| Fit different screens | Choose **Fit to this screen** in the prompt or **Settings → Connection → Desktop resolution**. Your browser remembers the preference separately for the main desktop and each local app. After you fit a phone, opening the app on a computer restores its own size. **Apply to selected desktop** and **Restore default** save the base for everyone. **Fit window** and **Fill window** change only local playback. [Display sizing](docs/DISPLAY_ADAPTATION.md) |
| Use your local input method | On a computer, enable the IME control to type Chinese with your local input method. On a phone or tablet, tap the toolbar’s keyboard button to bring up the on-screen keyboard. [Chinese input](docs/IME_INPUT.md) · [Mobile input](docs/MOBILE_INPUT.md) |
| Copy text or images | Copy and paste text between your device and the app. A trusted HTTPS connection lets you copy images directly when the browser grants permission. Over LAN HTTP, use the browser’s **Copy image** action on the preview. [Clipboard](docs/CLIPBOARD.md) |
| Upload a file | Use the toolbar to send files to the active app. Individual app views save them in the app’s `Downloads` folder. Uploads resume automatically if you reconnect within 10 minutes. Click × to cancel the current file. Files over 512 MiB must leave at least 1 GiB free. [App file transfers](docs/REMOTE_APPS.md#多个连接) |
| Download a file | When an app finishes saving a file, choose **Save to this computer** or open recent files beside Upload. Your browser handles progress, pause and resume. [Download access](docs/REMOTE_APPS.md#文件下载) |
| Use your microphone and camera | Enable each device separately. A persistent indicator shows the receiver and offers a stop button. Capture can follow explicit local app switches. Preview, remote target changes, hidden pages and revocation stop sharing. [Media uplink](docs/MEDIA_UPLINK.md) |
| Let a model operate an app | Enter an endpoint for a model that can read pictures in **Settings → AI operation**, click the AI button in the toolbar and describe the task. The model works from the live picture of the current app. Click or press a key to take over. [AI operation](docs/AI_OPERATION.md) |
| Use it from WeChat or Telegram | Open `/ai`, choose **Use in a chat app** on the left and link your account. Then send a message and the AI operates the apps here; results and pictures come back to the chat. WeChat is a trial. [Usage](docs/AI_OPERATION.md#在微信或-telegram-里使用) (Chinese) |
| Open a shell | **Terminal** in the toolbar opens a shell in the environment running iVnc. Move, resize, or pin the window and select text to copy it. [Web terminal](docs/TERMINAL.md) |

## Deployment and development

Most of the linked guides are in Chinese.

- The web UI, WebSocket signaling, and WebRTC media (ICE-TCP) share **port 8008/TCP**. Port forwarding must pass raw TCP traffic to iVnc. Append `--tls` after the image name to enable HTTPS. [Deployment](docs/DEPLOYMENT.md) · [Certificates](docs/REMOTE_APPS.md#部署与证书)
- **Miao’s global and per-process proxy modes** also need `--device /dev/net/tun` and `--cap-add NET_ADMIN`. The repository’s Docker launcher supplies both. [Docker launcher](docker-run.sh) · [Miao configuration](docs/MIAO.md)
- The **camera** requires a preconfigured v4l2loopback device and device mapping in containers. In the default isolated mode, an app reserves a node when sharing starts and releases it after sharing stops and its last reader closes. Camera input is disabled on the desktop or without private mount permissions. Enable `trusted_shared` only if all readers are trusted. Microphone input uses `ivnc_input` independently of audio playback. Browsers require trusted HTTPS or localhost. [Media uplink](docs/MEDIA_UPLINK.md)

### Run the Linux binary

[Download `ivnc-linux-amd64`](https://github.com/Xiechengqi/iVnc/releases/latest) and put it alongside the `ivnc.toml` file you created above. The release targets **x86_64 Linux with glibc 2.34 or later**. An arm64 host cannot execute this file natively. The kernel returns `Exec format error` before the startup check can run.

```bash
chmod +x ivnc-linux-amd64
./ivnc-linux-amd64 -c ./ivnc.toml
```

Start iVnc directly. If libraries are missing or no encoder supports the selected video format, copy the full installation command it prints, then start iVnc again. To check shared libraries alone, run `./ivnc-linux-amd64 --version`. The table shows how each command begins. iVnc supplies the package list and adds `sudo` for non-root users.

| Supported system | Command prefix |
| --- | --- |
| Ubuntu 22.04+, Debian 12+ | `apt-get update && apt-get install -y …` |
| Fedora | `dnf install -y …` |
| RHEL 9+ (example for 9) | `dnf install -y https://dl.fedoraproject.org/pub/epel/epel-release-latest-9.noarch.rpm && dnf install -y …` |
| Rocky / AlmaLinux / CentOS Stream 9+ | `dnf install -y epel-release && dnf install -y …` |
| Arch Linux | `pacman -Syu --needed …` |
| openSUSE Leap 15.6+ (including 16) / Tumbleweed | `zypper install -y …` |

H.264 video must use Constrained Baseline. iVnc also supports older `openh264enc` plugins that label this stream `baseline`, including the version shipped for Rocky Linux 9.

On openSUSE, iVnc selects the packages for your release. On all distributions, it skips the `pulseaudio` package when it finds `/usr/bin/pipewire-pulse`. Without the `pulseaudio` executable, independent apps still open but have no sound or microphone input.

On x86_64 hosts with musl or older glibc, [run with Docker](#run-with-docker). On an unknown distribution, iVnc lists the components you need. Install desktop apps separately. [Dependencies and startup checks](docs/DEPLOYMENT.md#依赖安装)

Custom [web apps](docs/WEB_APPS.md) use WebKitGTK 4.1 by default and work without Chrome. On an existing iVnc host, run `sudo apt install libwebkit2gtk-4.1-0` to install just the web engine. To build an image without Chrome, run `docker build --build-arg INSTALL_CHROME=0 -t ivnc-webkit .`. WebKitGTK needs user namespaces for its sandbox. Some Docker defaults block them even when the library is installed. See the [deployment guide](docs/DEPLOYMENT.md).

Microphone and camera input stay disabled for WebKitGTK apps because the permission request does not reliably identify the requesting frame.

The GStreamer base and good plugins decode microphone audio (Opus) and camera video (VP8). The bad plugins include the H.264 fallback decoder. To use the **camera** on Ubuntu or Debian, install and load the v4l2loopback kernel module to create a virtual device.

```bash
sudo apt-get install -y v4l2loopback-dkms v4l2loopback-utils
sudo modprobe v4l2loopback video_nr=10 card_label="iVnc Camera" exclusive_caps=1
```

Only camera injection requires this module. [Media uplink](docs/MEDIA_UPLINK.md)

App data lives in the service user’s `$HOME/.ivnc` by default. Set `IVNC_HOME` to use a different directory. The repository includes a systemd unit for running iVnc as a regular user. [Non-root deployment](docs/NONROOT.md)

### Build from source

Release builds use Rust 1.88 and Node.js 20. Install the Linux build dependencies, then run these commands from the repository root. Cargo embeds the built web client and the paired Miao binary in `target/release/ivnc`. It downloads Miao by default or accepts a local binary via `IVNC_MIAO_BIN`. [Build dependencies](docs/DEPLOYMENT.md#编译依赖) · [Building with Miao](docs/MIAO.md)

```bash
npm --prefix web/ivnc ci
npm --prefix web/ivnc run build
cargo build --locked --release --features tls --bin ivnc
```

GStreamer encodes video with H.264 by default and also supports VP8, VP9, and AV1. Available encoders and hardware acceleration depend on the host’s plugins and drivers. str0m handles WebRTC transport. The service exposes a health check at `/health` and Prometheus metrics at `/metrics`. [Example configuration](config.example.toml) · [Architecture](docs/DESIGN.md) · [Protocol and API](docs/PROTOCOL.md) · [Local testing](docs/CI.md)
