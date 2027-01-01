# iVnc 协议规范

## 1. 概述

本文档定义了 iVnc 服务端与浏览器客户端之间的通信协议。iVnc 使用 WebRTC 进行低延迟视频/音频流传输，通过 DataChannel 传输输入事件和控制消息。

传输层基于 str0m Sans-I/O WebRTC 库，所有媒体和数据通道均通过 ICE-TCP 传输（RFC 4571 帧格式），HTTP/WebSocket 信令/ICE-TCP 共享同一端口。

下文的有序 `input` 通道在完整桌面页使用 `desktop` 标签，以接收[本机应用通知](REMOTE_APPS.md#应用通知)。旧客户端、内嵌视图和预览仍用 `input`。应用 worker 不提供通知，无论通道标签为何。

## 2. 连接建立

### 2.1 信令端点

```
ws://{host}:{port}/webrtc
wss://{host}:{port}/webrtc  (TLS)
```

默认端口：8008

### 2.2 连接流程

```
Client                                          Server
   │                                               │
   │─────────── HTTP GET /webrtc ──────────────────▶│
   │◀────────── WebSocket Upgrade ─────────────────│
   │                                               │
   │─────────── SDP Offer (JSON) ──────────────────▶│
   │                                               │
   │◀────────── SDP Answer (JSON) ─────────────────│
   │                                               │
   │═══════════ ICE-TCP 连接 (同端口) ═════════════│
   │                                               │
   │◀────────── DTLS/SRTP 握手 ────────────────────│
   │                                               │
   │◀══════════ Video RTP (H.264/VP8) ═════════════│
   │◀══════════ Audio RTP (Opus) ══════════════════│
   │═══════════ Mic RTP (Opus, 可选) ══════════════▶│
   │═══════════ Camera RTP (VP8/H.264) ════════════▶│
   │◄─────────► DataChannel (SCTP/DTLS) ──────────►│
   │                                               │
```

1. 浏览器并行请求 `/auth/session`、当前视图的 `ui-config` 和 `ws-config`。主桌面记下 `ws-config` 的页面标识 `ui_version`。各视图通过自己的 `ws-config` 获取可选的 `uplink` 对象。只有 `v=1` 才启用协商。对象中的 `audio` 和 `video` 各含 `codecs` 数组和 `reason`，并提供 `remote`、`camera` 模式和可选的 `application` 显示名。
2. WebSocket 打开后，浏览器依次发送兼容消息 `HELLO <peer_id>` 和 `SESSION 0`，随即创建并发送 SDP offer。服务端按顺序处理，`HELLO` 和 `SESSION_OK` 回应无需等待，也不会触发第二次协商。保留两段 recvonly 下行，按双方能力交集分别增加无轨道的 sendonly 麦克风、摄像头。缺少能力或版本未知时只保留下行。可选协商失败时最多重试一次纯下行。屏幕格式不兼容时保留显式错误。
3. 服务端返回包含 TCP passive candidate 的 SDP answer。按每段的 MID、方向和已接受 PT 独立确定收发能力。浏览器在同端口完成 ICE-TCP、DTLS/SRTP 和有序 input DataChannel 握手。
4. 开启采集时通过当前连接的 input 通道请求目标设备。网关只转发媒体，由来源端验证策略、授予独占写权限并单播响应。麦克风与摄像头独立仲裁。隔离模式下，`ws-config` 中的视频能力表示可协商的格式，节点在处理 `start` 时才分配。池中节点均被占用时返回 `busy`，释放后可用新 id 重试。

上行请求使用 `uplink,` 后接 JSON。每个连接内同类通道的 start 使用严格递增的正整数 id，stop 沿用相应 id。新的连接重新申请，不得跨连接复用授权。

```text
uplink,{"v":1,"kind":"audio","id":1,"action":"start"}
{"type":"uplink","data":{"v":1,"kind":"audio","id":1,"state":"granted","reason":""}}
{"type":"uplink","data":{"v":1,"kind":"audio","id":1,"state":"live","reason":""}}
uplink,{"v":1,"kind":"audio","id":1,"action":"stop"}
{"type":"uplink","data":{"v":1,"kind":"audio","id":1,"state":"released","reason":""}}
```

`kind` 可为 `audio` 或 `video`。收到 `granted` 后浏览器才调用 `replaceTrack`，服务端按接收流的 MID 和 PT 匹配 RTP。首个缓冲写入后返回 `live`。临时故障返回 `retrying`，最多自动重建两次。`error` 为终态，`reason` 可为 `policy`、`busy`、`stale`、`codec`、`device`、`plugin`、`decode`、`write` 或 `timeout` 等。停止后封锁入队，释放完设备再回复。连接结束、撤权、控制通道关闭会取消授权。授权后约 8 秒未建立管线、运行中约 4 秒无包或 5 秒无写入也会回收。详见[媒体上行](MEDIA_UPLINK.md)。

视频格式只从本次 SDP 实际接受的 media payload 中选择，不能使用全局 codec 能力列表猜测 PT。H.264 要求 Constrained Baseline、packetization-mode=1，输出为 8-bit 4:2:0；实际尺寸、帧率和码率不得超过接收 level。公共流按当前接收者共同能力适配，不兼容的 offer 返回 `SESSION_ERROR`（详情包含 `IVNC_VIDEO_UNSUPPORTED`）。前端将连接建立和首帧播放分开报告，详细行为见 [视频兼容与 Review](SAFARI_VIDEO_REVIEW.md)。

屏幕视频的 offer 若包含 `http://www.webrtc.org/experiments/rtp-hdrext/playout-delay`，answer 在对应的媒体段使用对端分配的 `extmap` ID。下行视频 RTP 包将最小、最大播放延迟都设为 0，建议接收端解码后立即显示。未提供该扩展时沿用原有协商和发送流程。音频包不带此指示。

### 2.3 同端口复用

HTTP、WebSocket 信令和 ICE-TCP 共享同一端口（默认 8008）。服务端通过 TCP 连接的首字节自动区分协议类型：

- HTTP 方法首字母（`G`/`P`/`H`/`D`/`O`/`C`）→ Axum HTTP 路由
- 其他字节 → ICE-TCP 数据包 → SessionManager

## 3. WebRTC 信令协议

### 3.1 信令消息格式

WebRTC 信令使用 JSON 格式通过 WebSocket 传输。

#### 3.1.1 Offer 消息

客户端发送 SDP Offer：

```json
{
  "type": "offer",
  "sdp": "v=0\r\no=- ..."
}
```

#### 3.1.2 Answer 消息

服务端返回 SDP Answer：

```json
{
  "type": "answer",
  "sdp": "v=0\r\no=- ...",
  "session_id": "session-abc123"
}
```

服务端内部用 ICE-lite，answer 不声明 `a=ice-lite`，让 Chrome 尽早发送 `USE-CANDIDATE`。各媒体段的 `setup:actpass` 和 `setup:passive` 都应答 `active`，由服务端发起 DTLS。明确的 `setup:active` 应答 `passive`。DTLS 客户端分配偶数 SCTP 流号，另一端分配奇数流号。

网页使用的信令格式为 `{"sdp":{"type":"answer","sdp":"…"},"input_ms":7300}`。`input_ms` 取自实际接收输入的进程，网关原样转发。

## 4. DataChannel 消息格式

### 4.1 通用格式

所有 DataChannel 文本消息均为 UTF-8，使用逗号 `,` 分隔字段：

```
{message_type},{field1},{field2},...
```

二进制消息用于文件上传。

### 4.2 文件上传

浏览器检查**接收文件的视图**的 `ws-config`，应用视图使用 `/app-view/{token}/ws-config`。`upload_ack: 1` 表示支持下述协议，是否允许上传由接收端在每次请求时检查。请求、二进制块和回复都走同一条可靠有序的 `input` 通道。回复只发给上传连接。

每个连接一次传一个文件。页面为每次 `start` 分配新的非零 `u32` 编号，首次请求用 `resume: true` 申请续传。以下示例上传 3 字节的文件。

| 方向 | 消息 | 含义 |
|---|---|---|
| 页面 → 服务端 | `upload,{"action":"start","id":7,"name":"dir/a.txt","size":3,"resume":true}` | 相对于上传目录的文件路径和字节数，允许 0 |
| 服务端 → 页面 | `upload,{"id":7,"status":"accepted","resume":"54c1aa56-a450-4812-b694-dafafe1657bd","written":0}` | 目标已检查，可以从指定位置发送数据。续传令牌由服务端随机生成 |
| 页面 → 服务端 | `02 00 00 00 07 61 62 63`（十六进制） | 二进制前缀 `0x02`，4 字节大端编号，随后是文件数据 |
| 服务端 → 页面 | `upload,{"id":7,"status":"progress","written":3}` | 累计成功写入的文件字节数，不含消息头 |
| 页面 → 服务端 | `upload,{"action":"end","id":7}` | 所有字节已确认，空文件收到 `accepted` 即可结束 |
| 服务端 → 页面 | `upload,{"id":7,"status":"done","written":3}` | 大小匹配，临时文件已刷新并原子重命名为目标文件 |

进度可以合并，通常每 5 ms 最多一次，写完最后一块可立即回复。`written` 只统计写入临时文件的字节数，只有 `done` 表示成功。页面可发送 `upload,{"action":"abort","id":7}` 取消。服务端失败时回复 `upload,{"id":7,"status":"failed","reason":"write_failed"}`。编号缺失或无效时用 0 报错。已结束文件的迟到数据、结束和取消消息不会影响当前文件。

**断线与续传。** 页面保留文件、队列和已显示的百分比。通道恢复后发送 `upload,{"action":"start","id":8,"name":"dir/a.txt","size":3,"resume":"54c1aa56-a450-4812-b694-dafafe1657bd"}`。服务端重新检查上传权限。令牌、原始文件名、大小和上传目录都匹配时，新请求接管临时文件，即使旧连接仍在。页面从 `accepted.written` 处继续读取，重新估计发送窗口和往返时间。若文件已发布，服务端直接重发 `done`。令牌未知、过期或信息不匹配时按新上传处理，返回新令牌和 `written: 0`。尚未收到首个 `accepted` 时重复首次请求。

断开或 30 秒没有写入进展时，服务端将已写入数据的临时文件保留 10 分钟，空临时文件直接清理。每个进程最多保留 16 个暂停文件和 256 条完成记录，分别淘汰最早的一条。过期和正常关机都会清理临时文件。页面连续 10 分钟未恢复连接时，当前和排队文件均以 `disconnected` 结束。暂停中取消时，页面在重连后先发送该文件的续传请求和对应的 `abort`，再发送下一个文件。关闭视图或页面会结束队列。

新旧协议均在开始和最终重命名前检查目标。目标可以不存在，已有目标必须是可写且只有一个硬链接的普通文件。上传期间原文件保持可用，只有成功时才会被替换。替换结果保留原文件的权限位（`& 0777`），新文件为 `0600`。失败、取消或被新上传取代时只清理本次上传的临时文件。

**容量检查。** 可续传协议允许大于 512 MiB 的文件。接收端在接受大文件前用目标目录的 `fstatvfs` 检查当前用户可用空间（`f_bavail × f_frsize`），扣除尚未写入的字节数后至少要剩余 1 GiB。较小文件无需预留空间。

| `reason` | 含义 |
|---|---|
| `disabled` | 配置禁止上传 |
| `too_large` | 旧协议的文件超过 512 MiB |
| `no_space` | 大文件不满足空间预留条件，或写入时遇到 `ENOSPC` |
| `invalid_name` | 文件名或相对路径无效，或名称超过文件系统长度限制 |
| `invalid_request` | 编号、操作或大小无效 |
| `create_failed` | 上传目录不可用、初次目标检查失败或无法创建临时文件 |
| `write_failed` | 写入、刷新、最终检查或重命名失败 |
| `size_mismatch` | 数据超出声明长度，或结束时长度不足 |
| `aborted` | 客户端取消 |
| `replaced` | 新的上传请求取代了未完成的文件 |
| `stalled` | 30 秒没有写入进展 |

**兼容旧版本。** 旧页面的 `start` 不含 `resume`，服务端仍返回原格式的 `accepted`。旧服务端忽略新字段。收到不带令牌的 `accepted` 时页面沿用原来的断开和超时处理，单文件上限为 512 MiB。

服务端仍接收 `FILE_UPLOAD_START:<相对路径>:<字节数>`、前缀为 `0x01` 的二进制块、`FILE_UPLOAD_END:<相对路径>` 和 `FILE_UPLOAD_ERROR:<说明>`，兼容旧辅助通道上的数据块。此协议不要求窗口，也没有写入回执。接收端未声明 `upload_ack: 1` 时，新页面使用旧协议，直接在有序的 `input` 通道上发送，提示无法确认保存结果。旧服务端不接受空文件。

### 4.3 文件下载

来源视图的 `ws-config` 返回 `download: 1` 时显示下载按钮。主桌面使用根路径，应用视图使用 `/app-view/{token}/` 前缀，远程中继使用 B 的 `/remote/v1/apps/{id}/data/` 前缀和该应用的 Bearer 令牌。来源服务器的 `[input].file_transfers` 决定是否开放。旧来源或未启用时隐藏入口。

- `GET api/downloads` 返回 `{"files":[{"id":"YS50eHQ","name":"a.txt","size":3,"modified":1760000000000}],"folders":false,"truncated":false}`。大小单位为字节，修改时间为 Unix 毫秒。按修改时间倒序，最多 200 项。`folders` 表示存在子目录，`truncated` 表示还有更早的文件。
- 主桌面的上传目录项没有 `app` 字段。本机桌面应用的文件另带 `app`（应用 ID）和 `label`（应用名）。应用视图只提供自身 `Downloads` 顶层的文件，不接受 `app` 参数。
- 文件就绪时通过可靠数据通道发送 `download,{"count":1,"file":{...}}`，`file` 格式同列表项。多文件用 `{"count":3,"file":null}`，点击提示打开列表。提示不重放。只有观看时才用 inotify 监视目录，按重命名事件识别上传，文件至少 700 ms 未变化才提供。忽略隐藏文件、临时后缀、空文件、无效 UTF-8 文件名、软链接、硬链接和非普通文件。
- `GET` 或 `HEAD api/downloads/file?id=<id>`。仅主桌面下载应用文件时追加 `&app=<app>`。`id` 是单个 UTF-8 文件名的无填充 base64url 编码。服务器固定目录后独立检查文件，不接受路径。附件使用 `application/octet-stream`、`filename*`、`nosniff` 和 `no-store`，不压缩。文件不经过数据通道。
- 返回 `Content-Length`、强 `ETag` 和 `Accept-Ranges: bytes`。支持单个 `Range: bytes=start-end`、`bytes=start-` 或 `bytes=-count`，成功为 206，非法或越界为 416 和 `Content-Range: bytes */总长度`。`If-Range` 与当前 ETag 不一致时返回 200 和完整新版本。传输中读取失败或版本变化会断开连接。
- 每一跳按需读取，不限制文件大小或总时间。等待来源响应或下一块数据超过 30 秒会中断。TCP 未确认数据连续 60 秒没有进展时可断开，用 Range 续传。中继只转交范围请求头，校验来源的版本、长度和范围，重新生成附件响应头。列表等 JSON 文档仍有 30 秒总超时和 1 MiB 上限。

## 5. 服务端消息 (Server → Client via DataChannel)

### 5.1 光标消息 `cursor`

传输鼠标光标状态变化。

**格式:**
```
cursor,{json_data}
```

**JSON 结构:**
```json
{
    "override": "default"
}
```

`override` 值为 CSS cursor 名称：`default`, `pointer`, `text`, `move`, `none` 等。

**示例:**
```
cursor,{"override":"text"}
cursor,{"override":"none"}
```

常规 SHM 位图光标使用 `cursor,{"handle":1,"curdata":"<base64 PNG>","hotx":3,"hoty":4}`。`hotx` 和 `hoty` 是 PNG 内的像素坐标。可选的 `scale` 表示每个逻辑像素对应的位图像素数。省略时使用当前桌面缩放，旧服务端未提供桌面缩放时按 1 处理。

PNG 每边最多 128 像素。按桌面缩放绘制会超限时，服务器按最长边计算能容纳的最大倍率，等比缩放位图和热点，并发送实际倍率。例如 48×24 逻辑像素的光标在 2.75 倍桌面上使用 128×64 的 PNG，逻辑热点 (9, 6) 对应以下报文。

```text
cursor,{"handle":1,"curdata":"<base64 PNG>","hotx":24,"hoty":16,"scale":2.6666666666666665}
```

浏览器按位图倍率将尺寸和热点还原为 CSS 像素。支持 `image-set` 或 `-webkit-image-set` 时保留 PNG 分辨率，否则用画布缩小后再设置光标。1 倍位图仍直接使用原 PNG。旧页面可忽略新增字段。逻辑尺寸本身超过 128×128、无法读取的格式、变换或裁剪仍回退为 `default`。命名光标也可由 cursor-shape 协议产生。

### 5.2 剪贴板消息 `clipboard`

远端文本回传携带内容、合成器 revision 和来源：

```text
clipboard,{"content":"SGVsbG8=","revision":12,"origin":"remote"}
```

`origin` 为 `remote` 或 `browser`。浏览器写入的回声不再次写本机剪贴板。客户端仍接受旧的 `clipboard,{base64}`。大文本通过 `clipboard_start,{"mime":"text/plain","revision":12,"origin":"remote"}`、`clipboard_data,{base64}` 和 `clipboard_finish` 传输；中间块没有 base64 padding。

开启二进制剪贴板后，同次复制可回传纯文本、HTML 和 PNG 的多种表示。`clipboard_start` 的 JSON 元数据增加 `formats: [{"mime":"text/plain","size":5},{"mime":"text/html","size":12}]`，保留 revision 和 origin。各表示按 formats 顺序拼接为一个不超过 16 MiB 的传输体，沿用 data/finish 分块；所有表示绑定同一次 selection revision。只有纯文本时仍使用原格式。

### 5.3 任务栏消息 `taskbar`

传输窗口列表，以及以应用标签显示在工具栏中的应用。

**格式:**
```
taskbar,{json_data}
```

**JSON 结构:**
```json
{
    "windows": [
        {
            "id": 0,
            "window_key": "8cbe9f16-bacf-4bf2-9c7b-2ee67e3b0efa",
            "title": "Terminal",
            "app_id": "org.gnome.Terminal",
            "display_name": "Terminal",
            "focused": true,
            "managed_app_id": "terminal-app",
            "managed_app_name": "Terminal",
            "name_revision": 2,
            "can_rename": true
        },
        {
            "id": 1,
            "window_key": "558cd650-995d-46ba-a1e2-330b2bd4ae91",
            "title": "Files",
            "app_id": "org.gnome.Nautilus",
            "display_name": "Files",
            "focused": false,
            "managed_app_id": null,
            "managed_app_name": null,
            "name_revision": null,
            "can_rename": false
        }
    ],
    "apps": [
        {
            "id": "a1b2c3",
            "name": "Chrome",
            "name_revision": 1,
            "can_rename": true,
            "kind": "shared",
            "status": "running",
            "preview_supported": true
        },
        {
            "id": "d4e5f6",
            "name": "remote-demo",
            "name_revision": 0,
            "can_rename": true,
            "kind": "remote",
            "status": "connected",
            "preview_supported": true
        }
    ],
    "ordered_ids": ["terminal-app", "a1b2c3", "d4e5f6"],
    "order_revision": 12
}
```

`windows` 是当前视图合成器中的窗口（含最小化窗口）。`apps` 是不在主合成器中绘制、需要通过应用视图打开的应用：

| 字段 | 说明 |
|------|------|
| `id` | 应用 ID，与 `/api/apps` 相同 |
| `name` | 显示名称 |
| `name_revision` | 本实例为此应用保存的名称版本，与排序版本独立 |
| `can_rename` | 应用本身是否允许改名，客户端还须检查控制台及内嵌视图权限 |
| `kind` | `shared` 为本实例在独立运行环境中运行的桌面应用，包括未开启共享的应用。`remote` 为本实例已启动的远程应用 |
| `status` | `shared` 为 `starting` 或 `running`；`remote` 为 `/api/apps` 的 `remote_state`（`connecting`、`connected`、`starting`、`stopped`、`not_ready`、`auth_required`、`incompatible`、`unreachable`） |
| `preview_supported` | 来源支持多应用预览。对远程应用取自已鉴权的 `/remote/v1/apps/{id}/info`，省略字段的旧来源继续使用单窗口 |
| `unread` | 本机应用的未读通知数。只发给完整桌面页，为零时省略 |

通知正文通过独立消息 `notification,{"app":"a1b2c3","key":"…","count":1,"latest":{"id":1,"title":"…","body":"…"},"closed":[]}` 一次性发送。`key` 标识本次运行，`count` 为本批新增条数，`latest` 可为空，`closed` 列出已关闭的通知 ID。页面用 `notification,{"visible":["a1b2c3"]}` 报告可见的本机应用，隐藏时发空数组。操作回传 `app`、`key`、`id` 及 `action`（`open`、`dismiss` 或 `expire`）。

任务栏消息另含 `ordered_ids`（本实例完整应用展示顺序）和 `order_revision`（持久化排序版本）。`windows` 中的 `managed_app_id` 为关联的应用 ID，无法关联时为 `null`；它与 Wayland `app_id` 的桌面类名不同。客户端将普通窗口与 `apps` 按同一应用顺序合并。同一应用的多个窗口保留组内顺序。`id` 是当前窗口列表下标，其他窗口关闭后可能变化；`window_key` 是窗口生命周期内不变的 UUID，窗口关闭后失效。新客户端应使用 `focus-key` 聚焦，旧客户端仍可使用 `focus`。排序 API 和合并规则见 [工具栏与排序](TOOLBAR.md)。

关联的普通窗口还包含 `managed_app_name`、`name_revision`、`can_rename`；未关联时前两项为 `null`，`can_rename` 为 `false`。原始 `title` 保持窗口自己的标题。名称元数据由后台应用监视器缓存，主合成循环不读取数据库。

排序、名称或窗口关联变化、`apps` 变化时以及每个新 DataChannel 打开时重发整条消息；即使没有流式应用，名称变化也触发广播。客户端保留较新版本的名称，避免旧 API 或 DataChannel 快照覆盖改名结果。应用运行环境（worker）内的 `apps` 始终为空数组。客户端在 `status` 为 `running`（`shared`）或 `connected`（`remote`）时才打开视图。

只有 worker 在同一条快照内附带布尔值 `window_seen`，表示本次运行是否曾出现窗口。这样刷新、重连、第二个浏览器和远程访问者都能从首次推送区分“尚未打开”和“已关闭”，无需另发请求。旧版缺少此字段时，视图只在本次连接看到过窗口后才提示关闭。

本机 `/api/apps` 的 `window_ready` 表示当前是否有窗口。worker 在初始化及有无窗口发生变化时写入私有快照，管理进程按请求读取并核对启动代次，快照缺失、无效或过期时返回 `null`。

### 5.4 统计消息 `stats`

传输性能统计信息（每秒发送一次）。

**格式:**
```
stats,{json_data}
```

**JSON 结构:**
```json
{
    "fps": 30.0,
    "bandwidth": 2500000,
    "total_frames": 1800,
    "total_bytes": 45000000
}
```

### 5.5 Ping 消息

服务端定期发送 keepalive。

**格式:**
```
ping
```

### 5.6 Pong 消息

响应客户端的 ping。

**格式:**
```
pong
```

### 5.7 画面送达探测与网络状态

客户端在有序的 `input` 通道声明支持探测后，服务端只在该连接上发送以下消息。

```
probe,42
network,{"delay_ms":185,"kbps":1700,"reduced":true,"input_ms":8300}
```

- 收到能力声明后先发一次 `probe`，计入声明前已发送的视频。首次回执只覆盖控制消息时，视频仍受初始预算限制。视频探测跟在帧末包之后，首次视频探测和恢复关键帧后的探测可立即发送，其他视频探测通常至少间隔 32 ms。等待回执时约 250 ms 可补发一次新序号。序号为十进制无符号 32 位整数，允许回绕。
- `network` 每秒一次。`delay_ms` 估算从帧末包进入发送缓冲到浏览器收到探测的时间，单位毫秒。用探测往返时间减去近期最小往返时间的一半，等待中的探测也提供延迟下界。该数值包含中继和排队时间，不含浏览器解码、显示时间。还没有有效测量时为 `null`。
- `kbps` 是公共视频编码器当前采用的 kbit/s。`reduced` 表示该值因网络自适应而低于配置和协商能力允许的目标值。工具栏按 ICE 往返时间与画面延迟中较大者判断网络等级，同时保留丢包和抖动判断。旧服务端没有此消息时沿用原有判断。

## 6. 客户端消息 (Client → Server via DataChannel)

### 输入时效检查

服务端在网页信令的 answer、`input_capabilities` 和每秒的 `network` 中发送 `input_ms`，表示本进程启动以来的单调毫秒数。浏览器收到采样时记录 `arrived = performance.now()`，用首个采样初始化时钟偏移 `offset = input_ms - arrived`。后续每次按 `offset = max(offset - forget, input_ms - arrived)` 更新，其中 `forget = (arrived - 上次 arrived) × 0.0002`。这样优先采用下行延迟最小的采样，旧值按 200 ppm 衰减以跟随时钟漂移。休眠期间页面时钟若停走，唤醒后的首个新采样可立即调高偏移。

用输入发生时的 `performance.now()` 计算 `stamp = floor(performance.now() + offset)`。例如首次收到 `input_ms=8300` 后经过 900 ms 按键，即使控制通道稍后才打开，也发送 `live,9200,kd,97`。

有序的 `input` 通道用 `live,<stamp>,<原消息>` 包装键盘、鼠标、滚动、文本和粘贴提交等输入。没有采样时沿用原格式，换连接时清除旧采样。释放所有按键的 `kr`、事务取消和文件数据不受此期限限制。

服务端按 `max(0, 当前单调毫秒数 - stamp)` 估算输入年龄，其中包含上行耗时和采样的下行基础延迟，允许两端时钟略有漂移。时间戳无效或延迟达到 3500 ms 时丢弃输入并清除该连接的按键和鼠标按钮状态。通过检查的 `krep` 仍须满足按键重复的时限。

### 6.1 鼠标移动 `m`

**格式:**
```
m,{x},{y},{buttonMask},{unused}
```

**字段:**
| 字段 | 类型 | 描述 |
|------|------|------|
| x | i32 | X 坐标 (像素) |
| y | i32 | Y 坐标 (像素) |
| buttonMask | u32 | 按键位掩码 (bit0=左, bit1=中, bit2=右) |
| unused | i32 | 保留字段 |

buttonMask 变化时自动合成按键按下/释放事件。

**示例:**
```
m,512,384,0,0
m,512,384,1,0    # 左键按下（buttonMask bit0 = 1）
m,600,400,1,0    # 拖拽中
m,600,400,0,0    # 左键释放
```

### 6.2 鼠标按键 `b`

**格式:**
```
b,{button},{pressed}
```

**字段:**
| 字段 | 类型 | 描述 |
|------|------|------|
| button | u8 | 按键编号 (0=左, 1=中, 2=右) |
| pressed | u8 | 状态 (0=释放, 1=按下) |

**示例:**
```
b,0,1    # 左键按下
b,0,0    # 左键释放
```

### 6.3 鼠标滚轮 `w`

**格式:**
```
w,{dx},{dy}
```

**字段:**
| 字段 | 类型 | 描述 |
|------|------|------|
| dx | i32 | 水平滚动量 |
| dy | i32 | 垂直滚动量 (正=向下, 负=向上) |

**示例:**
```
w,0,-120   # 向上滚动
w,0,120    # 向下滚动
```

协商 `scroll_pixels` 后，使用 `w2,dx,dy` 发送可带小数的 CSS 像素增量。滚轮、触控板和触摸滚动都沿用原校准，120 CSS 像素对应 10 个 Wayland 连续轴单位。旧 `w` 仍使用原来的轴单位。两种消息均不乘除桌面缩放。

AI 操作按桌面截图的物理像素指定滚动量。注入时先将两个分量各除以桌面缩放，再生成 Wayland 轴事件。纯水平滚动使用滚轮事件，非零的 `v120` 保留方向且绝对值至少为 1。

### 6.4 键盘事件 `k`、`kd`、`ku`、`krep`

**格式:**
```
k,{keysym},{pressed}
kd,{keysym}
ku,{keysym}
```

**字段:**
| 字段 | 类型 | 描述 |
|------|------|------|
| keysym | u32 | X11 KeySym 值 |
| pressed | u8 | 状态 (0=释放, 1=按下) |

`kd`、`ku` 分别等价于 `k` 的按下和释放。服务端将十进制 X11 keysym 转换为 xkb keycode（evdev + 8）注入 Wayland 合成器。按下和释放始终通过可靠有序的 `input` DataChannel 发送，沿用原来的消息顺序和格式，不受重复事件的过期和限速规则影响。

**常用 KeySym 值:**
| 键 | KeySym (十六进制) |
|----|-------------------|
| a-z | 0x61-0x7A |
| A-Z | 0x41-0x5A |
| 0-9 | 0x30-0x39 |
| Space | 0x20 |
| Enter | 0xFF0D |
| Backspace | 0xFF08 |
| Tab | 0xFF09 |
| Escape | 0xFF1B |
| Shift_L/R | 0xFFE1/0xFFE2 |
| Control_L/R | 0xFFE3/0xFFE4 |
| Alt_L/R | 0xFFE9/0xFFEA |
| Super_L/R | 0xFFEB/0xFFEC |
| F1-F12 | 0xFFBE-0xFFC9 |
| Arrows | 0xFF51-0xFF54 |

**示例:**
```
k,97,1     # 'a' 按下
k,97,0     # 'a' 释放
k,65507,1  # Ctrl 按下
k,97,1     # 'a' 按下 (Ctrl+A)
k,97,0     # 'a' 释放
k,65507,0  # Ctrl 释放
```

#### 浏览器按键重复 v1

每次打开控制通道，页面先清除旧能力，再依次发送前两条消息。支持此协议的服务端在收到有效声明后对该通道停用旧版重复计时，收到 `_input,1` 时返回第三条消息。

```text
_key_repeat,1,1300
_input,1
{"type":"input_capabilities","data":{"scroll_pixels":1,"key_repeat":1,"input_ms":7300}}
```

只有收到当前通道的数字 `key_repeat: 1` 后，页面才为已按下的实体键转发浏览器标有 `event.repeat` 的 keydown。格式为 `krep,{keysym},{ms}`，沿用首次按下时转换后的 keysym。声明和重复消息中的时间均为页面的 `Math.floor(performance.now())`，单位为毫秒。一次长按可产生以下消息。

```text
kd,97
krep,97,2100
krep,97,2140
ku,97
```

服务端只接受同一通道在当前焦点按下且仍保持的可重复键。修饰键、锁定键、未知键和无效消息不会触发重复。声明时间用于估算初始延迟，额外排队达到 100 ms 的重复会被丢弃，合成器等待时间也计入。粘贴阻塞期间页面直接跳过重复。输入法提交、移动端编辑键及屏幕键盘继续使用原有文本或成对按键消息。

旧页面只发 `_input,1` 时，服务端不报告 `key_repeat`，并为旧输入保留 200 ms 后每秒 25 次的重复。旧服务端忽略 `_key_repeat`，新页面只发送原有按下和释放。任一端为旧版时，仍可能因释放延迟而重复。

### 6.5 文本输入 `t`

通过 IME 提交的文本，向当前焦点客户端已启用的 zwp_text_input_v3 实例发送 commit_string，done 使用该实例当前 commit 序号。客户端未启用此协议或单次文本超过 48 KiB 时，使用绑定实际焦点的有序 Ctrl+V 事务回退，后续输入等待交付结束。

**格式:**
```
t,{text}
```

**示例:**
```
t,你好世界
```

### 6.6 剪贴板 `cw`

浏览器剪贴板内容发送到远程应用。

**格式:**
```
cw,{base64_text_data}
```

**示例:**
```
cw,SGVsbG8gV29ybGQh
```

#### 可靠粘贴 `paste` v1

使用输入 DataChannel，能力及确认只回到请求连接：

```text
paste,{"type":"hello"}
clipboard_caps,{"version":1,"enabled":true,"max_bytes":16777216,"chunk_bytes":12288,"mime_types":["text/plain"]}
paste,{"type":"start","id":1,"size":5,"shortcut":"ctrl-v","target":0}
paste,{"type":"chunk","id":1,"data":"SGVsbG8="}
paste,{"type":"commit","id":1}
paste_ack,{"id":1,"status":"applied","revision":12}
```

`id` 在同一连接中递增，`size` 为 UTF-8 字节数（允许 0），`target` 是当前窗口 ID 或 null。快捷键可为 `ctrl-v`、`ctrl-shift-v`、`shift-insert`。每块最多 12 KiB 原始字节，完整长度与 UTF-8 校验通过后才允许执行；start 绑定实际 surface，窗口关闭/替换不会把已开始的粘贴转给新窗口。

可选扩展：`mime_types` 在二进制剪贴板开启时声明 `text/plain`、`text/html`、`image/png`；运行时切换开关会向已连接客户端广播更新能力。客户端只向声明支持的服务器发送 start 的 `formats: [{mime, size}, ...]`。此时 size 为所有表示的总字节数，chunk 传送按 formats 顺序拼接的原始内容；最多三种、不得重复，总大小仍为 16 MiB。服务端校验长度、类型、文本 UTF-8 和 PNG 签名，不接纳文件 URI。旧请求省略 formats，仍按纯文本处理；非法或未经开启的类型返回 `invalid_formats`。关闭开关后，正在传输或等待执行的富文本事务也会被拒绝。

`paste,{"type":"cancel","id":1}` 取消尚未执行的操作。重复 ID 被拒绝；操作期限为 30 秒，断线失效。`applied` 在 selection 设置、按键派发、应用请求的数据写入管道并关闭写端后返回，不能当作应用完成插入的确认。其他状态包括 `duplicate`、`disabled`、`limit`、`invalid_request`、`invalid_chunk`、`invalid_content`、`unknown_request`、`expired`、`superseded`、`cancelled`、`unavailable`、`no_focus`、`focus_changed`、`delivery_failed`（管道写入失败或超过 10 秒）、`busy`（同一 seat 的另一次事务尚未完成交付）。客户端不得根据超时自动重放粘贴。

旧 `cw` 等文本协议保留，应用后广播；新前端连接旧服务器时提示升级，不降级为有竞态的跨端粘贴。详细语义与测试见 [CLIPBOARD.md](CLIPBOARD.md)。

### 6.7 显示状态与客户端工作区

客户端发送 `_display,1` 请求协议 1 的权威状态，服务端返回 `display,{json}`。物理桌面尺寸或界面缩放改变时，`revision` 递增一次并广播状态。编码降级只改变 `encoded`，不影响版本或应用窗口。示例报文如下。

```text
display,{"protocol":1,"runtime":"e423cbee-a19e-4d66-9b84-aea19d0ac71f","revision":4,"base":{"width":1920,"height":1080,"scale":1.0},"fit":"phone_01","desktop":{"width":1600,"height":1000},"scale":2.0,"encoded":{"width":1280,"height":800},"locked":false,"pending":null,"last_error":null}
```

`runtime` 是本次运行的标识，重连保持不变，应用重新启动会更换。`base` 为启动时选定或由控制台保存的基础设置。`fit` 为当前临时适配的设备标识，使用基础设置时为 `null`。仅 `fit` 或 `base` 发生变化也会广播，不递增指针使用的 `revision`。旧服务端缺少 `base` 时，浏览器沿用旧版手动修改行为，不自动调整。

`desktop` 为物理像素，`scale` 为每个 Wayland 逻辑像素对应的物理像素数，旧服务端缺失时按 1 处理。更改期间 `pending` 为目标 `{width,height,scale}`，顶层字段仍是生效中的值。上例的逻辑桌面是 800×500，中心输入为 `i,4,m,800,500,0,0`。`text_input.data.cursor` 的 `[x,y,width,height]` 使用桌面物理像素。位图光标的实际倍率和热点见 [光标消息](#51-光标消息-cursor)。

协商后，指针消息采用 `i,<revision>,<原 m/m2/b/w/w2 消息>`，位置和相对位移均使用桌面物理像素。服务端在入队和消费时拒绝过期版本。无包装的旧指针消息仍按当前视频像素换算为桌面坐标。客户端在版本变化时释放输入，等待新视频帧后恢复指针操作，即使编码尺寸相同也要等待。

客户端发送 `_viewport,{"width":1280,"height":764,"dpr":2,"mode":"fit"}` 仅报告本地工作区。客户端独立选择 `fit`（完整等比居中）或 `fill`（完整画面横纵分别拉伸），两者均在 toolbar 上方显示，无需查看区域滚动。历史 `native` 偏好与模式控制消息迁移为 `fill`；旧 `r,1920x1080` 等消息被忽略，不再改变共享桌面。

桌面尺寸和缩放通过现有控制台认证及访问策略保护的 `GET/PUT /api/console/display` 管理。PUT 支持以下三种操作。

| 请求体 | 操作 |
| --- | --- |
| `{"width":1600,"height":1000,"revision":4,"scale":2}` | 保存基础设置，清除当前适配。兼容旧请求，省略缩放保留当前值。 |
| `{"width":780,"height":1448,"scale":2,"fit":"phone_01","revision":5}` | 临时适配，基础设置和配置文件保持不变。 |
| `{"base":true,"revision":6}` | 直接应用服务端的当前基础设置，清除适配，不写配置文件。 |

`fit` 只接受 8–64 个 ASCII 字母、数字、下划线或连字符。设备标识由浏览器随机生成，保存在本地存储中，存储受限时只在本页使用。它不授予权限。缩放范围 1–3，四舍五入至 1/120，逻辑尺寸至少 320×200。版本冲突或请求待处理返回 409，锁定返回 423，范围错误返回 400。附加 `?app_id=<id>` 可选择本机正在运行的任一桌面应用，无需开启共享。管理器只向当前应用进程发布的端点转发请求，未运行或端点未就绪时返回 409。远程应用、后台应用和未知 ID 返回 400。应用视图和共享页面无此管理权限。完整参数、管理范围、启动优先级、事务及兼容行为见 [显示适配](DISPLAY_ADAPTATION.md)。

### 6.8 键盘重置 `kr`

重置共享座位上由人操作的按键、鼠标按钮及按键重复状态，保留代理自行管理的按键。控制连接断开时沿用相同的释放规则，未操作过座位的预览断开不会重置其他人的输入。页面失焦、隐藏或切换视图时清除本地按键，恢复后只有新的按下能开始长按。

**格式:**
```
kr
```

### 6.9 窗口焦点 `focus`

切换焦点到指定窗口。

最小化窗口仍保留在 taskbar.windows 中，并携带 `minimized:true`。focus 会恢复整个显式父子窗口组、约束恢复位置到当前桌面，并激活其子窗口；xdg parent / xdg-foreign 子窗口不额外显示工具栏入口。同进程但没有协议父子关系的窗口各自保留入口。

**格式:**
```
focus,{window_id}
```

稳定窗口标识支持按 `taskbar.windows[].window_key` 聚焦，避免窗口列表下标在关闭或重排后指向其他窗口。无效或已关闭的标识不会改变焦点；旧 `focus,{window_id}` 保持兼容。

```text
focus-key,{window_key}
```

### 6.10 窗口关闭 `close`

关闭指定窗口。

**格式:**
```
close,{window_id}
```

### 6.11 Pong 响应 `pong`

响应服务端的 ping 消息。

**格式:**
```
pong
```

### 6.12 运行时设置 `SETTINGS`

动态调整服务端参数。

**格式:**
```
SETTINGS,{json_data}
```

### 6.13 客户端统计

**格式:**
```
_f,{fps}                    # 客户端渲染帧率
_l,{latency_ms}             # 客户端延迟
_arg_fps,{fps}              # 请求目标帧率
_stats_video,{json}         # WebRTC 视频统计
_stats_audio,{json}         # WebRTC 音频统计
_client_activity,{json}     # 页面可见性、焦点与输入活动
```

`_client_activity` 报告页面可见性、焦点和输入。可见的只读预览报告 `visible: true, focused: false, preview: true`，在心跳有效期间持续参与画面调度。页面隐藏或某视图不在当前工作区时报告 `visible: false`。所有连接均空闲时，服务端让合成器进入空闲。消息省略 `preview` 时使用该连接原有状态，新连接默认使用单窗口状态。

### 6.14 画面探测能力与回执

```
_probe,1
_echo,42
```

客户端在 `input` 通道打开时发送 `_probe,1`。收到 `probe,42` 时直接在同一通道回送 `_echo,42`，页面隐藏、暂停播放或尚未解码时也要立即回复。无需客户端时钟。服务端仅接受本连接待确认的序号，一次回执同时确认此前的探测。

协商了数据通道的连接在能力声明前只发送首幅画面。控制通道打开 500 ms 后仍未声明能力，或未协商数据通道时，视频只受本地发送缓冲限制。声明后，首次确认视频前的在途预算最多为 48 KiB，允许发完已开始的帧。等待任意回执（含首次回执）期间，连续 2 秒没有进展将暂停发送新视频帧，保留码率限制和带宽估计，`delay_ms` 继续反映等待时间。画面静止时也会补发新序号，后续有效回执可一并确认丢失回执所覆盖的数据。静止期间没有待确认的探测时保留已有容量估计。

## 7. 消息序列图

### 7.1 正常会话流程

```
Client                                          Server
   │                                               │
   │─────────── WS: SDP Offer ─────────────────────▶│
   │◀────────── WS: SDP Answer ────────────────────│
   │                                               │
   │═══════════ ICE-TCP + DTLS 握手 ═══════════════│
   │                                               │
   │◀══════════ Video RTP (H.264) ═════════════════│
   │◀══════════ Audio RTP (Opus) ══════════════════│
   │                                               │
   │◄──────────► DataChannel Open ─────────────────│
   │                                               │
   │◀────────── taskbar,{"windows":[...]} ─────────│
   │◀────────── cursor,{"override":"default"} ─────│
   │                                               │
   │                 [用户输入]                      │
   │─────────── m,512,384,0,0 ─────────────────────▶│
   │─────────── k,97,1 ────────────────────────────▶│
   │─────────── k,97,0 ────────────────────────────▶│
   │                                               │
   │                 [心跳保活]                      │
   │◀────────── ping ──────────────────────────────│
   │─────────── pong ──────────────────────────────▶│
   │                                               │
   │◀────────── stats,{...} ───────────────────────│
   │                                               │
```

### 7.2 剪贴板同步流程

```
Client                                          Server
   │                                               │
   │           [远程应用复制]                        │
   │                                               │
   │           Wayland client → new_selection()     │
   │           → clipboard_pending_mime (延迟)      │
   │           → request_data_device_client_selection│
   │           → 非阻塞 pipe 读取                   │
   │                                               │
   │◀────────── clipboard,{content,revision,origin} ─│
   │                                               │
   │           [浏览器粘贴到远程]                    │
   │                                               │
   │─────────── paste,start/chunk/commit ─────────▶│
   │                                               │
   │           → set_data_device_selection()        │
   │           → paste shortcut                     │
   │           → Wayland client reads via           │
   │             send_selection()                   │
   │           → asynchronous pipe write + EOF       │
   │◀────────── paste_ack,applied ───────────────────│
   │                                               │
```

### 7.3 窗口管理流程

```
Client                                          Server
   │                                               │
   │           [新窗口打开]                         │
   │◀────────── taskbar,{"windows":[...]} ─────────│
   │                                               │
   │           [切换窗口焦点]                       │
   │─────────── focus,1 ───────────────────────────▶│
   │◀────────── taskbar,{"windows":[...]} ─────────│
   │                                               │
   │           [关闭窗口]                           │
   │─────────── close,0 ───────────────────────────▶│
   │◀────────── taskbar,{"windows":[...]} ─────────│
   │                                               │
```

## 8. 错误处理

### 8.1 协议错误

当收到无效 DataChannel 消息时，服务端记录日志但不断开连接：

```
debug!("Session {} DC parse error: {}", session.id, e);
```

### 8.2 连接断开

- 服务端通过 ping/pong 机制检测连接活性（15 秒间隔，45 秒超时）
- TCP 连接关闭时自动清理会话
- 主桌面与同源应用视图共用一组可达性检查。页面可见且已连接时约每 9 秒完成一次同源 `/health` WebSocket 握手，降低 Chrome 延迟后续握手的风险。快速拒绝时只重试 `GET /clients`，请求阻塞时可并行探测一个 WebSocket。信令和终端握手期间暂停探测。`/health` 无需登录，服务端升级后立即关闭，不收发业务消息，不创建信令或媒体会话。
- 任一检查成功即可恢复持续静默或已断开的连接。升级成功只表示链路可用，登录和页面标识仍由 `/clients` 确认。若已有请求在途，页面继续在后台等待该响应。控制通道静默时可再发 `_input,1` 请求回复。超时和重试规则见[连接恢复](DESIGN.md#连接恢复)。
- WebSocket 关闭码 1000、1001 也可能来自服务重启。主桌面的信令关闭时仍可保留活跃的媒体连接。应用视图的媒体中继随信令结束。管理员断开指定连接时只向该连接发送 `force_disconnect,<id>`，收到后停止自动重试。
- 页面只比较主实例的 `ui_version`。若启动时无法取得该值，使用 `/clients` 首次返回的有效值作为基准。应用视图的 `ws-config` 可来自远端，不能用它判断主实例的页面是否更新。标识缺失或相同均不刷新。标识不同且可写入标签页记录时，只有顶层页面自动刷新，同一对标识最多一次。登录失效以服务端的认证响应为准，例如附带 `X-IVNC-Auth: required` 的 401。

## 9. HTTP 端点

| 端点 | 方法 | 说明 |
|------|------|------|
| `/` | GET | Web 界面（嵌入式前端资源） |
| `/webrtc` | GET (WS) | WebRTC 信令 WebSocket |
| `/terminal/ws` | GET (WS) | Web 终端接入、输入及输出回放 |
| `/health` | GET 或 WebSocket 升级 | 普通请求返回健康检查 JSON。同源 WebSocket 用于定期握手和断线期间的可达性检查 |
| `/metrics` | GET | Prometheus 指标 |
| `/clients` | GET | 需要登录时校验会话，返回 WebRTC 会话数 `webrtc_sessions` 和嵌入页面标识 `ui_version` |
| `/ui-config` | GET | UI 配置 |
| `/ws-config` | GET | 服务版本 `version`、嵌入页面标识 `ui_version`、WebSocket 端口、传输配置、媒体上行、文件上传和下载能力 |
| `/api/downloads` | GET | [当前视图的最近文件](#43-文件下载) |
| `/api/downloads/file` | GET、HEAD | 下载单个附件，支持断点续传 |

浏览器使用 HttpOnly Cookie 会话；HTTP API 与内部 worker 兼容显式 Basic Auth（可配置）。认证、CSRF、登录与退出接口见 [网页登录与会话](AUTHENTICATION.md)。远程应用接口继续使用独立的应用级认证。

嵌入的 JS、CSS、HTML、JSON、SVG 和 WASM 按 `Accept-Encoding` 协商 gzip，响应带 `Vary: Accept-Encoding`。文件名带内容哈希的静态资源使用 `Cache-Control: private, max-age=31536000, immutable`。固定文件名的静态资源用 `private, no-cache`，强 ETag 取实际响应字节的 SHA-256。访问检查通过且 `If-None-Match` 匹配时返回 304。HTML、`sw.js`、会话、动态接口、认证失败和 404 响应禁止存储。

桌面和应用视图共用主实例根路径下的脚本。应用的 `ws-config`、`ui-config`、`api/render-status` 和信令仍在 `/app-view/{token}/` 下。运行时文档中继向工作进程和远端实例转发 `Accept-Encoding` 和 `If-None-Match`，保留 `Content-Encoding`、`ETag`、`Vary` 和 304 状态，仍使用 `no-store`。

### 9.1 Web 终端

每次升级 `/terminal/ws` 都经登录和同源检查。会话 ID 不放在 URL 中。控制消息使用 JSON 文本帧，位置按 PTY 原始输出字节累计，从 0 开始，指向下一字节。

| 方向 | 消息 | 含义 |
|------|------|------|
| 页面 → 服务端 | `{"type":"attach","id":null,"offset":0,"owner":"…"}` | 10 秒内发送的首条消息。`owner` 是页面加载时在内存中生成的随机标识，复制标签页不会相同。无 ID 时接回最近断开的会话或新建。已有 ID 时按 ID 接入，未知与过期 ID 均新建。刷新从 0 开始，原页面续接使用已解析的位置。自动重试另带上一次的 `previous` 连接序号；序号过期时只有相同 `owner` 能替换自己的半开连接，其他页面会被拒绝，防止抢回已被接管的会话。 |
| 服务端 → 页面 | `{"type":"ready","id":"…","generation":2,"shell":"/bin/sh","start":10,"replay":80,"modes":null}` | 从 `start` 开始，至 `replay` 之前为回放。两段分帧发送。没有已有文本的页面从 0 接入时，服务端最多截取末尾约 256 KiB，并在完整 UTF-8 字符和控制序列边界开始；仍有文本的页面按自己的位置完整续接。`modes` 为 null 时延续当前解析状态。字符串（含空串）表示开头有省略，先复位、显示一次本地化提示并写入该模式串。 |
| 服务端 → 页面 | 二进制帧 | 前 8 字节是该帧结束位置（无符号 64 位大端），其余为最多 32 KiB 原始输出。 |
| 页面 → 服务端 | `{"type":"ack","offset":80}` | 通常以 xterm 解析后的位置累计确认。页面隐藏且自身未解析积压低于 8 MiB 时，可在字节到达时提前确认，避免服务端暂停前台输出；超过该积压后仍只在解析后确认。断线续传位置始终使用已解析位置，确认不得倒退。重复、倒退、超出已发送位置的确认不推进窗口。未确认上限 112 KiB，回放与实时输出共用。 |
| 页面 → 服务端 | `{"type":"input","data":"ls\r"}` 或二进制帧 | 文本按 UTF-8 写入 PTY。xterm 的二进制鼠标报告直接写入。WebSocket 消息最大 16 MiB；每个会话尚未写入 PTY 的输入最多保留 16 MiB，超过即关闭连接。 |
| 页面 → 服务端 | `{"type":"resize","cols":100,"rows":30}` | 接入后发送一次，之后随尺寸变化发送。限制为 20–400 列、5–160 行。 |
| 双向 | `{"type":"ping"}`、`{"type":"pong"}` | 服务端每 15 秒发 ping，页面立即回 pong。40 秒内没有 pong 或 ack 即断开。 |
| 服务端 → 页面 | `displaced`、`full` | `type` 分别表示被接管、会话已满。页面暂停自动重试，等待用户操作。 |
| 服务端 → 页面 | `{"type":"error","detail":"…"}` | 终端启动失败，等待用户重试。`detail` 包含失败原因（最多 300 个字符）。页面会在重试提示下方以纯文本显示该原因。 |
| 服务端 → 页面 | `{"type":"exit"}` | shell 已退出，页面重新连接以启动新 shell。 |

注销或撤权会关闭对应的 WebSocket。单用户实例保留已断开的 PTY，下一次登录可以接回。保留及回收规则见 [Web 终端](TERMINAL.md)。

---

*文档版本: 2.0*
*最后更新: 2026-02-16*

## 应用级远程共享

使用方式与部署边界见 [远程桌面应用](REMOTE_APPS.md)。`/api/` 管理接口使用所在实例的管理认证，`/remote/v1/` 接口使用访问密码或 B 签发的会话令牌。

### 管理接口

`POST /api/apps` 创建本地桌面应用时可附加 `creation_id`，值为小写、带连字符的 UUID v4；成功时该值就是返回的 `app.id`。省略时仍由服务端生成 ID，原有调用方式不变。无效标识或对其他应用类型使用该字段返回 `app_creation_invalid`；标识已存在时返回 409（`app_creation_exists`），不会更新已有应用。客户端可通过 `GET /api/apps/{creation_id}` 核实丢失响应的创建结果，不能只按应用名称判断是否属于本次创建。

桌面应用始终独立运行。创建和更新请求仍可传布尔字段 `independent_runtime`：省略或传 `true`/`false` 都保存为 `true`，非布尔值返回 `independent_runtime_invalid`。更新成功返回保存的 `independent_runtime`（桌面应用为 `true`）和 `restart_required`。桌面应用更新时省略 `env_vars` 会保留原值，传 `null` 可清空。

桌面应用支持 `desktop_preset` 为 `custom`、`chrome` 或 `web`。使用 `{"app_type":"desktop","desktop_preset":"web","name":"工作台","url":"https://example.org/"}` 创建[网页应用](WEB_APPS.md)，默认 `web_engine` 为 `webkitgtk`，由 iVnc 创建独立窗口。设为 `chrome` 时使用 Chrome 应用模式，可传生成模式的 `chrome_config`。修改已有网页应用时省略 `web_engine` 保留原引擎。服务端生成 `exec_command`，无效网址返回 HTTP 400 与 `desktop_url_invalid`。

WebKitGTK 的创建和更新请求支持 `web_config`。省略时保留，传 `null` 清除所有设置，传对象按字段合并。切换到 Chrome 或自定义命令会移除 WebKitGTK 设置。完整配置只通过管理接口 `GET /api/apps/{id}` 获取。列表和本机工具栏仅暴露图标版本 `icon_version`，用 `GET /api/apps/{id}/icon?v=<version>` 读取 PNG，未配置时返回 404。远程共享接口不转发配置或图标。

| `web_config` 字段 | 格式及边界 |
| --- | --- |
| `user_agent` | 至多 512 个可打印 ASCII 字符，空串或 `null` 恢复默认 |
| `icon` | 原始 PNG 的标准 Base64，无数据 URL 前缀。原图至多 256 KiB、1024 × 1024，保存时等比缩放到 96 × 96 范围内并重新编码。`null` 移除 |
| `navigation_origins` | `null` 不限制，`[]` 仅允许启动来源，可另列至多 32 个 HTTP(S) 来源。每个来源最多 512 字节，允许末尾的单个斜杠 |
| `css`、`js` | 各至多 64 KiB UTF-8，空串或 `null` 清除。仅在启动来源的主视图顶层文档生效 |
| `block_ads` | 布尔值，默认 `false`，启用内置广告域名过滤 |

新增或修改非空 JS，或跨来源改网址并保留跳转限制、CSS 或 JS 时，请求顶层必须携带 `confirm_web_origin`，值为新网址的规范来源，例如 `https://example.org`。确认缺失或不匹配时返回 HTTP 400 和 `web_origin_confirmation`。其余配置错误码包括 `web_agent_invalid`、`web_icon_invalid`、`web_origins_invalid`、`web_config_invalid`。配置变更在下次启动时生效，图标可以即时更新。

当前工作进程的 `ws-config` 返回 `web_navigation: 1` 表示支持网页导航。其他值或缺失视为不支持。仅当前活动的可交互视图使用既有 input 通道发送成对的 `kd` 和 `ku`，对应 F5、Alt+← 或 Alt+→。没有新增可执行网页代码的消息。WebKitGTK 视图的 `uplink.audio`、`uplink.video` 在策略允许时仍返回空编码列表和 `reason: "webOrigin"`，见[设备权限](MEDIA_UPLINK.md#webkitgtk-网页应用)。

首次添加时的远程访问配置仍通过两个现有接口串行保存：先创建应用，再 `PUT /api/apps/{id}/sharing`。创建成功后应保留应用 ID；共享保存失败时重试同一个应用的配置，不能再次创建。应用配置与共享策略分库存储，此流程不提供跨库原子提交。创建和保存共享设置都不会自动启动应用。

`GET /api/apps` 的每一项在原有字段之外包含：

| 字段 | 适用 | 说明 |
| --- | --- | --- |
| `status` | 全部 | `running`、`starting`（独立运行环境尚未就绪）、`stopped`、`crashed`；CLI 应用另有 `missing`、`installed`、`not_file`、`not_executable`、`invalid_path` |
| `independent_runtime` | 桌面应用 | 始终为 `true`。保留该字段以兼容旧客户端 |
| `sharing` | 桌面应用 | `{"enabled": bool, "restart_required": bool}`。桌面应用启动时进入独立运行环境。若当前进程仍在主桌面，`restart_required` 为 `true`；应用停止时为 `false` |
| `started` | 远程应用 | 是否已启动（连接）。与本机应用的运行状态一起保存，下次启动 iVnc 时恢复，不限停机时长 |
| `autostart` | 后台、桌面和远程应用 | 原有的随 iVnc 启动偏好，远程应用同样支持：每次 iVnc 启动时自动启动（连接）；通过创建和更新应用接口设置 |
| `remote_state` | 远程应用 | `disconnected`（未启动）、`connecting`、`connected`、`starting`（B 的应用已开启共享，运行环境仍在启动；不是错误，就绪后自动连接）、`stopped`（B 的应用未运行）、`not_ready`（B 需重启应用）、`auth_required`（密码错误或旧连接）、`incompatible`（协议版本不一致）、`unreachable` |
| `remote_detail` | 远程应用 | 状态说明的英文文本 |
| `remote_detail_code` | 远程应用 | 状态说明的错误码，取值同错误响应的 `code`（如 `remote_refused`、`remote_auth_failed`、`remote_app_stopped`）；没有说明时为 `null` |
| `remote_detail_params` | 远程应用 | 错误码的参数，同错误响应的 `params`；没有参数时为 `null` |

| 接口 | 说明 |
| --- | --- |
| `POST /api/apps/{id}/start` \| `stop` \| `restart` | 远程应用：`start` 标记为已启动并连接，`stop` 取消启动并关闭本实例中该应用的全部视图；不影响 B 的进程 |
| `GET /api/apps/{id}/sharing` | 桌面应用的远程访问设置，见下文 |
| `PUT /api/apps/{id}/sharing` | 修改远程访问设置，见下文 |
| `POST /api/apps/{id}/view` | 为本机独立运行的应用或已启动的远程应用创建视图，返回 `{"url": "/app-view/{token}/", "name": "..."}`；每个页面为每个应用申请自己的令牌，一个令牌只允许一个连接 |
| `POST /api/remote/test` | 请求体 `{"url", "password"}`，用连接地址和访问密码验证连接，返回 B 的 `info`（名称、`status` 为 `running`/`starting`/`stopped` 等、`ready`），或错误响应 |
| `HEAD /app-view/{token}/` | 检查视图令牌。恢复时若 HTTP 仍阻塞，可直接用原令牌建立信令连接。200 可用，410 失效，409 本地运行环境代次变化或已不可用。检查不占用媒体连接 |
| `POST /app-view/{token}/close` | 关闭视图及其信令和媒体 |

`/api/apps`、`/api/remote/`、`/remote/v1/` 和应用视图接口的 JSON 错误响应为 `{"error": "...", "code": "...", "params"?: {...}}`。`error` 是原有的英文说明，iVnc CLI 和脚本读取它；`code` 是稳定的 snake_case 错误码，如 `app_name_exists`、`share_password_length`、`remote_url_not_share`、`remote_not_started`，无法归类的内部错误（数据库、文件读写等）为 `internal`；`params` 是说明中的动态部分，如 `name`、`status`，其中 `detail` 是无法翻译的底层说明，如网络错误的完整原因。控制台按 `code` 以界面语言显示，把 `detail` 附在后面；不认识的错误码显示通用文本并附上英文原文。

`GET /api/apps/{id}/sharing` 返回：

```json
{
    "enabled": true,
    "password_set": true,
    "password": "解密后的访问密码",
    "password_viewable": true,
    "share_path": "/remote/v1/apps/{id}",
    "restart_required": false
}
```

`password` 只在 `password_viewable` 为 `true` 时返回明文，否则为 `null`；从旧版本升级的密码只有校验值，此时 `password_set` 为 `true`、`password_viewable` 为 `false`。

`PUT /api/apps/{id}/sharing` 请求体 `{"enabled": bool, "password"?: string}`，省略或留空 `password` 时保留原密码。成功返回 `{"ok": true, "revoked": bool, "restart_required": bool}`：`revoked` 表示因关闭共享或修改密码而断开了远程会话。没有设置过密码时开启共享（`share_password_required`）、密码长度不在 8–256 字节（`share_password_length`）等错误返回 4xx 和错误响应。

### B 的远程接口

| 接口 | 说明 |
| --- | --- |
| `POST /remote/v1/apps/{id}/authenticate` | 请求体 `{"password"}`，换取仅绑定此应用和当前策略版本的短期会话令牌；按来源地址限流 |
| `GET /remote/v1/apps/{id}/info` | 持 Bearer 令牌读取名称、状态、`ready`/`detail`（是否需重启应用）、节点身份、协议版本与 `preview_supported` |
| `GET /remote/v1/apps/{id}/socket` | 持 Bearer 令牌建立中继信令 WebSocket |
| `GET /remote/v1/apps/{id}/data/{path}` | 仅允许 `ui-config`、`ws-config`、`api/render-status`、`api/downloads` 和 `api/downloads/file`。附件也支持 HEAD。仅可[下载共享应用的文件](#43-文件下载) |
| `DELETE /remote/v1/apps/{id}/session` | 持 Bearer 令牌结束该会话令牌；A 的“测试连接”用完即调用，不占用每个应用的会话名额 |

响应为 `{"protocol", "node_id", "app_id", "name", "token"}`。令牌只保存在 B 的内存中，空闲 12 小时后失效；每个应用的令牌数有上限，超出时只淘汰该应用最旧的令牌。B 关闭共享或修改密码时策略版本递增，已签发的令牌立即失效，使用它们的信令、媒体和文件下载同时结束；A 收到 401 后用保存的密码重新认证。协议版本不一致时 A 显示 `incompatible`。

以下旧接口已删除：`/api/desktop/services`、`DELETE /api/apps/{id}/sessions/{session}`、`DELETE /api/apps/{id}/grants/{grant}`、`DELETE /remote/v1/apps/{id}/credential`，以及运行环境的 `/app/files*`。

### 应用视图信令

应用视图沿用 SDP 信令协议，所有连接都可以发送输入、剪贴板、上传和本地工作区报告，没有控制权消息。实际桌面尺寸由来源实例管理员管理，视图连接不能通过 DataChannel 修改。结束消息 `{"ivnc_revoked":true,"reason":"revoked|stopped|replaced"}` 要求客户端停止当前视图的自动重连。`revoked` 表示共享关闭或密码修改，`stopped` 表示应用停止（包括 A 停止远程应用），`replaced` 表示另一连接接管同一个视图令牌。普通关闭不发送这条消息。

ICE-TCP 通过已授权 SDP 中的 ICE ufrag 路由，仍需完成运行环境的 ICE/DTLS 握手。信令与媒体均绑定同一应用和运行代次，应用重启不复用旧媒体会话。

### 内嵌视图（postMessage）

桌面页面把应用标签以同源 iframe 打开：`/app-view/{token}/?embed=1`。内嵌视图在画面上显示播放与重连提示。父页面负责工具栏、网络徽标、读屏播报和访问结束提示。双方只处理 `event.origin === location.origin` 且 `event.source` 为对方窗口的消息，发送时也指定同源。

父页面 → iframe：

| 消息 | 说明 |
| --- | --- |
| `{type: "ivnc-view-active", active: bool, visible?: bool, preview?: bool, muted?: bool}` | `active` 表示输入归属，`visible` 表示播放可见性，`preview` 表示该视图仅供预览。布尔字段 `muted` 允许父页面在合看时静音。省略 `visible` 时跟随 `active` |
| `{type: "ivnc-unmute"}` | 页面已获得用户手势，可以播放声音 |
| `{type: "ivnc-upload", files: File[]}` | 把文件上传到该应用 |
| `{type: "ivnc-ime"}` | 切换输入法模式 |

iframe → 父页面（每条消息另带 `view: <iframe 的 pathname>`，父页面据此忽略已被替换的视图）：

| 消息 | 说明 |
| --- | --- |
| `{type: "ivnc-download", data: {count, file}}` | 当前应用的文件已就绪，父页面按该应用的视图地址生成下载链接 |
| `{type: "ivnc-view-ready"}` | iframe 已安装消息监听；父页面随即重发当前的 `ivnc-view-active`，用户已选中过该标签时再发 `ivnc-unmute`。iframe `load` 时发出的同类消息可能早于监听而丢失 |
| `{type: "ivnc-view-state", state: "connecting" \| "connected" \| "ended", playback?: string, reason?: string}` | `playback` 含播放状态或重连状态 `offline`、`reconnecting`。`ended` 报告终止原因 |
| `{type: "ivnc-view-window", view: string, state: "waiting" \| "missing" \| "closed" \| null}` | 当前视图的窗口提示，`null` 清除提示。父页面核对视图路径并根据当前标签和权限决定可用操作 |
| `{type: "ivnc-ime-state", active: bool}` | 输入法模式变化 |
| `{type: "ivnc-edge-hover"}` | 指针到达底边，用于显示未固定的工具栏 |
| `{type: "ivnc-reopen"}` | 网关通过 410 或 409 确认原令牌失效，请父页面立即申请新令牌并重新打开 |

应用标签或合看覆盖桌面时，桌面页面在自身的 `_client_activity` 中报告 `visible: false`，切回窗口标签时恢复可见。合看使用现有应用视图并将画面静音，进入单窗口后该应用接收输入。

控制台页面（桌面页面中的 iframe）在用户启动应用后向父页面发送 `{type: "ivnc-app-started", id}`。未打开合看时，桌面页面在该应用的标签出现后切换过去。
