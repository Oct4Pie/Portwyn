"""Exercise the capture compositor's placement, visibility and pacing policies."""
from pathlib import Path
import subprocess
import tempfile
import unittest


class CapturePacing(unittest.TestCase):
    def test_pop_back_fits_resized_windows_without_moving_other_windows(self):
        root = Path(__file__).resolve().parents[3]
        src = (root / 'tools/desktop/portwyn-toplevel-capture.c').read_text()
        start = src.index('static void\nfit_on_return(')
        fit = src[start:src.index('\n}', start) + 2]
        start = src.index('static bool\nfixed_x11_size(')
        fixed = src[start:src.index('\n}', start) + 2]
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / 'pop-back'
            subprocess.run(['cc', '-std=c11', '-Wall', '-Werror', '-x', 'c', '-', '-o', exe],
                           input=GEOMETRY + fixed + fit + POP_BACK, text=True, check=True)
            subprocess.run([exe], check=True)

    def test_empty_completion_does_not_arm_another_redraw(self):
        root = Path(__file__).resolve().parents[3]
        header = (root / 'tools/desktop/portwyn-labwc-capture-background-pacing.h').read_text()
        start = header.index('static bool\nportwyn_defer_frame(')
        defer = header[start:header.index('\n}', start) + 2]
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / 'output'
            subprocess.run(['cc', '-std=c11', '-Wall', '-Werror', '-x', 'c', '-', '-o', exe],
                           input=STUBS + OUTPUT + defer + COMPLETION, text=True, check=True)
            subprocess.run([exe], check=True)

    def test_steam_occlusion_does_not_change_minimize_or_capture(self):
        root = Path(__file__).resolve().parents[3]
        capture = (root / 'tools/desktop/portwyn-toplevel-capture.c').read_text()
        patch = (root / 'patches/wlroots/0011-xwm-host-hidden.patch').read_text()
        added = '\n'.join(line[1:] for line in patch.splitlines() if line.startswith('+'))
        # Skip the header declaration and exercise the implementation.
        start = added.rindex('void wlr_xwayland_surface_set_host_hidden(')
        setter = added[start:added.index('\n}', start) + 2]
        start = capture.index('/* wlroots leaves primary_output empty')
        policy = capture[start:capture.index('\nvoid\nportwyn_set_steam_hidden(', start)]
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / 'scanout'
            subprocess.run(['cc', '-std=c11', '-Wall', '-Werror', '-Wno-unused-function', '-x', 'c', '-', '-o', exe],
                           input=WINDOWS + setter + '\n' + policy.replace('/run/portwyn/launch', tmp)
                           + ONE_WINDOW + SCANOUT,
                           text=True, check=True)
            (Path(tmp) / 'direct-scanout-steam_app_42').touch()
            subprocess.run([exe], check=True)
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / 'behind-game'
            subprocess.run(['cc', '-std=c11', '-Wall', '-Werror', '-x', 'c', '-', '-o', exe],
                           input=WINDOWS + setter + '\n' + policy + ONE_WINDOW + BEHIND_GAME, text=True, check=True)
            subprocess.run([exe], check=True)
            exe = Path(tmp) / 'covered'
            subprocess.run(['cc', '-std=c11', '-Wall', '-Werror', '-x', 'c', '-', '-o', exe],
                           input=WINDOWS + setter + '\n' + policy + ONE_WINDOW + COVERED, text=True, check=True)
            subprocess.run([exe], check=True)
            exe = Path(tmp) / 'held'
            subprocess.run(['cc', '-std=c11', '-Wall', '-Werror', '-x', 'c', '-', '-o', exe],
                           input=WINDOWS + setter + '\n' + policy + ONE_WINDOW + HELD, text=True, check=True)
            subprocess.run([exe], check=True)
            exe = Path(tmp) / 'occlusion'
            subprocess.run(['cc', '-std=c11', '-Wall', '-Werror', '-x', 'c', '-', '-o', exe],
                           input=WINDOWS + setter + '\n' + policy + ONE_WINDOW + VISIBILITY, text=True, check=True)
            subprocess.run([exe], check=True)

    def test_deadlines_and_coalescing(self):
        patch = Path(__file__).resolve().parents[3] / 'patches/wlroots/0010-scene-concealed-damage.patch'
        added = '\n'.join(line[1:] for line in patch.read_text().splitlines() if line.startswith('+'))
        start = added.index('static bool portwyn_defer_capture(')
        function = added[start:added.index('\n}', start) + 2]
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / 'pacing'
            subprocess.run(['cc', '-std=c11', '-Wall', '-Werror', '-x', 'c', '-', '-o', exe],
                           input=STUBS + function + CASES, text=True, check=True)
            subprocess.run([exe], check=True)


GEOMETRY = r"""
#include <assert.h>
#include <stdbool.h>
#include <stddef.h>
#define XCB_ICCCM_SIZE_HINT_P_MIN_SIZE 1
#define XCB_ICCCM_SIZE_HINT_P_MAX_SIZE 2
typedef struct { int flags, min_width, min_height, max_width, max_height; } xcb_size_hints_t;
struct wlr_xwayland_surface { xcb_size_hints_t *size_hints; };
struct wlr_surface { struct wlr_xwayland_surface *x; };
#define wlr_xwayland_surface_try_from_wlr_surface(s) ((s)->x)
#define MIN(a,b) ((a) < (b) ? (a) : (b))
#define MAX(a,b) ((a) > (b) ? (a) : (b))
struct wlr_box { int x,y,width,height; };
struct border { int left,top,right,bottom; };
struct view {
    struct wlr_box pending, output;
    struct border ssd;
    bool mapped, floating, fixed, panel;
    int minimum, moves;
};
#define LAB_PROP_TRUE true
#define output_is_usable(out) ((out).width > 0)
#define output_usable_area_in_layout_coords(out) (out)
#define ssd_get_margin(ssd) (ssd)
#define view_is_floating(v) ((v)->floating)
#define view_has_strut_partial(v) ((v)->panel)
#define window_rules_get_property(v,k) ((v)->fixed)
static bool wlr_box_empty(struct wlr_box *b) { return b->width <= 0 || b->height <= 0; }
static bool wlr_box_contains_box(struct wlr_box *a, struct wlr_box *b) {
    return a->x <= b->x && a->y <= b->y && a->x+a->width >= b->x+b->width
        && a->y+a->height >= b->y+b->height;
}
static void view_adjust_size(struct view *v, int *w, int *h) { *w = MAX(*w, v->minimum); }
static void view_move_resize(struct view *v, struct wlr_box b) { v->moves++; v->pending=b; }
"""

POP_BACK = r"""
int main(void) {
    xcb_size_hints_t hints={3,504,357,504,357};
    struct wlr_xwayland_surface client={&hints};
    struct wlr_surface surface={&client};
    assert(fixed_x11_size(&surface));
    hints.flags=1;
    assert(!fixed_x11_size(&surface));
    hints.flags=3; hints.max_height=360;
    assert(!fixed_x11_size(&surface));
    client.size_hints=NULL;
    assert(!fixed_x11_size(&surface));
    surface.x=NULL;
    assert(!fixed_x11_size(&surface));
    struct wlr_box original = {240,108,504,357};
    struct view v = {.pending=original,.output={0,24,984,530},.mapped=true,.floating=true};
    fit_on_return(&v,&original);
    assert(!v.moves);
    v.pending=(struct wlr_box){240,108,864,486};
    fit_on_return(&v,&original);
    assert(v.moves==1 && v.pending.x==120 && v.pending.y==68 && v.pending.width==864);
    fit_on_return(&v,&original);
    assert(v.moves==1);
    v.output=(struct wlr_box){-800,28,800,400};
    v.ssd=(struct border){2,22,2,2};
    v.pending=(struct wlr_box){-200,-100,1024,720};
    v.fixed=true; fit_on_return(&v,&original); v.fixed=false;
    v.floating=false; fit_on_return(&v,&original); v.floating=true;
    v.panel=true; fit_on_return(&v,&original); v.panel=false;
    assert(v.moves==1);
    v.minimum=820;
    fit_on_return(&v,&original);
    assert(v.moves==2 && v.pending.x==-798 && v.pending.y==50);
    assert(v.pending.width==820 && v.pending.height==376);
}
"""

WINDOWS = r"""
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <strings.h>
#include <unistd.h>
enum { LAB_XWAYLAND_VIEW = 1 };
struct wlr_surface { struct { uint32_t seq; } current; };
struct output { void *wlr_output; };
struct tree { int node; };
struct view {
    int type;
    bool mapped, detached;
    const char *app_id;
    struct wlr_surface *surface;
    struct tree *content_tree;
    struct output *output;
    struct { struct scene *scene; } capture;
};
struct capture_scan { bool found, displayed; int x_min, y_min, x_max, y_max; };
static struct capture_scan scan_state;
struct scene { struct { bool direct_scanout; } WLR_PRIVATE; struct tree tree; };
static struct scene scene;
static struct {
    void *output_layout;
    struct view *active_view;
    struct scene *scene;
    struct view *grabbed_view;
    void *wl_display, *views;
    bool direct_scanout_enabled;
} server = {.scene = &scene};
static bool magnified;
static bool magnifier_is_enabled(void) { return magnified; }
static uint64_t clock_ms;
static uint64_t monotonic_ms(void) { return clock_ms; }
struct cursor_context { struct view *view; };
static struct cursor_context pointer;
static struct cursor_context get_cursor_context(void) { return pointer; }
static bool output_is_usable(struct output *o) { return o->wlr_output != NULL; }
static void scan_node(int *node, void *surface, struct capture_scan *scan) {
    *scan = scan_state;
}
static bool all_windows_hidden;
static void portwyn_set_steam_hidden(bool hidden);
struct wl_event_source { int unused; };
static struct wl_event_source timer;
static int arms;
static uint64_t due;
#define wl_display_get_event_loop(display) (display)
static struct wl_event_source *wl_event_loop_add_timer(void *loop, int (*fire)(void *), void *data) {
    return &timer;
}
static int wl_event_source_timer_update(struct wl_event_source *source, int delay) {
    arms++;
    due = clock_ms + delay;
    return 0;
}
struct wlr_xwayland_surface {
    bool minimized, withdrawn, portwyn_host_hidden;
    void *parent, *xwm;
    const char *instance, *class, *title;
};
struct xwayland_view {
    struct view base;
    struct wlr_xwayland_surface *xwayland_surface;
    uint64_t portwyn_covered_ms, portwyn_shown_ms, portwyn_kept_ms;
    uint32_t portwyn_seq;
    bool portwyn_away, portwyn_real, portwyn_unreadable;
};
struct concealed { void *covered_timer; };
static struct concealed detached;
static struct concealed *find_concealed(struct view *v) {
    return v->detached ? &detached : NULL;
}
#define wl_list_for_each(view, list, link) for (view = only; view; view = NULL)
static int writes, flushes;
#define MIN(a, b) ((a) < (b) ? (a) : (b))
struct wlr_scene_buffer { bool held; uint32_t shown, last; };
typedef void (*wlr_scene_buffer_iterator_func_t)(struct wlr_scene_buffer *, int, int, void *);
struct wlr_scene_surface { struct wlr_scene_buffer *buffer; };
static struct wlr_scene_buffer picture;
static struct wlr_scene_surface *wlr_scene_surface_try_from_buffer(struct wlr_scene_buffer *b) {
    static struct wlr_scene_surface s;
    s.buffer = b;
    return &s;
}
static struct view *only;
static void portwyn_scene_surface_forget(struct wlr_scene_surface *s) { s->buffer->last = 0; }
/* As patches/wlroots/0014, for the desktop and Pop Out alike. */
static void portwyn_scene_surface_hold(struct wlr_scene_surface *s, bool hold) {
    struct wlr_scene_buffer *b = s->buffer;
    uint32_t current = only && only->surface ? only->surface->current.seq : 0;
    if (b->held == hold) return;
    b->held = hold;
    if (hold) {
        b->shown = b->last ? b->last : current;
        b->last = 0;
    } else {
        b->last = b->shown;
        b->shown = current;
    }
}
#define wlr_scene_node_for_each_buffer(node, visit, data) visit(&picture, 0, 0, data)
struct wlr_texture { uint32_t width, height; };
struct wlr_linux_drm_syncobj_surface_v1_state { void *acquire_timeline; uint64_t acquire_point; };
static struct wlr_texture texture = {100, 50};
static struct wlr_linux_drm_syncobj_surface_v1_state sync_state = {&sync_state};
static bool blank, header_only, right_white, unready, read_fails;
static uint32_t page = 0x202020;
static int reads;
static struct wlr_texture *wlr_surface_get_texture(void *surface) { return &texture; }
static struct wlr_linux_drm_syncobj_surface_v1_state *wlr_linux_drm_syncobj_v1_get_surface_state(void *surface) {
    return &sync_state;
}
static bool wlr_drm_syncobj_timeline_check(void *timeline, uint64_t point, uint32_t flags, bool *ready) {
    *ready = !unready;
    return true;
}
/* As patches/wlroots/0014, on a GPU that takes gpu_ms. slow_start is a driver that waits at once. */
struct portwyn_texture_read { uint64_t due; uint32_t pixels[150]; };
static int gpu_ms, slow_start, open_reads;
static struct portwyn_texture_read *portwyn_texture_read_start(struct wlr_texture *t) {
    reads++;
    clock_ms += slow_start;
    if (read_fails) return NULL;
    struct portwyn_texture_read *read = calloc(1, sizeof(*read));
    open_reads++;
    assert(read && open_reads == 1);
    read->due = clock_ms + gpu_ms;
    for (uint32_t x = 0; x < 3; x++) {
        uint32_t *column = read->pixels + x * t->height;
        /* The unused byte may differ. */
        for (uint32_t y = 0; y < t->height; y++) column[y] = y << 24 | (blank || header_only ? page : 0x404040);
        for (uint32_t y = 0; y < (blank ? 0 : header_only ? 5 : 30); y++) column[y] = y;
        if (right_white && x == 2) memset(column, 255, t->height * 4);
    }
    return read;
}
static int portwyn_texture_read_poll(struct portwyn_texture_read *read, const uint32_t **pixels, uint32_t *height) {
    *pixels = read->pixels;
    *height = 50;
    return clock_ms >= read->due;
}
static void portwyn_texture_read_destroy(struct portwyn_texture_read *read) {
    open_reads -= read != NULL;
    free(read);
}
static void xsurface_set_net_wm_state(struct wlr_xwayland_surface *s) {
    writes++;
    assert(picture.held); // Before Steam is told, and until it has drawn.
}
static void xwm_schedule_flush(void *xwm) { flushes++; }
"""

ONE_WINDOW = r"""
static void portwyn_set_steam_hidden(bool hidden) { if (only) set_steam_hidden(only, hidden); }
"""

BEHIND_GAME = r"""
int main(void) {
    struct wlr_xwayland_surface x = {.instance="steamwebhelper", .class="steam", .title="Steam"};
    struct xwayland_view window = {{LAB_XWAYLAND_VIEW, true, false, "steam"}, &x};
    struct view *steam = &window.base;
    struct view game = {.app_id = "steam_app_42"}, other = {.app_id = "Game.EXE"};
    const char *desktop[] = {"steam", "firefox", ".exe", NULL};
    for (int i = 0; i < 4; i++) {
        struct view app = {.app_id = desktop[i]};
        server.active_view = &app;
        for (clock_ms = 0; clock_ms < 9000; clock_ms += 1000) set_steam_hidden(steam, false);
        assert(!x.portwyn_host_hidden);
    }
    server.active_view = &game;
    set_steam_hidden(steam, false);
    clock_ms += 2999;
    set_steam_hidden(steam, false);
    assert(!x.portwyn_host_hidden);
    clock_ms += 1;
    set_steam_hidden(steam, false);
    assert(x.portwyn_host_hidden && !x.minimized);
    pointer.view = steam;
    set_steam_hidden(steam, false);
    assert(!x.portwyn_host_hidden);
    pointer.view = NULL;
    set_steam_hidden(steam, false);
    assert(x.portwyn_host_hidden);
    server.active_view = &other;
    set_steam_hidden(steam, false);
    assert(!x.portwyn_host_hidden);
    clock_ms += 3000;
    set_steam_hidden(steam, false);
    assert(x.portwyn_host_hidden);
    server.active_view = steam;
    set_steam_hidden(steam, false);
    assert(!x.portwyn_host_hidden);
    // Chats stay live beside a game.
    server.active_view = &game;
    x.title = "Friends List";
    set_steam_hidden(steam, false);
    clock_ms += 9000;
    set_steam_hidden(steam, false);
    assert(!x.portwyn_host_hidden);
}
"""

HELD = r"""
static struct wlr_surface surface;
static struct output screen = {&screen};
static struct tree tree;
static struct scene detached_scene;
static struct wlr_xwayland_surface x = {.instance="steamwebhelper", .class="steam", .title="Steam"};
static struct xwayland_view window = {{LAB_XWAYLAND_VIEW, true, false, "steam", &surface, &tree, &screen}, &x};

static void after(int ms) { clock_ms += ms; await_steam_picture(NULL); }
static void hide_and_show(void) {
    set_steam_hidden(only, true);
    assert(picture.held && x.portwyn_host_hidden);
    surface.current.seq++;
    after(5000);
    assert(picture.held);
    set_steam_hidden(only, false);
    assert(picture.held && !x.portwyn_host_hidden);
}

int main(void) {
    only = &window.base;
    only->capture.scene = &detached_scene;
    scan_state = (struct capture_scan){true, true, 1, 1, 100, 100};
    clock_ms = 1000;
    // Neither the white picture nor an unfinished one is shown. The first real one is, at once.
    hide_and_show();
    after(100);
    assert(picture.held && !reads);
    blank = true;
    surface.current.seq++;
    after(4);
    after(4);
    assert(picture.held && reads == 1);
    blank = false;
    unready = true;
    surface.current.seq++;
    after(4);
    assert(picture.held && reads == 1);
    unready = false;
    after(4);
    assert(!picture.held);
    // A game starting: hidden, shown, and hidden for good 1.05 s later.
    hide_and_show();
    surface.current.seq++;
    after(50);
    assert(!picture.held);
    after(1000);
    set_steam_hidden(only, true);
    blank = true;
    for (int i = 0; i < 40; i++) {
        surface.current.seq += i == 1;
        after(i < 10 ? 4 : 1000);
        assert(picture.held);
    }
    set_steam_hidden(only, false);
    after(4);
    assert(picture.held);
    surface.current.seq++;
    after(4);
    assert(picture.held);
    blank = false;
    surface.current.seq++;
    after(40);
    assert(!picture.held);
    // Hidden again before Steam has drawn: still the old picture, for as long as it takes.
    hide_and_show();
    set_steam_hidden(only, true);
    surface.current.seq++;
    after(2000);
    assert(picture.held);
    // Steam never draws.
    set_steam_hidden(only, false);
    after(1499);
    assert(picture.held);
    after(1);
    assert(!picture.held);
    // Hidden again soon after a real picture: hold that one, not an older one.
    for (int i = 0; i < 3; i++) {
        hide_and_show();
        surface.current.seq++;
        after(4);
        assert(!picture.held && picture.last);
        after(500);
        surface.current.seq++;
        set_steam_hidden(only, true);
        assert(picture.shown == surface.current.seq);
        set_steam_hidden(only, false);
        surface.current.seq++;
        after(4);
    }
    // In between, Steam draws only white, a header above a white page, or a page
    // that is white on the right, and is hidden again. The picture from before the game is still there to hold.
    after(3000);
    page = 0xffffff;
    for (int half = 0; half < 3; half++) for (int gap = 1050; gap < 6000; gap += 1000) {
        blank = !half;
        header_only = half == 1;
        right_white = half == 2;
        uint32_t before = surface.current.seq;
        hide_and_show();
        assert(picture.shown == before);
        surface.current.seq++;
        after(4);
        for (int ms = 4; ms < gap; ms += 10) after(10);
        assert(picture.held == (gap < 1500));
        set_steam_hidden(only, true);
        after(9000);
        assert(picture.held && !picture.last);
        // 1.5 s for Steam to draw, then 3 s with the picture at hand.
        assert((picture.shown == before) == (gap < 4500));
        blank = header_only = right_white = false;
        set_steam_hidden(only, false);
        surface.current.seq++;
        after(4);
        assert(!picture.held && picture.shown == surface.current.seq);
        after(2990);
        assert(picture.last);
        after(10);
        assert(!picture.last);
    }
    hide_and_show();
    set_steam_hidden(only, true);
    set_steam_hidden(only, false);
    // Nothing waits for a busy GPU, and a hide doesn't look at all.
    gpu_ms = 30;
    hide_and_show();
    reads = 0;
    surface.current.seq++;
    for (int i = 0; i < 8; i++) {
        after(i ? 4 : 0);
        assert(picture.held && reads == 1);
    }
    set_steam_hidden(only, true);
    assert(!open_reads && reads == 1);
    set_steam_hidden(only, false);
    after(40);
    // What was read before the hide says nothing about the picture now.
    assert(picture.held && reads == 1);
    surface.current.seq++;
    after(4);
    after(29);
    assert(picture.held && reads == 2);
    after(1);
    assert(!picture.held && reads == 2);
    gpu_ms = 0;
    // A driver that waits all the same is asked every 50 ms.
    slow_start = 8;
    blank = true;
    hide_and_show();
    reads = 0;
    for (int i = 0; i < 100; i++) {
        surface.current.seq++;
        after(4);
    }
    assert(picture.held && reads >= 6 && reads <= 9);
    blank = false;
    slow_start = 0;
    after(50);
    surface.current.seq++;
    after(4);
    assert(!picture.held);
    after(3000);
    // The player clicks or types in the window: show what gets the click. The
    // click that brought the window up doesn't count, nor one elsewhere.
    struct wlr_surface elsewhere = {0};
    hide_and_show();
    after(299);
    portwyn_steam_input(&surface);
    assert(picture.held);
    after(1);
    portwyn_steam_input(&elsewhere);
    portwyn_steam_input(NULL);
    assert(picture.held);
    portwyn_steam_input(&surface);
    assert(!picture.held && picture.last);
    portwyn_steam_input(&surface);
    // Steam has still not drawn: the old picture is at hand for the next hide.
    uint32_t old = picture.last;
    after(4);
    set_steam_hidden(only, true);
    assert(picture.shown == old);
    set_steam_hidden(only, false);
    surface.current.seq++;
    after(4);
    assert(!picture.held);
    // Later clicks don't keep the old picture any longer.
    after(2000);
    portwyn_steam_input(&surface);
    after(1000);
    assert(!picture.last);
    // The picture can't be read: 300 ms, and no second try.
    read_fails = true;
    hide_and_show();
    reads = 0;
    surface.current.seq++;
    after(299);
    assert(picture.held);
    after(1);
    assert(!picture.held && reads == 1);
    // The next show tries again.
    read_fails = false;
    blank = true;
    hide_and_show();
    surface.current.seq++;
    after(4);
    after(1000);
    assert(picture.held && reads == 2);
    blank = false;
    surface.current.seq++;
    after(4);
    assert(!picture.held);
    // Minimized by the player while a game covers it, then restored.
    read_fails = false;
    set_steam_hidden(only, true);
    portwyn_steam_minimize(only, true);
    x.minimized = true;
    set_steam_hidden(only, false);
    after(5000);
    assert(picture.held && !x.portwyn_host_hidden);
    portwyn_steam_minimize(only, false);
    x.minimized = false;
    set_steam_hidden(only, false);
    assert(picture.held);
    surface.current.seq++;
    after(300);
    assert(!picture.held);
    portwyn_steam_minimize(only, true);
    assert(picture.held);
    portwyn_steam_minimize(only, false);
    surface.current.seq++;
    after(300);
    // Another program's picture is never held.
    x.instance = "firefox";
    portwyn_steam_minimize(only, true);
    assert(!picture.held);
    x.instance = "steamwebhelper";
    // Gone while hidden.
    hide_and_show();
    only->surface = NULL;
    only->content_tree = NULL;
    after(4);
    assert(!picture.held && !window.portwyn_shown_ms);
}
"""

COVERED = r"""
int main(void) {
    struct output screen = {&screen};
    struct tree tree = {0};
    struct wlr_xwayland_surface x = {.instance="steamwebhelper", .class="steam", .title="Friends List"};
    struct xwayland_view window = {{LAB_XWAYLAND_VIEW, true, false, "steam", &(struct wlr_surface){0}, &tree, &screen}, &x};
    struct view *view = only = &window.base;
    clock_ms = 5000;
    // Partly visible, or no picture yet.
    scan_state = (struct capture_scan){true, true, 1, 1, 100, 100};
    set_steam_hidden(view, false);
    scan_state = (struct capture_scan){false, false, 1, 1, 100, 100};
    set_steam_hidden(view, false);
    assert(!arms && !writes);
    // Covered, even with an edge off the screen. The timer hides it on a still desktop.
    scan_state = (struct capture_scan){true, false, -50, 1, 100, 100};
    set_steam_hidden(view, false);
    clock_ms += 999;
    set_steam_hidden(view, false);
    assert(arms == 1 && due == 6000 && !x.portwyn_host_hidden);
    clock_ms = due;
    recheck_steam(NULL);
    assert(x.portwyn_host_hidden && !x.minimized && writes == 1);
    // Shown at once. Short covers never hide it.
    scan_state.displayed = true;
    set_steam_hidden(view, false);
    assert(!x.portwyn_host_hidden && writes == 2);
    for (int i = 0; i < 20; i++) {
        clock_ms += 600;
        scan_state.displayed = i % 2;
        set_steam_hidden(view, false);
    }
    assert(!x.portwyn_host_hidden && writes == 2);
    // A window being moved stays live.
    scan_state.displayed = false;
    server.grabbed_view = view;
    set_steam_hidden(view, false);
    clock_ms += 5000;
    set_steam_hidden(view, false);
    assert(!x.portwyn_host_hidden);
    server.grabbed_view = NULL;
    // Home comes back while a game still covers Steam: no flash of activity.
    set_steam_hidden(view, true);
    assert(x.portwyn_host_hidden && writes == 3);
    set_steam_hidden(view, false);
    assert(x.portwyn_host_hidden && writes == 3);
    // Dialogs too, and never another program.
    x.parent = &x;
    set_steam_hidden(view, false);
    assert(x.portwyn_host_hidden && writes == 3);
    x.instance = x.class = "steam_app_42";
    set_steam_hidden(view, false);
    clock_ms += 5000;
    set_steam_hidden(view, false);
    assert(!x.portwyn_host_hidden && writes == 4);
}
"""

SCANOUT = r"""
int main(void) {
    struct view chosen = {.app_id = "steam_app_42"}, other = {.app_id = "steam_app_43"};
    struct view desktop = {.app_id = "42"};
    bool *direct = &scene.WLR_PRIVATE.direct_scanout;
    server.active_view = &other;
    portwyn_follow_game_scanout();
    assert(!*direct);
    server.active_view = &chosen;
    portwyn_follow_game_scanout();
    assert(*direct);
    server.active_view = &desktop;
    portwyn_follow_game_scanout();
    assert(!*direct);
    server.active_view = NULL;
    server.direct_scanout_enabled = true;
    portwyn_follow_game_scanout();
    server.active_view = &other;
    portwyn_follow_game_scanout();
    assert(*direct);
}
"""

VISIBILITY = r"""
int main(void) {
    struct wlr_xwayland_surface x = {.instance="steamwebhelper", .class="steam", .title="Steam"};
    struct xwayland_view window = {{LAB_XWAYLAND_VIEW, true, false}, &x};
    struct view *view = &window.base;
    clock_ms = 1000;
    set_steam_hidden(view, true);
    set_steam_hidden(view, true);
    assert(writes == 1 && x.portwyn_host_hidden && !x.minimized);
    x.minimized = true;
    set_steam_hidden(view, false);
    assert(writes == 1 && !x.portwyn_host_hidden && x.minimized);
    x.minimized = false;
    set_steam_hidden(view, true);
    view->detached = true;
    // The Mac has no visible windows, including the detached one.
    set_steam_hidden(view, true);
    assert(writes == 2 && x.portwyn_host_hidden && !x.minimized);
    // A visible helper or an expired lease cancels the hint.
    set_steam_hidden(view, false);
    assert(writes == 3 && !x.portwyn_host_hidden);
    view->detached = false;
    x.class = "steam_app_1";
    set_steam_hidden(view, true);
    x.class = "steam";
    x.instance = NULL;
    set_steam_hidden(view, true);
    x.instance = "steamwebhelper";
    view->mapped = false;
    set_steam_hidden(view, true);
    assert(writes == 3 && flushes == 3 && !x.portwyn_host_hidden);
    view->mapped = true;
    view->surface = &(struct wlr_surface){0};
    view->output = &(struct output){&x};
    view->content_tree = &(struct tree){0};
    scan_state = (struct capture_scan){true, false, 1, 1, 100, 100};
    set_steam_hidden(view, false);
    clock_ms += 1000;
    set_steam_hidden(view, false);
    set_steam_hidden(view, false);
    assert(writes == 4 && x.portwyn_host_hidden && !x.minimized);
    scan_state.displayed = true;
    set_steam_hidden(view, true);
    assert(x.portwyn_host_hidden);
    set_steam_hidden(view, false);
    assert(!x.portwyn_host_hidden);
    scan_state.displayed = false;
    view->detached = true;
    set_steam_hidden(view, false);
    assert(writes == 5 && !x.portwyn_host_hidden);
    set_steam_hidden(view, true);
    assert(writes == 6 && x.portwyn_host_hidden && !x.minimized);
    set_steam_hidden(view, false);
    assert(writes == 7 && !x.portwyn_host_hidden);
    detached.covered_timer = &x;
    set_steam_hidden(view, false);
    set_steam_hidden(view, false);
    assert(writes == 8 && x.portwyn_host_hidden && !x.minimized);
    detached.covered_timer = NULL;
    set_steam_hidden(view, true);
    assert(writes == 8 && x.portwyn_host_hidden);
    set_steam_hidden(view, false);
    assert(writes == 9 && !x.portwyn_host_hidden);
    view->detached = false;
    scan_state.found = false;
    set_steam_hidden(view, false);
    assert(writes == 9 && flushes == 9 && !x.portwyn_host_hidden);
}
"""

STUBS = r"""
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stddef.h>
#include <time.h>

struct scene_node_source {
    struct { uint32_t portwyn_refresh_mhz; } base;
    struct { void *event_loop; } output;
    void *portwyn_timer;
    int64_t portwyn_next_ns;
    bool portwyn_waiting;
};
static int64_t ns_now;
static int arms, delay_ms, fail;
#define clock_gettime(id, t) (*(t) = (struct timespec){ns_now/1000000000, ns_now%1000000000})
#define wl_event_loop_add_timer(loop, callback, src) (fail == 1 ? NULL : (src))
static int wl_event_source_timer_update(void *timer, int delay) {
    arms++;
    delay_ms = delay;
    return fail == 2 ? -1 : 0;
}
"""

OUTPUT = r"""
struct output {
    bool scene_output, magnified;
    uint64_t portwyn_last_frame_ms;
    void *portwyn_frame_timer;
};
static unsigned portwyn_pacing_hz = 10;
static int checks;
static void portwyn_follow_game_scanout(void) {}
static void portwyn_set_steam_hidden(bool hidden) { assert(!hidden); checks++; }
#define wlr_scene_output_needs_frame(scene) (scene)
#define output_wants_magnification(o) ((o)->magnified)
"""

COMPLETION = r"""
int main(void) {
    struct output o = {.scene_output=true};
    ns_now = 1000000000;
    assert(!portwyn_defer_frame(&o));
    ns_now += 16000000;
    o.scene_output = false;
    assert(!portwyn_defer_frame(&o) && !arms);
    o.scene_output = true;
    assert(portwyn_defer_frame(&o) && delay_ms == 84);
    ns_now += 84000000;
    assert(!portwyn_defer_frame(&o));
    o.scene_output = false;
    o.magnified = true;
    assert(portwyn_defer_frame(&o) && delay_ms == 100);
    portwyn_pacing_hz = 0;
    assert(!portwyn_defer_frame(&o));
    assert(!checks);
    o.scene_output = true;
    assert(!portwyn_defer_frame(&o) && checks == 1);
}
"""

CASES = r"""
int main(void) {
    struct scene_node_source s = {0};
    assert(!portwyn_defer_capture(&s) && !s.portwyn_timer);
    s.base.portwyn_refresh_mhz = 60000;
    ns_now = 1000000000;
    assert(!portwyn_defer_capture(&s));
    for (int i = 1; i <= 600; i++) {
        assert(portwyn_defer_capture(&s));
        assert(s.portwyn_waiting && (delay_ms == 16 || delay_ms == 17));
        assert(portwyn_defer_capture(&s) && arms == i);
        ns_now += delay_ms * 1000000;
        s.portwyn_waiting = false;
        assert(!portwyn_defer_capture(&s));
    }
    assert(ns_now == 11000000000LL);
    ns_now += 5000000000;
    assert(!portwyn_defer_capture(&s));  // no catch-up burst after idle
    assert(portwyn_defer_capture(&s) && delay_ms == 17);
    s.portwyn_waiting = false;
    s.base.portwyn_refresh_mhz = 0;
    assert(!portwyn_defer_capture(&s) && !s.portwyn_next_ns);
    s.base.portwyn_refresh_mhz = 120000;
    assert(!portwyn_defer_capture(&s));
    s.portwyn_timer = NULL;
    for (fail = 1; fail <= 2; fail++) {
        assert(!portwyn_defer_capture(&s) && !s.portwyn_waiting);
    }
    assert(delay_ms == 9);
}
"""
