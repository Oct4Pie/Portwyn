#!/usr/bin/env python3
"""Resolve absent Mesa Vulkan table entries at link time on macOS.

Mesa !29986 marks the symbols hidden, but Mach-O still asks dyld to
search every loaded image for each missing weak definition. Use the
first link as the authority for this exact build. Change only generated
table initializers and check the second link against the first.
"""
import argparse
import hashlib
from pathlib import Path
import re
import subprocess

TABLES = (
    "src/kosmickrisp/vulkan/kk_entrypoints.c",
    "src/vulkan/runtime/vk_common_entrypoints.c",
    "src/vulkan/runtime/vk_cmd_enqueue_entrypoints.c",
    "src/vulkan/wsi/wsi_common_entrypoints.c",
)
PREFIX = r"(?:kk|wsi|vk_common|vk_cmd_enqueue(?:_unless_primary)?)_"
COMMAND = r"[A-Z][A-Za-z0-9_]*"
MISSING = re.compile(r"\s*\(undefined\) weak external _(" + PREFIX + COMMAND +
                     r") \(dynamically looked up\)")
DEFINED = re.compile(r"[0-9a-fA-F]+ .* _(" + PREFIX + COMMAND + r")")
FIELD = re.compile(r"^([ \t]*\.(" + COMMAND + r") = )(" + PREFIX + r"\2),$", re.M)


def symbols(text):
    missing, defined = set(), set()
    for line in text.splitlines():
        if match := MISSING.fullmatch(line):
            missing.add(match[1])
        elif match := DEFINED.fullmatch(line):
            defined.add(match[1])
    if not defined or defined & missing:
        raise ValueError("inconsistent KosmicKrisp entrypoint symbols")
    return missing, defined


def resolve(tables, missing):
    if not missing:
        raise ValueError("no weak Vulkan entrypoints in the first link")
    seen = set()

    def replace(match):
        name = match[3]
        if name not in missing:
            return match[0]
        if name in seen:
            raise ValueError(f"duplicate initializer for {name}")
        seen.add(name)
        return match[1] + "NULL,"

    result = {path: FIELD.sub(replace, text) for path, text in tables.items()}
    if seen != missing:
        raise ValueError(f"missing initializer for {min(missing - seen)}")
    return result


def read_symbols(driver):
    return symbols(subprocess.check_output(["/usr/bin/nm", "-m", str(driver)], text=True))


def verify(driver, defined):
    pending, actual = read_symbols(driver)
    if pending or actual != defined:
        raise ValueError(f"Vulkan relink changed symbols: {len(pending)} unresolved, "
                         f"{len(defined ^ actual)} differing definitions")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("build", type=Path)
    parser.add_argument("jobs", type=int)
    args = parser.parse_args()
    driver = args.build / "src/kosmickrisp/vulkan/libvulkan_kosmickrisp.dylib"
    missing, defined = read_symbols(driver)
    sources = {args.build / name: (args.build / name).read_text() for name in TABLES}
    for path, text in resolve(sources, missing).items():
        path.write_text(text)
    subprocess.run(["meson", "compile", "-C", str(args.build), "-j", str(args.jobs)], check=True)
    verify(driver, defined)
    digest = hashlib.sha256("\n".join(sorted(missing)).encode()).hexdigest()
    print(f"KosmicKrisp: {len(missing)} absent entries, {len(defined)} definitions, "
          f"absent set sha256={digest}")


if __name__ == "__main__":
    main()
