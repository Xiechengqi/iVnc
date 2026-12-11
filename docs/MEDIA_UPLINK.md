# 麦克风与摄像头上行

浏览器本机的麦克风和摄像头可以传给远程应用使用。音频视频通过既有 WebRTC 连接上行，由接收该会话的进程（应用 worker 或桌面主进程）解码后注入虚拟设备，远程应用把它们当作普通硬件设备使用。

## 使用

- 底部工具栏的麦克风、摄像头按钮控制采集。点击开启后，采集自动跟随当前目标：选中共享／远程应用时传入该应用，回到桌面窗口时传入桌面会话。
- 切换应用时设备自动转移到新的活跃应用，后台应用收不到音频和画面。
- 再次点击按钮停止采集并立即释放本机设备（浏览器标签上的采集指示随之熄灭）。
- 首次开启时浏览器会请求权限；拒绝后按钮显示错误状态，可以再次点击重试。
- 采集状态不持久化：刷新页面后默认关闭，需要重新点击开启。

## 浏览器要求

- `getUserMedia` 需要安全上下文：HTTPS 或 `localhost`/`127.0.0.1` 访问。通过 HTTP 局域网 IP 访问时浏览器不提供设备接口，按钮提示不可用。生产部署应使用 HTTPS（反向代理或 TLS）。
- Safari 同一时间只允许一个标签页采集；其他标签占用设备时当前采集会停止。
- 摄像头编码使用 VP8（RFC 7742 强制要求，所有 WebRTC 浏览器都支持）；浏览器忽略编码偏好时（如 Safari 倾向硬件编码）服务端回退解码 H.264，官方镜像已包含 `openh264dec` 与 `h264parse`，自建环境需安装 `gstreamer1.0-plugins-bad`。

## 服务端要求

### 麦克风

无需额外系统依赖。每个应用 worker 的私有 PulseAudio 中预建 `ivnc_mic` 空声卡，上行音频写入该声卡，应用从其 monitor 源录音；worker 内默认录音源即 `ivnc_mic.monitor`。桌面会话首次使用时通过 `pactl` 惰性创建同名空声卡；只有当系统不存在真实麦克风（现有源全是 monitor）时才把它设为默认录音源，不抢占真实设备。

### 摄像头

摄像头依赖 `v4l2loopback` 内核模块（OBS 虚拟摄像头同款）：

```sh
modprobe v4l2loopback video_nr=10 card_label="iVnc Camera" exclusive_caps=1
```

- 服务端进程能找到标签为 `iVnc Camera`（或其他 loopback 特征）的设备时自动使用；`IVNC_CAMERA_DEVICE=/dev/videoN` 可显式指定。
- 设备不存在且有权限时服务端自动尝试上述 `modprobe`；失败则摄像头注入静默停用，其余功能不受影响。
- 应用视角是普通 `/dev/videoN` 摄像头，编码为浏览器 VP8 解码后的实时画面，帧率 30。
- Docker 部署需要在宿主机加载模块并把设备传入容器（如 `--device /dev/video10`）。内核升级后 DKMS 会自动重建模块；开启 Secure Boot 的主机需要签名。
- 设备是宿主机全局资源：同一用户同时只能有一路写入（最后写入者生效），多浏览器标签同时开摄像头会相互抢占，属于已知限制。

## 架构

```text
浏览器 getUserMedia → sendonly transceiver（免重协商 replaceTrack）
  → 既有 ICE-TCP WebRTC 连接（SRTP，有序无丢包）
  → str0m rtp_mode Event::RtpPacket
  → GStreamer：RTP 重装 → depay → 解码（opusdec/vp8dec/…）
  → pulsesink device=ivnc_mic / v4l2sink device=/dev/videoN
```

- 上行音视频与下行画面共用同一条 PeerConnection，不增加端口或通道；远程应用 gateway 的透传转发天然覆盖上行方向。
- 采集路由在客户端完成：只有活跃目标的 iframe 被指令采集，其他视图释放设备；权限预热在顶层页面点击手势内完成，同源 iframe 不再需要自己的用户手势。
- RTP 走 TCP 无需抗丢包；管线用 leaky queue 解耦，渲染慢不会阻塞 WebRTC 会话循环。

## 隐私模型

- 采集永远由用户显式开启，默认关闭，不跨刷新持久化。
- 只有当前活跃应用收到音频画面；切走即转移，断开即释放。
- 服务端解码注入不经磁盘、不留存媒体内容。

验证：`node scripts/media_uplink_smoke.mjs` 使用 Chromium 虚拟设备端到端覆盖协商、采集、服务端解码、loopback 实时帧和释放流程。
