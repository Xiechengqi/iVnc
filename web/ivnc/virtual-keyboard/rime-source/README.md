# iVnc 内置键盘拼音词库

| 文件 | 来源和许可 |
| --- | --- |
| `rawdict_utf16_65105_freq.txt.gz` | [Android 开源项目 PinyinIME](https://android.googlesource.com/platform/packages/inputmethods/PinyinIME/) 的同名 UTF-16 原文件，仅用 `gzip -9n` 压缩。© 2009 The Android Open Source Project，[Apache 2.0](NOTICE.android) |
| `kTGHZ2013.txt` | [pinyin-data](https://github.com/mozillazg/pinyin-data) 整理的 [Unihan kTGHZ2013](https://www.unicode.org/reports/tr38/#kTGHZ2013) 读音，保留原文。[Unicode License v3](LICENSE-UNICODE) 和 [MIT](LICENSE.pinyin-data) |
| `corrections.tsv` | 为 iVnc 人工校订的 Android 同音词首选。每行用制表符分隔词语和拼音，词频取 Android 同音词的最高值加一。 |
| `modern.tsv` | 为 iVnc 编写的简体常用词和短句。每行用制表符分隔词语、以空格分音节的无调拼音和等级。1 至 4 级的基础词频依次为 30000、5000、600、200。 |
| `luna_pinyin.schema.yaml` | 为 iVnc 编写的拼音方案，支持简拼、全拼和常见拼写纠错，候选上限为 200，不使用预设词库。 |

iVnc 编译时校验 Android 原文件的 SHA-256，只保留用字属于 GB2312 或《通用规范汉字表》的词条，用后者的全部读音补齐缺字，去声调并以 v 表示 ü。合并同词同音条目时取较高词频，按归一化词频的三次方计算权重。

补充短句时，要兼顾「收了」「瘦了」这样的常用同音词，也要检查连打「我生病了」等长句时的分词。单字加「了、过、着、的、他、她、你、我、吗」的组合在基础词频上加一个小于 1 的数，让同级的同音组合按 Android 中首字对应读音的词频排序。第 4 级可让「约过」等组合排在「越过」等常用词之后。

如果新增或调整的词条超过了原词频大于 1000 的 Android 同音词，引擎测试会列出这对词，并与已审核的清单核对。对 `modern.tsv` 中以「过、着、的、吗、他、她」结尾的词条，检查阈值降为 300。

在仓库根目录用 Node.js 重建并验证：

```sh
npm --prefix web/ivnc ci
npm --prefix web/ivnc run generate:rime-precompiled
node scripts/pinyin_engine_test.mjs
npm --prefix web/ivnc run build
```

编译器与键盘共用 `@zh-keyboard/pinyin` 的 Rime WebAssembly 引擎（© 2025 dusionlike，Apache 2.0）。四个生成文件保存在 `virtual-keyboard/rime-precompiled/`。前端构建把引擎、编译结果、本说明和上述三份许可声明放入 `dist/rime/`，不打包源词库。
