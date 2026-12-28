"""CPU tests for the real desktop helper logic; no GTK/display or services."""
from __future__ import annotations

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()


import importlib.machinery
import importlib.util
from pathlib import Path
import subprocess
import sys
import tempfile
import json
import os
import runpy
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[3]


def load_helper(name, filename):
    gtk = SimpleNamespace(Window=object)
    glib = SimpleNamespace(source_remove=Mock(), timeout_add=Mock(return_value=19),
                           idle_add=Mock(), Error=RuntimeError)
    repository = SimpleNamespace(Gtk=gtk, GLib=glib, Gdk=SimpleNamespace(),
                                 Gio=SimpleNamespace(), Pango=SimpleNamespace(), GdkPixbuf=SimpleNamespace(),
                                 GtkLayerShell=SimpleNamespace())
    with (patch.dict(sys.modules, {
              "gi": SimpleNamespace(require_version=lambda *_: None),
              "gi.repository": repository,
          }), patch.object(sys, "path", [str(ROOT / "guest/runtime"), *sys.path])):
        loader = importlib.machinery.SourceFileLoader(name, str(ROOT / "guest/runtime" / filename))
        module = importlib.util.module_from_spec(importlib.util.spec_from_loader(name, loader))
        sys.modules[name] = module
        loader.exec_module(module)
    return module


CONTROLS = load_helper("desktop_controls_fixture", "portwyn-quick-settings")
APPS = load_helper("app_catalog_fixture", "portwyn-apps")
SHELL = load_helper("shell_fixture", "portwyn_shell.py")


class Control:
    def __init__(self, handler=1):
        self.value = 50
        self.text = ""
        self.sensitive = True
        self.active = False
        self.handler = handler
        self.blocked = set()
        self.changed = Mock()

    def handler_block(self, handler):
        self.blocked.add(handler)

    def handler_unblock(self, handler):
        self.blocked.remove(handler)

    def set_value(self, value):
        self.value = value
        if self.handler not in self.blocked:
            self.changed()

    def get_value(self):
        return self.value

    def get_active(self):
        return self.active

    def set_active(self, active):
        self.active = active
        if self.handler not in self.blocked:
            self.changed()

    def set_sensitive(self, enabled):
        self.sensitive = enabled

    def set_text(self, text):
        self.text = text


def panel():
    view = object.__new__(CONTROLS.QuickSettings)
    view.controls_closed = view.controls_refreshing = False
    view.controls_refresh_timeout = 7
    view.control_revisions = {"volume": 0, "brightness": 0}
    view.control_drags = {"volume": False, "brightness": False}
    view.volume_timeout = view.brightness_timeout = 0
    view.volume_handler, view.brightness_handler, view.mute_handler = 1, 2, 3
    view.volume_scale, view.brightness_scale, view.mute = Control(1), Control(2), Control(3)
    view.volume_value, view.brightness_value = Control(), Control()
    view.brightness_card = Mock()
    view.update_mute_icon = Mock()
    view.show_internet = Mock()
    return view


class ControlTests(unittest.TestCase):
    def test_external_changes_refresh_sliders_and_mute_without_writing_back(self):
        view = panel()
        view.show_controls(dict(view.control_revisions), {"volume": (75, True), "brightness": 40})
        self.assertEqual((view.volume_scale.value, view.brightness_scale.value), (75, 40))
        self.assertTrue(view.mute.active)
        self.assertEqual(view.brightness_value.text, "40%")
        for widget in (view.volume_scale, view.brightness_scale, view.mute):
            widget.changed.assert_not_called()
        self.assertEqual(view.volume_value.text, "75%")

    def test_unavailable_service_can_recover_while_panel_stays_open(self):
        view = panel()
        revisions = dict(view.control_revisions)
        view.show_controls(revisions, {"volume": None, "brightness": None})
        self.assertFalse(view.volume_scale.sensitive)
        self.assertFalse(view.mute.sensitive)
        # Brightness the guest can't change is hidden, not shown disabled.
        view.brightness_card.hide.assert_called_once_with()
        view.show_controls(revisions, {"volume": (82, False), "brightness": 100})
        self.assertTrue(view.volume_scale.sensitive)
        self.assertTrue(view.mute.sensitive)
        view.brightness_card.show_all.assert_called_once_with()
        self.assertEqual(view.brightness_value.text, "100%")
        self.assertEqual(view.volume_value.text, "82%")

    def test_sample_started_before_an_edit_cannot_undo_it(self):
        view = panel()
        revisions = dict(view.control_revisions)
        view.control_revisions["volume"] += 1
        view.show_controls(revisions, {"volume": (20, False), "brightness": 30})
        self.assertEqual(view.volume_scale.value, 50)
        self.assertEqual(view.brightness_scale.value, 30)

    def test_pending_and_held_slider_edits_are_not_overwritten(self):
        view = panel()
        view.volume_timeout = 2
        view.control_drag("brightness", True)
        view.show_controls(dict(view.control_revisions), {"volume": (10, False), "brightness": 25})
        self.assertEqual((view.volume_scale.value, view.brightness_scale.value), (50, 50))

    def test_sampling_is_off_the_ui_thread_and_only_one_is_in_flight(self):
        view = panel()
        with (patch.object(CONTROLS.threading, "Thread") as thread,
              patch.object(CONTROLS, "mixer_state", return_value=(77, False)) as volume,
              patch.object(CONTROLS, "brightness_level", return_value=80),
              patch.object(CONTROLS.GLib, "idle_add") as idle):
            self.assertTrue(view.refresh_controls())
            self.assertTrue(view.refresh_controls())
            thread.assert_called_once()
            volume.assert_not_called()
            thread.call_args.kwargs["target"]()
            idle.assert_called_once()
            self.assertEqual(view.volume_scale.value, 50)
            callback, *args = idle.call_args.args
            callback(*args)
        self.assertEqual(view.volume_scale.value, 77)
        self.assertFalse(view.controls_refreshing)

    def test_sample_started_during_debounce_stays_stale_after_write_finishes(self):
        view = panel()
        view.volume_timeout = 4
        with (patch.object(CONTROLS.threading, "Thread") as thread,
              patch.object(CONTROLS, "mixer_state", return_value=(10, False)),
              patch.object(CONTROLS, "brightness_level", return_value=70),
              patch.object(CONTROLS.GLib, "idle_add") as idle):
            view.refresh_controls()
            thread.call_args.kwargs["target"]()
            view.volume_timeout = 0
            callback, *args = idle.call_args.args
            callback(*args)
        self.assertEqual(view.volume_scale.value, 50)
        self.assertEqual(view.brightness_scale.value, 70)

    def test_close_removes_timers_and_late_samples_do_nothing(self):
        view = panel()
        view.volume_timeout = 8
        view.brightness_timeout = 9
        with patch.object(CONTROLS.GLib, "source_remove") as remove:
            view.on_destroy()
            self.assertEqual([c.args[0] for c in remove.call_args_list], [7, 8, 9])
        self.assertFalse(view.refresh_controls())
        view.show_controls(dict(view.control_revisions), {"volume": (10, False), "brightness": 20})
        self.assertEqual((view.volume_scale.value, view.brightness_scale.value), (50, 50))

    def test_real_user_change_advances_revision_and_debounces_write(self):
        view = panel()
        view.volume_timeout = 6
        view.volume_scale.value = 65
        with (patch.object(CONTROLS.GLib, "source_remove") as remove,
              patch.object(CONTROLS.GLib, "timeout_add", return_value=12) as schedule):
            view.volume_changed(view.volume_scale)
            remove.assert_called_once_with(6)
            schedule.assert_called_once_with(120, view.apply_volume, 65)
        self.assertEqual(view.control_revisions["volume"], 1)
        self.assertEqual(view.volume_timeout, 12)
        view.mute.changed.assert_not_called()

    def test_mute_uses_the_sink_switch_and_keeps_the_slider_value(self):
        view = panel()
        view.mute.active = True
        with patch.object(CONTROLS, "command", return_value=SimpleNamespace(returncode=0)) as run:
            view.mute_changed(view.mute)
        run.assert_called_once_with("/usr/local/bin/portwyn-volume", "mute", "1")
        self.assertEqual(view.volume_scale.value, 50)
        view.update_mute_icon.assert_called_once_with(50, True)

    def test_internet_row_only_displays_connection_state(self):
        view = object.__new__(CONTROLS.QuickSettings)
        view.network_icon = Mock()
        view.network_value = Mock()
        view.network_chip = Mock()
        icon_size = SimpleNamespace(MENU=16)
        with patch.object(CONTROLS.Gtk, "IconSize", icon_size, create=True):
            view.show_internet(True)
            view.show_internet(False)
        self.assertEqual([call.args[0] for call in view.network_value.set_text.call_args_list],
                         ["Connected", "No Connection"])
        self.assertEqual([call.args[0] for call in view.network_icon.set_from_icon_name.call_args_list],
                         ["network-wired-symbolic", "network-offline-symbolic"])
        style = view.network_chip.get_style_context.return_value
        style.add_class.assert_called_once_with("on")
        style.remove_class.assert_called_once_with("on")

    def test_brightness_malformed_out_of_range_and_failed_reply_are_unavailable(self):
        for code, text in ((0, ""), (0, "bad"), (0, "19"), (0, "101"), (1, "50")):
            with self.subTest(code=code, text=text), patch.object(
                    CONTROLS, "command", return_value=subprocess.CompletedProcess([], code, text, "")):
                self.assertIsNone(CONTROLS.brightness_level())
        with patch.object(CONTROLS, "command", return_value=subprocess.CompletedProcess([], 0, "40\n", "")):
            self.assertEqual(CONTROLS.brightness_level(), 40)


class App:
    def __init__(self, identifier, name, categories="", description="", keywords=None, visible=True):
        self.identifier, self.name, self.categories = identifier, name, categories
        self.description, self.keywords, self.visible = description, keywords, visible
        self.launch = Mock()

    def get_id(self):
        return self.identifier

    def get_display_name(self):
        return self.name

    def get_categories(self):
        return self.categories

    def get_description(self):
        return self.description

    def get_keywords(self):
        return self.keywords

    def should_show(self):
        return self.visible


class CatalogTests(unittest.TestCase):
    def test_heroic_games_follow_installs_and_use_library_handoff_and_art(self):
        keys = runpy.run_path(str(ROOT / "guest/runtime/portwyn-title-key"))
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            config = home / ".config/heroic"
            install = home / "Games"
            install.mkdir()
            art = install / "goggame-123.ico"
            art.write_bytes(b"icon")
            def write(name, rows):
                path = config / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(json.dumps(rows))
            write("gog_store/installed.json", {"installed": [
                {"appName": "123", "platform": "Windows", "install_path": str(install)},
            ]})
            write("legendaryConfig/legendary/installed.json", {"Epic123": {
                "title": "Epic title", "platform": "Win32", "install_path": str(install),
            }})
            write("nile_config/nile/installed.json", [{"id": "amzn1.adg.product.123", "path": str(install)}])
            apps = APPS.visible_apps(APPS.heroic_apps(home, keys))
            self.assertEqual({app.command[-1].split("runner=")[-1] for app in apps},
                             {"gog", "legendary", "nile"})
            gog = next(app for app in apps if app.title_id == "gog-123")
            self.assertEqual(gog.art, art)
            self.assertEqual(APPS.app_category(gog), "Games")
            with patch.object(APPS.subprocess, "Popen") as launch:
                gog.launch([], None)
                launch.assert_called_once_with(
                    ("/usr/local/bin/portwyn-heroic", "start", "heroic://launch?appName=123&runner=gog"),
                    stdin=subprocess.DEVNULL, start_new_session=True)
            write("gog_store/installed.json", {"installed": []})
            self.assertEqual(len(APPS.heroic_apps(home, keys)), 2)

    def test_gallery_reuses_adapters_and_refreshes_files_without_reparsing(self):
        keys = runpy.run_path(str(ROOT / "guest/runtime/portwyn-title-key"))
        adapters = tuple(keys["adapters"]())
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            config = home / ".config/heroic"
            records = config / "gog_store/installed.json"
            records.parent.mkdir(parents=True)
            installs = home / "Games"
            installs.mkdir()
            installed = [{"appName": str(i), "platform": "Windows", "install_path": str(installs)}
                         for i in range(1, 101)]
            records.write_text(json.dumps({"installed": installed}))
            opened = []
            real_open = os.open

            def count_open(path, *args, **kw):
                if str(path) == str(records):
                    opened.append(path)
                return real_open(path, *args, **kw)

            gallery = SimpleNamespace(keys=keys, heroic_adapters=adapters, heroic=[],
                                      apps_changed=Mock(), heroic_timer=7, monitor_handler=4,
                                      app_monitor=Mock())
            title = lambda: next(app for app in gallery.heroic if app.title_id == "gog-1")
            with patch('os.open', count_open), patch.object(APPS.Path, 'home', return_value=home):
                self.assertTrue(APPS.AppCatalog.refresh_heroic(gallery))
                self.assertEqual(len(gallery.heroic), 100)
                self.assertEqual(len(opened), 1)
                self.assertIsNone(title().art)
                self.assertTrue(APPS.AppCatalog.refresh_heroic(gallery))
                self.assertEqual(len(opened), 1)  # Warm poll reads no GOG JSON.
                gallery.apps_changed.assert_called_once()
                # Artwork can arrive or disappear without a manifest rewrite.
                icon = installs / 'goggame-1.ico'
                icon.write_bytes(b'icon')
                APPS.AppCatalog.refresh_heroic(gallery)
                self.assertEqual(title().art, icon)
                icon.unlink()
                APPS.AppCatalog.refresh_heroic(gallery)
                self.assertIsNone(title().art)
                self.assertEqual(len(opened), 1)
                # Hosting files can disappear/return without a store rewrite.
                installs.rmdir()
                APPS.AppCatalog.refresh_heroic(gallery)
                self.assertEqual(gallery.heroic, [])
                installs.mkdir()
                APPS.AppCatalog.refresh_heroic(gallery)
                self.assertEqual(len(gallery.heroic), 100)
                self.assertEqual(len(opened), 1)
                # Install/uninstall or a store/cache update invalidates the cache.
                records.write_text(json.dumps({"installed": installed[:4]}))
                APPS.AppCatalog.refresh_heroic(gallery)
                self.assertEqual(len(gallery.heroic), 4)
                self.assertEqual(len(opened), 2)
                library = config / 'store_cache/gog_library.json'
                library.parent.mkdir()
                library.write_text(json.dumps({'games': [{'app_name': '1', 'title': 'New title'}]}))
                APPS.AppCatalog.refresh_heroic(gallery)
                self.assertEqual(title().name, 'New title')
                self.assertEqual(len(opened), 3)
                records.unlink()
                APPS.AppCatalog.refresh_heroic(gallery)
                self.assertEqual(gallery.heroic, [])
            with patch.object(APPS.GLib, 'source_remove') as remove_timer:
                APPS.AppCatalog.on_destroy(gallery)
                remove_timer.assert_called_once_with(gallery.heroic_timer)
                gallery.app_monitor.disconnect.assert_called_once_with(gallery.monitor_handler)

    def test_visibility_deduplication_and_stable_sort(self):
        terminal = App("portwyn-terminal.desktop", "Terminal", "System;TerminalEmulator;")
        hidden = App("hidden.desktop", "Hidden", visible=False)
        browser = App("portwyn-browser.desktop", "Browser", "Network;WebBrowser;")
        duplicate = App(terminal.identifier, "duplicate")
        internal = App("foot.desktop", "Foot")
        self.assertEqual(APPS.visible_apps([terminal, duplicate, internal, hidden, browser]),
                         [browser, terminal])

    def test_refresh_replaces_only_the_old_system_folder_shortcuts(self):
        for name in ("Files", "Downloads"):
            with self.subTest(name=name):
                suffix = "-" + name.lower() + ".desktop"
                new = App("portwyn" + suffix, name)
                profile = "previous"
                old = App(profile + suffix, name)
                old.get_filename = Mock(return_value="/usr/share/applications/" + old.identifier)
                command = f"/usr/bin/pcmanfm-qt --profile={profile}"
                if name == "Downloads":
                    command += f" /home/{profile}/Downloads"
                old.get_commandline = Mock(return_value=command)
                other = App("other.desktop", name)
                self.assertCountEqual(APPS.visible_apps([old, new, other]), [new, other])
                self.assertEqual(APPS.visible_apps([new, old]), [new])
                self.assertEqual(APPS.visible_apps([old]), [old])
                new.visible = False
                self.assertEqual(APPS.visible_apps([old, new]), [old])
                new.visible = True
                old.get_commandline.return_value = "my-file-browser"
                self.assertCountEqual(APPS.visible_apps([new, old]), [new, old])
                old.get_commandline.return_value = command
                old.get_filename.return_value = str(Path.home() / ".local/share/applications" / old.identifier)
                self.assertCountEqual(APPS.visible_apps([old, new]), [new, old])

    def test_categories_respect_game_priority_and_missing_metadata(self):
        self.assertEqual(APPS.app_category(App("steam.desktop", "Steam", "Network;Game;")), "Games")
        self.assertEqual(APPS.app_category(App("unknown.desktop", "Unknown", None)), "Other")
        self.assertEqual(APPS.app_category(SimpleNamespace()), "Other")
        self.assertEqual(APPS.app_category(App("editor.desktop", "Editor", "Development;")), "Work")

    def test_search_uses_description_keywords_and_all_words(self):
        browser = App("portwyn-browser.desktop", "Chromium", "Network;", "Browse the web",
                      ["Internet", "WWW"])
        other = App("game.desktop", "Internet Game", "Game;")
        self.assertEqual(APPS.matching_apps([browser, other], "WEB internet", "All"), [browser])
        self.assertEqual(APPS.matching_apps([browser], "PORTWYN-BROWSER", "Internet"), [browser])

    def test_search_puts_name_matches_before_keyword_matches(self):
        settings = App("portwyn-settings.desktop", "Settings", "Settings;", "",
                       ["Network", "Internet"])
        steam = App("steam.desktop", "Steam", "Game;")
        terminal = App("terminal.desktop", "Terminal", "System;")
        apps = [settings, steam, terminal]
        self.assertEqual(APPS.matching_apps(apps, "ter", "All"), [terminal, settings])
        self.assertEqual(APPS.matching_apps(apps, "", "All"), apps)

    def test_category_and_search_empty_results_are_explicit(self):
        browser = App("browser.desktop", "Browser", "Network;")
        self.assertEqual(APPS.matching_apps([browser], "  ", "All"), [browser])
        self.assertEqual(APPS.matching_apps([browser], "", "Games"), [])
        self.assertEqual(APPS.matching_apps([], "", "All"), [])

    def test_category_chips_follow_installed_apps_and_hide_without_any(self):
        browser = App("browser.desktop", "Browser", "Network;")
        game = App("game.desktop", "Game", "Game;")
        self.assertEqual(APPS.available_categories([browser, game]), ("All", "Games", "Internet"))

        catalog = object.__new__(APPS.AppCatalog)
        catalog.apps = []
        catalog.categories = ("All", "Games")
        catalog.category_name = "Games"
        old_chip = Mock()
        catalog.filters = Mock()
        catalog.filters.get_children.return_value = [old_chip]
        catalog.update_categories()
        self.assertEqual(catalog.category_name, "All")
        self.assertEqual(catalog.categories, ("All",))
        catalog.filters.remove.assert_called_once_with(old_chip)
        catalog.filters.set_visible.assert_called_once_with(False)

    def test_catalog_size_fits_the_logical_output(self):
        self.assertEqual(APPS.catalog_size(1280, 720), (1040, 616))
        self.assertEqual(APPS.catalog_size(640, 360), (550, 256))
        self.assertEqual(APPS.catalog_size(800, 480), (688, 376))

    def test_activation_uses_visible_row_reference_after_inventory_reorders(self):
        shown = App("a.desktop", "First")
        replacement = App("b.desktop", "Replacement")
        catalog = object.__new__(APPS.AppCatalog)
        catalog.apps = [replacement, shown]
        catalog.destroy = Mock()
        catalog.launch(None, SimpleNamespace(app=shown))
        shown.launch.assert_called_once_with([], None)
        replacement.launch.assert_not_called()
        catalog.destroy.assert_called_once()

    def test_enter_launches_the_first_visible_match_or_does_nothing(self):
        catalog = object.__new__(APPS.AppCatalog)
        tile = Mock()
        catalog.rows = Mock()
        catalog.rows.get_child_at_index.side_effect = [tile, None]
        catalog.launch = Mock()
        catalog.activate_first()
        catalog.activate_first()
        catalog.launch.assert_called_once_with(catalog.rows, tile)


class OverlayTests(unittest.TestCase):
    def test_activation_opens_closes_and_reopens_one_window(self):
        windows = []
        application = SimpleNamespace(get_windows=lambda: windows, add_window=windows.append,
                                      get_dbus_connection=lambda: None)
        first, second = Mock(), Mock()
        first.destroy.side_effect = windows.clear
        factory = Mock(side_effect=[first, second])
        with patch.object(SHELL.GtkLayerShell, "is_layer_window", return_value=True, create=True):
            SHELL.activate_panel(application, factory)
            self.assertEqual(windows, [first])
            first.show_all.assert_called_once()
            SHELL.activate_panel(application, factory)
            self.assertEqual(windows, [])
            factory.assert_called_once()
            SHELL.activate_panel(application, factory)
            self.assertEqual(windows, [second])
        first.destroy.assert_called_once()
        second.show_all.assert_called_once()

    def test_opening_one_overlay_closes_the_other_without_starting_it(self):
        bus = Mock()
        windows = []
        application = SimpleNamespace(get_windows=lambda: windows, add_window=windows.append,
                                      get_dbus_connection=lambda: bus,
                                      get_application_id=lambda: "org.portwyn.QuickSettings")
        with (patch.object(SHELL.GtkLayerShell, "is_layer_window", return_value=True, create=True),
              patch.object(SHELL.GLib, "Variant", lambda kind, value: (kind, value), create=True),
              patch.object(SHELL.Gio, "DBusCallFlags", SimpleNamespace(NO_AUTO_START=2), create=True)):
            SHELL.activate_panel(application, Mock(return_value=Mock()))
            windows.clear()
            SHELL.activate_panel(application, Mock(return_value=Mock()))
        self.assertEqual(bus.call.call_count, 2)
        name, path, interface, method, parameters, _reply, flags = bus.call.call_args.args[:7]
        self.assertEqual((name, path, interface, method),
                         ("org.portwyn.Apps", "/org/portwyn/Apps", "org.freedesktop.Application", "ActivateAction"))
        self.assertEqual(parameters, ("(sava{sv})", ("close", [], {})))
        self.assertEqual(flags, 2)

    def test_standalone_settings_activation_raises_the_existing_window(self):
        window = Mock()
        factory = Mock()
        SHELL.activate_panel(SimpleNamespace(get_windows=lambda: [window]), factory, toggle=False)
        factory.assert_not_called()
        window.present.assert_called_once()
        window.destroy.assert_not_called()

    def test_launchers_use_one_named_application_per_overlay(self):
        with patch.object(APPS, "run_panel", return_value=0) as run:
            self.assertEqual(APPS.main(), 0)
            run.assert_called_once_with("org.portwyn.Apps", APPS.AppCatalog)
        with (patch.object(CONTROLS, "run_panel", return_value=0) as run,
              patch.object(sys, "argv", ["portwyn-quick-settings"])):
            self.assertEqual(CONTROLS.main(), 0)
            run.assert_called_once_with("org.portwyn.QuickSettings", CONTROLS.QuickSettings)


if __name__ == "__main__":
    unittest.main()
