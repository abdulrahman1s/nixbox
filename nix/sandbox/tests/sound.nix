# What sound.rs lets through, against a real PulseAudio server.
{ pkgs, nixpak }:

let
  filter = pkgs.callPackage ../sound.nix { };
in
pkgs.runCommand "sandbox-sound-test" { nativeBuildInputs = [ filter pkgs.pulseaudio pkgs.rustc pkgs.stdenv.cc ]; } ''
  rustc --edition 2024 --test -o units ${../sound.rs}
  ./units

  export HOME=$TMPDIR/home XDG_RUNTIME_DIR=$TMPDIR/run
  mkdir -m 700 $HOME $XDG_RUNTIME_DIR
  server=$TMPDIR/server socket=$TMPDIR/socket
  pulseaudio -n --daemonize=no --exit-idle-time=-1 --use-pid-file=no --disable-shm=no \
    -L "module-null-sink sink_name=speakers" \
    -L "module-native-protocol-unix auth-anonymous=1 socket=$server" 2>server.log &
  for _ in $(seq 100); do [ -S $server ] && break; sleep 0.1; done
  exec {ready}< <(exec sandbox-sound $socket $server 3 3>&1 >&2)
  IFS= read -r -N 1 -t 10 -u $ready _

  outside() { PULSE_SERVER=unix:$server "$@"; }
  inside() { PULSE_SERVER=unix:$socket "$@"; }
  refused() { if inside timeout 5 "$@" >/dev/null 2>error; then echo "allowed: $*"; exit 1; fi; grep -qi "access denied" error || { echo "$*:"; cat error; exit 1; }; }

  # Somebody else's music. It must not hold the pipe.
  outside pacat --raw /dev/zero {ready}<&- & other=$!
  for _ in $(seq 100); do [ -n "$(outside pactl list short sink-inputs)" ] && break; sleep 0.1; done
  index=$(outside pactl list short sink-inputs | cut -f1)

  inside pactl info | grep -q "Server Name"
  inside pactl list short sinks | grep -q speakers
  for list in sources source-outputs sink-inputs clients modules cards; do
    test -z "$(inside pactl list short $list)" || { echo "$list are visible"; exit 1; }
  done

  # Recording needs no name of a source, so an empty list alone is no protection.
  outside timeout 2 parec --raw -d speakers.monitor > heard || true
  test -s heard
  refused parec --raw
  refused parec --raw -d speakers.monitor
  refused pactl load-module module-null-sink
  refused pactl set-sink-mute speakers 1
  refused pactl set-default-sink speakers
  refused pactl set-sink-input-mute $index 1
  refused pactl set-sink-volume speakers 10%

  head -c 176400 /dev/zero > second
  inside timeout 20 pacat --raw second

  kill -0 $other
  exec {ready}<&-
  for _ in $(seq 50); do inside pactl info >/dev/null 2>&1 || break; sleep 0.1; done
  if inside pactl info >/dev/null 2>&1; then echo "it outlives the launcher"; exit 1; fi
  kill %1
  touch $out
''
