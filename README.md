# iVnc

**简体中文** · [English](README.en.md)

iVnc 让你从电脑、平板或手机的浏览器里操作 Linux 服务器上的图形应用。它用 Rust 和 Smithay 在服务器上创建无头 Wayland 桌面，通过 WebRTC 传输画面、声音和输入。你可以单独使用一个 Chrome 窗口，也可以在同一页看几个应用的实时画面。

<!-- ![浏览器中的 iVnc 桌面，底部工具栏显示正在运行的应用](docs/screenshots/desktop.png) -->

## 用 Docker 启动

官方镜像面向 Linux x86-64（`linux/amd64`），基于 Ubuntu 24.04，默认构建包含 WebKitGTK、Google Chrome、GStreamer 和 PulseAudio。

在空目录里创建 `ivnc.toml`。在空引号里填入自己的登录密码。请在对外开放前设置好密码。使用公开的默认密码 `mypasswd` 登录后，必须先改密才能进入桌面。

```toml
[http]
basic_auth_password = ""
```

在同一目录下启动容器。应用配置和浏览器数据保存在 `ivnc-data` 卷中，Miao 代理数据保存在 `miao-data` 卷中。

```bash
chmod 600 ivnc.toml
docker run -d --name ivnc \
  -p 8008:8008 \
  --mount "type=bind,source=$PWD/ivnc.toml,target=/etc/ivnc.toml,readonly" \
  -v ivnc-data:/root/.ivnc \
  -v miao-data:/root/.miao \
  ghcr.io/xiechengqi/ivnc:latest
```

1. 在浏览器打开 `http://<服务器IP>:8008/`，使用刚才设置的密码登录。[登录与会话](docs/AUTHENTICATION.md)
2. 在桌面的 **打开应用** 中点 **Chrome**，启动后即可浏览。
3. 点底部标签切换应用，左右拖动标签调整顺序。

在桌面点 **添加应用**，从[应用市场](docs/APP_MARKET.md)添加并打开应用，随附的 AI 技能会一起安装。从 **设置 → 应用 → 添加应用** 进入时只添加，不自动启动。

要自行填写网址或命令，点 **高级：自定义添加**。从 **应用** 列表选择主机上已安装的程序，确认自动填入的名称和启动命令后点 **添加**，再从桌面启动。修改命令时列表保留所选程序，保存后再编辑会显示 **自定义命令**。环境变量、远程访问和高级启动设置在 **更多设置** 中。

<!-- ![设置中的应用列表，显示 Chrome 的启动和日志入口](docs/screenshots/apps.png) -->

## 同时查看多个应用

例如，要同时看两个账号的聊天页面，可以在应用市场添加 **Chrome**。再次打开市场，点 **Chrome** 图块，选择 **再添加一个**。每个实例有独立的用户数据目录，可以分别登录账号、安装扩展和配置代理。[Chrome 应用配置](docs/CHROME_APPS.md) · [按类型清理浏览器数据](docs/CLEAR_DATA.md)

点击底部工具栏的四格图标，选择 **2–4 个正在运行的应用**，然后点 **打开合看**。各格持续播放静音预览，点击一格即可进入该应用操作，再点四格图标即可回到原来的组合。窄屏会把第一格放大，其余应用显示为实时缩略图。[多应用视图与工具栏](docs/TOOLBAR.md#多应用视图)

<!-- ![四个应用的实时画面在同一个浏览器页面中并排显示](docs/screenshots/multi-app-view.png) -->

## 常用操作

| 场景 | 操作 |
| --- | --- |
| 把网页作为桌面应用打开 | 选择 **高级：自定义添加**，在“启动命令或网址”粘贴完整的 HTTP 或 HTTPS 网址，弹窗会自动切换到“网页应用”。保存并启动后，网页默认在独立的 WebKitGTK 窗口中打开，无需安装 Chrome。新标签页链接在当前页打开，可用工具栏后退。[网页应用](docs/WEB_APPS.md) |
| 运行 Electron 应用 | 选择 **高级：自定义添加**，填入程序名或路径。iVnc 会为识别出的 Electron 应用补齐所需的 Wayland 参数。应用本身需要支持原生 Wayland。[Electron 支持](docs/ELECTRON.md) |
| 操作网页应用 | 在底部工具栏后退、前进或刷新。打开“浏览器设置”可换图标、设代理和 User-Agent、限制跳转、过滤广告或添加站点样式与脚本。下载经确认后保存到服务器上该应用的 `Downloads`。 |
| 使用另一台服务器的应用 | 在来源 iVnc 实例上开启该应用的远程访问，再用连接地址和应用密码将它添加到本实例。启动连接后，就能从同一工具栏打开它。[远程应用](docs/REMOTE_APPS.md) |
| 适配不同屏幕 | 在画面提示或“设置 → 连接质量 → 桌面分辨率”点击“适配此屏幕”。浏览器分别记住主桌面和各本机应用的适配偏好。手机适配后，电脑打开时会恢复自己的大小。“应用到所选桌面”和“恢复默认”保存所有设备共用的基础设置。工具栏的“适应窗口”和“铺满窗口”只改变本地显示。[显示适配](docs/DISPLAY_ADAPTATION.md) |
| 使用本机输入法 | 在电脑上开启“中文输入”即可用本机输入法打字。在手机和平板上，点工具栏的键盘按钮唤起系统键盘。[中文输入](docs/IME_INPUT.md) · [移动输入](docs/MOBILE_INPUT.md) |
| 复制文字或图片 | 文本可在本机与应用之间复制粘贴。通过浏览器信任的 HTTPS 访问时，授权后可把图片直接复制到本机。通过局域网 HTTP 访问时，可在预览上使用浏览器的“复制图片”。[剪贴板](docs/CLIPBOARD.md) |
| 上传文件 | 用工具栏将文件发送给当前应用。独立应用将文件保存在自己的 `Downloads` 目录。断线后 10 分钟内重连可自动续传，点 × 可取消当前文件。超过 512 MiB 的文件上传后需至少留出 1 GiB 空间。[应用文件传输](docs/REMOTE_APPS.md#多个连接) |
| 下载文件 | 应用保存文件后，点提示中的「下载到本机」，也可用上传旁的下载按钮查看最近文件。浏览器负责进度、暂停和续传。[下载范围和权限](docs/REMOTE_APPS.md#文件下载) |
| 使用本机麦克风和摄像头 | 点击工具栏按钮独立授权，顶部显示接收者和设备写入状态。手动切换本机应用时可跟随。合看、跨远程目标、撤权和隐藏页面时停止。[媒体上行](docs/MEDIA_UPLINK.md) |
| 让 AI 操作应用 | 在 **设置 → AI 操作** 中填写一个能看图的模型接口，再点工具栏的 AI 按钮，用一句话说明要做的事。模型看着当前应用的画面操作，你点一下或按键即可接管。[AI 操作](docs/AI_OPERATION.md) |
| 在微信或 Telegram 里使用 | 在 `/ai` 左侧点“在聊天软件里使用”并绑定账号，之后在聊天里发一句话就能让 AI 操作这里的应用，结果和图片发回聊天。微信为试用。[用法](docs/AI_OPERATION.md#在微信或-telegram-里使用) |
| 打开 Shell | 工具栏的“终端”连接到 iVnc 运行环境中的 Shell。窗口可以移动、缩放或置顶，选中文本即可触发复制。[Web 终端](docs/TERMINAL.md) |

## 部署与开发

- 网页、WebSocket 信令和 WebRTC 媒体（ICE-TCP）共用 **8008/TCP**。设置端口转发时，原始 TCP 流量也要能到达 iVnc。在镜像名后加 `--tls` 可启用 HTTPS。[端口与部署](docs/DEPLOYMENT.md) · [证书配置](docs/REMOTE_APPS.md#部署与证书)
- 使用 **Miao 全局或进程代理**时，容器还需要 `--device /dev/net/tun` 和 `--cap-add NET_ADMIN`。仓库里的 Docker 启动脚本已包含这两项。[启动脚本](docker-run.sh) · [Miao 配置](docs/MIAO.md)
- **摄像头**需要预先配置 v4l2loopback，容器还需映射设备。默认隔离模式下，独立应用开启共享时才独占节点，停止且应用关闭读取后归还。主桌面或缺少私有挂载权限时停用摄像头。仅可信环境可显式选用共享读取模式。麦克风使用普通输入 `ivnc_input`，可在关闭下行音频时使用。浏览器需要受信任的 HTTPS 或 localhost。[媒体上行](docs/MEDIA_UPLINK.md)

### 直接运行 Linux 二进制

[下载 `ivnc-linux-amd64`](https://github.com/Xiechengqi/iVnc/releases/latest)，把它和上面的 `ivnc.toml` 放在同一目录。发布版面向 **x86_64 Linux，glibc 2.34 及以上**。arm64 主机无法原生执行这个文件，系统会在启动检查前报 `Exec format error`。

```bash
chmod +x ivnc-linux-amd64
./ivnc-linux-amd64 -c ./ivnc.toml
```

可以直接启动。缺少运行库或没有兼容所选视频格式的编码器时，按提示复制整行安装命令，装好后再运行一次。只想检查共享库时可用 `./ivnc-linux-amd64 --version`。下表列出命令开头，程序会补全包名，并为普通用户加上 `sudo`。

| 支持的系统 | 安装命令开头 |
| --- | --- |
| Ubuntu 22.04+、Debian 12+ | `apt-get update && apt-get install -y …` |
| Fedora | `dnf install -y …` |
| RHEL 9+（以 9 为例） | `dnf install -y https://dl.fedoraproject.org/pub/epel/epel-release-latest-9.noarch.rpm && dnf install -y …` |
| Rocky / AlmaLinux / CentOS Stream 9+ | `dnf install -y epel-release && dnf install -y …` |
| Arch Linux | `pacman -Syu --needed …` |
| openSUSE Leap 15.6+（含 16）/ Tumbleweed | `zypper install -y …` |

H.264 视频流必须符合 Constrained Baseline 规范。iVnc 也支持将这种视频流标为 `baseline` 的旧版 `openh264enc`，包括 Rocky Linux 9 上的版本。

iVnc 会按 openSUSE 版本选择软件包。检测到 `/usr/bin/pipewire-pulse` 时，安装命令会省略 `pulseaudio` 包，以保留现有的 PipeWire 服务。缺少 `pulseaudio` 程序时，独立应用仍可启动，但没有声音，也无法使用麦克风。

使用 musl 或旧版 glibc 的 x86_64 主机可[用 Docker 启动](#用-docker-启动)。无法识别发行版时，iVnc 会列出需要的组件。桌面应用按需另装。[依赖与启动检查](docs/DEPLOYMENT.md#依赖安装)

自定义添加的[网页应用](docs/WEB_APPS.md)默认使用 WebKitGTK 4.1，无需安装 Chrome。已有 iVnc 环境可单独运行 `sudo apt install libwebkit2gtk-4.1-0` 补装该运行库。自建镜像可用 `docker build --build-arg INSTALL_CHROME=0 -t ivnc-webkit .`。请确认主机和容器允许 WebKitGTK 建立网页沙箱，部分 Docker 默认策略会阻止它，详见[部署说明](docs/DEPLOYMENT.md)。WebKitGTK 应用目前无法可靠识别请求设备的网页框架，麦克风和摄像头上行保持关闭。

GStreamer 的 `plugins-base` 和 `plugins-good` 提供麦克风（Opus）与摄像头（VP8）上行解码，`plugins-bad` 提供摄像头的 H.264 回退解码。在 Ubuntu 或 Debian 上使用**摄像头**时，还需安装并加载 v4l2loopback 内核模块来创建虚拟设备。

```bash
sudo apt-get install -y v4l2loopback-dkms v4l2loopback-utils
sudo modprobe v4l2loopback video_nr=10 card_label="iVnc Camera" exclusive_caps=1
```

不装模块时仅摄像头注入停用。[媒体上行](docs/MEDIA_UPLINK.md)

应用数据默认保存在运行用户的 `$HOME/.ivnc`，可用 `IVNC_HOME` 指定其他目录。使用普通用户和 systemd 部署时，仓库提供了对应的服务单元。[普通用户部署](docs/NONROOT.md)

### 从源码构建

发布构建使用 Rust 1.88 和 Node.js 20。安装 Linux 编译依赖后，在仓库根目录执行以下命令。前端产物和配套的 Miao 会嵌入 `target/release/ivnc`。Cargo 默认下载 Miao，也可通过 `IVNC_MIAO_BIN` 指定本地二进制。[编译依赖](docs/DEPLOYMENT.md#编译依赖) · [Miao 构建说明](docs/MIAO.md)

```bash
npm --prefix web/ivnc ci
npm --prefix web/ivnc run build
cargo build --locked --release --features tls --bin ivnc
```

GStreamer 默认以 H.264 编码，也支持 VP8、VP9 和 AV1。可用编码器及硬件加速取决于主机插件与驱动。str0m 负责 WebRTC 传输。服务通过 `/health` 提供健康检查，通过 `/metrics` 提供 Prometheus 指标。[完整配置示例](config.example.toml) · [系统设计](docs/DESIGN.md) · [协议与 API](docs/PROTOCOL.md) · [本地验证](docs/CI.md)
