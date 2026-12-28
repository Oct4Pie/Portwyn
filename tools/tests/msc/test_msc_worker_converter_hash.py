#!/usr/bin/env python3
"""A compile worker takes the renderer's converter hash only for the same file."""
import argparse
import fcntl
import hashlib
import os
from pathlib import Path
import shutil
import struct
import tempfile
import time

READY = 0x4d534352


def start(driver, converter, verified):
    """Returns whether the worker got ready, its log, and the CPU seconds it took."""
    env = {k: v for k, v in os.environ.items() if not k.startswith(("DYLD_", "PORTWYN_"))}
    env.update(PORTWYN_KK_SHADER_COMPILER="msc", PORTWYN_KK_MSC_DYLIB=str(converter),
               PORTWYN_KK_MSC_WARM_WORKERS="1")
    if verified:
        env["PORTWYN_KK_MSC_VERIFIED"] = verified
    requests, answers, priority = os.pipe(), os.pipe(), os.pipe()
    log = tempfile.TemporaryFile()
    ends = (requests[0], answers[1], priority[0])
    high = [fcntl.fcntl(fd, fcntl.F_DUPFD_CLOEXEC, 20) for fd in (*ends, log.fileno())]
    before = os.times()
    program = str(driver / "bin/portwyn-msc-compile-worker")
    worker = os.posix_spawn(
        program, [program, str(driver / "lib/libvulkan_kosmickrisp.dylib")], env,
        file_actions=[(os.POSIX_SPAWN_DUP2, fd, to) for fd, to in zip(high, (3, 4, 5, 2))])
    for fd in (*ends, *high):
        os.close(fd)
    with os.fdopen(answers[0], "rb") as output:
        frame = output.read(8)
        os.close(requests[1])
        os.close(priority[1])
    os.waitpid(worker, 0)
    log.seek(0)
    log = log.read().decode()
    after = os.times()
    cpu = after.children_user + after.children_system - before.children_user - before.children_system
    return len(frame) == 8 and struct.unpack("<I", frame[4:])[0] == READY, log, cpu


def identity(path, digest=None):
    s = path.stat()
    fields = (s.st_dev, s.st_ino, s.st_size, s.st_mtime_ns, s.st_ctime_ns)
    return ":".join([digest or hashlib.sha256(path.read_bytes()).hexdigest(),
                     *(f"{value:x}" for value in fields)])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    driver, output = args.driver.resolve(), args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    converter = output / "libmetalirconverter.dylib"
    shutil.copy(driver / "lib/libmetalirconverter.dylib", converter)
    digest = hashlib.sha256(converter.read_bytes()).hexdigest()
    start(driver, converter, None)

    full = start(driver, converter, None)
    assert full[0] and f"sha256={digest}" in full[1], full
    # A marker in place of the hash shows that the worker didn't compute its own.
    marker = "ab" * 32
    given = start(driver, converter, identity(converter, marker))
    assert given[0] and f"sha256={marker}" in given[1], given
    # The same bytes under a new time are hashed again and accepted.
    old = identity(converter)
    time.sleep(0.01)
    os.utime(converter)
    again = start(driver, converter, old)
    assert again[0] and f"sha256={digest}" in again[1], again
    # Other bytes are refused, whatever the size and the modification time say.
    stale = identity(converter)
    times = converter.stat()
    with converter.open("r+b") as f:
        f.seek(-1, os.SEEK_END)
        last = f.read(1)
        f.seek(-1, os.SEEK_END)
        f.write(bytes([last[0] ^ 1]))
    os.utime(converter, ns=(times.st_atime_ns, times.st_mtime_ns))
    changed = start(driver, converter, stale)
    assert not changed[0] and "differs from the renderer's" in changed[1], changed
    assert start(driver, converter, "junk")[1] == start(driver, converter, None)[1]
    print(f"MSC_WORKER_CONVERTER_HASH_OK cpu_ms_hashed={full[2] * 1000:.0f} "
          f"cpu_ms_given={given[2] * 1000:.0f}")


if __name__ == "__main__":
    main()
