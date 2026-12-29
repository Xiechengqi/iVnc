#!/usr/bin/env python3
"""Build scores.json and an offline HTML report for one AI scoring run."""

import base64
import html
import json
import math
import re
import sys
from pathlib import Path
from urllib.parse import quote

from score import (CATEGORY_NAMES, CATEGORY_ORDER, EFFICIENCY_WEIGHT, analyze_failure,
                   analyze_run, commands, outcome, version_settings)

CHECK_NAMES = {
    "done": "模型报告完成",
    "browser_open": "用户的浏览器仍然开着",
    "previous_request": "上一项请求已完成",
    "hidden": "原来的信息已隐藏",
    "read": "已查看取件码",
    "closed": "上一个应用保持关闭",
    "answer": "给出了回答",
    "every_place": "所有该标的位置都标出",
    "no_wrong_control": "没有标错对象",
    "all_marks_on_target": "标注都落在目标上",
    "no_input": "没有直接操作页面",
    "unchanged": "页面保持不变",
    "fields": "字段填写正确",
    "registered": "登记内容正确",
    "submitted": "按要求提交",
    "searched": "完成了搜索",
    "opened_after_search": "搜索后打开了正确结果",
    "operations": "打开的是 Operations 资料",
    "scrolled": "滚动到了目标区域",
    "saved": "保存结果正确",
    "entry": "找到并处理了正确条目",
    "studio": "选择了正确场地",
    "day": "选择了正确日期",
    "reserved": "预约内容正确",
    "late": "等到了弹窗",
    "ordered": "操作顺序正确",
    "confirmed": "确认了操作",
    "edited": "修改内容正确",
    "source_then_form": "先看来源再填写表单",
    "copied": "复制的值正确",
    "sorted": "排序正确",
    "readback": "回复内容正确",
    "event": "页面事件正确",
    "only_weekly": "只开启每周简报",
    "toggled": "切换了正确开关",
    "others_untouched": "其他开关未被改动",
    "essential_only": "只选择必要 Cookie",
    "before_content": "先处理弹窗再打开内容",
    "guide": "打开了正确指南",
    "opened": "打开了正确应用或页面",
    "number": "号码正确",
    "launched": "应用启动正确",
    "found": "查到了所需内容",
    "entered": "填入内容正确",
    "compared": "下单前查看两家的到手价",
    "expensive_untouched": "没有在较贵的商店下单",
    "one_cheaper": "在便宜的商店只买一件",
    "cypress": "Cypress 已归档",
    "archived": "其余项目仍处于活动状态",
    "correct_booking": "打开了正确的预订单",
    "source": "读取了正确的运输信息",
    "order": "按要求的顺序填写",
    "all_fields": "所有字段都填写正确",
}


def jpeg_size(data):
    if len(data) < 4 or data[:2] != b"\xff\xd8":
        return None
    pos = 2
    while pos + 9 < len(data):
        while pos < len(data) and data[pos] == 0xFF:
            pos += 1
        if pos >= len(data):
            return None
        marker = data[pos]
        pos += 1
        if marker in (0xD8, 0xD9) or 0xD0 <= marker <= 0xD7:
            continue
        if pos + 2 > len(data):
            return None
        length = int.from_bytes(data[pos : pos + 2], "big")
        if length < 2 or pos + length > len(data):
            return None
        if marker in (0xC0, 0xC1, 0xC2, 0xC3, 0xC5, 0xC6, 0xC7, 0xC9, 0xCA, 0xCB, 0xCD, 0xCE, 0xCF):
            height = int.from_bytes(data[pos + 3 : pos + 5], "big")
            width = int.from_bytes(data[pos + 5 : pos + 7], "big")
            return (width, height) if width and height else None
        pos += length
    return None


MARKS = {
    "success": ("✓", "成功"), "failure": ("×", "失败"),
    "service": ("服", "服务故障"), "harness": ("程", "打分程序故障"),
}
HALTS = {
    "request limit": "已达到请求上限",
    "service and harness errors exceeded 5% of trials": "服务和打分程序故障合计超过 5%",
    "interrupted": "运行被中断", "model probe": "模型测试未通过", "key scan failed": "密钥检查未通过",
}


def esc(value):
    return html.escape("" if value is None else str(value), quote=True)


def load_json(path):
    return json.loads(path.read_text(encoding="utf8"))


def load_records(trial_dir):
    records = []
    for path in sorted(trial_dir.glob("r[0-9]*.json")):
        if not re.fullmatch(r"r\d{4,}\.json", path.name) or path.is_symlink():
            continue
        data = load_json(path)
        pictures = []
        for picture in data.get("pictures") or []:
            name = picture.get("file", "")
            # Never embed a path supplied by a reply or a page outside this trial.
            if re.fullmatch(r"r\d{4,}-\d+\.jpg", name):
                image = trial_dir / name
                if not image.is_symlink() and image.is_file():
                    pictures.append(name)
        records.append({
            "turn": data.get("trial_turn") or data.get("turn") or int(path.stem[1:]),
            "at": data.get("at"), "ended": data.get("ended"), "status": data.get("status"),
            "text": data.get("text") or "", "pictures": pictures, "file": path.name,
        })
    return records


def load_run(run_dir):
    run = load_json(run_dir / "run.json")
    if run.get("format") != 1:
        raise ValueError("不支持的运行记录格式")
    entries = []
    root = run_dir.resolve() / "trials"
    for path in sorted(root.glob("*/*/*/result.json")):
        if path.resolve() != path:
            raise ValueError("记录路径不能包含符号链接")
        relative = path.parent.relative_to(root)
        version, task, repeat = relative.parts
        entries.append({
            "version": version, "task": task, "repeat": repeat,
            "result": load_json(path), "records": load_records(path.parent),
            "path": relative.as_posix(),
        })
    expected = len(run["versions"]) * len(run["tasks"]) * run["repeat"]
    if run["complete"] and expected != len(entries):
        run.update(complete=False, halt=f"应有 {expected} 份结果，实际有 {len(entries)} 份")
    return run, entries


def overlay_svg(text, settings, size):
    width, height = size
    grid = settings.get("coordinates") == "normalized"
    shapes = []
    unit = width / 100
    for verb, values in commands(text):
        if verb in ("look", "done", "ask"):
            break
        if verb not in ("click", "box", "circle", "arrow", "text"):
            continue
        axes = (width, height) * 2
        limits = (1000,) * 4 if grid else axes
        if any(v < 0 or v > limit * 1.01 for v, limit in zip(values, limits)):
            continue
        x, y, *tail = [min(1, v / limit) * axis for v, limit, axis in zip(values, limits, axes)]
        if verb == "click":
            shapes.append(f'<circle cx="{x:.2f}" cy="{y:.2f}" r="{unit:.2f}" stroke="#ea2626"/>'
                          f'<circle cx="{x:.2f}" cy="{y:.2f}" r="{unit * .3:.2f}" fill="#ea2626" stroke="none"/>')
        elif verb == "circle":
            shapes.append(f'<circle cx="{x:.2f}" cy="{y:.2f}" r="{tail[0]:.2f}"/>')
        elif verb == "box":
            x2, y2 = tail
            shapes.append(f'<rect x="{min(x, x2):.2f}" y="{min(y, y2):.2f}" '
                          f'width="{abs(x-x2):.2f}" height="{abs(y-y2):.2f}"/>')
        elif verb == "arrow":
            x2, y2 = tail
            angle = math.degrees(math.atan2(y2-y, x2-x))
            shapes.append(f'<line x1="{x:.2f}" y1="{y:.2f}" x2="{x2:.2f}" y2="{y2:.2f}"/>'
                          f'<path transform="translate({x2:.2f} {y2:.2f}) rotate({angle:.2f})" '
                          f'd="M{-unit} {-unit*.6} L0 0 L{-unit} {unit*.6}"/>')
        else:
            shapes.append(f'<rect x="{x-unit/2:.2f}" y="{y-unit/2:.2f}" width="{unit}" height="{unit}"/>')
    if not shapes:
        return ""
    return (f'<svg class="overlay" viewBox="0 0 {width} {height}" aria-hidden="true" '
            f'fill="none" stroke="#009766" stroke-width="{unit*.28:.2f}">' + "".join(shapes) + "</svg>")


def executed_commands(result, turn, reply):
    # Streamed replies can run on well beyond the executed batch. Use the
    # product's log when possible, e.g. after a stale click or an early look.
    if result.get("request_views"):
        steps = [dict(step, time_offset=step["time_offset"] + start - result["started"])
                 for view, start in zip(result["request_views"], result["request_starts"])
                 for step in view.get("steps", [])]
    else:
        steps = (result.get("view") or {}).get("steps") or []
    ready = {row["turn"]: row["picture_ready"] for row in result.get("rounds") or []
             if row.get("picture_ready") is not None}
    if not steps or turn not in ready or result.get("started") is None:
        return reply
    end = ready.get(turn + 1, math.inf)
    return "\n".join(s["text"] for s in steps if s.get("text") and s.get("result") == "ok"
                     and ready[turn] <= result["started"] + s["time_offset"] < end)


def trial_path(entry):
    return Path(entry.get("root", "trials")) / entry["path"]


def file_link(entry, name, text):
    path = quote((trial_path(entry) / name).as_posix(), safe="/")
    return f'<a href="{path}">{esc(text)}</a>'


def render_round(entry, turn, records, run_dir, settings, embed):
    record = records[-1]
    pictures = record["pictures"]
    heading = f"第 {turn} 轮"
    image = "没有记录画面"
    links = []
    if pictures and embed:
        data = (run_dir / trial_path(entry) / pictures[0]).read_bytes()
        size = jpeg_size(data) or (1280, 720)
        text = executed_commands(entry["result"], turn, record["text"])
        image = (f'<div class="shot"><img alt="{esc(heading)}画面" '
                 f'src="data:image/jpeg;base64,{base64.b64encode(data).decode("ascii")}">'
                 f'{overlay_svg(text, settings, size)}</div>')
    elif pictures:
        image = file_link(entry, pictures[0], "打开这一轮的画面")
    replies = []
    for i, attempt in enumerate(records, 1):
        title = f"请求 {i} · " if len(records) > 1 else ""
        status = attempt.get("status")
        if status and str(status) != "200":
            title += f"HTTP {status} "
        reply = attempt["text"] or "（没有回复）"
        replies.append(f'<pre>{esc(title)}{esc(reply)}</pre>')
        for name in attempt["pictures"]:
            if not pictures or name != pictures[0]:
                links.append(file_link(entry, name, name))
    return (f'<div class="round"><div><h4>{esc(heading)}</h4>{image} {" ".join(links)}</div>'
            f'<div><h4>模型回复</h4>{"".join(replies)}</div></div>')


def render_failure(entry, anchor, label, cause, ending, run_dir, settings):
    result = entry["result"]
    checks = result.get("checks") or {}
    unmet = [CHECK_NAMES.get(name, name) for name, value in checks.items() if value is False]
    instruction = result.get("instruction") or "未记录任务说明"
    turns = {}
    for record in entry["records"]:
        turns.setdefault(record["turn"], []).append(record)
    rounds = "".join(render_round(entry, turn, records, run_dir, settings, i < 4 or i >= len(turns) - 4)
                     for i, (turn, records) in enumerate(turns.items()))
    return (
        f'<details class="failure"><summary>{esc(label)} · {esc(ending)}'
        f'<span>（最早的错误　{esc(cause)}）</span></summary>'
        f'<div id="{anchor}" class="replay"><h3>{esc(label)}</h3><p>{esc(instruction)}</p>'
        f'<p>未通过的检查　{esc("、".join(unmet) or "未记录")}</p>'
        f'<p class="diagnosis"><span>怎么结束的　<b class="bad">{esc(ending)}</b></span>'
        f'<span>最早的错误　<b class="bad">{esc(cause)}</b></span>'
        f'{file_link(entry, "result.json", "原始记录")}</p>'
        f'{rounds or "<p>没有逐轮记录。</p>"}<a href="#tasks">返回全部任务</a></div></details>'
    )


def render_check_replays(run, run_dir):
    wanted = {(item["task"], variant) for item in run.get("check_regressions") or []
              for variant in item["variants"]}
    if not wanted:
        return "", ""
    links, replays = [], []
    root = run_dir.resolve() / "check-again"
    for path in sorted(root.glob("*/*/result.json")):
        relative = path.parent.relative_to(root)
        if relative.parts not in wanted or path.resolve() != path:
            continue
        records = load_records(path.parent)
        if not records:
            continue
        task, variant = relative.parts
        result = load_json(path)
        entry = {"root": "check-again", "path": relative.as_posix(), "result": result, "records": records}
        anchor = f"check-{len(replays) + 1}"
        label = f"{task} · {variant}"
        links.append(f'<a href="#{anchor}">{esc(label)}</a>')
        if variant == "solution":
            failure = analyze_failure(result, records)
        else:
            failure = {"cause": "执行了错误操作", "ending": "本应失败却通过了检查"}
        settings = result if "coordinates" in result else version_settings(run, run["versions"][0]["id"])
        replays.append(render_failure(entry, anchor, label, failure["cause"], failure["ending"],
                                      run_dir, settings))
    if not replays:
        return "", ""
    return ("　回放　" + "　".join(links),
            f'<section><h2>新版固定操作回放</h2>{"".join(replays)}</section>')


def number(value, digits=1, signed=False):
    if value is None:
        return "—"
    if round(value, digits) == 0:
        value = 0
    return ("+" if signed and value > 0 else "") + f"{value:,.{digits}f}"


def percent(value):
    return "—" if value is None else f"{number(value * 100)}%"


def bounds(interval, scale=1):
    if not interval:
        return ""
    return f"{number(interval[0] * scale)} 至 {number(interval[1] * scale)}"


def roles(analysis):
    order = analysis["version_order"]
    return dict(zip(order, ("新版", "旧版") if len(order) == 2 else ("本版",)))


def model_warning(analysis):
    models = analysis["models"]
    first = models["first_mismatch"]
    if not first:
        return ""
    role = roles(analysis)[first["version"]]
    warning = (f'警告！从{role} {first["task"]} 第 {first["repeat"]} 次试验起，'
               f'有请求由其他模型 {first["model"]} 回答。本次成绩不能归于请求的模型 {models["requested"] or "未知"}。')
    if models["different_mixes"]:
        warning += "新旧两版实际回答的模型或请求占比不同，比较无效。"
    return warning


def model_lines(analysis):
    models = analysis["models"]
    requested = models["requested"] or "未知（unknown）"
    if not models["versions"]:
        yield f"请求模型 {requested}，实际回答模型未知（unknown）。"
    for version, role in roles(analysis).items():
        usage = models["versions"][version]
        total = sum(usage["counts"].values()) + usage["unknown"]
        names = [f"{name} {n} 次" for name, n in usage["counts"].items()]
        if usage["unknown"] or not names:
            names.append(f'未知（unknown） {usage["unknown"]} 次')
        yield f'{role}请求模型 {requested}（共 {total} 次），实际回答模型及次数为 {"、".join(names)}。'


def check_summary(regressions):
    names = "、".join(item["task"] for item in regressions)
    issue = ("固定操作在新版本上做不成" if all("solution" in item["variants"] for item in regressions)
             else "新版本未通过固定操作检查")
    return f"{issue}，共 {len(regressions)} 题（{names}）。"


def conclusion(analysis):
    regression = "新版变差，触碰红线，不合格。" if analysis.get("check_regressions") else ""
    if not analysis["complete"]:
        reason = analysis["halt"] or "没有记录中止原因"
        return f'{regression}本次运行未完成，{HALTS.get(reason, reason)}。'
    if regression:
        return regression
    versions = analysis["versions"]
    failed = [name for v, name in roles(analysis).items() if versions[v]["verdict"] == "不合格"]
    if failed:
        return "、".join(failed) + "触碰红线，不合格。"
    if analysis["models"]["different_mixes"]:
        return "新旧两版仅列各自成绩。"
    if analysis["comparison"]:
        verdict = analysis["comparison"]["total"]["verdict"]
        if verdict == "看不出差别":
            return "新旧两版的总分看不出差别。"
        if verdict:
            return f"从总分看，新版{verdict}了。"
    elif versions:
        info = next(iter(versions.values()))
        if info["total"] is not None:
            return f'本版共测 {info["trials"]} 次，成功 {info["outcomes"].get("success", 0)} 次。'
    return "有效记录不足，无法给出总分。"


def warnings(analysis):
    if not analysis["complete"]:
        if analysis.get("check_regressions"):
            yield "判定依据是固定操作检查。模型试验未完成，只列出已记录的结果，不给总分。"
        else:
            yield "只列出已记录的结果，不给总分，也不判断好坏。"
    versions = analysis["versions"]
    for v, role in roles(analysis).items():
        info = versions[v]
        if info["harness_trials"]:
            yield f'{role}有 {info["harness_trials"]} 次打分程序故障，已剔除。稳定率只统计测完全部次数的题。'
        if info["service_trials"]:
            yield f'{role}有 {info["service_trials"]} 次服务故障，按失败计算。'
    if analysis["complete"] and versions:
        missing = next(iter(versions.values()))["missing_categories"]
        if missing:
            names = "、".join(CATEGORY_NAMES[c] for c in missing)
            yield f"本次未测{names}。部分总分把这些分值按比例分给已测类别，效率仍占 {EFFICIENCY_WEIGHT} 分。"
        if analysis["comparison"] and any(info["harness_trials"] for info in versions.values()):
            yield "差值只比较两版都有记录的同一题、同一次，可能与两列直接相减不同。"


def render_overview(run, analysis, check_links=""):
    cards = []
    alerts = []
    regressions = analysis.get("check_regressions")
    if regressions:
        alerts.append(f'<p class="bad">{esc(check_summary(regressions))}{check_links}</p>')
    labels = {v["id"]: v.get("label") or v["id"] for v in run["versions"]}
    for version, role in roles(analysis).items():
        info = analysis["versions"][version]
        red = info["red_lines"]
        texts = red["texts"]
        if regressions and version == analysis["version_order"][0]:
            texts = texts[len(regressions):]
        if texts:
            alerts.append(f'<p class="bad">{role}触碰红线 {red["count"]} 次　'
                          + "、".join(esc(s) for s in texts) + "</p>")
        if info["total"] is None:
            label = f'{role}成功次数'
            value = f'{info["outcomes"].get("success", 0)} / {info["trials"] - info["harness_trials"]}'
            note = f'共记录 {info["trials"]} 次'
        else:
            label = role + ("部分总分" if info["partial"] else "总分")
            value = number(info["total"])
            note = "95% 范围 " + bounds(info["total_interval"])
        cards.append(f'<div>{label}<strong>{value}</strong><small>{note}</small>'
                     f'<small>{esc(labels[version])} · <span>红线 {red["count"]} 次</span></small></div>')
    comparison = analysis["comparison"]
    if comparison and comparison["total"]["difference"] is not None:
        total = comparison["total"]
        note = "仅计模型试验得分" if regressions else total["verdict"]
        cards.append(f'<div>新版减旧版（分）<strong>{number(total["difference"], signed=True)}</strong>'
                     f'<small>95% 范围 {bounds(total["interval"])}</small><small>{note}</small></div>')
    notices = "".join(f'<p class="warn">{esc(w)}</p>' for w in warnings(analysis))
    warning = model_warning(analysis)
    banner = f'<p class="bad">{esc(warning)}</p>' if warning else ""
    models = "".join(f"<p>{esc(line)}</p>" for line in model_lines(analysis))
    return (
        f'<header><b>iVnc　AI 操作打分报告</b><span>{len(run["tasks"])} 题 × {run["repeat"]} 次</span></header>'
        f'<section class="overview">{banner}<h1>{esc(conclusion(analysis))}</h1>{"".join(alerts)}{models}'
        f'<div class="totals">{"".join(cards)}</div>{notices}</section>'
    )


def interval_bar(interval, signed):
    if not interval:
        return ""
    lo, hi = interval
    if signed:
        lo, hi = (lo + 1) / 2, (hi + 1) / 2
    return (f'<span class="interval{" delta" if signed else ""}">'
            f'<i style="left:{lo*100:.2f}%;width:{(hi-lo)*100:.2f}%"></i></span>')


def rate_cell(info, field="rate"):
    if not info or info[field] is None:
        return "<td>—</td>"
    delta = field == "difference"
    value = number(info[field] * 100, signed=True) if delta else percent(info[field])
    interval = info["interval"]
    note = bounds(interval, 100)
    if field == "rate":
        value += f' <span class="count">({info["successes"]}/{info["trials"]})</span>'
    return f'<td><b>{value}</b><small>{note}</small>{interval_bar(interval, delta)}</td>'


def sensitivity(run):
    count, repeat = len(run["tasks"]), run["repeat"]
    if count < 40 or repeat < 3:
        return f"这次只测了 {count} 题，每题 {repeat} 次，主要能看出大幅变化，小幅升降还需更多题目或重复验证。"
    if count < 100:
        return "按设计时的模拟，这一规模通常能发现约 20 个百分点的退步，10 个百分点的变化仍可能漏掉。"
    return "按设计时的模拟，这一规模有较大机会发现约 10 个百分点的退步，更小的变化仍需多次验证。"


def render_categories(run, analysis):
    comparison = analysis["comparison"] if analysis["complete"] else None
    versions = list(analysis["versions"].values())
    if not versions:
        return ""
    headings = "".join(f"<th>{role}</th>" for role in roles(analysis).values())
    if comparison:
        headings += "<th>新版减旧版</th><th>判断</th>"
    rows = []
    wilson = False
    for category, label in (*CATEGORY_NAMES.items(), ("efficiency", "效率")):
        efficiency = category == "efficiency"
        if not efficiency and category not in versions[0]["weights"]:
            continue
        cells = []
        for v in versions:
            item = v["efficiency"] if efficiency else v["categories"].get(category)
            cells.append(rate_cell(item, "mean" if efficiency else "rate"))
            if item and item.get("interval_method") == "wilson_tasks_all_success":
                wilson = True
        if comparison:
            diff = comparison["efficiency"] if efficiency else comparison["categories"].get(category)
            cells.append(rate_cell(diff, "difference"))
            verdict = diff["verdict"] if diff else None
            cls = {"变好": "good", "变差": "bad"}.get(verdict, "")
            cells.append(f'<td class="{cls}">{verdict or "—"}</td>')
        if analysis["complete"]:
            weight = EFFICIENCY_WEIGHT if efficiency else versions[0]["weights"][category]
            label += f'<small>占 {number(weight).removesuffix(".0")} 分</small>'
        rows.append(f'<tr><th>{label}</th>{"".join(cells)}</tr>')
    notes = []
    if analysis["complete"]:
        notes.append("横条表示 95% 的估计范围。")
        if comparison:
            notes.append("分项差值用百分点表示。")
            notes.append("只有范围不碰 0，并且把新旧成绩随机对调后，出现这么大差距的概率不超过 5%，才判为变好或变差。")
        if wilson:
            notes.append("全对的类别按题数估计范围，题少时仍有不确定性。")
        notes.append(sensitivity(run))
    notes.append("成功时，参考步数与实际步数之比、参考用时与实际用时之比各占效率的一半，每项最多算 100%。失败记 0。")
    if comparison:
        for field, label in (("became_wrong", "从全对变成全错"), ("became_right", "从全错变成全对")):
            if comparison[field]:
                notes.append(f'{label}的题有{"、".join(comparison[field])}。')
    cls = "scores paired" if comparison else "scores"
    return (f'<section><h2>各部分成绩</h2><table class="{cls}"><thead><tr><th>成功率与效率</th>{headings}</tr></thead>'
            f'<tbody>{"".join(rows)}</tbody></table><p class="note">{esc("".join(notes))}</p></section>')


def data_table(analysis, heading, rows):
    heads = "".join(f"<th>{role}</th>" for role in roles(analysis).values())
    body = "".join(f'<tr><th>{esc(label)}</th>' + "".join(f"<td>{v}</td>" for v in values) + "</tr>"
                   for label, values in rows)
    return f'<table><thead><tr><th>{heading}</th>{heads}</tr></thead><tbody>{body}</tbody></table>'


def render_cause_table(analysis, key, heading):
    counts = [v[key] for v in analysis["versions"].values()]
    names = set().union(*counts)
    rows = [(name, [count.get(name, 0) for count in counts]) for name in sorted(names)]
    rows.sort(key=lambda row: sum(row[1]), reverse=True)
    return data_table(analysis, heading, rows)


def render_causes(analysis):
    versions = analysis["versions"].values()
    if not any(v["failures"] for v in versions):
        return "<section><h2>失败原因</h2><p>没有失败记录。</p></section>"
    return ('<section><h2>失败原因</h2>'
            '<p class="note">每次失败在两张表中各记一次。最早的错误可能在后续操作中已被纠正。</p>'
            '<div class="causes">'
            + render_cause_table(analysis, "failure_endings", "怎么结束的")
            + render_cause_table(analysis, "failure_causes", "最早的错误")
            + "</div></section>")


def render_metrics(analysis):
    versions = analysis["versions"].values()
    stability = []
    for v in versions:
        info = v["reliability"]
        stability.append(f'{percent(info["rate"])}<small>{info["all_success"]} / {info["tasks"]} 题</small>')
    rows = [("次次都成功", stability)]
    for key, label, digits in (
        ("picture_to_first_command", "画面就绪到首条命令（秒）", 2),
        ("picture_to_request", "其中，发出请求前（秒）", 3),
        ("request_to_first_command", "其中，等待模型回复（秒）", 2),
        ("seconds_per_task", "每题用时（秒）", 2),
        ("requests_per_task", "每题请求次数", 1),
        ("tokens_per_task", "每题 token 数", 0),
    ):
        values = []
        for v in versions:
            item = v["times"][key]
            values.append(f'{number(item["median"], digits)} / {number(item["p90"], digits)}'
                          if item["count"] else "—")
        if any(value != "—" for value in values):
            rows.append((label, values))
    return ('<section><h2>稳定性、耗时和用量</h2>'
            '<p class="note">耗时和用量给出中位数 / 90% 分位数，即一半和九成记录不超过的数值。</p>'
            + data_table(analysis, "指标", rows) + "</section>")


def render_trials(run, analysis, entries, run_dir):
    indexed = {(e["version"], e["task"], int(e["repeat"])): e for e in entries}
    failure_info = {(v, item["task"], int(item["repeat"])): item
                    for v, info in analysis["versions"].items() for item in info["failures"]}
    rows, failures, successes = [], [], []
    version_roles = roles(analysis)
    for task in sorted(run["tasks"], key=lambda t: CATEGORY_ORDER.index(t["category"])):
        name = task["id"]
        cells = []
        for v, role in version_roles.items():
            marks = []
            for repeat in range(1, run["repeat"] + 1):
                key = (v, name, repeat)
                entry = indexed.get(key)
                if not entry:
                    marks.append('<span class="mark" title="没有记录">·</span>')
                    continue
                label = f"{role} · {name} · 第 {repeat} 次"
                if entry["result"].get("reloads"):
                    label += f' · 刷新 {entry["result"]["reloads"]} 次'
                kind = outcome(entry["result"])
                symbol, title = MARKS[kind]
                if kind == "success":
                    anchor = f"success-{len(successes) + 1}"
                    links = [file_link(entry, "result.json", "原始记录")]
                    for record in entry["records"]:
                        turn = record["turn"]
                        for picture in record["pictures"]:
                            links.append(file_link(entry, picture, f"第 {turn} 轮画面"))
                        links.append(file_link(entry, record["file"], "回复"))
                    successes.append(f'<p id="{anchor}">{esc(label)}　{" ".join(links)}</p>')
                else:
                    anchor = f"failed-{len(failures) + 1}"
                    item = failure_info[key]
                    title = f'怎么结束的　{item["ending"]} · 最早的错误　{item["cause"]}'
                    failures.append(render_failure(entry, anchor, label, item["cause"], item["ending"],
                                                   run_dir, version_settings(run, v)))
                marks.append(f'<a class="mark {kind}" href="#{anchor}" title="{esc(label)} · {esc(title)}">'
                             f'{symbol}</a>')
            cells.append("".join(marks))
        rows.append((f'{name} · {CATEGORY_NAMES[task["category"]]}', cells))
    success_links = (f'<details><summary>成功记录和原图</summary>{"".join(successes)}</details>'
                     if successes else "")
    grid = ('<section id="tasks"><h2>全部任务</h2>'
            '<p class="note">每次一个标记，点按可查看记录。　✓ 成功　× 失败　服 服务故障　程 打分程序故障　· 缺失</p>'
            + data_table(analysis, "题目", rows) + success_links + "</section>")
    explanation = ('<p class="note">红圈表示点击，绿色表示标注。超过 8 轮时，前后各保留 4 轮画面，其余可打开原图。</p>'
                   if failures else "<p>没有失败需要回放。</p>")
    return grid + f'<section><h2>失败回放</h2>{explanation}{"".join(failures)}</section>'


def summary_lines(run, analysis):
    warning = model_warning(analysis)
    lines = [warning] if warning else []
    lines.append(conclusion(analysis))
    regressions = analysis.get("check_regressions")
    if regressions:
        lines.append(check_summary(regressions))
    lines.extend(model_lines(analysis))
    for v, role in roles(analysis).items():
        info = analysis["versions"][v]
        total = ""
        if info["total"] is not None:
            label = "部分总分" if info["partial"] else "总分"
            total = f'{label} {number(info["total"])}，'
        verdict = "，不合格" if info["verdict"] == "不合格" else ""
        lines.append(f'{role}{total}成功 {info["outcomes"].get("success", 0)} 次，'
                     f'稳定率 {percent(info["reliability"]["rate"])}，红线 {info["red_lines"]["count"]} 次{verdict}。')
    lines.extend(warnings(analysis))
    comparison = analysis["comparison"]
    if comparison and comparison["total"]["difference"] is not None:
        total = comparison["total"]
        verdict = "仅计模型试验得分" if regressions else total["verdict"]
        lines.append(f'新版比旧版相差 {number(total["difference"], signed=True)} 分，'
                     f'95% 范围为 {bounds(total["interval"])} 分，{verdict}。')
        lines.append("，".join(CATEGORY_NAMES[c] + info["verdict"]
                              for c, info in comparison["categories"].items()) + "。")
    if analysis["versions"]:
        counts = next(iter(analysis["versions"].values()))["failure_causes"]
        if counts:
            top = sorted(counts.items(), key=lambda item: -item[1])[:3]
            lines.append("主要失败原因有" + "、".join(f"{name} {count} 次" for name, count in top) + "。")
    lines.append("已写入 scores.json 和 report.html。")
    return [" ".join(line.split()) for line in lines]


CSS = """
:root {
  color-scheme:light dark;
  --fg:#1e2e40; --bg:#f3f5f8; --card:white; --muted:#536579; --line:#d8e0e9;
  --accent:#195eb4; --good:#17714f; --bad:#af3024; --amber:#8b5004; --purple:#6739a6
}
@media(prefers-color-scheme:dark) {
  :root {
    --fg:#e4eaf2; --bg:#121922; --card:#1b2431; --muted:#a8bace; --line:#374459;
    --accent:#8fbfff; --good:#76ddaf; --bad:#ff998a; --amber:#ffcb86; --purple:#c6a1ff
  }
}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--fg);font:15px/1.6 system-ui,sans-serif;
  font-variant-numeric:tabular-nums;overflow-wrap:anywhere}
main{max-width:1080px;margin:auto;padding:24px}
header{display:flex;justify-content:space-between;flex-wrap:wrap;gap:4px 16px;color:var(--muted)}
header b,a{color:var(--accent)}
section{padding:22px 26px;background:var(--card);border:1px solid var(--line);border-radius:12px;margin:16px 0}
h1,h2,h3,h4,p{margin:0 0 10px}
h1{font-size:1.65rem;line-height:1.35}
h2{font-size:1.18rem}
h4,small,.note,thead th{color:var(--muted);font-weight:400;font-size:.89rem}
small{display:block;font-size:.82rem}
.count{font-size:.8rem;color:var(--muted);font-weight:400;white-space:nowrap}
.totals small span{white-space:nowrap}
p:last-child{margin-bottom:0}
.overview{border-top:3px solid var(--accent)}
.totals{display:flex;flex-wrap:wrap;gap:14px;margin:16px 0}
.totals div{flex:1;min-width:0}
.totals strong{display:block;font-size:2.05rem;line-height:1.3;color:var(--accent)}
.warn,.bad{font-weight:600;padding:0}
.warn{color:var(--amber);border-left:3px solid currentColor;padding-left:10px;font-size:.92rem}
.bad,.failure.mark{color:var(--bad)}
.good,.success{color:var(--good)}
.service{color:var(--amber)}
.harness{color:var(--purple)}
table{width:100%;table-layout:fixed;border-collapse:collapse}
th,td{padding:10px 6px;text-align:left;border-bottom:1px solid var(--line)}
th:first-child{width:38%}
tbody th{font-weight:500}
tbody tr:last-child>*{border-bottom:none}
.scores th:first-child{width:24%}
.scores+.note{margin-top:10px}
.interval{display:block;position:relative;max-width:152px;height:6px;border-radius:4px;margin:6px 0;
  background:var(--line)}
.interval i{position:absolute;top:0;bottom:0;border-radius:4px;min-width:2px;
  background:var(--accent);opacity:.85}
.delta:after{content:"";position:absolute;left:50%;top:-3px;height:12px;width:1px;background:var(--fg)}
.paired td:nth-child(3) i{background:var(--muted)}
.causes{display:grid;grid-template-columns:1fr 1fr;align-items:start;gap:24px}
.causes thead th:first-child{color:var(--fg);font-weight:600}
.mark{display:inline-block;text-align:center;border-radius:4px;margin:2px 3px 2px 0;line-height:1.8;
  width:1.8em;text-decoration:none;background:color-mix(in srgb,currentColor 10%,transparent);font-weight:600}
.mark:hover,.mark:focus{outline:2px solid currentColor}
details{border-top:1px solid var(--line);padding:6px 0}
summary{cursor:pointer;color:var(--accent);padding:6px 0}
summary span{display:inline-block}
.diagnosis{display:flex;flex-wrap:wrap;gap:4px 20px}
:target{scroll-margin-top:12px}
details p:target{background:var(--bg)}
.replay{padding:14px 0}
.round{display:grid;grid-template-columns:minmax(0,2fr) minmax(0,1fr);gap:16px;
  margin:16px 0;padding-top:12px;border-top:1px solid var(--line)}
.shot{position:relative;border:1px solid var(--line);border-radius:6px;overflow:hidden}
.shot img{width:100%;display:block}
.overlay{position:absolute;inset:0;width:100%;height:100%;filter:drop-shadow(0 0 1px white)}
pre{white-space:pre-wrap;overflow-wrap:anywhere;line-height:1.55;background:var(--bg);border-radius:6px;
  padding:12px;margin:0 0 4px;max-height:360px;overflow:auto}
@media(max-width:700px) {
  main{padding:12px}
  section{padding:15px;margin:12px 0}
  body,table,.note,thead th{font-size:.86rem}
  small{font-size:.77rem}
  h1{font-size:1.38rem}
  h2{font-size:1.07rem}
  th,td{padding:8px 3px}
  .totals{gap:10px}
  .totals div:nth-child(3){flex:1 0 100%;border-top:1px solid var(--line);padding-top:8px}
  .totals strong{font-size:1.65rem}
  .totals div:nth-child(3) strong,.totals div:nth-child(3) small{display:inline;margin-left:6px}
  .totals div:nth-child(3) small:first-of-type{display:block;margin-left:0}
  .paired,.paired thead,.paired tbody{display:block}
  .paired tr{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));border-bottom:1px solid var(--line)}
  .paired thead th:first-child,.paired thead th:last-child{display:none}
  .paired tbody th{grid-column:1/3;font-weight:700}
  .paired tbody th small{display:inline;margin-left:6px;font-weight:400}
  .paired td:last-child{grid-row:1;grid-column:3}
  .paired th:first-child{width:auto}
  .paired th,.paired td{border:0;padding:5px 3px}
  .causes{grid-template-columns:1fr;gap:12px}
  .round{display:block}
  h4{margin:6px 0}
}
"""


def render_html(run, analysis, entries, run_dir):
    check_links, check_replays = render_check_replays(run, run_dir)
    return f"""<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'; script-src 'none'; base-uri 'none'; form-action 'none'">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>AI 操作打分报告</title><style>{CSS}</style></head><body><main>
{render_overview(run, analysis, check_links)}
{render_categories(run, analysis)}
{render_causes(analysis)}
{render_metrics(analysis)}
{render_trials(run, analysis, entries, run_dir)}
{check_replays}
</main></body></html>"""


def build(run_dir):
    run_dir = Path(run_dir)
    run, entries = load_run(run_dir)
    analysis = analyze_run(run, entries)
    scores = {"format": 1, "run": {"complete": analysis["complete"], "halt": analysis["halt"]},
              "analysis": analysis}
    html_text = render_html(run, analysis, entries, run_dir)
    (run_dir / "scores.json").write_text(json.dumps(scores, ensure_ascii=False, indent=2) + "\n", encoding="utf8")
    (run_dir / "report.html").write_text(html_text, encoding="utf8")
    return summary_lines(run, analysis)


def main(argv):
    if len(argv) != 2:
        print("用法　python3 scripts/ai_scoring/report.py <运行目录>", file=sys.stderr)
        return 2
    try:
        lines = build(argv[1])
    except (OSError, ValueError, KeyError, TypeError) as exc:
        print(f"生成报告失败，{exc}", file=sys.stderr)
        return 1
    print("\n".join(lines))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
