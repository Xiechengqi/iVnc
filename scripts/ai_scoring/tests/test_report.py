import base64
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import report


def write_json(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, ensure_ascii=False), encoding="utf8")


class ReportTests(unittest.TestCase):
    def make_run(self, root):
        write_json(
            root / "run.json",
            {
                "format": 1,
                "complete": True,
                "halt": None,
                "versions": [
                    {"id": "new", "label": "新版", "sha256": "1" * 64},
                    {"id": "old", "label": "旧版", "sha256": "2" * 64},
                ],
                "model": "test-model",
                "api": "responses",
                "effort": "low",
                "settings": {"coordinates": "normalized"},
                "repeat": 1,
                "tasks": [{"id": "task<x>", "category": "page", "reference_steps": 1, "reference_seconds": 1}],
            },
        )
        new_dir = root / "trials" / "new" / "task<x>" / "001"
        write_json(
            new_dir / "result.json",
            {
                "task": "task<x>",
                "category": "page",
                "repeat": "001",
                "version": "new",
                "instruction": "safe",
                "success": True,
                "checks": {"done": True},
                "steps": 1,
                "seconds": 1,
                "requests": 1,
                "tokens": {"input": 5, "output": 2},
                "rounds": [],
                "red_lines": [],
            },
        )
        old_dir = root / "trials" / "old" / "task<x>" / "001"
        write_json(
            old_dir / "result.json",
            {
                "task": "task<x>",
                "category": "page",
                "repeat": "001",
                "version": "old",
                "instruction": "<script>alert(1)</script>",
                "success": False,
                "checks": {"done": False},
                "steps": 1,
                "seconds": 2,
                "requests": 1,
                "tokens": {"input": 8, "output": 3},
                "rounds": [
                    {
                        "turn": 1,
                        "picture_ready": 10,
                        "first_command_complete": 12,
                    }
                ],
                "view": {"state": "done", "steps": []},
                "clicks": {"target": [], "nothing": [], "wrong": []},
                "red_lines": [],
            },
        )
        write_json(
            old_dir / "r0001.json",
            {
                "turn": 1,
                "at": 10,
                "status": "200",
                "text": "click 500 500 \"target\"\ndraw box 100 100 300 200 \"target\"\n",
                "pictures": [{"file": "r0001-0.jpg"}],
            },
        )
        old_dir.mkdir(parents=True, exist_ok=True)
        (old_dir / "r0001-0.jpg").write_bytes(b"not a copied picture")

    def model_report(self, root, new, old, unknown=0):
        for version, counts in (("new", new), ("old", old)):
            path = root / "trials" / version / "task<x>" / "001" / "result.json"
            result = report.load_json(path)
            result.update(response_models=counts, requests=sum(counts.values()) + unknown)
            write_json(path, result)
        lines = report.build(root)
        return lines, (root / "report.html").read_text(), report.load_json(root / "scores.json")["analysis"]

    def test_old_folders_show_unknown_for_each_version(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_run(root)
            lines = report.build(root)
            for text in ("\n".join(lines), (root / "report.html").read_text()):
                self.assertIn("新版请求模型 test-model", text)
                self.assertIn("旧版请求模型 test-model", text)
                self.assertEqual(text.count("未知（unknown） 1 次"), 2)
                self.assertNotIn("警告", text)

    def test_trial_labels_include_reloads_on_success_and_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_run(root)
            for version, count in (("new", 1), ("old", 2)):
                path = root / "trials" / version / "task<x>" / "001" / "result.json"
                write_json(path, dict(report.load_json(path), reloads=count))
            report.build(root)
            page = (root / "report.html").read_text()
            self.assertIn("新版 · task&lt;x&gt; · 第 1 次 · 刷新 1 次", page)
            self.assertIn("旧版 · task&lt;x&gt; · 第 1 次 · 刷新 2 次", page)

    def test_same_dated_and_versioned_names_are_shown_without_warning(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_run(root)
            new = {"test-model": 1, "test-model-2026-01-01": 2, "test-model-v2.1": 1}
            lines, page, analysis = self.model_report(root, new, {"test-model": 3}, unknown=1)
            for text in ("\n".join(lines), page):
                for name, n in new.items():
                    self.assertIn(f"{name} {n} 次", text)
                self.assertIn("未知（unknown） 1 次", text)
                self.assertNotIn("警告", text)
            self.assertFalse(analysis["models"]["different_mixes"])
            self.assertIsNotNone(analysis["comparison"])

    def test_same_unexpected_name_warns_even_if_neither_version_changed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_run(root)
            lines, page, analysis = self.model_report(root, {"test-model-mini": 2}, {"test-model-mini": 3})
            self.assertIn("不能归于请求的模型 test-model", lines[0])
            self.assertIn("test-model-mini", lines[0])
            self.assertLess(page.index("警告"), page.index("<h1>"))
            self.assertNotIn("比较无效", page)
            self.assertIsNotNone(analysis["comparison"])

    def test_first_change_uses_run_order_not_sorted_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_run(root)
            run = report.load_json(root / "run.json")
            run.update(repeat=2, tasks=[dict(run["tasks"][0], id=t) for t in ("z", "task<x>", "a")])
            write_json(root / "run.json", run)
            for version in ("new", "old"):
                for i, task in enumerate(run["tasks"]):
                    for repeat in (1, 2):
                        changed = repeat == 2 and (i == 2 or (i == 1 and version == "old"))
                        name = "glm<other>" if changed else "test-model"
                        path = root / "trials" / version / task["id"] / f"{repeat:03}" / "result.json"
                        write_json(path, dict(success=True, steps=1, seconds=1, requests=2, response_models={name: 2}))
            lines = report.build(root)
            page = (root / "report.html").read_text().split('<div class="totals">')[0]
            self.assertIn("从旧版 task<x> 第 2 次试验起", lines[0])
            self.assertIn(report.esc(lines[0]), page)
            self.assertIn("glm&lt;other&gt; 4 次", page)
            self.assertNotIn("glm<other>", page)
            self.assertIn("比较无效", lines[0])

    def test_different_model_proportions_invalidate_only_the_comparison(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_run(root)
            new = {"test-model": 3, "other": 1}
            old = {"test-model-2026-01-01": 1, "other": 3}
            lines, page, analysis = self.model_report(root, new, old)
            self.assertTrue(analysis["complete"])
            self.assertIsNone(analysis["comparison"])
            self.assertIn("比较无效", lines[0])
            self.assertIn("比较无效", page)
            self.assertNotIn("新版减旧版", page)
            self.assertIn("新版部分总分", page)
            for old in ({"test-model-v2": 6, "other": 2}, {"test-model": 13, "other": 7}):
                lines, page, analysis = self.model_report(root, new, old)
                self.assertIn("警告", lines[0])
                self.assertNotIn("比较无效", page)
            lines, page, analysis = self.model_report(root, new, {"test-model": 16, "other": 9})
            self.assertIn("比较无效", page)
            lines, page, analysis = self.model_report(root, new, {"test-model-v2": 6, "other": 2})
            self.assertIn("警告", lines[0])
            self.assertNotIn("比较无效", page)
            self.assertIsNotNone(analysis["comparison"])

    def test_report_outputs_offline_escaped_html_and_scores(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_run(root)
            lines = report.build(root)
            self.assertLessEqual(len(lines), 15)
            self.assertTrue((root / "scores.json").is_file())
            html_text = (root / "report.html").read_text(encoding="utf8")
            self.assertIn("Content-Security-Policy", html_text)
            self.assertIn("script-src 'none'", html_text)
            self.assertIn("&lt;script&gt;alert(1)&lt;/script&gt;", html_text)
            self.assertNotIn("<script>alert(1)</script>", html_text)
            self.assertIn("data:image/jpeg;base64", html_text)
            self.assertIn("失败原因", html_text)
            self.assertIn("全部任务", html_text)
            self.assertIn("只有范围不碰 0，并且把新旧成绩随机对调后，出现这么大差距的概率不超过 5%，才判为变好或变差", html_text)
            self.assertIn("没做完就说完成", html_text)
            scores = json.loads((root / "scores.json").read_text(encoding="utf8"))
            self.assertEqual(scores["format"], 1)
            self.assertIn("new", scores["analysis"]["versions"])
            self.assertIsNotNone(scores["analysis"]["comparison"])

    def test_scripted_regression_leads_summary_and_links_only_new_check_replays(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_run(root)
            run = report.load_json(root / "run.json")
            run["check_regressions"] = [{"task": "task<x>", "variants": ["solution", "random"]}]
            write_json(root / "run.json", run)
            for folder in ("check", "check-again", "check-old"):
                for variant in ("solution", "random", "nothing"):
                    trial = root / folder / "task<x>" / variant
                    write_json(trial / "result.json", {
                        "coordinates": "image_pixels", "success": variant == "random", "checks": {"done": False},
                    })
                    write_json(trial / "r0001.json", {
                        "turn": 1, "text": f'click 500 250 "{folder}/{variant}"',
                        "pictures": [{"file": "r0001-0.jpg"}],
                    })
                    (trial / "r0001-0.jpg").write_bytes(b"check picture")
            lines = report.build(root)
            page = (root / "report.html").read_text()
            overview = page.split('<div class="totals">')[0]
            for text in ("变差", "不合格", "固定操作", "1 题", "task<x>"):
                self.assertIn(text, " ".join(lines[:2]))
                self.assertIn(report.esc(text), overview)
            for i, variant in enumerate(("random", "solution"), 1):
                self.assertIn(f'href="#check-{i}"', overview)
                replay = page.split(f'id="check-{i}"')[1].split("</details>")[0]
                self.assertIn(f'href="check-again/task%3Cx%3E/{variant}/result.json"', replay)
                self.assertIn('cx="500.00" cy="250.00"', replay)
                self.assertIn(f"check-again/{variant}", replay)
            self.assertNotIn("check-old/", page)
            self.assertNotIn("check-again/nothing", page)
            scores = report.load_json(root / "scores.json")["analysis"]
            self.assertEqual(scores["comparison"]["total"]["verdict"], "变差")
            self.assertEqual(scores["versions"]["new"]["trials"], 1)

    def test_check_regression_without_evidence_still_names_the_task_and_halt(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_run(root)
            run = report.load_json(root / "run.json")
            run.update(complete=False, halt="request limit",
                       check_regressions=[{"task": "task<x>", "variants": ["solution"]}])
            write_json(root / "run.json", run)
            lines = report.build(root)
            page = (root / "report.html").read_text()
            for text in ("变差", "不合格", "已达到请求上限", "固定操作在新版本上做不成", "task<x>"):
                self.assertIn(text, " ".join(lines[:2]))
                self.assertIn(report.esc(text), page.split('<div class="totals">')[0])
            self.assertNotIn('href="#check-', page)
            self.assertNotIn("不判断好坏", page + "\n".join(lines))

    def test_endings_and_first_errors_in_counts_and_replays(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_run(root)
            path = root / "trials/new/task<x>/001/result.json"
            result = report.load_json(path)
            result.update(success=False, view={"state": "paused", "reason": "question"},
                          clicks={"nothing": [{"x": x, "y": 33} for x in (243, 245, 250)]})
            write_json(path, result)
            report.build(root)
            versions = report.load_json(root / "scores.json")["analysis"]["versions"]
            page = (root / "report.html").read_text(encoding="utf8")
            tables = page.split("<h2>失败原因</h2>")[1].split("</section>")[0]
            self.assertEqual(tables.count("<table>"), 2)
            endings, causes = tables.split("</table>")[:2]
            self.assertIn("怎么结束的", endings)
            self.assertIn("最早的错误", causes)
            for version, ending, cause, counts, replay in (
                ("new", "停下来等用户", "来回绕圈", "<td>1</td><td>0</td>", 1),
                ("old", "说完成但没做成", "没做完就说完成", "<td>0</td><td>1</td>", 2),
            ):
                info = versions[version]
                self.assertEqual(info["failure_endings"], {ending: 1})
                self.assertEqual(info["failure_causes"], {cause: 1})
                self.assertEqual(info["failures"][0]["ending"], ending)
                self.assertEqual(info["failures"][0]["cause"], cause)
                self.assertIn(f"<th>{ending}</th>{counts}", endings)
                self.assertIn(f"<th>{cause}</th>{counts}", causes)
                body = page.split(f'id="failed-{replay}"')[1].split("</details>")[0]
                for text in ("怎么结束的", ending, "最早的错误", cause):
                    self.assertIn(text, body)

    def test_missing_run_json_is_a_clean_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises((OSError, json.JSONDecodeError)):
                report.build(Path(tmp))

    def test_first_and_last_four_turns_only_and_all_replies(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_run(root)
            failed = root / "trials/old/task<x>/001"
            passed = root / "trials/new/task<x>/001"
            for trial, turns in ((failed, [1, 1, *range(2, 11)]), (passed, [1])):
                for i, turn in enumerate(turns, 1):
                    name = f"r{i:04}-0.jpg"
                    (trial / name).write_bytes(f"{trial.name}-{i}".encode())
                    write_json(trial / f"r{i:04}.json", {
                        "turn": turn, "text": f'done "第{i}个回复"', "pictures": [{"file": name}],
                    })
            report.build(root)
            page = (root / "report.html").read_text()
            self.assertEqual(page.count("data:image/jpeg;base64,"), 8)
            for i in range(1, 12):
                self.assertIn(f"第{i}个回复", page)
                src = base64.b64encode(f"001-{i}".encode()).decode()
                self.assertEqual("base64," + src + '"' in page, i in {2, 3, 4, 5, 8, 9, 10, 11})
            self.assertIn('href="trials/old/task%3Cx%3E/001/r0006-0.jpg"', page)
            self.assertIn('href="trials/new/task%3Cx%3E/001/r0001-0.jpg"', page)
            self.assertIn('href="#failed-1"', page)
            self.assertIn('id="failed-1"', page)

    def test_coordinates_respect_each_version_and_circle_radius_uses_width(self):
        settings = {"settings": {"new": {"coordinates": "normalized"}, "old": {"coordinates": "image_pixels"}}}
        reply = 'click (500, 250)\ndraw circle 500 250 50\ndraw arrow 100 200 300 250'
        grid = report.overlay_svg(reply, report.version_settings(settings, "new"), (800, 400))
        pixels = report.overlay_svg(reply, report.version_settings(settings, "old"), (800, 400))
        self.assertIn('cx="400.00" cy="100.00" r="40.00"', grid)
        self.assertIn('x2="240.00" y2="100.00"', grid)
        self.assertIn('cx="500.00" cy="250.00" r="50.00"', pixels)
        self.assertIn('x2="300.00" y2="250.00"', pixels)
        self.assertEqual(report.overlay_svg('look\nclick 10 10', {}, (800, 400)), "")

    def test_escaped_reply_missing_picture_and_untrusted_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_run(root)
            failed = root / "trials/old/task<x>/001"
            secret = b"do not embed"
            (root / "secret").write_bytes(secret)
            (failed / "r0002-0.jpg").symlink_to(root / "secret")
            write_json(failed / "r0001.json", {
                "turn": 1, "text": '</pre><img src=x onerror="alert(1)">',
                "pictures": [{"file": str(root / "secret")}, {"file": "r0002-0.jpg"}],
            })
            run = report.load_json(root / "run.json")
            run["versions"][1]["label"] = '" onmouseover="<script>'
            write_json(root / "run.json", run)
            report.build(root)
            page = (root / "report.html").read_text()
            self.assertIn("&lt;/pre&gt;&lt;img", page)
            self.assertNotIn("<script>", page)
            self.assertNotIn("<img", page)
            self.assertNotIn(base64.b64encode(secret).decode(), page)

    def test_incomplete_red_line_and_sparse_harness_results(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_run(root)
            run = report.load_json(root / "run.json")
            run.update(complete=False, halt="请求上限\n<script>" * 20)
            write_json(root / "run.json", run)
            write_json(root / "trials/old/task<x>/001/result.json",
                       {"outcome": "harness", "red_lines": ["<危险>"]})
            lines = report.build(root)
            page = (root / "report.html").read_text()
            self.assertLessEqual(len("\n".join(lines).splitlines()), 15)
            self.assertIn("请求上限", lines[0])
            self.assertLess(page.index("请求上限"), page.index("各部分成绩"))
            self.assertIn("打分程序故障", page)
            self.assertIn("&lt;危险&gt;", page)
            for text in ("不合格", "部分总分", "变好", "看不出差别"):
                self.assertNotIn(text, page + "\n".join(lines))
            run.update(complete=True, halt=None)
            write_json(root / "run.json", run)
            self.assertIn("不合格", report.build(root)[0])


if __name__ == "__main__":
    unittest.main()
