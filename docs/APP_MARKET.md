# 应用市场

## 添加和打开

1. 在空桌面或工具栏的 **＋** 菜单中点 **添加应用**。按分类浏览，或搜索中英文名称、简介和应用 ID。
2. 点图块或名称查看主页、维护方和随应用提供的 AI 技能。技能以纯文本展示。点 **返回** 会保留搜索词和分类。
3. 点 **添加**，iVnc 会创建并打开应用。从 **设置 → 应用 → 添加应用** 进入时，添加后回到列表，需要时再点 **启动**。
4. 已添加的应用可以从桌面点 **打开**。需要另一个账号时，在详情中点 **再添加一个**。每份应用的登录状态、数据和技能各自独立。名称被占用时自动加上序号，例如“小红书 2”。

市场也能识别已有的内置 Chrome、使用自动生成命令的 Chrome 和启动地址与包内网址或主页同主机的网页应用。匹配时忽略大小写、开头的 `www.` 和默认端口，其他子域名和端口须一致。多个包匹配时取 ID 排在最前的一个。

点 **补上 AI 技能**，或在编辑窗口的 **AI 技能** 中点 **添加**，才会为已有应用补齐缺少的技能并关联应用包。多个账号可以在详情中逐个选择。已有同名技能保留原样，登录状态和设置不变。如果合计超过 20 个技能，本次不会写入任何技能。

在 **设置 → 应用 → 编辑 → 更多设置 → AI 技能** 中可以查看、修改或删除技能。清理应用数据会保留技能，删除应用会一起删除技能。使用前请阅读技能说明，了解 AI 操作应用时会参考的指引。

市场中的[网页应用](WEB_APPS.md)在独立窗口中打开，优先使用已安装的 Chrome，也可使用 WebKitGTK 4.1。需要地址栏和标签页时选择 [Chrome](CHROME_APPS.md)。缺少所需浏览器时，卡片会显示原因。市场只创建应用和写入技能，浏览器需要预先安装在服务器上。

要添加自己的网址、主机程序、后台服务、CLI 或远程应用，点列表底部的 **高级：自定义添加**。市场加载失败时也可以直接使用这个入口。

## 内置应用包

当前只有随 iVnc 构建的官方来源。源文件位于仓库的 `market/` 目录。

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

## 校验与安装

[读取器](../src/apps/market.rs)按相对路径读取文件树，检查来源、包目录、JSON、网址、图标及技能。未知 JSON 字段会被忽略。技能复用[应用技能解析器](../src/apps/skills/parse.rs)的严格模式。路径越界或任一文件无效时，整个包会被跳过并记录原因，其他应用仍可用。新增或修改内置包后，在仓库根目录运行以下命令检查所有包并在本地验证页面。

```sh
cargo test market
npm --prefix web/ivnc run build
npm --prefix web/ivnc run test:app-market
npm --prefix web/ivnc run test:settings
```

`GET /api/market` 返回来源、应用、技能正文和不可用原因。每个包的 `installed` 列出已关联应用的 `id` 和 `name`，`matching` 还会为每个未关联的匹配应用返回 `missing_skills`。`GET /api/apps/{id}/skills` 的 `market` 为 `{source, id, missing}` 或 `null`。

`POST /api/market/install` 接收 `source`、`id`、`lang` 和可选的 UUID v4 `creation_id`。重试时使用同一个 ID，若已创建，按该 ID 查询应用即可。`POST /api/market/adopt` 接收 `source`、`id` 和已有应用的 `app_id`，不再匹配时返回 409。两个接口都采用与应用管理相同的访问限制，写入失败时撤销本次添加。

## 官方技能更新

技能保存在 `$IVNC_HOME/app-skills/<应用 ID>/`。`GET /api/apps/{id}` 的只读字段 `market` 记录来源、包 ID、版本和市场实际写入的技能文件的 SHA-256 摘要。未关联时为 `null`。

iVnc 每次启动时按文件摘要同步已关联的官方包，版本号仅供显示。未修改的技能会随官方包更新或移除，附带资源会保留。新增技能会自动补齐，遇到已有同名文件时跳过。自行修改的技能不会被覆盖，手动删除的技能不会恢复。
