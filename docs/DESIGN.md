# iVnc 详细设计文档

## 1. 项目概述

### 1.1 项目背景

iVnc 是一个用 Rust 编写的高性能 Web 桌面流媒体服务。它内置 Smithay Wayland 合成器，使用 str0m Sans-I/O WebRTC 库 + GStreamer 实现低延迟视频/音频流媒体传输，通过浏览器即可访问远程桌面。

### 1.2 设计目标

| 目标 | 描述 |
|------|------|
| **单一二进制** | 编译为单一可执行文件，内置 Wayland 合成器和 Web 前端资源 |
| **高性能** | GStreamer 硬件加速编码 + str0m Sans-I/O WebRTC，低延迟传输 |
| **同端口复用** | HTTP、WebSocket 信令、ICE-TCP 共享同一端口，简化部署 |
| **低资源占用** | mimalloc 分配器，按需渲染，无变化时不编码 |
| **完整桌面体验** | 键盘/鼠标/剪贴板/文件传输/音频/麦克风/摄像头/任务栏 |

### 1.3 技术栈

| 层级 | 技术选型 |
|------|----------|
| 语言 | Rust 2021 Edition |
| 异步运行时 | Tokio（异步服务）+ calloop（合成器事件循环） |
| Wayland 合成器 | Smithay（headless backend） |
| 视频编码 | GStreamer（H.264/VP8/VP9/AV1，支持 VA-API/NVENC/QSV） |
| WebRTC | str0m Sans-I/O（ICE-lite，RTP 模式，TCP 传输） |
| HTTP 服务 | Axum |
| 音频捕获 | 默认使用 PulseAudio（libpulse-simple），也可单独编译 CPAL 后端 |
| 音频编码 | Opus |
| 内存分配 | mimalloc |

---

## 2. 系统架构

### 2.1 整体架构图

```
┌─────────────────────────────────────────────────────────────────────────────┐
│                              Browser (iVnc Frontend)                        │
│                                                                             │
│  ┌─────────────────┐  ┌─────────────────┐  ┌─────────────────────────────┐ │
│  │  Video (WebRTC)  │  │  Audio (WebRTC)  │  │  DataChannel (Input/Ctrl)  │ │
│  └────────┬────────┘  └────────┬────────┘  └──────────────┬──────────────┘ │
│           │                    │                          │                 │
└───────────┼────────────────────┼──────────────────────────┼─────────────────┘
            │ SRTP/TCP           │ SRTP/TCP                 │ SCTP/DTLS/TCP
            │ (RFC 4571)         │ (RFC 4571)               │ (RFC 4571)
            ▼                    ▼                          ▼
┌─────────────────────────────────────────────────────────────────────────────┐
│                           iVnc (Rust Binary)                                │
│                                                                             │
│  ┌───────────────────────────────────────────────────────────────────────┐ │
│  │                    Axum HTTP Server (port 8008)                        │ │
│  │         HTTP / WebSocket 信令 / ICE-TCP 同端口复用                     │ │
│  │                   (首字节分类自动区分)                                  │ │
│  └───────────┬─────────────────┬─────────────────────────┬───────────────┘ │
│              │                 │                         │                  │
│              ▼                 ▼                         ▼                  │
│  ┌───────────────────┐ ┌───────────────────┐ ┌───────────────────────────┐ │
│  │  str0m RtcSession │ │  GStreamer Pipeline│ │  Smithay Compositor       │ │
│  │  (Sans-I/O)       │ │                   │ │  (Headless Backend)       │ │
│  │                   │ │ ┌───────────────┐ │ │                           │ │
│  │ - ICE-lite        │ │ │ appsrc        │ │ │ - XDG Shell              │ │
│  │ - DTLS/SRTP       │ │ │ → videoconvert│ │ │ - 窗口管理               │ │
│  │ - RTP mode        │ │ │ → encoder     │ │ │ - 输入注入               │ │
│  │ - DataChannel     │ │ │ → rtph264pay  │ │ │ - 剪贴板同步             │ │
│  │ - NullPacer       │ │ │ → appsink     │ │ │ - 任务栏                 │ │
│  │                   │ │ └───────────────┘ │ │                           │ │
│  └───────────────────┘ └───────────────────┘ └───────────────────────────┘ │
│                                                                             │
│  ┌───────────────────┐ ┌───────────────────┐                               │
│  │  Audio Capture    │ │  File Upload      │                               │
│  │  (PulseAudio)     │ │  Handler          │                               │
│  │  → Opus Encoder   │ │                   │                               │
│  └───────────────────┘ └───────────────────┘                               │
│                                                                             │
└─────────────────────────────────────────────────────────────────────────────┘
```

### 2.2 数据流图

```
视频流:
═══════

Smithay Compositor (headless framebuffer)
      │
      ▼ render_frame() → RGBA 像素
┌─────────────┐
│ GStreamer    │ appsrc → videoconvert → encoder → rtph264pay → appsink
│ Pipeline    │
└──────┬──────┘
       │
       ▼ try_pull_sample() → RTP 包
┌─────────────┐
│ Main Loop   │ 设置 marker bit，识别关键帧
│ RTP 广播    │
└──────┬──────┘
       │
       ▼ broadcast_rtp() → 每个会话独立的有界 mpsc
┌─────────────┐
│ RtcSession  │ write_video_rtp() → str0m write_rtp()
│ Drive Loop  │ → SRTP 加密 → RFC 4571 帧 → 有界缓冲 → TCP write
└──────┬──────┘
       │
       ▼
   Browser (WebRTC RTCPeerConnection)


输入流:
═══════

Browser (RTCDataChannel)
      │
      ▼ SCTP/DTLS → str0m Event::ChannelData
┌─────────────┐
│ RtcSession  │ handle_datachannel_data() → 解析文本协议
│ Drive Loop  │
└──────┬──────┘
       │
       ▼ input_tx (mpsc channel)
┌─────────────┐
│ Main Loop   │ drain_input_events()
│ 输入注入    │
└──────┬──────┘
       │
       ▼ Smithay seat API
┌─────────────┐
│ Wayland     │ pointer.motion / keyboard.input / etc.
│ Clients     │
└─────────────┘


媒体上行流 (浏览器麦克风/摄像头 → 远程应用):
══════════════════════════════════════════

顶层 getUserMedia → 来源授权 → sendonly transceiver (replaceTrack)
      │
      ▼ SRTP（复用下行同一 ICE-TCP 连接）
┌─────────────┐
│ RtcSession  │ str0m rtp_mode Event::RtpPacket（负载 + 解析头部）
│ Drive Loop  │ 按 SDP 方向、MID 和本段 PT 区分收发
└──────┬──────┘
       │
       ▼ 按 MID + payload type 分发
┌─────────────┐
│ UplinkSession│ 来源授权与互斥 → 有界入队 → 独立解码线程
│ (uplink/)   │ 写入确认和释放应答，断开或超时回收
└──────┬──────┘
       │
       ▼ GStreamer depay/decode
  音频  rtpjitterbuffer → rtpopusdepay → opusdec → ivnc_mic → ivnc_input
  视频  VP8/H.264 解码 → 缩放与固定帧率 → v4l2sink /dev/videoN
       │
       ▼
  远程应用枚举到普通麦克风/摄像头设备

顶层页面持有采集轨道，嵌入视图提供发送器。合看、撤权和跨远程目标时停止。
来源网关根据已认证会话标记远程请求，终止 WebRTC 的进程执行接收策略。
部署要求与隐私模型见 [媒体上行](MEDIA_UPLINK.md)。


剪贴板流 (浏览器 → 远程应用):
═════════════════════════════

Browser paste → DataChannel "paste,{json}" → unified input queue
      → reserve target → immutable selection → paste shortcut
      → Wayland client reads the offer snapshot via send_selection()
      → asynchronous pipe write + EOF → applied acknowledgement

剪贴板流 (远程应用 → 浏览器):
═════════════════════════════

Wayland client copies → new_selection() → clipboard_pending_mime (延迟)
      → main loop: request_data_device_client_selection() + flush_clients()
      → 非阻塞 pipe 读取 → base64 编码 → text_sender broadcast
      → DataChannel → Browser clipboard
```

### 2.3 线程模型

```
┌─────────────────────────────────────────────────────────────────┐
│                     Main Thread (calloop)                        │
│                                                                 │
│  ┌─────────────────────────────────────────────────────────┐   │
│  │              Compositor Event Loop                       │   │
│  │                                                         │   │
│  │  - Wayland 协议处理 (event_loop.dispatch)               │   │
│  │  - 延迟剪贴板请求 (clipboard_pending_mime)              │   │
│  │  - 粘贴事务与剪贴板注入 (input_rx)             │   │
│  │  - 输入事件注入 (drain_input_events)                    │   │
│  │  - 非阻塞剪贴板 pipe 读取                               │   │
│  │  - 光标/任务栏状态广播                                   │   │
│  │  - 帧渲染 + GStreamer push                              │   │
│  │  - RTP 拉取 + 广播 (pull_and_broadcast_rtp)             │   │
│  │  - 统计信息更新                                         │   │
│  └─────────────────────────────────────────────────────────┘   │
│                                                                 │
└─────────────────────────────────────────────────────────────────┘

┌─────────────────────────────────────────────────────────────────┐
│                     Tokio Runtime                                │
│                                                                 │
│  ┌─────────────────┐  ┌─────────────────┐                      │
│  │ Axum HTTP Server │  │ Signaling WS    │                      │
│  │ (port 8008)      │  │ (/webrtc)       │                      │
│  └─────────────────┘  └─────────────────┘                      │
│                                                                 │
│  ┌─────────────────────────────────────────────────────────┐   │
│  │ RtcSession Drive Tasks (每个 WebRTC 连接一个)            │   │
│  │                                                         │   │
│  │  tokio::select! {                                       │   │
│  │    TCP read → RFC 4571 decode → str0m handle_input      │   │
│  │    TCP writable → write up to 8 KiB                     │   │
│  │    RTP broadcast → write_video_rtp → drain_outputs      │   │
│  │    Audio broadcast → send_audio_packet → drain_outputs  │   │
│  │    Text broadcast → DataChannel write                   │   │
│  │    Timeout → str0m handle_input(Timeout)                │   │
│  │    Ping / network report / shutdown / auth cancellation │   │
│  │  }                                                      │   │
│  └─────────────────────────────────────────────────────────┘   │
│                                                                 │
└─────────────────────────────────────────────────────────────────┘

┌─────────────────────────────────────────────────────────────────┐
│                   Audio Capture Thread                           │
│                                                                 │
│  PulseAudio → Opus 编码 → 有界 mpsc → 会话分发               │
│                                                                 │
└─────────────────────────────────────────────────────────────────┘
```

### 2.4 通信通道

| 通道 | 类型 | 方向 | 用途 |
|------|------|------|------|
| `rtp_rx` | mpsc，每会话 2 帧 | Main → RtcSession | 共享整帧 RTP 包 |
| `audio_rx` | mpsc，每会话 10 包 | Audio Thread → RtcSession | 带采集时间和 RTP 时间戳的 Opus 包 |
| `text_rx` | mpsc，按批次和字节限量 | Main → RtcSession | 光标/剪贴板/统计/任务栏消息 |
| `input_tx` | mpsc unbounded | RtcSession → Main | 输入事件（键盘/鼠标/窗口操作） |
| `input_rx` 内剪贴板命令 | mpsc | RtcSession → Main | selection 更新与粘贴事务，与输入保持顺序 |

---

## 3. 模块设计

### 3.1 模块结构

```
iVnc/
├── Cargo.toml
├── build.sh                   # 构建脚本
├── config.example.toml        # 配置示例
├── src/
│   ├── main.rs                # 入口点、合成器主循环、RTP 广播
│   ├── lib.rs                 # 库入口
│   ├── args.rs                # CLI 参数解析 (clap)
│   │
│   ├── config/                # 配置管理
│   │   ├── mod.rs             # TOML 配置加载、验证
│   │   └── ui.rs              # UI 配置（环境变量驱动）
│   │
│   ├── compositor/            # Smithay Wayland 合成器
│   │   ├── mod.rs             # 模块导出
│   │   ├── state.rs           # Compositor 状态结构体
│   │   ├── headless.rs        # Headless backend（渲染、输出管理）
│   │   ├── handlers/
│   │   │   ├── mod.rs         # SeatHandler、SelectionHandler、DataDevice
│   │   │   ├── compositor.rs  # CompositorHandler（surface commit）
│   │   │   └── xdg_shell.rs   # XDG Shell（窗口创建/配置/销毁）
│   │   └── grabs/
│   │       ├── mod.rs
│   │       ├── move_grab.rs   # 窗口移动
│   │       └── resize_grab.rs # 窗口缩放
│   │
│   ├── gstreamer/             # GStreamer 视频管道
│   │   ├── mod.rs             # PipelineConfig、VideoPipeline
│   │   ├── pipeline.rs        # appsrc → encoder → rtppay → appsink
│   │   └── encoder.rs         # 编码器选择（auto/software/vaapi/nvenc/qsv）
│   │
│   ├── webrtc/                # str0m WebRTC 层
│   │   ├── mod.rs             # SessionManager、WebRTCError
│   │   ├── rtc_session.rs     # RtcSession + drive_session 事件循环
│   │   ├── session.rs         # 会话管理、ICE-TCP 连接匹配
│   │   ├── tcp_framing.rs     # RFC 4571 TCP 帧编解码
│   │   ├── media_track.rs     # 整帧分发、关键帧识别和 RTP 时钟
│   │   ├── pacing.rs          # 端到端送达计量和码率控制
│   │   ├── data_channel.rs    # DataChannel 输入解析
│   │   └── signaling.rs       # WebRTC 信令协议
│   │
│   ├── transport/             # 信令传输
│   │   ├── mod.rs
│   │   └── signaling_server.rs # WebSocket 信令服务器
│   │
│   ├── web/                   # HTTP 服务
│   │   ├── mod.rs
│   │   ├── http_server.rs     # Axum 路由、同端口复用
│   │   ├── shared.rs          # SharedState（跨线程共享状态）
│   │   └── embedded_assets.rs # 嵌入式前端资源
│   │
│   ├── audio/                 # 音频模块
│   │   ├── mod.rs             # AudioConfig、run_audio_capture
│   │   └── runtime.rs         # PulseAudio 捕获 + Opus 编码
│   │
│   ├── uplink/                # 客户端媒体上行（麦克风/摄像头）
│   │   ├── mod.rs             # 会话授权、MID/PT 分发、写入仲裁
│   │   ├── ingest.rs          # 有界队列、独立线程、退避与回收
│   │   ├── pipeline.rs        # appsrc → depay → decode → pulsesink/v4l2sink
│   │   ├── rtp.rs             # RTP 头部重组（str0m 负载 → 完整 RTP 包）
│   │   └── devices.rs         # 虚拟输入、摄像头节点验证、分配与挂载隔离
│   │
│   ├── input.rs               # InputEvent 枚举、InputEventData 结构
│   ├── clipboard.rs           # ClipboardReceiver（DataChannel 剪贴板处理）
│   ├── system_clipboard.rs    # 系统剪贴板工具
│   ├── file_upload.rs         # 文件上传处理
│   └── runtime_settings.rs    # 运行时设置（比特率/帧率动态调整）
│
├── web/ivnc/                  # 前端资源
│   ├── index.html
│   ├── ivnc-wr-core.js        # 主客户端逻辑
│   └── lib/
│       └── webrtc.js          # WebRTC 连接管理
│
└── docs/
    ├── DESIGN.md              # 本文档
    ├── PROTOCOL.md            # 协议规范
    └── DEPLOYMENT.md          # 部署指南
```

### 3.2 核心模块职责

#### 3.2.1 compositor 模块

Smithay headless Wayland 合成器，管理窗口生命周期和输入注入。

关键组件：
- `Compositor` 状态结构体：包含 Space、Seat、窗口注册表、剪贴板状态
- `HeadlessBackend`：无 GPU 的软件渲染后端，输出 RGBA 像素
- `SelectionHandler`：Wayland 剪贴板协议，延迟读取模式避免 smithay 时序问题
- `XdgShellHandler`：窗口创建时自动全屏（非对话框），窗口销毁时清理注册表

#### 3.2.2 gstreamer 模块

GStreamer 视频编码管道，将 RGBA 帧编码为 RTP 包。

管道结构：
```
appsrc (RGBA) → videoconvert → capsfilter → encoder → rtph264pay → appsink
```

支持的编码器：
- 软件：x264enc, vp8enc, vp9enc, av1enc
- VA-API：vaapih264enc, vaapivp8enc
- NVENC：nvh264enc
- QSV：qsvh264enc

#### 3.2.3 webrtc 模块

基于 str0m Sans-I/O 的 WebRTC 实现。

`RtcSession`：
- 仅提供 TCP passive candidate。str0m 保留 ICE-lite 的断线判断，answer 省略 `a=ice-lite`，让 Chrome 尽早提名。浏览器提供 `actpass` 时，由服务端发起 DTLS。
- RTP 模式，GStreamer RTP 包通过 `write_rtp()` 传入
- NullPacer，每次 `handle_timeout()` → `poll_output()` 发射一个包
- DataChannel 用于输入事件和控制消息

`drive_session()`：
- 每个连接一个 Tokio 任务。`tokio::select!` 同时处理读写、音视频、控制消息、超时、撤权和关闭。每次向 str0m 提交输入后都将输出取到 `Timeout`，包括一次 TCP 读取中的每一条 DTLS 记录。写入 RTP 后通过 `Input::Timeout` 驱动 NullPacer。
- `drain_outputs` 只把 RFC 4571 帧放进本连接的发送缓冲。TCP 可写时每次最多写 8 KiB，Linux 上设置 32 KiB 的 `TCP_NOTSENT_LOWAT`。有数据待写且连续 10 秒无写入进展时关闭连接。发送缓冲的硬上限为 512 KiB。
- 收到视频帧时送入首批 RTP 包，之后随写入进展分批补充，每批约 8 KiB。批次之间继续处理输入、控制通道和[下行音频](#325-下行音频)。待写数据达到 12 KiB 就暂停送入视频，只有同时连续 16 ms 没有写入进展才据此通知合成器暂停，避免正常帧的短暂突发导致跳帧。

`SessionManager`：
- 管理 ICE-TCP 连接匹配（通过 ufrag 关联信令和 TCP 连接）
- 会话生命周期管理

#### 3.2.4 web 模块

Axum HTTP 服务器，同端口复用 HTTP/WebSocket/ICE-TCP，区分协议前就启用 `TCP_NODELAY`。

桌面和应用视图加载脚本时就并行请求会话状态与两份配置。视图页面、配置、渲染状态和信令仍校验视图令牌。入口和依赖共用主实例带内容哈希的地址，浏览器可直接复用一年。固定脚本地址用强 ETag 重新验证。HTML、`sw.js`、认证失败和动态接口继续使用 `no-store`。详见[远距离打开](WEAK_NETWORK.md#远距离打开)。

`SharedState`：
- 跨线程共享状态（Arc 包装）
- 每连接独立的音视频和文本队列
- 统计信息、显示尺寸、会话反馈和当前编码码率
- `datachannel_open_count` 用于触发任务栏重发

同端口复用原理：
- TCP 连接到达时，读取首字节判断协议类型
- HTTP 请求（`GET`/`POST`）→ Axum 路由
- ICE-TCP 数据包 → 转交 SessionManager 匹配会话

#### 3.2.5 下行音频

主桌面和应用工作进程从 PulseAudio 监听源逐帧读取 S16LE。每帧 20 ms，按配置的采样率和声道数计算字节数。请求的分片为一帧，缓冲上限为四帧（80 ms），给调度抖动留出余量，避免空声卡按秒成批交付。

用读完时刻减去流延迟和一帧时长，估算首个采样的时间。无法取得延迟时跳过该帧。编码前、分发时和会话写入 str0m 前都按同一采集时间丢弃超过 200 ms 的音频。每读完一帧，Opus 的 48 kHz RTP 时间戳就推进 960，丢帧也保留时间间隔。

视频在途预算用尽时仍可发送音频。若本地待写数据达到 32 KiB，或有数据待写且连续 20 ms 没有进展，会话继续取出并丢弃音频。等待探测回执时，若连续一个最小 RTT 加 500 ms（最迟 2 秒）没有新确认，也丢弃音频。恢复后发送新包。

---

## 4. 关键机制

### 4.1 剪贴板同步

浏览器在原生 `paste` 事件取得本次文本后发送带操作 ID 的粘贴事务。服务端统一输入队列先绑定目标 surface，完整接收内容后在合成器中设置不可变 selection 并派发快捷键，再向请求会话确认。旧 `cw` 文本同步也使用相同输入队列，不提前广播未应用的内容。

远端复制仍在 `new_selection()` 后延迟请求数据（Smithay 在回调返回后才更新 seat selection）。非阻塞读取绑定 revision，过期读取被丢弃；回传携带 revision 与来源。前端只允许当前视图同步本机剪贴板，并区分浏览器内容回声和远端复制。原有 500ms 抑制窗口已移除。

Wayland offer 保存独立内容快照，管道写入在有限并发的异步执行器完成，避免大文本阻塞合成器。协议、兼容边界和回归入口见 [CLIPBOARD.md](CLIPBOARD.md)。

### 4.2 任务栏同步

1. `window_registry` 维护窗口列表（稳定顺序）
2. 窗口创建/销毁时设置 `taskbar_dirty = true`
3. 主循环检测 dirty 标志，构建 JSON 窗口列表（id, title, app_id, display_name, focused, managed_app_id）
4. 通过 `text_sender` 广播 `taskbar,{json}` 消息
5. 新 DataChannel 打开时（`datachannel_open_count` 变化），清空缓存强制重发

#### 工具栏布局与排序

固定工具栏的高度由统一工作区域管理，视频、输入层、自动分辨率和共享视图使用同一可用区域；嵌入页不重复扣减。手动显示、全屏与坐标映射的细节见 [VIEWPORT.md](VIEWPORT.md)。

工具、可滚动应用区和状态区采用三列布局，右侧状态占据实际宽度。应用节点按键增量更新；拖动、溢出滚动和网络状态变化不会重建应用连接。SQLite 保存 `sort_order` 和排序版本，后台应用监视器把完整顺序、流式应用、普通窗口的 PID 归属及名称元数据缓存到统一快照；主循环读取快照并广播。展示排序独立于应用启动顺序，详见 [工具栏、排序与改名](TOOLBAR.md)。

右键改名使用独立的名称接口和每个应用的 `name_revision`，在事务中校验版本及名称唯一性，一般配置更新不写名称。远程应用只修改本实例的别名。前端编辑器保留输入焦点，隔离远程键盘和 IME 表单提交；按名称版本合并 API 与 DataChannel 结果，同源通知使控制台立即重新查询。改名不更换应用 PID、排序或应用视图。

终端弹窗在初始化前显式注入完整 xterm 样式，避免动态入口遗漏生产构建中的 CSS 而暴露字宽测量字符。最小化保留会话和历史；正常续接只补发缺少的字节。标题栏通过图标切换半透明与不透明背景，默认背景不透明度为 85%，浏览器保存并同步同源页面的选择；切换保留终端、连接和滚动位置。终端支持标题栏拖动、四边四角调整尺寸和页面内置顶，图钉方向与持续高亮表达置顶状态；还原按钮恢复默认尺寸并在工作区居中，保留会话、置顶及背景选择。窗口几何与置顶状态按标签页保存。详见 [Web 终端](TERMINAL.md)。控制台采用顶部横向导航、统一的应用类型选择组件和按实例隔离的子弹窗；父子页面协调层级及点击拦截，避免关闭子弹窗时点击穿透到底层应用。详见 [控制台 UI](CONSOLE_UI.md)。

#### 应用标签

桌面应用在独立运行环境中运行，已启动的远程应用运行在另一台实例上，二者都不在主合成器中绘制，因此以应用标签出现在同一工具栏：

1. `AppsState` 在应用启动、停止、删除、运行环境就绪以及远程连接状态变化时更新 `SharedState` 中的应用快照，并递增 `apps_generation`（`AtomicU64`）
2. 主循环像比较 `datachannel_open_count` 一样比较 `apps_generation`，变化时重发 `taskbar` 消息，`apps` 字段为快照内容（`id`、`name`、`name_revision`、`can_rename`、`kind`、`status`，见 [PROTOCOL.md](PROTOCOL.md) §5.3）；主循环不访问 SQLite
3. 应用运行环境（worker）内的 `apps` 始终为空
4. 前端 `app-streams.js` 提供流式应用标签数据，`toolbar.js` 将其与窗口按展示顺序合并；首次选中流式应用时，`app-streams.js` 为该应用申请视图令牌，创建同源 iframe（`/app-view/{token}/?embed=1`）覆盖在主画面上（固定工具栏时不覆盖工具栏），之后保持连接，切走只隐藏。当前选中的流式应用按标签页写入 sessionStorage；刷新后在应用仍可用时自动恢复该标签，切回桌面窗口会清除恢复状态
5. 父页面与 iframe 通过 postMessage 传递激活、取消静音、上传、输入法和连接状态（见 PROTOCOL.md “内嵌视图”），双方都校验 `event.origin` 与 `event.source`；iframe 安装监听后发送 `ivnc-view-ready`，父页面据此重发当前激活状态，避免 `load` 时的消息丢失
6. 视图重连先复用令牌。网关确认令牌过期或运行代次变化时，父页面立即重新申请。页面关闭时只关闭自己申请的视图
7. 应用标签被选中期间，桌面页面在 `_client_activity` 中报告主桌面不可见，主合成器可以空闲；主桌面的输入和声音不受影响

#### 连接恢复

- 每个顶层桌面运行一个 `recovery.mjs`，同源应用 iframe 注册各自的连接。正常时约每秒请求一次 `/clients`，同时获取会话数、页面标识 `ui_version` 和登录状态。每条连接以控制通道消息和新增的 RTP 包判断活性。约 1 秒无消息时用 `_input,1` 请求回复。约 3 秒没有进展时，同时更新画面、网络徽标和标签圆点。读屏只播报当前视图的断线和恢复。静止、静音和预览均不要求持续出画。
- Chrome 会因握手失败过多而延迟整个渲染进程的新 WebSocket。页面可见且已连接时约每 9 秒完成一次 `/health` 握手，离线或协商期间跳过，单次失败不影响可达性判断。整页统计信令、终端和探测最近 200 秒的失败（含取消）和 90 秒的成功。仅当 `(失败数 + 1) / (成功数 + 1) ≤ 10` 时自动探测，网络变化、唤醒或手动重试等每 200 秒可额外探测一次。同一地址的握手会排队，信令和终端始终优先，发起前关闭探测，全部握手结束后才可再探测。移除 iframe 时浏览器可能不再派发关闭事件，探测前按 `readyState` 清理已结束的握手，每个只记一次失败。
- 约 250 毫秒内就失败时，约每秒用 `/clients` 重试。请求未快速返回时，保留一个最多等 10 秒的请求，并行尝试一个 `/health` 握手。任一成功即可恢复。握手先成功时，后台继续用 `/clients` 确认页面标识和登录状态，应用视图可直接用原令牌连接。迟到的 HTTP 响应不计入链路耗时。
- 全部丢包时约每 1.1 秒换一次套接字。断网满一分钟时，只有断网前 30 秒内的成功仍计入预算。若这段时间成功不足 5 次，从第 20 秒起改为约 2.1 秒换一次，利用第 1 秒的 SYN 重传。慢链路按最近两次成功检查中较短耗时的 4 倍放宽，最长 5 秒。首分钟内，握手或 `/clients` 提前失败时，除快速拒绝外立即重试该项，同一项的两次发起至少间隔 1.1 秒。预算耗尽时保留最后一次尝试至多 20 秒，让 TCP 在约第 1、3、7、15 秒重传，期间继续 HTTP 检查。首分钟后每 5 秒至多一次自动检查。
- 服务不可达时保留原连接，恢复后给原连接约 0.7 秒，期间有流量就取消重建。已关闭的连接可直接重建。重试加入少量随机偏移。父页面立即恢复等待中的视图申请。反复拒绝升级时指数退避，上限 30 秒。撤销、替换、管理员断开和明确的会话限制停止自动重试。
- 首次连接允许检查和打开信令各用 10 秒，等待 SDP 和建立媒体连接各用 20 秒。连通后按成功检查的耗时估算期限，检查至少 1.1 秒，信令至少 2.1 秒，协商各阶段至少 5 秒。失败后逐次放宽至首次连接的上限。成功后清除对应失败次数，近期慢样本的影响随更快的样本逐渐减小。
- 页面隐藏时取消检查。回到前台、唤醒、网络变化和手动重试时立即检查。后台停表时间不计入连接静默时间。等待期间保留最后的画面、面板和终端。需要重新登录时按服务端的认证响应跳转。恢复原连接可以继续尚未超时的上传，重建连接遵循原有的上传中断规则。
- 每个进程首次读取 `ui_version` 时，按相对路径排序，依次将 `web/ivnc/dist` 中所有嵌入文件的路径、零字节和文件 SHA-256 摘要送入 SHA-256。取前 16 个十六进制字符，用 `LazyLock` 保存。仅重新构建后端、改变包版本或协商不同的 HTTP 压缩方式都不会改变页面标识。
- 顶层页面发现 `/clients` 的页面标识与启动时不同时，先将两个标识排序并在 `sessionStorage` 中记录这一对，再刷新。反向代理交替返回 A 和 B 时，两个方向共用记录，每个标签页对同一对标识最多自动刷新一次。遇到缺少标识的旧服务端时，无法确认页面有变化，保留当前页面。无法读写记录时也保留页面，以免循环刷新。

### 4.3 画面送达、编码调度与 RTP 分发

应用运行环境与浏览器之间可能有多级 TCP 中继。服务端在收到能力声明和视频帧末包入队后发送[画面探测](PROTOCOL.md#57-画面送达探测与网络状态)，保存单调时间、累计封包字节数和视频字节数。回执覆盖的字节从在途量中扣除。协商了数据通道时，先只发一帧，让 SCTP 握手和控制消息及时通过。控制通道打开 500 ms 后仍未声明能力的旧页面和未协商数据通道的客户端只依靠本地缓冲。已声明能力的连接只要有待确认探测且连续 2 秒没有回执进展，就暂停新视频帧，保留带宽估计、码率限制和延迟计时，首次回执也遵循这条规则。即使画面静止也继续补发探测，收到有效的累计回执后重新按在途量判断。

- **在途预算。** 按近期送达速率和过去 8 秒的最小 RTT 计算，另加 120 ms 起、随 RTT 抖动放宽的容差。基础在途量最多约 64 KiB，即实测 Chrome ICE-TCP 接收窗口。首次确认视频之前，建议 1500 kbit/s（仍受上下限约束），x264 的 160 ms VBV 在此码率下约为 30 KB。初始预算按 120 ms 计算，范围 4–48 KiB，计入声明前已发的画面，只允许正在发送的帧越过预算。为防止静止期间链路变慢，独立突发尚未确认时也按 48 KiB 封顶。
- **快速连接。** 独立发送至少 24 KiB 视频并在 20 ms 内收到回执后，未降速的连接改用约 96 ms 的目标码率计算预算。进入快速模式后，只要回执在 20 ms 内新确认至少 8 KiB 视频即可续期，避免 60 fps 连续滚动时因单帧小于 24 KiB 退出。若 400 ms 内没有新证据，或高负载下送达速率不足目标的一半且积压明显，就恢复常规预算。连续至少 3 个回执的 RTT 都达到 50 ms 且回执跨度达到 120 ms 时也恢复常规预算，避免因单次 Wi-Fi 抖动反复切换。
- **测量与调速。** 对同一段字节分别按发送时间和回执时间计算速率。排队且送达明显慢于发送时，排除一次 RTT 跳变后按近期送达速率的约 85% 下调。独立的大帧还可用视频字节数除以超出最小 RTT 的时间估算容量。首帧可能早于基础 RTT 样本到达，最多保留 2 秒等待较小的 RTT。仅当额外耗时超过当前码率所需发送时间再加 250 ms 时，才凭这次突发降速。空闲间隔不参与速率计算，保留容量估计和限制。队列消退且视频实际用到当前码率时逐步回升。
- **共享编码器。** 在可见普通视图中找最近 30 秒内最后一次输入，距它 3 秒以内的操作者共同决定码率，取最低建议值。无人操作时取全部可见普通视图的最低值，只有预览可见时才参考预览。隐藏视图不参与。下限为 `video_bitrate_min`，上限取用户目标、`video_bitrate_max` 和协商级别限制的最小值，上限优先。自适应不修改用户设置。H.264 的 caps 取目标值。支持在线调速的编码器直接更新，仅因自适应而重建管线时至少间隔 3 秒。x264 的 VBV 时长按当前码率发送 64 KB 所需的时间设置，最长 160 ms，8 Mbps 时为 64 ms。连续运动且参与决定码率的连接都可快速送达时，放宽到 600 ms。若有可见普通视图受限或等待恢复，推迟周期关键帧，并在请求关键帧到输出关键帧期间收紧 VBV。静止时用窄 VBV 做有限次[画面细化](WEAK_NETWORK.md#静止后的清晰度)。细化按所有可见连接的最低建议码率计时，若有人需要小关键帧，局部更新也按这个码率编码。
- **渲染与分发。** 主循环在帧回调后等待下一帧期间从 appsink 取出 RTP 包，按时间戳与 marker 组成整帧后立即分发。appsrc 中有原始画面排队，或所有可见接收者都拥塞时，合成器保留 `needs_redraw`，继续按原节奏发送 Wayland 帧回调，恢复时渲染最新画面。各连接有独立的在途预算和两帧队列。其他接收者继续播放时，拥塞连接从帧边界开始丢弃，恢复后等到关键帧再发。此类补帧请求在整个进程内至少间隔 1 秒。对已确认过视频且受限或等待恢复的连接，关键帧入队后只按其后积压的字节判断是否继续送帧，避免因关键帧本身丢掉后续小帧。回执确认前至多豁免一个关键帧，实际在途量和延迟仍按全部数据计算。
- **播放与诊断。** 在协商了 `playout-delay` 的下行视频上请求零播放延迟，减少浏览器抖动缓冲积压。启用 `--verbose` 后，每秒按会话记录在途字节、最近和最小 RTT、码率上限、编码码率、送达速率估计、本地待写字节、阻塞状态、编码前跳过和本连接丢弃的帧数。主循环记录这一秒内从推入编码器到整帧分发的最大耗时 `push_to_broadcast_max_ms`。应用运行进程继承此开关，这些诊断写入 `$IVNC_HOME/runtimes/<应用 ID>/runtime.log`。

### 4.4 同端口复用

```
TCP 连接到达 (port 8008)
      │
      ▼ 读取首字节
      │
      ├── 'G'/'P'/'H'/'D'/'O'/'C' → HTTP 请求 → Axum 路由
      │                                          ├── GET / → Web UI
      │                                          ├── GET /webrtc → WebSocket 升级 → 信令
      │                                          ├── GET /health → 健康检查
      │                                          └── ...
      │
      └── 其他字节 → ICE-TCP 数据包 → SessionManager
                                       → 匹配 ufrag → RtcSession drive loop
```

### 4.5 帧率控制与按需渲染

- 主循环以 `target_fps` 为目标帧率运行
- 仅当 `needs_redraw = true` 时才渲染和编码（surface commit 触发）
- 无活跃会话时跳过渲染
- 每秒至少渲染一次（有会话时），确保浏览器有可解码帧
- `send_frame_callbacks()` 在 sleep 前调用，给客户端完整帧周期准备下一帧

### 4.6 文件上传与输入延迟

浏览器的 SCTP 和 ICE-TCP 还可能积压已经离开 `bufferedAmount` 的数据，按键和画面探测回执都要等待。文件选择、应用标签转交和拖放共用一个串行队列。页面从[接收端的能力声明](PROTOCOL.md#42-文件上传)选择协议。支持回执时，用已发送文件字节数减去服务端累计写入量限制在途数据。进度按写入量显示，只有服务端确认完成才显示成功。旧服务端只能限制浏览器本地缓冲，无法确认实际写入。

- 初始窗口 24 KiB，范围 16 KiB 至 1 MiB。发送 8 KiB 的块，窗口达到 128 KiB 时改用 32 KiB。磁盘读取可一次读取 256 KiB，仍按窗口逐块发送。
- 以开始请求和数据回执中最短的往返时间为基准。每确认一个窗口，取本轮各次累计回执中最后一块的最短耗时，估算持续排队。额外延迟低于 15 ms 时窗口翻倍，低于 50 ms 时增加 8 KiB，超过 105 ms 时缩小约四分之一。这样长往返路径上的一次突发不会阻止窗口增大。画面调速仍使用原有探测规则。
- 每个 WebRTC 会话独占一个上传处理器。写入成功后合并进度，定时唤醒会话循环，即使窗口已满也能继续确认。回复与剪贴板等连接私有消息共用可重试的控制通道写入路径。发送控制消息的速度超过回复队列上限时关闭连接。
- 页面等候接受、写入进展或最终确认超过 30 秒时取消当前文件，正常传输没有总时限。单个文件出错后继续处理后续文件。断开时终止当前批次，重连后不会续发旧数据。
- 新旧协议都在已验证的目标父目录中用 `openat` 独占创建隐藏文件 `.ivnc-upload-<UUID>.part`，不跟随符号链接。临时名称长度固定，目标名仍可用满文件系统允许的字节数。开始时和重命名前都检查目标，只允许新建或替换可写且链接数为 1 的普通文件。替换前把被替换文件的权限位（`& 0777`）写到临时文件；新文件保持 `0600`。大小校验和刷新成功后，在同一目录内用 `renameat` 原子替换，成功后才回复 `done`。
- 写入、重命名和清理都使用原父目录文件描述符。出错、取消、替换、断开或新版协议下写入停滞 30 秒时，只删除本次上传的临时文件。重命名和清理前均核对临时文件的设备号和 inode。进程崩溃可能留下临时文件，服务端不会按文件名批量清理，以免误删用户文件或其他会话正在上传的文件。

### 4.7 Web 终端会话

`SharedState` 持有一个最多 8 项的会话表。每项独立持有 shell、PTY 和输出历史，使用 Tokio `AsyncFd` 等待非阻塞读写。WebSocket 只占用当前连接的位置。接管时递增连接序号，旧连接的输入、尺寸、确认和断开都不能影响新连接。收发两个方向同时受 `AuthContext::run` 管理，撤权或网络异常会释放当前位置。服务关闭时停止接入并回收子进程。

每个会话用一个 1 MiB 环形缓冲区同时提供实时输出和历史回放，唤醒通知不携带数据。发送端从累计字节位置取数据，每帧最多 32 KiB。通常以 xterm 的 `write` 回调为确认点，发送与 PTY 读取都限制在确认位置之后 112 KiB。隐藏页面的 xterm 计时器可能被浏览器严重降频；只要页面自己的未解析积压低于 8 MiB，就在字节到达时确认，超过后恢复为解析后确认。因此前台输出不会因标签页隐藏而停滞，页面内存和 Ctrl+C 之后的剩余积压仍有上限。慢连接上的积压因此有上限，暂停读时仍可写入 Ctrl+C 和调整尺寸。断开后取消窗口限制，继续读入环形缓冲区。每 5 秒检查断开的 PTY，以 `tcgetpgrp` 返回的前台进程组是否为 shell 自身判断空闲。前台程序结束后重新计算 1 小时保留期。

只解析从环形缓冲区移出的字节，记录起点处的 UTF-8 和转义序列边界以及 DEC 模式。正常续接保留浏览器已有的解析状态。遇到缺口时向前跳到安全边界，重置 xterm，补上当时的备用屏幕、光标、键盘、鼠标和括号粘贴等模式。后续原始字节会依次应用其余模式变化，避免把当前模式套到更早的输出上。没有已有文本的新页面或刷新页面只接回末尾约 256 KiB；服务端按相同边界规则扫描被省略的前缀，截取点仍使用截取点自己的模式。仍持有文本的页面从自己的已解析位置续接，不受该截断影响。输入在 WebSocket 消息层限制为 16 MiB，会话内未写入 PTY 的队列也限制为 16 MiB，能容纳 8 MiB 粘贴且不保留无限内存。首次调整尺寸时，即便行列未变也给前台程序发送 `SIGWINCH`，由程序重绘画面。回放和实时输出在接入时的字节位置分帧，页面使用 xterm 解析钩子拦截回放中的查询，保留用户输入。详见 [Web 终端](TERMINAL.md)。

### 4.8 弱网下的按键重复

检测到断线时，页面暂停远程输入，取消待发送的粘贴、组合输入和滚动，发出 `kr` 释放按键和鼠标按钮。浏览器无法撤回已交给 SCTP 和 TCP 的输入。支持[输入时效检查](PROTOCOL.md#输入时效检查)的服务端每秒发送自己的单调时间。页面用下行最快的采样估算两端时钟偏移，缓慢修正漂移，发送输入时据此换算服务端时间，避免将画面排队时间计入输入年龄。服务端将时钟漂移造成的负延迟按零处理，丢弃过期输入并释放该连接保持的按键。这样短暂停顿仍能送达普通输入，长时间断网后积压的点击和按键不会重放。长按重复仍独立执行下述更短的时限。

Wayland 客户端若按固定时钟重复按键，网络阻塞时无法区分长按和延迟到达的释放。座位统一发送 `repeat_info(rate=0, delay=200)`。完成[输入能力协商](PROTOCOL.md#浏览器按键重复-v1)后，只有本地浏览器的重复 keydown 能触发一次重复，首次延迟和频率随用户的键盘设置。普通按下和释放继续经过 Smithay 与原有的人机输入仲裁。

- `src/input/repeat.rs` 按控制通道比较页面单调时间和服务端接收时间的增量。以握手和后续最快的样本估算基础延迟，无需对时。超过基准的等待时间达到 100 ms 即丢弃重复，主循环在注入前再次检查截止时间。若延迟持续偏高且稳定至少 500 ms，重新估算基准，以适应休眠和网络切换。另以每 10 ms 一个、最多积累 10 个的额度限制突发，防止握手本身也遇到拥塞。
- 合成器按物理键码记录已实际按下的键、原始 keysym、通道标识和键盘进入焦点的序号。只允许 XKB `key_repeats` 为真且不属于修饰键或锁定键的按键。不同连接可各自长按不同键。失焦后即使回到同一窗口，原序号也已失效。释放清除对应键，座位重置清除全部记录。
- [Smithay 的输入路径](https://github.com/Smithay/smithay/blob/3d3f9e359352d95cffd1e53287d57df427fcbd34/src/input/keyboard/mod.rs#L273-L295)对重复的按下仍会更新 XKB。因此合成器只向当前焦点客户端的键盘资源发送重复事件，保持按键和修饰键状态，直到真实释放。代理使用已有的显式按下和释放序列，浏览器终端走独立的 WebSocket。
- 当前 Smithay 发布的座位为 v9。首次绑定前复用它的处理器发布 v10，使用 [Wayland v10 的 repeated 状态](https://github.com/wayland-mirror/wayland/blob/main/protocol/wayland.xml#L2660-L2699)。[Chromium 146](https://github.com/chromium/chromium/blob/146.0.7680.153/ui/ozone/platform/wayland/host/wayland_keyboard.cc#L401-L435) 据此设置 `KeyboardEvent.repeat`。v4–9 缺少该状态，为兼容 [GTK 3](https://github.com/GNOME/gtk/blob/3.24.33/gdk/wayland/gdkdevice-wayland.c#L2140-L2248) 和 [WebKitGTK](https://github.com/WebKit/WebKit/blob/webkitgtk-2.50.4/Source/WebKit/UIProcess/API/glib/KeyAutoRepeatHandler.cpp#L25-L46)，发送同键的第二次 `pressed`。这超出了 Wayland 对已按下键的约束，旧版 Chromium 也可能报告 `repeat=false`。v4 之前无法关闭客户端计时器，合成器不再额外发送重复。
- 旧页面缺少长按信号。合成器仅为旧页面最后按下的可重复键保留 200 ms 延迟和 40 ms 周期，先排空输入再检查到期时间，不补发错过的周期。这样可同时服务新旧页面，避免切换整个座位的计时器。

本地无服务端回归使用 `node --test scripts/key_repeat_test.mjs scripts/clipboard_test.mjs`。真实应用回归只在测试机执行，需要可用的 Wayland Chrome、WebKitGTK、GTK 3 开发文件、`pkg-config` 和 C 编译器。

```sh
CHROME_BIN=/usr/bin/google-chrome IVNC_BIN=target/debug/ivnc node scripts/key_repeat_smoke.mjs
```

脚本在 Chrome、WebKitGTK 和 GTK 文本框中比较按键事件，另在 Chrome 中延后释放、连续点按并暂存重复消息来模拟阻塞。默认模拟旧页面，设置 `LEGACY_IVNC_BIN` 可用包含旧前端且支持应用共享的旧版二进制验证双向跨版本远程连接。真实限速、断网和抖动需在网络测试环境另测。

---

## 5. 配置

### 5.1 配置文件格式 (TOML)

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
basic_auth_password = "mypasswd"

[encoding]
target_fps = 30
max_fps = 60

[audio]
enabled = true
sample_rate = 48000
channels = 2
bitrate = 128000

[webrtc]
enabled = true
tcp_only = true
video_codec = "h264"
video_bitrate = 8000
hardware_encoder = "auto"
keyframe_interval = 60
pipeline_latency_ms = 50
candidate_from_host_header = true
# public_candidate = "1.2.3.4:8008"
```

### 5.2 环境变量

| 变量名 | 描述 |
|--------|------|
| `XDG_RUNTIME_DIR` | PulseAudio/PipeWire socket 目录（音频必需） |
| `PULSE_SOURCE` | 指定 PulseAudio 音频源 |
| `IVNC_ENCODER` | 编码器选项 |
| `IVNC_FRAMERATE` | 帧率或帧率范围 |
| `IVNC_AUDIO_ENABLED` | 启用音频 |
| `IVNC_UI_*` | UI 配置（值后加 `\|locked` 可锁定） |

---

## 6. 参考资料

- [Smithay](https://github.com/Smithay/smithay) - Wayland 合成器库
- [str0m](https://github.com/algesten/str0m) - Sans-I/O WebRTC 库
- [GStreamer](https://gstreamer.freedesktop.org/) - 多媒体框架
- [RFC 4571](https://tools.ietf.org/html/rfc4571) - RTP over TCP framing

---

*文档版本: 2.0*
*最后更新: 2026-02-16*
