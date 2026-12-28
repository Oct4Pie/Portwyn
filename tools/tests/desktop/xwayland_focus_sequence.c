/* Run in an isolated labwc session with Xwayland (cc -o probe probe.c -lX11).
 * A Wine-style client can receive WM_TAKE_FOCUS and accept it while the
 * compositor still sees no active app. Check both sides of the transfer. */
#define _DEFAULT_SOURCE
#include <X11/Xatom.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <stdio.h>
#include <unistd.h>

static Display *display;
static Atom take_focus, protocols, active_window;

static Window open_window(Bool accepts_direct_focus, Window owner)
{
    Window w = XCreateSimpleWindow(display, DefaultRootWindow(display),
                                  5, 10, 320, 240, 0, 0, 0);
    XWMHints hints = {
        .flags = InputHint | StateHint,
        .input = accepts_direct_focus,
        .initial_state = NormalState,
    };
    XSetWMHints(display, w, &hints);
    XSetWMProtocols(display, w, &take_focus, 1);
    Atom type = XInternAtom(display, owner ? "_NET_WM_WINDOW_TYPE_DIALOG"
                                          : "_NET_WM_WINDOW_TYPE_NORMAL", False);
    XChangeProperty(display, w, XInternAtom(display, "_NET_WM_WINDOW_TYPE", False),
                    XA_ATOM, 32, PropModeReplace, (unsigned char *)&type, 1);
    if (owner) XSetTransientForHint(display, w, owner);
    XStoreName(display, w, "Focus test");
    XMapWindow(display, w);
    XFlush(display);
    return w;
}

static Window active(void)
{
    unsigned char *data = NULL;
    unsigned long count, after;
    int format;
    Atom type;
    Window result = None;
    if (XGetWindowProperty(display, DefaultRootWindow(display), active_window,
                           0, 1, False, XA_WINDOW, &type, &format, &count,
                           &after, &data) == Success &&
        type == XA_WINDOW && format == 32 && count == 1)
        result = *(Window *)data;
    if (data) XFree(data);
    return result;
}

static Bool check_focus(Window w, Bool expect_offer)
{
    int revert, offers = 0;
    Window input = None, current = None;
    for (int i = 0; i < 100; ++i) {
        usleep(10000);
        while (XPending(display)) {
            XEvent event;
            XNextEvent(display, &event);
            if (event.type == ClientMessage && event.xclient.window == w &&
                event.xclient.message_type == protocols &&
                (Atom)event.xclient.data.l[0] == take_focus) {
                XSetInputFocus(display, w, RevertToPointerRoot, CurrentTime);
                ++offers;
            }
        }
        XGetInputFocus(display, &input, &revert);
        current = active();
        if (input == w && current == w && (!expect_offer || offers)) break;
    }
    printf("window=%lx offers=%d input=%lx active=%lx\n", w, offers, input, current);
    return input == w && current == w && (!expect_offer || offers);
}

static void close_window(Window w)
{
    XUnmapWindow(display, w);
    XSync(display, False);
    usleep(60000);
    XDestroyWindow(display, w);
    XSync(display, False);
}

int main(void)
{
    display = XOpenDisplay(NULL);
    if (!display) return 2;
    take_focus = XInternAtom(display, "WM_TAKE_FOCUS", False);
    protocols = XInternAtom(display, "WM_PROTOCOLS", False);
    active_window = XInternAtom(display, "_NET_ACTIVE_WINDOW", False);

    /* Start with a real WM-issued SetInputFocus, then only accept offers.
     * Name changes make the WM issue requests without resetting its last
     * focus serial. Check throughout a full 16-bit cycle. */
    Window w = open_window(True, None);
    if (!check_focus(w, False)) return 3;
    close_window(w);
    int failed = 0;
    for (int step = 0; step <= 8; ++step) {
        w = open_window(False, None);
        if (!check_focus(w, True)) ++failed;
        if (step < 8) {
            for (int i = 0; i < 8192; ++i) {
                XStoreName(display, w, i % 2 ? "A" : "B");
                if (i % 256 == 0) {
                    XSync(display, False);
                    usleep(2500);
                }
            }
        }
        XSync(display, False);
        usleep(100000);
        close_window(w);
    }
    /* Closing the active dialog must leave its owner able to accept
     * WM_TAKE_FOCUS, even if the client answers after the dialog is gone. */
    Window owner = open_window(False, None);
    if (!check_focus(owner, True)) ++failed;
    for (int i = 0; i < 4; ++i) {
        Window dialog = open_window(False, owner);
        if (!check_focus(dialog, True)) ++failed;
        close_window(dialog);
        if (!check_focus(owner, True)) ++failed;
    }
    close_window(owner);
    XCloseDisplay(display);
    return failed ? 1 : 0;
}
