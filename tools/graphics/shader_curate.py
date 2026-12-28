"""Grow one master recording per game, build, route and device from uploads.

The master only grows: a rebuild merges it first, so published coverage is
never lost and the recording grows by appending. An uploaded entry joins
when at least ``min_sources`` independent senders uploaded identical bytes for
it. Each upload is a closed capture that carries every object its pipelines
need, so a pipeline seen by enough senders arrives with its dependencies.
Curator captures are trusted and join whole.

A master can be seeded from a package, including one for an older game build:
most shaders don't change between builds, and replay on the new build decides
what still compiles.
"""
from pathlib import Path
import collections
import hashlib
import json
import shutil
import struct
import tempfile

import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
MIN_SOURCES = 3
HEADER = b"\x81FOSSILIZEDB\0\0\0\x06"


def device(profile):
    """A device identity that ignores which session and process captured it."""
    from tools.graphics import shader_packages as packages
    value = packages.strict_json(Path(profile).read_bytes())
    return hashlib.sha256(packages.canonical({k: v for k, v in value.items() if k not in ("session", "process")})).hexdigest()


def entries(recording):
    """Yield (key, tag, entry bytes) from a framed v6 recording."""
    with Path(recording).open("rb") as source:
        if source.read(16) != HEADER:
            raise ValueError("recording is not a v6 Fossilize database")
        while header := source.read(56):
            if len(header) != 56:
                raise ValueError("truncated recording entry")
            stored = struct.unpack_from("<I", header, 40)[0]
            payload = source.read(stored)
            if len(payload) != stored:
                raise ValueError("truncated recording payload")
            key = header[:40].lower()
            yield key, int(key[:24], 16), header + payload


def independent(senders):
    """How many different senders are certain among (day, network) pairs. One
    connection can hold many addresses, so a network (IPv6 /48, IPv4 /24) counts
    once. Its code changes daily, so codes from two days can be one sender. An
    upload without a code can be from any of the others."""
    senders = set(senders)
    known = collections.Counter(day for day, network in senders if network)
    return max(known.values(), default=min(len(senders), 1))


def agreed(uploads, min_sources):
    """uploads: [(folder, network or None, day)]. Returns {key: entry} for non-
    application entries that ``min_sources`` independent senders uploaded with
    identical bytes. A key is left out when two different entries have that many,
    so one bad upload can't block it."""
    senders = collections.defaultdict(set)
    content = {}
    for folder, network, day in uploads:
        for key, tag, entry in entries(Path(folder) / "recording.foz"):
            if tag == 0:
                continue
            version = (key, hashlib.sha256(entry).digest())
            content.setdefault(version, entry)
            senders[version].add((day, network))
    chosen = collections.defaultdict(list)
    for version, who in senders.items():
        if independent(who) >= min_sources:
            chosen[version[0]].append(content[version])
    return {key: found[0] for key, found in chosen.items() if len(found) == 1}


def write_subset(primary, chosen, target):
    """A closed recording of ``primary``'s profile and application entry plus
    the chosen entries, so it merges like any capture."""
    target.mkdir(parents=True)
    for name in ("profile.json", "complete.json"):
        shutil.copyfile(Path(primary) / name, target / name)
    application = next(entry for _, tag, entry in entries(Path(primary) / "recording.foz") if tag == 0)
    with (target / "recording.foz").open("wb") as out:
        out.write(HEADER + application + b"".join(chosen[k] for k in sorted(chosen)))


def seed(master, package, public=None):
    """Start a master from a package's recording (the same or an older build)."""
    from tools.graphics import shader_packages as packages
    if (master / "recording.foz").exists():
        raise ValueError("master already exists")
    with tempfile.TemporaryDirectory(prefix="portwyn-shader-seed-") as temporary:
        manifest = packages.extract(package, Path(temporary), public or packages.PUBLIC)
        folder = Path(temporary) / "recordings" / manifest["key"]["device_profile_sha256"]
        master.mkdir(parents=True, exist_ok=True)
        for name in ("profile.json", "complete.json", "recording.foz"):
            shutil.copyfile(folder / name, master / name)
    return manifest["key"]


def curate(master, uploads, trusted=(), min_sources=MIN_SOURCES):
    """Merge agreed upload entries and trusted captures into ``master``.

    uploads: [(folder, network, day)] already imported and scanned; each must match
    the master's device. Returns counts for the report."""
    from tools.graphics import shader_packages as packages
    master = Path(master)
    trusted = [Path(t) for t in trusted]
    if not (master / "recording.foz").exists():
        if not trusted:
            raise ValueError("an empty master needs a seed package or a trusted capture")
        master.mkdir(parents=True, exist_ok=True)
        for name in ("profile.json", "complete.json", "recording.foz"):
            shutil.copyfile(trusted[0] / name, master / name)
        trusted = trusted[1:]
    expected = device(master / "profile.json")
    matching = [(Path(f), s, d) for f, s, d in uploads if device(Path(f) / "profile.json") == expected]
    before = packages.pipeline_count(master / "recording.foz")
    known = {key for key, _, _ in entries(master / "recording.foz")}
    chosen = {k: v for k, v in agreed(matching, min_sources).items() if k not in known}
    with tempfile.TemporaryDirectory(prefix="portwyn-shader-curate-") as temporary:
        sources = [master]
        if chosen:
            subset = Path(temporary) / "agreed"
            write_subset(master, chosen, subset)
            sources.append(subset)
        sources += trusted
        with packages.merge_recordings(sources) as merged:
            staged = Path(temporary) / "master"
            shutil.copytree(merged, staged)
        # The master keeps its original profile, so its package key's device
        # profile never changes; the merged receipt carries the new counts.
        shutil.copyfile(master / "profile.json", staged / "profile.json")
        after = packages.pipeline_count(staged / "recording.foz")
        old = (master / "recording.foz").read_bytes()
        new = (staged / "recording.foz").read_bytes()
        if not new.startswith(old):
            raise ValueError("master would not grow by appending")
        shutil.copyfile(staged / "recording.foz", master / "recording.foz")
        shutil.copyfile(staged / "complete.json", master / "complete.json")
    return dict(pipelines_before=before, pipelines_after=after, uploads=len(uploads), matching_uploads=len(matching),
                agreed_new_entries=len(chosen), trusted=len(trusted))
