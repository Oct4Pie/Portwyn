#!/usr/bin/env python3
"""Compile the staged launch helpers with the guest's own Python.

Run inside the runtime image: compile_guest_helpers.py STAGE. Each compiled
copy records its source's hash, so an edited helper is never run stale.
"""
from pathlib import Path
import py_compile
import sys

DIRECTORIES = ('usr/local/bin', 'opt/portwyn/steam-compat', 'opt/portwyn/steam-compat-diagnostics')


def python_program(path):
    if path.is_symlink() or not path.is_file():
        return False
    with path.open('rb') as stream:
        first = stream.readline(128)
    return first.startswith(b'#!') and b'python3' in first


def compile_helpers(stage):
    programs = [path for name in DIRECTORIES for path in sorted((stage / name).glob('*')) if python_program(path)]
    programs.append(stage / 'opt/portwyn/proton/proton')
    for path in programs:
        py_compile.compile(str(path), dfile='/' + str(path.relative_to(stage)), doraise=True,
                           invalidation_mode=py_compile.PycInvalidationMode.CHECKED_HASH)
    return programs


if __name__ == '__main__':
    print(f'PORTWYN_GUEST_HELPERS_COMPILED:{len(compile_helpers(Path(sys.argv[1])))}')
