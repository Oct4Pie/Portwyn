"""Reject a freshly built host shell that accidentally packages old guest UX.

This is a read-only developer build gate, not a user-disk migration. The app
always copies its immutable seed before booting; no personal disk is read here.
"""
from __future__ import annotations

import argparse
import hashlib
from pathlib import Path
import subprocess
import sys


ASSETS = {
    "sshd_config": "/etc/portwyn/sshd_config",
    "console-login": "/usr/local/lib/portwyn/console-login",
    "portwyn-developer-access": "/usr/local/sbin/portwyn-developer-access",
    "portwyn-runtime-init": "/sbin/portwyn-runtime-init",
    "portwyn-desktop-session": "/usr/local/bin/portwyn-desktop-session",
    "portwyn-labwc-session": "/usr/local/bin/portwyn-labwc-session",
    "portwyn-window-control": "/usr/local/bin/portwyn-window-control",
    "portwyn-window-export": "/usr/local/bin/portwyn-window-export",
    "portwyn-agent-service": "/usr/local/sbin/portwyn-agent-service",
    "portwyn-desktop-setup": "/usr/local/bin/portwyn-desktop-setup",
    "portwyn-steam-icons": "/usr/local/bin/portwyn-steam-icons",
    "portwyn-status": "/usr/local/bin/portwyn-status",
    "portwyn-quick-settings": "/usr/local/bin/portwyn-quick-settings",
    "portwyn-settings": "/usr/local/bin/portwyn-settings",
    "portwyn_settings_core.py": "/usr/local/bin/portwyn_settings_core.py",
    "portwyn-apps": "/usr/local/bin/portwyn-apps",
    "portwyn-settings.desktop": "/usr/share/applications/portwyn-settings.desktop",
    "portwyn-display-dimmer": "/usr/local/bin/portwyn-display-dimmer",
    "labwc-autostart": "/etc/xdg/labwc/autostart",
    "labwc-rc.xml": "/etc/xdg/labwc/rc.xml",
    "labwc-menu.xml": "/etc/xdg/labwc/menu.xml",
    "labwc-waybar-top.json": "/etc/xdg/waybar/portwyn-top.json",
    "portwyn-dock": "/usr/local/bin/portwyn-dock",
    "portwyn-dock.config": "/opt/portwyn/sfwbar/portwyn/portwyn-dock.config",
    "portwyn-dock-app": "/usr/local/bin/portwyn-dock-app",
    "labwc-waybar.css": "/etc/xdg/waybar/portwyn.css",
    "pcmanfm-qt-settings.conf": "/etc/xdg/pcmanfm-qt/portwyn/settings.conf",
    "portwyn-display-follow": "/usr/local/bin/portwyn-display-follow",
    "portwyn-wayland-display-follow": "/usr/local/bin/portwyn-wayland-display-follow",
    "portwyn-terminal": "/usr/local/bin/portwyn-terminal",
    "portwyn-wallpaper.png": "/usr/share/backgrounds/portwyn/portwyn-wallpaper.png",
    "portwyn-wallpaper-16-10.png": "/usr/share/backgrounds/portwyn/portwyn-wallpaper-16-10.png",
    "portwyn-steam": "/usr/local/bin/portwyn-steam",
    "portwyn-steam-policy": "/usr/local/bin/portwyn-steam-policy",
    "portwyn-title-routes": "/usr/local/bin/portwyn-title-routes",
    "portwyn-title-key": "/usr/local/bin/portwyn-title-key",
    "portwyn-store-steam": "/usr/local/bin/portwyn-store-steam",
    "portwyn-store-heroic": "/usr/local/bin/portwyn-store-heroic",
    "portwyn-heroic": "/usr/local/bin/portwyn-heroic",
    "portwyn-heroic-package": "/usr/local/bin/portwyn-heroic-package",
    "heroic/heroic.png": "/usr/local/share/icons/hicolor/256x256/apps/heroic.png",
    # The pin the Mac app also reads.
    "../../config/heroic.json": "/usr/local/share/portwyn/heroic.json",
    "heroic/umu-run": "/usr/local/lib/portwyn/heroic/umu-run",
    "heroic/heroic.desktop": "/usr/share/applications/heroic.desktop",
    "portwyn-dock-pins/steam.desktop": "/opt/portwyn/sfwbar/portwyn/applications/steam.desktop",
    "portwyn-dock-pins/heroic.desktop": "/opt/portwyn/sfwbar/portwyn/applications/heroic.desktop",
    "portwyn-dock-pins/thunar.desktop": "/opt/portwyn/sfwbar/portwyn/applications/thunar.desktop",
    "portwyn_shell.py": "/usr/local/bin/portwyn_shell.py",
    "portwyn-shell.css": "/usr/local/bin/portwyn-shell.css",
    "portwyn_network.py": "/usr/local/bin/portwyn_network.py",
    "xfconf/thunar.xml": "/etc/portwyn/thunar.xml",
    "portwyn-open-exe": "/usr/local/bin/portwyn-open-exe",
    "portwyn-run-logged": "/usr/local/bin/portwyn-run-logged",
    "portwyn-deps": "/usr/local/bin/portwyn-deps",
    "portwyn-deps-wine": "/usr/local/bin/portwyn-deps-wine",
    "portwyn-pe-apis": "/usr/local/bin/portwyn-pe-apis",
    "portwyn-py": "/usr/local/bin/portwyn-py",
    "portwyn-launch-option": "/usr/local/bin/portwyn-launch-option",
    "proton-run": "/usr/local/bin/proton-run",
    "portwyn-proton-steam": "/usr/local/bin/portwyn-proton-steam",
    "portwyn-game-diagnostics": "/usr/local/bin/portwyn-game-diagnostics",
    "portwyn-launcher-lifecycle": "/usr/local/bin/portwyn-launcher-lifecycle",
    "tint2rc": "/etc/xdg/tint2/portwyn.tint2rc",
    "asound.conf": "/etc/asound.conf",
    "pipewire-portwyn.conf": "/etc/pipewire/pipewire.conf.d/90-portwyn.conf",
    "wireplumber-portwyn.conf": "/etc/wireplumber/wireplumber.conf.d/90-portwyn.conf",
    "limits-portwyn-audio.conf": "/etc/security/limits.d/90-portwyn-audio.conf",
    "audio-session": "/usr/local/lib/portwyn/audio-session",
    "portwyn-audio-session": "/usr/local/bin/portwyn-audio-session",
    "portwyn-volume": "/usr/local/bin/portwyn-volume",
    "openbox-menu.xml": "/etc/xdg/openbox/portwyn-menu.xml",
    "openbox-themerc": "/usr/share/themes/Portwyn/openbox-3/themerc",
    "picom.conf": "/etc/skel/.config/picom/picom.conf",
    "pcmanfm-desktop.conf": "/etc/skel/.config/pcmanfm/portwyn/desktop-items-0.conf",
    **{f"portwyn-{app}.desktop": f"/usr/share/applications/portwyn-{app}.desktop"
       for app in ("steam", "browser", "files", "downloads", "terminal", "exe")},
}

# These are runtime dependencies rather than source-controlled desktop files,
# so a byte-for-byte source comparison cannot catch a seed that was assembled
# from an older container image.  Keep this list to the desktop/Steam closure
# whose absence lets a packaged app look healthy until the native Steam
# updater completes.
REQUIRED_PATHS = (
    "/opt/portwyn/steam-compat/portwyn-py",
    # Python leaves out the dot for a source without a suffix.
    "/usr/local/bin/__pycache__/portwyn-game-diagnosticscpython-313.pyc",
    "/opt/portwyn/steam-compat/__pycache__/portwyn-steam-policycpython-313.pyc",
    "/usr/local/bin/launcher-process-watch.exe",
    "/opt/portwyn/steam-compat/portwyn-launcher-lifecycle",
    "/opt/portwyn/steam-compat/launcher-process-watch.exe",
    "/opt/portwyn/steam-compat-diagnostics/portwyn-launcher-lifecycle",
    "/opt/portwyn/steam-compat-diagnostics/launcher-process-watch.exe",
    "/usr/local/share/portwyn/steam-runtime-packages.json",
    "/opt/portwyn/steam-compat/steam-runtime-packages.json",
    "/opt/portwyn/steam-compat-diagnostics/steam-runtime-packages.json",
    "/usr/sbin/sshd",
    "/usr/lib/openssh/sshd-session",
    "/usr/lib/openssh/sshd-auth",
    "/usr/bin/ssh-keygen",
    "/usr/sbin/agetty",
    "/etc/pam.d/sshd",
    "/usr/lib/aarch64-linux-gnu/libwrap.so.0",
    "/usr/lib/aarch64-linux-gnu/libwtmpdb.so.0",
    "/usr/bin/cabextract",
    "/usr/bin/unzip",
    "/opt/portwyn/dependencies/winetricks",
    "/opt/portwyn/dependencies/dependency-table.json",
    "/opt/portwyn/dependencies/native/cabextract",
    "/opt/portwyn/dependencies/native/libmspack.so.0",
    "/opt/portwyn/steam-compat/portwyn-deps",
    "/opt/portwyn/steam-compat/portwyn-deps-wineserver",
    "/usr/local/bin/portwyn-fossilize-replay-exact",
    "/usr/share/doc/heroic/copyright",
    # Heroic's package dependencies; Heroic itself downloads on first use.
    "/usr/lib/aarch64-linux-gnu/libnotify.so.4",
    "/usr/lib/aarch64-linux-gnu/libgtk-3.so.0",
    "/usr/lib/aarch64-linux-gnu/libXss.so.1",
    "/usr/lib/aarch64-linux-gnu/libXtst.so.6",
    "/usr/lib/aarch64-linux-gnu/libatspi.so.0",
    "/usr/lib/aarch64-linux-gnu/libsecret-1.so.0",
    "/usr/bin/xdg-open",
    "/opt/portwyn/steam-compat/portwyn-fossilize-replay-exact",
    "/opt/portwyn/steam-compat/prewarm/build.lock",
    "/opt/portwyn/steam-compat/prewarm/layers/libportwyn_msc_device_capture.so",
    "/opt/portwyn/steam-compat/prewarm/layers/libVkLayer_fossilize.so",
    "/opt/portwyn/steam-compat/prewarm/layers/VkLayer_PORTWYN_msc_device_capture.json",
    "/opt/portwyn/steam-compat/prewarm/layers/VkLayer_PORTWYN_device_fossilize.json",
    "/home/portwyn",
    "/usr/bin/amixer",
    "/usr/bin/aplay",
    "/usr/bin/pipewire",
    "/usr/bin/pw-cli",
    "/usr/bin/pipewire-pulse",
    "/usr/bin/wireplumber",
    "/usr/bin/wpctl",
    "/usr/bin/pw-play",
    "/usr/bin/pactl",
    "/usr/lib/aarch64-linux-gnu/alsa-lib/libasound_module_pcm_pipewire.so",
    "/usr/lib/aarch64-linux-gnu/spa-0.2/alsa/libspa-alsa.so",
    "/usr/lib/aarch64-linux-gnu/pipewire-0.3/libpipewire-module-protocol-pulse.so",
    "/usr/share/doc/libpipewire-0.3-modules/portwyn-build/source.sha256",
    "/usr/share/alsa/alsa.conf.d/99-pipewire-default.conf",
    "/usr/share/pipewire/pipewire.conf",
    "/usr/share/wireplumber/wireplumber.conf",
    "/usr/bin/lsof",
    "/usr/bin/lspci",
    "/usr/bin/plank",
    "/usr/bin/pcmanfm-qt",
    # The desktop compositor, and stock labwc for portwyn.stock_labwc=1.
    "/opt/portwyn/labwc-capture-unqualified/bin/labwc",
    "/opt/portwyn/labwc-capture-unqualified/share/doc/portwyn-build/source.sha256",
    "/usr/bin/labwc",
    "/usr/bin/thunar",
    "/usr/share/themes/Yaru-blue-dark/gtk-3.0/gtk.gresource",
    "/usr/lib/aarch64-linux-gnu/qt6/plugins/platformthemes/libqgtk3.so",
    "/usr/lib/aarch64-linux-gnu/libavcodec.so.61",
    "/usr/lib/gvfs/gvfsd-metadata",
    "/usr/lib/aarch64-linux-gnu/qt6/plugins/platforms/libqwayland-egl.so",
    "/usr/lib/aarch64-linux-gnu/libplank.so.1.0.0",
    "/usr/share/doc/libplank1/portwyn-build/source.sha256",
    "/usr/share/icons/Papirus/24x24/apps/preferences-system.svg",
    "/usr/share/icons/Papirus/48x48/apps/steam.svg",
    "/usr/share/themes/Portwyn-Retina/openbox-3/themerc",
    "/usr/share/themes/Portwyn-Retina/openbox-3/close.xbm",
    "/usr/share/themes/Portwyn-Retina/openbox-3/max.xbm",
    "/usr/share/themes/Portwyn-Retina/openbox-3/iconify.xbm",
    "/usr/share/themes/Portwyn/openbox-3/close.xbm",
    "/usr/share/themes/Portwyn/openbox-3/max.xbm",
    "/usr/share/themes/Portwyn/openbox-3/iconify.xbm",
    "/usr/lib/python3/dist-packages/gi/__init__.py",
    "/usr/lib/aarch64-linux-gnu/girepository-1.0/Gtk-3.0.typelib",
    "/usr/lib/aarch64-linux-gnu/girepository-1.0/GtkLayerShell-0.1.typelib",
    "/usr/lib/aarch64-linux-gnu/libgtk-x11-2.0.so.0",
    "/usr/lib/aarch64-linux-gnu/libibus-1.0.so.5",
    "/usr/lib/aarch64-linux-gnu/libnm.so.0",
    "/usr/lib/aarch64-linux-gnu/libnss3.so",
    "/usr/lib/aarch64-linux-gnu/libopenal.so.1",
    "/usr/lib/aarch64-linux-gnu/libpipewire-0.3.so.0",
    "/usr/lib/aarch64-linux-gnu/libSDL2-2.0.so.0",
    "/usr/lib/aarch64-linux-gnu/libva.so.2",
)

# Payloads that download on first use and must not be in the image.
ABSENT_PATHS = (
    "/opt/Heroic",
)


def verify(image: Path, source: Path, debugfs: Path) -> list[str]:
    if not image.is_file() or not debugfs.is_file():
        raise ValueError("the immutable guest seed and debugfs must exist")
    mismatches = []
    browser = subprocess.run(
        [str(debugfs), "-R", "cat /opt/portwyn/chromium/portwyn-bundle.lock", str(image)],
        capture_output=True, check=False, timeout=15,
    )
    if browser.returncode or browser.stdout != (
        b"chromium 156.0.8078.159-1~deb13u1\n"
        b"chromium-common 156.0.8078.159-1~deb13u1\n"
    ):
        mismatches.append("/opt/portwyn/chromium/portwyn-bundle.lock")
    package = subprocess.run(
        [str(debugfs), "-R", "cat /usr/share/portwyn-openssh-package.lock", str(image)],
        capture_output=True, check=False, timeout=15,
    )
    if package.returncode or package.stdout != b"openssh-server=1:10.0p1-7+deb13u4\n":
        mismatches.append("openssh-server=1:10.0p1-7+deb13u4")
    status = subprocess.run(
        [str(debugfs), "-R", "cat /var/lib/dpkg/status", str(image)],
        capture_output=True, check=False, timeout=15,
    )
    installed = any(
        paragraph.startswith(b"Package: openssh-server\n")
        and b"\nStatus: install ok installed\n" in paragraph
        and b"\nVersion: 1:10.0p1-7+deb13u4\n" in paragraph + b"\n"
        for paragraph in status.stdout.split(b"\n\n")
    )
    if status.returncode or not installed:
        mismatches.append("dpkg openssh-server installed version 1:10.0p1-7+deb13u4")
    for filename, guest_path in ASSETS.items():
        expected = (source / filename).read_bytes()
        result = subprocess.run(
            [str(debugfs), "-R", f"cat {guest_path}", str(image)],
            capture_output=True, check=False, timeout=15,
        )
        # debugfs can return success after reporting a missing guest file.
        # Comparing bytes also rejects that case, rather than trusting status.
        if result.returncode or hashlib.sha256(result.stdout).digest() != hashlib.sha256(expected).digest():
            mismatches.append(guest_path)
    for guest_path in REQUIRED_PATHS:
        result = subprocess.run(
            [str(debugfs), "-R", f"stat {guest_path}", str(image)],
            capture_output=True, check=False, timeout=15,
        )
        # debugfs often exits zero even when lookup failed, so require the
        # canonical stat payload rather than trusting only the process status.
        if result.returncode or b"Inode:" not in result.stdout:
            mismatches.append(guest_path)
    for guest_path in ABSENT_PATHS:
        result = subprocess.run(
            [str(debugfs), "-R", f"stat {guest_path}", str(image)],
            capture_output=True, check=False, timeout=15,
        )
        if b"Inode:" in result.stdout:
            mismatches.append("present: " + guest_path)
    return mismatches


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path)
    parser.add_argument("--source", type=Path, default=Path(__file__).resolve().parents[2] / "guest/runtime")
    parser.add_argument("--debugfs", type=Path, default=Path(
        "/usr/sbin/debugfs" if sys.platform == "linux" else "/opt/homebrew/opt/e2fsprogs/sbin/debugfs"))
    args = parser.parse_args()
    try:
        mismatches = verify(args.image, args.source, args.debugfs)
    except (OSError, ValueError, subprocess.TimeoutExpired) as exc:
        raise SystemExit(f"Cannot verify desktop seed: {exc}") from exc
    if mismatches:
        raise SystemExit("Guest desktop seed is stale or incomplete. Rebuild it before packaging:\n  " + "\n  ".join(mismatches))
    print(
        "Verified current guest desktop assets and runtime closure: "
        f"{len(ASSETS)} files + {len(REQUIRED_PATHS)} required paths in {args.image}"
    )


if __name__ == "__main__":
    main()
