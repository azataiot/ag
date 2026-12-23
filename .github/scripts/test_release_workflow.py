import re
import unittest
from fnmatch import fnmatch
from pathlib import Path

WORKFLOW = Path(__file__).parents[1] / "workflows/release.yml"


def jobs():
    text = WORKFLOW.read_text().split("\njobs:\n", 1)[1]
    parts = re.split(r"(?m)^  ([a-z-]+):\n", text)[1:]
    return dict(zip(parts[::2], parts[1::2]))


class Signing(unittest.TestCase):
    def setUp(self):
        self.jobs = jobs()

    def test_only_the_sign_job_reaches_the_signing_secrets(self):
        for pattern in (r"environment: signing\b", r"secrets\.(MACOS_|NOTARY_)"):
            users = [name for name, body in self.jobs.items() if re.search(pattern, body)]
            self.assertEqual(users, ["sign"], pattern)

    def test_the_sign_job_never_builds_or_runs_ag(self):
        for word in ("cargo", "rustup", "smoke-release", "--version"):
            self.assertNotIn(word, self.jobs["sign"])

    def test_the_unsigned_build_never_reaches_publish(self):
        wanted = re.search(r"pattern: (\S+)", self.jobs["publish"]).group(1)
        uploads = re.findall(r"name: (\S*unsigned\S*)", self.jobs["build"])
        self.assertEqual(len(uploads), 1)
        self.assertFalse(fnmatch(uploads[0], wanted))
        self.assertTrue(fnmatch("ag-aarch64-apple-darwin", wanted))

    def test_publish_waits_for_the_checked_signature(self):
        self.assertRegex(self.jobs["verify"], r"needs: \[[^]]*\bsign\b")
        self.assertIn("needs.sign.result == 'success'", self.jobs["verify"])
        self.assertIn("check-signature.sh", self.jobs["verify"])
        self.assertRegex(self.jobs["publish"], r"needs: \[[^]]*\bverify\b")
        self.assertIn("needs.verify.result == 'success'", self.jobs["publish"])

    def test_publish_keeps_the_artifacts_apart(self):
        self.assertNotIn("merge-multiple", self.jobs["publish"])

    # The verify job runs the build, which could then upload other bytes.
    def test_the_hashes_come_from_the_job_that_never_runs_the_build(self):
        self.assertIn("checksums: ${{ steps.sign.outputs.checksums }}", self.jobs["sign"])
        for job in ("verify", "publish"):
            self.assertIn("${{ needs.sign.outputs.checksums }}", self.jobs[job])
        verify = self.jobs["verify"]
        self.assertLess(verify.index("shasum -a 256 -c"), verify.index("smoke-release.sh"))

    # A recovered release can be older than the scripts, so the checkout of
    # its commit does not have them.
    def test_a_recovered_release_uses_the_scripts_of_the_workflow(self):
        steps = re.split(r"(?m)^      - ", self.jobs["build"])
        tools = [s for s in steps if "path: .release-tools" in s]
        self.assertEqual(len(tools), 1)
        self.assertIn("ref: ${{ github.sha }}", tools[0])
        scripts = re.findall(r"\S*\.github/scripts/\S+\.\w+", self.jobs["build"])
        self.assertTrue(scripts)
        for script in scripts:
            self.assertTrue(script.startswith(".release-tools/"), script)


if __name__ == "__main__":
    unittest.main()
