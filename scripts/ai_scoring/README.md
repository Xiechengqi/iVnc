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

`--check` 不访问真实服务，用内置脚本模型先检查题目和裁判；真实运行默认也会先做这个检查，`--skip-check` 可跳过。还可以用 `--set page,apps,show` 选任务组、`--only task` 选一题、`--max-requests N` 改请求上限。

结果在 `--out` 指定的目录：`run.json` 是总清单，`trials/<版本>/<任务>/<重复次数>/` 里有 `result.json`、请求证据、屏幕图片和消息记录，`probe/<版本>/probe.ndjson` 是产品自己的模型测试输出。密钥和服务地址不得写入这些文件。

增加任务时，在 `tasks.py` 中给出用户指令、固定脚本解法、错误变体、页面裁判、参考步数和参考秒数；页面 fixture 在 `pages.html`。随后先运行 `python3 scripts/ai_scoring/run.py --new <ivnc> --out <dir> --check` 确认解法通过且所有错误变体都失败。纯逻辑单元测试不启动浏览器：`cd scripts/ai_scoring/tests && python3 -m unittest`。
