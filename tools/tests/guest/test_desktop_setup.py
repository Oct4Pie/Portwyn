"""Pure layout tests for the persistent Portwyn desktop setup helper."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()


from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
import xml.etree.ElementTree as ET


ROOT = Path(__file__).resolve().parents[3]
LOADER = SourceFileLoader(
    "portwyn_desktop_setup", str(ROOT / "guest/runtime/portwyn-desktop-setup")
)
SETUP = module_from_spec(spec_from_loader(LOADER.name, LOADER))
LOADER.exec_module(SETUP)
NS = {"o": SETUP.OPENBOX_NS_URI}


def tree_from(body: str) -> ET.ElementTree:
    return ET.ElementTree(ET.fromstring(body))


class WindowRuleTests(unittest.TestCase):
    """The X11 rule set and the shape diagnostic tools rely on."""

    def rules(self):
        config = ET.parse(ROOT / "guest/runtime/labwc-rc.xml")
        return config.findall("windowRules/windowRule")

    def test_only_steam_s_own_windows_get_a_border_and_header_drag(self):
        # Every other X11 client Portwyn ships accepts the default server
        # decoration, so a rule for it would only risk putting a titlebar on a
        # game or a popup. Steam draws its own titlebar, so it
        # gets a resize border rather than a second titlebar.
        shapes = []
        for rule in self.rules():
            if rule.get("title"):
                continue
            action = rule.find("action")
            shapes.append((rule.get("identifier"), rule.get("clientHeaderDrag"),
                           rule.get("serverDecoration"), action.get("name"),
                           action.get("decorations"), action.get("forceSSD")))
        self.assertEqual(shapes, [
            ("steam", "yes", None, "SetDecorations", "border", "yes"),
            ("steamwebhelper", "yes", None, "SetDecorations", "border", "yes"),
        ])

    def test_heroic_s_progress_window_opens_centred(self):
        # Matched by title too, so Heroic's own window keeps normal placement.
        heroic = [rule for rule in self.rules() if rule.get("title")]
        self.assertEqual(len(heroic), 1)
        self.assertEqual((heroic[0].get("identifier"), heroic[0].get("title")),
                         ("heroic", "Getting Heroic Ready"))
        action = heroic[0].find("action")
        self.assertEqual((action.get("name"), action.get("policy")), ("AutoPlace", "center"))
        launcher = (ROOT / "guest/runtime/portwyn-heroic").read_text()
        self.assertIn("WINDOW_TITLE = 'Getting Heroic Ready'", launcher)

    def test_the_header_drag_patch_is_built_into_labwc(self):
        dockerfile = (ROOT / "tools/containers/runtime-arm64.Dockerfile").read_text()
        self.assertIn("patch --fuzz=0 -p1 < /build/labwc-client-header-drag.patch",
                      dockerfile)
        patch = (ROOT / "tools/desktop/labwc-client-header-drag.patch").read_text()
        self.assertIn('"clientHeaderDrag"', patch)

    def test_no_rule_can_reach_a_game_window(self):
        for rule in self.rules():
            identifier = rule.get("identifier") or ""
            self.assertNotIn("*", identifier)
            self.assertFalse(identifier.startswith("steam_app"))

    def test_the_rules_block_stays_injectable(self):
        # Diagnostic tools add their own rules by replacing this closing tag.
        self.assertIn("</windowRules>",
                      (ROOT / "guest/runtime/labwc-rc.xml").read_text())


class SessionTests(unittest.TestCase):
    def test_desktop_apps_never_skip_cold_draws(self):
        # Chromium and Steam redraw only damaged regions; a skipped draw stayed
        # blank until hovered. Games set their mode in proton-run.
        session = (ROOT / "guest/runtime/portwyn-labwc-session").read_text()
        self.assertIn("\nexport PORTWYN_COLD_DRAW_MODE=off\n", session)
        routes = (ROOT / "guest/runtime/portwyn-title-routes").read_text()
        self.assertIn("exports['PORTWYN_COLD_DRAW_MODE'] = mode", routes)


class DockTests(unittest.TestCase):
    """The dock's pins, its generated menu wiring and its running indicator."""

    def config(self) -> str:
        return (ROOT / "guest/runtime/portwyn-dock.config").read_text()

    def pins(self) -> list[str]:
        line = next(line for line in self.config().splitlines()
                    if line.strip().startswith("pins ="))
        return [part.strip().strip('";') for part in line.split("=", 1)[1].split(",")]

    def test_every_pin_has_a_launcher_named_after_it(self):
        # sfwbar matches a pin against the compositor's app_id and launches it
        # through "<app_id>.desktop", so the two names cannot drift apart.
        pin_dir = ROOT / "guest/runtime/portwyn-dock-pins"
        for pin in self.pins():
            self.assertTrue((pin_dir / f"{pin}.desktop").is_file(), pin)

    def test_the_steam_pin_is_the_class_of_steams_windows(self):
        # Every Steam window is WM_CLASS "steamwebhelper", "steam", and the
        # compositor names X11 windows by class. Another name adds a second icon.
        self.assertIn("steam", self.pins())
        self.assertNotIn("steamwebhelper", self.pins())
        entry = (ROOT / "guest/runtime/portwyn-dock-pins/steam.desktop").read_text()
        self.assertIn("StartupWMClass=steam\n", entry)

    def test_terminal_doubles_only_its_border_on_a_native_scale_desktop(self):
        with tempfile.TemporaryDirectory() as directory:
            xterm = Path(directory) / 'xterm'
            xterm.write_text('#!/bin/sh\nwhile test "$#" -gt 0; do case "$1" in -b|-fs) echo "$1 $2";; esac; shift; done\n')
            xterm.chmod(0o755)
            source = (ROOT / 'guest/runtime/portwyn-terminal').read_text().replace('/usr/bin/xterm', str(xterm))
            for scale, border in (('', '8'), ('1', '8'), ('2', '16'), ('3', '8'), ('x', '8')):
                with self.subTest(scale=scale):
                    output = subprocess.run(['/bin/sh', '-c', source], capture_output=True, text=True, check=True,
                                            env=dict(PATH='/usr/bin:/bin', PORTWYN_X11_SCALE=scale)).stdout
                    self.assertEqual(output.splitlines(), ['-fs 10', '-b ' + border])

    def test_the_terminal_declares_one_wm_class_for_both_halves(self):
        # labwc 0.9.8 turns the WM_CLASS instance into the app_id and labwc
        # after commit d564394 takes the class, so a client whose
        # two strings differ matches the pin on only one of them.
        terminal = (ROOT / "guest/runtime/portwyn-terminal").read_text()
        self.assertIn("-class PortwynTerminal", terminal)
        self.assertIn("-name PortwynTerminal", terminal)
        self.assertIn("PortwynTerminal", self.pins())
        desktop = (ROOT / "guest/runtime/portwyn-terminal.desktop").read_text()
        self.assertIn("StartupWMClass=PortwynTerminal", desktop)

    def test_right_click_builds_the_application_menu_for_the_clicked_app(self):
        config = self.config()
        self.assertIn("action[RightClick] = AppMenu();", config)
        self.assertIn('MenuClear("portwyn-app");', config)
        self.assertIn('Config(ExecRead("/usr/local/bin/portwyn-dock-app menu "', config)
        self.assertIn('Menu("portwyn-app");', config)

    def test_an_application_id_reaches_the_helper_only_as_a_plain_word(self):
        # ExecRead splits with shell quoting without running a shell; the
        # pattern keeps a window from adding an argument of its own.
        self.assertEqual(
            self.config().count(
                'Extract(WindowInfo("appid"), "^([A-Za-z0-9][A-Za-z0-9._+-]*)$")'),
            2)

    def test_left_and_middle_click_focus_or_launch_rather_than_duplicate(self):
        config = self.config()
        self.assertIn("action[LeftClick] = Focus();", config)
        self.assertIn("action[MiddleClick] = Exec(", config)
        self.assertIn("/usr/local/bin/portwyn-dock-app new ", config)

    def test_top_taskbar_click_activates_the_selected_window(self):
        config = json.loads((ROOT / "guest/runtime/labwc-waybar-top.json").read_text())
        taskbar = config["wlr/taskbar"]
        self.assertEqual(taskbar["on-click"], "activate")
        self.assertEqual(taskbar["on-click-middle"], "close")
        self.assertEqual(taskbar["tooltip-format"], "{title}")
        self.assertEqual(taskbar["icon-size"], 16)
        self.assertIn("org.portwyn.Apps", taskbar["ignore-list"])
        self.assertIn("org.portwyn.QuickSettings", taskbar["ignore-list"])

    def test_top_bar_is_thin_exclusive_and_has_one_status_button(self):
        config = json.loads((ROOT / "guest/runtime/labwc-waybar-top.json").read_text())
        self.assertEqual(config["height"], 24)
        self.assertTrue(config["exclusive"])
        self.assertEqual(config["modules-right"], ["custom/controls"])
        self.assertFalse(config["custom/controls"]["tooltip"])
        self.assertEqual(config["clock"]["format"], "{:%a %e %b  %H:%M}")
        self.assertEqual(config["custom/menu"]["on-click"], "/usr/local/bin/portwyn-apps")

    def test_running_applications_are_marked_apart_from_pins(self):
        config = self.config()
        self.assertIn("button#taskbar_popup.running", config)
        self.assertIn("radial-gradient(circle closest-side,", config)
        self.assertIn("background-size: 4px 4px", config)

    def test_the_dock_stays_a_thin_bar(self):
        config = self.config()
        self.assertIn('edge = "bottom";', config)
        self.assertIn("min-width: 30px; min-height: 30px;", config)
        # The bar window is transparent; its child is the rounded dock.
        self.assertIn("window#portwyn-dock { background: transparent; }", config)
        self.assertIn("padding: 3px 6px;", config)


class DesktopSetupTests(unittest.TestCase):
    def test_labwc_binds_forward_and_reverse_window_switching(self):
        config = ET.parse(ROOT / "guest/runtime/labwc-rc.xml")
        actions = {
            binding.attrib["key"]: binding.find("action").attrib["name"]
            for binding in config.findall("keyboard/keybind")
        }
        self.assertEqual(actions["A-Tab"], "NextWindow")
        self.assertEqual(actions["A-S-Tab"], "PreviousWindow")
        self.assertEqual(actions["W-a"], "Execute")
        self.assertEqual(config.find('keyboard/keybind[@key="W-a"]/action').get("command"),
                         "/usr/local/bin/portwyn-apps")
        # Portwyn's window-bar Home, Windows and Close buttons send these.
        self.assertEqual(actions["W-d"], "ToggleShowDesktop")
        self.assertEqual(actions["W-w"], "ShowMenu")
        self.assertEqual(actions["A-F4"], "Close")
        # Minimise from the keyboard; Alt-Tab is the restore path because
        # labwc unminimises a view when it focuses it.
        self.assertEqual(actions["W-h"], "Iconify")

    def test_openbox_gets_window_bar_keys_once_without_replacing_user_binds(self):
        tree = tree_from(
            f'<openbox_config xmlns="{SETUP.OPENBOX_NS_URI}"><keyboard>'
            '<keybind key="A-F4"><action name="Execute"/></keybind>'
            "</keyboard></openbox_config>"
        )
        self.assertTrue(SETUP.ensure_openbox_portwyn_keybinds(tree))
        self.assertFalse(SETUP.ensure_openbox_portwyn_keybinds(tree))
        binds = {
            bind.attrib["key"]: bind.find("o:action", NS)
            for bind in tree.findall("o:keyboard/o:keybind", NS)
        }
        self.assertEqual(binds["A-F4"].attrib["name"], "Execute")
        self.assertEqual(binds["W-d"].attrib["name"], "ToggleShowDesktop")
        self.assertEqual(
            binds["W-w"].find("o:menu", NS).text, "client-list-combined-menu"
        )

    def test_first_boot_dock_items_use_current_plank_preferences_group(self):
        setup = (ROOT / "guest/runtime/portwyn-desktop-setup").read_text()
        self.assertIn('dest.write_text("[PlankDockItemPreferences]\\n"', setup)
        self.assertNotIn('dest.write_text("[PlankItemsDockItemPreferences]\\n"', setup)

    def test_status_panel_1x_keeps_logical_template(self):
        template = (ROOT / "guest/runtime/tint2rc").read_text()
        self.assertEqual(SETUP.scaled_status_panel(template, 1), template)

    def test_status_panel_2x_scales_clock_and_spacing_with_panel(self):
        template = (ROOT / "guest/runtime/tint2rc").read_text()
        panel = SETUP.scaled_status_panel(template, 2)
        for value in ("panel_size = 100% 60", "time1_font = DejaVu Sans 20",
                      "tooltip_font = DejaVu Sans 20", "clock_padding = 20 0",
                      "systray_icon_size = 36", "panel_padding = 16 6 12",
                      "execp_font = DejaVu Sans 20", "execp_padding = 16 0 8",
                      "execp_icon_w = 32", "execp_icon_h = 32"):
            self.assertIn(value, panel)
        self.assertIn("panel_items = CFSE", panel)
        self.assertIn("panel_dock = 0", panel)
        self.assertIn("panel_position = top center horizontal", panel)
        self.assertEqual(SETUP.scaled_status_panel(template, 2), panel)
        self.assertEqual(SETUP.scaled_status_panel(template, 1), template)

    def test_small_retina_mode_has_compact_bar_and_readable_icons(self):
        template = (ROOT / "guest/runtime/tint2rc").read_text()
        compact = SETUP.status_panel_for_mode(template, 2, "1288x726")
        self.assertIn("panel_size = 100% 44", compact)
        self.assertIn("time1_format = %a %H:%M", compact)
        self.assertIn("execp_icon_w = 28", compact)
        self.assertIn("execp_font = DejaVu Sans 18", compact)
        self.assertIn("panel_size = 100% 60",
                      SETUP.status_panel_for_mode(template, 2, "3024x1898"))

    def test_status_panel_rejects_untyped_scale(self):
        for scale in (0, 3, -1, "2"):
            with self.assertRaises(ValueError):
                SETUP.scaled_status_panel("", scale)

    def test_desktop_typography_and_wallpaper_contract(self):
        terminal = (ROOT / "guest/runtime/portwyn-terminal").read_text()
        desktop = (ROOT / "guest/runtime/pcmanfm-desktop.conf").read_text()
        self.assertIn('-fa "DejaVu Sans Mono"', terminal)
        self.assertIn('-fs 10', terminal)
        self.assertIn('desktop_font=DejaVu Sans 10', desktop)
        self.assertIn('wallpaper_mode=crop', desktop)
        self.assertIn('/usr/share/backgrounds/portwyn/portwyn-wallpaper.png', desktop)

    def test_only_steam_gets_forced_onscreen_without_moving_the_dock(self):
        tree = tree_from(
            '<openbox_config xmlns="http://openbox.org/3.4/rc">'
            "<margins><bottom>0</bottom></margins><applications/>"
            "</openbox_config>"
        )
        self.assertTrue(SETUP.ensure_openbox_window_safety(tree, 1))
        self.assertEqual(tree.findtext("o:margins/o:bottom", namespaces=NS), "0")
        rule = tree.find("o:applications/o:application", NS)
        self.assertIsNotNone(rule)
        self.assertEqual(rule.attrib, {"class": "steam*", "type": "normal"})
        position = rule.find("o:position", NS)
        self.assertEqual(position.get("force"), "yes")
        self.assertEqual(position.findtext("o:x", namespaces=NS), "center")
        self.assertEqual(position.findtext("o:y", namespaces=NS), "center")
        self.assertEqual(position.findtext("o:monitor", namespaces=NS), "1")
        self.assertFalse(SETUP.ensure_openbox_window_safety(tree, 1))

    def test_legacy_force_every_window_rule_is_removed(self):
        tree = tree_from(
            '<openbox_config xmlns="http://openbox.org/3.4/rc">'
            "<applications>"
            '<application name="*" class="*" type="normal">'
            '<position force="yes"><x>center</x><y>center</y><monitor>1</monitor></position>'
            "</application>"
            "</applications></openbox_config>"
        )
        self.assertTrue(SETUP.ensure_openbox_window_safety(tree, 1))
        rules = tree.findall("o:applications/o:application", NS)
        self.assertFalse(any(rule.get("class") == "*" for rule in rules))
        self.assertTrue(any(rule.get("class") == "steam*" for rule in rules))

    def test_existing_application_rules_and_user_margin_are_preserved(self):
        tree = tree_from(
            '<openbox_config xmlns="http://openbox.org/3.4/rc">'
            "<margins><bottom>96</bottom></margins><applications>"
            '<application class="MyApp"><desktop>1</desktop></application>'
            "</applications></openbox_config>"
        )
        SETUP.ensure_openbox_window_safety(tree, 1)
        self.assertEqual(tree.findtext("o:margins/o:bottom", namespaces=NS), "96")
        custom = tree.find('o:applications/o:application[@class="MyApp"]', NS)
        self.assertEqual(custom.findtext("o:desktop", namespaces=NS), "1")


if __name__ == "__main__":
    unittest.main()
