#!/usr/bin/env python3
"""Native control for the unsynced resize hold in patched wlroots xwm.c.

Compiles the real hold, damage, timeout and error functions against stubbed
xcb, clock and event-loop calls, then drives a resize, a slow first draw, a
drag, continuous drawing, a failed create, teardown errors and the
exclusions.
"""
import argparse
from pathlib import Path
import re
import subprocess
import tempfile

FUNCTIONS = [
    'static void xwayland_surface_set_allow_commits(',
    'static void xwayland_surface_end_sync(',
    'static int xwayland_surface_handle_sync_timeout(',
    'static bool xwm_handle_damage_error(',
    'static void xwm_handle_xcb_error(',
    'static bool xwm_handle_damage_event(',
    'static bool xwayland_surface_hold_unsynced(',
    'static void xwayland_surface_watch_damage(',
]


def extract(source, signature):
    start = source.index(signature)
    return source[start:source.index('\n}\n', start) + 3]


def define(source, name):
    return re.search(rf'^#define {name} \d+$', source, re.M).group(0)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('xwm_source', type=Path)
    args = parser.parse_args()
    source = args.xwm_source.read_text()
    configure = extract(source, 'void wlr_xwayland_surface_configure(')
    order = [configure.index(name) for name in (
        'xwayland_surface_request_sync(', 'xwayland_surface_hold_unsynced(',
        'xcb_configure_window(', 'xwayland_surface_watch_damage(')]
    assert order == sorted(order), 'hold must precede ConfigureWindow, damage must follow it'
    assert 'resize_settle_timer' not in source, 'the hold reuses sync_timer'
    destroy = extract(source, 'static void xwayland_surface_destroy(')
    assert 'xcb_damage_destroy' not in destroy, 'window destruction frees the damage object'
    unmap = extract(source, 'static void xwm_handle_unmap_notify(')
    assert unmap.index('xwayland_surface_end_sync(') < unmap.index('xwayland_surface_dissociate(')
    body = '\n'.join(extract(source, f) for f in FUNCTIONS)
    code = r'''
#include <assert.h>
#include <inttypes.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#define HAVE_XCB_ERRORS 0
#define XCB_NONE 0
#define XCB_WINDOW 3
#define XCB_CHANGE_PROPERTY 18
#define XCB_DAMAGE_NOTIFY 0
#define XCB_DAMAGE_BAD_DAMAGE 0
#define XCB_DAMAGE_REPORT_LEVEL_NON_EMPTY 3
#define XCB_PROP_MODE_REPLACE 0
#define XCB_ATOM_CARDINAL 6
enum { WLR_ERROR = 1, WLR_DEBUG = 3 };
static int errors_logged;
#define wlr_log(level, ...) ((level) == WLR_ERROR ? (void)errors_logged++ : (void)0)
enum { XWAYLAND_ALLOW_COMMITS, ATOM_LAST };
typedef struct { int unused; } xcb_connection_t;
typedef struct { unsigned int sequence; } xcb_void_cookie_t;
typedef struct { uint8_t present, major_opcode, first_event, first_error; } xcb_query_extension_reply_t;
typedef struct { uint8_t response_type; uint8_t pad; uint16_t sequence; uint32_t pad2[7]; uint32_t full_sequence; } xcb_generic_event_t;
typedef struct { uint8_t response_type, error_code; uint16_t sequence; uint32_t bad_value;
    uint16_t minor_opcode; uint8_t major_opcode, pad0; } xcb_value_error_t;
typedef struct { int16_t x, y; uint16_t width, height; } xcb_rectangle_t;
typedef struct { uint8_t response_type, level; uint16_t sequence; uint32_t drawable, damage, timestamp;
    xcb_rectangle_t area, geometry; } xcb_damage_notify_event_t;
struct wl_list { struct wl_list *prev, *next; };
#define wl_container_of(ptr, sample, member) \
    (__typeof__(sample))((char *)(ptr) - offsetof(__typeof__(*sample), member))
#define wl_list_for_each(pos, head, member) \
    for (pos = wl_container_of((head)->next, pos, member); &pos->member != (head); \
         pos = wl_container_of(pos->member.next, pos, member))
struct wl_event_source { int ms; };
struct wlr_surface { bool mapped; };
struct wlr_xwm { xcb_connection_t *xcb_conn; const xcb_query_extension_reply_t *damage;
    struct wl_list surfaces; uint32_t atoms[ATOM_LAST]; };
struct wlr_xwayland_surface { struct wlr_xwm *xwm; uint32_t window_id; struct wlr_surface *surface;
    bool override_redirect, fullscreen, sync_pending; struct wl_event_source *sync_timer;
    uint32_t resize_damage, resize_damage_sequence; int64_t resize_deadline_msec;
    bool resize_drawn, resize_settled, resize_dragging; struct wl_list link; };
static unsigned int seq = 100, next_id = 0x400000;
static int allow = -1, creates, subtracts, destroys, flushes;
static uint32_t last_damage;
static int64_t now_ms = 1000;
static int64_t get_current_time_msec(void) { return now_ms; }
static int wl_event_source_timer_update(struct wl_event_source *s, int ms) { s->ms = ms; return 0; }
static void xwm_schedule_flush(struct wlr_xwm *xwm) { (void)xwm; flushes++; }
static uint32_t xcb_generate_id(xcb_connection_t *c) { (void)c; return next_id++; }
static xcb_void_cookie_t xcb_change_property(xcb_connection_t *c, uint8_t mode, uint32_t w,
        uint32_t prop, uint32_t type, uint8_t format, uint32_t len, const void *data) {
    (void)c; (void)mode; (void)w; (void)prop; (void)type; (void)format; (void)len;
    allow = (int)*(const uint32_t *)data; return (xcb_void_cookie_t){++seq};
}
static xcb_void_cookie_t xcb_damage_create(xcb_connection_t *c, uint32_t d, uint32_t w, uint8_t level) {
    (void)c; (void)w; assert(level == XCB_DAMAGE_REPORT_LEVEL_NON_EMPTY);
    creates++; last_damage = d; return (xcb_void_cookie_t){++seq};
}
static xcb_void_cookie_t xcb_damage_subtract(xcb_connection_t *c, uint32_t d, uint32_t r, uint32_t p) {
    (void)c; (void)r; (void)p; assert(d == last_damage); subtracts++; return (xcb_void_cookie_t){++seq};
}
static xcb_void_cookie_t xcb_damage_destroy(xcb_connection_t *c, uint32_t d) {
    (void)c; assert(d == last_damage); destroys++; return (xcb_void_cookie_t){++seq};
}
static struct wlr_xwayland_surface *lookup_surface(struct wlr_xwm *xwm, uint32_t window);
static unsigned int configure_window(void) { return ++seq; }
''' + '\n'.join(define(source, name) for name in (
        'SYNC_REQUEST_TIMEOUT_MS', 'RESIZE_SETTLE_MS', 'RESIZE_DRAG_SETTLE_MS')) + '\n' + body + r'''
static struct wlr_xwayland_surface *lookup_surface(struct wlr_xwm *xwm, uint32_t window) {
    struct wlr_xwayland_surface *s;
    wl_list_for_each(s, &xwm->surfaces, link) {
        if (s->window_id == window) return s;
    }
    return NULL;
}
static bool damage_event(struct wlr_xwm *xwm, uint32_t damage, uint32_t full_sequence) {
    xcb_damage_notify_event_t ev = { .response_type = 90 + XCB_DAMAGE_NOTIFY, .damage = damage };
    xcb_generic_event_t generic;
    _Static_assert(sizeof(ev) == 32, "event size");
    __builtin_memcpy(&generic, &ev, 32);
    generic.full_sequence = full_sequence;
    return xwm_handle_damage_event(xwm, &generic);
}
static void x_error(struct wlr_xwm *xwm, uint8_t code, uint8_t major, uint16_t minor, uint32_t value) {
    xcb_value_error_t ev = { 0, code, 1, value, minor, major, 0 };
    xwm_handle_xcb_error(xwm, &ev);
}
/* A one-shot timer expiring. */
static void fire(struct wlr_xwayland_surface *s) {
    assert(s->sync_timer->ms > 0);
    s->sync_timer->ms = 0;
    xwayland_surface_handle_sync_timeout(s);
}
static bool resize(struct wlr_xwayland_surface *s) {
    bool held = xwayland_surface_hold_unsynced(s);
    unsigned int configure = configure_window();
    if (held) {
        xwayland_surface_watch_damage(s);
        assert(s->resize_damage_sequence > configure);
    }
    return held;
}
static bool released(struct wlr_xwayland_surface *s) {
    return allow == 1 && !s->sync_pending && s->resize_damage == XCB_NONE &&
        !s->resize_drawn && !s->resize_settled && !s->resize_dragging && s->sync_timer->ms == 0;
}
int main(void) {
    xcb_connection_t conn; xcb_query_extension_reply_t ext = { 1, 140, 90, 150 };
    struct wlr_xwm xwm = { &conn, &ext, { 0 }, { 0 } };
    struct wl_event_source timer = { 0 };
    struct wlr_surface surface = { true };
    struct wlr_xwayland_surface s = { &xwm, 7, &surface, false, false, false, &timer,
        0, 0, 0, false, false, false, { 0 } };
    assert(RESIZE_DRAG_SETTLE_MS < RESIZE_SETTLE_MS && RESIZE_SETTLE_MS < SYNC_REQUEST_TIMEOUT_MS);
    xwm.surfaces.next = xwm.surfaces.prev = &s.link; s.link.next = s.link.prev = &xwm.surfaces;

    /* Maximize: held; the create's own border-clip report and the resize's
       damage come before the marker: no subtract, no settle. */
    assert(resize(&s) && allow == 0 && s.sync_pending && timer.ms == SYNC_REQUEST_TIMEOUT_MS);
    assert(creates == 1 && subtracts == 1 && s.resize_damage == last_damage);
    assert(s.resize_deadline_msec == now_ms + SYNC_REQUEST_TIMEOUT_MS);
    assert(damage_event(&xwm, s.resize_damage, s.resize_damage_sequence - 1));
    assert(damage_event(&xwm, s.resize_damage, s.resize_damage_sequence - 3));
    assert(subtracts == 1 && timer.ms == SYNC_REQUEST_TIMEOUT_MS && !s.resize_drawn);
    /* The client draws: settle starts, more drawing restarts it. */
    now_ms += 5;
    assert(damage_event(&xwm, s.resize_damage, s.resize_damage_sequence) && timer.ms == RESIZE_SETTLE_MS);
    assert(subtracts == 2 && s.resize_drawn);
    now_ms += 20; timer.ms = 1;
    assert(damage_event(&xwm, s.resize_damage, seq) && timer.ms == RESIZE_SETTLE_MS);
    /* Other damage objects and other events pass through. */
    assert(damage_event(&xwm, 0x123, seq) && s.sync_pending);
    xcb_generic_event_t other = { .response_type = 22 }; assert(!xwm_handle_damage_event(&xwm, &other));
    now_ms += RESIZE_SETTLE_MS; fire(&s);
    assert(released(&s) && destroys == 1);
    /* Events still queued for the destroyed damage object are dropped. */
    int before = subtracts;
    assert(damage_event(&xwm, last_damage, seq) && subtracts == before && allow == 1);

    /* A slow first draw: nothing releases before it; drawing near the
       deadline is capped by it. */
    int64_t start = now_ms;
    assert(resize(&s) && creates == 2);
    assert(damage_event(&xwm, s.resize_damage, s.resize_damage_sequence - 1) && timer.ms == SYNC_REQUEST_TIMEOUT_MS);
    now_ms = start + 150;
    assert(damage_event(&xwm, s.resize_damage, seq) && timer.ms == RESIZE_SETTLE_MS && allow == 0);
    now_ms = start + 190;
    assert(damage_event(&xwm, s.resize_damage, seq) && timer.ms == 10);
    now_ms = start + 200; fire(&s); assert(released(&s));
    /* Never drawn: the deadline releases it. */
    start = now_ms; assert(resize(&s));
    now_ms = start + SYNC_REQUEST_TIMEOUT_MS; fire(&s); assert(released(&s));

    /* Drag: an earlier size's settle doesn't release the latest size; its
       first drawing does. */
    start = now_ms; assert(resize(&s) && creates == 4);
    assert(damage_event(&xwm, s.resize_damage, seq) && timer.ms == RESIZE_SETTLE_MS);
    uint32_t old_marker = s.resize_damage_sequence;
    now_ms = start + 10; before = subtracts;
    assert(resize(&s) && creates == 4 && subtracts == before + 1 && s.resize_dragging);
    assert(!s.resize_drawn && timer.ms == RESIZE_SETTLE_MS && allow == 0);
    /* Drawing for the earlier size: no subtract, not drawn. */
    assert(damage_event(&xwm, s.resize_damage, old_marker) && subtracts == before + 1 && !s.resize_drawn);
    now_ms = start + RESIZE_SETTLE_MS; fire(&s);
    assert(allow == 0 && s.resize_settled && timer.ms == SYNC_REQUEST_TIMEOUT_MS - RESIZE_SETTLE_MS);
    now_ms = start + 60; before = destroys;
    assert(damage_event(&xwm, s.resize_damage, seq) && released(&s) && destroys == before + 1);
    /* A drag whose latest size is drawn in time settles after the short wait. */
    start = now_ms; assert(resize(&s));
    assert(damage_event(&xwm, s.resize_damage, seq) && timer.ms == RESIZE_SETTLE_MS);
    now_ms += 10; assert(resize(&s) && s.resize_dragging);
    now_ms += 5; assert(damage_event(&xwm, s.resize_damage, seq) && timer.ms == RESIZE_DRAG_SETTLE_MS);
    now_ms += RESIZE_DRAG_SETTLE_MS; fire(&s); assert(released(&s));

    /* Drawing faster than the settle time: the deadline still releases. */
    start = now_ms; assert(resize(&s));
    for (int t = 10; t < SYNC_REQUEST_TIMEOUT_MS; t += 10) {
        now_ms = start + t;
        assert(damage_event(&xwm, s.resize_damage, seq));
        int left = SYNC_REQUEST_TIMEOUT_MS - t;
        assert(timer.ms == (left < RESIZE_SETTLE_MS ? left : RESIZE_SETTLE_MS));
    }
    now_ms = start + SYNC_REQUEST_TIMEOUT_MS; fire(&s); assert(released(&s));

    /* Sequence wrap. */
    assert(resize(&s)); s.resize_damage_sequence = 0xfffffff0u;
    assert(damage_event(&xwm, s.resize_damage, 0xffffffe0u) && !s.resize_drawn);
    assert(damage_event(&xwm, s.resize_damage, 5) && s.resize_drawn && timer.ms == RESIZE_SETTLE_MS);
    xwayland_surface_end_sync(&s); assert(released(&s));

    /* A failed create shows up as BadDamage on the marker subtract:
       release at once, without destroying the missing object. */
    int logged = errors_logged; before = destroys;
    assert(resize(&s));
    x_error(&xwm, 150 + XCB_DAMAGE_BAD_DAMAGE, ext.major_opcode, 3, s.resize_damage);
    assert(released(&s) && destroys == before && errors_logged == logged);
    /* Teardown races: no requests, no error log. */
    unsigned int requests = seq;
    x_error(&xwm, 150 + XCB_DAMAGE_BAD_DAMAGE, ext.major_opcode, 2, 0x7777);
    x_error(&xwm, XCB_WINDOW, ext.major_opcode, 1, 0x1234);
    x_error(&xwm, XCB_WINDOW, XCB_CHANGE_PROPERTY, 0, 0x1234);
    assert(seq == requests && errors_logged == logged && allow == 1);
    /* Real errors still log. */
    x_error(&xwm, XCB_WINDOW, XCB_CHANGE_PROPERTY, 0, s.window_id);
    x_error(&xwm, 2, 12, 0, 0);
    assert(errors_logged == logged + 2);

    /* Not held. */
    int toggles = creates; allow = -1;
    s.override_redirect = true; assert(!resize(&s)); s.override_redirect = false;
    s.fullscreen = true; assert(!resize(&s)); s.fullscreen = false;
    surface.mapped = false; assert(!resize(&s)); surface.mapped = true;
    s.surface = NULL; assert(!resize(&s)); s.surface = &surface;
    xwm.damage = NULL; assert(!resize(&s)); xwm.damage = &ext;
    s.sync_pending = true; assert(!resize(&s)); s.sync_pending = false; /* a sync hold */
    assert(creates == toggles && allow == -1 && !s.sync_pending);
    return 0;
}
'''
    with tempfile.TemporaryDirectory(prefix='portwyn-resize-hold-') as directory:
        root = Path(directory)
        (root/'test.c').write_text(code)
        subprocess.run(['clang', '-std=gnu11', '-Wall', '-Wextra', '-Werror', '-Wno-unused-function',
                        '-fsanitize=address,undefined', str(root/'test.c'), '-o', str(root/'test')], check=True)
        subprocess.run([str(root/'test')], check=True)
    print('RESIZE_HOLD_PASS: create report ignored, settle, slow first draw, deadline, drag needs '
          'latest size, continuous draw, wrap, failed create, teardown errors, exclusions')


if __name__ == '__main__':
    main()
