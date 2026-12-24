import json
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from app_updates import github
from app_updates.sources import SHARED, SourceError


def run(sha, file=github.CACHE_RUN, status="completed", conclusion="success"):
    return {"head_sha": sha, "path": f".github/workflows/{file}", "status": status, "conclusion": conclusion if status == "completed" else None,
            "created_at": "2026-12-23T11:00:00Z", "run_started_at": "2026-12-23T11:00:00Z", "html_url": f"https://x/{sha}"}


class CacheStateTest(unittest.TestCase):
    def state(self, runs, matches):
        return github.cache_state("tip", runs, matches)[0]

    def test_the_cache_has_the_last_word(self):
        self.assertEqual(self.state([], True), github.READY)
        self.assertEqual(self.state([run("old")], False), github.WAITING)
        # The nightly rebuild of a commit that is already there.
        self.assertEqual(self.state([run("tip", status="queued"), run("tip")], True), github.READY)

    def test_same_lock_but_new_packages(self):
        self.assertEqual(self.state([run("tip", status="in_progress"), run("old")], True), github.BUILDING)
        self.assertEqual(self.state([run("tip", conclusion="failure"), run("old")], True), github.FAILED)

    def test_the_nightly_run_builds_the_commit_it_makes(self):
        self.assertEqual(self.state([run("old", github.UPDATE_RUN, "in_progress")], False), github.BUILDING)
        self.assertEqual(self.state([run("old", github.UPDATE_RUN, conclusion="failure")], False), github.FAILED)

    def test_failed_nights(self):
        bad, good = run("a", github.UPDATE_RUN, conclusion="failure"), run("b", github.UPDATE_RUN)
        self.assertEqual(github.failed_nights([run("c"), bad, run("c"), bad, good, bad]), (2, "https://x/a"))
        self.assertEqual(github.failed_nights([run("d", github.UPDATE_RUN, "queued"), bad]), (0, ""))
        self.assertEqual(github.failed_nights([]), (0, ""))


def lock(day):
    return {"root": "root", "nodes": {"root": {"inputs": {"nixpkgs": "nixpkgs_2", "own": ["nixpkgs"]}},
                                      "nixpkgs_2": {"locked": {"lastModified": day * 86400, "narHash": str(day)}}}}


class LoadTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.addCleanup(mock.patch.stopall)
        self.repo = Path(folder.name)
        subprocess.run(["git", "init", "-q"], cwd=self.repo, check=True)
        subprocess.run(["git", "remote", "add", "origin", "git@github.com:me/conf.git"], cwd=self.repo, check=True)
        (self.repo / "flake.lock").write_text(json.dumps(lock(1)))
        (self.repo / SHARED).parent.mkdir()
        (self.repo / SHARED).write_text(json.dumps({"codex": {"version": "1.0"}, "claude": {"version": "9.0"}}))
        self.runs, self.locks = [], {"new": 3, "mid": 2, "old": 2}
        mock.patch.object(github.sources, "fetch_json", self.answer).start()
        mock.patch.object(github, "file_at", self.file).start()

    def answer(self, url):
        self.assertIn("/repos/me/conf/", url)
        if "/actions/" in url:
            return {"workflow_runs": self.runs}
        return {"behind_by": 0, "commits": [
            {"sha": sha, "commit": {"committer": {"date": "2026-12-01T00:00:00Z"}, "message": f"{sha}\n\nbody"}} for sha in ("old", "mid", "new")]}

    def file(self, _name, sha, path):
        return json.dumps(lock(self.locks[sha]) if path == "flake.lock" else {"codex": {"version": "2.0"}, "claude": {"version": "8.0"}}).encode()

    def load(self, cached, prefetched=None):
        with mock.patch.object(github, "published", return_value=cached and github.digest(self.file("", cached, "flake.lock"))):
            return github.load(self.repo, prefetched)

    def test_without_a_cache_there_is_just_a_newer_version(self):
        with mock.patch.object(github, "CACHE", ""):
            state = self.load(None)
        self.assertEqual((state.cache, state.tip, state.ready), (github.UNCACHED, "new", None))
        self.assertIn("newer version", github.describe(state)[0])

    def test_a_checkout_that_is_not_on_github(self):
        subprocess.run(["git", "remote", "remove", "origin"], cwd=self.repo, check=True)
        with self.assertRaisesRegex(SourceError, "no GitHub address"):
            github.repo_name(self.repo)

    def test_newest_is_cached(self):
        state = self.load("new")
        self.assertEqual((state.cache, state.ready, [commit.title for commit in state.commits]), (github.READY, "new", ["new", "mid", "old"]))
        self.assertEqual([(change.name, change.old, change.new) for change in state.changes],
                         [("NixOS packages", "1970-01-02", "1970-01-04")])  # Codex has its own button

    def test_an_older_commit_is_offered_meanwhile(self):
        self.runs = [run("mid", github.UPDATE_RUN, "in_progress")]
        state = self.load("mid", "old")
        self.assertEqual((state.cache, state.ready, state.changes[0].new), (github.BUILDING, "mid", "1970-01-03"))
        self.assertEqual(self.load(None, "old").ready, "old")
        self.assertIsNone(self.load(None).ready)

    def test_nothing_new_and_no_answer(self):
        with mock.patch.object(github.sources, "fetch_json", side_effect=[{"behind_by": 0, "commits": []}, {"workflow_runs": []}]):
            self.assertIsNone(github.load(self.repo).tip)
        with mock.patch.object(github.sources, "fetch_json", side_effect=SourceError("limit")), self.assertRaises(SourceError):
            github.load(self.repo)
