import json
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from app_updates import add, ai, change, engine, history, remove, sources, undo
from app_updates.sources import LOCAL, SHARED

ANSWER = {"possible": True, "reason": "", "name": "Hex Tool", "summary": "Views files", "category": "Development", "kind": "gui", "command": "hex-tool", "icon": "hex-tool",
          "presets": ["wayland", "gpu"], "folders": [], "configDir": "hex-tool", "dataDirs": [], "note": "",
          "package": '{ stdenv, src, version }:\nstdenv.mkDerivation { pname = "hex-tool"; inherit src version; }'}


class LinkTest(unittest.TestCase):
    def test_links(self):
        for link in ("https://github.com/a/b", "github.com/a/b.git", "a/b", "https://github.com/a/b/tree/main?x=1#readme"):
            self.assertEqual(add.parse_link(link), ("a/b", None))
        self.assertEqual(add.parse_link("https://github.com/a/b/releases/download/v1/b_1_amd64.deb"), ("a/b", "b_1_amd64.deb"))
        for link in ("https://gitlab.com/a/b", "https://github.com.evil.io/a/b", "https://github.com/a", "file:///etc/passwd", "a/b;rm", ""):
            with self.assertRaises(engine.UpdateError):
                add.parse_link(link)

    def test_the_right_file_is_chosen(self):
        for names, wanted in (
                (["hyperfine_2_amd64.deb", "hyperfine_2_arm64.deb", "hyperfine-v2-x86_64-unknown-linux-gnu.tar.gz", "x86_64-pc-windows.zip"], "hyperfine_2_amd64.deb"),
                (["a-x86_64-unknown-linux-gnu.tar.gz", "a-x86_64-unknown-linux-musl.tar.gz", "a-x86_64-apple-darwin.tar.gz"], "a-x86_64-unknown-linux-musl.tar.gz"),
                (["jq-linux-amd64", "jq-linux-arm64", "jq-linux-amd64.sha256", "jq-macos-amd64"], "jq-linux-amd64"),
                (["App-1.2.AppImage", "App-1.2-arm64.AppImage", "App.dmg", "latest-linux.yml"], "App-1.2.AppImage"),
                (["tool-darwin-arm64.tgz", "tool-1.0-src.tar.gz", "tool.exe"], None)):
            self.assertEqual(add.choose_asset(names), wanted)

    def test_version_templates(self):
        self.assertEqual(add.template("v1.2.3", "a_1.2.3_amd64.deb"), ("1.2.3", "v{v}", "a_{v}_amd64.deb", r"\d+(?:\.\d+)+"))
        self.assertEqual(add.template("cli-v0.4", "cli-linux")[:3], ("0.4", "cli-v{v}", "cli-linux"))
        self.assertEqual(add.template("r12", "a-r12-x86_64.zip")[:3], ("12", "r{v}", "a-r{v}-x86_64.zip"))
        with self.assertRaises(engine.UpdateError):
            add.template("nightly", "a")


class AnswerTest(unittest.TestCase):
    def problem(self, taken=lambda folder: False, **changes):
        return add.problem_with({**ANSWER, **changes}, "hex-tool", "1.2.3", taken)

    def test_a_good_answer(self):
        self.assertIsNone(self.problem())

    def test_only_a_sandboxed_window_needs_a_display_preset(self):
        self.assertIsNotNone(self.problem(presets=[]))
        self.assertIsNone(self.problem(presets=[], sandbox=False))

    def test_the_user_is_told_about_the_sandbox(self):
        found = add.Found("a/b", "1", "v{v}", "b", "", False, {})
        for sandbox, kind, told in ((True, "gui", "It runs in a sandbox"), (False, "gui", "opens windows and runs without a sandbox"),
                                    (True, "cli", "terminal program (hex-tool) and runs without a sandbox")):
            adder = add.Adder("a/b", Path("/x"), None, None, sandbox=sandbox, assistant=mock.Mock())
            with mock.patch.object(add.Adder, "_diff", return_value=""):
                self.assertIn(told, adder._propose(found, {**ANSWER, "kind": kind}, "hex-tool", None).text)

    def test_dangerous_packages_are_refused(self):
        for text in ("src = fetchurl { }", "builtins.readFile ./x", "import ./x", "outputHash = 1", "makeWrapper --add-flags --no-sandbox", "version = \"1.2.3\"",
                     "lib.readFile /x"):
            self.assertIsNotNone(self.problem(package=ANSWER["package"] + text), text)

    def test_only_its_own_folders(self):
        for folder in (".ssh", ".config", ".config/BraveSoftware", ".local/share/../../x", "Documents", ".gnupg", ".local/share/keyrings"):
            self.assertIsNotNone(self.problem(dataDirs=[folder]), folder)
        self.assertIsNone(self.problem(dataDirs=[".local/share/Hex Tool", ".hextool"]))
        self.assertIsNotNone(self.problem(taken=lambda folder: folder == ".config/hex-tool"))

    def test_folders_of_other_apps_are_found(self):
        with tempfile.TemporaryDirectory() as tree:
            for file, text in (("system/impermanence.nix", 'directories = [ ".config/zed" ];'),
                               ("sandboxed-apps/unityhub.nix", 'persist.directories = [ "/.config/unityhub" "/.config/BraveSoftware/Brave-Agent" ];')):
                (Path(tree) / file).parent.mkdir()
                (Path(tree) / file).write_text(text)
            claimed = add.claimed_folders(Path(tree))
            self.assertTrue(claimed(".config/zed"))
            self.assertTrue(claimed(".config/unityhub"))
            self.assertTrue(claimed(".config/BraveSoftware"))
            self.assertFalse(claimed(".config/unity"))

    def test_access(self):
        self.assertIsNotNone(self.problem(presets=["wayland", "host-network"]))
        self.assertIsNotNone(self.problem(presets=["gpu"]))
        self.assertIsNotNone(self.problem(kind="cli"))
        self.assertIsNone(self.problem(kind="cli", presets=[]))


class AITest(unittest.TestCase):
    def test_no_tools(self):
        command, reader = ai.request(ai.Choice("claude"), "s", {}, "/tmp")
        self.assertEqual(command[command.index("--tools") + 1], "")
        self.assertIn("--strict-mcp-config", command)
        reader.feed('{"type": "result", "structured_output": {"a": 1}}')
        self.assertEqual(reader.result(), {"a": 1})
        reader.feed('{"type": "result", "is_error": true, "result": "limit reached"}')
        with self.assertRaisesRegex(ai.AIError, "limit reached"):
            reader.result()
        with tempfile.TemporaryDirectory() as folder:
            command, _read = ai.request(ai.Choice("codex"), "s", {}, folder)
            self.assertEqual(command[command.index("--sandbox") + 1], "read-only")
            self.assertIn("shell_tool", command)

    def test_pictures_go_along(self):
        with tempfile.TemporaryDirectory() as folder:
            picture = Path(folder) / "picture1.png"
            picture.write_bytes(b"\x89PNG")
            command, _reader = ai.request(ai.Choice("claude"), "s", {}, folder, pictures=[picture])
            self.assertEqual(command[command.index("--input-format") + 1], "stream-json")
            content = json.loads(ai.question(ai.Choice("claude"), "why?", [picture]))["message"]["content"]
            self.assertEqual((content[0]["source"]["media_type"], content[0]["source"]["data"], content[1]["text"]), ("image/png", "iVBORw==", "why?"))
            self.assertIn(f"--image={picture}", ai.request(ai.Choice("codex"), "s", {}, folder, pictures=[picture])[0])
            self.assertEqual(ai.question(ai.Choice("codex"), "why?", [picture]), "why?")
            self.assertEqual(ai.question(ai.Choice("claude"), "why?"), "why?")

    def test_the_answer_is_readable_while_it_is_written(self):
        answer = {"possible": True, "reason": "", "name": "Hex \"Tool\"", "presets": ["gpu", "x11"], "package": "{ lib }:\n  a = \"b\", c = \"é\\\\n\";\n"}
        whole, reader, seen = json.dumps(answer), ai.ClaudeReader(), ""
        for start in range(0, len(whole), 3):
            event = {"type": "content_block_delta", "delta": {"type": "input_json_delta", "partial_json": whole[start:start + 3]}}
            for part, text in reader.feed(json.dumps({"type": "stream_event", "event": event})):
                self.assertEqual(part, "answer")
                seen += text
        self.assertEqual(seen, ai.readable(whole))
        self.assertIn('\nname: Hex "Tool"\n', seen)
        self.assertIn('package: { lib }:\n  a = "b", c = "é\\\\n";', seen)

    def test_codex_events(self):
        reader = ai.CodexReader()
        self.assertEqual(reader.feed(json.dumps({"type": "item.completed", "item": {"type": "reasoning", "text": "**Checking**"}})), [("thinking", "\nChecking")])
        self.assertEqual(reader.feed("Reading prompt from stdin"), [])
        reader.feed(json.dumps({"type": "turn.failed", "error": {"message": "usage limit"}}))
        with self.assertRaisesRegex(ai.AIError, "usage limit"):
            reader.result()
        reader.feed(json.dumps({"type": "item.completed", "item": {"type": "agent_message", "text": '{"a": 1}'}}))
        self.assertEqual(reader.result(), {"a": 1})

    def test_model_and_effort(self):
        def flags(chosen, hard):
            command = ai.request(chosen, "s", {}, folder, hard)[0]
            return [command[command.index(flag) + 1] if flag in command else None for flag in ("--model", "--effort")] + \
                [word for word in command if word.startswith("model_reasoning_effort")]

        with tempfile.TemporaryDirectory() as folder:
            self.assertEqual([flags(ai.Choice("claude"), hard) for hard in (False, True)], [["sonnet", None], ["opus", None]])
            self.assertEqual(flags(ai.Choice("claude", "fable", "low"), True), ["fable", "low"])
            self.assertEqual([flags(ai.Choice("codex"), hard)[2] for hard in (False, True)], ["model_reasoning_effort=high", "model_reasoning_effort=xhigh"])
            self.assertEqual(flags(ai.Choice("codex", "gpt-x", "max"), True), ["gpt-x", None, "model_reasoning_effort=max"])

    def test_versions_of_claude_models(self):
        with tempfile.TemporaryDirectory() as folder, mock.patch.dict("os.environ", CLAUDE_CONFIG_DIR=folder):
            names = lambda: [title for title, _efforts in ai.models("claude").values()]
            self.assertEqual(names(), ["Sonnet", "Opus", "Fable", "Haiku"])
            file = Path(folder) / "cache/model-catalog/x-cc.json"
            file.parent.mkdir(parents=True)
            listed = [{"id": f"claude-{name.lower().replace(' ', '-')}", "name": name, "section": section}
                      for name, section in (("Opus 9.1", "main"), ("Opus 9", "main"), ("Sonnet 8", "overflow"), ("Haiku 7", "main"))]
            file.write_text(json.dumps({"catalog": {"config": {"models": listed}}}))
            self.assertEqual(names(), ["Sonnet", "Opus 9.1", "Fable", "Haiku 7"])
            file.write_text("[]")
            self.assertEqual(names(), ["Sonnet", "Opus", "Fable", "Haiku"])

    def test_the_choice_is_kept_for_each_assistant(self):
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(ai, "available", return_value=["claude", "codex"]), \
                mock.patch.dict("os.environ", XDG_STATE_HOME=folder, CODEX_HOME=folder):
            listed = [{"slug": "gpt-x", "display_name": "GPT-6-X", "visibility": "list", "supported_reasoning_levels": [{"effort": "low"}, {"effort": "odd"}]},
                      {"slug": "codex-review", "visibility": "hide", "supported_reasoning_levels": []}]
            listed.insert(0, {"slug": "gpt-old", "visibility": "hide", "supported_reasoning_levels": []})
            (Path(folder) / "models_cache.json").write_text(json.dumps({"models": listed}))
            self.assertEqual(list(ai.models("codex").items()), [("gpt-x", ("GPT-6 X", ("low",))), ("gpt-old", ("gpt-old", ()))])
            self.assertEqual(engine.load_choice(), ai.Choice("claude"))
            engine.save_limits(5, 0)
            engine.save_choice(ai.Choice("claude", "opus", "max"))
            engine.save_choice(ai.Choice("codex", "gpt-x", "low"))
            engine.save_limits(7, 0)
            self.assertEqual((engine.load_choice(), engine.load_limits()), (ai.Choice("codex", "gpt-x", "low"), (7, 0)))
            self.assertEqual(engine.load_choice("claude"), ai.Choice("claude", "opus", "max"))
            self.assertEqual(engine.load_choice("codex", None, "max"), ai.Choice("codex", "gpt-x"))  # this model does not know it
            (Path(folder) / "models_cache.json").unlink()
            self.assertEqual(engine.load_choice(), ai.Choice("codex", "", "low"))


class RemoveTest(unittest.TestCase):
    LIST = "[\n  # Editors\n  neovim # text\n\n  # Shell\n  eza\n  # used by x\n  (foo { })\n  pkgs.gnome-logs\n]\n"

    def test_one_line_goes(self):
        self.assertEqual(remove.without_entry(self.LIST, {"gnome-logs"}), self.LIST.replace("  pkgs.gnome-logs\n", ""))

    def test_its_comment_goes_only_with_a_whole_group(self):
        self.assertEqual(remove.without_entry(self.LIST, {"neovim"}), self.LIST.replace("  # Editors\n  neovim # text\n", ""))
        text = "[\n  # Both\n  a\n  b\n]\n"
        self.assertEqual(remove.without_entry(text, {"a"}), "[\n  # Both\n  b\n]\n")

    def test_unclear_cases_are_left_alone(self):
        self.assertIsNone(remove.without_entry(self.LIST, {"foo"}))
        self.assertIsNone(remove.without_entry("[\n a\n]\n[\n a\n]\n", {"a"}))

    def test_edits_must_be_exact(self):
        remover = remove.Remover("a", "", Path("/x"), None, None)
        for edit in ({"file": "b.nix", "find": "x", "replace": ""}, {"file": "a.nix", "find": "x", "replace": ""}, {"file": "a.nix", "find": "", "replace": ""}):
            self.assertIsNotNone(remover._replace(Path("/x"), {"a.nix": "x x"}, [edit]))


class CheckoutTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.addCleanup(mock.patch.stopall)
        self.repo, self.runtime = Path(folder.name) / "repo", Path(folder.name) / "run"
        self.runtime.mkdir()
        for file, text in {"apps.nix": "[\n  a\n  b\n  c\n  d\n  e\n  f\n]\n", SHARED: "{}\n", LOCAL: '{"tool": {"version": "1.0"}}\n'}.items():
            (self.repo / file).parent.mkdir(parents=True, exist_ok=True)
            (self.repo / file).write_text(text)
        for command in (["init", "-q"], ["add", "."], ["-c", "user.name=t", "-c", "user.email=t", "commit", "-qm", "t"]):
            subprocess.run(["git", *command], cwd=self.repo, check=True)
        self.state = Path(folder.name) / "state/app-updates"
        mock.patch.dict("os.environ", XDG_RUNTIME_DIR=str(self.runtime), XDG_STATE_HOME=str(self.state.parent)).start()
        mock.patch.object(remove.cleanup, "leftovers", return_value=[]).start()
        mock.patch.object(remove.cleanup, "lost_paths", return_value={}).start()
        mock.patch.object(engine, "short_of_space", return_value=False).start()
        mock.patch.object(engine.Updater, "_next_boot", return_value=False).start()
        mock.patch.object(engine.Updater, "_diff", return_value="").start()
        mock.patch.object(remove, "closure_size", return_value=0).start()
        self.apps = list(sources.APPS)
        self.addCleanup(lambda: sources.APPS.__setitem__(slice(None), self.apps))

    def packages(self, tree):
        names = [line.strip() for line in (tree / "apps.nix").read_text().splitlines() if line.startswith("  ")]
        names += [path.name for path in (tree / "added-apps").glob("*")]
        return {"system": "/old", "packages": [{"scope": "me", "name": name, "path": f"/{name}", "file": "/nix/store/x-source/apps.nix"} for name in names]}

    def remove(self, name, during=lambda: None, agree=True):
        return self.run_changer(remove.Remover, name, "", during=during, agree=agree)

    def run_changer(self, kind, *given, during=lambda: None, agree=True):
        def build(_changer, _tree, link, **_options):
            link.symlink_to("/nix/store")
            return True, ""

        def install(changer, *_):
            changer.installing = True
            during()
            return True

        with mock.patch.object(change.Changer, "_packages", lambda changer, tree: self.packages(tree)), mock.patch.object(engine.Updater, "_build", build), \
                mock.patch.object(engine.Updater, "_install", install):
            return kind(*given, self.repo, lambda *_, **__: None, lambda _proposal: agree).run()

    def test_remove(self):
        self.remove("c")
        self.assertEqual((self.repo / "apps.nix").read_text(), "[\n  a\n  b\n  d\n  e\n  f\n]\n")
        self.assertEqual(list(self.runtime.iterdir()), [])

    def test_no_means_no(self):
        with self.assertRaises(engine.Cancelled):
            self.remove("c", agree=False)
        self.assertIn("  c\n", (self.repo / "apps.nix").read_text())

    def test_edits_made_meanwhile_are_kept(self):
        self.remove("b", during=lambda: (self.repo / "apps.nix").write_text("[\n  a\n  b\n  c\n  d\n  e\n  f\n  g\n]\n"))
        self.assertEqual((self.repo / "apps.nix").read_text(), "[\n  a\n  c\n  d\n  e\n  f\n  g\n]\n")

    def test_a_conflict_is_reported_and_nothing_overwritten(self):
        mine = "[\n  a\n  b # mine\n  c\n  d\n  e\n  f\n]\n"
        with self.assertRaisesRegex(engine.UpdateError, "Installed, but"):
            self.remove("b", during=lambda: (self.repo / "apps.nix").write_text(mine))
        self.assertEqual((self.repo / "apps.nix").read_text(), mine)

    def test_added_app(self):
        info = {"name": "Tool", "summary": "s", "command": "tool", "icon": "", "repo": "o/tool", "tag": "v{v}", "asset": "tool", "pattern": r"\d+", "listTags": False,
                "configDir": "tool", "dataDirs": []}
        for name, text in {"app.json": json.dumps(info), "package.nix": "{ }: { }\n"}.items():
            change.put(self.repo, f"added-apps/tool/{name}", text)
        listed = lambda: subprocess.run(["git", "ls-files", "added-apps"], cwd=self.repo, capture_output=True, text=True).stdout.split()  # noqa: E731
        self.assertEqual(len(listed()), 2)
        sources.register(self.repo)
        app = sources.find("tool")
        sources.register(self.repo)
        self.assertIs(sources.find("tool"), app)
        self.remove("tool")
        self.assertEqual((listed(), (self.repo / "added-apps").exists(), json.loads((self.repo / LOCAL).read_text())), ([], False, {}))
        self.assertIsNone(sources.find("tool"))
        # Undo brings the files, the pin and Git's knowledge of them back.
        self.run_changer(undo.Undoer, history.load(self.state)[0])
        self.assertEqual(len(listed()), 2)
        self.assertEqual(json.loads((self.repo / LOCAL).read_text()), {"tool": {"version": "1.0"}})

    def test_added_apps_from_elsewhere(self):
        basics = {"name": "Tool", "summary": "s", "command": "tool", "icon": "", "configDir": "", "dataDirs": []}
        app = sources.added_app("tool", {**basics, "type": "npm", "aliases": ["t"]})
        self.assertEqual((app.url("2"), app.file, app.added, app.aliases), ("https://registry.npmjs.org/tool/-/tool-2.tgz", LOCAL, True, ("tool", "t")))
        app = sources.added_app("tool", {**basics, "repo": "o/tool", "asset": "tool-{v}", "extraFiles": {"icon": "a.png"}, "allNotes": False})
        self.assertEqual((app.url("2"), app.extra, app.all_notes), ("https://github.com/o/tool/releases/download/v2/tool-2", {"icon": "a.png"}, False))

    def test_what_is_no_program(self):
        basics = {"name": "Tool", "summary": "s", "command": "", "icon": "", "configDir": "", "dataDirs": []}
        app = sources.added_app("tool", {**basics, "type": "source", "repo": "o/tool", "install": False, "kernelModule": True})
        self.assertEqual((app.aliases, app.fixable, app.indirect, app.kernel_module), ((), False, True, True))
        self.assertTrue(sources.added_app("tool", {**basics, "repo": "o/tool", "command": "tool"}).fixable)
        # Its name in the system says nothing, so its absence there does not either.
        self.assertEqual([engine.is_present(app, ["other-1.0"]), engine.is_present(sources.find("codex"), ["other-1.0"])], [True, False])

    def test_undo_keeps_what_came_after(self):
        self.remove("b")
        self.remove("f")
        first = history.load(self.state)[1]
        self.assertEqual((first.title, undo.possible(first, self.repo)), ("Removed b", None))
        self.run_changer(undo.Undoer, first)
        self.assertEqual((self.repo / "apps.nix").read_text(), "[\n  a\n  b\n  c\n  d\n  e\n]\n")
        events = history.load(self.state)
        self.assertEqual(([event.kind for event in events], history.undone(events)), (["undo", "remove", "remove"], {first.time}))
        # Undoing the undo removes it again.
        self.run_changer(undo.Undoer, events[0])
        events = history.load(self.state)
        self.assertNotIn("  b\n", (self.repo / "apps.nix").read_text())
        self.assertEqual(history.undone(events), {events[1].time})

    def test_undo_stops_at_a_conflict(self):
        self.remove("b")
        (self.repo / "apps.nix").write_text("[\n  a # mine\n  c # mine\n  d\n]\n")
        with self.assertRaisesRegex(engine.UpdateError, "same place"):
            self.run_changer(undo.Undoer, history.load(self.state)[0])
        pinned = history.Event(history.UPDATE, [["Tool", "0.9", "1.1"]], pins={"tool": [{"version": "0.9"}, {"version": "1.1"}]})
        self.assertEqual(undo.possible(pinned, self.repo), "Changed again since")
