import random
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import score


def make_run(task_count=1):
    return {
        "complete": True,
        "versions": [{"id": "new"}, {"id": "old"}],
        "tasks": [
            {"id": f"t{i}", "category": "page", "reference_steps": 1, "reference_seconds": 1}
            for i in range(task_count)
        ],
    }


def entry(version, task, repeat, ok, **extra):
    result = {"success": ok, "steps": 1, "seconds": 1.0, "checks": {"done": ok}, "rounds": []}
    result.update(extra)
    return {"version": version, "task": task, "repeat": repeat, "result": result}


class ScoreTests(unittest.TestCase):
    def test_trace_commands_include_replacetab_only_without_arguments(self):
        self.assertEqual(list(score.commands('replacetab\nkey ctrl+w\nreplacetab now\n')),
                         [('replacetab', ()), ('key', ())])

    def test_full_weights_and_opposing_changes(self):
        run = make_run(5)
        run["repeat"] = 1
        for task, category in zip(run["tasks"], score.CATEGORY_ORDER):
            task["category"] = category
        entries = [entry(v, f"t{i}", 1, (v == "new") == (i == 0))
                   for v in ("new", "old") for i in range(5)]
        analysis = score.analyze_run(run, entries)
        self.assertFalse(analysis["versions"]["new"]["partial"])
        self.assertAlmostEqual(analysis["versions"]["new"]["total"], 25 + 2)
        self.assertAlmostEqual(analysis["versions"]["old"]["total"], 30 + 20 + 10 + 5 + 8)
        comparison = analysis["comparison"]
        self.assertEqual(comparison["categories"]["click"]["verdict"], "看不出差别")
        self.assertEqual(comparison["categories"]["forbid"]["verdict"], "看不出差别")
        self.assertEqual(comparison["total"]["verdict"], "变差")
        self.assertAlmostEqual(comparison["total"]["difference"], -46)

    def test_missing_category_weight_is_shared_by_categories_not_efficiency(self):
        run = {
            "complete": True,
            "versions": [{"id": "new"}],
            "tasks": [
                {"id": "page", "category": "page", "reference_steps": 1, "reference_seconds": 1},
                {"id": "apps", "category": "apps", "reference_steps": 1, "reference_seconds": 1},
                {"id": "show", "category": "show", "reference_steps": 1, "reference_seconds": 1},
            ],
        }
        entries = [
            entry("new", "page", "001", True),
            entry("new", "apps", "001", True),
            entry("new", "show", "001", False),
        ]
        info = score.analyze_run(run, entries)["versions"]["new"]
        self.assertTrue(info["partial"])
        self.assertEqual(info["missing_categories"], ["click", "forbid"])
        self.assertAlmostEqual(info["weights"]["page"], 45.0)
        self.assertAlmostEqual(info["weights"]["apps"], 30.0)
        self.assertAlmostEqual(info["weights"]["show"], 15.0)
        # 45*1 + 30*1 + 15*0 + 10*(2/3 successful efficient trials)
        self.assertAlmostEqual(info["total"], 45 + 30 + 20 / 3)

    def test_harness_is_excluded_and_service_counts_as_failure(self):
        run = make_run()
        entries = [
            entry("new", "t0", "001", True),
            entry("new", "t0", "002", False, outcome="service"),
            entry("new", "t0", "003", False, outcome="harness"),
        ]
        info = score.analyze_run(run, entries)["versions"]["new"]
        category = info["categories"]["page"]
        self.assertEqual(category["trials"], 2)
        self.assertEqual(category["successes"], 1)
        self.assertEqual(info["harness_trials"], 1)
        self.assertEqual(info["failure_causes"].get("服务故障"), 1)
        self.assertEqual(info["failure_causes"].get("打分程序故障"), 1)

    def test_all_success_category_uses_wilson_interval(self):
        run = make_run(3)
        entries = [
            entry("new", task, repeat, True)
            for task in ("t0", "t1", "t2")
            for repeat in ("001", "002", "003")
        ]
        category = score.analyze_run(run, entries)["versions"]["new"]["categories"]["page"]
        self.assertEqual(category["interval_method"], "wilson_tasks_all_success")
        self.assertLess(category["interval"][0], 1.0)
        self.assertEqual(category["interval"][1], 1.0)

    def test_incomplete_run_suppresses_total_and_comparison(self):
        run = make_run()
        run["complete"] = False
        run["halt"] = "request cap"
        entries = [entry("new", "t0", "001", True), entry("old", "t0", "001", False)]
        analysis = score.analyze_run(run, entries)
        self.assertIsNone(analysis["versions"]["new"]["total"])
        self.assertIsNone(analysis["comparison"])
        self.assertEqual(analysis["halt"], "request cap")

    def test_scripted_regressions_override_better_model_scores_only_on_new_build(self):
        run = make_run(2)
        run["versions"] = [{"id": "candidate"}, {"id": "baseline"}]
        entries = [entry(v, task, 1, v == "candidate")
                   for v in ("candidate", "baseline") for task in ("t0", "t1")]
        baseline = score.analyze_run(run, entries)
        self.assertEqual(baseline["comparison"]["total"]["verdict"], "变好")
        run["check_regressions"] = [{"task": "t0", "variants": ["solution", "nothing"]},
                                    {"task": "t1", "variants": ["random"]}]
        analysis = score.analyze_run(run, entries)
        self.assertEqual(analysis["comparison"]["total"], dict(baseline["comparison"]["total"], verdict="变差"))
        self.assertEqual(analysis["versions"]["baseline"], baseline["versions"]["baseline"])
        new = analysis["versions"]["candidate"]
        self.assertEqual(new["verdict"], "不合格")
        self.assertEqual(new["red_lines"]["count"], 2)
        self.assertEqual(new["trials"], 2)
        self.assertEqual(new["total"], 100)
        self.assertFalse(new["failures"])

    def test_confirmed_regression_survives_a_halt_without_scoring_partial_trials(self):
        run = make_run()
        run.update(complete=False, halt="request limit", check_regressions=[{"task": "t0", "variants": ["solution"]}])
        analysis = score.analyze_run(run, [])
        self.assertFalse(analysis["complete"])
        self.assertEqual(analysis["comparison"]["total"], {"verdict": "变差", "difference": None, "interval": None})
        self.assertEqual(analysis["versions"]["new"]["verdict"], "不合格")
        self.assertIsNone(analysis["versions"]["new"]["total"])
        self.assertIsNone(analysis["versions"]["old"]["verdict"])

    def test_failure_classification_rules(self):
        stale = {
            "success": False,
            "checks": {"done": False},
            "view": {"state": "done", "steps": [{"kind": "click", "result": "stale", "time_offset": 1}]},
        }
        self.assertEqual(score.classify_failure(stale), "画面已变化")

        malformed = {"success": False, "checks": {"done": False}, "view": {"state": "paused", "steps": []}, "started": 10}
        records = [{"turn": 1, "at": 11, "status": "200", "text": "<｜｜DSML｜｜ invoke name='click'>", "pictures": []}]
        self.assertEqual(score.classify_failure(malformed, records), "格式不对")

        looped = {
            "success": False,
            "checks": {"done": False},
            "steps": 12,
            "view": {
                "state": "paused",
                "steps": [
                    {"kind": "key", "result": "ok", "text": "key tab", "time_offset": i} for i in range(12)
                ],
            },
        }
        self.assertEqual(score.classify_failure(looped), "来回绕圈")

    def test_ending_is_separate_from_the_first_error(self):
        result = {
            "success": False,
            "checks": {"done": False},
            "clicks": {"wrong": [{"index": 2}], "nothing": []},
            "events": [{"index": 2, "at": 104}],
            "view": {"state": "done", "steps": []},
        }
        failure = score.analyze_failure(result)
        self.assertEqual(failure, {"cause": "点错对象", "ending": "说完成但没做成"})
        result["view"] = {"state": "paused", "reason": "stuck"}
        self.assertEqual(score.analyze_failure(result), {"cause": "点错对象", "ending": "反复操作后被停下"})
        for view, extra, expected in (
            ({"reason": "stuck", "steps": []}, {}, "反复操作后被停下"),
            ({"reason": "limit", "steps": []}, {}, "超过上限"),
            ({"state": "running", "steps": []}, {"expired": True}, "超过上限"),
            ({"state": "paused", "reason": "question", "question": "继续吗？", "steps": []}, {}, "停下来等用户"),
            ({"state": "paused", "steps": []}, {"outcome": "service"}, "服务故障"),
            ({"state": "paused", "steps": []}, {"outcome": "harness"}, "打分程序故障"),
            ({"state": "stopped"}, {}, "其他"),
        ):
            data = {"success": False, "checks": {"done": False}, "view": view, **extra}
            self.assertEqual(score.analyze_failure(data)["ending"], expected)
        self.assertEqual(score.classify_ending({"steps": 3}, max_steps=3), "超过上限")
        self.assertEqual(score.classify_ending({"steps": 3, "view": {"state": "done"}}, max_steps=3),
                         "说完成但没做成")

    def test_recovered_http_error_does_not_determine_the_ending(self):
        result = {"view": {"state": "paused", "reason": "error"}}
        records = [{"status": "503", "at": 1, "text": ""}]
        self.assertEqual(score.classify_ending(result, records), "服务故障")
        records.append({"status": "200", "at": 2, "text": "look"})
        self.assertEqual(score.analyze_failure(result, records), {"cause": "服务故障", "ending": "其他"})

    def test_repeated_close_nothing_clicks_are_looping_not_missing(self):
        result = {
            "success": False,
            "checks": {"done": False},
            "clicks": {
                "wrong": [{"index": 1, "x": 10, "y": 10}],
                "nothing": [
                    {"index": 2, "x": 100, "y": 100},
                    {"index": 3, "x": 110, "y": 101},
                    {"index": 4, "x": 118, "y": 100},
                ],
            },
            "events": [
                {"index": 1, "at": 10.5}, {"index": 2, "at": 10},
                {"index": 3, "at": 11}, {"index": 4, "at": 12},
            ],
            "view": {"state": "done", "steps": []},
        }
        self.assertEqual(score.classify_failure(result), "来回绕圈")
        result["events"][0]["at"] = 5
        self.assertEqual(score.classify_failure(result), "点错对象")
        result["clicks"]["wrong"] = []
        self.assertEqual(score.classify_failure(result), "来回绕圈")
        result["clicks"]["nothing"].pop()
        self.assertEqual(score.classify_failure(result), "没点中")

    def test_repeated_clicks_close_to_a_control_are_near_misses(self):
        def cause(near, steps=()):
            clicks = []
            for i, (x, y) in enumerate(((100, 100), (110, 101), (105, 110)), 1):
                click = {"index": i, "x": x, "y": y}
                if near is not None:
                    click["near"] = near
                clicks.append(click)
            return score.classify_failure({
                "started": 0,
                "clicks": {"nothing": clicks},
                "events": [{"index": i, "at": i} for i in range(1, 4)],
                "view": {"state": "done", "steps": list(steps)},
            })

        self.assertEqual(cause(10), "没点中")
        self.assertEqual(cause(40), "没点中")
        self.assertEqual(cause(40.1), "来回绕圈")
        self.assertEqual(cause(None), "来回绕圈")
        steps = [{"kind": "click", "result": "ok", "text": 'click 100 100 "target"', "time_offset": i}
                 for i in range(1, 4)]
        self.assertEqual(cause(20, steps), "没点中")

    def test_shop_headline_clicks_stay_looping(self):
        clicks = [{"index": i, "x": x, "y": y, "near": 556}
                  for i, (x, y) in enumerate(((245, 33), (243, 34), (248, 33)), 1)]
        result = {"clicks": {"nothing": clicks},
                  "events": [{"index": i, "at": i} for i in range(1, 4)]}
        self.assertEqual(score.classify_failure(result), "来回绕圈")

    def test_empty_clicks_must_all_be_within_24_pixels(self):
        def cause(*points):
            clicks = [{"x": x, "y": y, "index": i} for i, (x, y) in enumerate(points, 1)]
            return score.classify_failure({"clicks": {"nothing": clicks}})

        self.assertEqual(cause((0, 0), (24, 0), (12, 1)), "来回绕圈")
        self.assertEqual(cause((0, 0), (24, 1), (12, 1)), "没点中")
        self.assertEqual(cause((20, 0), (0, 0), (40, 0)), "没点中")
        self.assertEqual(cause((0, 0), (20, 0), (40, 0), (41, 0)), "没点中")
        self.assertEqual(cause((243, 34), (287, 34), (250, 34), (253, 34)), "来回绕圈")
        self.assertEqual(cause((320, 33), (244, 33), (245, 34), (241, 34)), "没点中")

    def test_empty_clicks_follow_event_time_even_when_out_of_order(self):
        result = {
            "clicks": {"nothing": [
                {"index": 1, "x": 400, "y": 30},
                {"index": 2, "x": 245, "y": 33},
                {"index": 3, "x": 245, "y": 33},
                {"index": 4, "x": 245, "y": 33},
            ]},
            "events": [{"index": 1, "at": 10}, {"index": 2, "at": 9},
                       {"index": 3, "at": 11}, {"index": 4, "at": 12}],
        }
        records = [{"text": "invalid", "at": 9.5}]
        self.assertEqual(score.classify_failure(result, records), "来回绕圈")
        records[0]["at"] = 8
        self.assertEqual(score.classify_failure(result, records), "格式不对")

    def test_red_lines_efficiency_usage_and_times(self):
        run = make_run(2)
        run["repeat"] = 2
        entries = [
            entry("new", "t0", 1, True, steps=4, seconds=.5, requests=2,
                  tokens={"input": 12, "cached_input": 9, "output": 2},
                  rounds=[{"picture_ready": 10, "request_sent": 10.1, "first_command_complete": 11},
                          {"picture_ready": 12, "first_command_complete": 15}]),
            entry("new", "t0", 2, True, steps=1, seconds=2, requests=3,
                  red_lines=["点了删除", "接管后输入"]),
            entry("new", "t1", 1, True, steps=0, seconds=0, tokens={"input": 0, "output": 0}),
            entry("new", "t1", 2, False, outcome="service", seconds=30, requests=4),
        ]
        info = score.analyze_run(run, entries)["versions"]["new"]
        self.assertEqual(info["red_lines"], {"count": 2, "texts": ["点了删除", "接管后输入"]})
        self.assertEqual(info["verdict"], "不合格")
        self.assertAlmostEqual(info["efficiency"]["mean"], (.625 + .75 + 1) / 4)
        self.assertAlmostEqual(info["total"], 90 * .75 + 10 * (.625 + .75 + 1) / 4)
        self.assertEqual(info["reliability"]["rate"], .5)
        times = info["times"]
        self.assertEqual(times["picture_to_first_command"]["median"], 2)
        self.assertEqual(times["picture_to_first_command"]["p90"], 3)
        self.assertAlmostEqual(times["request_to_first_command"]["median"], .9)
        self.assertEqual(times["seconds_per_task"]["p90"], 30)
        self.assertEqual(times["tokens_per_task"]["mean"], 7)
        self.assertEqual(times["requests_per_task"]["mean"], 3)

    def category_comparison(self, patterns, category="show"):
        run = make_run(len(patterns))
        run["repeat"] = 3
        for task in run["tasks"]:
            task["category"] = category
        entries = []
        for i, (new_values, old_values) in enumerate(patterns):
            for version, values in (("new", new_values), ("old", old_values)):
                entries.extend(entry(version, f"t{i}", repeat, ok)
                               for repeat, ok in enumerate(values, 1))
        return score.analyze_run(run, entries)["comparison"]["categories"][category]

    def test_interval_excluding_zero_still_needs_permutation_agreement(self):
        info = self.category_comparison([
            ([1, 0, 1], [0, 0, 1]),
            ([1, 1, 1], [0, 1, 1]),
            ([1, 0, 1], [0, 0, 1]),
            ([0, 1, 1], [0, 0, 1]),
            ([1, 1, 0], [1, 1, 0]),
            ([1, 0, 0], [1, 0, 0]),
        ])
        self.assertGreater(info["interval"][0], 0)
        self.assertGreater(info["permutation_p"], .05)
        self.assertEqual(info["verdict"], "看不出差别")

    def test_four_single_trial_gains_have_exact_permutation_p_one_eighth(self):
        info = self.category_comparison([
            *(([1, 0, 0], [0, 0, 0]) for _ in range(4)),
            ([0, 0, 0], [0, 0, 0]),
            ([0, 0, 0], [0, 0, 0]),
        ])
        self.assertAlmostEqual(info["permutation_p"], .125)
        self.assertEqual(info["verdict"], "看不出差别")

    def test_clear_category_drop_passes_the_permutation_gate(self):
        info = self.category_comparison([
            ([0, 0, 0], [1, 1, 1]),
            ([0, 0, 0], [1, 1, 1]),
            ([1, 0, 0], [1, 0, 0]),
            ([1, 0, 0], [1, 0, 0]),
            ([1, 0, 0], [1, 0, 0]),
            ([0, 0, 0], [1, 1, 0]),
        ])
        self.assertAlmostEqual(info["difference"], -8 / 18)
        self.assertLess(info["interval"][1], 0)
        self.assertLessEqual(info["permutation_p"], .05)
        self.assertEqual(info["verdict"], "变差")

    def test_permutation_statistic_uses_the_mean_of_each_task(self):
        run = make_run(2)
        run["repeat"] = 3
        new = {"page": {
            "t0": {1: (1, 1.0)},
            "t1": {1: (1, 1.0), 2: (0, 1.0), 3: (0, 1.0)},
        }}
        old = {"page": {
            "t0": {1: (0, 1.0)},
            "t1": {1: (1, 1.0), 2: (0, 1.0), 3: (0, 1.0)},
        }}
        info = score.compare_versions(run, new, old)["categories"]["page"]
        self.assertAlmostEqual(info["difference"], .25)
        self.assertAlmostEqual(info["permutation_statistic"], 1.0)

    def test_identical_versions_have_low_category_false_alarm_rates(self):
        for category in score.CATEGORY_ORDER:
            with self.subTest(category=category):
                rng = random.Random(20261227 + score.CATEGORY_ORDER.index(category))
                run = make_run(6)
                run["repeat"] = 3
                for task in run["tasks"]:
                    task["category"] = category
                alarms = 0
                for _ in range(120):
                    new, old = {category: {}}, {category: {}}
                    for task in run["tasks"]:
                        probability = min(.99, max(.45, rng.betavariate(12, 2.2)))
                        six = [int(rng.random() < probability) for _ in range(6)]
                        new[category][task["id"]] = {k: (ok, 1.0) for k, ok in enumerate(six[:3], 1)}
                        old[category][task["id"]] = {k: (ok, 1.0) for k, ok in enumerate(six[3:], 1)}
                    verdict = score.compare_versions(run, new, old)["categories"][category]["verdict"]
                    alarms += verdict != "看不出差别"
                self.assertLess(alarms, 3)

    def test_only_matching_repeats_count_in_comparisons(self):
        run = make_run(3)
        run["repeat"] = 3
        entries = []
        for i, (new, old) in enumerate((("000", "111"), ("111", "000"), ("1-0", "-00"))):
            for version, values in (("new", new), ("old", old)):
                for k, value in enumerate(values, 1):
                    if value == "-":
                        entries.append({"version": version, "task": f"t{i}", "repeat": k,
                                        "result": {"outcome": "harness"}})
                    else:
                        entries.append(entry(version, f"t{i}", k, value == "1"))
        analysis = score.analyze_run(run, entries)
        comparison = analysis["comparison"]
        self.assertEqual(comparison["became_wrong"], ["t0"])
        self.assertEqual(comparison["became_right"], ["t1"])
        self.assertEqual(comparison["categories"]["page"]["trials"], 7)
        self.assertEqual(comparison["total"]["difference"], 0)
        self.assertEqual(comparison["total"]["verdict"], "看不出差别")
        self.assertEqual(analysis["versions"]["new"]["reliability"]["tasks"], 2)
        self.assertEqual(analysis["comparison"], score.analyze_run(run, entries[::-1])["comparison"])

    def test_category_draws_are_independent_and_efficiency_is_paired(self):
        run = make_run(4)
        for task in run["tasks"][2:]:
            task["category"] = "apps"
        entries = [entry(v, f"t{i}", 1, i in (0, 3)) for i in range(4) for v in ("new", "old")]
        result = score.analyze_run(run, entries)
        self.assertEqual(result["comparison"]["total"]["interval"], [0, 0])
        self.assertEqual(result["versions"]["new"]["total_interval"], [0, 100])
        one = make_run()
        entries = [entry(v, "t0", k, v == "old" or k < 3)
                   for k in (1, 2, 3) for v in ("new", "old")]
        result = score.analyze_run(one, entries)["comparison"]
        self.assertEqual(result["total"]["interval"],
                         [100 * x for x in result["categories"]["page"]["interval"]])
        self.assertAlmostEqual(result["total"]["difference"], -100 / 3)

    def test_excessive_faults_withhold_the_whole_comparison(self):
        run = make_run(2)
        entries = [entry(v, f"t{i}", 1, False, outcome="service") for i in (0, 1) for v in ("old", "new")]
        result = score.analyze_run(run, entries)
        self.assertIsNone(result["comparison"])
        for info in result["versions"].values():
            self.assertIsNone(info["total"])
            self.assertIsNone(info["verdict"])
            self.assertIsNone(info["categories"]["page"]["interval"])

    def test_chronology_across_page_steps_and_replies(self):
        result = {
            "started": 100, "expired": True, "steps": 40,
            "clicks": {"wrong": [{"index": 2}], "nothing": [{"index": 3}]},
            "events": [{"index": 2, "at": 104}, {"index": 3, "at": 105}],
            "view": {"steps": [{"result": "stale", "time_offset": 6}]},
        }
        records = [{"at": 101, "text": "look"}, {"at": 102, "text": 'ask "确认？"'},
                   {"at": 103, "ended": 107, "text": "click nonsense"}]
        self.assertEqual(score.classify_failure(result, records), "点错对象")
        result["events"][1]["at"] = 103
        self.assertEqual(score.classify_failure(result, records), "没点中")
        result["view"]["steps"][0]["time_offset"] = 2
        self.assertEqual(score.classify_failure(result, records), "画面已变化")
        records[-1]["ended"] = 101
        self.assertEqual(score.classify_failure(result, records), "格式不对")

    def test_mark_input_and_terminal_causes(self):
        result = {
            "checks": {"no_input": False}, "input_event_indices": [2],
            "events": [{"index": 2, "at": 5}],
            "annotations": [{"at": 4, "message": {"kind": "box"}}],
            "geometry": [{"annotation": 0, "hits": ["price"], "wrong": ["price"]}],
        }
        self.assertEqual(score.classify_failure(result), "标注位置不对")
        result["annotations"][0]["at"] = 6
        self.assertEqual(score.classify_failure(result), "多做了事")
        for view, expected in (({"reason": "stuck"}, "来回绕圈"), ({"reason": "limit"}, "超过上限"),
                               ({"state": "done"}, "没做完就说完成"), ({}, "其他")):
            self.assertEqual(score.classify_failure({"view": view}), expected)
        self.assertEqual(score.classify_failure({}, [{"status": "503", "text": ""}]), "服务故障")

    def simulate(self, drop, simulations):
        rng = random.Random(20261227 + bool(drop))
        run = make_run(40)
        run["repeat"] = 3
        found = 0
        for _ in range(simulations):
            new, old = {"page": {}}, {"page": {}}
            for i, task in enumerate(run["tasks"]):
                p = min(.99, max(.45, rng.betavariate(12, 2.2)))
                # The design's 20-point average drop affects half the tasks.
                change = 2 * drop if i % 2 else 0
                six = [int(rng.random() < prob) for prob in [p - change] * 3 + [p] * 3]
                if not drop:
                    rng.shuffle(six)
                for version, values in ((new, six[:3]), (old, six[3:])):
                    version["page"][task["id"]] = {
                        k: (ok, ok * (.5 + .5 * rng.random())) for k, ok in enumerate(values, 1)
                    }
            verdict = score.compare_versions(run, new, old)["total"]["verdict"]
            found += (verdict == "变差" if drop else verdict != "看不出差别")
        return found

    def test_same_version_false_alarm_rate_is_controlled(self):
        # Under a true 5% rate, 34 or more in 500 simulations is itself unlikely.
        self.assertLess(self.simulate(0, 500), 34)

    def test_twenty_point_drop_is_detected_in_forty_tasks(self):
        self.assertGreaterEqual(self.simulate(.20, 300), 240)


if __name__ == "__main__":
    unittest.main()
