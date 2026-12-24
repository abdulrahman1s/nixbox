# Bring a checkout to a commit of its branch on GitHub, keeping uncommitted
# edits. Files edited here and changed by the update are merged; for app pins
# the newer version of each wins. system.py runs this on a copy of the checkout
# to build the update, then on the checkout itself once that is installed, with
# the lock file it built.
#
#   pull.zsh <address> <branch> <versions file> <checkout> <lock file or ""> <commit>

# Print the incoming pins plus every local edit (local differs from base) that
# is newer than the incoming version, or whose package the update left alone.
_merge_versions() {
  jq -n --slurpfile base "$1" --slurpfile mine "$2" --slurpfile theirs "$3" '
    def parts: [.version | splits("[^0-9]+") | select(. != "") | tonumber];
    $theirs[0] + ($mine[0] | with_entries(select(
      .key as $k
      | .value != $base[0][$k]
        and ($theirs[0][$k] == $base[0][$k] or (.value | parts) > ($theirs[0][$k] | parts)))))
  '
}

# Whether file $3 of checkout $1 is what commit $2 has.
_same_file() {
  [[ -f "$1/$3" && ! -L "$1/$3" ]] || return
  git -C "$1" show "$2:$3" 2>/dev/null | cmp -s - "$1/$3"
}

_pull() {
  emulate -L zsh
  setopt PIPE_FAIL EXTENDED_GLOB

  local repo_url=$1 wanted=$2 versions=$3 flake=$4 lock=$5 rev=$6
  local branch backup file
  local -a set_aside merged conflicts incoming untracked

  if [[ "$rev" != [0-9a-f](#c40) ]]; then
    print -u2 -- "pull: not a commit: $rev"
    return 1
  fi
  print -r -- "GitHub $wanted: $rev"

  if git -C "$flake" merge-base --is-ancestor "$rev" HEAD 2>/dev/null; then
    print -r -- "$flake already contains it."
  else
    branch=$(git -C "$flake" symbolic-ref --short HEAD) || return
    if [[ "$branch" != "$wanted" ]]; then
      print -u2 -- "pull: $flake is on '$branch', not $wanted"
      return 1
    fi
    git -C "$flake" fetch --quiet "$repo_url" "$rev" || return
    if ! git -C "$flake" merge-base --is-ancestor HEAD "$rev"; then
      print -u2 -- "pull: $flake has commits that are not on GitHub; push or rebase them first"
      return 1
    fi

    # Inputs CI cannot fetch, such as a git+file checkout, stay
    # uncommitted, so the working-tree lock differs from every lock CI
    # commits. When it only adds entries, set it aside for the pull and
    # re-lock the missing inputs afterwards.
    if ! git -C "$flake" diff --quiet HEAD -- flake.lock; then
      if ! git -C "$flake" show HEAD:flake.lock | jq -e --slurpfile local "$flake/flake.lock" '
        .nodes as $head | $local[0].nodes as $work
        | all($head | to_entries[];
            if .key == "root"
            then all(.value.inputs | to_entries[]; $work.root.inputs[.key] == .value)
            else $work[.key] == .value
            end)
      ' >/dev/null; then
        print -u2 -- "pull: flake.lock has local changes besides added inputs; commit or revert them first"
        return 1
      fi
      set_aside+=(flake.lock)
    fi

    if ! git -C "$flake" diff --quiet HEAD -- "$versions"; then
      jq -e 'type == "object"' "$flake/$versions" >/dev/null || {
        print -u2 -- "pull: $versions is not valid JSON; fix or revert it first"
        return 1
      }
      set_aside+=("$versions")
    fi

    # Other files edited here and changed by the update: merge the two, or
    # stop before anything is touched. Plain copies rather than git stash,
    # which also records unrelated staged files and cannot be popped over them.
    backup=$(mktemp -d "$flake/.git/app-updates.XXXXXX") || return
    command mkdir -- "$backup/mine" "$backup/merged" "$backup/parts" || return
    incoming=("${(@0)$(git -C "$flake" diff --name-only -z HEAD "$rev")}")
    for file in "${(@0)$(git -C "$flake" diff --name-only -z HEAD)}"; do
      [[ -n "$file" && "$file" != (flake.lock|$versions) ]] || continue
      (( ${incoming[(Ie)$file]} )) || continue
      # Already the same, for example pushed from here: GitHub's is taken.
      if _same_file "$flake" "$rev" "$file"; then
        set_aside+=("$file")
      elif [[ -f "$flake/$file" && ! -L "$flake/$file" ]] \
          && git -C "$flake" show "HEAD:$file" > "$backup/parts/base" 2>/dev/null \
          && git -C "$flake" show "$rev:$file" > "$backup/parts/theirs" 2>/dev/null \
          && command mkdir -p -- "$backup/merged/${file:h}" \
          && git merge-file -p "$flake/$file" "$backup/parts/base" "$backup/parts/theirs" \
            > "$backup/merged/$file" 2>/dev/null; then
        set_aside+=("$file")
        merged+=("$file")
      else
        conflicts+=("$file")
      fi
    done
    # New files Git does not know here are in the way even when they are the same.
    for file in "${(@0)$(git -C "$flake" ls-files --others --exclude-standard -z)}"; do
      [[ -n "$file" ]] && (( ${incoming[(Ie)$file]} )) || continue
      if _same_file "$flake" "$rev" "$file"; then
        untracked+=("$file")
      else
        conflicts+=("$file")
      fi
    done
    if (( $#conflicts )); then
      command rm -rf -- "$backup"
      print -u2 -- "pull: these files were changed both here and on GitHub, in ways that do not fit together:"
      print -u2 -l -- "  "${^conflicts}
      print -u2 -- "Nothing was changed. Commit or undo your edits to them first."
      return 1
    fi

    if (( $#set_aside + $#untracked )); then
      # A versions file that was never committed has no base.
      git -C "$flake" show "HEAD:$versions" > "$backup/parts/versions-base.json" 2>/dev/null \
        || print -r -- '{}' > "$backup/parts/versions-base.json" || return
      for file in "${set_aside[@]}" "${untracked[@]}"; do
        command mkdir -p -- "$backup/mine/${file:h}" \
          && command cp -- "$flake/$file" "$backup/mine/$file" || return
      done
      { (( ! $#set_aside )) || git -C "$flake" restore --source=HEAD --staged --worktree -- "${set_aside[@]}" } \
        && { (( ! $#untracked )) || command rm -- "$flake/"${^untracked} } || {
        print -u2 -- "pull: could not set local edits aside; copies are in $backup/mine"
        return 1
      }
    fi

    # Git aborts without touching anything when something is still in the way,
    # such as an untracked file the update adds.
    if ! git -C "$flake" merge --ff-only --quiet "$rev"; then
      for file in "${set_aside[@]}" "${untracked[@]}"; do
        command mkdir -p -- "$flake/${file:h}" && command cp -- "$backup/mine/$file" "$flake/$file" || {
          print -u2 -- "pull: could not put $file back; your copy is in $backup/mine"
          return 1
        }
      done
      command rm -rf -- "$backup"
      print -u2 -- "pull: cannot fast-forward $flake to $rev"
      return 1
    fi

    for file in "${merged[@]}"; do
      command cp -- "$backup/merged/$file" "$flake/$file" || {
        print -u2 -- "pull: could not write $file; your copy is in $backup/mine"
        return 1
      }
      print -r -- "Merged your edits to $file with the update."
    done
    if (( ${set_aside[(Ie)$versions]} )); then
      if [[ ! -e "$flake/$versions" ]]; then
        command mkdir -p -- "$flake/${versions:h}" && print -r -- '{}' > "$flake/$versions" || return
      fi
      if ! _merge_versions "$backup/parts/versions-base.json" \
          "$backup/mine/$versions" "$flake/$versions" > "$backup/parts/versions.json" \
          || ! command cp -- "$backup/parts/versions.json" "$flake/$versions"; then
        print -u2 -- "pull: merging $versions failed; your copy is in $backup/mine"
        return 1
      fi
    fi
    if [[ -n "$lock" ]]; then
      command cp -- "$lock" "$flake/flake.lock" || return
    elif (( ${set_aside[(Ie)flake.lock]} )) && ! nix flake lock "$flake"; then
      print -u2 -- "pull: re-locking local-only inputs failed; the previous flake.lock is in $backup/mine"
      return 1
    fi
    command rm -rf -- "$backup"
    print -r -- "$flake is at $(git -C "$flake" log -1 --format='%h %s')"
  fi
}

_pull "$@"
