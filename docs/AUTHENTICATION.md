# Web 登录与会话

iVnc 是单用户实例，登录只需密码。初始密码由 `[http]` 下的 `basic_auth_password` 或命令行参数 `--basic-auth-password` 设置。旧配置项 `basic_auth_user` 和参数 `--basic-auth-user` 仍可解析，值会被忽略。`--basic-auth-enabled false` 关闭外层认证。

**请在对外开放前设置自己的密码。** 如果当前生效的密码是公开的 `mypasswd`，任何知道它的人都能登录并改密。即使配置中明确写入该值，或旧版网页保存过该值，也必须先改密。登录页会显示“设置新密码”，保存后自动用新密码登录并返回原地址。

改密前，密码登录、Basic 和 IP 白名单会话都只能访问改密接口和原有公开路径。受保护的页面跳转到登录页，API、WebSocket 和远程应用入口返回 `403` 和 `password_change_required`。改密成功后限制立即解除。认证关闭时和内部 worker 不受影响。

浏览器登录使用服务端会话和 HttpOnly Cookie。未登录时打开桌面或控制台会进入 `/auth/login`。登录成功后恢复原来的同源地址，普通刷新、应用切换和后台恢复不要求重新输入密码。浏览器禁止 Cookie 时，登录页会说明无法保存登录状态。登录页支持中文、英文、密码管理器自动填充及输入框内的显示／隐藏密码按钮。明文显示状态不持久化，重新加载及页面恢复时隐藏密码。

## 生命周期

```toml
[http]
basic_auth_enabled = true
basic_auth_password = "change-me"
auth_session_idle_seconds = 86400
auth_session_max_seconds = 604800
```

- 默认空闲 24 小时、最长 7 天；合法请求更新空闲时间，最长寿命不会滑动延长。
- Cookie 的有效期为最长寿命。服务端只在内存中保存随机令牌的 SHA-256 摘要和会话元数据，**服务重启后需要重新登录**。
- 每实例最多 64 个浏览器会话，达到上限时撤销最久未使用的会话。密码登录会话不绑定 IP，因此移动网络切换不会结束这类登录；IP 白名单会话绑定实际识别的客户端 IP。
- 点击底部 toolbar 的齿轮打开“设置”，在右上角可修改密码或退出登录。空间不足时，点“更多”查看这两个操作。关闭认证后，两者都会隐藏。退出当前浏览器会话会通知同一地址下的其他标签页，并终止该会话的桌面媒体、输入、应用视图、终端和代理 WebSocket。单用户实例会保留[终端的 shell 和历史](TERMINAL.md)，下次登录仍可接回。控制台管理关闭时，精简设置页仍保留账户与服务操作，详见 [设置](SETTINGS.md)。
- 网页改密成功后，所有网页会话和旧 Basic 连接立即失效。新密码在重启和升级后继续有效。保存失败时，原密码和现有会话仍然有效。

会话的授权生命周期独立于 WebSocket。即使信令已经关闭，退出、改密或超时仍会终止实际 WebRTC 输入和媒体连接。

## 密码保存与恢复

网页改密将新密码和当时的配置密码分别做加盐 Argon2id 哈希，以 0600 权限原子写入 `$IVNC_HOME/password.json`（默认 `$HOME/.ivnc/password.json`）。配置文件可以只读。Docker 部署需持久化该数据目录。内部 worker 和远程应用的访问密码独立管理。

保存失败时，请检查服务器磁盘空间和数据目录的写入权限。无法写入或忘记密码时，在服务器上将 `basic_auth_password` 改为与上次配置不同的安全密码并重启。如果使用了命令行参数，请修改对应的 `--basic-auth-password`。启动时，只有实际生效的配置密码改变，iVnc 才会清除已保存的网页密码并改用配置密码。

如果文件损坏或无法读取，密码登录和 Basic 认证会停用，IP 白名单免密登录仍可用。请先确认配置密码安全，再删除 `$IVNC_HOME/password.json` 并重启。

## IP 白名单免密登录

“设置 → 高级”提供免密开关与 IP 白名单，默认关闭。每行填写一个 IPv4、IPv6 或 CIDR 网段，例如 `192.168.1.20`、`192.168.1.0/24`、`2001:db8::/64`。来源 IP 匹配的访问者获得与密码登录相同的管理权限。名单外仍可使用密码登录。关闭开关可保留规则，启用时至少需要一条规则。

保存会规范化网段、去重并立即生效，持久化到 `$IVNC_HOME/access.json`（默认 `$HOME/.ivnc/access.json`）。最多 256 条不同规则；无效规则使整次保存失败，并标明输入行。文件以 0600 权限原子写入，失败时保留当前策略；启动时文件损坏或无法读取会关闭免密能力，密码认证继续可用。

“加入当前 IP”沿用免密登录的来源识别规则，每次只追加一个 IPv4 或 IPv6 主机地址。已有单 IP 或 CIDR 覆盖当前地址时，重复操作无需写盘。其他设备经同一 NAT 或代理出口访问时，可能被识别为同一个 IP。

登录页先检查现有会话，再通过同源 `POST /auth/auto-login` 建立 IP 会话，成功后恢复原访问地址。检查期间不显示密码表单。状态查询不创建会话，有效会话不会重复签发 Cookie。IP 会话继续使用原有 Cookie、CSRF、Origin、空闲／绝对超时及实例隔离机制，`kind` 仍为 `session`，`method` 为 `ip_whitelist`。

IP 会话在每次 HTTP 请求和 WebSocket 握手时核验绑定 IP。来源变化后，仍在名单内可重新自动建立会话，否则要求密码。关闭免密或删除规则会撤销不再匹配的 IP 会话，并终止其信令、实际媒体／输入、应用视图、终端和代理 WebSocket；仍匹配的 IP 会话及密码会话保留。重启会结束内存会话，但保留白名单并允许重新自动登录。

主动退出保留退出标记，即使 IP 命中也不会刷新后自动重入；登录页提供“免密进入”按钮，明确点击后才替换标记并建立新会话。重复 Cookie 被拒绝，免密接口不绕过现有远程应用共享密码或令牌。

### 来源 IP 与可信代理

直连默认使用 TCP 对端 IP，忽略 `X-Forwarded-For`、`X-Real-IP` 等声明。高级页展示最终识别的客户端 IP 和当前匹配状态。

确实由代理转发 HTTP 请求时，可在服务端配置中显式声明代理的来源 IP 或 CIDR：

```toml
[http]
trusted_proxy_cidrs = ["127.0.0.1", "10.0.0.0/24"]
```

只有实际 TCP 对端命中该列表时，才解析单个 `X-Forwarded-For` 头。代理必须覆盖或正确追加来源链；服务器从右向左剥离可信代理，取首个不可信来源。缺失、无效、重复或过长的转发链使来源不可用，该连接不能免密；错误的可信代理配置也会禁用 IP 免密。IPv4 映射 IPv6 地址统一为 IPv4 匹配。

该配置只控制客户端 IP 的识别，不改变实际 TLS、Cookie Secure 或 Origin 校验，也不改变现有媒体入口要求。可信代理配置修改后需重启，网页白名单修改不需重启。

## HTTP、HTTPS 与来源

HTTP IP:端口访问支持会话。Cookie 使用 `HttpOnly; SameSite=Lax; Path=/`；实际 TLS 连接额外使用 `Secure`。Cookie 名根据外部请求的 Host（包含发布端口）区分，避免多个 Docker 实例都监听内部 8007 时互相覆盖。Cookie 本身没有端口隔离，不应把不同端口视为浏览器安全隔离。

HTTP 兼容不会提供传输加密；HTTPS 才会加密登录凭据和会话通信。

不信任客户端提供的 `Forwarded` / `X-Forwarded-Proto` 来决定 Cookie 或来源。来源校验使用实际 HTTP/TLS 连接和 Host，包括协议与端口。此行为适用于直接连接及文档支持的透明四层入口；仅转发 HTTP 的反向代理原本也无法承载 iVnc 的同端口 ICE-TCP 媒体。

Cookie 写请求要求同源 Origin 和 `X-IVNC-CSRF`。浏览器模块自动附加 CSRF 令牌，Cookie 令牌不会暴露给 JavaScript。WebSocket 使用同源 Origin 检查。Miao 的写操作继续采用它自己的 CSRF 协议，外层同时检查来源；iVnc 会话 Cookie 和 CSRF 头不转发给 Miao。

登录、状态、管理 API 和受保护页面使用 `Cache-Control: no-store`。Service Worker 只清理旧 iVnc 页面缓存，不拦截请求、不离线重放页面，也不清理同源其他应用的缓存。

## 兼容性

HTTP Basic 只校验密码，冒号前的用户名可以任意填写或留空。显式 Basic Auth 继续支持脚本、管理 API、内部 worker 与旧工具，不会自动签发浏览器会话。浏览器缺少会话时通过登录页认证；普通 API 认证失败返回 `401` 和 `X-IVNC-Auth: required`，浏览器请求不收到 Basic challenge，避免弹出原生用户名/密码框。

已过期或主动退出的浏览器 Cookie 不回退到缓存的 Basic 凭据。退出响应保留一个无授权能力的退出标记，新登录会替换它。远程应用的 `/remote/v1/apps/` 保持独立的应用级密码和 Bearer 令牌，不能用网页登录会话替代。

## 接口

| 接口 | 行为 |
|---|---|
| `GET /auth/login?next=/...` | 登录页；登录后的返回地址限于本站，拒绝外站和登录页循环 |
| `POST /auth/login` | JSON `{password}`，忽略旧请求的 `username`。同源 Origin，成功签发 Cookie 和 CSRF 令牌 |
| `GET /auth/session` | 返回 `enabled`、`authenticated`、`kind` 和当前会话的 `csrf`；不创建会话 |
| `POST /auth/auto-login` | JSON `{manual:false}`；同源 Origin、匹配来源 IP；创建或复用会话。退出标记要求显式 `{manual:true}` |
| `POST /auth/logout` | 同源 Origin、有效会话的 CSRF；撤销当前会话并设置退出标记 |
| `POST /api/change-password` | JSON `{new_password}`。新密码为 `mypasswd` 时返回 400 和 `default_password_forbidden`。保存失败返回 500 和 `password_save_failed`。关闭认证时返回 403 |
| `GET /api/settings/access` | 返回配置、当前客户端 IP、规则覆盖状态 `covered`、免密开关与规则均匹配的状态 `matches`，以及配置版本 `etag` |
| `PUT /api/settings/access` | 校验并保存 JSON `{enabled,ip_allowlist}`。可把上次响应中的 `etag` 传入 `If-Match`，版本冲突返回 412 和最新配置 |
| `POST /api/settings/access/current-ip` | 接收空 JSON 对象 `{}`。服务端解析并追加当前来源 IP，保留免密开关，返回最新配置及是否发生写入的 `changed` 字段。来源不明时返回 400 |

登录和免密登录成功响应及状态接口均返回 `password_change_required`，表示当前认证是否要求先改密。状态接口另返回 `method`（`password` 或 `ip_whitelist`）、`auto_login_available` 和 `auto_login_suppressed`；未认证时不返回白名单内容。

登录接口限制请求体大小；同一实际来源地址在 15 分钟内失败 8 次后返回 `429`，不锁住其他来源。日志不输出凭据、Cookie 或 CSRF。

## 验证

先构建前端及启用 TLS 的 iVnc，再运行：

```sh
cargo test --features tls --bin ivnc --offline -- args::tests web::auth web::http_server web::access
node scripts/auth_smoke.mjs
```

集成测试使用独立数据目录和真实表单，在 Chromium / WebKit 的移动视口下验证默认密码强制修改、自动重新登录、保存失败重试、HTTP/HTTPS 连续刷新、Cookie 属性、无 Basic 头登录、CSRF、WebSocket 来源、跨标签退出、后台恢复、Cookie 拒绝提示、返回地址、共享应用 iframe、密码撤销、会话过期及服务重启。测试不会执行真实在线升级；只验证升级端点的认证拒绝行为。完整回归与 review 记录见 [AUTHENTICATION_REVIEW.md](AUTHENTICATION_REVIEW.md)。
