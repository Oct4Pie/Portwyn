"""Guest Settings: saved choices and the session files derived from them."""
from __future__ import annotations

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import contextlib
import importlib.machinery
import io
import importlib.util
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[3]
RUNTIME = ROOT / "guest/runtime"


def load(name, filename, stub_gi=False):
    modules = {}
    if stub_gi:
        repository = SimpleNamespace(
            Gtk=SimpleNamespace(Window=object), GLib=SimpleNamespace(), Gdk=SimpleNamespace(),
            Gio=SimpleNamespace(), GtkLayerShell=SimpleNamespace())
        modules = {"gi": SimpleNamespace(require_version=lambda *_: None),
                   "gi.repository": repository}
    with patch.dict(sys.modules, modules), patch.object(sys, "path", [str(RUNTIME), *sys.path]):
        loader = importlib.machinery.SourceFileLoader(name, str(RUNTIME / filename))
        module = importlib.util.module_from_spec(importlib.util.spec_from_loader(name, loader))
        loader.exec_module(module)
    return module


core = load("portwyn_settings_core_fixture", "portwyn_settings_core.py")
SYSTEM_RC = (RUNTIME / "labwc-rc.xml").read_text()
SYSTEM_TOP = (RUNTIME / "labwc-waybar-top.json").read_text()


def changed(**sections):
    settings = core.defaults()
    for section, values in sections.items():
        settings[section].update(values)
    return settings


class SavedSettingsTests(unittest.TestCase):
    def test_garbage_and_missing_files_give_defaults(self):
        for raw in (None, [], "x", {"clock": "on"}, {"version": "2"}):
            self.assertEqual(core.validate(raw), core.defaults())
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "settings.json"
            self.assertEqual(core.load_settings(path), core.defaults())
            path.write_text("{not json")
            self.assertEqual(core.load_settings(path), core.defaults())

    def test_only_known_keys_with_valid_values_are_kept(self):
        settings = core.validate({
            "version": 99, "future": {"x": 1},
            "clock": {"use_24h": False, "show_date": 1, "extra": True},
            "keyboard": {"layout": "de", "repeat": "no", "repeat_delay": 5000,
                         "repeat_rate": True},
            "mouse": {"scroll_factor": 1.5, "double_click": 300.4},
        })
        self.assertEqual(settings["clock"], {"use_24h": False, "show_date": True,
                                             "show_seconds": False})
        self.assertEqual(settings["keyboard"], {"layout": "de", "repeat": True,
                                                "repeat_delay": 600, "repeat_rate": 25})
        self.assertEqual(settings["mouse"], {"scroll_factor": 1.5, "double_click": 300})
        self.assertNotIn("future", settings)

    def test_layout_cannot_carry_another_variable(self):
        for layout in ("us\nLD_PRELOAD=/x", "US", "", "a" * 40, "de=x", 7):
            self.assertEqual(core.validate({"keyboard": {"layout": layout}})["keyboard"]["layout"],
                             "us")
        self.assertEqual(core.validate({"keyboard": {"layout": "nec_vndr/jp"}})
                         ["keyboard"]["layout"], "nec_vndr/jp")

    def test_save_is_versioned_atomic_and_round_trips(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "portwyn" / "settings.json"
            settings = changed(clock={"show_seconds": True}, keyboard={"layout": "fr"})
            core.save_settings({**settings, "junk": 1}, path)
            saved = json.loads(path.read_text())
            self.assertEqual(saved["version"], core.SCHEMA_VERSION)
            self.assertNotIn("junk", saved)
            self.assertEqual(core.load_settings(path), settings)
            self.assertEqual(sorted(entry.name for entry in path.parent.iterdir()),
                             ["settings.json"])

    def test_failed_write_keeps_the_old_file(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "settings.json"
            core.save_settings(core.defaults(), path)
            before = path.read_text()
            with patch.object(core.os, "replace", side_effect=OSError("full")), \
                    self.assertRaises(OSError):
                core.save_settings(changed(keyboard={"layout": "de"}), path)
            self.assertEqual(path.read_text(), before)
            self.assertEqual([entry.name for entry in path.parent.iterdir()], ["settings.json"])


class LabwcTests(unittest.TestCase):
    def test_overrides_are_added_and_the_rest_of_the_system_file_is_kept(self):
        text = core.derive_rc_xml(SYSTEM_RC, changed(
            keyboard={"repeat_delay": 300, "repeat_rate": 40},
            mouse={"scroll_factor": 0.5, "double_click": 250}))
        root = ET.fromstring(text.encode())
        self.assertEqual(root.findtext("keyboard/repeatRate"), "40")
        self.assertEqual(root.findtext("keyboard/repeatDelay"), "300")
        self.assertEqual(root.findtext("mouse/doubleClickTime"), "250")
        self.assertEqual(root.findtext("libinput/device[@category='default']/scrollFactor"), "0.5")
        # Keybinds, rules and comments survive; only new lines are added.
        self.assertEqual(len(root.findall("keyboard/keybind")),
                         len(ET.fromstring(SYSTEM_RC.encode()).findall("keyboard/keybind")))
        self.assertIn("</windowRules>", text)
        self.assertIn("<!-- New windows open centred", text)
        removed = set(SYSTEM_RC.splitlines()) - set(text.splitlines())
        self.assertEqual(removed, set())

    def test_repeat_off_is_rate_zero_and_reapplying_replaces_values(self):
        once = core.derive_rc_xml(SYSTEM_RC, changed(keyboard={"repeat": False}))
        twice = core.derive_rc_xml(once, changed(keyboard={"repeat": False}))
        self.assertEqual(once, twice)
        root = ET.fromstring(twice.encode())
        self.assertEqual([element.text for element in root.findall("keyboard/repeatRate")], ["0"])
        restored = ET.fromstring(core.derive_rc_xml(twice, core.defaults()).encode())
        self.assertEqual(restored.findtext("keyboard/repeatRate"), "25")

    def test_not_a_labwc_file_is_rejected(self):
        with self.assertRaises(ValueError):
            core.derive_rc_xml("<openbox_config/>", core.defaults())
        with self.assertRaises(ET.ParseError):
            core.derive_rc_xml("<labwc_config>", core.defaults())

    def test_environment_always_names_the_layout(self):
        self.assertEqual(core.derive_environment(None, core.defaults()), "XKB_DEFAULT_LAYOUT=us\n")
        system = "# comment\nXKB_DEFAULT_LAYOUT=gb\nXKB_DEFAULT_VARIANT=extd\nFOO=1\n"
        self.assertEqual(core.derive_environment(system, changed(keyboard={"layout": "gb"})),
                         "# comment\nXKB_DEFAULT_VARIANT=extd\nFOO=1\nXKB_DEFAULT_LAYOUT=gb\n")
        self.assertEqual(core.derive_environment(system, changed(keyboard={"layout": "de"})),
                         "# comment\nFOO=1\nXKB_DEFAULT_VARIANT=\nXKB_DEFAULT_LAYOUT=de\n")

    def system_dir(self, root: Path) -> Path:
        system = root / "system"
        system.mkdir()
        (system / "rc.xml").write_text(SYSTEM_RC)
        (system / "menu.xml").write_text("<openbox_menu/>\n")
        (system / "autostart").write_text("#!/bin/sh\n")
        return system

    def test_derived_directory_links_system_files_and_leaves_them_alone(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            system = self.system_dir(root)
            before = {entry.name: entry.read_bytes() for entry in system.iterdir()}
            output = root / "cache" / "labwc"
            output.mkdir(parents=True)
            (output / "themerc-override").write_text("stale")
            result = core.write_labwc_dir(changed(keyboard={"layout": "de"}), system, output)
            self.assertEqual(result, output)
            self.assertEqual(sorted(entry.name for entry in output.iterdir()),
                             ["autostart", "environment", "menu.xml", "rc.xml"])
            for name in ("autostart", "menu.xml"):
                self.assertEqual(os.readlink(output / name), str(system / name))
            self.assertFalse((output / "rc.xml").is_symlink())
            self.assertIn("XKB_DEFAULT_LAYOUT=de", (output / "environment").read_text())
            self.assertEqual({entry.name: entry.read_bytes() for entry in system.iterdir()}, before)
            # Running it again (every session start) is stable.
            core.write_labwc_dir(changed(keyboard={"layout": "de"}), system, output)
            self.assertEqual(os.readlink(output / "autostart"), str(system / "autostart"))

    def test_broken_or_missing_system_files_fail_so_the_session_uses_them_directly(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            system = self.system_dir(root)
            (system / "rc.xml").write_text("<labwc_config>")
            with self.assertRaises(ET.ParseError):
                core.write_labwc_dir(core.defaults(), system, root / "out")
            with self.assertRaises(OSError):
                core.write_labwc_dir(core.defaults(), root / "missing", root / "out")

    def test_reconfigure_signals_only_a_real_compositor(self):
        with patch.object(core.os, "kill") as kill, \
                patch.object(core.Path, "read_text", return_value="labwc\n"):
            self.assertTrue(core.reconfigure_labwc({"LABWC_PID": "42"}))
            kill.assert_called_once_with(42, signal.SIGHUP)
        with patch.object(core.os, "kill") as kill, \
                patch.object(core.Path, "read_text", return_value="bash\n"), \
                patch.object(core.subprocess, "run", side_effect=OSError):
            self.assertFalse(core.reconfigure_labwc({"LABWC_PID": "42"}))
            kill.assert_not_called()


class TopBarTests(unittest.TestCase):
    def test_clock_formats(self):
        clock = core.defaults()["clock"]
        self.assertEqual(core.clock_format(clock), "{:%a %e %b  %H:%M}")
        self.assertEqual(core.clock_format({**clock, "use_24h": False}), "{:%a %e %b  %I:%M %p}")
        self.assertEqual(core.clock_format({"use_24h": True, "show_date": False,
                                            "show_seconds": True}), "{:%H:%M:%S}")
        self.assertEqual(core.clock_format({"use_24h": False, "show_date": False,
                                            "show_seconds": True}), "{:%I:%M:%S %p}")

    def test_defaults_match_the_system_bar(self):
        system = json.loads(SYSTEM_TOP)
        derived = json.loads(core.derive_waybar_top(SYSTEM_TOP, core.defaults()))
        self.assertEqual(derived, system)

    def test_seconds_tick_every_second_and_nothing_else_changes(self):
        system = json.loads(SYSTEM_TOP)
        derived = json.loads(core.derive_waybar_top(
            SYSTEM_TOP, changed(clock={"show_seconds": True, "show_date": False})))
        self.assertEqual(derived["clock"]["format"], "{:%H:%M:%S}")
        self.assertEqual(derived["clock"]["interval"], 1)
        self.assertEqual({key: value for key, value in derived.items() if key != "clock"},
                         {key: value for key, value in system.items() if key != "clock"})
        with self.assertRaises(ValueError):
            core.derive_waybar_top('{"modules-center": []}', core.defaults())

    def test_session_apply_replaces_a_stale_bar_and_falls_back_on_errors(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            system = root / "system"
            system.mkdir()
            (system / "rc.xml").write_text(SYSTEM_RC)
            bar = root / "top.json"
            bar.write_text("stale")
            with patch.object(core, "waybar_top_path", return_value=bar), \
                    patch.object(core, "labwc_dir", return_value=root / "labwc"), \
                    patch.object(core, "SYSTEM_WAYBAR_TOP", root / "missing.json"), \
                    patch.object(core, "SYSTEM_LABWC", system):
                with contextlib.redirect_stderr(io.StringIO()) as errors:
                    self.assertEqual(core.apply_session(core.defaults()), root / "labwc")
            self.assertIn("top bar unchanged", errors.getvalue())
            self.assertFalse(bar.exists())

    def test_reload_signals_only_our_bars_for_this_config(self):
        with tempfile.TemporaryDirectory() as temporary:
            proc = Path(temporary)
            config = Path("/home/portwyn/.cache", "portwyn/waybar-top.json")
            for pid, argv in ((10, ["waybar", "-c", str(config)]),
                              (11, ["/usr/bin/waybar", "-c", "/etc/xdg/waybar/portwyn-top.json"]),
                              (12, ["python3", "waybar", str(config)])):
                (proc / str(pid)).mkdir()
                (proc / str(pid) / "cmdline").write_bytes(
                    b"\0".join(part.encode() for part in argv) + b"\0")
            (proc / "self").mkdir()
            with patch.object(core.os, "kill") as kill:
                self.assertEqual(core.reload_waybar(config, proc), 1)
            kill.assert_called_once_with(10, signal.SIGUSR2)


class ParserTests(unittest.TestCase):
    def test_evdev_layouts_come_from_the_layout_section_sorted_by_name(self):
        text = ("! model\n  pc105  Generic 105-key PC\n\n! layout\n  us              English (US)\n"
                "  de              German\n  ara             Arabic\n  nec_vndr/jp     Japanese (PC-98)\n"
                "\n! variant\n  chr             us: Cherokee\n")
        self.assertEqual(core.parse_evdev_layouts(text), [
            ("ara", "Arabic"), ("us", "English (US)"), ("de", "German"),
            ("nec_vndr/jp", "Japanese (PC-98)")])
        self.assertEqual(core.keyboard_layouts(Path("/nonexistent")), [("us", "English (US)")])

    def test_os_release_meminfo_and_resolver(self):
        release = core.parse_os_release(
            'PRETTY_NAME="Debian GNU/Linux 13 (trixie)"\nNAME="Debian GNU/Linux"\nID=debian\n# x\n')
        self.assertEqual(release["PRETTY_NAME"], "Debian GNU/Linux 13 (trixie)")
        self.assertEqual(release["ID"], "debian")
        self.assertEqual(core.parse_meminfo_total("MemTotal:        8135680 kB\nMemFree: 1 kB\n"),
                         8135680 * 1024)
        self.assertIsNone(core.parse_meminfo_total("MemFree: 1 kB\n"))
        self.assertEqual(core.parse_resolv_conf(
            "# generated\nnameserver 10.0.2.3\nnameserver 1.1.1.1\nnameserver 10.0.2.3\nsearch x\n"),
            ["10.0.2.3", "1.1.1.1"])

    def test_resolution_is_logical_size_and_scale(self):
        self.assertEqual(core.format_resolution(1428, 803, 2), "1428 × 803 at 200%")

    def test_usage_uses_decimal_units(self):
        self.assertEqual(core.format_usage(12_400_000_000, 64_000_000_000),
                         "12.4 GB of 64.0 GB used")
        self.assertEqual(core.format_size(2_000_000_000_000), "2.0 TB")
        self.assertEqual(core.format_size(5_000_000), "5 MB")
        used, total = core.disk_usage("/")
        self.assertTrue(0 < used <= total)

    def test_volume_and_device_lists(self):
        self.assertEqual(core.parse_wpctl_volume("Volume: 0.45\n"), (45, False))
        self.assertEqual(core.parse_wpctl_volume("Volume: 1.30 [MUTED]"), (100, True))
        self.assertIsNone(core.parse_wpctl_volume("Error: no default source"))
        sources = json.dumps([
            {"name": "alsa_input.virtio", "description": "Microphone", "monitor_of_sink": None},
            {"name": "alsa_output.virtio.monitor", "description": "Monitor",
             "monitor_of_sink": "alsa_output.virtio"},
            {"name": "other", "description": "", "monitor_of_sink": "n/a"},
            {"description": "nameless"}])
        self.assertEqual(core.parse_pactl_devices(sources, inputs=True),
                         [("alsa_input.virtio", "Microphone"), ("other", "other")])
        sinks = json.dumps([{"name": "alsa_output.virtio", "description": "Speakers"}])
        self.assertEqual(core.parse_pactl_devices(sinks, inputs=False),
                         [("alsa_output.virtio", "Speakers")])
        self.assertEqual(core.parse_pactl_devices("not json", inputs=False), [])

    def test_time_zone_follows_tz_then_localtime(self):
        self.assertEqual(core.time_zone({"TZ": "America/New_York"}), "America/New York")
        self.assertEqual(core.time_zone({"TZ": ":Europe/Berlin"}), "Europe/Berlin")
        self.assertIsNone(core.time_zone({"TZ": "../../etc/passwd x"}))
        with tempfile.TemporaryDirectory() as temporary:
            link = Path(temporary) / "localtime"
            link.symlink_to("/usr/share/zoneinfo/Asia/Tokyo")
            self.assertEqual(core.time_zone({}, link), "Asia/Tokyo")
            self.assertIsNone(core.time_zone({}, Path(temporary) / "none"))

    def test_runtime_build_reads_the_signed_manifest(self):
        with tempfile.TemporaryDirectory() as temporary:
            manifest = Path(temporary) / "runtime-manifest.toml"
            manifest.write_text('schema_version = 1\n[components.guest-control]\nversion = "0.1.0"\n'
                                'source_repository = "urn:portwyn:source"\n'
                                'source_revision = "70c427539dcabc"\n')
            self.assertEqual(core.runtime_build(manifest), "70c42753")
            manifest.write_text("schema_version = 1\n")
            self.assertIsNone(core.runtime_build(manifest))
            self.assertIsNone(core.runtime_build(Path(temporary) / "none"))


class WallpaperTests(unittest.TestCase):
    def test_arcade_uses_the_preferred_connected_desktop_mode(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for i, status in enumerate(("disconnected", "connected")):
                connector = root / f"card0-Virtual-{i}"
                connector.mkdir()
                (connector / "status").write_text(status + "\n")
                (connector / "modes").write_text("1280x800\n")
            modes = connector / "modes"
            with patch.object(core, "ARCADE_TALL", RUNTIME / core.ARCADE_TALL.name):
                for size in ("1280x800", "2560x1600", "1440x900"):
                    modes.write_text(size + "\n3840x2160\n")
                    self.assertEqual(core.arcade_wallpaper(root), core.ARCADE_TALL)
                for size in ("1280x720", "2560x1440", "2560x1080", "", "0x0"):
                    modes.write_text(size + "\n1280x800\n")
                    self.assertEqual(core.arcade_wallpaper(root), core.ARCADE_WIDE)
            with patch.object(core, "ARCADE_TALL", root / "missing.png"):
                modes.write_text("2560x1600\n")
                self.assertEqual(core.arcade_wallpaper(root), core.ARCADE_WIDE)

    def test_fit_only_switches_between_the_two_supplied_pictures(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            user = root / "personal/settings.conf"
            system = root / "system.conf"
            wide, tall = (RUNTIME / name.name for name in (core.ARCADE_WIDE, core.ARCADE_TALL))
            original = f"[Desktop]\nWallpaper={wide}\nWallpaperMode=zoom\nBgColor=#000\n"
            system.write_text(original)
            with patch.object(core, "pcmanfm_settings_paths", return_value=(user, system)), \
                    patch.object(core, "ARCADE_WIDE", wide), patch.object(core, "ARCADE_TALL", tall), \
                    patch.object(core, "arcade_wallpaper", return_value=wide) as choice:
                core.fit_desktop_wallpaper()
                self.assertFalse(user.exists())
                choice.return_value = tall
                core.fit_desktop_wallpaper()
                self.assertEqual(user.read_text(), original.replace(str(wide), str(tall)))
                with patch.object(core, "atomic_write") as write:
                    core.fit_desktop_wallpaper()
                    write.assert_not_called()
                choice.return_value = wide
                core.fit_desktop_wallpaper()
                self.assertEqual(user.read_text(), original)
                for path in ("/mine/portwyn-wallpaper.png", "/mine/colour-123456.png", ""):
                    custom = original.replace(str(wide), path)
                    user.write_text(custom)
                    core.fit_desktop_wallpaper()
                    self.assertEqual(user.read_text(), custom)
                self.assertEqual(system.read_text(), original)

    def test_reads_and_replaces_only_the_wallpaper_lines(self):
        system = (RUNTIME / "pcmanfm-qt-settings.conf").read_text()
        self.assertEqual(core.pcmanfm_wallpaper(system),
                         "/usr/share/backgrounds/portwyn/portwyn-wallpaper.png")
        updated = core.set_pcmanfm_wallpaper(system, "/home/portwyn/p.jpg", "zoom")
        self.assertEqual(core.pcmanfm_wallpaper(updated), "/home/portwyn/p.jpg")
        self.assertIn("WallpaperMode=zoom\n", updated)
        self.assertEqual(set(system.splitlines()) - set(updated.splitlines()),
                         {"WallpaperMode=stretch",
                          "Wallpaper=/usr/share/backgrounds/portwyn/portwyn-wallpaper.png"})
        self.assertEqual(core.set_pcmanfm_wallpaper("[System]\nA=1\n", "/a.png", "stretch"),
                         "[System]\nA=1\n\n[Desktop]\nWallpaper=/a.png\nWallpaperMode=stretch\n")
        self.assertEqual(core.set_pcmanfm_wallpaper("[Desktop]\nBgColor=#000\n\n[FolderView]\nMode=icon\n",
                                                    "/a.png", "zoom"),
                         "[Desktop]\nBgColor=#000\nWallpaper=/a.png\nWallpaperMode=zoom\n\n"
                         "[FolderView]\nMode=icon\n")

    def test_running_desktop_takes_the_change_over_its_command(self):
        with patch.object(core, "desktop_running", return_value=True), \
                patch.object(core.subprocess, "run",
                             return_value=SimpleNamespace(returncode=0)) as run:
            self.assertTrue(core.set_wallpaper("/a.png", "zoom"))
        self.assertEqual(run.call_args.args[0], ["pcmanfm-qt", "--profile=portwyn",
                                                 "--set-wallpaper=/a.png", "--wallpaper-mode=zoom"])

    def test_without_a_desktop_the_saved_settings_change(self):
        with tempfile.TemporaryDirectory() as temporary:
            user = Path(temporary) / "user/settings.conf"
            system = Path(temporary) / "system.conf"
            system.write_text("[Desktop]\nWallpaper=/old.png\nWallpaperMode=stretch\n")
            with patch.object(core, "desktop_running", return_value=False), \
                    patch.object(core, "pcmanfm_settings_paths", return_value=(user, system)):
                self.assertTrue(core.set_wallpaper("/new.png", "zoom"))
            self.assertEqual(core.pcmanfm_wallpaper(user.read_text()), "/new.png")
            self.assertIn("/old.png", system.read_text())


class SessionTests(unittest.TestCase):
    def test_apply_needs_no_display_and_reports_fallback(self):
        with tempfile.TemporaryDirectory() as temporary:
            env = {**os.environ, "HOME": temporary, "XDG_CONFIG_HOME": temporary,
                   "XDG_CACHE_HOME": temporary}
            env.pop("WAYLAND_DISPLAY", None)
            result = subprocess.run([sys.executable, str(RUNTIME / "portwyn-settings"), "--apply"],
                                    capture_output=True, text=True, timeout=30, env=env)
            if Path("/etc/xdg/labwc/rc.xml").exists():
                self.skipTest("host has a labwc config")
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertEqual(result.stdout, "")
            self.assertIn("using system desktop files", result.stderr)
            self.assertNotIn("Traceback", result.stderr)

    def labwc_choice(self, helper_body):
        source = (RUNTIME / "portwyn-labwc-session").read_text()
        snippet = source.split("    labwc_config=/etc/xdg/labwc\n", 1)[1].split(
            "    $labwc_command", 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            helper = root / "portwyn-settings"
            helper.write_text("#!/bin/sh\n" + helper_body)
            helper.chmod(0o755)
            (root / "derived").mkdir()
            (root / "derived/rc.xml").write_text("<labwc_config/>")
            script = ("set -eu\ntimeout() { shift; \"$@\"; }\n"
                      f"log={root / 'log'}\nexport ROOT={root}\nlabwc_config=/etc/xdg/labwc\n"
                      + snippet.replace("/usr/local/bin/portwyn-settings", str(helper))
                      + 'echo "$labwc_config"\n')
            result = subprocess.run(["/bin/sh"], input=script, capture_output=True, text=True,
                                    timeout=10)
            self.assertEqual(result.returncode, 0, result.stderr)
            return result.stdout.strip().replace(str(root), "ROOT")

    def test_session_uses_the_derived_config_only_when_it_was_written(self):
        self.assertEqual(self.labwc_choice('echo "$ROOT/derived"\n'), "ROOT/derived")
        self.assertEqual(self.labwc_choice('echo "$ROOT/derived"\nexit 1\n'), "/etc/xdg/labwc")
        self.assertEqual(self.labwc_choice('echo "$ROOT/empty"\n'), "/etc/xdg/labwc")
        self.assertEqual(self.labwc_choice('exit 0\n'), "/etc/xdg/labwc")

    def test_top_bar_uses_the_generated_config_when_present(self):
        source = (RUNTIME / "labwc-autostart").read_text()
        snippet = "\n".join(source.split("top_bar_config=", 1)[1].split("\n", 2)[:2]) + "\n"
        for present, expected in ((True, "generated"), (False, "/etc/xdg/waybar/portwyn-top.json")):
            with tempfile.TemporaryDirectory() as temporary:
                generated = Path(temporary) / "portwyn/waybar-top.json"
                if present:
                    generated.parent.mkdir()
                    generated.write_text("{}")
                result = subprocess.run(
                    ["/bin/sh", "-eu"], input="top_bar_config=" + snippet + 'echo "$top_bar_config"\n',
                    capture_output=True, text=True, timeout=30,
                    env={**os.environ, "XDG_CACHE_HOME": temporary})
                self.assertEqual(result.returncode, 0, result.stderr)
                output = result.stdout.strip()
                self.assertEqual("generated" if output == str(generated) else output, expected)

    def test_launchers_open_the_settings_app(self):
        desktop = (RUNTIME / "portwyn-settings.desktop").read_text()
        self.assertIn("\nExec=/usr/local/bin/portwyn-settings\n", desktop)
        controls = load("quick_settings_fixture", "portwyn-quick-settings", stub_gi=True)
        with patch.object(controls.os, "execv", side_effect=SystemExit(0)) as execv, \
                patch.object(sys, "argv", ["portwyn-quick-settings", "--settings"]):
            with self.assertRaises(SystemExit):
                controls.main()
        execv.assert_called_once_with("/usr/local/bin/portwyn-settings",
                                      ["/usr/local/bin/portwyn-settings"])

    def test_settings_button_opens_the_app_and_closes_the_panel(self):
        controls = load("quick_settings_fixture", "portwyn-quick-settings", stub_gi=True)
        panel = SimpleNamespace(destroy=Mock())
        with patch.object(controls.subprocess, "Popen") as popen:
            controls.QuickSettings.open_settings(panel, None)
        self.assertEqual(popen.call_args.args[0], ["/usr/local/bin/portwyn-settings"])
        panel.destroy.assert_called_once()


class PackagingTests(unittest.TestCase):
    def test_arcade_exports_ship_with_the_desktop(self):
        builder = (ROOT / "scripts/build-runtime-guest").read_text()
        seed = (ROOT / "tools/build/verify_desktop_seed.py").read_text()
        for path, height in ((core.ARCADE_WIDE, 2160), (core.ARCADE_TALL, 2400)):
            with (RUNTIME / path.name).open("rb") as image:
                self.assertEqual(image.read(8), b"\x89PNG\r\n\x1a\n")
                image.seek(16)
                self.assertEqual(int.from_bytes(image.read(4), "big"), 3840)
                self.assertEqual(int.from_bytes(image.read(4), "big"), height)
            self.assertIn(f'"$stage{path}"', builder)
            self.assertIn(f'"{path.name}": "{path}"', seed)

    def test_new_files_are_installed_and_listed(self):
        builder = (ROOT / "scripts/build-runtime-guest").read_text()
        seed = (ROOT / "tools/build/verify_desktop_seed.py").read_text()
        for name in ("portwyn-settings", "portwyn_settings_core.py"):
            self.assertIn(f"        /usr/local/bin/{name} \\\n", builder)
            self.assertIn(f'"$project_dir/guest/runtime/{name}" \\\n', builder)
            self.assertIn(f'"{name}": "/usr/local/bin/{name}"', seed)
        self.assertIn('"$stage/usr/local/bin/portwyn-settings"', builder)
        self.assertIn("portwyn_network.py portwyn_settings_core.py; do", builder)


if __name__ == "__main__":
    unittest.main()
