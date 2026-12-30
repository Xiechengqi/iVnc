# 应用市场

## 添加和打开

1. 在空桌面或工具栏的 **＋** 菜单中点 **添加应用**。按分类浏览，或搜索中英文名称、简介和应用 ID。
2. 点图块或名称查看主页、维护方和随应用提供的 AI 技能。技能以纯文本展示。点 **返回** 会保留搜索词和分类。
3. 点 **添加**，iVnc 会创建并打开应用。从 **设置 → 应用 → 添加应用** 进入时，添加后回到列表，需要时再点 **启动**。
4. 已添加的应用可以从桌面点 **打开**。需要另一个账号时，在详情中点 **再添加一个**。每份应用的登录状态、数据和技能各自独立。名称被占用时自动加上序号，例如“小红书 2”。

市场也能识别已有的内置 Chrome、使用自动生成命令的 Chrome 和启动地址与包内网址或主页同主机的网页应用。匹配时忽略大小写、开头的 `www.` 和默认端口，其他子域名和端口须一致。多个来源匹配时优先选择内置来源，其余按添加顺序选择。同一来源内取 ID 排在最前的包。

点 **补上 AI 技能**，或在编辑窗口的 **AI 技能** 中点 **添加**，才会为已有应用补齐缺少的技能并关联应用包。多个账号可以在详情中逐个选择。已有同名技能保留原样，登录状态和设置不变。如果合计超过 20 个技能，本次不会写入任何技能。

在 **设置 → 应用 → 编辑 → 更多设置 → AI 技能** 中可以查看、修改或删除技能。如果待补的技能来自社区，编辑窗口会显示来源名称和技能数量。点开默认折叠的技能名称，可以先阅读纯文本的说明和正文，再决定是否添加。清理应用数据会保留技能，删除应用会一起删除技能。

市场中的[网页应用](WEB_APPS.md)在独立窗口中打开，优先使用已安装的 Chrome，也可使用 WebKitGTK 4.1。需要地址栏和标签页时选择 [Chrome](CHROME_APPS.md)。缺少所需浏览器时，卡片会显示原因。市场只创建应用和写入技能，浏览器需要预先安装在服务器上。

要添加自己的网址、主机程序、后台服务、CLI 或远程应用，点列表底部的 **高级：自定义添加**。市场加载失败时也可以直接使用这个入口。

## 管理社区来源

在应用市场底部点 **来源**。内置来源随 iVnc 发布，另外最多可添加 20 个社区来源。列表会显示各来源的应用数量、地址、上次检查时间或错误信息。多个来源可以提供同一 ID 的应用，卡片会标出社区来源的名称。

1. 在 **添加来源** 中粘贴地址，点 **检查**。支持 GitHub 或 GitLab 的 HTTPS 仓库地址（默认分支或 `/tree/分支名`）以及以 `.tar.gz` 或 `.tgz` 结尾的 HTTPS 直接下载地址。地址不能带账号和密码。
2. 核对来源名称、应用、启动地址、技能名称和跳过的包数。**社区来源由第三方维护，其中的 AI 技能会影响 AI 如何操作应用。请只添加你信任的来源。** 点 **添加这个来源** 才会保存刚检查的压缩包。预览只在服务器内存中保留 10 分钟，同时只保留最近一份。
3. 打开市场时先显示本地列表，再检查至少一小时未检查的来源。点 **更新** 可立即检查单个来源。下载失败、来源无效或 ID 改变时仍使用上次的副本。
4. 卡片显示 **技能有更新** 时，点开详情。按已安装的应用逐一核对旧内容和新内容，包括新增和移除的技能，再点 **更新技能**。服务器写入前会核对上次记录的摘要、本地文件和新版文件。手动修改或删除的技能会保留你的选择，新增技能不会覆盖同名文件。社区技能不会在 iVnc 启动时自动更新。
5. 点 **移除** 并在页面中确认会删除来源及其缓存。已安装的应用、数据和技能都会保留。

如果正在查看的社区应用包发生变化，添加应用、补上技能或更新技能时会提示“这个应用刚刚有更新，请重新查看后再继续。”本次操作不会写入任何内容。市场会重新加载列表并显示这个应用的最新详情，编辑窗口则重新加载待补的技能。核对后再点相应的按钮继续。

来源列表保存在 `$IVNC_HOME/market/sources.json`，每个来源的压缩包保存在同目录下的 `<来源 ID>.tar.gz`。服务器使用自身的代理设置下载，来源检查总计限时 30 秒。每次请求和重定向（最多 5 次）都会校验 HTTPS 地址，拒绝 `localhost` 和非公网 IP 字面量，走代理时由代理解析域名，直连时只接受公网地址或透明代理返回的 `198.18.0.0/15` 虚拟地址。支持 ETag 的来源在检查时可返回未修改。

## 内置应用包

内置的官方来源位于仓库的 `market/` 目录。社区来源使用相同的文件结构和校验规则。

```text
market/market.json
market/apps/<id>/app.json
market/apps/<id>/icon.png
market/apps/<id>/skills/<skill>/SKILL.md
```

`market.json` 包含格式版本、来源 ID 和中英文名称。

```json
{"format": 1, "id": "official", "name": {"zh": "iVnc 官方", "en": "iVnc"}}
```

每个应用只需一份 `app.json`。例如 [Excalidraw](../market/apps/excalidraw/app.json) 使用以下配置。

```json
{
  "id": "excalidraw",
  "name": {"zh": "Excalidraw", "en": "Excalidraw"},
  "summary": {"zh": "在白板上绘制草图和流程图。", "en": "Sketch ideas and flowcharts on a whiteboard."},
  "category": "work",
  "version": "1.0.0",
  "homepage": "https://excalidraw.com/",
  "kind": "web",
  "url": "https://excalidraw.com/",
  "color": "#6746b5"
}
```

- `id` 必须与目录名一致。应用、来源和技能 ID 使用 1–64 个小写英文字母或数字，单词之间可以用单个连字符连接。
- `name` 和单句 `summary` 都要提供 `zh` 和 `en`。分类 `category` 为 `search`、`social`、`video`、`work` 或 `life`。版本 `version` 是文本。
- `homepage` 必须是完整的 HTTPS 地址。`web` 必须提供 HTTPS 启动地址 `url`，`chrome` 省略该字段。网址不能包含凭据、空白、反斜杠或控制字符。
- `color` 使用 `#rrggbb`。当前内置包均用名称首字和底色绘制图块。可选的 `icon.png` 按网页应用图标规则校验，最大 256 KiB，宽高各不超过 1024 像素，重新编码至 96 × 96 范围。
- 技能可选，每个应用最多 20 个。每份 `SKILL.md` 是不超过 64 KiB 的 UTF-8 文本，使用标准 Agent Skills 格式。YAML 头部的 `name` 必须与技能目录名一致，`description` 为 1–1024 个字符，`compatibility` 最多 500 个字符，正文不能为空。可参考[小红书的搜索技能](../market/apps/xiaohongshu/skills/search-and-plan/SKILL.md)。

## 自己做一个来源

下面的示例从空仓库开始，为示例网页提供一个应用和一份技能。把 `my-library` 换成自己的来源 ID，不能使用 `official`，也不能与用户已添加的来源重复。

1. 在仓库根目录创建目录和来源说明。也可以把整棵目录放在仓库的 `market/` 下。

   ```sh
   mkdir -p apps/example/skills/read-page
   cat > market.json <<'JSON'
   {"format": 1, "id": "my-library", "name": {"zh": "我的收藏", "en": "My library"}}
   JSON
   ```

2. 写入完整应用包。示例使用底色和名称首字，无需下载图片。需要图标时将有使用权的 PNG 保存为 `apps/example/icon.png`。**不得使用未经授权的品牌标志。**

   ```sh
   cat > apps/example/app.json <<'JSON'
   {
     "id": "example",
     "name": {"zh": "示例网页", "en": "Example page"},
     "summary": {"zh": "阅读示例域名的用途。", "en": "Read about the purpose of example domains."},
     "category": "work",
     "version": "1.0.0",
     "homepage": "https://example.org/",
     "kind": "web",
     "url": "https://example.org/",
     "color": "#176a7a"
   }
   JSON
   cat > apps/example/skills/read-page/SKILL.md <<'SKILL'
   ---
   name: read-page
   description: 用户想了解示例域名时，阅读当前网页并概括用途。
   ---
   先核对地址栏中的主机为 example.org。阅读标题和第一段，用用户的语言概括示例域名的用途。
   SKILL
   ```

3. 用 iVnc 检查本地目录。每个包会输出 `ok` 或错误原因，有错误时退出码为 1。检查命令无需启动服务或配置主目录。

   ```sh
   ivnc market check .
   ```

4. 将这三个文件发布到 GitHub 或 GitLab 的公开仓库，把仓库地址交给使用者。也可以在仓库根目录打包并检查，发布到可通过 HTTPS 直接下载的地址。

   ```sh
   tar -czf ../my-library.tar.gz market.json apps
   ivnc market check ../my-library.tar.gz
   ```

5. 在 **添加应用 → 来源** 输入仓库或下载地址并检查，预览应有一个应用、一个技能，跳过数为零。添加后即可在市场搜索“示例网页”。

压缩包须为 gzip 压缩的 tar，允许托管平台添加一层公共顶层目录，目录内可再有一层 `market/`。压缩包最多 10 MiB，解压后的 tar 流最多 40 MiB，最多 5000 项（含扩展头）。服务器只在内存中读取市场文件，不解包到磁盘，也不执行包中的程序。请使用 UTF-8 相对路径和普通文件。包含链接、设备、绝对路径、`..` 或非 UTF-8 路径的包会被跳过。支持 GNU 和 PAX 长路径。扩展头与文件头声明的大小冲突，或使用了 GNU 稀疏文件扩展块时，整个压缩包会被拒绝。

## 校验与安装

[读取器](../src/apps/market.rs)按相对路径读取文件树，检查来源、包目录、JSON、网址、图标及技能。未知 JSON 字段会被忽略。技能复用[应用技能解析器](../src/apps/skills/parse.rs)的严格模式。路径越界或任一文件无效时，整个包会被跳过并记录原因，其他应用仍可用。新增或修改内置包后，在仓库根目录运行以下命令检查所有包并在本地验证页面。

```sh
cargo test market
npm --prefix web/ivnc run build
npm --prefix web/ivnc run test:app-market
npm --prefix web/ivnc run test:settings
```

`GET /api/market` 返回来源、应用、技能正文和不可用原因。每个包由 `source` 和 `id` 共同标识。`installed` 列出已关联应用的 `id` 和 `name`，`matching` 还会为每个未关联的匹配应用返回 `missing_skills`。每个社区包的 `digest` 是 SHA-256 摘要，按固定顺序计算，输入包括解析后的 `app.json` 字段和按技能名排序的全部 `SKILL.md` 原文（含 YAML 头部和换行符）。

`GET /api/apps/{id}/skills` 的 `market` 在没有匹配时为 `null`。匹配内置包时返回 `{source, id, missing}`。匹配社区包时还包含来源中英文名称 `source_name`、整个包的 `digest` 和仅列出缺少技能的 `skills` 数组，每项提供 `name`、`description` 和 `body`。

`POST /api/market/install` 接收 `source`、`id`、`lang` 和可选的 UUID v4 `creation_id`。重试时使用同一个 ID，若已创建，按该 ID 查询应用即可。`POST /api/market/adopt` 接收 `source`、`id` 和已有应用的 `app_id`，不再匹配时返回 409。两个接口都采用与应用管理相同的访问限制，写入失败时撤销本次添加。

社区包的每个已安装应用还有 `updates` 技能名称列表。存在变动时，`changes` 按技能提供 `name`、`installed` 和 `new`，其中 `null` 表示该版本没有此技能。`POST /api/market/update` 接收 `source`、`id` 和 `app_id`，只更新指定的应用。

对社区包调用 `install`、`adopt` 或 `update` 时，请在请求体中带上用户查看时收到的 `digest`。缺少摘要或摘要不一致时，服务器返回 HTTP 409 和错误码 `market_changed`，不会创建应用或改写技能和关联信息。客户端应重新获取内容，等用户核对后再次操作。内置包无需传入 `digest`。

`POST /api/market/sources/preview` 接收 `url`，返回一次性 `token`、来源信息、应用预览及跳过数。`POST /api/market/sources` 用 `token` 添加来源。`POST /api/market/sources/refresh` 接收来源 `id`，传空对象时仅检查到期来源。`DELETE /api/market/sources/{id}` 移除来源。以上接口与应用管理使用相同的访问限制。

## 官方技能更新

技能保存在 `$IVNC_HOME/app-skills/<应用 ID>/`。`GET /api/apps/{id}` 的只读字段 `market` 记录来源、包 ID、版本和市场实际写入的技能文件的 SHA-256 摘要。未关联时为 `null`。

iVnc 每次启动时按文件摘要同步已关联的官方包，版本号仅供显示。未修改的技能会随官方包更新或移除，附带资源会保留。新增技能会自动补齐，遇到已有同名文件时跳过。自行修改的技能不会被覆盖，手动删除的技能不会恢复。
