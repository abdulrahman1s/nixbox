# Nixbox

**An app store for your own NixOS configuration.**

Search nixpkgs, install with a click, and decide for every app what it may use:
the camera, the internet, your folders. Nixbox writes all of it into your flake,
so your computer stays described by files you can read, commit and undo.

![The Discover page, with apps to install by category](docs/window.png)

```console
$ nixbox search video editor
$ nixbox add shotcut
$ nixbox permissions shotcut --allow Videos --deny network
```

## What it does

| Page | |
| --- | --- |
| **Discover** | Finds apps among everything nixpkgs has, on your computer, without evaluating anything. Paste a GitHub link for an app that is not there. |
| **Apps** | Lists your apps by category. Each has a page with its version, source and permissions. Those with releases of their own update one by one, with release notes and downloads that survive a lost connection. |
| **Permissions** | Shows which apps may use what, and which run without a sandbox. |
| **Activity** | Keeps a history of screen time, processor, memory, internet and disk use, and of when apps used the camera, microphone or screen. Off until you [turn it on](#activity-history). |
| **Maintenance** | Installs system updates, lists known security flaws, shows what takes space, and deletes old generations and caches. |

The history lists every change, and each one can be undone.

## How it stays safe

- **Your configuration changes last.** Everything is prepared in a copy. You see
  what will change and confirm it; your checkout is edited only once the new
  system is installed. Cancelling before that leaves nothing behind.
- **One change is one change.** Before an app is added or removed, Nix lists
  every installed package before and after. If anything else differs, it stops.
- **Uncommitted edits survive.** They are merged, or the update stops and names
  the files that conflict.
- **AI only writes text.** Installing a terminal program from nixpkgs needs none.
  For the rest, the assistant gets no tools. Its package may not
  download, import or read files, is checked, built in Nix's build sandbox, and
  shown to you before it is installed.
- **Windowed apps get a sandbox.** An added app gets only the permissions you
  saw, and you change them with switches. Terminal programs run without one, and so
  does an app you choose to add that way. You are told each time.

## Install

You need a **flake-based NixOS** on `x86_64-linux` or `aarch64-linux`, in a **Git checkout** you can
write to, and a **polkit agent** for the password prompt. GNOME, KDE and
the like bring one; a bare window manager may not.

**1. Add the module to `flake.nix`:**

```nix
{
  inputs.nixbox = {
    url = "github:abdulrahman1s/nixbox";
    inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs = { nixpkgs, nixbox, ... }: {
    nixosConfigurations.my-pc = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux"; # or "aarch64-linux"
      modules = [ nixbox.nixosModules.default ./configuration.nix ];
    };
  };
}
```

**2. Turn it on:**

```nix
programs.nixbox = {
  enable = true;
  flake = "/home/alice/nixos"; # your checkout, which it edits
  source = ./.;                # the same folder, for Nix to read
};
```

`source` has to be the root of the flake, so write `./.` in a file that is there,
or `../.` one folder down.

**3. Create the versions file** and let Git know it, or the flake cannot see it:

```console
$ mkdir nixbox && echo '{}' > nixbox/versions.json
$ git add nixbox/versions.json
```

Rebuild, then open **Nixbox** or run `nixbox`.

> [!NOTE]
> The entry in `nixosConfigurations` is expected to be called like your host. If
> it is not, set `programs.nixbox.configuration`.

## Install apps from nixpkgs

In the window, search on **Discover** and press Install. In a terminal:

```console
$ nixbox search markdown editor
$ nixbox add apostrophe
```

This writes one small file, `added-apps/<id>/app.json`, and installs the result.
New versions come with your system updates.

An app with a window runs in [a sandbox](#the-sandbox), unless you add it with
`--no-sandbox`. With [Claude Code](https://claude.com/claude-code)
or [Codex](https://github.com/openai/codex) installed, the assistant proposes the
permissions the app needs and corrects them if it does not start. Otherwise the
app gets the usual ones. You see them before anything is installed.

## Permissions

An app's page has a switch for each permission. In a terminal:

```console
$ nixbox permissions                                  # who may use what
$ nixbox permissions gimp --allow webcam --deny network
```

**Suggest…** asks Claude Code or Codex what the app needs. It marks the switches it
would change and says why; `nixbox permissions gimp --suggest` does the same in a
terminal. Nothing changes until you save, and an assistant can never suggest
giving an app your saved passwords or another of the permissions that
[only you can give](#the-sandbox).

A change is built and tried on a hidden screen first, then installed. Restart
the app to apply it.

## The sandbox

Apps with windows run in a sandbox built on [NixPak](https://github.com/nixpak/nixpak)
and bubblewrap. It works without any setup: an app sees its own folders and what
you allow, and nothing else of your home folder, your devices or your screen.
On compositors that can tell sandboxed apps apart (KDE Plasma, Sway, Hyprland,
niri, COSMIC), it also cannot capture the screen or read the clipboard in the
background. GNOME offers that to no app at all.

Nixbox takes the user from your configuration. With several people on one
computer, name the one who uses the apps: `programs.nixbox.user = "alice";`

Besides the usual permissions there are some that only you can give, never an
assistant: `host-network`, `discovery`, `secrets`, `accounts`, `u2f` and `kvm`.
[presets.nix](nix/sandbox/presets.nix) says what each permission really opens.

<details>
<summary><b>When an app needs more than its permissions</b></summary>

Put a `sandbox.nix` beside its `app.json`. It is joined with what the window
shows, and Nixbox neither shows nor edits it:

```nix
{ pkgs, package, config, lib, presets, folders, id }:
{
  pathBinding = "file";                     # files named on the command line
  homeBinds.ro = [ "/Projects" ];           # below the home folder
  extraPackages = [ pkgs.ffmpeg ];          # programs it may call
  persist.directories = [ "/.my-app" ];     # data to keep, see below
}
```

[default.nix](nix/sandbox/default.nix) describes every argument. One of them,
`separateUser`, runs an app such as a browser as a system user of its own, so that
none of your other programs can read its data.

</details>

<details>
<summary><b>Your own sandbox instead</b></summary>

Name a function that gets the app and its permissions, and returns a package with
`bin/<id>`:

```nix
programs.nixbox.addedApps.sandbox =
  { id, package, command, name, presets, folders, configDir, dataDirs, ... }:
  mySandbox {
    inherit package;
    # run ${package}/bin/${command}, and allow only what is listed
  };
```

| Argument | |
| --- | --- |
| `presets` | What it may use: `wayland`, `x11`, `gpu`, `audio` (playing only), `microphone`, `network`, `portals`, `notifications`, `systray`, `mpris`, `webcam`, `controller`, `bluetooth`, `usb`, and those of `addedApps.permissions` |
| `folders` | Your folders it may use, such as `Downloads` |
| `configDir` | Its folder in `~/.config`, or `null` |
| `dataDirs` | Its other folders, relative to the home folder |
| `desktopFile` | Only when the package has several desktop entries: which one to show |

Permissions of your own get a switch too, once you describe them:
`addedApps.permissions.vpn = "the company network";`

The function is what enforces the permissions the window shows. Anything it
allows beyond them, an app gets without you being told. Before you agree to an
app, Nixbox starts it once on a hidden screen; `passthru.nixboxTrial = false` on
the package prevents that.

To have no sandbox at all, set `programs.nixbox.sandbox.enable = false`. Apps with
windows are then installed only when you say `--no-sandbox`.

</details>

## Pin an app

An app that updates on its own needs three things: a pin, a package that reads
it, and a definition that says where releases are. For
[hyperfine](https://github.com/sharkdp/hyperfine):

**The pin**, in `nixbox/versions.json`. Nixbox keeps it current:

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
let pin = (lib.importJSON ./nixbox/versions.json).hyperfine;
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
programs.nixbox.apps = [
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
| `category` | `"Other"` | The heading it is listed under: `"AI"`, `"Development"`, `"Internet"`, `"Media"`, `"Office"`, `"Games"`, `"System"`, `"Terminal"` or `"Other"` |
| `type` | `"github"` | Where new versions come from, see [below](#where-new-versions-come-from) |
| `repo` | | `owner/name` on GitHub. Optional for `npm`, where it is used for release notes |
| `asset` | | Name of the release file, for `github` and `page` |
| `assets` | | Names of the files for other systems than `x86_64-linux`, for `github`: `{ aarch64-linux = "…"; }`. [Their hashes](#move-your-own-packages-in) are in the pin's `hashes` |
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
| `nixpkgs` | Whatever your nixpkgs has. Only for [apps in a folder](#move-your-own-packages-in) | nothing |

## Add apps from GitHub

```console
$ nixbox add https://github.com/sharkdp/hyperfine
```

This needs [Claude Code](https://claude.com/claude-code) or
[Codex](https://github.com/openai/codex), installed and signed in. The app lands
in `added-apps/<id>/` in your configuration, as files you can read and edit.

The assistant writes the package. An app with a window runs in
[a sandbox](#the-sandbox).

### Without a sandbox

For an app that has to reach all your files. It then runs like any other installed program:

```console
$ nixbox add --no-sandbox https://github.com/owner/project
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
app from `programs.nixbox.apps` if it was there.

| Optional field | Default | |
| --- | --- | --- |
| `sandbox` | `true` | `false` runs an app with a window without a sandbox |
| `category` | `"Other"` | As for [pinned apps](#pin-an-app) |
| `type` | `"github"` | [Where new versions come from](#where-new-versions-come-from), all but `chatgpt` |
| `extraFiles` | | More files of the source: with `{ "logo": "assets/logo.png" }`, `package.nix` also takes `extraFiles` and uses `extraFiles.logo`. The pin holds the hash as `logo` |
| `follow`, `extension`, `page`, `tag`, `pattern`, `listTags`, `allNotes`, `aliases` | | As for [pinned apps](#pin-an-app) |
| `desktopFile` | | The entry to show, for a package with several |
| `install` | `true` | `false` when your configuration installs it in its own way, from `pkgs.addedApps`. It is updated all the same |
| `kernelModule` | `false` | `true` for a kernel module: its update waits for a restart |

**Other processors.** `asset` is the file for `x86_64-linux`. Add those for other
systems in `assets`:

```json
"asset": "hyperfine-v{v}-x86_64-unknown-linux-musl.tar.gz",
"assets": { "aarch64-linux": "hyperfine-v{v}-aarch64-unknown-linux-gnu.tar.gz" }
```

Every update pins all of them, so computers of both kinds can share one
configuration. The pin holds their hashes as `"hashes": { "aarch64-linux": "sha256-…" }`.
List the systems in the package's `meta.platforms` too: an app is left out on a
computer it has no release for. Name the apps that one of your computers should not
have in its `programs.nixbox.addedApps.exclude`.

An app from nixpkgs has `"type": "nixpkgs"`, and `"attribute"` when the package is
not called like the folder. It needs no pin. A `package.nix` is only for changes
to the package, such as `{ mpv }: mpv.override { … }`.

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
programs.nixbox.system = {
  enable = true;
  branch = "main"; # the checkout must be on it
};
```

The repository must be public, because no login is used. Apps with their own
Update button keep their version.

<details>
<summary><b>With a binary cache that CI fills</b></summary>

Nixbox can prefer the newest commit that needs no compiling. After CI has
uploaded everything, let it store the SHA-256 of the `flake.lock` it built in the
cache, as a plain text file:

```nix
programs.nixbox.system = {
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

## Activity history

Off by default. Nixbox can record what your apps use, on the **Activity** page and in
a terminal:

```nix
programs.nixbox.activity = {
  enable = true;
  keepDays = 30; # 90 by default
};
```

```console
$ nixbox activity                 # all apps, the last 7 days
$ nixbox activity gimp --days 30  # one app, with more details
```

It records screen time, processor, memory, internet and disk use, and when an app
used the camera, the microphone or another device. It stays on this computer, and is
forgotten after `keepDays` days.

What it cannot see:

- **Internet use** is known only for apps in a sandbox.
- **Screen time** is recorded only on niri, Sway and Hyprland.
- **Short uses**, under about 15 seconds, can be missed.

## More setups

### Two versions files

Pins that a nightly job refreshes for everybody, and pins that belong to one
computer, can be kept apart:

```nix
programs.nixbox = {
  sharedPins = "packages/versions.json"; # the job's; apps are here by default
  pins = "nixbox/versions.json";    # yours; `pins = "local"` and added apps
  apps = lib.importJSON ./packages/apps.json;
};
```

The job needs neither a window nor a system, only the list of apps as JSON:

```console
$ nix run github:abdulrahman1s/nixbox#pin -- packages/apps.json packages/versions.json
```

### A home folder that is emptied at boot

With [impermanence](https://github.com/nix-community/impermanence), one line
keeps the history and the data of every app, including apps you install later:

```nix
programs.nixbox.impermanence.enable = true; # root = "/persist" by default
```

It is off by default, and nothing else depends on it. With another tool, keep
`~/.local/state/nixbox` and the folders in
`config.programs.nixbox.addedApps.dataDirectories` yourself, and set `persistRoot`
so that deleting an app's settings also deletes the kept copy.

## Commands

| Command | |
| --- | --- |
| `nixbox` | Open the window |
| `nixbox check` | List apps and newer versions |
| `nixbox update <app>…` or `--all` | Update apps |
| `nixbox notes <app>` | What changed since your version |
| `nixbox search <words>` | Look for an app in nixpkgs |
| `nixbox add <app>` | Install an app from nixpkgs or, given a link, from GitHub; `--no-sandbox` lets it run without one |
| `nixbox permissions [<app>]` | Show what apps may use; `--allow` and `--deny` change it, `--suggest` asks an assistant |
| `nixbox fix <app> "<problem>"` | Have an added app repaired |
| `nixbox remove <app>` | Take an app out of your configuration |
| `nixbox system` | Install the system update |
| `nixbox github` | Show new commits and what CI built |
| `nixbox activity [<app>]` | What apps used in the last `--days`, once the [history](#activity-history) is on |
| `nixbox history`, `undo <number>` | List changes, take one back |

`--limit 2M` limits the download speed, `--cores 8` the build, `-y` skips the
question. `nixbox <command> --help` lists the rest.

## Good to know

- **Free space:** an update starts only with 35 GB free on `/nix`, and a build
  stops at 20 GB, so that a full disk never leaves you with half a system.
- **Removing apps:** a simple list entry is removed directly. Anything else is
  worked out by Claude Code or Codex, and has to pass the same check.
- **What leaves your computer:** requests to GitHub, npm, the Visual Studio
  Marketplace, pages you name, your binary caches and the US vulnerability
  database. The list of packages comes from channels.nixos.org once a week; what
  you search for stays here. An assistant gets facts about the package, or the
  release's file list and README, when you add an app; its permissions and
  `sandbox.nix` when you want suggestions; and the Nix files that mention an app
  when you remove one it has to work out.

## Development

Nixbox is written in Rust. `nix develop` gives you the compiler, the libraries and
the tools:

```console
$ nix develop
$ make dev     # run it
$ make test
$ make lint    # rustfmt, clippy and the workflows
$ make check   # what CI runs: the package, the module in a small system, the sandbox
```

| Path | |
| --- | --- |
| `src/ui/`, `src/commands/` | The window, and the command line |
| `src/changes/` | Everything that changes your configuration: apps, permissions, the system, undo |
| `src/sources/` | Where new versions come from |
| `src/nix/` | Downloads, binary caches, generations, sizes and security |
| `src/recorder/`, `src/database/` | The activity history |
| `src/tools/` | Looking into a release, and trying an app on a hidden screen |
| `src/bin/` | The programs besides `nixbox`: `nixbox-pin`, `nixbox-record` and those of `src/tools/` |
| `nix/module.nix`, `nix/added-apps.nix`, `nix/sandbox.nix` | The NixOS module |
| `nix/sandbox/` | The sandbox, and its tests |
| `nix/check.nix`, `nix/example/` | The check of the module. `tests/module.json` is what it writes for the example |

Commits follow [Conventional Commits](https://www.conventionalcommits.org): on `main`,
a `fix:` or `feat:` becomes a release with its [changelog](CHANGELOG.md).

Each release has the files `nixbox-x86_64-linux.tar.zst` and
`nixbox-aarch64-linux.tar.zst`, binary caches with the built packages. The `README.txt` inside says how to use it.

To try changes against your own configuration without installing them, use
`nixbox check`, which changes nothing:

```console
$ nix run . -- check
```

## License

[MIT](LICENSE)
