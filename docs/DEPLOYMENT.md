# Deployment Guide

本文档描述如何在 Linux 主机上部署 iVnc。

## 系统要求

- Linux（内置 Smithay Wayland 合成器，无需外部 X11/Wayland）
- 从源码编译需要 Rust、Node.js 和 npm。发布构建使用 Rust 1.88 和 Node.js 20。
- GStreamer 1.0+
- PulseAudio 或 PipeWire（音频捕获）
- 硬件编码器驱动（可选）

桌面应用是 Wayland 客户端，在独立运行环境中运行。缺少 `pulseaudio` 程序时，独立应用仍可启动，但没有声音，也无法使用麦克风。每个应用的私有 PulseAudio 进程会为麦克风上行预建 `ivnc_mic` 虚拟声卡和普通输入 `ivnc_input`。上行使用 GStreamer 1.18+ 和 coreutils 的 `timeout`，可独立于下行启用。
**摄像头**上行依赖 v4l2loopback 内核模块：

```bash
sudo modprobe v4l2loopback video_nr=10 card_label="iVnc Camera" exclusive_caps=1
```

仅自动发现标签为 `iVnc Camera` 的虚拟节点。可在启动前指定 `IVNC_CAMERA_DEVICE=/dev/video10` 或逗号分隔的 `IVNC_CAMERA_DEVICES`。服务端不加载内核模块。增减节点或更改映射后需重启来源端 iVnc。

默认 `[uplink].camera="isolated"` 需要私有挂载命名空间，主桌面停用摄像头。独立应用在开启共享时申请一个节点。停止后仍有应用读取时保留该节点，最后一个读取者关闭后自动归还。按同时写入和仍在读取的应用数规划节点数量。Docker 需要显式设备映射及隔离权限，默认容器通常不具备挂载权限。`docker-run.sh` 同步传递设备选择，不会自动提升权限。只有信任所有设备读取者时才可在配置文件中选 `trusted_shared`。

在使用 systemd 的主机上，如需开机创建两个节点，先确认编号空闲且没有冲突的模块配置，再分别写入以下两份文件。模块已加载时，修改参数会在下次加载时生效。请勿卸载仍有应用使用的驱动。

```conf
# /etc/modprobe.d/ivnc-camera.conf
options v4l2loopback devices=2 video_nr=10,11 card_label="iVnc Camera,iVnc Camera" exclusive_caps=1,1

# /etc/modules-load.d/ivnc-camera.conf
v4l2loopback
```

开启 Secure Boot 的主机需要使用受信任的签名模块。部分发行版随内核提供驱动，也可安装
`v4l2loopback-dkms`，由 DKMS 在内核升级后自动重建。完整链路与浏览器要求见 [媒体上行](MEDIA_UPLINK.md)。

## 浏览器设备权限

浏览器仅在安全上下文（HTTPS 或 localhost）中提供 `navigator.mediaDevices`。
局域网 HTTP 地址会使两个按钮均不可用。用内网 IP 访问 HTTPS 时，服务证书的 SAN
须包含该 IP，访问设备须信任签发者。`IVNC_TLS_NAMES` 只在首次自动生成证书时
追加 DNS 名或 IP。已有证书需显式更换。iVnc 会在新 TLS 握手时定期检查文件变化，自动加载匹配的证书和私钥。
首次开启采集时浏览器请求权限，拒绝后服务端不会
收到任何媒体。嵌入其他页面时，上层页面的 `Permissions-Policy` 需要包含
`microphone` 和 `camera`。iVnc 内部由顶层页面申请权限，应用 iframe 禁用本地采集。

## 浏览器剪贴板

推荐通过浏览器认可的 HTTPS 连接访问。普通 HTTP 域名或 IP 页面通常不提供
`navigator.clipboard.writeText()`；可信 localhost 是例外。这个限制影响远端复制到本机，
用户原生粘贴到 iVnc 使用另一条路径，因此可以出现“粘贴正常、自动复制受限”。

自动写入受限时，iVnc 提供“复制到本机”点击重试及“手动复制”文本面板。
HTTP 页面可在面板中使用 Ctrl/Cmd+C 或右键菜单完成原生复制。修改网站权限不能让
非安全上下文获得异步 Clipboard API；浏览器要求用户手势时，可使用点击重试。

嵌入其他页面时，检查上层页面及反向代理的 `Permissions-Policy`，以及 iframe 的
`allow` 属性。iVnc 自带的应用 iframe 已声明 `clipboard-read; clipboard-write`，
但 iframe 声明不能扩大上层页面禁止的权限。按实际嵌入来源委派写入权限；复制功能
自身不需要额外授予剪贴板读取权限。浏览器不支持权限查询时，客户端会保留未知状态，
不会把查询失败认定为用户拒绝。

复制状态、焦点和兼容边界见 [剪贴板与粘贴事务](CLIPBOARD.md)。

## 依赖安装

### 发布版启动检查

`ivnc-linux-amd64` 支持 x86_64 Linux，要求 glibc 2.34 或更高版本。支持 Ubuntu 22.04+、Debian 12+、Fedora、RHEL / Rocky / AlmaLinux 9+、Arch Linux、openSUSE Leap 15.6+（含 16）和 Tumbleweed。arm64 主机无法原生执行此文件，内核会直接返回 `Exec format error`。发布镜像也是 `linux/amd64`。

下载后执行 `chmod +x ivnc-linux-amd64`，再运行 `./ivnc-linux-amd64 --version`，无需启动服务即可检查共享库。正常启动还会读取配置，检查视频转换、缩放、RTP 打包和所选编码器。H.264 可以使用 x264、OpenH264 或支持的硬件编码器。输出的视频流必须符合 Constrained Baseline 规范。网页应用和摄像头的可选依赖见下文。

- 缺少运行库时，iVnc 在标准错误中列出缺少的库，给出一行[适合当前系统的安装命令](../README.md#直接运行-linux-二进制)，然后以状态码 1 退出。复制整行执行，完成后重新运行 iVnc。命令覆盖运行库、GStreamer 插件、音频和 D-Bus 组件。普通用户的命令包含 `sudo`。
- 衍生发行版按 `/etc/os-release` 中的 `ID_LIKE` 选择包管理器，兼容性看实际的 glibc 版本。无法识别时只列出组件。musl 或 glibc 过旧的 x86_64 系统可以按[容器说明](../README.md#用-docker-启动)准备带登录密码的 `ivnc.toml` 再使用 Docker。
- 诊断语言取 `LC_ALL`、`LC_MESSAGES`、`LANG` 中第一个非空值。以 `zh` 开头时使用中文，其余情况使用英文。

Fedora 和企业版 Linux 使用 `gstreamer1-plugin-openh264`。Rocky、AlmaLinux 和 CentOS 先安装 `epel-release`。RHEL 使用与系统主版本对应的 [EPEL 官方 RPM](https://docs.fedoraproject.org/en-US/epel/getting-started/)。无法从 `VERSION_ID` 读取主版本号时，命令会省略这一步，请按官方说明启用 EPEL。

openSUSE 的软件包随版本变化。请使用当前系统给出的整行命令，避免因软件包不存在或冲突而中断安装。

| 系统 | D-Bus | H.264 插件来源 | 可安装 `pulseaudio` |
| --- | --- | --- | --- |
| Leap 15.6 | `dbus-1` | `gstreamer-plugin-openh264` | 是 |
| Leap 16 | `dbus-1-daemon` | `gstreamer-plugins-bad` | 否 |
| Tumbleweed | `dbus-1-daemon` | `gstreamer-plugins-bad` | 是 |

所有发行版只要存在 `/usr/bin/pipewire-pulse`，安装命令就会省略与它冲突的 `pulseaudio` 包。主桌面可以继续使用 PipeWire-Pulse。若需要独立应用的音频，可使用已包含 PulseAudio 的 iVnc 容器。

#### 加载器和排查方法

仅 `x86_64-unknown-linux-gnu` 构建的 `ivnc` 使用内置启动检查。文件仍是动态链接的 ELF，`file` 不再显示解释器路径，`readelf -l` 看不到 `INTERP`。程序入口先映射系统的 `/lib64/ld-linux-x86-64.so.2`，再把控制权交给它。进程 PID、`/proc/self/exe`、参数和标准输入保持不变。可用 `ldd ./ivnc-linux-amd64` 查看库解析结果，用 `gdb -p PID` 附加到运行中的进程。

检查子进程使用系统加载器的 `--list`。部分 glibc 遇到第一个缺失库就退出，此时改用 `ldd` 的跟踪模式收集完整列表。两次合计限时 2 秒。若不能访问 `/proc`、系统策略禁止探测或探测超时，程序继续交给加载器，可能看到原始加载错误。内部工作进程和应用子进程跳过探测。用 `setcap` 授予文件能力后，如果内核设置了 `AT_SECURE`，启动入口也会跳过探测，直接交给系统加载器处理环境变量。升级时仍校验 ELF 头、架构和大小，随后运行 `--version` 和 `--self-test`，失败原因及安装命令合并为一行。

在构建主机上可用 `python3 scripts/startup_check_test.py target/release/ivnc` 验证解析、进程交接和连续 200 次启动。提前准备好脚本中列出的 amd64 镜像后，可手动运行 `scripts/startup_check_smoke.sh target/release/ivnc`。容器测试禁用网络并禁止拉取镜像。

### Ubuntu/Debian

#### 编译依赖

```bash
sudo apt-get update
sudo apt-get install -y \
    build-essential \
    pkg-config \
    cmake \
    curl \
    ca-certificates \
    libx11-dev \
    libxcb1-dev \
    libxkbcommon-dev \
    libssl-dev \
    libgstreamer1.0-dev \
    libgstreamer-plugins-base1.0-dev \
    libpulse-dev \
    libopus-dev \
    libwayland-dev \
    libpixman-1-dev \
    libinput-dev \
    libudev-dev \
    libseat-dev
```

#### 基本运行环境

也可在 Ubuntu / Debian 上预先安装运行库和插件。

```bash
sudo apt-get update && sudo apt-get install -y --no-install-recommends libgstreamer1.0-0 libgstreamer-plugins-base1.0-0 libpixman-1-0 libxkbcommon0 libpulse0 libopus0 gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly pulseaudio-utils dbus
```

独立应用的[音频支持](#音频支持)见下文。需要用 `gst-inspect-1.0` 排查插件时，另装 `gstreamer1.0-tools`。

#### 网页应用

[网页应用](WEB_APPS.md)默认使用 WebKitGTK 4.1，无需安装 Chrome。直接运行 Linux 二进制时，在 iVnc 服务器上安装以下运行库。默认 Docker 镜像已包含该依赖。

```bash
sudo apt install libwebkit2gtk-4.1-0
```

WebKitGTK 使用 Bubblewrap 隔离页面进程。请使用普通用户运行并确认部署环境支持非特权用户命名空间。安装状态只检测库和接口，首次部署还应使用实际网页验证。若提示 `desktop_sandbox_unavailable`，检查该用户及运行环境的 user namespace、AppArmor 和 seccomp 策略。限制创建嵌套命名空间的 Docker 主机可能出现此现象。在无法提供沙箱的环境中，可在支持用户命名空间的宿主机直接运行 iVnc。

#### 音频支持

设备管理使用 `pactl` 和 `timeout`。仅在没有 PipeWire-Pulse 的系统上安装独立应用所需的 `pulseaudio` 程序。

```bash
sudo apt-get install -y pulseaudio-utils coreutils
if [ ! -e /usr/bin/pipewire-pulse ]; then
    sudo apt-get install -y pulseaudio
fi
```

#### 摄像头上行（可选）

摄像头注入依赖 v4l2loopback 内核模块。不安装时其余功能不受影响，仅摄像头停用。

```bash
sudo apt-get install -y v4l2loopback-dkms v4l2loopback-utils
sudo modprobe v4l2loopback video_nr=10 card_label="iVnc Camera" exclusive_caps=1
```

`video_nr=10` 固定设备号便于容器透传与 `IVNC_CAMERA_DEVICE` 引用。`exclusive_caps=1`
让应用在写入开始后枚举到采集端。开启 Secure Boot 的主机需要为模块签名，内核升级后由 DKMS
自动重建。

#### Miao VPS 部署

Miao 在本机调用 OpenSSH 客户端，源码或独立二进制部署也需安装；Docker 配套镜像已包含此依赖。

```bash
sudo apt-get install -y openssh-client
ssh -V
```

#### 硬件加速（可选）

```bash
# Intel VA-API
sudo apt-get install -y gstreamer1.0-vaapi libva-dev intel-media-va-driver-non-free

# NVIDIA NVENC（需要 NVIDIA 驱动）
sudo apt-get install -y gstreamer1.0-plugins-bad
```

### Fedora/RHEL

以下为编译依赖。运行时请按[启动提示](#发布版启动检查)安装对应发行版的插件和音频组件。

```bash
sudo dnf install -y \
    gcc cmake \
    pkg-config \
    libX11-devel \
    libxcb-devel \
    libxkbcommon-devel \
    openssh-clients \
    openssl-devel \
    gstreamer1-devel \
    gstreamer1-plugins-base-devel \
    pulseaudio-libs-devel \
    opus-devel \
    wayland-devel \
    pixman-devel \
    libinput-devel \
    systemd-devel \
    libseat-devel
```

### Arch Linux

```bash
sudo pacman -S --needed \
    base-devel cmake \
    libx11 libxcb xcb-util \
    libxkbcommon openssl \
    openssh \
    gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad \
    libpulse opus \
    wayland pixman libinput
```

## Smithay 依赖

Cargo 按 `Cargo.toml` 中指定的版本获取 Smithay 和 str0m。

## 编译

只检出 iVnc 时，可以构建 Web 客户端，再用 Cargo 构建服务并嵌入 Miao 发布版。[源码构建步骤](../README.md#从源码构建)

如果同时检出了配套 Miao 源码，也可以在 iVnc 仓库根目录运行构建脚本，由它编译前端、Miao 和 iVnc。

```bash
bash build.sh --release --features tls
```

### 带硬件加速

```bash
# Intel VA-API
cargo build --release --features vaapi

# NVIDIA NVENC
cargo build --release --features nvenc

# Intel Quick Sync
cargo build --release --features qsv
```

构建产物位于 `target/release/ivnc`，`build.sh` 会自动复制到项目根目录。

`build.sh` 默认从相邻的 `../miao` 构建配套面板，也可设置 `MIAO_SOURCE_DIR` 或提供 `IVNC_MIAO_BIN`。Docker / CI 下载的 Miao 发布产物必须支持嵌入协议 v2（`--nopasswd`）；发布顺序和端口、持久化说明见 [Miao 后台应用](MIAO.md)。

## 安装

```bash
# 复制二进制
sudo cp target/release/ivnc /usr/local/bin/

# 复制配置文件
sudo cp config.example.toml /etc/ivnc.toml

# 按需编辑配置
sudo vi /etc/ivnc.toml
```

## 配置

编辑 `/etc/ivnc.toml`：

持久化数据默认写在 `$HOME/.ivnc`（可用环境变量 `IVNC_HOME` 覆盖），包括 apps.db、
Chrome profile、代理面板、上传目录等。Wayland/Pulse 运行时仍使用系统 `XDG_RUNTIME_DIR`。
首次启动会从旧路径（`~/.config/ivnc`、`/tmp/ivnc-apps`）自动迁移。

### 基础配置

```toml
[display]
width = 1920
height = 1080
refresh_rate = 60

[http]
host = "0.0.0.0"
port = 8008
basic_auth_enabled = true
# 在开放访问前设置自己的密码，使用公开的默认密码登录后必须改密。
basic_auth_password = "change_me"

[encoding]
target_fps = 30
max_fps = 60
```

### WebRTC 配置

```toml
[webrtc]
enabled = true
tcp_only = true
video_codec = "h264"
video_bitrate = 8000
video_bitrate_max = 16000
video_bitrate_min = 1000
hardware_encoder = "auto"
keyframe_interval = 60
candidate_from_host_header = true
# 公网部署时设置外部地址
# public_candidate = "1.2.3.4:8008"
```

### 音频配置

```toml
[audio]
enabled = true
sample_rate = 48000
channels = 2
bitrate = 128000
```

完整配置示例请参考 `config.example.toml`。

## 启动服务

需要以普通用户运行 iVnc 并保留 Electron 沙箱时，使用 [普通用户部署说明](NONROOT.md) 和配套 systemd 单元。不要在应用命令中用 `su -` 加入 root 会话；`server.user/group` 尚未实现内部降权，非空配置会明确拒绝启动。

### 手动启动（前台）

```bash
# 确保 PulseAudio/PipeWire 可用
export XDG_RUNTIME_DIR=/run/user/$(id -u)

# 启动 PipeWire（如未自动启动）
pipewire &
pipewire-media-session &
pipewire-pulse &

# 启动 iVnc
ivnc -c /etc/ivnc.toml --verbose
```

### Systemd Service

创建 `/etc/systemd/system/ivnc.service`：

```ini
[Unit]
Description=iVnc Wayland Desktop Streaming Server
After=network.target pipewire.service

[Service]
Type=simple
User=root
ExecStart=/usr/local/bin/ivnc -c /etc/ivnc.toml
Restart=on-failure
RestartSec=5
RuntimeDirectory=ivnc-root
RuntimeDirectoryMode=0700
Environment="XDG_RUNTIME_DIR=/run/ivnc-root"

[Install]
WantedBy=multi-user.target
```

`Restart=on-failure` 允许设置中的“关机”操作正常停止服务。已有服务若使用 `Restart=always`，应调整此策略，否则正常退出后也会被 systemd 再次启动。

启用并启动：

```bash
sudo systemctl daemon-reload
sudo systemctl enable ivnc
sudo systemctl start ivnc
```

## Docker 部署

正式镜像以 Ubuntu 24.04 LTS 为运行时，内置 Smithay headless 合成器，不需要
外部 X11/Wayland 服务。在仓库目录中运行：

```bash
./docker-run.sh
```

`docker-run.sh` 支持以下环境变量：

| 变量 | 默认值 | 说明 |
|------|--------|------|
| `PORT` | `8008` | 宿主机 HTTP/WebRTC 端口 |
| `NAME` | `ivnc` | Docker 容器名 |
| `IMAGE` | `ghcr.io/xiechengqi/ivnc:latest` | 镜像引用 |

有新提交时，`latest` 镜像每天重建一次，通常最多比二进制发布版本落后约一天。

```bash
PORT=9000 NAME=ivnc-noble IMAGE=ghcr.io/xiechengqi/ivnc:noble ./docker-run.sh

# 指定 VPS 并启用 Miao 全局代理
./docker-run.sh --proxy-ip 203.0.113.10
```

`docker-run.sh` 的位置参数会原样附加在镜像名后，作为 iVnc CLI 参数。直接执行 Docker 也可使用：

```bash
docker run -d --name ivnc --restart unless-stopped \
  -p 8008:8008 --cap-add NET_ADMIN --device /dev/net/tun \
  -v "$PWD/ivnc-data:/root/.ivnc" -v "$PWD/miao-data:/root/.miao" \
  -v /path/to/ivnc-ssh:/root/.ssh \
  ghcr.io/xiechengqi/ivnc:latest --proxy-ip 203.0.113.10
```

将示例 IP 与 SSH 目录替换为实际值。该目录应包含运行账户可用的密钥，且可写以保存 `known_hosts`。`--proxy-ip` 使 Miao 以 `--nopasswd --mode global --vps-host <IP>` 启动；SSH 默认 root/22、使用现有密钥或 agent。参数支持 IPv4/IPv6；`--proxy-autostart true|false` 控制本次自启动，`--proxy-enabled false` 完全禁用 Miao。启动偏好与重启行为见 [Miao 后台应用](MIAO.md)。

镜像名后不带 iVnc 参数时保持默认启动；自定义前台命令仍可使用 `IMAGE sleep infinity`。同时传 iVnc 参数与前台命令时，使用 `IMAGE --proxy-ip <IP> -- COMMAND ...`。

脚本会创建并持久化仓库目录下的 `ivnc-data` 和 `miao-data`。miao 的全局和进程
代理模式会创建 TUN，因此宿主机必须提供 `/dev/net/tun`，容器也需要脚本中授予的
`NET_ADMIN`。代理池端口如需从容器外连接，需要按实际端口范围扩展脚本的发布参数。

iVnc 的独立桌面与远程访问本身无需额外特权。WebKitGTK 还需要在容器内建立网页进程沙箱，部分 Docker 默认策略会阻止它。`INSTALL_CHROME=0` 只影响浏览器安装，不会修改运行时权限。不要为此关闭沙箱、授予 `SYS_ADMIN` 或启用 `--privileged`。
HTTP(S)、信令和原始 ICE-TCP 共用发布端口，因此纯 HTTP 反向代理不能替代透明 TCP 入口。
证书与私有 CA 配置见 [远程应用部署](REMOTE_APPS.md#部署与证书)。

### 镜像版本与回滚

- `latest`：随主分支滚动更新
- `noble`：随主分支滚动更新，明确使用 Ubuntu 24.04 LTS 运行时
- `sha-<提交短哈希>`：不可变构建，用于精确部署和回滚

回滚时可将 `IMAGE` 设置为此前的提交标签，也可以使用 registry 中记录的镜像摘要。
Dockerfile 还提供 `RUNTIME_IMAGE` 和 `EXPECTED_RUNTIME_VERSION` 构建参数，便于在发现
Noble 系统级回归时构建临时的旧运行时镜像。

独立发布二进制仍在 Ubuntu 22.04 容器中构建，以保持较低的 glibc 兼容基线；这不影响
Docker 镜像使用 Ubuntu 24.04。正式镜像和发布二进制保留默认 PulseAudio feature，
并启用 `tls` feature；音频仍需在配置中启用，HTTPS 运行时使用 `--tls`。

GitHub Actions 的独立二进制构建容器使用 `--network host`，但共享网络命名空间并不保证
容器使用与宿主机相同的 `/etc/resolv.conf`。构建前，`scripts/ci_container_dns.sh` 在相同
Ubuntu 22.04 镜像和网络模式中依次测试 runner 的 `/etc/resolv.conf`、systemd-resolved
上游配置；它保留解析器地址，并设置有限的查询超时和重试。只有这些配置失败后，才分别
测试公共 DNS `1.1.1.1`、`8.8.8.8`，不假设 runner 允许访问公共 DNS。

预检覆盖 APT、Node.js、npm、Rust、Cargo 和 GitHub 的依赖域名。首个通过预检的配置会
只读挂载到实际构建容器的 `/etc/resolv.conf`；如果全部失败，则在启动 APT 前终止。
日志会显示候选解析配置、失败域名及最终选择，镜像拉取和容器启动错误也会单独报告。
镜像拉取由 Docker daemon 执行，因此拉取成功不能证明容器内 DNS 可用；如果预检失败，
应根据日志检查 runner 的解析器和 DNS 出站访问。

容器继续使用 Azure Ubuntu 镜像源和 Ubuntu 安全更新源，APT 索引更新启用重试及
`--error-on=any`，索引下载失败时立即终止构建，防止使用不完整索引继续安装。

Docker 镜像发布由另一个 job 中的 BuildKit 执行，不会继承独立二进制构建容器的 DNS
挂载。该 job 单独在 Ubuntu 24.04 容器中预检 Ubuntu、Debian、npm、Cargo、GitHub
及 Chrome 下载域名，将通过的解析器写入 BuildKit 的 `[dns]` 配置。BuildKit 容器与
构建中的 `RUN` 指令均使用 runner 的 host 网络，让本地 DNS stub 可达；首次构建和
两次重试采用同样的配置。这些设置仅作用于 CI 构建网络，不改变发布镜像的运行网络。
需要手动运行 DNS 预检时，可用 `IVNC_DNS_PROBE_HOSTS` 指定一行以空格分隔的域名。

Dockerfile 的 Debian 编译阶段和 Ubuntu 运行时阶段均要求 APT 索引完整更新后再安装，
并对索引和软件包下载启用重试。Ubuntu 运行时将 archive 源切换到 Azure 镜像，兼容
Ubuntu 24.04 的 deb822 `.sources` 和旧版 `.list` 格式，保留发行版、仓库组件、签名
密钥及 security 源。若某个源无法访问，构建会直接报告索引下载错误，避免继续安装后
将索引缺失误报为软件包不存在。

## 验证

```bash
# 检查进程
ps aux | grep ivnc

# 检查端口
ss -tlnp | grep 8008

# 健康检查
curl http://localhost:8008/health

# 检查音频
pactl info
```

浏览器访问 `http://<host>:8008/` 即可使用。

## 故障排除

### WebRTC 连接失败

1. 确认浏览器能访问 HTTP 端口
2. 检查浏览器控制台是否有 ICE/DTLS 错误
3. 如果通过反向代理，确保 WebSocket 和 TCP 连接能正确转发到同一端口
4. 公网部署时需设置 `public_candidate` 或启用 `candidate_from_host_header`

### 无音频

如果只有独立应用没有声音，先用 `command -v pulseaudio` 检查私有音频服务所需的程序。若主桌面使用 PipeWire-Pulse，请保留现有服务，参见[音频支持](#音频支持)。

1. 运行 `pactl info` 确认主桌面的 PulseAudio 或 PipeWire-Pulse 正在运行
2. 确认 `XDG_RUNTIME_DIR` 环境变量已设置
3. 确认配置文件中 `[audio] enabled = true`
4. 检查日志中是否有 "PulseAudio capture opened" 消息
5. 可通过 `PULSE_SOURCE` 环境变量指定音频源

### GStreamer 编码器未找到

请先执行 iVnc 提示的安装命令。若仍有问题，可用以下命令查看编码器和输出端的 `SRC template`。

iVnc 优先使用 `constrained-baseline`。Rocky Linux 9 等企业版 Linux 上的 `openh264enc` 1.18.2 只列出 `baseline`，实际输出仍为 Constrained Baseline。iVnc 仅对 `openh264enc` 允许这一标签。WebRTC 仍会根据码流中的序列参数集（SPS）检查编码规格和协商的级别上限。

```bash
gst-inspect-1.0 | grep -E "(x264|openh264|vp8|vaapi|nvenc|qsv)"
gst-inspect-1.0 openh264enc
```

### 硬件编码器不可用

```bash
# VA-API
vainfo

# NVIDIA
nvidia-smi
```

使用软件编码器作为备用：

```toml
[webrtc]
hardware_encoder = "software"
```

### 高延迟或卡顿

- 降低分辨率和比特率
- 减小 keyframe_interval
- 使用硬件加速编码

```toml
[webrtc]
video_bitrate = 4000
keyframe_interval = 30

[display]
width = 1280
height = 720
```

## 端口说明

| 端口 | 协议 | 说明 |
|------|------|------|
| 8008 | HTTP/WS/TCP | Web UI、健康检查、WebRTC 信令、ICE-TCP（同端口复用） |
