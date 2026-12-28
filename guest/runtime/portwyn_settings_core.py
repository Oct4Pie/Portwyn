"""Guest Settings: saved choices, the session files built from them, and
read-only system facts. No GTK, so the session can apply settings before
the compositor starts."""

from __future__ import annotations

import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET

SCHEMA_VERSION = 1
SYSTEM_LABWC = Path("/etc/xdg/labwc")
SYSTEM_WAYBAR_TOP = Path("/etc/xdg/waybar/portwyn-top.json")
BACKGROUNDS = Path("/usr/share/backgrounds/portwyn")
ARCADE_WIDE = BACKGROUNDS / "portwyn-wallpaper.png"
ARCADE_TALL = BACKGROUNDS / "portwyn-wallpaper-16-10.png"
EVDEV_LIST = Path("/usr/share/X11/xkb/rules/evdev.lst")
RUNTIME_MANIFEST = Path("/usr/local/share/portwyn/runtime-manifest.toml")
GENERATED_LABWC_FILES = ("rc.xml", "environment")

LAYOUT_PATTERN = re.compile(r"[a-z][a-z0-9_/-]{0,31}")
# (minimum, maximum, default)
RANGES = {
    ("keyboard", "repeat_delay"): (150, 1000, 600),
    ("keyboard", "repeat_rate"): (5, 50, 25),
    ("mouse", "scroll_factor"): (0.25, 3.0, 1.0),
    ("mouse", "double_click"): (200, 900, 400),
}
DEFAULTS = {
    "clock": {"use_24h": True, "show_date": True, "show_seconds": False},
    "keyboard": {"layout": "us", "repeat": True, "repeat_delay": 600, "repeat_rate": 25},
    "mouse": {"scroll_factor": 1.0, "double_click": 400},
}
TEXT_SIZES = (("Small", 0.9), ("Default", 1.0), ("Large", 1.15), ("Larger", 1.3))


def config_home() -> Path:
    return Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")


def cache_home() -> Path:
    return Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")


def settings_path() -> Path:
    return config_home() / "portwyn" / "settings.json"


def labwc_dir() -> Path:
    return cache_home() / "portwyn" / "labwc"


def waybar_top_path() -> Path:
    return cache_home() / "portwyn" / "waybar-top.json"


def wallpaper_dir() -> Path:
    data = Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share")
    return data / "portwyn" / "wallpapers"


# Saved choices

def defaults() -> dict:
    return json.loads(json.dumps(DEFAULTS))


def validate(raw: object) -> dict:
    """Known keys with valid values; everything else falls back to defaults."""
    settings = defaults()
    if not isinstance(raw, dict):
        return settings
    for section, values in settings.items():
        given = raw.get(section)
        if not isinstance(given, dict):
            continue
        for key, default in values.items():
            value = given.get(key)
            if isinstance(default, bool):
                if isinstance(value, bool):
                    values[key] = value
            elif (section, key) in RANGES:
                low, high, _ = RANGES[(section, key)]
                if isinstance(value, (int, float)) and not isinstance(value, bool) \
                        and low <= value <= high:
                    values[key] = type(default)(round(value, 2) if isinstance(default, float)
                                                else round(value))
            elif key == "layout":
                if isinstance(value, str) and LAYOUT_PATTERN.fullmatch(value):
                    values[key] = value
    return settings


def load_settings(path: Path | None = None) -> dict:
    try:
        raw = json.loads((path or settings_path()).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        raw = None
    return validate(raw)


def atomic_write(path: Path, text: str, mode: int = 0o644) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    handle, temporary = tempfile.mkstemp(prefix=f".{path.name}.", dir=path.parent)
    try:
        with os.fdopen(handle, "w", encoding="utf-8") as stream:
            stream.write(text)
            stream.flush()
            os.fsync(stream.fileno())
        os.chmod(temporary, mode)
        os.replace(temporary, path)
    except BaseException:
        try:
            os.unlink(temporary)
        except OSError:
            pass
        raise


def save_settings(settings: dict, path: Path | None = None) -> dict:
    clean = validate(settings)
    atomic_write(path or settings_path(),
                 json.dumps({"version": SCHEMA_VERSION, **clean}, indent=2, sort_keys=True) + "\n")
    return clean


# labwc

def _child(parent: ET.Element, depth: int, tag: str,
           attributes: dict | None = None) -> ET.Element:
    """An existing child, or a new one indented like its siblings."""
    for element in parent.findall(tag):
        if all(element.get(name) == value for name, value in (attributes or {}).items()):
            return element
    element = ET.Element(tag, attributes or {})
    inner, outer = "\n" + "  " * (depth + 1), "\n" + "  " * depth
    if len(parent):
        parent[-1].tail, element.tail = inner, parent[-1].tail or outer
    else:
        parent.text, element.tail = inner, outer
    parent.append(element)
    return element


def derive_rc_xml(system_text: str, settings: dict) -> str:
    """The system rc.xml with the player's keyboard and mouse choices."""
    parser = ET.XMLParser(target=ET.TreeBuilder(insert_comments=True))
    root = ET.fromstring(system_text, parser=parser)
    if root.tag != "labwc_config":
        raise ValueError("not a labwc configuration")
    keyboard, mouse = settings["keyboard"], settings["mouse"]
    keyboard_element = _child(root, 0, "keyboard")
    # A repeat rate of 0 turns key repeat off.
    _child(keyboard_element, 1, "repeatRate").text = str(
        keyboard["repeat_rate"] if keyboard["repeat"] else 0)
    _child(keyboard_element, 1, "repeatDelay").text = str(keyboard["repeat_delay"])
    _child(_child(root, 0, "mouse"), 1, "doubleClickTime").text = str(mouse["double_click"])
    device = _child(_child(root, 0, "libinput"), 1, "device", {"category": "default"})
    _child(device, 2, "scrollFactor").text = f"{mouse['scroll_factor']:g}"
    text = '<?xml version="1.0" encoding="UTF-8"?>\n' + ET.tostring(root, encoding="unicode") + "\n"
    ET.fromstring(text.encode("utf-8"))
    return text


def derive_environment(system_text: str | None, settings: dict) -> str:
    """labwc keeps variables across reconfigure, so always name the layout."""
    lines, system_layout, system_variant = [], None, False
    for line in (system_text or "").splitlines():
        key, _, value = line.partition("=")
        if key.strip() == "XKB_DEFAULT_LAYOUT":
            system_layout = value.strip()
            continue
        if key.strip() == "XKB_DEFAULT_VARIANT":
            system_variant = True
        lines.append(line)
    layout = settings["keyboard"]["layout"]
    if system_variant and layout != system_layout:
        # The system's variant belongs to its own layout.
        lines = [line for line in lines if line.partition("=")[0].strip() != "XKB_DEFAULT_VARIANT"]
        lines.append("XKB_DEFAULT_VARIANT=")
    lines.append(f"XKB_DEFAULT_LAYOUT={layout}")
    return "\n".join(lines).strip("\n") + "\n"


def write_labwc_dir(settings: dict, system_dir: Path | None = None,
                    output: Path | None = None) -> Path:
    """Generated rc.xml and environment; links to every other system file."""
    system_dir = system_dir or SYSTEM_LABWC
    output = output or labwc_dir()
    system_rc = (system_dir / "rc.xml").read_text(encoding="utf-8")
    try:
        system_environment = (system_dir / "environment").read_text(encoding="utf-8")
    except FileNotFoundError:
        system_environment = None
    generated = {
        "rc.xml": derive_rc_xml(system_rc, settings),
        "environment": derive_environment(system_environment, settings),
    }
    output.mkdir(parents=True, exist_ok=True)
    system_names = {entry.name for entry in system_dir.iterdir()}
    for entry in output.iterdir():
        if entry.name not in generated and entry.name not in system_names:
            if entry.is_symlink() or entry.is_file():
                entry.unlink()
    for name in sorted(system_names - set(generated)):
        link = output / name
        target = system_dir / name
        if link.is_symlink() and os.readlink(link) == str(target):
            continue
        temporary = output / f".{name}.link"
        if temporary.is_symlink() or temporary.exists():
            temporary.unlink()
        os.symlink(target, temporary)
        os.replace(temporary, link)
    for name, text in generated.items():
        atomic_write(output / name, text)
    return output


def reconfigure_labwc(environ: dict | None = None) -> bool:
    environ = os.environ if environ is None else environ
    pid = environ.get("LABWC_PID", "")
    if pid.isdigit():
        try:
            if Path(f"/proc/{pid}/comm").read_text().strip() == "labwc":
                os.kill(int(pid), signal.SIGHUP)
                return True
        except OSError:
            pass
    try:
        return subprocess.run(["labwc", "--reconfigure"], capture_output=True,
                              timeout=3, check=False).returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False


# Top bar

def clock_format(clock: dict) -> str:
    time = "%H:%M" if clock["use_24h"] else "%I:%M"
    if clock["show_seconds"]:
        time += ":%S"
    if not clock["use_24h"]:
        time += " %p"
    return "{:" + ("%a %e %b  " if clock["show_date"] else "") + time + "}"


def derive_waybar_top(system_text: str, settings: dict) -> str:
    config = json.loads(system_text)
    clock = config.get("clock")
    if not isinstance(clock, dict):
        raise ValueError("top bar has no clock")
    clock["format"] = clock_format(settings["clock"])
    if settings["clock"]["show_seconds"]:
        clock["interval"] = 1
    return json.dumps(config, indent=2, ensure_ascii=False) + "\n"


def write_waybar_top(settings: dict, system_path: Path | None = None,
                     output: Path | None = None) -> Path:
    system_path = system_path or SYSTEM_WAYBAR_TOP
    output = output or waybar_top_path()
    atomic_write(output, derive_waybar_top(system_path.read_text(encoding="utf-8"), settings))
    return output


def user_processes(name: str, proc: Path = Path("/proc")):
    """(pid, argv) of this user's processes whose program is `name`."""
    uid = os.getuid()
    for entry in proc.iterdir():
        if not entry.name.isdigit():
            continue
        try:
            if entry.stat().st_uid != uid:
                continue
            argv = [os.fsdecode(part) for part in
                    (entry / "cmdline").read_bytes().split(b"\0") if part]
        except OSError:
            continue
        if argv and Path(argv[0]).name == name:
            yield int(entry.name), argv


def reload_waybar(config: Path, proc: Path = Path("/proc")) -> int:
    """SIGUSR2 makes each of our bars that reads this config reload it."""
    signalled = 0
    for pid, argv in user_processes("waybar", proc):
        if str(config) in argv:
            try:
                os.kill(pid, signal.SIGUSR2)
                signalled += 1
            except OSError:
                pass
    return signalled


def apply_session(settings: dict | None = None) -> Path:
    """Session start: rebuild the derived files; print the labwc directory.
    A stale bar config would hide system updates, so drop it first."""
    settings = settings if settings is not None else load_settings()
    try:
        waybar_top_path().unlink()
    except FileNotFoundError:
        pass
    try:
        write_waybar_top(settings)
    except (OSError, ValueError) as error:
        print(f"portwyn-settings: top bar unchanged: {error}", file=sys.stderr)
    try:
        fit_desktop_wallpaper()
    except (OSError, UnicodeError) as error:
        print(f"portwyn-settings: wallpaper unchanged: {error}", file=sys.stderr)
    return write_labwc_dir(settings)


# Keyboard layouts

def parse_evdev_layouts(text: str) -> list[tuple[str, str]]:
    layouts = []
    in_layouts = False
    for line in text.splitlines():
        if line.startswith("!"):
            in_layouts = line.strip() == "! layout"
            continue
        if in_layouts and line.strip():
            parts = line.split(None, 1)
            if len(parts) == 2 and LAYOUT_PATTERN.fullmatch(parts[0]):
                layouts.append((parts[0], parts[1].strip()))
    return sorted(layouts, key=lambda item: item[1].casefold())


def keyboard_layouts(path: Path | None = None) -> list[tuple[str, str]]:
    path = path or EVDEV_LIST
    try:
        layouts = parse_evdev_layouts(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError):
        layouts = []
    return layouts or [("us", "English (US)")]


# Sound

VOLUME_PATTERN = re.compile(r"Volume: ([0-9]+(?:\.[0-9]+)?)( \[MUTED\])?")


def parse_wpctl_volume(text: str) -> tuple[int, bool] | None:
    match = VOLUME_PATTERN.fullmatch(text.strip())
    if not match:
        return None
    return round(min(1.0, float(match[1])) * 100), bool(match[2])


def parse_pactl_devices(text: str, inputs: bool) -> list[tuple[str, str]]:
    """(name, description) of real devices; monitors of outputs are not inputs."""
    try:
        devices = json.loads(text)
    except ValueError:
        return []
    found = []
    for device in devices if isinstance(devices, list) else []:
        if not isinstance(device, dict) or not isinstance(device.get("name"), str):
            continue
        name = device["name"]
        if inputs:
            monitor = device.get("monitor_of_sink")
            if name.endswith(".monitor") or (isinstance(monitor, str) and monitor not in ("", "n/a")):
                continue
        description = device.get("description")
        found.append((name, description if isinstance(description, str) and description else name))
    return found


# Wallpaper (pcmanfm-qt draws the desktop)

def pcmanfm_settings_paths() -> tuple[Path, Path]:
    return (config_home() / "pcmanfm-qt/portwyn/settings.conf",
            Path("/etc/xdg/pcmanfm-qt/portwyn/settings.conf"))


def pcmanfm_wallpaper(text: str) -> str | None:
    section = None
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            section = stripped[1:-1]
        elif section == "Desktop" and stripped.startswith("Wallpaper="):
            return stripped.split("=", 1)[1] or None
    return None


def set_pcmanfm_wallpaper(text: str, path: str, mode: str | None) -> str:
    """Update the picture in [Desktop], preserving the mode if unspecified."""
    values = {"Wallpaper": path}
    if mode is not None:
        values["WallpaperMode"] = mode
    lines: list[str] = []
    section = None
    desktop_end = None
    seen: set[str] = set()
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            section = stripped[1:-1]
        elif section == "Desktop" and "=" in stripped and stripped.split("=", 1)[0] in values:
            key = stripped.split("=", 1)[0]
            line = f"{key}={values[key]}"
            seen.add(key)
        lines.append(line)
        if section == "Desktop" and stripped:
            desktop_end = len(lines)
    missing = [f"{key}={value}" for key, value in values.items() if key not in seen]
    if desktop_end is None:
        lines.extend(["", "[Desktop]"] if lines else ["[Desktop]"])
        lines.extend(missing)
    else:
        lines[desktop_end:desktop_end] = missing
    return "\n".join(lines).strip("\n") + "\n"


def arcade_wallpaper(drm: Path = Path("/sys/class/drm")) -> Path:
    """The first connector mode is the Mac's requested size before labwc starts."""
    for connector in sorted(drm.glob("card*-*")):
        try:
            if (connector / "status").read_text().strip() != "connected":
                continue
            mode = (connector / "modes").read_text().partition("\n")[0]
        except (OSError, UnicodeError):
            continue
        if re.fullmatch(r"[1-9]\d{0,4}x[1-9]\d{0,4}", mode):
            width, height = map(int, mode.split("x"))
            if width / height < (16 / 9 + 16 / 10) / 2 and ARCADE_TALL.is_file():
                return ARCADE_TALL
            break
    return ARCADE_WIDE


def fit_desktop_wallpaper() -> None:
    """Choose once at session start. Temporary game modes never change the picture."""
    user, system = pcmanfm_settings_paths()
    try:
        text = user.read_text(encoding="utf-8")
    except FileNotFoundError:
        text = system.read_text(encoding="utf-8")
    current = pcmanfm_wallpaper(text)
    if current not in (str(ARCADE_WIDE), str(ARCADE_TALL)):
        return
    picture = arcade_wallpaper()
    if current != str(picture) and picture.is_file():
        atomic_write(user, set_pcmanfm_wallpaper(text, str(picture), None), 0o600)


def desktop_running(proc: Path = Path("/proc")) -> bool:
    return any("--desktop" in argv for _pid, argv in user_processes("pcmanfm-qt", proc))


def current_wallpaper() -> str | None:
    for path in pcmanfm_settings_paths():
        try:
            return pcmanfm_wallpaper(path.read_text(encoding="utf-8"))
        except (OSError, UnicodeDecodeError):
            continue
    return None


def set_wallpaper(path: str, mode: str) -> bool:
    """The running desktop takes it over D-Bus and saves it; otherwise edit
    the saved settings for the next start."""
    if desktop_running():
        try:
            return subprocess.run(
                ["pcmanfm-qt", "--profile=portwyn", f"--set-wallpaper={path}",
                 f"--wallpaper-mode={mode}"],
                capture_output=True, timeout=10, check=False).returncode == 0
        except (OSError, subprocess.TimeoutExpired):
            return False
    user, system = pcmanfm_settings_paths()
    try:
        source = user if user.exists() else system
        atomic_write(user, set_pcmanfm_wallpaper(source.read_text(encoding="utf-8"), path, mode))
    except (OSError, UnicodeDecodeError):
        return False
    return True


# System facts

def parse_os_release(text: str) -> dict[str, str]:
    values = {}
    for line in text.splitlines():
        key, separator, value = line.partition("=")
        if separator and re.fullmatch(r"[A-Z0-9_]+", key.strip()):
            value = value.strip()
            if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
                value = value[1:-1]
            values[key.strip()] = value.replace('\\"', '"')
    return values


def parse_meminfo_total(text: str) -> int | None:
    match = re.search(r"^MemTotal:\s+([0-9]+) kB$", text, re.MULTILINE)
    return int(match[1]) * 1024 if match else None


def interface_address(name: str = "eth0") -> str | None:
    import fcntl
    import socket
    import struct
    try:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
            # SIOCGIFADDR
            reply = fcntl.ioctl(probe.fileno(), 0x8915, struct.pack("256s", name.encode()[:15]))
    except OSError:
        return None
    return socket.inet_ntoa(reply[20:24])


def parse_resolv_conf(text: str) -> list[str]:
    servers = []
    for line in text.splitlines():
        parts = line.split()
        if len(parts) >= 2 and parts[0] == "nameserver" and parts[1] not in servers:
            servers.append(parts[1])
    return servers


def format_resolution(width: int, height: int, scale: float) -> str:
    """Logical size and scale, as the desktop lays out windows."""
    return f"{width} × {height} at {round(scale * 100)}%"


def format_size(size: int) -> str:
    # Decimal units, as the Mac shows them.
    if size >= 10**12:
        return f"{size / 10**12:.1f} TB"
    if size >= 10**9:
        return f"{size / 10**9:.1f} GB"
    return f"{max(0, size) / 10**6:.0f} MB"


def disk_usage(path: str = "/") -> tuple[int, int]:
    """(used, total) bytes, from the filesystem's counters; no scan."""
    stats = os.statvfs(path)
    total = stats.f_blocks * stats.f_frsize
    return total - stats.f_bfree * stats.f_frsize, total


def format_usage(used: int, total: int) -> str:
    return f"{format_size(used)} of {format_size(total)} used"


def time_zone(environ: dict | None = None, localtime: Path = Path("/etc/localtime")) -> str | None:
    environ = os.environ if environ is None else environ
    zone = environ.get("TZ", "").lstrip(":")
    if not zone:
        try:
            target = os.readlink(localtime)
        except OSError:
            return None
        marker = "zoneinfo/"
        zone = target.split(marker, 1)[1] if marker in target else ""
    if not re.fullmatch(r"[A-Za-z0-9_+/-]{1,64}", zone or ""):
        return None
    return zone.replace("_", " ")


def runtime_build(path: Path | None = None) -> str | None:
    path = path or RUNTIME_MANIFEST
    try:
        import tomllib
        manifest = tomllib.loads(path.read_text(encoding="utf-8"))
        revision = manifest["components"]["guest-control"]["source_revision"]
    except (ImportError, OSError, ValueError, KeyError, TypeError):
        return None
    if not isinstance(revision, str) or not re.fullmatch(r"[0-9a-f]{7,64}", revision):
        return None
    return revision[:8]


def apply_main(arguments: list[str]) -> int:
    if arguments:
        print("usage: portwyn-settings --apply", file=sys.stderr)
        return 2
    try:
        print(apply_session())
    except (OSError, ValueError, ET.ParseError) as error:
        print(f"portwyn-settings: using system desktop files: {error}", file=sys.stderr)
        return 1
    return 0
