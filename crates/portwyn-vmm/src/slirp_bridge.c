#include <arpa/inet.h>
#include <errno.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include <libslirp.h>

#define PORTWYN_MAX_POLL_FDS 1024

typedef ssize_t (*portwyn_send_packet_cb)(const uint8_t *data, size_t len, void *opaque);

struct PortwynSlirp {
    Slirp *slirp;
    SlirpConfig config;
    SlirpCb callbacks;
    portwyn_send_packet_cb send_packet;
    void *opaque;
    int notified;
    /* The last wait's sockets; the caller's wake descriptor follows them. */
    struct pollfd fds[PORTWYN_MAX_POLL_FDS + 1];
    int count;
    int wait_failed;
};

static ssize_t portwyn_send_packet(const void *buf, size_t len, void *opaque) {
    struct PortwynSlirp *state = opaque;
    if (!state || !state->send_packet) {
        return -1;
    }
    return state->send_packet(buf, len, state->opaque);
}

static void portwyn_guest_error(const char *message, void *opaque) {
    (void)opaque;
    if (message) {
        fprintf(stderr, "libslirp guest error: %s\n", message);
    }
}

static int64_t portwyn_clock_get_ns(void *opaque) {
    (void)opaque;
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0;
    }
    return (int64_t)ts.tv_sec * 1000000000LL + ts.tv_nsec;
}

static void portwyn_register_poll_socket(slirp_os_socket socket, void *opaque) {
    (void)socket;
    (void)opaque;
}

static void portwyn_unregister_poll_socket(slirp_os_socket socket, void *opaque) {
    (void)socket;
    (void)opaque;
}

static void portwyn_notify(void *opaque) {
    struct PortwynSlirp *state = opaque;
    if (state) {
        state->notified = 1;
    }
}

static int portwyn_add_poll(slirp_os_socket fd, int events, void *opaque) {
    struct PortwynSlirp *state = opaque;
    if (!state || state->count >= PORTWYN_MAX_POLL_FDS) {
        return -1;
    }

    short poll_events = 0;
    if (events & SLIRP_POLL_IN) {
        poll_events |= POLLIN;
    }
    if (events & SLIRP_POLL_OUT) {
        poll_events |= POLLOUT;
    }
    if (events & SLIRP_POLL_PRI) {
        poll_events |= POLLPRI;
    }

    const int index = state->count++;
    state->fds[index].fd = fd;
    state->fds[index].events = poll_events;
    state->fds[index].revents = 0;
    return index;
}

static int portwyn_get_revents(int index, void *opaque) {
    struct PortwynSlirp *state = opaque;
    if (!state || index < 0 || index >= state->count) {
        return 0;
    }

    const short revents = state->fds[index].revents;
    /*
     * libslirp reads on any hang-up, and asserts when it has no room to read.
     * It asks for input only when it has room; otherwise let its write path
     * see the error and close the socket.
     */
    if (!(state->fds[index].events & POLLIN) &&
        (revents & (POLLERR | POLLNVAL | POLLHUP))) {
        return SLIRP_POLL_OUT;
    }
    int events = 0;
    if (revents & POLLIN) {
        events |= SLIRP_POLL_IN;
    }
    if (revents & POLLOUT) {
        events |= SLIRP_POLL_OUT;
    }
    if (revents & POLLPRI) {
        events |= SLIRP_POLL_PRI;
    }
    if (revents & (POLLERR | POLLNVAL)) {
        events |= SLIRP_POLL_ERR;
    }
    if (revents & POLLHUP) {
        events |= SLIRP_POLL_HUP;
    }
    return events;
}

static int set_ipv4(struct in_addr *address, const char *text) {
    return inet_pton(AF_INET, text, address) == 1;
}

struct PortwynSlirp *portwyn_slirp_new(portwyn_send_packet_cb send_packet,
                                         void *opaque) {
    struct PortwynSlirp *state = calloc(1, sizeof(*state));
    if (!state) {
        return NULL;
    }

    state->send_packet = send_packet;
    state->opaque = opaque;

    /*
     * libslirp's restricted mode would cut off the Internet too. The
     * destination policy (Mac loopback, LAN, link-local and metadata blocked,
     * local network opt-in) runs on every guest frame before slirp_input in
     * src/virtio/slirp.rs; see portwyn_core::guest_network. Keep the
     * addresses below in step with the NAT_* constants there.
     */
    state->config.version = 6;
    state->config.restricted = 0;
    state->config.in_enabled = true;
    state->config.in6_enabled = false;
    state->config.disable_host_loopback = true;
    state->config.enable_emu = false;

    if (!set_ipv4(&state->config.vnetwork, "10.0.2.0") ||
        !set_ipv4(&state->config.vnetmask, "255.255.255.0") ||
        !set_ipv4(&state->config.vhost, "10.0.2.2") ||
        !set_ipv4(&state->config.vdhcp_start, "10.0.2.15") ||
        !set_ipv4(&state->config.vnameserver, "10.0.2.3")) {
        free(state);
        return NULL;
    }

    state->callbacks.send_packet = portwyn_send_packet;
    state->callbacks.guest_error = portwyn_guest_error;
    state->callbacks.clock_get_ns = portwyn_clock_get_ns;
    state->callbacks.notify = portwyn_notify;
    state->callbacks.register_poll_socket = portwyn_register_poll_socket;
    state->callbacks.unregister_poll_socket = portwyn_unregister_poll_socket;

    state->slirp = slirp_new(&state->config, &state->callbacks, state);
    if (!state->slirp) {
        free(state);
        return NULL;
    }

    return state;
}

void portwyn_slirp_free(struct PortwynSlirp *state) {
    if (!state) {
        return;
    }
    if (state->slirp) {
        slirp_cleanup(state->slirp);
    }
    free(state);
}

/* Deliberately no caller-supplied address, protocol or guest endpoint. */
int portwyn_slirp_forward_ssh(struct PortwynSlirp *state, uint16_t port) {
    struct in_addr host, guest;
    if (!state || !state->slirp || !port ||
        !set_ipv4(&host, "127.0.0.1") || !set_ipv4(&guest, "10.0.2.15")) {
        return EINVAL;
    }
    errno = 0;
    if (slirp_add_hostfwd(state->slirp, 0, host, port, guest, 22) != 0) {
        return errno ? errno : EADDRINUSE;
    }
    return 0;
}

int portwyn_slirp_input(struct PortwynSlirp *state,
                         const uint8_t *packet,
                         size_t length) {
    if (!state || !state->slirp || !packet || length > INT32_MAX) {
        return EINVAL;
    }
    slirp_input(state->slirp, packet, (int)length);
    return 0;
}

/*
 * Wait until a socket is ready, libslirp's next timer is due (2 ms delayed
 * ACK, 499 ms slow timer, else 1 s) or wake_fd is readable. Returns 0 or an
 * errno. Call portwyn_slirp_dispatch next either way.
 */
int portwyn_slirp_wait(struct PortwynSlirp *state, int wake_fd, uint32_t limit_ms) {
    if (!state || !state->slirp) {
        return EINVAL;
    }
    uint32_t timeout = limit_ms;
    state->count = 0;
    state->wait_failed = 0;
    slirp_pollfds_fill_socket(state->slirp, &timeout, portwyn_add_poll, state);
    if (state->notified) {
        timeout = 0;
        state->notified = 0;
    }
    state->fds[state->count] = (struct pollfd){.fd = wake_fd, .events = POLLIN};
    if (poll(state->fds, (nfds_t)state->count + 1, (int)timeout) < 0) {
        state->wait_failed = 1;
        return errno == EINTR ? 0 : errno;
    }
    return 0;
}

/* Run libslirp's timers and the sockets the last wait found ready. */
void portwyn_slirp_dispatch(struct PortwynSlirp *state) {
    slirp_pollfds_poll(state->slirp, state->wait_failed, portwyn_get_revents, state);
}

const char *portwyn_slirp_version(void) {
    return slirp_version_string();
}
