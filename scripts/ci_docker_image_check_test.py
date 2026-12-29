#!/usr/bin/env python3
"""Exercise Docker image scheduling without contacting either registry."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
GHCR = "ghcr.io/ivnc-org/ivnc"
HUB = "docker.io/xiechengqi/ivnc"
DIGEST = "sha256:" + "a" * 64


class DockerImageCheckTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(prefix="ivnc-ci-image-test-")
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.calls = self.root / "docker.jsonl"
        self.output = self.root / "github-output"
        self.summary = self.root / "github-summary"
        self.digests = {f"{image}:{tag}": DIGEST for image in (GHCR, HUB)
                        for tag in ("latest", "sha-0123456")}
        docker = self.root / "docker"
        docker.write_text('''#!/usr/bin/env python3
import json, os, pathlib, sys
args = sys.argv[1:]
with pathlib.Path(os.environ['IMAGE_TEST_CALLS']).open('a') as output:
    output.write(json.dumps(args) + '\\n')
ref = args[3]
digests = json.loads(os.environ['IMAGE_TEST_DIGESTS'])
if ref not in digests:
    sys.exit("manifest unknown")
if args[4:] == ['--format', '{{json .Manifest.Digest}}']:
    print(json.dumps(digests[ref]))
else:  # What buildx really prints for {{.Manifest.Digest}}.
    print(f"Name:      {ref}\\nDigest:    {digests[ref]}")
if ref == os.environ['IMAGE_TEST_FAILURE']:
    sys.exit(1)  # Even a lookup that printed a digest can fail.
''')
        docker.chmod(0o755)

    def run_check(self, expected, event="schedule", failure="", summary=True):
        self.calls.write_text("")
        self.output.write_text("")
        env = dict(os.environ, PATH=f"{self.root}:{os.environ['PATH']}",
                   GITHUB_EVENT_NAME=event, GITHUB_REPOSITORY="iVnc-Org/iVnc",
                   GITHUB_SHA="0123456789abcdef0123456789abcdef01234567",
                   GITHUB_OUTPUT=str(self.output), IMAGE_TEST_CALLS=str(self.calls),
                   IMAGE_TEST_DIGESTS=json.dumps(self.digests), IMAGE_TEST_FAILURE=failure)
        if summary:
            self.summary.write_text("Previous step\n")
            env["GITHUB_STEP_SUMMARY"] = str(self.summary)
        else:
            env.pop("GITHUB_STEP_SUMMARY", None)
        result = subprocess.run(["bash", str(ROOT / "scripts/ci_docker_image_check.sh")],
                                env=env, capture_output=True, text=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.output.read_text(), f"build={expected}\n")
        if summary:
            reason = result.stdout.splitlines()[-1]
            self.assertTrue(reason.strip())
            self.assertEqual(self.summary.read_text(), f"Previous step\n{reason}\n")
        return result.stdout

    def test_manual_build_skips_all_lookups(self):
        self.run_check("true", event="workflow_dispatch")
        self.assertEqual(self.calls.read_text(), "")

    def test_schedule_skips_when_both_registries_match_and_uses_lowercase_names(self):
        log = self.run_check("false")
        calls = [json.loads(line) for line in self.calls.read_text().splitlines()]
        self.assertCountEqual(calls, [
            ["buildx", "imagetools", "inspect", ref, "--format", "{{json .Manifest.Digest}}"]
            for ref in self.digests
        ])
        for ref in self.digests:
            self.assertIn(f"{ref} {DIGEST}", log)

    def test_different_latest_in_either_registry_builds(self):
        for image in (GHCR, HUB):
            with self.subTest(image=image):
                self.digests[f"{image}:latest"] = "sha256:" + "b" * 64
                self.run_check("true")
                self.digests[f"{image}:latest"] = DIGEST

    def test_missing_commit_tag_builds(self):
        del self.digests[f"{HUB}:sha-0123456"]
        self.run_check("true")

    def test_failed_lookup_builds_even_with_partial_output(self):
        self.run_check("true", failure=f"{GHCR}:latest", summary=False)

    def test_two_empty_digests_never_match(self):
        self.digests[f"{HUB}:latest"] = self.digests[f"{HUB}:sha-0123456"] = ""
        self.run_check("true")

    def test_equal_output_that_is_not_a_digest_never_matches(self):
        self.digests[f"{HUB}:latest"] = self.digests[f"{HUB}:sha-0123456"] = "sha256:unknown"
        self.run_check("true")


class WorkflowTests(unittest.TestCase):
    def test_release_depends_only_on_binary_build(self):
        workflow = (ROOT / ".github/workflows/build-release.yml").read_text()
        self.assertNotIn("build-push-action", workflow)
        self.assertNotIn("\n  docker:\n", workflow)
        self.assertIn("\n  release:\n    needs: build\n", workflow)

    def test_image_build_only_runs_on_schedule_or_manual_request(self):
        workflow = (ROOT / ".github/workflows/docker-image.yml").read_text()
        triggers = workflow.split("\non:\n", 1)[1].split("\npermissions:", 1)[0]
        self.assertIn("  schedule:\n    - cron: '17 18 * * *'", triggers)
        self.assertIn("  workflow_dispatch:\n", triggers)
        self.assertNotIn("  push:", triggers)
        self.assertIn("run: bash scripts/ci_docker_image_check.sh", workflow)
        self.assertIn("    needs: check\n    if: needs.check.outputs.build == 'true'", workflow)


if __name__ == "__main__":
    unittest.main()
