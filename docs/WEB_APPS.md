# 在 iVnc 中把网页作为桌面应用打开

自定义添加的网页应用默认使用服务器上的 **WebKitGTK 4.1**，无需安装 Google Chrome、Pake 或 Tauri。网页在独立的 Wayland 窗口中显示，每个应用只有一个网页视图，没有地址栏和标签栏。也可在“浏览器设置”中选择 Chrome。

功能范围见[开发规划与交付状态](WEB_APPS_PLAN.md)，本地验证、兼容性和权限限制见[整体审查](WEB_APPS_REVIEW.md)。

## 使用方法

在桌面点 **添加应用**，从[应用市场](APP_MARKET.md)选择网站，点 **添加** 即可打开。市场会一起安装应用附带的 AI 技能。市场中的网页应用优先使用已安装的 Chrome，缺少 Chrome 时使用 WebKitGTK。从设置进入市场只添加应用。

要自行指定网址，按以下步骤操作。

1. 打开 **设置 → 应用 → 添加应用 → 高级：自定义添加**，保留默认的 **桌面应用**。
2. 在 **启动命令或网址** 粘贴完整的 HTTP 或 HTTPS 网址，弹窗会自动选择 **网页应用**。也可以先选择“网页应用”再输入网址。名称默认取网址的主机名，手动填写的名称会保留。
3. 保存后点 **启动**，通过底部工具栏打开应用。要随 iVnc 启动，可以勾选 **开机启动**。
4. 运行中修改网址、引擎、代理或站点设置后，保存并点 **立即重启**。启动网址指服务器访问的地址，`localhost` 指 iVnc 所在的主机或容器。

要同时登录同一网站的两个账号，可以创建两个应用。改名和修改网址保留各自的数据。不同访问者共享同一应用时也共享它的登录会话。

新建的 Chrome 数据目录默认不弹出翻译提示，仍可通过右键菜单翻译网页，也可在 Chrome 的「设置 → 语言」中重新开启提示。

使用新数据目录时，Chrome 默认阻止网站获取服务器位置和访问本地网络（含本机服务），但如果启动网址使用私有 IP、回环地址或单标签主机名（如 `printer`），Chrome 仍会询问是否允许访问本地网络。可在 Chrome 的「网站设置」中为单个网站允许定位或本地网络访问。

## 新标签页链接在当前页打开

在 WebKitGTK 应用里，点击原本要求新标签页或新窗口的链接时，目标内容会占用整个网页区域。上一页不再作为独立标签运行。用底部工具栏的「网页后退」可以返回上一条历史记录。无需修改已保存的应用配置，更新 iVnc 后重启正在运行的网页应用即可。可选的 Chrome 引擎沿用 Chrome 自身的行为。

- **链接和表单**　主页面里的普通新标签链接、Ctrl 或中键点击、用户触发的 `window.open()` 和新窗口表单都尽量在原页面完成。网站可以自行接管点击。表单由 WebKit 提交，附件使用原有下载确认。
- **内嵌网页**　有些请求只能在 WebKit 的新窗口回调中识别，无法可靠判断发起请求的框架。对用户触发且允许的 HTTP(S) GET 链接，核对提示中的协议、主机及端口后点「在此打开」。iVnc 不会将其他提交改成 GET，也不会创建隐藏窗口。
- **登录**　支持在当前页完成的登录重定向。部分网站必须在两个窗口间通过 `window.opener` 回传结果，或向空白窗口写入文档。此类流程可能无法完成。优先使用站点提供的整页登录，必要时可在浏览器设置中改用已安装的 Chrome。

## 在网页中操作

- **导航**　选择当前应用，用底部工具栏的「网页后退」「网页前进」「刷新网页」。在窄屏打开「更多工具」，在触屏点悬浮圆钮，必要时翻到下一圈。键盘可用 Alt+←、Alt+→、F5 或 Ctrl+R（macOS 用 Cmd+R）。
- **重试**　网络不通时先检查服务器的 DNS、网络和代理，再点「重试」。证书错误需要先修复证书。可确认的 GET 请求可以重试，提交表单失败时可后退或返回启动页。iVnc 不自动重放提交，也不忽略证书错误。网站返回的 404、500 等页面仍由网站显示。
- **下载**　WebKitGTK 2.40 及以上版本在主窗口显示文件名和来源，点「保存」才开始写入。每个应用同一时间最多一个下载，每个文件上限 512 MiB。可取消，等待确认超过两分钟会自动取消。重名文件会加上序号。服务器的下载目录和临时目录需要位于同一个支持硬链接的文件系统。
- **文件位置**　保存到来源服务器的 `$IVNC_HOME/apps/<id>/home/Downloads`，与该应用接收的上传文件在一起。保存完成后，可点提示中的「下载到本机」或使用工具栏下载按钮。此步骤由浏览器接收，不受 WebKit 保存到服务器时的 512 MiB 上限约束。共享访问者默认也能[下载该应用的文件](REMOTE_APPS.md#文件下载)。「清理数据」会删除服务器上的下载和登录数据。
- **设备**　服务端 WebKitGTK 4.1 的设备请求不能可靠标识发起请求的页面或内嵌框架，因此 iVnc 拒绝麦克风和摄像头请求，也不采集访问者的设备。声音播放不受此限制。需要向站点提供设备时，可检查[媒体上行配置](MEDIA_UPLINK.md)并使用支持该功能的浏览器。

## 浏览器设置

在桌面应用编辑弹窗展开「浏览器设置」。以下选项用于 WebKitGTK，初始均未设置或关闭。

| 设置 | 用法 |
| --- | --- |
| User-Agent | 可自定义站点收到的浏览器标识，限 512 个可打印 ASCII 字符。应用内导航继续使用相同标识。留空恢复 WebKit 默认值。改标识不会增加 Chromium 专有功能 |
| 应用图标 | 选择 PNG，最大 256 KiB，宽高各不超过 1024 像素。保存时重新编码至 96 × 96 范围。应用列表、本机工具栏和桌面入口随保存更新，无需重启。移除后恢复默认显示 |
| 限制网页跳转范围 | 开启后默认仅允许启动网址的来源。登录需要跳转时，每行填写一个额外来源，例如 `https://login.example.org` 或 `https://sso.example.org:8443`。协议、主机和端口都必须匹配。不要加入路径、通配符或账号密码 |
| 过滤常见广告请求 | 使用项目维护的 12 个广告域名规则，按内容摘要编译并缓存在各自的应用目录。规则由本项目直接编写，无第三方规则订阅或外部列表授权依赖，不会在线拉取列表。规则更新失败时尝试上一次成功的版本并提示。站点功能受影响时可关闭并重启 |
| 自定义样式和脚本 | CSS、JavaScript 分别限制为 64 KiB。在启动网址同源的主窗口顶层文档加载结束时运行一次。样式通过页面的样式元素加入，可能受网站的内容安全策略限制。脚本在独立 JavaScript 环境中运行，能读取和修改网页 DOM，无法直接访问页面定义的全局变量 |

**只保存可信的脚本。** 页面上的登录信息、表单内容和操作都可能被脚本读取或更改。新增或修改脚本，以及切换来源并保留站点范围、样式或脚本时，需确认目标来源。允许额外的登录来源不会使其获得 CSS 或 JS。原本由新窗口打开的同源页面现在也会应用这些设置。iframe 和其他来源的主页面都不注入，单页应用仅切换路由也不会重复执行。清空相关字段、保存并重启即可停用，网页无法加载时仍可从设置中撤销。

跳转限制也约束新窗口请求和内嵌网页，可能影响第三方登录、支付和嵌入内容。遇到先打开空白窗口再设置网址的脚本，iVnc 最多等 15 秒接收一次地址赋值。期间页面保持可见。切换文档、更改地址、取消或再次请求新窗口会使之前的等待失效。页面仍能请求其他来源的资源，限制服务器的网络访问范围请使用独立的网络出口策略。

## 部署和引擎选择

本仓库的 Dockerfile 默认安装 WebKitGTK 和 Google Chrome。若只需要 WebKitGTK，可从仓库根目录构建省去 Chrome 下载和安装的镜像。

```sh
docker build --build-arg INSTALL_CHROME=0 -t ivnc-webkit .
```

**镜像与运行环境分别检查。** 构建选项仅控制是否安装 Chrome。WebKitGTK 还需要在容器内创建网页沙箱，部分 Docker 默认策略会阻止 Bubblewrap。即使显示「已安装」，仍可能因 `desktop_sandbox_unavailable` 无法打开网页，详见[部署说明](DEPLOYMENT.md)。请在支持用户命名空间的主机或容器运行，保留沙箱。

原有 Chrome 预设仍会显示，使用该预设和依赖 Chrome 的工具仍需安装 Chrome。直接部署 iVnc 二进制时，在已有 iVnc 运行环境中安装 WebKitGTK 即可。Ubuntu 22.04、24.04 和 Debian 12 可用以下命令。

```sh
sudo apt-get update
sudo apt-get install libwebkit2gtk-4.1-0
```

| 选项 | WebKitGTK（默认） | Chrome |
| --- | --- | --- |
| 运行依赖 | GTK 3 和 WebKitGTK 4.1 系统库，含配套的网页和网络子进程 | 应用环境中可执行的 `google-chrome` |
| 启动方式 | iVnc 自身的 GTK 窗口内嵌 WebKitWebView | `google-chrome --app=<网址>` |
| 登录和缓存 | 应用自己的 `$IVNC_HOME/apps/<id>/home`，持久 Cookie 使用 SQLite | 默认 `$IVNC_HOME/apps/<id>/profile`，支持自定义路径 |
| 代理 | 通过 WebKit 网站数据管理器配置，留空沿用系统设置 | 通过 Chrome 启动参数配置 |
| 清理数据 | 停止应用，清空该应用的 HOME 和数据目录 | 支持[按类别清理](CLEAR_DATA.md) |
| 特有设置 | 无需调试端口和独立浏览器安装 | 用户数据目录、崩溃日志目录和调试端口，详见 [Chrome 配置](CHROME_APPS.md) |

弹窗分别显示两种引擎的安装状态。缺少 WebKitGTK 时仍可保存配置，启动时报 `webkitgtk_unavailable`。iVnc 的其他功能可独立运行。某些网站仅支持 Chromium，或会限制内嵌浏览器登录，可在该应用的 **浏览器设置 → 网页引擎** 手动改用 Chrome。两种引擎不互相导入 Cookie 和站点数据。切换到 WebKitGTK 会移除该记录的 Chrome 专用设置，保留原有文件。切回时需要重新填写自定义路径。切出 WebKitGTK 会移除该记录的 WebKitGTK 设置，包含图标和脚本。仅清理应用数据时保留这些设置。

## Pake 的 Linux 运行方式与 iVnc 的实现

分析依据为 [Pake 3.23.0 源码快照 737c94b9](https://github.com/tw93/Pake/tree/737c94b9204db5a0ea3bd803a7cccf484f086019)。Pake 将远程网站的入口、图标、应用标识和窗口配置与宿主程序一起打包，运行时仍从目标站点加载页面。在 Linux 上，Tauri 通过 GTK 和 WebKitGTK 创建原生窗口。iVnc 已经管理应用身份、启动、窗口、会话和存储，因此直接使用同一种系统网页引擎。

| 环节 | Pake | iVnc |
| --- | --- | --- |
| 输入 | `bin/cli.ts` 和 `bin/utils/validate.ts` 区分本地资源与网址 | [桌面应用弹窗](../web/ivnc/chrome-preset.js) 识别网址，[服务端](../src/apps/desktop.rs) 校验协议、主机和代理 |
| 创建应用 | `bin/helpers/merge.ts` 合并配置，`bin/builders/BaseBuilder.ts` 和 `LinuxBuilder.ts` 调用 Tauri 构建、打包 | [应用 API](../src/apps/api.rs) 分配 ID，写入 SQLite 和[桌面入口](../src/apps/desktop_entry.rs)。每个网址共用一份 iVnc 程序 |
| 运行配置 | `src-tauri/src/util.rs` 的 `get_pake_config` 默认读取编译时嵌入的 JSON，可选的 `runtime-template` 从目录读取 | [进程管理器](../src/apps/process.rs) 每次启动读取当前配置，[启动计划](../src/apps/compat.rs) 把网址作为单独的参数传给当前 iVnc 可执行文件 |
| 窗口与渲染 | `src-tauri/src/lib.rs` 处理 Linux 渲染环境，`app/window.rs` 创建 Tauri WebviewWindow | [原生网页窗口](../src/web_app.rs) 按需加载 WebKitGTK 4.1，在专用进程主线程启动 GTK。WebKitGTK 2.52 起优先用共享内存渲染，旧版本默认关闭 DMA-BUF 和合成模式，以适配无 GPU 的 Wayland 桌面 |
| 新窗口和登录 | `inject/event.js`、`inject/link_policy.js` 和 `app/window.rs` 分流链接、登录和新窗口请求 | [内置导航脚本](../src/web_app/single_window.js)在主文档开始加载时处理链接、表单和脚本打开请求，[原生导航](../src/web_app/navigation.rs)检查跳转权限并拒绝额外窗口。脚本不提供原生命令接口 |
| 生命周期 | Pake 安装独立应用并管理自己的窗口状态 | [独立桌面](../src/remote/worker.rs) 提供 HOME、Wayland 和音频环境，Smithay 合成窗口，WebRTC 传输画面和输入。网页进程异常退出后由原有进程管理器控制重启间隔 |

WebKitGTK 由系统包提供。构建和运行 iVnc 都不下载、嵌入或调用 Pake，也不需要 GTK 开发头文件。这里创建的是 iVnc 管理的应用和桌面入口，暂不导出 deb、AppImage、Windows 或 macOS 安装包，也不打包离线站点。网站无需提供 PWA 清单。WebKitGTK 窗口没有浏览器工具栏，但页面的 CSS `display-mode: standalone` 查询仍可能返回 false。

## 接口与边界

使用 `POST /api/apps` 即可创建网页应用。

```json
{
  "name": "工作台",
  "app_type": "desktop",
  "desktop_preset": "web",
  "url": "https://example.org/inbox?sort=desc&limit=20#unread"
}
```

通过 `PUT /api/apps/{id}` 可以只改部分站点设置。例如，下面的请求允许登录站点跳转，保留其他未指定的字段。

```json
{
  "web_config": {
    "navigation_origins": ["https://login.example.org"],
    "block_ads": true
  }
}
```

- `GET /api/apps/{id}` 返回 WebKitGTK 的完整 `web_config`。传 `{"web_config":null}` 清除全部设置。若修改了非空脚本或跨来源保留站点设置，在请求顶层提供 `"confirm_web_origin":"https://example.org"`。字段定义和错误码见[管理接口](PROTOCOL.md#管理接口)。
- 新建时省略 `web_engine` 默认选 `webkitgtk`。编辑已有网页应用时，`PUT /api/apps/{id}` 提交 `{"url":"https://example.org/calendar"}` 即保留原引擎并更新地址。显式切换可传 `{"web_engine":"webkitgtk"}` 或 `{"web_engine":"chrome"}`。无效引擎返回 `web_engine_invalid`。
- 数据库沿用桌面应用的 `url`、`chrome_config` 和 `exec_command` 字段，另以可空的 `web_config` 保存 WebKitGTK 设置。有网址的桌面应用显示网页预设，只有使用 Chrome 才保存 `chrome_config`。原有 Chrome 网页应用继续使用其 Chrome 配置。后台服务和远程应用的地址独立处理。
- 输入 `my-program https://example.org` 仍保存为自定义命令。显式网页预设忽略客户端的 `exec_command`。WebKitGTK 启动时直接传参，不执行 Shell 启动文件或 Electron 参数适配。独立的桌面入口脚本对网址和代理分别做 Shell 引号转义。
- 网址必须有主机名或 IP，只接受 HTTP 和 HTTPS。内嵌凭据、控制字符、反斜杠和未编码空白会返回 HTTP 400 与 `desktop_url_invalid`。网址会保存在应用记录、启动脚本和启动详情中，也可能出现在进程参数中。避免把令牌或一次性登录链接作为启动网址。
- `POST /api/apps/{id}/start` 启动，`POST /api/apps/{id}/restart` 重启。`running` 表示独立桌面已就绪，`GET /api/apps/{id}/launch-info` 中的 `launch_info.window_seen` 表示窗口已映射。网页能否加载还取决于 DNS、代理、证书和站点响应。
- `launch-web.sh` 和工作进程分别使用私有的 `web-settings.json` 和 `web-runtime.json`。启动时校验修订摘要和完整网址，工作进程读取后移除临时文件。脚本内容不出现在启动命令、启动详情、列表或任务栏消息中。请保护好管理接口、应用目录和数据库备份。
- iVnc 请求开启 WebKit 网页进程沙箱，具体支持取决于系统库和容器的用户命名空间策略。出现 `desktop_sandbox_unavailable` 时检查主机的 Bubblewrap、AppArmor 和用户命名空间设置。建议使用[普通用户](NONROOT.md)运行并及时更新 WebKitGTK。独立的应用数据目录不会限制网页能访问的网络范围。

## 本地验证

按[本地验证约定](CI.md)完成前端和 iVnc 构建后，以下命令使用本地测试站点和临时 HOME，检查真实窗口、完整网址、同站点应用的 Cookie 与 IndexedDB 隔离、改网址后重启、数据清理、HTTP 代理和进程回收。管理器与应用的 PATH 中都没有 Chrome。

```sh
IVNC_BIN=target/debug/ivnc python3 scripts/app_session_smoke.py --web-only
```

以下脚本使用 Playwright 在本地操作 iVnc 前端。服务端运行系统 WebKitGTK。基础会话脚本需要 OpenSSL 创建临时测试证书。单窗口脚本检查连续跳转后的画面和实际请求。设置脚本使用本地 HTTP 代理验证广告规则，不访问广告网站。

```sh
npm --prefix web/ivnc run test:chrome-preset
IVNC_BIN=target/debug/ivnc node scripts/web_app_smoke.mjs
IVNC_BIN=target/debug/ivnc node scripts/web_app_single_window_smoke.mjs
IVNC_BIN=target/debug/ivnc node scripts/web_app_settings_smoke.mjs
```
