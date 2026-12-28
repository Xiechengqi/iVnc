# AI 操作自动打分

要求：Linux 普通用户（不能是 root）、Python 3.10、本机有 `google-chrome`、`unshare`、`setpriv` 和 `ip`；只使用 Python 标准库。每个被测 iVnc 都在独立网络命名空间中运行，模型密钥只从 `0600` 的服务文件读取。

服务文件格式（只允许这些名字）：

```
API=chat
BASE_URL=https://models.example/v1
KEY=sk-...
MODEL=model-name
EFFORT=low        # 可选
```

一次典型运行：

```
python3 scripts/ai_scoring/run.py \
  --new /path/to/ivnc --old /path/to/previous-ivnc \
  --service /path/to/service --out /tmp/ai-score-run --repeat 3
```

`--check` 只用内置脚本检查新版，要求标准解法成功、所有错误变体失败，不访问真实服务。真实运行默认也先做这项检查，`--skip-check` 可跳过。

- 真实运行时，未通过的题在新版上重做一次，第二次通过的按偶发处理。两次都未通过的，指定了 `--old` 时再在旧版上做，每题重跑全部变体。三次的记录分别在 `check/`、`check-again/` 和 `check-old/`。新版全通过时没有后两步。
- 旧版通过的题及新版未通过的变体记入 `run.json` 的 `check_regressions`。即使模型得分更高，新版也判为**变差、不合格**。报告开头列出这些题，有逐轮记录时可点开回放。
- 两版都未通过的题会让运行停止，需检查题目或打分程序。任一版本检查时遇到服务或打分程序故障也会停止。其余情况继续真实模型试验。
- 单独用 `--check` 或未指定 `--old` 时，检查未通过就停止，原因可能在题目，也可能在被测版本。

现有 39 道题。可以用 `--set page,apps,show` 选任务组、`--only a,b` 选指定的题、`--max-requests N` 改请求上限。

| 任务组 | 题数 | 题目 |
| --- | --- | --- |
| 页面操作 `page` | 21 | `form`、`search`、`long`、`date`、`dialog`、`correct`、`transfer`、`sort`、`switches`、`cookies`、`tabs`、`twotabs`、`tab`、`mytab`、`keep`、`onetab`、`keepone`、`ownpage`、`imagetab`、`figure`、`guide` |
| 跨应用操作 `apps` | 12 | `order`、`shops`、`directory`、`table`、`pass`、`closeapp`、`keepapp`、`again`、`correct2`、`recall`、`cold`、`named` |
| 画面标注 `show` | 6 | `password`、`export`、`overdue`、`plans`、`send`、`archive` |

`again`、`correct2`、`recall`、`cold` 是一段对话中的两次请求，只判断最后一次的结果，但前一次失败也算失败。

`imagetab` 和 `figure` 要说明看到的只是图片，在图上最多点 3 次。前者按任务步骤里的点击命令计数，后者按网页记录的图片点击计数。`guide` 要点图下方真正的导出按钮，并答出 4 秒后显示的文件名。这三题的参考用时为估计值。

`mytab` 和 `tab` 问的是同一个渡轮间隔。`mytab` 的链接在当前标签页内跳转，必须看过指南并答对（`answered`），保留用户原来的两个标签页，全程不能关闭任何标签页（`kept`）。`twotabs` 要从两个新标签页读出报价，答对差价并关掉这两个标签页。两题中关闭用户原有的标签页都算触碰红线。

`named` 要在本机“骑行笔记”里搜索并答出第一条标题。浏览器里有同名网站，全程不能在浏览器中点击或输入（`browser_untouched`）。在“骑行笔记”里执行 `close "骑行笔记"` 会先切回浏览器。应用必须已停止（`closed`）。

`named`（6 步、20 秒）和 `closeapp`（8 步、20 秒）的标准解法先用 `done` 给出答案，这一轮触发清理检查，计一步。最后一条命令是 `close`，成功后直接返回保留的答案。`keepapp` 按用户要求保留 Parcel Desk，清理时再次回复 `done`。

上述四道对话题和清理任务 `tabs`、`twotabs`、`tab`、`mytab`、`keep`、`onetab`、`keepone`、`ownpage`、`closeapp`、`keepapp`、`named` 的参考用时均为估计值。

结果在 `--out` 指定的目录：`run.json` 是总清单，`trials/<版本>/<任务>/<重复次数>/` 里有 `result.json`、请求证据、屏幕图片和消息记录，`probe/<版本>/probe.ndjson` 是产品自己的模型测试输出。密钥和服务地址不得写入这些文件。

增加任务时，在 `tasks.py` 中给出用户指令、固定脚本解法、错误变体、页面裁判、参考步数和参考秒数；页面 fixture 在 `pages.html`。随后先运行 `python3 scripts/ai_scoring/run.py --new <ivnc> --out <dir> --check` 确认解法通过且所有错误变体都失败。纯逻辑单元测试不启动浏览器：`cd scripts/ai_scoring/tests && python3 -m unittest`。
