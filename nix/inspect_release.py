"""Describe a release file for whoever packages it. Runs inside a Nix build
(added-apps.nix), so the untrusted file is unpacked far from the user.
"""

import os
import re
import shutil
import subprocess
import sys
import tarfile
import zipfile
from pathlib import Path

MAX_FILES, MAX_BINARIES = 220, 12


def run(*command, **options):
    return subprocess.run(command, capture_output=True, text=True, errors="replace", **options).stdout


def unpack(source, target):
    """How the file was unpacked, or None for a bare program."""
    if os.path.isdir(source):
        shutil.copytree(source, target, symlinks=True, dirs_exist_ok=True)
        return "source code"
    with open(source, "rb") as file:
        magic = file.read(12)
    if magic.startswith(b"!<arch>"):
        subprocess.run(["dpkg-deb", "--fsys-tarfile", source], stdout=open("data.tar", "wb"), check=True)
        subprocess.run(["tar", "--no-same-owner", "--no-same-permissions", "-xf", "data.tar", "-C", target], check=True)
        return "Debian package"
    if magic[:4] == b"\x7fELF" and magic[8:11] == b"AI\x02":
        # The file system starts where the runtime's section table ends.
        header = run("readelf", "-hW", source)
        start, size, count = (int(re.search(rf"{name}:\s+(\d+)", header)[1]) for name in
                              ("Start of section headers", "Size of section headers", "Number of section headers"))
        subprocess.run(["unsquashfs", "-q", "-no-progress", "-no-xattrs", "-o", str(start + size * count), "-d", f"{target}/squashfs-root", source],
                       check=False, stdout=subprocess.DEVNULL)
        return "AppImage"
    if zipfile.is_zipfile(source):
        subprocess.run(["unzip", "-q", source, "-d", target], check=True)
        return "zip archive"
    if magic.startswith(b"\x28\xb5\x2f\xfd"):
        subprocess.run(["zstd", "-dq", source, "-o", "plain"], check=True)
        source = "plain"
    if tarfile.is_tarfile(source):
        subprocess.run(["tar", "--no-same-owner", "-xf", source, "-C", target], check=True)
        return "tar archive"
    return None


def describe_elf(path, root):
    dynamic = run("readelf", "-dW", path)
    print(f"\n[{path.relative_to(root)}]")
    interpreter = re.search(r"interpreter: ([^\]]+)", run("readelf", "-lW", path))
    print("interpreter:", interpreter[1] if interpreter else "none (static, or a library)")
    print("needs:", " ".join(re.findall(r"\(NEEDED\).*?\[([^\]]+)\]", dynamic)) or "nothing")
    if path.stat().st_size < 400_000_000:
        named = sorted(set(re.findall(r"\blib[A-Za-z0-9_+.-]+\.so(?:\.\d+)*\b", run("strings", "-n", "8", path))))
        print("library names in its text, possibly loaded while running:", " ".join(named[:60]) or "none")


def main(source):
    root = Path("unpacked")
    root.mkdir()
    kind = unpack(source, root)
    print("kind:", kind or f"a single file: {run('file', '-bL', source).strip()}")
    files = [Path(folder) / name for folder, _, names in os.walk(root) for name in names]
    if not kind:
        files, root = [Path(source)], Path(source).parent
    files.sort(key=lambda path: (len(path.parts), str(path)))
    print(f"\n## Files ({len(files)} in all)")
    for path in files[:MAX_FILES]:
        about = f"-> {os.readlink(path)}" if path.is_symlink() else str(path.stat().st_size)
        print(f"{path.relative_to(root)}  {about}")

    def head(path):
        if path.is_symlink() or not path.is_file():
            return b""
        with open(path, "rb") as file:
            return file.read(4)

    elves = [path for path in files if head(path) == b"\x7fELF"]
    programs = [path for path in elves if ".so" not in path.name]
    print(f"\n## Programs ({len(programs)}), and what they need")
    for path in sorted(programs, key=lambda path: -path.stat().st_size)[:MAX_BINARIES]:
        describe_elf(path, root)
    needed = {name for path in elves[:300] for name in re.findall(r"\(NEEDED\).*?\[([^\]]+)\]", run("readelf", "-dW", path))}
    shipped = {path.name for path in files}
    print("\n## Libraries needed by anything here and not included\n" + (" ".join(sorted(needed - shipped)) or "none"))
    for path in [path for path in files if path.suffix == ".desktop"][:4]:
        print(f"\n## {path.relative_to(root)}\n{path.read_text(errors='replace')[:2000]}")
    scripts = [path for path in files if head(path)[:2] == b"#!" and path.stat().st_size < 20_000]
    for path in scripts[:4]:
        print(f"\n## Script {path.relative_to(root)}\n{path.read_text(errors='replace')[:1500]}")


main(sys.argv[1])
