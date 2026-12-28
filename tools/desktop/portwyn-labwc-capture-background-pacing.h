/* SPDX-License-Identifier: GPL-2.0-only */
/* Portwyn-local extension, built against labwc 6ab9d3fe464b and wlroots 0.20.3
 * (upstream's global server). Also signals occlusion to the Steam client.
 * Included by output.c. Keep the socket and timers on the Wayland event loop.
 */
#include <errno.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>
#include "magnifier.h"

#define PORTWYN_PACING_LEASE_MS 3000
#define PORTWYN_PACING_MAX_HZ 30

static unsigned portwyn_pacing_hz;
static int portwyn_pacing_fd = -1;
static struct sockaddr_un portwyn_pacing_address = { .sun_family = AF_UNIX };
static struct wl_event_source *portwyn_pacing_control;
static struct wl_event_source *portwyn_pacing_lease;

void portwyn_set_steam_hidden(bool hidden);
void portwyn_follow_game_scanout(void);

static void
portwyn_send_xwayland_pacing(unsigned char hz)
{
	const char *runtime = getenv("XDG_RUNTIME_DIR");
	struct sockaddr_un address = { .sun_family = AF_UNIX };
	int length = snprintf(address.sun_path, sizeof(address.sun_path),
		"%s/portwyn-xwayland-pacing.sock", runtime);
	if (length < 0 || (size_t)length >= sizeof(address.sun_path)) {
		return;
	}
	/* Xwayland can start lazily. The next lease renewal will reach it. */
	sendto(portwyn_pacing_fd, &hz, sizeof(hz), 0,
		(struct sockaddr *)&address, sizeof(address));
}

static void
portwyn_set_pacing(unsigned hz)
{
	/* A new Steam window can appear between renewals. */
	portwyn_set_steam_hidden(hz != 0);
	if (hz == portwyn_pacing_hz) {
		return;
	}
	portwyn_pacing_hz = hz;
	struct output *output;
	wl_list_for_each(output, &server.outputs, link) {
		output->portwyn_last_frame_ms = 0;
		if (output->portwyn_frame_timer) {
			wl_event_source_timer_update(output->portwyn_frame_timer, 0);
		}
		if (output_is_usable(output)) {
			wlr_output_schedule_frame(output->wlr_output);
		}
	}
	wlr_log(WLR_INFO, "PORTWYN_BACKGROUND_PACING:hz=%u", hz);
}

static int
portwyn_pacing_expired(void *data)
{
	(void)data;
	portwyn_send_xwayland_pacing(0);
	portwyn_set_pacing(0);
	return 0;
}

static int
portwyn_pacing_request(int fd, uint32_t mask, void *data)
{
	(void)mask;
	(void)data;
	unsigned char bytes[2];
	ssize_t length = recv(fd, bytes, sizeof(bytes), 0);
	if (length != 1 || bytes[0] > PORTWYN_PACING_MAX_HZ) {
		return 0;
	}
	unsigned hz = bytes[0];
	if (wl_event_source_timer_update(portwyn_pacing_lease,
			hz ? PORTWYN_PACING_LEASE_MS : 0) < 0) {
		hz = 0;
	}
	portwyn_send_xwayland_pacing(hz);
	portwyn_set_pacing(hz);
	return 0;
}

static void
portwyn_pacing_finish(void)
{
	if (portwyn_pacing_control) {
		wl_event_source_remove(portwyn_pacing_control);
		portwyn_pacing_control = NULL;
	}
	if (portwyn_pacing_lease) {
		wl_event_source_remove(portwyn_pacing_lease);
		portwyn_pacing_lease = NULL;
	}
	if (portwyn_pacing_fd >= 0) {
		close(portwyn_pacing_fd);
		unlink(portwyn_pacing_address.sun_path);
		portwyn_pacing_fd = -1;
	}
}

static void
portwyn_pacing_init(void)
{
	const char *runtime = getenv("XDG_RUNTIME_DIR");
	if (!runtime || !*runtime) {
		return;
	}
	int length = snprintf(portwyn_pacing_address.sun_path,
		sizeof(portwyn_pacing_address.sun_path), "%s/portwyn-pacing.sock", runtime);
	if (length < 0 || (size_t)length >= sizeof(portwyn_pacing_address.sun_path)) {
		return;
	}
	int fd = socket(AF_UNIX, SOCK_DGRAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
	if (fd < 0) {
		return;
	}
	/* One labwc per Portwyn guest session. Remove the name left by a crash. */
	unlink(portwyn_pacing_address.sun_path);
	if (bind(fd, (struct sockaddr *)&portwyn_pacing_address,
			sizeof(portwyn_pacing_address)) < 0) {
		wlr_log(WLR_ERROR, "Portwyn pacing socket bind failed: %s", strerror(errno));
		close(fd);
		return;
	}
	portwyn_pacing_fd = fd;
	struct wl_event_loop *loop = wl_display_get_event_loop(server.wl_display);
	portwyn_pacing_lease = wl_event_loop_add_timer(loop, portwyn_pacing_expired, NULL);
	portwyn_pacing_control = wl_event_loop_add_fd(loop, fd,
		WL_EVENT_READABLE, portwyn_pacing_request, NULL);
	if (!portwyn_pacing_lease || !portwyn_pacing_control) {
		portwyn_pacing_finish();
	}
}

static int
portwyn_schedule_paced_frame(void *data)
{
	struct output *output = data;
	if (output_is_usable(output)) {
		wlr_output_schedule_frame(output->wlr_output);
	}
	return 0;
}

static bool
portwyn_defer_frame(struct output *output)
{
	portwyn_follow_game_scanout();
	if (!portwyn_pacing_hz) {
		/* Recheck on desktop changes, including the first exposed frame.
		 * A window covered on a still desktop has its own timer. */
		if (wlr_scene_output_needs_frame(output->scene_output)) {
			portwyn_set_steam_hidden(false);
		}
		return false;
	}
	/* Match lab_wlr_scene_output_commit. Deferring an empty completion
	 * re-arms schedule_frame(), which sets needs_frame and keeps an
	 * idle output drawing at the cap. Client callbacks set needs_frame. */
	if (!wlr_scene_output_needs_frame(output->scene_output)
			&& !output_wants_magnification(output)) {
		return false;
	}
	struct timespec now;
	clock_gettime(CLOCK_MONOTONIC, &now);
	uint64_t ms = (uint64_t)now.tv_sec * 1000 + (uint64_t)now.tv_nsec / 1000000;
	unsigned interval = (1000 + portwyn_pacing_hz - 1) / portwyn_pacing_hz;
	uint64_t due = output->portwyn_last_frame_ms + interval;
	if (ms < due) {
		if (!output->portwyn_frame_timer) {
			output->portwyn_frame_timer = wl_event_loop_add_timer(
				wl_display_get_event_loop(server.wl_display),
				portwyn_schedule_paced_frame, output);
		}
		if (output->portwyn_frame_timer && wl_event_source_timer_update(
				output->portwyn_frame_timer, (int)(due - ms)) == 0) {
			return true;
		}
	} else if (output->portwyn_frame_timer) {
		wl_event_source_timer_update(output->portwyn_frame_timer, 0);
	}
	output->portwyn_last_frame_ms = ms;
	return false;
}
