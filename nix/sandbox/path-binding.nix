# Path-binding launcher: outermost wrapper that narrows the sandbox's
# per-launch binds to the host paths resolved from argv.
#
# Contract:
#   - Walks argv and collects EVERY arg that resolves to an existing
#     path (after file:// stripping and ~ expansion). Flag tokens like
#     `--foo` don't resolve and are passed through unchanged.
#   - In "dir" mode: each path's parent dir (for files) or the path
#     itself (for dirs) is rw-bound. Duplicate parents are deduplicated.
#     Refuses directories that would hand over far more than the argument
#     named: /, anything covering $HOME or $XDG_RUNTIME_DIR (the session's
#     sockets), /tmp itself, and /proc, /sys and /dev.
#     With no resolving argument the working directory is bound instead;
#     if that one is refused (an app launcher starts from $HOME) the app
#     starts without a bind rather than not at all.
#   - In "file" mode: each FILE is rw-bound individually; the parent
#     dir stays hidden. Refuses dir args outright. With no resolving
#     candidate nothing is bound and cwd lands at /.
#   - At most `maxPathSlots` paths bind per launch; overflow errors
#     out with a hint to pass a containing dir.
#   - Each candidate is exported as SANDBOX_PATH_<i> for sloth.envOr
#     to consume at bwrap spawn. Unused slots resolve to `unusedSlotPath`,
#     which does not exist, so bwrap's -try bind skips them.
#   - Tolerates RFC 8089 file:// variants: file:///path,
#     file://localhost/path, file:/path. Other-host forms
#     (file://host/path) are skipped (treated as unresolvable).
#   - Percent-decoding is pure bash and preserves literal `%` in
#     filenames when the URL is malformed.
#
# Exposed at this level so it can be unit-tested with a stub `innerEntry`,
# since `mkSandboxed` doesn't otherwise let you swap out what bwrap exec's.
# See `test-pathbinding.nix` for the test harness.
{ pkgs }:

let
  # Max distinct paths a single launch can bind. nixpak's bind list is
  # baked at eval time, so we declare a fixed array of slots and the
  # launcher exports as many SANDBOX_PATH_<n> env vars as it has candidates.
  # 16 is plenty for realistic multi-file UIs (mpv playlists, file
  # managers); apps that exceed it get told to pass a containing directory.
  maxPathSlots = 16;

  # Source of a slot the launcher left unset. Nothing can create it: / is
  # not writable by the user.
  unusedSlotPath = "/.sandbox-unused-path-slot";

  mkPathBindingLauncher = { name, pathBinding, innerEntry }:
    assert pkgs.lib.assertMsg
      (pathBinding == "dir" || pathBinding == "file")
      "mkPathBindingLauncher (${name}): pathBinding must be \"dir\" or \"file\" (got: ${builtins.toJSON pathBinding})";
    pkgs.writeShellScript "${name}-path-binding" ''
      set -euo pipefail
      shopt -s inherit_errexit  # propagate command-substitution failures

      mode=${pathBinding}
      max_slots=${toString maxPathSlots}

      # Pure-bash percent decoder. `%XX` (XX = 2 hex digits) decodes to the
      # byte 0xXX; a stray `%` (not followed by 2 hex digits) is preserved
      # literally so a malformed file:// URL or a filename containing a
      # bare `%` doesn't trip printf's `\x` error onto stderr.
      url_decode() {
        local s=$1 out="" i=0 c hex
        while [ "$i" -lt "''${#s}" ]; do
          c=''${s:i:1}
          if [ "$c" = "%" ] && [ $((i + 3)) -le ''${#s} ]; then
            hex=''${s:i+1:2}
            case "$hex" in
              [0-9a-fA-F][0-9a-fA-F])
                printf -v c '\x'"$hex"
                out+=$c
                i=$((i + 3))
                continue
                ;;
            esac
          fi
          out+=$c
          i=$((i + 1))
        done
        printf '%s' "$out"
      }

      # Normalize a single arg: strip file:// scheme + percent-decode (links
      # only: in a plain path `%20` is part of the file's name), ~ expansion,
      # make absolute. Tolerates RFC 8089 variants:
      # file:///path, file://localhost/path, file:/path. Other-host
      # forms (file://host/path) are skipped. Sets `normalized` to the
      # resulting absolute path if it exists on disk, "" otherwise.
      normalize_path_arg() {
        local arg=$1 link=0
        case "$arg" in
          "file:"*) link=1 ;;
        esac
        case "$arg" in
          "file://localhost/"*) arg=/''${arg#file://localhost/} ;;
          "file:///"*)          arg=/''${arg#file:///} ;;
          "file://"*)           normalized=; return ;;  # other-host
          "file:/"*)            arg=/''${arg#file:/} ;;
          "file:"*)             normalized=; return ;;  # malformed
        esac
        if [ "$link" = 1 ] && [[ $arg == *%* ]]; then
          arg=$(url_decode "$arg")
        fi
        case "$arg" in
          "~")    arg=''${HOME:-/} ;;
          "~/"*)  arg=''${HOME:-/}/''${arg#"~/"} ;;
        esac
        case "$arg" in
          /*) ;;
          *)  arg=''${PWD:-/}/$arg ;;
        esac
        if [ -e "$arg" ]; then
          normalized=$arg
        elif [ -L "$arg" ]; then
          echo "${name}: skipping '$1' — broken symlink (dangling or looping)" >&2
          normalized=
        else
          normalized=
        fi
      }

      # Walk argv, collect every resolving path. Flag tokens like `--foo`
      # don't resolve and are skipped (passed through verbatim). Empty
      # args are skipped too — silently widening on an empty arg would
      # be surprising. Multi-path apps (mpv playlists, file managers
      # bulk-opening) get every path bound, deduplicated in dir mode.
      candidates=()       # bind targets (deduped)
      canon_args=()       # canonical paths for argv rewriting
      arg_indices=()      # original argv indices for rewriting
      idx=0
      for arg in "$@"; do
        if [ -n "$arg" ]; then
          normalize_path_arg "$arg"
          if [ -n "$normalized" ]; then
            if ! canon=$(${pkgs.coreutils}/bin/readlink -f -- "$normalized" 2>/dev/null); then
              echo "${name}: skipping '$arg' — couldn't canonicalize (symlink loop?)" >&2
              idx=$((idx + 1))
              continue
            fi
            if [ -d "$canon" ]; then
              if [ "$mode" = "file" ]; then
                echo "${name}: file mode rejects directory argument: $canon" >&2
                exit 1
              fi
              bind=$canon
            else
              if [ "$mode" = "file" ]; then
                bind=$canon
              else
                parent=''${canon%/*}
                bind=''${parent:-/}
              fi
            fi
            # Dedup (mostly meaningful in dir mode — siblings collapse
            # to one parent bind).
            already=0
            for c in "''${candidates[@]+"''${candidates[@]}"}"; do
              if [ "$c" = "$bind" ]; then already=1; break; fi
            done
            if [ "$already" = 0 ]; then
              candidates+=("$bind")
            fi
            canon_args+=("$canon")
            arg_indices+=("$idx")
          fi
        fi
        idx=$((idx + 1))
      done

      # Fallback when no arg resolved. File mode binds nothing. Dir mode
      # offers the working directory, marked implicit: nobody named it, so a
      # refusal below drops the bind instead of aborting the launch.
      implicit=0
      if [ "''${#candidates[@]}" -eq 0 ]; then
        if [ "$#" -gt 0 ]; then
          echo "${name}: no argument resolved to an existing path; falling back" >&2
        fi
        if [ "$mode" = "dir" ]; then
          candidates+=("$(${pkgs.coreutils}/bin/readlink -f -- "''${PWD:-/}")")
          implicit=1
        fi
      fi
      ${pkgs.lib.optionalString (pathBinding == "dir") ''

      # HOME defaults to "/" so an unset $HOME doesn't trip set -u. The
      # runtime directory may not exist (no session); compare against its
      # name then.
      home_canon=$(${pkgs.coreutils}/bin/readlink -f -- "''${HOME:-/}")
      runtime_dir=''${XDG_RUNTIME_DIR:-/run/user/$UID}
      runtime_canon=$(${pkgs.coreutils}/bin/readlink -f -- "$runtime_dir" 2>/dev/null) || runtime_canon=$runtime_dir
      ''}
      # Sets `reason` and returns 0 when $1 must not be bound. The quoted
      # patterns force $1 to be matched as a literal prefix even if it
      # contains glob metacharacters like `[`.
      refused() {
        case "$1" in
          "" | "/")
            reason="empty or filesystem root"
            return 0
            ;;
        esac${pkgs.lib.optionalString (pathBinding == "dir") ''

        case "$1" in
          /proc | /proc/* | /sys | /sys/* | /dev | /dev/*)
            reason="kernel filesystem"
            return 0
            ;;
          /tmp | /var/tmp)
            reason="shared temporary directory; pass a subdirectory of it instead"
            return 0
            ;;
        esac
        # Catches `~`, files directly under $HOME, parents reachable via
        # `..` chains, and running from those dirs with no arg.
        case "$home_canon" in
          "$1" | "$1"/*)
            reason="would cover \$HOME ($home_canon); pass a specific subdirectory of \$HOME instead"
            return 0
            ;;
        esac
        # The runtime directory holds the session bus, the compositor and
        # the audio sockets.
        case "$runtime_canon" in
          "$1" | "$1"/*)
            reason="would cover \$XDG_RUNTIME_DIR ($runtime_canon) and its session sockets"
            return 0
            ;;
        esac''}
        return 1
      }

      allowed=()
      for sp in "''${candidates[@]+"''${candidates[@]}"}"; do
        if refused "$sp"; then
          if [ "$implicit" = 1 ]; then
            echo "${name}: not binding the working directory '$sp' — $reason; starting without it" >&2
            continue
          fi
          echo "${name}: refusing to bind '$sp' — $reason" >&2
          exit 1
        fi
        allowed+=("$sp")
      done
      candidates=("''${allowed[@]+"''${allowed[@]}"}")

      # Overflow: nixpak's bind list is fixed-size, so we can't accept
      # arbitrary path counts. Tell the user to pass a containing dir.
      if [ "''${#candidates[@]}" -gt "$max_slots" ]; then
        echo "${name}: too many path arguments (''${#candidates[@]} > $max_slots); pass a containing directory instead" >&2
        exit 1
      fi

      # Show the user which host paths the sandbox is about to rw-bind.
      if [ "''${#candidates[@]}" -gt 0 ]; then
        echo "${name}: binding ''${#candidates[@]} path(s) [$mode]:" >&2
        for sp in "''${candidates[@]}"; do
          echo "  $sp" >&2
        done
      fi

      # Rewrite argv slots with canonical paths so the app sees paths that
      # exist inside the sandbox after symlink canonicalization. Flags and
      # sidecar args stay in their original positions.
      if [ "''${#canon_args[@]}" -gt 0 ]; then
        args=("$@")
        for ((j=0; j<''${#canon_args[@]}; j++)); do
          args[arg_indices[j]]=''${canon_args[j]}
        done
        set -- "''${args[@]}"
      fi

      # Export SANDBOX_PATH_<i> for each candidate. Unused slots stay
      # unset; mkSandboxed's sloth.envOr gives them a source that does not
      # exist, so the bind list is the same shape regardless of count.
      for ((j=0; j<''${#candidates[@]}; j++)); do
        export "SANDBOX_PATH_$j=''${candidates[j]}"
      done

      # cwd: the first candidate's dir — apps with file args land in the
      # file's directory; dir-arg apps land inside the dir. bwrap
      # synthesizes parent dirs for bound files so cd works in file mode
      # too. With nothing bound, / avoids a cwd the sandbox doesn't have.
      cwd_target=/
      if [ "''${#candidates[@]}" -gt 0 ]; then
        first=''${candidates[0]}
        if [ -d "$first" ]; then
          cwd_target=$first
        else
          cwd_parent=''${first%/*}
          cwd_target=''${cwd_parent:-/}
        fi
      fi
      cd -- "$cwd_target"
      exec ${innerEntry} "$@"
    '';
in
{
  inherit maxPathSlots mkPathBindingLauncher unusedSlotPath;
}
