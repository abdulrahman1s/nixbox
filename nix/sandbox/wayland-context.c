/*
 * sandbox-wayland-context: give one sandbox a restricted Wayland socket.
 *
 * Listens on SOCKET and registers that listener with the compositor through
 * wp_security_context_v1. The compositor treats every client connecting there
 * as sandboxed and withholds screen capture, clipboard managers, virtual
 * input, layer shell, session lock and its other privileged globals.
 *
 * Some compositors, GNOME's among them, have no such protocol because they
 * offer none of those globals to ordinary clients. SOCKET is then a link to
 * their normal socket. One that offers them to everybody is refused.
 *
 * usage: sandbox-wayland-context SOCKET APP_ID INSTANCE_ID READY_FD
 *
 * One byte is written to READY_FD once the compositor has accepted the
 * context. The process then waits for the reader of READY_FD to go away and
 * exits, which makes the compositor stop accepting new clients.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

#include <wayland-client.h>

#include "security-context-v1-client-protocol.h"

static struct wp_security_context_manager_v1 *manager;
static char privileged[128]; /* the first global a sandbox must not have */

/* Beginnings of names, so that later versions are covered. */
static const char *const privileged_globals[] = {
    "zwlr_", "ext_data_control_", "ext_image_copy_capture_", "ext_image_capture_source_",
    "ext_foreign_toplevel_image_", "ext_session_lock_", "ext_workspace_", "ext_foreign_toplevel_list_",
    "zwp_virtual_keyboard_", "zwp_input_method_", "xx_input_method_", "zcosmic_", "hyprland_",
    "org_kde_plasma_", "org_kde_kwin_fake_input", "zkde_screencast_", "kde_output_management_",
    "weston_capture_", "weston_screenshooter", "gamescope_",
};

static void on_global(void *data, struct wl_registry *registry, uint32_t name,
                      const char *interface, uint32_t version)
{
    (void)data;
    (void)version;
    if (strcmp(interface, wp_security_context_manager_v1_interface.name) == 0)
        manager = wl_registry_bind(registry, name,
                                   &wp_security_context_manager_v1_interface, 1);
    for (size_t i = 0; i < sizeof(privileged_globals) / sizeof(*privileged_globals); i++)
        if (privileged[0] == '\0' && strncmp(interface, privileged_globals[i], strlen(privileged_globals[i])) == 0)
            snprintf(privileged, sizeof(privileged), "%s", interface);
}

static void on_global_remove(void *data, struct wl_registry *registry, uint32_t name)
{
    (void)data;
    (void)registry;
    (void)name;
}

static const struct wl_registry_listener registry_listener = {
    .global = on_global,
    .global_remove = on_global_remove,
};

static void fail(const char *message)
{
    fprintf(stderr, "sandbox-wayland-context: %s\n", message);
    exit(1);
}

static void fail_errno(const char *message)
{
    fprintf(stderr, "sandbox-wayland-context: %s: %s\n", message, strerror(errno));
    exit(1);
}

/* Where wl_display_connect(NULL) finds the compositor. */
static void link_to_compositor(const char *socket_path)
{
    const char *display = getenv("WAYLAND_DISPLAY");
    const char *runtime = getenv("XDG_RUNTIME_DIR");
    char target[4096];
    if (display == NULL || display[0] == '\0')
        display = "wayland-0";
    int length = display[0] == '/' ? snprintf(target, sizeof(target), "%s", display)
                                   : snprintf(target, sizeof(target), "%s/%s", runtime ? runtime : "", display);
    if (length < 0 || (size_t)length >= sizeof(target))
        fail("the path of the compositor's socket is too long");
    if (symlink(target, socket_path) < 0)
        fail_errno("cannot link to the compositor's socket");
}

/* The compositor watches the read end of a pipe, which hangs up when this
   process exits and takes the write end with it. */
static void restrict_socket(struct wl_display *display, struct sockaddr_un *address, const char *app_id, const char *instance_id)
{
    int listen_fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (listen_fd < 0
        || bind(listen_fd, (struct sockaddr *)address, sizeof(*address)) < 0
        || listen(listen_fd, SOMAXCONN) < 0)
        fail_errno("cannot listen on the sandbox socket");

    int lifetime[2];
    if (pipe2(lifetime, O_CLOEXEC) < 0)
        fail_errno("cannot create the lifetime pipe");

    struct wp_security_context_v1 *context =
        wp_security_context_manager_v1_create_listener(manager, listen_fd, lifetime[0]);
    wp_security_context_v1_set_sandbox_engine(context, "com.sandboxed.nixpak");
    wp_security_context_v1_set_app_id(context, app_id);
    wp_security_context_v1_set_instance_id(context, instance_id);
    wp_security_context_v1_commit(context);
    wp_security_context_v1_destroy(context);
    if (wl_display_roundtrip(display) < 0)
        fail_errno("the compositor rejected the security context");
    close(listen_fd);
    close(lifetime[0]);
}

int main(int argc, char **argv)
{
    if (argc != 5) {
        fprintf(stderr, "usage: %s SOCKET APP_ID INSTANCE_ID READY_FD\n", argv[0]);
        return 2;
    }
    const char *socket_path = argv[1];
    const char *app_id = argv[2];
    const char *instance_id = argv[3];
    int ready_fd = atoi(argv[4]);

    struct sockaddr_un address = { .sun_family = AF_UNIX };
    if (strlen(socket_path) >= sizeof(address.sun_path))
        fail("socket path is too long");
    strcpy(address.sun_path, socket_path);

    struct wl_display *display = wl_display_connect(NULL);
    if (display == NULL)
        fail_errno("cannot connect to the Wayland compositor");

    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &registry_listener, NULL);
    if (wl_display_roundtrip(display) < 0)
        fail_errno("cannot read the compositor's globals");
    if (manager != NULL) {
        restrict_socket(display, &address, app_id, instance_id);
    } else if (privileged[0] == '\0') {
        link_to_compositor(socket_path);
    } else {
        fprintf(stderr, "sandbox-wayland-context: the compositor offers %s to every client and does not support wp_security_context_v1\n", privileged);
        return 1;
    }
    wl_display_disconnect(display);

    if (write(ready_fd, "1", 1) != 1)
        fail_errno("cannot report readiness");

    /* A pipe's write end reports POLLERR once its last reader is gone. */
    struct pollfd reader = { .fd = ready_fd, .events = 0 };
    while (poll(&reader, 1, -1) < 0 && errno == EINTR) {
    }
    unlink(socket_path);
    return 0;
}
