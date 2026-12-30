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
| Fit different screens | If text is too small, go to **Settings → Connection → Desktop resolution** and choose **Fit to this screen** or set **Interface scale** to 100–300%. Each local desktop app has its own settings, even with sharing off. The picker defaults to the local app in view or to the main desktop. Changes affect all viewers of the selected desktop and can be undone. **Fit window** and **Fill window** apply only to this browser. [Display sizing](docs/DISPLAY_ADAPTATION.md) |
| Use your local input method | On a computer, enable the IME control to type Chinese with your local input method. On a phone or tablet, tap the toolbar’s keyboard button to bring up the on-screen keyboard. [Chinese input](docs/IME_INPUT.md) · [Mobile input](docs/MOBILE_INPUT.md) |
| Copy text or images | Copy and paste text between your device and the app. A trusted HTTPS connection lets you copy images directly when the browser grants permission. Over LAN HTTP, use the browser’s **Copy image** action on the preview. [Clipboard](docs/CLIPBOARD.md) |
| Upload a file | Use the toolbar to send files to the active app. Individual app views save them in the app’s `Downloads` folder. Uploads resume automatically if you reconnect within 10 minutes. Click × to cancel the current file. Files over 512 MiB must leave at least 1 GiB free. [App file transfers](docs/REMOTE_APPS.md#多个连接) |
| Download a file | When an app finishes saving a file, choose **Save to this computer** or open recent files beside Upload. Your browser handles progress, pause and resume. [Download access](docs/REMOTE_APPS.md#文件下载) |
| Use your microphone and camera | Enable each device separately. A persistent indicator shows the receiver and offers a stop button. Capture can follow explicit local app switches. Preview, remote target changes, hidden pages and revocation stop sharing. [Media uplink](docs/MEDIA_UPLINK.md) |
| Let a model operate an app | Enter an endpoint for a model that can read pictures in **Settings → AI operation**, click the AI button in the toolbar and describe the task. The model works from the live picture of the current app. Click or press a key to take over. [AI operation](docs/AI_OPERATION.md) |
| Open a shell | **Terminal** in the toolbar opens a shell in the environment running iVnc. Move, resize, or pin the window and select text to copy it. [Web terminal](docs/TERMINAL.md) |

## Deployment and development

Most of the linked guides are in Chinese.

- The web UI, WebSocket signaling, and WebRTC media (ICE-TCP) share **port 8008/TCP**. Port forwarding must pass raw TCP traffic to iVnc. Append `--tls` after the image name to enable HTTPS. [Deployment](docs/DEPLOYMENT.md) · [Certificates](docs/REMOTE_APPS.md#部署与证书)
- **Miao’s global and per-process proxy modes** also need `--device /dev/net/tun` and `--cap-add NET_ADMIN`. The repository’s Docker launcher supplies both. [Docker launcher](docker-run.sh) · [Miao configuration](docs/MIAO.md)
- The **camera** requires a preconfigured v4l2loopback device and device mapping in containers. In the default isolated mode, an app reserves a node when sharing starts and releases it after sharing stops and its last reader closes. Camera input is disabled on the desktop or without private mount permissions. Enable `trusted_shared` only if all readers are trusted. Microphone input uses `ivnc_input` independently of audio playback. Browsers require trusted HTTPS or localhost. [Media uplink](docs/MEDIA_UPLINK.md)

### Run the Linux binary

Download `ivnc-linux-amd64` from Releases and install the desktop apps you want to use on the host. On Ubuntu or Debian, run the following command to install the runtime dependencies.

```bash
sudo apt-get install -y \
    openssh-client \
    libgstreamer1.0-0 libgstreamer-plugins-base1.0-0 \
    libpixman-1-0 libxkbcommon0 \
    libwebkit2gtk-4.1-0 \
    gstreamer1.0-tools gstreamer1.0-plugins-base \
    gstreamer1.0-plugins-good gstreamer1.0-plugins-bad \
    gstreamer1.0-plugins-ugly gstreamer1.0-x \
    libpulse0 libopus0 pulseaudio pulseaudio-utils
```

Custom [web apps](docs/WEB_APPS.md) use WebKitGTK 4.1 by default and work without Chrome. On an existing iVnc host, run `sudo apt install libwebkit2gtk-4.1-0` to install just the web engine. To build an image without Chrome, run `docker build --build-arg INSTALL_CHROME=0 -t ivnc-webkit .`. WebKitGTK needs user namespaces for its sandbox. Some Docker defaults block them even when the library is installed. See the [deployment guide](docs/DEPLOYMENT.md).

Microphone and camera input stay disabled for WebKitGTK apps because the permission request does not reliably identify the requesting frame.

The `plugins-good/base` packages cover both microphone (Opus) and camera (VP8) uplink decoding; `plugins-bad` adds the camera’s H.264 fallback decoder. The microphone needs nothing else. The **camera** additionally relies on the v4l2loopback kernel module to create the virtual device:

```bash
sudo apt-get install -y v4l2loopback-dkms v4l2loopback-utils
sudo modprobe v4l2loopback video_nr=10 card_label="iVnc Camera" exclusive_caps=1
```

Without the module everything else still works; only camera injection stays disabled. Put the binary alongside the `ivnc.toml` you created above, then start it. [Releases](https://github.com/Xiechengqi/iVnc/releases/latest) · [Linux dependencies](docs/DEPLOYMENT.md#依赖安装) · [Media uplink](docs/MEDIA_UPLINK.md)

```bash
chmod +x ivnc-linux-amd64
./ivnc-linux-amd64 -c ./ivnc.toml
```

App data lives in the service user’s `$HOME/.ivnc` by default. Set `IVNC_HOME` to use a different directory. The repository includes a systemd unit for running iVnc as a regular user. [Non-root deployment](docs/NONROOT.md)

### Build from source

Release builds use Rust 1.88 and Node.js 20. Install the Linux build dependencies, then run these commands from the repository root. Cargo embeds the built web client and the paired Miao binary in `target/release/ivnc`. It downloads Miao by default or accepts a local binary via `IVNC_MIAO_BIN`. [Build dependencies](docs/DEPLOYMENT.md#编译依赖) · [Building with Miao](docs/MIAO.md)

```bash
npm --prefix web/ivnc ci
npm --prefix web/ivnc run build
cargo build --locked --release --features tls --bin ivnc
```

GStreamer encodes video with H.264 by default and also supports VP8, VP9, and AV1. Available encoders and hardware acceleration depend on the host’s plugins and drivers. str0m handles WebRTC transport. The service exposes a health check at `/health` and Prometheus metrics at `/metrics`. [Example configuration](config.example.toml) · [Architecture](docs/DESIGN.md) · [Protocol and API](docs/PROTOCOL.md) · [Local testing](docs/CI.md)
