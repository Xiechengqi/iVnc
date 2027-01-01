# 剪贴板与粘贴事务

本机复制后第一次在远端粘贴必须使用本次内容。原实现先转发 V 按键，随后在浏览器 `paste` 事件里发送 `cw`；服务端又把两者分入不同队列。因此远端可能先粘贴旧内容，下一次才使用新内容。固定延时、1 秒节流和“每轮先处理剪贴板”都无法提供顺序保证。

## 当前流程

1. `input2.js` 识别 Ctrl/Cmd+V、Ctrl+Shift+V 和 Shift+Insert，交给 `clipboard.js` 捕获用户原生 `paste` 事件，不提前发送 V。本地 toolbar、表单和 Web 终端保持原生输入。
2. 一次手势保存内容、快捷键类型和目标窗口。后续键盘/鼠标输入按顺序排在这次操作后；使用 `event.repeat` 抑制长按，不按时间吞掉独立粘贴。
3. 同一有序输入 DataChannel 上协商能力，发送 `paste` 的 start/chunk/commit。文本按 UTF-8 字节分块，空文本合法。图片和富文本同步默认开启，显式关闭后仅传输纯文本；同次传输可保存 HTML 和 PNG。
4. start 在合成器输入队列中绑定实际 `WlSurface`，commit 只在完整长度、UTF-8、期限和目标校验通过后执行。应用关闭、焦点改变、取消或连接结束后的操作不迁移到别的窗口。
5. 合成器先建立独立 `Arc<[u8]>` selection，再派发对应快捷键，并恢复之前持有的修饰键。每份 Wayland offer 保留自己的内容，后来的粘贴不能改变旧 offer 的读取结果。
6. 快捷键派发后 1 秒内应用未开始读取时，合成器保留 selection 供稍后读取，并返回带 revision 的 `paste_ack`，状态为 `unread`。浏览器更新版本并按顺序发送排队的按键和鼠标输入。输入法回退粘贴仍提示文字输入超时，AI 操作仍判为失败。已开始的首次读取沿用原有期限，合成器异步写入并关闭管道（EOF），写入失败或超过 10 秒返回 `delivery_failed`。客户端不自动重试。

Chrome 可能多次读取同一份内容。合成器为每个 Wayland 客户端分别记录纯文本和含 HTML 或 PNG 两类粘贴的读取次数（首次为 1），上次正常确认的 revision 若有迟到的读取，也计入对应次数。同一 seat 的后续粘贴、剪贴板写入和输入法提交按顺序等待。达到预期次数且全部交付后，若焦点编辑器通过 text-input-v3 提交的周边文本发生变化，且光标前的内容与所粘贴纯文本的末尾匹配，合成器立即回复 `applied`。首次粘贴仅读取一次、密码框、没有纯文本或无法匹配时，仍等到最后一次 EOF 至少 5 毫秒后编辑器提交状态，或连续 100 毫秒没有新读取。已交付的粘贴最多等到按键派发后 1 秒。窗口关闭、焦点改变或应用改写剪贴板时立即结束等待。`applied` 仍无法保证应用接受了编辑。

每条连接使用单调递增操作 ID。相同 ID 不会再次执行；相同文本的新手势仍会执行。浏览器端最多保留 16 MiB 待粘贴文本，单条请求最多 16 MiB、单块 12 KiB，传输/确认超时 30 秒。服务端限制待执行请求数；Wayland 输出采用独立单线程异步执行器、最多 64 个并发写入及 10 秒写入期限，避免慢应用阻塞合成器。

## 手机和平板粘贴

先点应用里的输入框，再点圆形工具菜单中「键盘」旁的「粘贴」。浏览器允许读取时直接粘贴文字。在普通 HTTP 或浏览器拒绝读取时，长按弹出的文本框并选「粘贴」即可发送。手动输入或点键盘建议填入的文字需再点「粘贴」，回车只换行。前台是 Web 终端时，文字会粘贴到终端。

可以切到手机上的其他应用复制文字，再回到面板。原窗口或终端会话重连后仍可粘贴。如果发送时还没连上，文字会留在框内，连上后再点「粘贴」即可。目标窗口已切换或关闭时，面板会关闭并提示未粘贴。关闭面板会清空文本框。

应用内复制的内容尚未写入本机时，优先使用该次复制。管理员可在服务端配置的 `[input]` 下打开 `enable_clipboard`。

## 双向同步和生命周期

- 每次 selection 变化增加 revision。异步读取管道绑定启动时的 revision；发生新选择、超过 16 MiB 或 10 秒未读完时丢弃旧读取。
- 浏览器收到的内容带 `revision` 和 `origin`。`origin=browser` 不再写回本机；自动写入要求当前视图可见、活动且远端输入区域获得焦点。本地编辑器、终端和复制辅助面板获得焦点时不接纳新的自动复制。异步写入串行执行，只保留最新待写版本，并用操作代次丢弃尚未执行的旧写入。
- 不再依赖焦点事件中的 `readText()` 预同步，不保留 500 毫秒 blanket suppression，也不使用文本相等代替远端应用确认。
- Ctrl+C/X 后紧接 Ctrl+V 时，粘贴等待该远端复制的 selection 回传，避免使用尚未更新的本机剪贴板。若本机写入失败，在当前远端上下文仍可使用已确认的复制内容；应用菜单复制回传的文本也支持这种回退。离开该输入上下文即取消此粘贴意图，后续外部复制的内容来自本次原生 `paste` 事件。
- 失焦、本地编辑器获得焦点、页面隐藏、切换视图、连接关闭均取消未完成远端输入并释放按键。页面销毁清理监听器；重连丢弃旧连接回调和残余剪贴板分块。已经派发给应用的操作不回滚。
- 浏览器已经受理的 `writeText()` 没有可靠取消接口；过期完成结果不得清除新版本提示或触发后续旧写入。

## 复制到本机的兼容处理

复制同步与粘贴事务分别管理。`clipboard.js` 维护远端复制意图、最新手动复制快照和本机写入任务；`clipboard-ui.js` 负责双语提示及可见文本面板。服务端协议保持兼容。

1. 收到有效远端内容后，检测可识别的页面权限策略、安全上下文、写入 API 及已知写入权限。普通 HTTP 域名/IP 通常没有异步 Clipboard API；可信 localhost 是例外。Permissions API 不支持 `clipboard-write` 查询时按“未知”处理。已识别的 `clipboard-write` 页面策略同时约束现代接口和 HTTP 兼容接口。
2. 优先串行调用现代 `writeText()` / `write()`。HTTP 或现代 API 缺失时，若快照含纯文本且浏览器提供 `execCommand`，启用纯文本兼容复制；自动尝试要求 `navigator.userActivation.isActive === true`。回传过晚、没有激活状态或浏览器不提供该状态时，不尝试后台命令，直接提示点击“复制到本机”。不使用固定延时猜测激活期限。现代接口已知权限拒绝、页面策略禁止或实际写入失败，不改用旧接口重试。
3. 兼容复制在 `execCommand('copy')` 触发的同步 `copy` 事件内写入本次已完整回传的 `text/plain`，包括空文本。它不读取旧缓存，不等待最初 Ctrl+C 的原生事件，不创建隐藏文本框，也不改变焦点、选区或滚动位置。临时捕获监听器只在命令执行期间存在，阻止本次内部事件触发本地 UI 的复制/取消处理，并在成功、失败、异常时通过 `finally` 清理。命令必须返回成功且同步事件已提供数据才报告成功；不会申请剪贴板读取权限来验证写入。
4. 失败后在所属视图显示一条可操作提示，不自动抢焦点。连续复制更新同一提示。“复制到本机”在真实点击的调用栈内直接发起现代或兼容写入，不等待权限查询，也不重新发送远端复制/剪切按键。写入过程中禁止并发重试，成功后恢复远端输入焦点。无法确认原因的 `NotAllowedError` 使用“浏览器阻止了自动复制”，其他异常使用“未能完成自动复制”。不会一律要求用户检查权限。
5. “手动复制”展示只读文本框并选中文本，支持 Ctrl/Cmd+C、右键菜单及原生文本选择。采用用户触发的浏览器复制事件，适用于兼容命令缺失、失败或异步写入被拒绝的环境。空文本在原生 `copy` 事件内提供空 `text/plain`，避免留下旧内容。
6. 面板中的文本在操作期间保持稳定。关闭按钮、Escape 或点击面板外只关闭本次复制面板；外部点击被消费，避免穿透到应用或其他弹窗。复制控件沿用本地输入白名单，快捷键不发送给远端。
7. 全屏时出现复制提示会解除鼠标/键盘锁定，保留远端输入焦点，让用户能够点击复制控件；提示显示期间不重新锁定。嵌入视图将面板挂载到当前全屏视频容器，退出全屏后恢复挂载位置及面板内焦点。

HTTP 兼容路径仅写入纯文本，多 MIME 快照使用其中的 `text/plain`。带图片时保留原图预览，并明确提示“仅复制了文本”；纯图片不提供无效的文本复制按钮，提供浏览器原生“复制图片”菜单和下载入口。没有纯文本表示的 HTML 提示通过 HTTPS 访问。图片预览在视图内使用 PNG Blob URL，右键菜单、长按和下载不转发到远端；替换、关闭、断线或销毁时撤销 URL。下载图片不会报告为已复制。`execCommand` 已弃用，浏览器仍可能拒绝；本方案不承诺 HTTP 在所有浏览器、任意回传时延或无用户操作时均可自动复制。HTTPS 继续作为现代文本、HTML 和 PNG 写入的首选路径。

手动快照仅存于当前视图内存，单份不超过 16 MiB；不写入本地存储、日志或父 iframe。窗口失焦/页面隐藏会暂停自动写入并清除远端粘贴意图，但保留可供用户主动处理的快照，返回后不自动重试。已在该视图发起的复制快捷键，或已收到 receiving 状态的图片，允许在 30 秒内接纳对应 revision 的晚到回包，仅保存为手动快照；收到的 receiving 状态会绑定确切 revision，不接纳后续无关后台 selection。进入复制控件保留快照；进入其他本地编辑器、关闭提示、切换视图、断线、重连或关闭同步则清理快照。外部新粘贴会清除旧提示。

复制回包超时使用独立的 `remote_copy_timeout`。依赖该内容的粘贴显示“未收到远端复制文本，请重新复制”；单独 Ctrl+C 没有回包时不主动报错，因为它也可能是应用的中断命令或没有选区。图片菜单复制的 receiving 状态同样建立本次复制等待关系，立即粘贴会等待这张图片；明确的接收失败使用 `remote_copy_failed` 终止等待，并保留失败提示，后续粘贴不会回放上一次 OS 剪贴板。诊断仅记录写入阶段、原因、标准异常类型、安全上下文、焦点、用户激活和已知权限状态，不记录文本。

## 兼容边界

旧 `cw/c/cws/cwd/cwe` 文本协议保留，统一走输入队列，在真正应用后广播。旧前端原先“按键先发”的竞态仍需升级前端才能解决。

新前端只对支持 paste v1 的服务器启用跨端粘贴；旧服务器会得到升级提示，避免悄悄粘贴旧内容。服务端显式关闭剪贴板同步时，保留远端原生快捷键语义。

文本回传支持原来的裸 base64 以及带元数据的 JSON。分块使用 4095 字节，使中间 base64 块没有 padding，兼容旧客户端先拼接再解码的方式。

原生远端应用的菜单操作继续使用应用自身的剪贴板；跨端内容绑定适用于 Web 捕获到的粘贴手势。HTML/PNG 通过下文的可选 MIME 扩展进入同一事务；文件上传保持独立通道，不把文件路径解释为剪贴板内容。

## 验证

```bash
node --test scripts/clipboard_test.mjs
# 先构建前端，使用本地 Chromium 和 WebKit
npm --prefix web/ivnc run build && node --test scripts/touch_paste_test.mjs
# 需要本机 Chrome、Node 和 openssl；使用临时证书/浏览器配置，默认不授予剪贴板权限
node scripts/clipboard_ui_smoke.mjs
cargo test --features tls --lib
npm --prefix web/ivnc run build
# 在前端构建后构建服务端，确保嵌入最新前端
cargo build --features tls --bin ivnc
IVNC_BIN="$PWD/target/debug/ivnc" node scripts/clipboard_smoke.mjs
IVNC_BIN="$PWD/target/debug/ivnc" node scripts/window_ui_smoke.mjs
IVNC_BIN="$PWD/target/debug/ivnc" node scripts/toolbar_smoke.mjs
IVNC_BIN="$PWD/target/debug/ivnc" SKIP_BUILD=1 SKIP_UNIT=1 bash scripts/desktop_smoke.sh
IVNC_BIN="$PWD/target/debug/ivnc" bash scripts/remote_app_smoke.sh
```

clipboard smoke 启动独立 iVnc、独立 Wayland Chrome 和独立 headless Web 查看器，通过真实系统剪贴板 API 和按键验证实际插入结果，不接触正在运行的用户实例。失败时保留临时目录；`KEEP_TMP=1` 可保留成功运行的日志。诊断只使用测试生成的文本。

clipboard UI smoke 验证 HTTPS 默认权限、拒绝写入后的原生手动复制、点击重试、真正非安全的 HTTP 测试域名、HTTP 异步自动复制及立即粘贴、无激活/激活过期后的一键复制、命令失败后的手动复制、空文本、大段 Unicode、纯图片限制、版本替换、焦点和选区、语言切换、外部关闭、HTTP/HTTPS Permissions-Policy、嵌入视图、全屏面板和断线。用真实鼠标/键盘事件操作，并将剪贴板粘贴到独立的本地输入框检查结果，不给 `Runtime.evaluate` 伪造用户激活。传输 smoke 在可信 localhost 段保留用于直接检查系统剪贴板的授权，并撤销权限验证全屏下真实远端剪切、解除鼠标锁定及手动复制；另导航到非安全 HTTP origin，在不授予权限的情况下验证生产输入、真实 Wayland 应用、延迟回传和立即复制粘贴，通过原生粘贴检查本机内容。

HTTP 直接复制本轮验证：剪贴板事件/事务 39 项、viewport 3 项、真实浏览器 UI 21 项、完整剪贴板链路 14 项全部通过；前端生产构建、启用 TLS 的服务端构建及 `git diff --check` 通过。传输 smoke 使用本机实际非回环 IPv4 地址验证 `http://IP:port`。整体审查结果和兼容边界见 [CLIPBOARD_HTTP_REVIEW.md](CLIPBOARD_HTTP_REVIEW.md)。

本次复制兼容修复验证：前端事件/生命周期 30 项、复制 UI 12 项、完整剪贴板链路 12 项、窗口 UI 19 项全部通过；前端生产构建、启用 TLS 的服务端构建及 `git diff --check` 通过。实际浏览器验证使用 Linux Chrome；Firefox/Safari 尚未实测。前端构建仍有原有的大于 500 kB bundle 提示。

本次整体 review 已修正按钮禁用后的焦点恢复、关闭面板的点击穿透、嵌入视图误触发父层最小化，以及全屏复制控件无法点击或不可见的问题。并复核了权限误判、旧写入完成回调、断线/切换视图清理和外部新粘贴覆盖旧复制意图的边界。

此前 paste v1 验证：Rust 111 项、前端事件/生命周期 13 项、真实 Chrome 剪贴板 11 项、toolbar 28 项、桌面管理 56 项、远程应用共享 64 项全部通过；前端构建和启用 TLS 的服务端构建通过。

此前 paste v1 的 review 已修正提前确认造成的连续粘贴串值、合成器线程缺少 Tokio 运行时导致的管道异常、旧连接回调干扰重连、分块 base64 padding、本地输入框误拦截和同一 seat 并发事务覆盖。确认与取消的边界遵循上文说明，不依赖固定延时重试。

## HTML / PNG 扩展

paste v1 的 `clipboard_caps` 可附带 `mime_types`。“同步图片和富文本”开关打开时为 `text/plain`、`text/html`、`image/png`，关闭时只有纯文本；运行时切换会主动广播更新能力，无需重连。新前端只向声明此能力的服务器发送可选的 start `formats: [{mime, size}, ...]`，传输体按这个顺序拼接；旧文本请求不带 formats，保持兼容。服务器校验类型白名单、去重、总长度、文本 UTF-8 和 PNG 签名，所有表示共享一个 selection revision 和送达确认。总大小仍为 16 MiB，不接纳 `text/uri-list` 或任意文件路径。

远端复制会并行读取同一 revision 下的可用表示，所有非阻塞管道结束后一次回传。图片优先使用 PNG；只有 JPEG 或 WebP 时在单个后台解码线程转换为 PNG，不阻塞合成器。PNG 校验通过后保留原始字节；图片最大边长 8192、最大像素数 16,777,216、解码分配上限 64 MiB，总传输体保持 16 MiB。转换器最多一个正在处理和一个排队任务。原有纯文本消息不变；多表示使用带 formats、revision、origin 的 clipboard_start 元数据，后接原有 data/finish 分块。任何新 selection、超时、超限或读取错误都会丢弃该次读取。开关关闭时不回传 HTML/PNG。

服务端将同一 selection 的 start/data/finish 作为完整批次进入每个连接的控制消息队列，保持与状态消息的顺序，不再逐片使用可丢弃的媒体广播队列。批次以 Arc 共享，每个连接最多排队 256 个批次、32 MiB 编码内容；字节预算在整批交付期间保留，拥塞超限则结束该连接，不丢掉半份剪贴板。DataChannel 待发缓冲达到 256 KiB 时等待进度，write 返回未接收时保留当前分块和粘贴确认，后续重试。每个 TCP 帧输入后立即提取 str0m 输出，避免单次 TCP 读取包含多条 DTLS 消息时填满其接收队列。

本机通过 `ClipboardItem` 一次写入受支持的 MIME；缺少相关 API 时保留可用纯文本回退。纯图片在权限受限时提供用户主动重试入口，不显示文本选择面板。旧 cb/cbs/cbd/cbe 入口同样经过输入队列直接设置合成器 selection，不再依赖 wl-copy；它们只更新 selection，不替代带粘贴意图的事务。


## 图片复制与实例策略

“设置 → 连接质量 → 同步图片和富文本”对未配置值默认开启，原有配置文件和 console.json 中明确保存的 false 继续生效。剪贴板总开关仍优先。旧浏览器在 SETTINGS 中发送的 enable_binary_clipboard 不再改变实例策略；控制台是设置写入入口。

主进程通过已认证的 loopback `PUT /api/console/clipboard-policy` 将策略同步给本机独立应用 worker；该接口不经过 app-view 或远程共享 data 代理。运行中的 worker 收到设置即更新能力，不要求重连；失败或启动中的 worker 在监视循环中重试，控制台返回 pending_workers。新 worker 从主进程的当前运行时值启动，忽略自身旧私有目录中保存的图片策略。连接其他 iVnc 的远程应用使用来源实例的策略，接入实例不会修改来源配置。

`clipboard_status,{revision,status,image}` 是兼容的输出状态消息。receiving 表示图片读取正在进行；disabled、format、timeout、limit、image_limit、invalid_image、invalid_content、read_failed、busy 提供可操作原因。状态消息不包含图片或文字内容。PNG/HTML/文本的传输体及 paste v1 确认语义不变。部分 MIME 无法读取时整份快照失败，不悄悄丢掉图片并报告文本复制成功。

HTTPS/可信 localhost 优先使用 ClipboardItem 写入本机图片；浏览器拒绝自动写入时，已收到的图片保留在预览面板，用户点击“复制图片”可直接重试。HTTP IP/域名不具备可靠的自动图片写入接口，使用预览上的浏览器原生“复制图片”（触屏长按）或下载。浏览器版本及系统可能提供不同原生菜单；下载作为备用路径。不能承诺图片尚未接收完成就切到外部程序后立即粘贴成功。

本地图片回归：

```sh
node --test scripts/clipboard_test.mjs
node scripts/clipboard_ui_smoke.mjs
CHROME_BIN=/usr/bin/google-chrome node scripts/clipboard_image_browser_test.mjs
npm --prefix web/ivnc run build
cargo build --features tls --bin ivnc
IVNC_BIN=target/debug/ivnc node scripts/clipboard_image_smoke.mjs
```

浏览器面板 smoke 使用 scripts/fixtures/clipboard-ui.html，测试数据来自生成的小图片，不访问用户剪贴板。图片链路 smoke 使用隔离的 Wayland Chrome、浏览器 profile、实例和生成图片，按像素及原始尺寸检查独立本机粘贴结果，并验证 worker 设置与来源策略的远程转发。所有浏览器测试仅在本地运行。

本轮验证：Rust 222 项、剪贴板事件/生命周期 53 项、Chrome 复制 UI 24 项、图片完整链路 9 项、原有文本完整链路 14 项通过，设置交互在 Chromium/WebKit 各 24 个场景通过。图片浏览器回归在两引擎各验证 HTTP 预览/下载/菜单、可信点击调用真实写入 API、错误状态；Chrome 原生粘贴的尺寸和像素校验通过。当前 Linux 无头 WebKit 在独立最小页面同样产生空 PNG 粘贴数据，因此该引擎的原生粘贴子项显式跳过，Safari/macOS 真机尚未验证。生产前端和启用 TLS 的服务端构建通过；前端保留既有的 bundle 大小提示。审查详情见 [图片剪贴板 Review](CLIPBOARD_IMAGE_REVIEW.md)。
