// SPDX-License-Identifier: GPL-2.0-only
// Capture build only. Upstream: labwc #2968 and #3519.
#include <drm_fourcc.h>
#include <limits.h>
#include <stdlib.h>
#include <time.h>
#include <unistd.h>
#include <string.h>
#include <strings.h>
#include <wayland-server-core.h>
#include <wlr/interfaces/wlr_ext_image_capture_source_v1.h>
#include <wlr/render/drm_syncobj.h>
#include <wlr/render/wlr_texture.h>
#include <wlr/types/wlr_ext_image_capture_source_v1.h>
#include <wlr/types/wlr_compositor.h>
#include <wlr/types/wlr_linux_drm_syncobj_v1.h>
#include <wlr/types/wlr_output_layout.h>
#include <wlr/types/wlr_scene.h>
#include <wlr/xwayland.h>
#include "common/macros.h"
#include "common/mem.h"
#include "labwc.h"
#include "magnifier.h"
#include "output.h"
#include "view.h"
#include "xwayland.h"
#include "foreign-toplevel/foreign.h"
#include "input/cursor.h"
#include "ssd.h"
#include "ssd-internal.h"
#include "window-rules.h"
#include "portwyn-toplevel-capture-v1-protocol.h"

void portwyn_capture_popup_map(struct wlr_xwayland_surface *xsurface);
void portwyn_capture_popup_moved(struct wlr_xwayland_surface *xsurface);
void portwyn_capture_popup_unmap(struct wlr_xwayland_surface *xsurface);
void portwyn_capture_move(struct view *view, bool moving);
void portwyn_capture_raise(struct view *view);
void portwyn_set_steam_hidden(bool hidden);
void portwyn_follow_game_scanout(void);
void portwyn_steam_minimize(struct view *view, bool minimized);
bool portwyn_capture_is_popped_out(struct view *view);

/* Override-redirect X11 surfaces, each with its own scene to capture. */
struct capture_popup {
	struct wl_list link;
	uint32_t id;
	struct wlr_xwayland_surface *xsurface;
	struct wlr_scene *scene;
	struct wlr_ext_image_capture_source_v1 *source;
	struct wl_listener source_destroy;
};

static struct wl_list popups = {&popups, &popups};
static struct wl_list managers = {&managers, &managers};
static uint32_t next_popup_id;

struct capture_scan {
	struct wlr_surface *surface;
	bool found;
	bool displayed;
	int surface_x, surface_y;
	int x_min, y_min, x_max, y_max;
};

static void
scan_buffer(struct wlr_scene_buffer *buffer, int sx, int sy, void *data)
{
	struct capture_scan *scan = data;
	if (buffer->primary_output) {
		scan->displayed = true;
	}
	struct wlr_scene_surface *scene_surface =
		wlr_scene_surface_try_from_buffer(buffer);
	if (scene_surface && scene_surface->surface == scan->surface && !scan->found) {
		scan->found = true;
		scan->surface_x = sx;
		scan->surface_y = sy;
	}
	int width = buffer->dst_width, height = buffer->dst_height;
	if ((width <= 0 || height <= 0) && buffer->buffer) {
		width = buffer->buffer->width;
		height = buffer->buffer->height;
	}
	if (width <= 0 || height <= 0) {
		return;
	}
	if (sx < scan->x_min) {
		scan->x_min = sx;
	}
	if (sy < scan->y_min) {
		scan->y_min = sy;
	}
	if (sx + width > scan->x_max) {
		scan->x_max = sx + width;
	}
	if (sy + height > scan->y_max) {
		scan->y_max = sy + height;
	}
}

static void
scan_node(struct wlr_scene_node *node, struct wlr_surface *surface,
		struct capture_scan *scan)
{
	*scan = (struct capture_scan){
		.surface = surface,
		.x_min = INT_MAX, .y_min = INT_MAX,
		.x_max = INT_MIN, .y_max = INT_MIN,
	};
	int lx = 0, ly = 0;
	wlr_scene_node_coords(node, &lx, &ly);
	wlr_scene_node_for_each_buffer(node, scan_buffer, scan);
	if (scan->x_min == INT_MAX) {
		/* No sized buffer yet. Don't translate the empty bounds. */
		return;
	}
	scan->surface_x += lx;
	scan->surface_y += ly;
	scan->x_min += lx;
	scan->y_min += ly;
	scan->x_max += lx;
	scan->y_max += ly;
}

/* Layout box of the capture image: desktop surface origin minus the
 * surface's origin inside the capture scene, plus the capture extents. */
static bool
capture_box(struct view *view, struct wlr_box *box)
{
	if (!view->mapped || !view->surface || !view->content_tree
			|| !view->capture.scene) {
		return false;
	}
	struct capture_scan desktop, capture;
	scan_node(&view->content_tree->node, view->surface, &desktop);
	scan_node(&view->capture.scene->tree.node, view->surface, &capture);
	if (!desktop.found || !capture.found || capture.x_max <= capture.x_min
			|| capture.y_max <= capture.y_min) {
		return false;
	}
	box->x = desktop.surface_x - capture.surface_x + capture.x_min;
	box->y = desktop.surface_y - capture.surface_y + capture.y_min;
	box->width = capture.x_max - capture.x_min;
	box->height = capture.y_max - capture.y_min;
	return true;
}

static struct view *
find_view(struct wl_resource *selected)
{
	if (strcmp(wl_resource_get_class(selected),
			"zwlr_foreign_toplevel_handle_v1")) {
		return NULL;
	}
	struct view *view;
	wl_list_for_each(view, &server.views, link) {
		if (foreign_toplevel_has_resource(view->foreign_toplevel, selected)) {
			return view;
		}
	}
	return NULL;
}

static void
query(struct wl_client *client, struct wl_resource *resource,
		struct wl_resource *selected)
{
	struct view *view = find_view(selected);
	const char *identifier = view
		? foreign_toplevel_capture_identifier(view->foreign_toplevel) : "";
	portwyn_toplevel_capture_manager_v1_send_identity(resource, selected, identifier);
	if (wl_resource_get_version(resource)
			< PORTWYN_TOPLEVEL_CAPTURE_MANAGER_V1_GEOMETRY_SINCE_VERSION) {
		return;
	}
	struct wlr_box box = {0};
	if (!view || !capture_box(view, &box)) {
		box = (struct wlr_box){0};
	}
	portwyn_toplevel_capture_manager_v1_send_geometry(resource, selected,
		box.x, box.y, box.width, box.height);
}

static void
move(struct wl_client *client, struct wl_resource *resource,
		struct wl_resource *selected, int32_t x, int32_t y)
{
	struct view *view = find_view(selected);
	struct wlr_box box;
	if (!view || !capture_box(view, &box)) {
		return;
	}
	view_move(view, view->current.x + (x - box.x), view->current.y + (y - box.y));
}

/* Wine can reset both hints to each new size. labwc only applies minimums,
 * so growing such a window once could keep it larger than the desktop.
 * Leave the client size alone and let its Mac window scale the image. */
static bool
fixed_x11_size(struct wlr_surface *surface)
{
	struct wlr_xwayland_surface *xsurface =
		wlr_xwayland_surface_try_from_wlr_surface(surface);
	const xcb_size_hints_t *h = xsurface ? xsurface->size_hints : NULL;
	return h && (h->flags & XCB_ICCCM_SIZE_HINT_P_MIN_SIZE)
		&& (h->flags & XCB_ICCCM_SIZE_HINT_P_MAX_SIZE)
		&& h->min_width > 0 && h->min_height > 0
		&& h->min_width == h->max_width && h->min_height == h->max_height;
}

/* Resize so the capture image is width x height; size hints still apply. */
static void
resize(struct wl_client *client, struct wl_resource *resource,
		struct wl_resource *selected, int32_t width, int32_t height)
{
	struct view *view = find_view(selected);
	struct wlr_box box;
	if (!view || !view->surface || !view_is_floating(view)
			|| fixed_x11_size(view->surface) || !capture_box(view, &box)) {
		return;
	}
	struct wlr_box geometry = view->pending;
	geometry.width += width - box.width;
	geometry.height += height - box.height;
	view_adjust_size(view, &geometry.width, &geometry.height);
	if (geometry.width != view->pending.width
			|| geometry.height != view->pending.height) {
		view_move_resize(view, geometry);
	}
}

static void
destroy(struct wl_client *client, struct wl_resource *resource)
{
	wl_resource_destroy(resource);
}

static struct capture_popup *
find_popup_by_id(uint32_t id)
{
	struct capture_popup *popup;
	wl_list_for_each(popup, &popups, link) {
		if (popup->id == id) {
			return popup;
		}
	}
	return NULL;
}

static struct capture_popup *
find_popup(struct wlr_xwayland_surface *xsurface)
{
	struct capture_popup *popup;
	wl_list_for_each(popup, &popups, link) {
		if (popup->xsurface == xsurface) {
			return popup;
		}
	}
	return NULL;
}

/* The mapped X11 view it belongs to: its transient parent, else the
 * active view of the same client, else any mapped view of that client. */
static struct view *
popup_parent(struct wlr_xwayland_surface *xsurface)
{
	for (struct wlr_xwayland_surface *parent = xsurface->parent; parent;
			parent = parent->parent) {
		struct view *view;
		wl_list_for_each(view, &server.views, link) {
			if (view->mapped && view->surface && view->surface == parent->surface) {
				return view;
			}
		}
	}
	struct view *fallback = NULL;
	struct view *view;
	wl_list_for_each(view, &server.views, link) {
		if (!view->mapped || !view->surface || view->type != LAB_XWAYLAND_VIEW) {
			continue;
		}
		struct wlr_xwayland_surface *owner =
			wlr_xwayland_surface_try_from_wlr_surface(view->surface);
		if (!owner || owner->pid != xsurface->pid || xsurface->pid <= 0) {
			continue;
		}
		if (view == server.active_view) {
			return view;
		}
		if (!fallback) {
			fallback = view;
		}
	}
	return fallback;
}

static void
send_popup(struct wl_resource *resource, struct capture_popup *popup)
{
	if (wl_resource_get_version(resource)
			< PORTWYN_TOPLEVEL_CAPTURE_MANAGER_V1_POPUP_SINCE_VERSION) {
		return;
	}
	struct view *parent = popup_parent(popup->xsurface);
	const char *identifier = parent
		? foreign_toplevel_capture_identifier(parent->foreign_toplevel) : "";
	struct wlr_xwayland_surface *xsurface = popup->xsurface;
	portwyn_toplevel_capture_manager_v1_send_popup(resource, popup->id, identifier,
		xsurface->x, xsurface->y, xsurface->width, xsurface->height);
}

void
portwyn_capture_popup_map(struct wlr_xwayland_surface *xsurface)
{
	if (!xsurface->surface || find_popup(xsurface)) {
		return;
	}
	struct capture_popup *popup = znew(*popup);
	popup->xsurface = xsurface;
	popup->id = ++next_popup_id ? next_popup_id : ++next_popup_id;
	popup->scene = wlr_scene_create();
	popup->scene->restack_xwayland_surfaces = false;
	wlr_scene_surface_create(&popup->scene->tree, xsurface->surface);
	wl_list_init(&popup->source_destroy.link);
	wl_list_insert(popups.prev, &popup->link);
	struct wl_resource *resource;
	wl_resource_for_each(resource, &managers) {
		send_popup(resource, popup);
	}
}

void
portwyn_capture_popup_moved(struct wlr_xwayland_surface *xsurface)
{
	struct capture_popup *popup = find_popup(xsurface);
	if (!popup) {
		return;
	}
	struct wl_resource *resource;
	wl_resource_for_each(resource, &managers) {
		send_popup(resource, popup);
	}
}

void
portwyn_capture_popup_unmap(struct wlr_xwayland_surface *xsurface)
{
	struct capture_popup *popup = find_popup(xsurface);
	if (!popup) {
		return;
	}
	struct wl_resource *resource;
	wl_resource_for_each(resource, &managers) {
		if (wl_resource_get_version(resource)
				>= PORTWYN_TOPLEVEL_CAPTURE_MANAGER_V1_POPUP_CLOSED_SINCE_VERSION) {
			portwyn_toplevel_capture_manager_v1_send_popup_closed(resource, popup->id);
		}
	}
	wl_list_remove(&popup->link);
	/* Destroys the source and stops its sessions. */
	wlr_scene_node_destroy(&popup->scene->tree.node);
	wl_list_remove(&popup->source_destroy.link);
	free(popup);
}

static void
handle_popup_source_destroy(struct wl_listener *listener, void *data)
{
	struct capture_popup *popup = wl_container_of(listener, popup, source_destroy);
	popup->source = NULL;
	wl_list_remove(&listener->link);
	wl_list_init(&listener->link);
}

static void
capture_popup(struct wl_client *client, struct wl_resource *resource,
		uint32_t new_id, uint32_t id)
{
	struct capture_popup *popup = find_popup_by_id(id);
	if (popup && !popup->source) {
		popup->source = wlr_ext_image_capture_source_v1_create_with_scene_node(
			&popup->scene->tree.node, server.wl_event_loop,
			server.allocator, server.renderer);
		if (popup->source) {
			popup->source_destroy.notify = handle_popup_source_destroy;
			wl_signal_add(&popup->source->events.destroy, &popup->source_destroy);
		}
	}
	wlr_ext_image_capture_source_v1_create_resource(popup ? popup->source : NULL,
		client, new_id);
}

static void
repaint(struct wl_client *client, struct wl_resource *resource)
{
	struct output *output;
	wl_list_for_each(output, &server.outputs, link) {
		if (output->scene_output) {
			wlr_damage_ring_add_whole(&output->scene_output->damage_ring);
			wlr_output_schedule_frame(output->wlr_output);
		}
	}
}

void
portwyn_capture_raise(struct view *view)
{
	const char *identifier = foreign_toplevel_capture_identifier(view->foreign_toplevel);
	if (!identifier || !*identifier) {
		return;
	}
	struct wl_resource *resource;
	wl_resource_for_each(resource, &managers) {
		if (wl_resource_get_version(resource)
				>= PORTWYN_TOPLEVEL_CAPTURE_MANAGER_V1_RAISE_REQUESTED_SINCE_VERSION) {
			portwyn_toplevel_capture_manager_v1_send_raise_requested(resource,
				identifier);
		}
	}
}

/* Called by interactive.c when a move begins and when it ends. */
void
portwyn_capture_move(struct view *view, bool moving)
{
	const char *identifier = view->foreign_toplevel
		? foreign_toplevel_capture_identifier(view->foreign_toplevel) : "";
	if (!identifier || !*identifier) {
		return;
	}
	/* The view hasn't moved yet when the move begins. */
	struct wlr_box box = {0};
	capture_box(view, &box);
	int x = (int)server.grab_x - box.x;
	int y = (int)server.grab_y - box.y;
	struct wl_resource *resource;
	wl_resource_for_each(resource, &managers) {
		if (wl_resource_get_version(resource)
				>= PORTWYN_TOPLEVEL_CAPTURE_MANAGER_V1_MOVING_SINCE_VERSION) {
			portwyn_toplevel_capture_manager_v1_send_moving(resource,
				identifier, moving ? 1 : 0, x, y);
		}
	}
}

static void
end_move(struct wl_client *client, struct wl_resource *resource)
{
	if (server.input_mode == LAB_INPUT_STATE_MOVE && server.grabbed_view) {
		interactive_cancel(server.grabbed_view);
	}
}

static void
conceal_buffer(struct wlr_scene_buffer *buffer, int sx, int sy, void *data)
{
	bool hidden = *(bool *)data;
	if (hidden && !buffer->portwyn_concealed) {
		/* The last desktop callback may still be queued. A client
		 * waiting for it won't draw the first frame after handoff. */
		struct wlr_scene_surface *surface = wlr_scene_surface_try_from_buffer(buffer);
		if (surface) {
			struct timespec now;
			clock_gettime(CLOCK_MONOTONIC, &now);
			wlr_surface_send_frame_done(surface->surface, &now);
		}
	}
	portwyn_scene_buffer_conceal(buffer, hidden);
}

/*
 * Keep the desktop nodes enabled for hit testing. Revisit the tree after
 * commits to catch new buffers without changing the capture scene.
 */
struct concealed {
	struct wl_list link;
	struct view *view;
	struct wlr_surface *surface;
	struct wlr_box original;
	struct wl_event_source *covered_timer;
	struct wl_listener commit;
	struct wl_listener surface_destroy;
};

static struct wl_list concealed_views = {&concealed_views, &concealed_views};
static bool all_windows_hidden;

static void
hide_view(struct view *view, bool hidden)
{
	if (view->capture.source) {
		struct wlr_output *output = view->output ? view->output->wlr_output : NULL;
		view->capture.source->portwyn_refresh_mhz =
			hidden && output && output->refresh > 0 ? output->refresh : 0;
	}
	wlr_scene_node_for_each_buffer(&view->content_tree->node,
		conceal_buffer, &hidden);
	if (view->ssd) {
		wlr_scene_node_set_enabled(&view->ssd->tree->node, !hidden);
	}
}

static void
concealed_remove(struct concealed *entry)
{
	if (entry->covered_timer) {
		wl_event_source_remove(entry->covered_timer);
	}
	wl_list_remove(&entry->commit.link);
	wl_list_remove(&entry->surface_destroy.link);
	wl_list_remove(&entry->link);
	free(entry);
}

static void
handle_concealed_commit(struct wl_listener *listener, void *data)
{
	struct concealed *entry = wl_container_of(listener, entry, commit);
	/* The view may be gone while an X11 surface lives on. */
	struct view *view;
	wl_list_for_each(view, &server.views, link) {
		if (view == entry->view && view->surface == entry->surface
				&& view->content_tree) {
			hide_view(view, true);
			return;
		}
	}
	concealed_remove(entry);
}

/* A remapped window gets a new surface; the next conceal request follows it. */
static void
handle_concealed_surface_destroy(struct wl_listener *listener, void *data)
{
	struct concealed *entry = wl_container_of(listener, entry, surface_destroy);
	concealed_remove(entry);
}

static struct concealed *
find_concealed(struct view *view)
{
	struct concealed *entry;
	wl_list_for_each(entry, &concealed_views, link) {
		if (entry->view == view) {
			return entry;
		}
	}
	return NULL;
}

bool
portwyn_capture_is_popped_out(struct view *view)
{
	struct concealed *entry = find_concealed(view);
	return entry && entry->surface == view->surface;
}

static uint64_t
monotonic_ms(void)
{
	struct timespec now;
	clock_gettime(CLOCK_MONOTONIC, &now);
	return (uint64_t)now.tv_sec * 1000 + (uint64_t)now.tv_nsec / 1000000;
}

/* wlroots leaves primary_output empty only when no pixel of a buffer shows. */
static bool
steam_covered(struct view *view)
{
	if (!view->surface || !view->content_tree || !view->output
			|| !output_is_usable(view->output)) {
		return false;
	}
	struct capture_scan scan;
	scan_node(&view->content_tree->node, view->surface, &scan);
	return scan.found && !scan.displayed && scan.x_max > scan.x_min
		&& scan.y_max > scan.y_min && server.grabbed_view != view;
}

static struct wl_event_source *steam_timer;

static int
recheck_steam(void *data)
{
	portwyn_set_steam_hidden(all_windows_hidden);
	return 0;
}

/* Hide after 1 s covered, show at once. The last window to be covered sets
 * the timer; by then every earlier one is due too. */
static bool
steam_stays_covered(struct xwayland_view *xwayland_view)
{
	if (!steam_covered(&xwayland_view->base)) {
		xwayland_view->portwyn_covered_ms = 0;
		return false;
	}
	if (xwayland_view->xwayland_surface->portwyn_host_hidden) {
		return true;
	}
	uint64_t now = monotonic_ms();
	if (!xwayland_view->portwyn_covered_ms) {
		xwayland_view->portwyn_covered_ms = now;
		if (!steam_timer) {
			steam_timer = wl_event_loop_add_timer(
				wl_display_get_event_loop(server.wl_display), recheck_steam, NULL);
		}
		if (steam_timer) {
			wl_event_source_timer_update(steam_timer, 1000);
		}
	}
	return now - xwayland_view->portwyn_covered_ms >= 1000;
}

/* The names Wine gives its windows; portwyn-window-control has the same rule. */
static bool
is_game(struct view *view)
{
	const char *id = view->app_id;
	size_t length = id ? strlen(id) : 0;
	return id && (!strncmp(id, "steam_app_", 10) || !strcmp(id, "steam_proton")
		|| (length > 4 && !strcasecmp(id + length - 4, ".exe")));
}

/* A store page beside a windowed game keeps drawing at full rate. Pause it
 * once the game has had focus for 3 s, unless the pointer is over it. */
static bool
steam_behind_game(struct view *view)
{
	static struct view *game;
	static uint64_t since;
	struct view *active = server.active_view;
	if (!active || !is_game(active)) {
		game = NULL;
		return false;
	}
	uint64_t now = monotonic_ms();
	if (active != game) {
		game = active;
		since = now;
	}
	return now - since >= 3000 && get_cursor_context().view != view;
}

/* A game's window goes straight to the screen only when proton-run left its
 * class in /run/portwyn/launch: X11 flips stalled in some games. */
void
portwyn_follow_game_scanout(void)
{
	static struct view *followed;
	struct view *view = server.active_view;
	if (view == followed || magnifier_is_enabled()) {
		return;
	}
	followed = view;
	bool direct = server.direct_scanout_enabled;
	if (!direct && view && is_game(view) && !strchr(view->app_id, '/')) {
		char path[256];
		int length = snprintf(path, sizeof(path), "/run/portwyn/launch/direct-scanout-%s",
			view->app_id);
		direct = length > 0 && (size_t)length < sizeof(path) && !access(path, F_OK);
	}
	server.scene->WLR_PRIVATE.direct_scanout = direct;
}

static void
hold_buffer(struct wlr_scene_buffer *buffer, int sx, int sy, void *data)
{
	struct wlr_scene_surface *surface = wlr_scene_surface_try_from_buffer(buffer);
	if (surface) {
		portwyn_scene_surface_hold(surface, *(bool *)data);
	}
}

static void
forget_buffer(struct wlr_scene_buffer *buffer, int sx, int sy, void *data)
{
	struct wlr_scene_surface *surface = wlr_scene_surface_try_from_buffer(buffer);
	if (surface) {
		portwyn_scene_surface_forget(surface);
	}
}

/* On the desktop and in Pop Out. */
static void
each_picture(struct view *view, wlr_scene_buffer_iterator_func_t visit, bool hold)
{
	if (view->content_tree) {
		wlr_scene_node_for_each_buffer(&view->content_tree->node, visit, &hold);
	}
	wlr_scene_node_for_each_buffer(&view->capture.scene->tree.node, visit, &hold);
}

enum picture { PICTURE_WAIT, PICTURE_BLANK, PICTURE_UNKNOWN, PICTURE_REAL };

/* One colour from top to bottom, or a third of any column white: a page Steam
 * has yet to draw. */
static bool
blank_picture(const uint32_t *pixels, uint32_t height)
{
	for (int column = 0; column < 3; column++, pixels += height) {
		uint32_t same = 0, white = 0;
		for (uint32_t y = 0; y < height; y++) {
			same += !((pixels[y] ^ pixels[0]) & 0xffffff);
			white += (pixels[y] & 0xffffff) == 0xffffff;
		}
		if ((column == 0 && same == height) || white > height / 3) {
			return true;
		}
	}
	return false;
}

static struct {
	struct view *view;
	uint32_t seq;
	uint64_t since, rest;
	struct portwyn_texture_read *read;
} look;

static void
stop_looking(void)
{
	portwyn_texture_read_destroy(look.read);
	look.read = NULL;
}

/* The answer for the latest picture that was looked at. The GPU can take a
 * while, so a later call gets the answer. One window at a time. */
static enum picture
steam_picture(struct view *view)
{
	struct xwayland_view *steam = (struct xwayland_view *)view;
	uint64_t now = monotonic_ms();
	if (look.read && look.view != view) {
		if (now - look.since < 100) {
			return PICTURE_WAIT;
		}
		stop_looking();
	}
	if (!look.read) {
		if (steam->portwyn_unreadable) {
			return PICTURE_UNKNOWN;
		}
		if (view->surface->current.seq == steam->portwyn_seq) {
			return steam->portwyn_real ? PICTURE_REAL : PICTURE_BLANK;
		}
		struct wlr_texture *texture = wlr_surface_get_texture(view->surface);
		struct wlr_linux_drm_syncobj_surface_v1_state *sync =
			wlr_linux_drm_syncobj_v1_get_surface_state(view->surface);
		bool ready = true;
		if (!texture || now < look.rest || (sync && sync->acquire_timeline
				&& wlr_drm_syncobj_timeline_check(sync->acquire_timeline,
					sync->acquire_point, 0, &ready) && !ready)) {
			return PICTURE_WAIT;
		}
		look.view = view;
		look.seq = view->surface->current.seq;
		look.since = now;
		look.read = portwyn_texture_read_start(texture);
	}
	const uint32_t *pixels = NULL;
	uint32_t height = 0;
	int done = look.read ? portwyn_texture_read_poll(look.read, &pixels, &height) : -1;
	/* A driver that waits here anyway is asked less often. */
	uint64_t end = monotonic_ms();
	if (end - now > 1) {
		look.rest = end + 50;
	}
	if (!done) {
		return PICTURE_WAIT;
	}
	steam->portwyn_seq = look.seq;
	steam->portwyn_unreadable = done < 0;
	steam->portwyn_real = done > 0 && !blank_picture(pixels, height);
	stop_looking();
	return done < 0 ? PICTURE_UNKNOWN : steam->portwyn_real ? PICTURE_REAL : PICTURE_BLANK;
}

static void
end_hold(struct view *view)
{
	struct xwayland_view *steam = (struct xwayland_view *)view;
	steam->portwyn_shown_ms = 0;
	steam->portwyn_kept_ms = monotonic_ms();
	each_picture(view, hold_buffer, false);
}

/* Steam turns its hidden window white. After a show, keep the held picture
 * until Steam has drawn. If its picture can't be read, 300 ms has to do. A game
 * that starts can hide Steam again before it has. The old picture stays at hand
 * for 3 s for that. */
static int
await_steam_picture(void *data)
{
	static struct wl_event_source *timer;
	int wait = 0;
	struct view *view;
	wl_list_for_each(view, &server.views, link) {
		struct xwayland_view *steam = (struct xwayland_view *)view;
		if (view->type != LAB_XWAYLAND_VIEW) {
			continue;
		}
		uint64_t now = monotonic_ms();
		if (steam->portwyn_kept_ms && now - steam->portwyn_kept_ms >= 3000) {
			steam->portwyn_kept_ms = 0;
			each_picture(view, forget_buffer, false);
		}
		if (!steam->portwyn_shown_ms && !steam->portwyn_kept_ms) {
			continue;
		}
		enum picture picture = view->surface ? steam_picture(view) : PICTURE_REAL;
		uint64_t passed = now - steam->portwyn_shown_ms;
		if (steam->portwyn_shown_ms && (picture == PICTURE_REAL || passed >= 1500
				|| (picture == PICTURE_UNKNOWN && passed >= 300))) {
			end_hold(view);
		}
		int next = steam->portwyn_shown_ms ? 4
			: MIN(50, 3000 - (int)(now - steam->portwyn_kept_ms));
		wait = wait ? MIN(wait, next) : next;
	}
	if (wait && !timer) {
		timer = wl_event_loop_add_timer(
			wl_display_get_event_loop(server.wl_display), await_steam_picture, NULL);
	}
	if (wait) {
		wl_event_source_timer_update(timer, wait);
	}
	return 0;
}

void portwyn_steam_input(struct wlr_surface *surface);

/* A click or key goes to the page Steam has now, so show that page. The first
 * 300 ms are for the click that brought the window up. */
void
portwyn_steam_input(struct wlr_surface *surface)
{
	struct view *view;
	wl_list_for_each(view, &server.views, link) {
		struct xwayland_view *steam = (struct xwayland_view *)view;
		if (view->type == LAB_XWAYLAND_VIEW && surface && view->surface == surface
				&& steam->portwyn_shown_ms
				&& monotonic_ms() - steam->portwyn_shown_ms >= 300) {
			end_hold(view);
		}
	}
}

static bool
is_steam(struct view *view)
{
	struct wlr_xwayland_surface *xw = view->type == LAB_XWAYLAND_VIEW
		? ((struct xwayland_view *)view)->xwayland_surface : NULL;
	return xw && view->mapped && xw->instance && !strcmp(xw->instance, "steamwebhelper")
		&& xw->class && !strcmp(xw->class, "steam");
}

/* Call before telling Steam that its window is hidden or minimized. */
static void
steam_away(struct view *view, bool away)
{
	struct xwayland_view *steam = (struct xwayland_view *)view;
	if (away == steam->portwyn_away) {
		return;
	}
	steam->portwyn_away = away;
	steam->portwyn_shown_ms = away ? 0 : monotonic_ms();
	steam->portwyn_seq = view->surface ? view->surface->current.seq : 0;
	if (away) {
		if (steam->portwyn_real) {
			each_picture(view, forget_buffer, false);
		}
		steam->portwyn_real = steam->portwyn_unreadable = false;
		if (look.view == view) {
			stop_looking();
		}
		each_picture(view, hold_buffer, true);
	} else {
		await_steam_picture(NULL);
	}
}

void
portwyn_steam_minimize(struct view *view, bool minimized)
{
	if (is_steam(view)) {
		steam_away(view, minimized
			|| ((struct xwayland_view *)view)->xwayland_surface->portwyn_host_hidden);
	}
}

/* The host lease covers every window, including Pop Out. Guest occlusion
 * alone says nothing about a detached window's visibility on the Mac.
 * Chats and dialogs pause only when nothing of them shows. Steam's menus and
 * tooltips are override-redirect, so they have no view. */
static void
set_steam_hidden(struct view *view, bool host_hidden)
{
	if (view->type != LAB_XWAYLAND_VIEW) {
		return;
	}
	struct xwayland_view *xwayland_view = (struct xwayland_view *)view;
	struct wlr_xwayland_surface *xw = xwayland_view->xwayland_surface;
	struct concealed *entry = find_concealed(view);
	bool library = !xw->parent && xw->title && !strcmp(xw->title, "Steam");
	bool steam = is_steam(view);
	bool hide = steam && (host_hidden || (entry ? entry->covered_timer != NULL
			: !xw->minimized && (steam_stays_covered(xwayland_view)
				|| (library && steam_behind_game(view)))));
	steam_away(view, hide || (steam && xw->minimized));
	if (hide != xw->portwyn_host_hidden) {
		wlr_xwayland_surface_set_host_hidden(xw, hide);
	}
}

void
portwyn_set_steam_hidden(bool hidden)
{
	all_windows_hidden = hidden;
	struct view *view;
	wl_list_for_each(view, &server.views, link) {
		set_steam_hidden(view, hidden);
	}
}

static int
occlusion_expired(void *data)
{
	struct concealed *entry = data;
	wl_event_source_remove(entry->covered_timer);
	entry->covered_timer = NULL;
	/* Xwayland can keep the surface alive after its view disappears. */
	struct view *view;
	wl_list_for_each(view, &server.views, link) {
		if (view == entry->view && view->surface == entry->surface) {
			set_steam_hidden(view, all_windows_hidden);
			break;
		}
	}
	return 0;
}

static void
occlusion(struct wl_client *client, struct wl_resource *resource,
		struct wl_resource *selected, uint32_t covered)
{
	struct view *view = find_view(selected);
	struct concealed *entry = view ? find_concealed(view) : NULL;
	if (!entry || entry->surface != view->surface || covered > 1) {
		return;
	}
	if (covered && !entry->covered_timer) {
		struct wl_event_loop *loop = wl_display_get_event_loop(server.wl_display);
		entry->covered_timer = wl_event_loop_add_timer(loop, occlusion_expired, entry);
	}
	if (entry->covered_timer) {
		if (!covered || wl_event_source_timer_update(entry->covered_timer, 3000) < 0) {
			occlusion_expired(entry);
		} else {
			set_steam_hidden(view, all_windows_hidden);
		}
	}
}

/* A Mac resize keeps the old guest origin. labwc #3439 fits new windows
 * and #3310 handles output changes. Neither runs on Pop Back. */
static void
fit_on_return(struct view *view, const struct wlr_box *original)
{
	struct wlr_box box = view->pending;
	if ((box.width == original->width && box.height == original->height)
			|| !view->mapped || !view_is_floating(view)
			|| !output_is_usable(view->output) || wlr_box_empty(&box)
			|| view_has_strut_partial(view)
			|| window_rules_get_property(view, "fixedPosition") == LAB_PROP_TRUE) {
		return;
	}
	struct wlr_box area = output_usable_area_in_layout_coords(view->output);
	struct border margin = ssd_get_margin(view->ssd);
	area.x += margin.left;
	area.y += margin.top;
	area.width -= margin.left + margin.right;
	area.height -= margin.top + margin.bottom;
	if (wlr_box_empty(&area) || wlr_box_contains_box(&area, &box)) {
		return;
	}
	if (box.width > area.width || box.height > area.height) {
		box.width = MIN(box.width, area.width);
		box.height = MIN(box.height, area.height);
		view_adjust_size(view, &box.width, &box.height);
	}
	/* A fixed-size client may still be larger. Keep its title bar reachable. */
	box.x = MAX(area.x, MIN(box.x, area.x + area.width - box.width));
	box.y = MAX(area.y, MIN(box.y, area.y + area.height - box.height));
	view_move_resize(view, box);
}

static void
conceal(struct wl_client *client, struct wl_resource *resource,
		struct wl_resource *selected, uint32_t hidden)
{
	struct view *view = find_view(selected);
	if (!view || !view->content_tree) {
		return;
	}
	struct concealed *entry = find_concealed(view);
	if (entry && (!hidden || entry->surface != view->surface)) {
		if (!hidden && entry->surface == view->surface) {
			fit_on_return(view, &entry->original);
		}
		if (entry->covered_timer) {
			occlusion_expired(entry);
		}
		concealed_remove(entry);
		entry = NULL;
	}
	if (hidden && !entry && view->surface) {
		entry = znew(*entry);
		entry->view = view;
		entry->surface = view->surface;
		entry->original = view->pending;
		entry->commit.notify = handle_concealed_commit;
		wl_signal_add(&view->surface->events.commit, &entry->commit);
		entry->surface_destroy.notify = handle_concealed_surface_destroy;
		wl_signal_add(&view->surface->events.destroy, &entry->surface_destroy);
		wl_list_insert(&concealed_views, &entry->link);
		/* A new Pop Out can precede lease cancellation. Repeated conceal
		 * requests on later window reports must not cancel a fresh lease. */
		set_steam_hidden(view, false);
	}
	hide_view(view, hidden);
}

static void
manager_resource_destroy(struct wl_resource *resource)
{
	wl_list_remove(wl_resource_get_link(resource));
}

static const struct portwyn_toplevel_capture_manager_v1_interface impl = {
	.query = query,
	.destroy = destroy,
	.move = move,
	.resize = resize,
	.capture_popup = capture_popup,
	.repaint = repaint,
	.end_move = end_move,
	.conceal = conceal,
	.occlusion = occlusion,
};

static void
bind_manager(struct wl_client *client, void *data, uint32_t version, uint32_t id)
{
	uid_t uid;
	wl_client_get_credentials(client, NULL, &uid, NULL);
	if (uid != getuid()) {
		wl_client_post_implementation_error(client, "Capture identity requires compositor owner");
		return;
	}
	struct wl_resource *resource = wl_resource_create(client,
		&portwyn_toplevel_capture_manager_v1_interface, version < 7 ? version : 7, id);
	if (!resource) {
		wl_client_post_no_memory(client);
		return;
	}
	wl_resource_set_implementation(resource, &impl, NULL, manager_resource_destroy);
	wl_list_insert(&managers, wl_resource_get_link(resource));
	struct capture_popup *popup;
	wl_list_for_each(popup, &popups, link) {
		send_popup(resource, popup);
	}
}

void
portwyn_toplevel_capture_init(void)
{
	wl_global_create(server.wl_display,
		&portwyn_toplevel_capture_manager_v1_interface, 7, NULL, bind_manager);
}
