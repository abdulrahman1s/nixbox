"""nixbox: an app store for your NixOS configuration.

Without a command it opens the window. In a terminal:

  nixbox search video editor   look for an app in nixpkgs
  nixbox add vlc               install an app from nixpkgs, in a sandbox when it opens windows
  nixbox add <GitHub link>     package an app with Claude or Codex and install it
  nixbox remove gparted        take an app out of the configuration
  nixbox permissions           what each app may use; name one to change it
  nixbox check                 what is installed and what is newer
  nixbox update claude codex   update only these apps, 3 downloads at a time
  nixbox update --all          update every pinned app
  nixbox notes codex           what changed since the installed version
  nixbox system                install the full system update
  nixbox github                new commits, and whether they are built and cached
  nixbox fix <app> "problem"   have an added app repaired
  nixbox history               what was changed and when
  nixbox undo 1                take an entry of the history back
"""

import argparse
import os
import re
import shutil
import signal
import sys
import threading
from pathlib import Path

from . import ai, engine, github, history, notes, planning, sources, system
from .settings import SETTINGS
from .sources import APPS, SourceError, find


def human_size(size):
    if not size:
        return ""
    for unit in ("B", "kB", "MB", "GB"):
        if size < 1000 or unit == "GB":
            return f"{size:.0f} {unit}" if unit in ("B", "kB") or size >= 100 else f"{size:.1f} {unit}"
        size /= 1000


def human_time(seconds):
    if seconds < 60:
        return f"{max(1, round(seconds))} s left"
    if seconds < 3600:
        return f"{round(seconds / 60)} min left"
    return f"{seconds / 3600:.1f} h left"


def download_figures(details):
    """[(caption, value)] of a download."""
    done, total, speed = details["done"], details["total"] or 0, details["speed"]
    left = max(0, total - done)
    waiting = {"paused": "Paused", "reconnecting": f"Retry in {details['wait']} s"}.get(details["state"])
    return [("Downloaded", human_size(done) or "0 MB"), ("Remaining", human_size(left) or "0 MB"),
            ("Speed", waiting or (f"{human_size(speed)}/s" if speed else "…")),
            ("Time left", human_time(left / speed).removesuffix(" left") if speed and left else "…")]


def describe_download(details):
    """One line about a download, for the terminal and the window."""
    done, total = details["done"], details["total"]
    amount = f"{human_size(done) or '0 MB'} of {human_size(total)}" if total else human_size(done) or "0 MB"
    if details["state"] == "waiting":
        return f"Waiting · {amount}"
    if details["state"] == "paused":
        return f"Paused at {amount}"
    if details["state"] == "reconnecting":
        return f"Connection lost, trying again in {details['wait']} s · {amount}"
    parts = [amount]
    if details["speed"]:
        parts.append(f"{human_size(details['speed'])}/s")
        if total and total > done:
            parts.append(human_time((total - done) / details["speed"]))
    return " · ".join(parts)


def describe_together(running):
    """One line about all downloads: {app or None: details}."""
    names = [app.name if app else "System" for app in running]
    if len(running) == 1:
        return f"{names[0]}: {describe_download(*running.values())}"
    going = [details for details in running.values() if not details["total"] or details["done"] < details["total"]] or list(running.values())
    totals = [details["total"] for details in running.values()]
    order = ("downloading", "reconnecting", "paused", "waiting")
    first = min(going, key=lambda details: order.index(details["state"]))
    return f"{len(names)} apps: " + describe_download({
        "state": first["state"], "wait": first["wait"], "done": sum(details["done"] for details in running.values()),
        "total": sum(totals) if all(totals) else None, "speed": sum(details["speed"] for details in going)})


def parse_limit(text):
    """`500k`, `2M` or `1.5M` per second; 0 for no limit."""
    match = re.fullmatch(r"(\d+(?:\.\d+)?)\s*([kKmM]?)(?:B(?:/s)?)?", text.strip())
    if not match:
        raise argparse.ArgumentTypeError(f"'{text}' is not a speed; use for example 500k or 2M")
    return int(float(match[1]) * {"": 1, "k": 1000, "m": 1000**2}[match[2].lower()])


def command_check(_args):
    statuses = engine.check(engine.repo_path())
    engine.remember(statuses)
    width = max(len(status.app.id) for status in statuses)
    def show(status):
        if status.app.unpinned:
            state = f"{status.installed}  from nixpkgs"
        elif status.error:
            state = f"{status.installed}  ({status.error})"
        elif status.outdated:
            size = human_size(status.size)
            state = f"{status.installed} -> {status.latest}" + (f"  ({size})" if size else "")
        else:
            state = f"{status.installed}  up to date"
        print(f"{status.app.id:<{width}}  {state}")

    outdated = [status for status in statuses if status.outdated]
    groups = ([("Available", outdated)] if outdated else []) + engine.by_category([status for status in statuses if not status.outdated])
    for number, (title, group) in enumerate(groups):
        print(("\n" if number else "") + title)
        for status in group:
            show(status)
    if outdated:
        print(f"\nUpdate one with: nixbox update {outdated[0].app.id}")


def command_update(args):
    repo = engine.repo_path()
    if args.all:
        apps = [status.app for status in engine.check(repo, sizes=False) if status.outdated]
        if not apps:
            print("Every app is up to date.")
            return
    else:
        apps = []
        for name in args.names:
            app = find(name)
            if not app or app.hidden:
                known = ", ".join(app.id for app in APPS if not app.hidden and not app.unpinned)
                sys.exit(f"nixbox: '{name}' has no release of its own here. Apps: {known}\n"
                         "Everything else is updated together with the system.")
            if app.unpinned:
                sys.exit(f"nixbox: {app.name} comes from nixpkgs, so new versions come with a system update")
            if app not in apps:
                apps.append(app)

    emit = progress(args.verbose)

    def confirm(plan):
        print()
        for app, old, new in plan.updates:
            print(f"  {app.name}: {old} -> {new}")
        for app in plan.failed:
            print(f"  {app.name}: did not build, left as it is")
        for reason in plan.skipped:
            print(f"  {reason}")
        if plan.other_changes:
            print("\nThis also changes:")
            for change in plan.other_changes:
                print(f"  {change}")
        if plan.pending_edits:
            print("\nYour configuration has edits that are not active yet; they are installed too.")
        if plan.next_boot:
            print("\nThis takes effect after a restart.")
        return agree("Install?", args.yes)

    updater = engine.Updater(repo, emit, confirm, control=control(args))
    plan = run(updater, lambda: updater.update(apps))
    print("Installed. Restart to use it." if plan.next_boot else "Installed. Reopen the app to use the new version.")


def progress(verbose):
    """An `emit` that writes to the terminal."""
    live, shown, step = sys.stderr.isatty(), None, None
    running, lock = {}, threading.Lock()  # {app: details}; downloads report from their own threads
    texts = {"checking": "Finding the newest release...", "downloading": "Downloading...", "importing": "Adding the files to Nix...",
             "preparing": "Checking your configuration...", "building": "Building...", "installing": "Installing...",
             "finding": "Looking it up...", "inspecting": "Looking inside the release...", "thinking": "Waiting for the assistant...",
             "trying": "Building it and starting it once...", "proving": "Making sure nothing else changes..."}

    def emit(phase, **details):
        with lock:
            write(phase, details)

    def write(phase, details):
        nonlocal shown, step
        if phase == "log":
            if verbose:
                print(details["line"], file=sys.stderr)
            return
        if phase == "ai":
            # The answer itself is long, and shown before anything is installed.
            if live and details["part"] != "answer" or verbose:
                heading = "\nThat did not work:\n" if details["part"] == "problem" else ""
                print(f"\033[2m{heading}{details['text']}\033[0m" if live else heading + details["text"], end="", file=sys.stderr, flush=True)
                shown = "ai"
            return
        if phase in ("waiting", "cancelled", "downloaded", "board", "piece", "paused", "found", "asking") or phase == "checking" and shown:
            if phase == "cancelled":
                running.pop(details["app"], None)
            return
        if phase == "failed":
            running.pop(details["app"], None)
            print(f"{chr(10) if live and shown == 'downloading' else ''}{details['error']}", file=sys.stderr)
            return
        line = None
        if phase == "downloading":
            running[details["app"]] = details
            line = describe_together(running)
        elif phase == "preparing" and details.get("step"):
            line = f"{planning.TITLES[details['step']]}{': ' if details['text'] else '...'}{details['text']}"
            if not live and details["step"] != step:
                step = details["step"]
                print(f"{planning.TITLES[step]}...", file=sys.stderr)
        elif phase == "building" and details.get("total"):
            line = f"Building {details['done']} of {details['total']}"
        if line and live:
            print(f"\r\033[K{line}", end="", file=sys.stderr, flush=True)
        elif phase != shown and not (line and phase == "preparing"):
            if live and shown in ("preparing", "downloading", "building", "ai"):
                print(file=sys.stderr)
            print(texts[phase], file=sys.stderr)
        shown = phase

    return emit


def agree(question, yes=False):
    if yes:
        return True
    if not sys.stdin.isatty():
        print("Not a terminal, so nothing was installed. Use --yes to skip the questions.", file=sys.stderr)
        return False
    try:
        return input(f"\n{question} [y/N] ").strip().lower() in ("y", "yes")
    except EOFError:
        return False


def control(args):
    limit, cores = engine.load_limits()
    return engine.download.Control(limit if args.limit is None else args.limit, cores if args.cores is None else args.cores)


def run(updater, task):
    def interrupted(*_):
        # Raising also ends a question that is waiting for an answer.
        if updater.cancel():
            raise engine.Cancelled

    for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(number, interrupted)
    try:
        return task()
    except engine.Cancelled:
        sys.exit("\nCancelled. Your configuration was not changed; a partial download continues next time.")
    except engine.UpdateError as error:
        if error.details:
            print(f"\n{error.details}", file=sys.stderr)
        sys.exit(f"\nnixbox: {error}")


def show_github(repo):
    try:
        found = github.load(repo, system.prefetched())
    except SourceError as error:
        print(f"GitHub could not be checked: {error}\n")
        return None
    title, text = github.describe(found)
    print(title + (f"\n{text}" if text else ""))
    if found.run and found.cache != github.READY:
        print(found.run)
    if found.failures:
        print(f"The nightly update on GitHub failed {found.failures} time{'s' if found.failures > 1 else ''} in a row: {found.failure}")
    if found.unpushed:
        print("Your configuration has commits that are not on GitHub; push or rebase them before a system update.")
    print()
    return found


def command_github(_args):
    found = show_github(engine.repo_path())
    if not found:
        return
    for commit in found.commits:
        mark = "ready" if commit.sha == found.ready else ""
        print(f"  {commit.sha[:7]}  {commit.date}  {mark:<5}  {commit.title}")
    if found.changes:
        width = max(len(change.name) for change in found.changes)
        print(f"\nWhat {(found.ready or found.tip)[:7]} brings:")
        for change in found.changes:
            print(f"  {change.name:<{width}}  {change.old} -> {change.new}")


def command_system(args):
    repo = engine.repo_path()
    found = show_github(repo)
    rev = (found.tip if args.newest else found.ready or found.tip) if found else None
    status = system.status(repo, rev)
    if not status.rev:
        print(f"The system is up to date: NixOS {status.installed}, packages from {status.installed_date}.")
        return
    if found and found.tip not in (None, status.rev):
        print("Installing the newest version that is already built. Use --newest for the one after it.")
    print(f"System update {status.rev[:7]}. {status.summary}\n")

    def allow(fetch):
        size = human_size(fetch.size) or "Nothing"
        print(f"\n  {size} to download, {fetch.builds} packages and settings to build")
        return agree("Continue?", args.yes)

    def confirm(plan):
        print(f"\n\n{plan.diff}")
        if plan.next_boot:
            print("The NVIDIA driver changes, so this takes effect after a restart.")
        elif plan.restart:
            print("This includes a new kernel, so restart afterwards.")
        return agree("Install?", args.yes)

    updater = system.SystemUpdater(repo, progress(args.verbose), confirm, control=control(args), agree=allow, rev=status.rev)
    plan = run(updater, updater.upgrade)
    print("Installed. Restart to finish." if plan.next_boot or plan.restart else "Installed.")


def change(make, args):
    """Run an Adder or a Remover in the terminal."""
    if args.ai and args.ai not in ai.available():
        sys.exit(f"nixbox: {args.ai} is not installed")
    assistant = engine.load_choice(args.ai, args.model, args.effort)
    if assistant:
        for asked, got, known in ((args.model, assistant.model, ai.models(assistant.assistant)),
                                  (args.effort, assistant.effort, ai.efforts(assistant.assistant, assistant.model))):
            if asked and asked != got:
                sys.exit(f"nixbox: {assistant.name} has no '{asked}'; choose from: {', '.join(known)}")

    def confirm(proposal):
        title, content = proposal.details
        print(f"\n\n{title}:\n\n{content}\n\n{proposal.heading}\n\n{proposal.text}")
        return agree(f"{proposal.action}?", args.yes)

    updater = make(engine.repo_path(), progress(args.verbose), confirm, control=control(args), assistant=assistant)
    return run(updater, updater.run)


def command_search(args):
    from . import catalog
    if not catalog.is_fresh():
        print("Getting the list of packages...", file=sys.stderr)
    found = catalog.search(catalog.load(), " ".join(args.words), args.most)
    if not found:
        sys.exit("nixbox: nothing found. An app that is not in nixpkgs can be added from its GitHub link")
    width = min(32, max(len(package.attribute) for package in found))
    room = max(30, shutil.get_terminal_size((110, 24)).columns - width - 18)
    for package in found:
        text = package.summary if len(package.summary) <= room else package.summary[:room - 1] + "…"
        print(f"{package.attribute:<{width}}  {package.version[:14]:<14}  {text}")
    print(f"\nInstall one with: nixbox add {found[0].attribute}")


def command_add(args):
    from .add import Adder
    from .install import Installer
    kind = Adder if "/" in args.link else Installer
    name, command, next_boot = change(lambda *given, **options: kind(args.link, *given, sandbox=not args.no_sandbox, **options), args)
    print(f"{name} is installed." + (f" Run it with: {command}" if command else "") + (" Restart first." if next_boot else ""))


def command_remove(args):
    from .remove import Remover
    removed = change(lambda *given, **options: Remover(args.name, "", *given, **options), args)
    print(f"{removed.name} is removed. The Clean Up page of the window frees its space.")
    if removed.folders:
        print("Its settings and files are still in:\n" + "\n".join(f"  {folder}  {human_size(size)}" for folder, size in removed.folders))


def suggested(app, args):
    """(allow, deny): the assistant's suggestions, after --allow and --deny."""
    from . import permissions
    from .suggest import Adviser
    try:
        access = permissions.changed(app.info, args.allow, args.deny)
    except ValueError as error:
        sys.exit(f"nixbox: there is no permission called '{error}'; see nixbox permissions {app.id}")
    advice = change(lambda *given, **options: Adviser(app, access, *given, **options), args)
    print(f"\n{advice.summary}")
    for (kind, name), why in advice.reasons.items():
        print(f"  {'allow' if name in advice.access[kind] else 'deny':<6} {name:<16} {why}")
    if not advice.reasons:
        print("No changes are suggested.")
    elif not agree("Try these permissions?", args.yes):
        sys.exit("Nothing was changed.")
    pairs = [(set(advice.access[kind]), set(app.info[kind])) for kind in advice.access]
    return [name for new, old in pairs for name in sorted(new - old)], [name for new, old in pairs for name in sorted(old - new)]


def command_permissions(args):
    from . import permissions
    if not args.name:
        having, free = permissions.holders()
        for one, apps in having:
            print(f"{one.title} ({one.name}): {', '.join(app.name for app in apps)}")
        if free:
            print(f"\nWithout a sandbox, so they can use everything: {', '.join(app.name for app in free)}")
        return
    app = find(args.name)
    if not app or not app.added:
        sys.exit(f"nixbox: '{args.name}' is not one of the apps in {SETTINGS.addedApps}")
    if not app.confined:
        sys.exit(f"nixbox: {app.name} runs without a sandbox, so it can use everything")
    if args.suggest:
        args.allow, args.deny = suggested(app, args)
    if not args.allow and not args.deny:
        if args.suggest:
            return
        for one in permissions.known(app.info):
            print(f"{'yes' if permissions.held(one, app.info) else '-':<4} {one.name:<20} {one.text}")
        print(f"\nChange them with: nixbox permissions {app.id} --allow <name> --deny <name>")
        return
    try:
        access = permissions.changed(app.info, args.allow, args.deny)
    except ValueError as error:
        sys.exit(f"nixbox: there is no permission called '{error}'; see nixbox permissions {app.id}")
    from .fix import Fixer
    name, next_boot = change(lambda *given, **options: Fixer(app.id, "", access, *given, **options), args)
    print(f"The permissions of {name} are changed." + (" Restart to apply them." if next_boot else " Close and open it to apply them."))


def command_fix(args):
    from .fix import Fixer
    app = find(args.name)
    if not app or not getattr(app, "added", False):
        sys.exit(f"nixbox: '{args.name}' is not an app that `nixbox add` added")
    if not app.fixable:
        sys.exit(f"nixbox: {app.name} is not a program from GitHub, so it cannot be tried and fixed")
    shown = []
    if args.image:
        from . import pictures
        if len(args.image) > pictures.MOST:
            sys.exit(f"nixbox: at most {pictures.MOST} pictures")
        for file in args.image:
            try:
                shown.append(pictures.ready(Path(file).read_bytes()))
            except (OSError, pictures.PictureError) as error:
                sys.exit(f"nixbox: {file}: {error}")
    name, next_boot = change(lambda *given, **options: Fixer(app.id, args.problem, None, *given, pictures=shown, **options), args)
    print(f"{name} is changed." + (" Restart to use it." if next_boot else " Reopen it to use the new version."))


def command_history(_args):
    from . import undo
    events = history.load(engine.state_path())
    done, repo = history.undone(events), engine.repo_path()
    if not events:
        print("Nothing yet. Updates, added and removed apps are listed here from now on.")
    for number, event in enumerate(events[:40], 1):
        state = "undone" if event.time in done else undo.possible(event, repo)
        print(f"{number:>3}  {event.title}\n     {event.detail}" + (f"  ({state})" if state else ""))
    if events:
        print("\nnixbox undo <number> takes one back.")


def command_undo(args):
    from . import undo
    events = history.load(engine.state_path())
    if not 1 <= args.number <= len(events):
        sys.exit("nixbox: there is no such entry in `nixbox history`")
    event = events[args.number - 1]
    reason = "It was already undone" if event.time in history.undone(events) else undo.possible(event, engine.repo_path())
    if reason:
        sys.exit(f"nixbox: {reason}")
    args.ai = args.model = args.effort = None
    next_boot = change(lambda *given, assistant=None, **options: undo.make(event)(event, *given, **options), args)
    print("Undone." + (" Restart to finish." if next_boot else ""))


def command_notes(args):
    app = find(args.name)
    if not app or app.hidden:
        sys.exit(f"nixbox: '{args.name}' is not one of the apps in `nixbox check`")
    if app.unpinned:
        sys.exit(f"nixbox: {app.name} comes from nixpkgs, which has no release notes")
    installed = engine.installed_versions(engine.repo_path())[app.id]
    latest = app.latest()
    found, older = notes.load(app, installed, latest, engine.state_path())
    for entry in found:
        print(f"# {app.name} {entry.version}  ({entry.date})\n\n{entry.text}\n")
    if not found:
        print(f"{app.name} publishes no notes for {latest}.")
    print((f"{older} older releases are not shown. " if older else "") + app.notes(latest))


def command_window(_args):
    from .window import run
    run()


def main():
    parser = argparse.ArgumentParser(prog="nixbox", description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.set_defaults(run=command_window)
    commands = parser.add_subparsers(metavar="command")
    commands.add_parser("check", help="list the apps and their newest versions").set_defaults(run=command_check)
    update = commands.add_parser("update", help="update the named apps")
    update.add_argument("names", nargs="*", metavar="app")
    update.add_argument("--all", action="store_true", help="every app with a newer version")
    update.set_defaults(run=command_update)
    whole = commands.add_parser("system", help="install the full system update")
    whole.add_argument("--newest", action="store_true", help="GitHub's newest commit, even when CI has not built it")
    whole.set_defaults(run=command_system)
    commands.add_parser("github", help="show new commits and the state of CI and the cache").set_defaults(run=command_github)
    adding = commands.add_parser("add", help="install an app from nixpkgs, or from its GitHub page")
    adding.add_argument("link", metavar="app", help="a package of nixpkgs such as vlc, or a link such as https://github.com/sharkdp/hyperfine")
    adding.add_argument("--no-sandbox", action="store_true", help="let it run without a sandbox even if it opens windows; it can then read your files")
    adding.set_defaults(run=command_add)
    searching = commands.add_parser("search", help="look for an app in nixpkgs")
    searching.add_argument("words", nargs="+", help="its name, or what it is")
    searching.add_argument("--most", type=int, default=20, metavar="N", help="how many to list (default: 20)")
    searching.set_defaults(run=command_search)
    allowing = commands.add_parser("permissions", help="show or change what an app may use")
    allowing.add_argument("name", metavar="app", nargs="?")
    allowing.add_argument("--allow", action="append", default=[], metavar="NAME", help="for example webcam or Downloads; can be given more than once")
    allowing.add_argument("--deny", action="append", default=[], metavar="NAME")
    allowing.add_argument("--suggest", action="store_true", help="let Claude or Codex say what to allow and what to deny; you decide")
    allowing.set_defaults(run=command_permissions)
    removing = commands.add_parser("remove", help="remove an installed app")
    removing.add_argument("name", metavar="app")
    removing.set_defaults(run=command_remove)
    fixing = commands.add_parser("fix", help="repair an app that was added from GitHub")
    fixing.add_argument("name", metavar="app")
    fixing.add_argument("problem", help="what goes wrong, in your own words")
    fixing.add_argument("--image", action="append", metavar="FILE", help="a screenshot that shows the problem; can be given more than once")
    fixing.set_defaults(run=command_fix)
    commands.add_parser("history", help="list what was updated, added and removed").set_defaults(run=command_history)
    undoing = commands.add_parser("undo", help="take back an entry of the history")
    undoing.add_argument("number", type=int, nargs="?", default=1, help="its number in the history (default: the newest)")
    undoing.set_defaults(run=command_undo)
    for command in (adding, allowing, removing, fixing):
        command.add_argument("--ai", choices=ai.NAMES, help="which assistant to use")
        command.add_argument("--model", help="its model, e.g. opus; default: automatic")
        command.add_argument("--effort", choices=ai.EFFORTS, help="how long it thinks; default: automatic")
    for command in (update, whole, adding, allowing, removing, fixing, undoing):
        command.add_argument("--limit", type=parse_limit, metavar="SPEED", help="download speed, e.g. 500k or 2M; 0 for none")
        command.add_argument("--cores", type=int, choices=range(0, (os.cpu_count() or 1) + 1), metavar="N", help="processor cores for building; 0 for all")
        command.add_argument("-y", "--yes", action="store_true", help="install without asking")
        command.add_argument("-v", "--verbose", action="store_true", help="show the build output")
    show = commands.add_parser("notes", help="show the release notes since the installed version")
    show.add_argument("name", metavar="app")
    show.set_defaults(run=command_notes)
    args = parser.parse_args()
    if args.run is command_update and bool(args.names) == args.all:
        update.error("name the apps to update, or use --all")
    if not SETTINGS.flake and not os.environ.get("NIXBOX_REPO"):
        sys.exit("nixbox: this computer is not set up for it; set programs.nixbox.flake in your NixOS configuration")
    if args.run in (command_system, command_github) and not SETTINGS.system:
        sys.exit("nixbox: system updates are off; see programs.nixbox.system")
    sources.register(engine.repo_path())
    try:
        args.run(args)
    except SourceError as error:
        sys.exit(f"nixbox: {error}")
