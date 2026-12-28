"""The virtual Ethernet link, its default route and NetworkManager's check."""

from pathlib import Path

# Written by NetworkManager's dispatcher (portwyn-nm-connectivity) after each
# connectivity check. The link stays up when the Mac goes offline.
CONNECTIVITY = Path("/run/portwyn-connectivity")


def link_up():
    try:
        if Path("/sys/class/net/eth0/operstate").read_text().strip() != "up":
            return False
        for row in Path("/proc/net/route").read_text().splitlines()[1:]:
            interface, destination, _gateway, flags, *_ = row.split()
            if interface == "eth0" and destination == "00000000" and int(flags, 16) & 1:
                return True
    except (OSError, ValueError):
        pass
    return False


def internet_connected():
    if not link_up():
        return False
    try:
        state = CONNECTIVITY.read_text().strip()
    except OSError:
        return True  # no check result yet (or an older disk): trust the link
    return state in ("FULL", "UNKNOWN")
