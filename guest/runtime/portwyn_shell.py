"""Shared GTK styling and window behavior for the guest shell."""

from pathlib import Path

from gi.repository import Gdk, Gio, GLib, Gtk, GtkLayerShell

BAR_HEIGHT = 24  # labwc-waybar-top.json
# Full-screen layers; only one is open at a time, like a shell's overview and menus.
PANELS = ("org.portwyn.Apps", "org.portwyn.QuickSettings")


def load_style():
    provider = Gtk.CssProvider()
    provider.load_from_path(str(Path(__file__).with_name("portwyn-shell.css")))
    Gtk.StyleContext.add_provider_for_screen(
        Gdk.Screen.get_default(), provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)


def symbolic_icon(name):
    image = Gtk.Image.new_from_icon_name(name, Gtk.IconSize.MENU)
    image.set_pixel_size(16)
    return image


def monitor_geometry():
    display = Gdk.Display.get_default()
    return (display.get_primary_monitor() or display.get_monitor(0)).get_geometry()


def attach_panel(window, panel, *, centered, top=None):
    """Leave the bar clickable and catch outside clicks on the transparent layer."""
    window.set_decorated(False)
    window.set_resizable(False)
    window.set_skip_taskbar_hint(True)
    window.get_style_context().add_class("portwyn-overlay")
    visual = window.get_screen().get_rgba_visual()
    if visual is not None:
        window.set_visual(visual)
    if not GtkLayerShell.is_supported():
        window.set_position(Gtk.WindowPosition.CENTER)
        window.add(panel)
        if not centered:
            def place(_window):
                bounds = monitor_geometry()
                window.move(bounds.x + bounds.width - panel.get_allocated_width() - 8,
                            bounds.y + BAR_HEIGHT + 6)
            window.connect("map", place)
        window.connect("focus-out-event", lambda *_: window.destroy())
        return

    GtkLayerShell.init_for_window(window)
    GtkLayerShell.set_layer(window, GtkLayerShell.Layer.OVERLAY)
    GtkLayerShell.set_keyboard_mode(window, GtkLayerShell.KeyboardMode.ON_DEMAND)
    GtkLayerShell.set_exclusive_zone(window, -1)
    for edge in (GtkLayerShell.Edge.TOP, GtkLayerShell.Edge.BOTTOM,
                 GtkLayerShell.Edge.LEFT, GtkLayerShell.Edge.RIGHT):
        GtkLayerShell.set_anchor(window, edge, True)
    GtkLayerShell.set_margin(window, GtkLayerShell.Edge.TOP, BAR_HEIGHT)
    # The overlay child does not contribute to GtkOverlay's initial size.
    # Give GTK a drawable surface while layer-shell configures the output.
    bounds = monitor_geometry()
    window.set_default_size(bounds.width, max(1, bounds.height - BAR_HEIGHT))

    overlay = Gtk.Overlay()
    backdrop = Gtk.EventBox(visible_window=False)
    backdrop.connect("button-press-event", lambda *_: dismiss(window))
    overlay.add(backdrop)
    # The panel has its own input window so padding and gaps stay clickable
    # without hitting the backdrop.
    foreground = Gtk.EventBox(visible_window=False)
    foreground.set_halign(Gtk.Align.CENTER if centered else Gtk.Align.END)
    foreground.set_valign(Gtk.Align.CENTER if centered and top is None else Gtk.Align.START)
    if top is not None:
        # A fixed top edge keeps the panel still while its height follows a search.
        foreground.set_margin_top(top)
    elif centered:
        foreground.set_margin_bottom(BAR_HEIGHT)
    else:
        foreground.set_margin_top(6)
        foreground.set_margin_end(8)
    foreground.add(panel)
    overlay.add_overlay(foreground)
    window.add(overlay)


def dismiss(window):
    window.destroy()
    return True


def close_other_panels(application, bus=None):
    bus = bus or application.get_dbus_connection()
    if bus is None:
        return
    for other in PANELS:
        if other != application.get_application_id():
            # Never start a closed panel just to close it.
            bus.call(other, "/" + other.replace(".", "/"), "org.freedesktop.Application",
                     "ActivateAction", GLib.Variant("(sava{sv})", ("close", [], {})), None,
                     Gio.DBusCallFlags.NO_AUTO_START, 500, None, None, None)


def activate_panel(application, factory, *, toggle=True):
    windows = application.get_windows()
    if windows:
        if toggle:
            windows[0].destroy()
        else:
            windows[0].present()
        return
    close_other_panels(application)
    window = factory()
    application.add_window(window)
    window.show_all()
    if not toggle or not GtkLayerShell.is_layer_window(window):
        window.present()


def run_panel(application_id, factory, *, toggle=True):
    # The session bus serializes activations, including two launcher clicks
    # that arrive while the first process is still creating the window.
    application = Gtk.Application(application_id=application_id)
    close = Gio.SimpleAction.new("close", None)
    close.connect("activate", lambda *_: [window.destroy() for window in application.get_windows()])
    application.add_action(close)
    application.connect("startup", lambda *_: load_style())
    application.connect("activate", lambda app: activate_panel(app, factory, toggle=toggle))
    return application.run([])
