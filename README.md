# App Updates

**Update one app on NixOS without updating everything else.**

A window and a command-line tool for people who keep their system in a flake. It
updates apps that are pinned to their own release, adds new ones from a GitHub
link, installs whole system updates, and cleans up after them. It edits your
configuration for you, and only after the result is built and installed.

![The Apps page, listing apps with their installed and newest versions](docs/window.png)

```console
$ app-updates check
Available
claude     2.1.0 -> 2.1.4  (61.2 MB)

Development
hyperfine  1.20.0  up to date

$ app-updates update claude
```

## What it does

| Page | |
| --- | --- |
| **Apps** | Shows newer releases with their notes, and the other apps by category. Updates several at once; downloads can be paused, limited, and survive a lost connection or a restart. |
| **System** | Installs the newest commit of your configuration, merges your uncommitted edits, and prefers a version your CI has already built. |
| **Security** | Lists known flaws in what you have installed: those used in attacks, and critical ones. |
| **Sizes** | Shows what every app and its dependencies take, and removes apps. |
| **Generations** | Shows what changed between system versions and deletes old ones. |
| **Clean Up** | Frees unused packages, old versions and developer caches. |

**Add from GitHub** (`+`) takes a project link, finds the Linux release, and has
Claude Code or Codex write the Nix package. The history lists every change, and
each one can be undone.

## How it stays safe

- **Your configuration changes last.** Everything is prepared in a copy. You see
  what will change and confirm it; your checkout is edited only once the new
  system is installed. Cancelling before that leaves nothing behind.
- **One change is one change.** Before an app is added or removed, Nix lists
  every installed package before and after. If anything else differs, it stops.
- **Uncommitted edits survive.** They are merged, or the update stops and names
  the files that conflict.
- **AI only writes text.** The assistant gets no tools. Its package may not
  download, import or read files, is checked, built in Nix's build sandbox, and
  shown to you before it is installed.
- **Windowed apps get a sandbox.** An added app gets only the permissions you
  saw. Terminal programs run without one, and so does an app you choose to add
  that way. You are told each time.

## Install

You need a **flake-based NixOS** on `x86_64-linux`, in a **Git checkout** you can
write to, and a **polkit agent** for the password prompt. GNOME, KDE and
the like bring one; a bare window manager may not.

**1. Add the module to `flake.nix`:**

```nix
{
  inputs.app-updates = {
    url = "github:abdulrahman1s/app-updates";
    inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs = { nixpkgs, app-updates, ... }: {
    nixosConfigurations.my-pc = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [ app-updates.nixosModules.default ./configuration.nix ];
    };
  };
}
```

**2. Turn it on:**

```nix
programs.app-updates = {
  enable = true;
  flake = "/home/alice/nixos"; # your checkout, which it edits
  source = ./.;                # the same folder, for Nix to read
};
```

`source` has to be the root of the flake, so write `./.` in a file that is there,
or `../.` one folder down.

**3. Create the versions file** and let Git know it, or the flake cannot see it:

```console
$ mkdir app-updates && echo '{}' > app-updates/versions.json
$ git add app-updates/versions.json
```

Rebuild, then open **App Updates** or run `app-updates`.

> [!NOTE]
> The entry in `nixosConfigurations` is expected to be called like your host. If
> it is not, set `programs.app-updates.configuration`.

## Pin an app

An app that updates on its own needs three things: a pin, a package that reads
it, and a definition that says where releases are. For
[hyperfine](https://github.com/sharkdp/hyperfine):

**The pin**, in `app-updates/versions.json`. App Updates keeps it current:

```json
{
  "hyperfine": {
    "version": "1.19.0",
    "hash": "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
  }
}
```

Get the first hash with `nix store prefetch-file <url>`.

**The package**, which must read the version and the hash from there:

```nix
{ lib, stdenv, fetchurl }:
let pin = (lib.importJSON ./app-updates/versions.json).hyperfine;
in stdenv.mkDerivation {
  pname = "hyperfine";
  inherit (pin) version;
  src = fetchurl {
    url = "https://github.com/sharkdp/hyperfine/releases/download/v${pin.version}/hyperfine-v${pin.version}-x86_64-unknown-linux-musl.tar.gz";
    inherit (pin) hash;
  };
  installPhase = "install -Dm755 hyperfine -t $out/bin";
}
```

**The definition:**

```nix
programs.app-updates.apps = [
  {
    id = "hyperfine"; # its key in versions.json
    name = "Hyperfine";
    summary = "Command-line benchmarks";
    category = "Development";
    repo = "sharkdp/hyperfine";
    asset = "hyperfine-v{v}-x86_64-unknown-linux-musl.tar.gz"; # {v} is the version
  }
];
```

Install the package as usual, for example in `environment.systemPackages`.

<details>
<summary><b>All fields of an app</b></summary>

| Field | Default | |
| --- | --- | --- |
| `id` | | Key in the versions file |
| `name`, `summary` | | Shown to you |
| `category` | `"Other"` | The heading it is listed under: `"AI"`, `"Development"`, `"Internet"`, `"Media"`, `"Games"`, `"System"` or `"Other"` |
| `type` | `"github"` | Where new versions come from, see [below](#where-new-versions-come-from) |
| `repo` | | `owner/name` on GitHub. Optional for `npm`, where it is used for release notes |
| `asset` | | Name of the release file, for `github` and `page` |
| `follow` | `"releases"` | For `source`: `"commits"` takes every commit as a new version |
| `extension` | | For `vscode`: the extension, as `publisher.name` |
| `page` | | For `page`: the address, with a slash at the end |
| `tag` | `"v{v}"` | Name of the release tag |
| `listTags` | `false` | Pick the newest of all tags, for a repository that releases several products |
| `pattern` | numbers and dots | Regular expression for versions, for example `4\\.\\d+\\.\\d+` to stay on 4.x |
| `allNotes` | `true` | Notes of every release since yours, not only the newest |
| `extraFiles` | | More files of the source to pin: `{ iconHash = "assets/icon.png"; }` |
| `package` | `id` | The package's `pname`, when it differs |
| `icon`, `aliases` | | Icon theme name; other names on the command line |
| `pins` | `"shared"` | `"shared"` or `"local"`, see [Two versions files](#two-versions-files) |
| `hidden` | `false` | Pinned, but not installed here |

</details>

### Where new versions come from

| `type` | New versions | The pin holds |
| --- | --- | --- |
| `github` | A file of a GitHub release | `version`, `hash` |
| `source` | The source code of a GitHub release or, with `follow = "commits"`, of the newest commit | `version`, `hash`, and `rev` for a commit. The hash is the one of `fetchFromGitHub` |
| `npm` | The npm package called like the `id` | `version`, `hash` |
| `vscode` | An extension of the Visual Studio Marketplace | `version`, `hash` |
| `page` | A file that a web page links to, such as a Python package index | `version`, `hash` |
| `claude-code` | Claude Code, from Anthropic's server | `version`, and a hexadecimal `sha256` |
| `chatgpt` | The ChatGPT desktop app | `version`, `hash` |

## Add apps from GitHub

```console
$ app-updates add https://github.com/sharkdp/hyperfine
```

This needs [Claude Code](https://claude.com/claude-code) or
[Codex](https://github.com/openai/codex), installed and signed in. The app lands
in `added-apps/<id>/` in your configuration, as files you can read and edit.

Terminal programs work right away. An app with a window needs a sandbox, or your
word that it may do without.

### With a sandbox

Say once how to make one. The function gets the app and its permissions, and returns a package with
`bin/<id>`:

```nix
programs.app-updates.addedApps.sandbox =
  { id, package, command, name, presets, folders, configDir, dataDirs }:
  mySandbox {
    inherit package;
    # run ${package}/bin/${command}, and allow only what is listed
  };
```

| Argument | |
| --- | --- |
| `presets` | What it may use: `wayland`, `x11`, `gpu`, `audio`, `network`, `portals`, `notifications`, `systray`, `mpris`, `webcam`, `controller`, `bluetooth`, `usb` |
| `folders` | Your folders it may use, such as `Downloads` |
| `configDir` | Its folder in `~/.config`, or `null` |
| `dataDirs` | Its other folders, relative to the home folder |

[NixPak](https://github.com/nixpak/nixpak) is a good base. For a complete example
see [`sandboxed-apps/nixpak`](https://github.com/abdulrahman1s/nix-config/tree/master/sandboxed-apps/nixpak).

> [!IMPORTANT]
> The function is what enforces the permissions the window shows. Anything it
> allows beyond them, an added app gets without you being told.

### Without a sandbox

For an app that has to reach all your files, or when you have no sandbox to
offer. It then runs like any other installed program:

```console
$ app-updates add --no-sandbox https://github.com/owner/project
```

In the window, turn off **Sandbox**. For an app you already have, write
`"sandbox": false` in its `app.json`.

### Use the packages elsewhere

Every added app is also in `pkgs.addedApps`, for services, wrappers and other
packages:

```nix
{ pkgs, ... }: {
  systemd.user.services.my-tool.serviceConfig.ExecStart =
    "${pkgs.addedApps.my-tool}/bin/my-tool serve";
}
```

This is the package itself, never the sandboxed version. That one is
`config.system.build.addedApps.<id>.installed`. The apps are installed already,
so there is no need to list them in `environment.systemPackages`.

### Move your own packages in

Put a package you wrote in `added-apps/<id>/`, and it updates like the others.
Let Git know the new files.

`package.nix` is a function for `callPackage` that also takes `src`, the
release file, and `version`. Its `pname` must be the folder's name:

```nix
{ stdenv, src, version }:
stdenv.mkDerivation {
  pname = "hyperfine";
  inherit src version;
  installPhase = "install -Dm755 hyperfine -t $out/bin";
}
```

`app.json` says where releases are and how the app is installed:

```json
{
  "name": "Hyperfine",
  "summary": "Command-line benchmarks",
  "category": "Development",
  "kind": "cli",
  "command": "hyperfine",
  "icon": "",
  "repo": "sharkdp/hyperfine",
  "asset": "hyperfine-v{v}-x86_64-unknown-linux-musl.tar.gz",
  "tag": "v{v}",
  "presets": [],
  "folders": [],
  "configDir": "",
  "dataDirs": []
}
```

The pin goes in the versions file, as in [Pin an app](#pin-an-app). Remove the
app from `programs.app-updates.apps` if it was there.

| Optional field | Default | |
| --- | --- | --- |
| `sandbox` | `true` | `false` runs an app with a window without a sandbox |
| `category` | `"Other"` | As for [pinned apps](#pin-an-app) |
| `type` | `"github"` | [Where new versions come from](#where-new-versions-come-from), all but `chatgpt` |
| `extraFiles` | | More files of the source: with `{ "logo": "assets/logo.png" }`, `package.nix` also takes `extraFiles` and uses `extraFiles.logo`. The pin holds the hash as `logo` |
| `follow`, `extension`, `page`, `tag`, `pattern`, `listTags`, `allNotes`, `aliases` | | As for [pinned apps](#pin-an-app) |
| `install` | `true` | `false` when your configuration installs it in its own way, from `pkgs.addedApps`. It is updated all the same |
| `kernelModule` | `false` | `true` for a kernel module: its update waits for a restart |

Leave `command` empty for a theme or a library. `package.nix` can also take
`pin`, the whole pin.

A program built from source updates by itself only if nothing else has to be
hashed by hand. Read its dependencies from its own lock file:

```nix
{ rustPlatform, src, version }:
rustPlatform.buildRustPackage {
  pname = "my-tool";
  inherit src version;
  cargoLock.lockFile = "${src}/Cargo.lock";
}
```

For npm projects, `importNpmLock { npmRoot = src; }` does the same.

A folder with only a `package.nix` is a package of your own, such as a script. It is in `pkgs.addedApps` too, but is neither
installed nor updated.

## System updates

Off by default. Turn them on when your configuration is on GitHub and changes
there, for example because a workflow updates `flake.lock` every night:

```nix
programs.app-updates.system = {
  enable = true;
  branch = "main"; # the checkout must be on it
};
```

The repository must be public, because no login is used. Apps with their own
Update button keep their version.

<details>
<summary><b>With a binary cache that CI fills</b></summary>

App Updates can prefer the newest commit that needs no compiling. After CI has
uploaded everything, let it store the SHA-256 of the `flake.lock` it built in the
cache, as a plain text file:

```nix
programs.app-updates.system = {
  cache = "https://cache.example.org"; # exactly as in nix.settings.substituters
  cacheDigest = "ci/flake-lock-hash";  # the text file's place in it
  cacheWorkflow = "build-cache.yml";   # shows whether a build is running
  updateWorkflow = "update.yml";       # reports nightly updates that failed
};
```

If a background job of yours downloads updates ahead of time, point `prefetched`
at a folder with a file `rev` holding the commit, and `prefetchedSystem` at a link
to the system it built.

</details>

## More setups

### Two versions files

Pins that a nightly job refreshes for everybody, and pins that belong to one
computer, can be kept apart:

```nix
programs.app-updates = {
  sharedPins = "packages/versions.json"; # the job's; apps are here by default
  pins = "app-updates/versions.json";    # yours; `pins = "local"` and added apps
  apps = lib.importJSON ./packages/apps.json;
};
```

The job needs neither a window nor a system, only the list of apps as JSON:

```console
$ nix run github:abdulrahman1s/app-updates#pin -- packages/apps.json packages/versions.json
```

### A home folder that is emptied at boot

Keep `~/.local/state/app-updates`, which holds the history and unfinished
downloads, and the folders of added apps:

```nix
environment.persistence."/persist".users.alice.directories =
  [ ".local/state/app-updates" ]
  ++ config.programs.app-updates.addedApps.dataDirectories;

# Deleting an app's settings then deletes the kept copy too.
programs.app-updates.persistRoot = "/persist";
```

## Commands

| Command | |
| --- | --- |
| `app-updates` | Open the window |
| `app-updates check` | List apps and newer versions |
| `app-updates update <app>…` or `--all` | Update apps |
| `app-updates notes <app>` | What changed since your version |
| `app-updates add <link>` | Add an app from GitHub; `--no-sandbox` lets it run without one |
| `app-updates fix <app> "<problem>"` | Have an added app repaired |
| `app-updates remove <app>` | Take an app out of your configuration |
| `app-updates system` | Install the system update |
| `app-updates github` | Show new commits and what CI built |
| `app-updates history`, `undo <number>` | List changes, take one back |

`--limit 2M` limits the download speed, `--cores 8` the build, `-y` skips the
question. `app-updates <command> --help` lists the rest.

## Good to know

- **Free space:** an update starts only with 35 GB free on `/nix`, and a build
  stops at 20 GB, so that a full disk never leaves you with half a system.
- **Removing apps:** a simple list entry is removed directly. Anything else is
  worked out by Claude Code or Codex, and has to pass the same check.
- **What leaves your computer:** requests to GitHub, npm, the Visual Studio
  Marketplace, pages you name, your binary caches and
  the US vulnerability database. An assistant gets the release's file list and
  README when you add an app, and the Nix files that mention an app when you
  remove one it has to work out.

## Development

```console
$ nix flake check     # unit tests, and the module in a small system
$ nix build
```

| Path | |
| --- | --- |
| `app_updates/` | The program. `engine.py` updates apps, `system.py` the system; `*_page.py` and `*_dialog.py` are the window |
| `nix/module.nix`, `nix/added-apps.nix` | The NixOS module |
| `nix/check.nix`, `nix/example/` | Its check |
| `tests/` | Unit tests |

To try changes against your own configuration without installing them, use
`app-updates check`, which changes nothing:

```console
$ nix run . -- check
```

## License

[MIT](LICENSE)
