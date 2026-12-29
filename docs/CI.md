# 持续集成与本地验证

GitHub Actions 使用两个工作流，分别发布二进制文件和 Docker 镜像。UI、浏览器交互以及包含页面操作的端到端测试在本地执行。除非用户明确要求，后续功能实施和整体 review 不再添加自动或手动的 Actions UI 测试入口。

## 工作流范围

| 工作流 | 触发方式 | 任务 |
| --- | --- | --- |
| `Build and Release` | 每次推送到 `main` 或手动触发 | 检查 Docker 参数转发、容器 DNS、APT 失败处理和镜像构建判断逻辑，构建二进制文件并更新 `latest` Release |
| `Build Docker Image` | 每天北京时间 02:17 或手动触发 | 定时按需构建，手动触发时始终构建，镜像推送到 GHCR 和 Docker Hub |

定时任务在 GHCR 和 Docker Hub 中分别比较 `latest` 和 `sha-<当前提交 SHA 的前 7 位>` 的镜像摘要。只有两个仓库中这两个标签的摘要都非空且在各自仓库内一致，才跳过构建。标签缺失或查询失败都会触发构建。

没有新提交且镜像已同步时，定时任务不会重建镜像。如需更新 Chrome 或基础镜像，请在 Actions → Build Docker Image → Run workflow 手动触发，或运行 `gh workflow run docker-image.yml`。

前端生产构建仍执行 `npm ci` 和 `npm run build`，这两个命令没有配置执行 UI 测试的生命周期钩子。本地测试脚本、npm 测试命令、Playwright 和 `ws` 开发依赖保留。发布镜像中的浏览器用于产品运行。

`Web client regression` 和 `Remote application runtime smoke` 已移除并在 GitHub 上禁用，既有运行记录保留供追溯。

## 本地验证

按改动范围选用现有命令：

```sh
npm --prefix web/ivnc ci
npm --prefix web/ivnc exec -- playwright install chromium webkit
npm --prefix web/ivnc run test:toolbar
npm --prefix web/ivnc run test:hover-preview
npm --prefix web/ivnc run test:viewport
npm --prefix web/ivnc run test:mobile-input
npm --prefix web/ivnc run test:ime
npm --prefix web/ivnc run test:settings
npm --prefix web/ivnc run test:file-download
npm --prefix web/ivnc run test:overlay-layout
npm --prefix web/ivnc run test:scroll
npm --prefix web/ivnc run test:app-sharing
npm --prefix web/ivnc run test:chrome-preset
npm --prefix web/ivnc run test:clear-data
npm --prefix web/ivnc run test:proxy-url
node --test scripts/media_capture_test.mjs scripts/video_playback_test.mjs scripts/viewport_test.mjs scripts/clipboard_test.mjs
node scripts/gesture_navigation_smoke.mjs
# 麦克风/摄像头上行端到端（需要 v4l2loopback 设备与 google-chrome；Chromium 虚拟设备自动授权）
IVNC_BIN=target/debug/ivnc node scripts/media_uplink_smoke.mjs
# 真实工作进程读取 440 Hz 和动态画面，测试隔离、占用、切换、远程撤权
# 需要空闲且命名为 iVnc Camera 的 loopback、私有挂载命名空间、PulseAudio 和 Chrome
# 单节点时，旧应用保持读取会阻止新应用占用，关闭读取后可在同一连接重试
IVNC_BIN=target/debug/ivnc node scripts/media_worker_smoke.mjs
UPLINK_H264=1 IVNC_BIN=target/debug/ivnc node scripts/media_worker_smoke.mjs
# 双节点时，旧应用保持读取期间新应用可直接使用第二个节点
IVNC_CAMERA_DEVICES=/dev/video10,/dev/video11 UPLINK_H264=1 IVNC_BIN=target/debug/ivnc node scripts/media_worker_smoke.mjs
# 可选的双路持续采样，同时检查输入响应和工作进程资源
UPLINK_SOAK_SECONDS=120 IVNC_BIN=target/debug/ivnc node scripts/media_worker_smoke.mjs
npm --prefix web/ivnc run build
cargo build --features tls
# 单独验证 WebKitGTK 网页应用，管理器和应用的 PATH 中均无 Chrome
IVNC_BIN=target/debug/ivnc python3 scripts/app_session_smoke.py --web-only
# 以下三项使用 Playwright Chromium 操作 iVnc 客户端，服务器上的应用使用 WebKitGTK
# 需要 openssl、可用的 WebKit 沙箱和独立桌面环境。下载确认需要 WebKitGTK 2.40+
IVNC_BIN=target/debug/ivnc node scripts/web_app_smoke.mjs
# 连续跳转、视频画面、表单内容、原生确认、前进与后退
IVNC_BIN=target/debug/ivnc node scripts/web_app_single_window_smoke.mjs
IVNC_BIN=target/debug/ivnc node scripts/web_app_settings_smoke.mjs
# 带控制终端的真实 Chrome、WebKitGTK、后台服务和独立会话回归
python3 scripts/app_session_smoke.py
# 本地生产前端、真实 Chrome / GTK，以及 A → B 远程滚动
CHROME_BIN=/usr/bin/google-chrome node scripts/scroll_input_smoke.mjs
# 2–4 个真实 Chrome 视图、输入隔离、连接回收和远程撤权
IVNC_BIN=target/debug/ivnc node scripts/multi_app_view_smoke.mjs
# 文件下载、续传、隔离及撤权。HTTPS 另需 openssl 和带 tls 的构建
IVNC_BIN=target/debug/ivnc node scripts/file_download_smoke.mjs
REMOTE_SMOKE_TLS=1 IVNC_BIN=target/debug/ivnc node scripts/file_download_smoke.mjs
# 断网后 3 个视图恢复、期间撤销共享、期间退出登录。OUTAGE_SECS=75 另核对首分钟后的检查频率
IVNC_BIN=target/debug/ivnc node scripts/recovery_smoke.mjs
# 可设置 LEGACY_IVNC_BIN 验证旧来源的单窗口回退；旧二进制需支持应用共享
IVNC_BIN=target/debug/ivnc LEGACY_IVNC_BIN=/path/to/old/ivnc node scripts/multi_app_view_smoke.mjs
# 同样可验证向旧来源下发滚轮事件
CHROME_BIN=/usr/bin/google-chrome LEGACY_IVNC_BIN=/path/to/old/ivnc node scripts/scroll_input_smoke.mjs
```

可设置 `CHROME_BIN` 使用本地 Chrome。实际服务、终端、认证和应用窗口的验证继续使用已有 smoke 脚本，运行时要求见各功能文档。远程应用的本地 Docker 验证见 [远程应用](REMOTE_APPS.md)。

本轮移除的审查和验证记录见 [CI 调整 Review](CI_REVIEW.md)。
