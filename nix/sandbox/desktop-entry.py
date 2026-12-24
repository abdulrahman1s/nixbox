"""Rewrite an upstream desktop entry so that every way of starting the
application goes through its sandbox launcher.

Every Exec line keeps its arguments and field codes; only the program is
replaced. That covers Desktop Actions too ("New Private Window" and the like),
which would otherwise start the unsandboxed binary. TryExec and
DBusActivatable are dropped: both let a desktop start or probe the application
without going through Exec.
"""

import argparse
import os
import re
import sys

MAIN_GROUP = "Desktop Entry"
ACTION_PREFIX = "Desktop Action "
DROPPED_KEYS = {"TryExec", "DBusActivatable"}
# desktop-file-validate rejects anything else in an action group; some
# upstream files carry e.g. StartupWMClass there.
ACTION_KEY = re.compile(r"^(Name|GenericName|Comment|Icon|Exec|X-)")
PROGRAM = re.compile(r'^\s*("(?:[^"\\]|\\.)*"|\S+)(.*)$')


def split_exec(value, source):
    match = PROGRAM.match(value)
    if match is None:
        sys.exit(f"{source}: cannot parse Exec={value!r}")
    return match.group(1).strip('"'), match.group(2)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("source")
    parser.add_argument("output")
    parser.add_argument("--exec", dest="launcher", required=True)
    parser.add_argument("--name")
    parser.add_argument("--wm-class")
    parser.add_argument("--icon")
    args = parser.parse_args()

    # Keys forced in the main group; the rest of the file is kept.
    forced = {"StartupNotify": "true"}
    if args.name:
        forced["Name"] = args.name
    if args.wm_class:
        forced["StartupWMClass"] = args.wm_class
    if args.icon:
        forced["Icon"] = args.icon

    out = []
    group = None
    main_program = None
    pending = dict(forced)

    def close_main_group():
        # Add the forced keys the file did not have, ahead of the blank
        # lines that separate this group from the next.
        trailing = []
        while out and not out[-1].strip():
            trailing.append(out.pop())
        out.extend(f"{key}={value}" for key, value in pending.items())
        out.extend(reversed(trailing))
        pending.clear()

    with open(args.source, encoding="utf-8") as handle:
        lines = handle.read().splitlines()

    for line in lines:
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            if group == MAIN_GROUP:
                close_main_group()
            group = stripped[1:-1]
            out.append(line)
            continue
        if group is None or not stripped or stripped.startswith("#") or "=" not in line:
            out.append(line)
            continue

        key, value = line.split("=", 1)
        key = key.strip()
        if key in DROPPED_KEYS:
            continue

        if group == MAIN_GROUP:
            if key == "Exec":
                main_program, rest = split_exec(value, args.source)
                out.append(f"Exec={args.launcher}{rest}")
            elif key in forced:
                out.append(f"{key}={forced[key]}")
                pending.pop(key, None)
            else:
                out.append(line)
        elif group.startswith(ACTION_PREFIX):
            if not ACTION_KEY.match(key):
                continue
            if key == "Exec":
                program, rest = split_exec(value, args.source)
                if main_program is None or os.path.basename(program) != os.path.basename(main_program):
                    sys.exit(
                        f"{args.source}: [{group}] runs {program!r}, not the "
                        f"sandboxed program {main_program!r}; it cannot be "
                        "pointed at the sandbox launcher"
                    )
                out.append(f"Exec={args.launcher}{rest}")
            else:
                out.append(line)
        else:
            out.append(line)

    if group == MAIN_GROUP:
        close_main_group()
    if main_program is None:
        sys.exit(f"{args.source}: no Exec in [{MAIN_GROUP}]")

    with open(args.output, "w", encoding="utf-8") as handle:
        handle.write("\n".join(out) + "\n")


if __name__ == "__main__":
    main()
