"""Change what the configuration installs: the base of remove.py and add.py.

The edit is made in a copy of the checkout and proven there: Nix lists the
installed packages before and after, only the expected one may differ, and the
whole system must build. The checkout is edited after the installation, and
edits the user made meanwhile are kept.
"""

import difflib
import json
import os
import shutil
import subprocess
import tempfile
import threading
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

from . import ai, engine, history
from .engine import Cancelled, UpdateError

# Every installed package with the file that asks for it.
PACKAGES = """nixos: let
  list = scope: definitions: builtins.concatMap (definition: map (package: {
    inherit scope;
    file = toString definition.file;
    path = builtins.unsafeDiscardStringContext package.outPath;
    name = package.pname or package.name;
  }) (builtins.filter (package: package ? outPath) definition.value)) definitions;
in {
  system = nixos.config.system.build.toplevel.outPath;
  # The apps of added-apps, by the package that is installed for each.
  apps = builtins.mapAttrs (_: app: if app.install then builtins.unsafeDiscardStringContext app.installed.outPath else null)
    (nixos.config.system.build.addedApps or { });
  packages = list "system" nixos.options.environment.systemPackages.definitionsWithLocations
    ++ builtins.concatMap (definition: builtins.concatLists (builtins.attrValues (builtins.mapAttrs (user: value:
      if value ? packages then list user [ { inherit (definition) file; value = value.packages; } ] else [ ]) definition.value)))
      nixos.options.users.users.definitionsWithLocations;
}"""


@dataclass
class Proposal:
    """A finished build, for the user to confirm."""
    heading: str
    text: str
    action: str
    details: tuple = ("", "")  # title, content


PNG = b"\x89PNG"


def plain_name(name):
    return name.removesuffix("-sandboxed")


def repo_file(file):
    """The checkout's path of a file Nix names, or None for one of nixpkgs."""
    store, _, name = file.removeprefix("/nix/store/").partition("/")
    return name if file.startswith("/nix/store/") and store.endswith("-source") and not name.startswith("nixos/") else None


class Changer(engine.Updater):
    def __init__(self, *args, assistant=None, **options):
        super().__init__(*args, **options)
        self.assistant = assistant  # an ai.Choice, or None
        self.edits, self.pins = {}, {}  # {file: (old text, new text)}, None for no file; {app: pin}
        self.started = []
        self.pictures = []  # files, as bytes, that go along with every question

    def _start(self, command, **options):
        process = super()._start(command, **options)
        self.started.append(process)
        return process

    def cancel(self):
        if not super().cancel():
            return False
        for process in self.started:  # two can run at the same time
            if process.poll() is None:
                process.terminate()
        return True

    def run(self):
        """Do the change. Returns what `_change` does."""
        lock = self._lock()
        work = Path(tempfile.mkdtemp(prefix="nixbox-"))
        try:
            self._require_space()
            self.emit("preparing")
            tree = self._stage(work / "checkout")
            with ThreadPoolExecutor(max_workers=1) as pool:
                before = pool.submit(self._packages, tree)
                try:
                    return self._change(tree, work, before)
                except BaseException:
                    if not self.installing:
                        for process in self.started:
                            if process.poll() is None:
                                process.terminate()
                    raise
        finally:
            shutil.rmtree(work, ignore_errors=True)
            lock.rmdir()

    def _change(self, tree, work, before):
        raise NotImplementedError

    def _packages(self, tree):
        return json.loads(self._query(["nix", "eval", "--json", f".#{engine.CONFIGURATION}", "--apply", PACKAGES, "--no-update-lock-file"],
                                      tree, "Your configuration has an error; fix it first")[0])

    @staticmethod
    def difference(before, after):
        """Names of the packages (lost, gained) between two listings."""
        old, new = (Counter((entry["scope"], entry["name"]) for entry in found["packages"]) for found in (before, after))
        return tuple(sorted({plain_name(name) for _scope, name in change}) for change in (old - new, new - old))

    # ── Files ────────────────────────────────────────────────

    def _write(self, tree, file, text):
        """Write a file of the copy, or delete it with None; Nix sees it."""
        path = tree / file
        old = self.edits[file][0] if file in self.edits else path.read_text() if path.exists() else None
        self.edits[file] = old, text
        put(tree, file, text)

    def _undo(self, tree):
        for file, (old, _new) in self.edits.items():
            put(tree, file, old)
        self.edits = {}

    def _merged(self):
        """{file: text} for the checkout, keeping edits made since the copy."""
        result = {}
        for file, (old, new) in self.edits.items():
            path = self.repo / file
            now = path.read_text() if path.exists() else None
            if now == old or now == new:
                result[file] = new
                continue
            if None in (old, new, now):
                raise UpdateError(f"{file} was changed meanwhile")
            with tempfile.TemporaryDirectory() as folder:
                names = []
                for name, text in (("now", now), ("old", old), ("new", new)):
                    (Path(folder) / name).write_text(text)
                    names.append(name)
                merge = subprocess.run(["git", "merge-file", "-p", *names], cwd=folder, capture_output=True, text=True)
            if merge.returncode:
                raise UpdateError(f"{file} was changed in the same place meanwhile")
            result[file] = merge.stdout
        return result

    def _keep(self):
        """Make the change in the checkout itself."""
        for file, text in self._merged().items():
            put(self.repo, file, text)
        if self.pins:
            engine.write_pins(self.repo, self.pins)

    def _shown(self):
        """The edits as a diff."""
        lines = []
        for file, (old, new) in self.edits.items():
            lines += difflib.unified_diff((old or "").splitlines(), (new or "").splitlines(), f"a/{file}", f"b/{file}", lineterm="", n=2)
        return "\n".join(lines)

    # ── AI ───────────────────────────────────────────────────

    def _think(self, work, system, prompt, schema, hard=False):
        """Ask the assistant. What it does meanwhile goes out as "ai" events."""
        folder = work / "ai"
        folder.mkdir(exist_ok=True)
        name, shown = self.assistant.name, []
        for number, data in enumerate(self.pictures, 1):
            shown.append(folder / f"picture{number}.{'png' if data.startswith(PNG) else 'jpeg'}")
            shown[-1].write_bytes(data)
        given = ai.question(self.assistant, prompt, shown)
        for silent in (False, True):
            command, reader = ai.request(self.assistant, system, schema, folder, hard, silent, shown)
            code, other = self._listen(command, given, reader, folder)
            if silent or code == 0 or "unknown option" not in other:
                break
        self._check()
        try:
            return reader.result()
        except ai.AIError as error:
            raise UpdateError(f"{name} did not answer: {error}. Check that it is signed in by running {self.assistant.assistant} in a terminal",
                              other[-3000:]) from None

    def _listen(self, command, prompt, reader, folder):
        """Run an assistant to its end. Returns (exit code, its other output)."""
        name, other, late = self.assistant.name, [], []
        with tempfile.TemporaryFile("w+") as given, tempfile.TemporaryFile("w+", errors="replace") as errors:
            given.write(prompt)
            given.seek(0)
            try:
                process = self._start(command, stdin=given, stdout=subprocess.PIPE, stderr=errors, cwd=folder, env=ai.environment())
            except OSError as error:
                raise UpdateError(f"{name} is not installed") from error
            timer = threading.Timer(ai.TIMEOUT, lambda: (late.append(True), process.kill()))
            timer.start()
            try:
                with process.stdout:
                    for line in process.stdout:
                        if not line.startswith("{"):
                            other.append(line)
                        for part, text in reader.feed(line):
                            self.emit("ai", part=part, text=text)
                code = process.wait()
            finally:
                timer.cancel()
            if late:
                raise UpdateError(f"{name} took too long to answer; try again")
            errors.seek(0)
            return code, "".join(other) + errors.read()

    # ── The end ──────────────────────────────────────────────

    def _finish(self, tree, work, before, propose, event=None):
        """Build, ask, install, keep the edits, and note the event."""
        self.emit("building")
        link = work / "system"
        worked, log = self._build(tree, link)
        if not worked:
            raise UpdateError("The system does not build with this change; nothing was changed", log[-8000:])
        system = link.resolve()
        next_boot = self._next_boot(system)
        proposal = propose(system)
        if before["system"] != str(engine.PROFILE.resolve()):
            proposal.text += "\n\nYour configuration has edits that are not active yet. They are installed too."
        if next_boot:
            proposal.text += "\n\nA system upgrade is waiting for a restart, so this takes effect then."
        self._merged()
        self.emit("asking")
        if not self.confirm(proposal):
            raise Cancelled
        current, pins = str(engine.PROFILE.resolve()), engine.read_pins(self.repo)
        clean = self._install(system, next_boot)
        try:
            self._keep()
        except (UpdateError, OSError) as error:
            raise UpdateError(f"Installed, but your configuration could not be edited, so the next rebuild undoes it: {error}", self._shown()) from None
        if event:
            event.before, event.after = current, str(system)
            event.edits = {file: list(texts) for file, texts in self.edits.items()}
            event.pins = {app.id: [pins.get(app.id), pin] for app, pin in self.pins.items()}
            history.record(self.state, event)
        if not clean:
            raise engine.Unclean("Installed", self.log)
        return next_boot


def put(root, file, text):
    """Write or delete a file of a checkout, and tell Git when it is new or gone."""
    path = root / file
    if text is None:
        path.unlink(missing_ok=True)
        subprocess.run(["git", "rm", "--cached", "--quiet", "--force", "--ignore-unmatch", "--", file], cwd=root, check=True, capture_output=True)
        for parent in path.parents:
            if parent == root or not parent.is_dir() or any(parent.iterdir()):
                break
            parent.rmdir()
        return
    new = not path.exists()
    path.parent.mkdir(parents=True, exist_ok=True)
    handle, temporary = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.")
    try:
        with os.fdopen(handle, "w") as output:
            output.write(text)
        if new:
            os.chmod(temporary, 0o644)
        else:
            shutil.copymode(path, temporary)
        os.replace(temporary, path)
    except BaseException:
        Path(temporary).unlink(missing_ok=True)
        raise
    if new:  # a flake sees only files that Git knows
        subprocess.run(["git", "add", "--", file], cwd=root, check=True, capture_output=True)
