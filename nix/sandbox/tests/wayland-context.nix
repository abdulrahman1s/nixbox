# What wayland-context.c does on compositors that cannot restrict a client.
{ pkgs, nixpak }:

let
  helper = pkgs.callPackage ../wayland-context.nix { };
  # Offers one global under the given name, and nothing else.
  compositor = pkgs.runCommandCC "test-compositor" { buildInputs = [ pkgs.wayland ]; } ''
    mkdir -p $out/bin
    $CC -Wall -Wextra -Werror -o $out/bin/test-compositor -lwayland-server -xc - <<'END'
    #include <stdio.h>
    #include <wayland-server.h>
    static void bind_global(struct wl_client *client, void *data, uint32_t version, uint32_t id)
    {
        (void)client; (void)data; (void)version; (void)id;
    }
    int main(int argc, char **argv)
    {
        struct wl_display *display = wl_display_create();
        struct wl_interface interface = { .name = argv[argc - 1], .version = 1 };
        if (!wl_global_create(display, &interface, 1, NULL, bind_global) || wl_display_add_socket(display, "wayland-7"))
            return 1;
        puts("ready");
        fflush(stdout);
        wl_display_run(display);
    }
    END
  '';
in
pkgs.runCommand "sandbox-wayland-context-test" { nativeBuildInputs = [ helper compositor ]; } ''
  export XDG_RUNTIME_DIR=$TMPDIR/run WAYLAND_DISPLAY=wayland-7
  mkdir -m 700 $XDG_RUNTIME_DIR

  start() { exec {server}< <(exec test-compositor "$1"); server_pid=$!; read -r -t 10 _ <&$server; }
  stop() { kill $server_pid; rm -f $XDG_RUNTIME_DIR/wayland-7*; }

  # Nothing to withhold: the ordinary socket, gone again with the launcher.
  start wl_compositor
  exec {ready}< <(exec sandbox-wayland-context $TMPDIR/socket com.example.App one 3 3>&1 >&2)
  IFS= read -r -N 1 -t 10 -u $ready _
  test "$(readlink $TMPDIR/socket)" = $XDG_RUNTIME_DIR/wayland-7
  exec {ready}<&-
  for _ in $(seq 50); do [ -L $TMPDIR/socket ] || break; sleep 0.1; done
  test ! -L $TMPDIR/socket
  stop

  # Any client could draw over the lock screen or read others' windows: refused.
  for name in zwlr_layer_shell_v1 ext_image_copy_capture_manager_v1 zwp_virtual_keyboard_manager_v1; do
    start $name
    if sandbox-wayland-context $TMPDIR/socket com.example.App two 3 3>/dev/null 2>error; then
      echo "$name was accepted"; exit 1
    fi
    grep -q "offers $name to every client" error
    test ! -e $TMPDIR/socket
    stop
  done
  touch $out
''
