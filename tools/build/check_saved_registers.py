#!/usr/bin/env python3
"""Check that the functions in FEX's modules give back the registers they save.

LLVM can put a local of a preserve_all function into the slot of a saved
register on Windows (https://github.com/llvm/llvm-project/issues/242966). FEX's
fallbacks use that convention and the registers hold the game's values there.
"""
import argparse
import re
import subprocess
import sys

START = re.compile(r'^([0-9a-f]+) <.*>:$')
LINE = re.compile(r'^\s*[0-9a-f]+:\s+(\S+)\s*(.*?)\s*(?://.*)?$')
NUMBER = r'#(-?0x[0-9a-f]+|-?\d+)'
ACCESS = re.compile(
    rf'([a-z]+\d*)(?:, ([a-z]+\d*))?, \[(sp|x\d+)(?:, {NUMBER})?\](!)?(?:, {NUMBER})?$')
MOVE = re.compile(rf'(sp|x\d+), (sp|x\d+)(?:, {NUMBER}(, lsl #12)?)?$')
SAVED = re.compile(r'(?:x(9|1[0-5]|19|2\d)|[qd]([89]|[123]\d))$')
SIZES = {'q': 16, 'd': 8, 'x': 8, 's': 4, 'w': 4, 'h': 2, 'b': 1}
PARTS = {'b': 1, 'sb': 1, 'h': 2, 'sh': 2, 'sw': 4}


def unit(name):
    """The register itself, whatever width it is used with."""
    name = name.split('.')[0]
    return ('x' if name[0] in 'xw' else 'q') + name[1:]


def number(text):
    return int(text or '0', 0)


def scan(lines):
    """Return (functions that save registers, functions with a preserve_all save, [(address, register)])."""
    lost, functions, special, start = [], set(), set(), None

    def set_register(name):
        written.add(unit(name))
        pointers.pop(unit(name), None)

    for line in lines:
        head = START.match(line)
        if head:
            start = head[1].lstrip('0')
            slots, changed, written = {}, set(), set()
            pointers, lowest = {'sp': 0}, 0  # registers that point into the frame
            exposed = set()  # places in the frame whose address is in a register
            continue
        match = LINE.match(line)
        if not match or start is None:
            continue
        op, operands = match.groups()
        if op in ('ret', 'b', 'br', 'udf', 'brk'):
            pointers['sp'] = lowest  # what follows was jumped to from inside the frame
            continue
        move = MOVE.match(operands) if op in ('add', 'sub', 'mov') else None
        if move and move[2] in pointers and (op == 'mov' or move[3]):
            offset = number(move[3]) << (12 if move[4] else 0)
            offset = pointers[move[2]] + (-offset if op == 'sub' else offset)
            if move[1] != 'sp':
                written.add(move[1])
                if move[1] != 'x29':
                    exposed.add(offset)
            pointers[move[1]] = offset
            lowest = min(lowest, pointers['sp'])
            continue
        if operands.startswith('sp, '):
            # An aligned or variable frame: somewhere below everything saved so far.
            pointers['sp'] = lowest = lowest - (1 << 20)
            continue
        access = ACCESS.match(operands)
        kind = re.match(r'(st|ld)(?:p|r|ur)(b|h|sw|sb|sh)?$', op)
        if not access or not kind:
            first = operands.split(',')[0]
            loaded = operands.split(', [')[0].split(', ') if op.startswith('ld') else ()
            for name in loaded or ([] if op.startswith('st') else [first]):
                if re.match(r'[xwqdshbv]\d+(\.|$)', name):
                    set_register(name)
            if op in ('bl', 'blr'):
                for index in range(19):
                    pointers.pop(f'x{index}', None)
            continue
        one, two, base, offset, before, after = access.groups()
        # Elsewhere a pointer can be moved in a loop and look as if it reached a slot.
        inside = base in pointers and (base in ('sp', 'x29') or start in special)
        offset = pointers.get(base, 0) + number(offset)
        if inside and (before or after):
            pointers[base] = offset + number(after)
            lowest = min(lowest, pointers['sp'], offset)
        for name in filter(None, (one, two)):
            size = PARTS.get(kind[2]) or (8 if name == 'xzr' else 4 if name == 'wzr' else SIZES[name[0]])
            slot = range(offset, offset + size)
            if kind[1] == 'st' and inside:
                keep = SAVED.match(name) and unit(name) not in written
                for byte in slot:
                    if byte not in slots:
                        slots[byte] = (name, offset, keep)
                    elif slots[byte][:2] != (name, offset) or not keep:
                        changed.add(byte)
                if keep:
                    functions.add(start)
                    if re.match(r'x(9|1[0-5])$|q', name):
                        special.add(start)
            elif kind[1] == 'ld':
                if inside and slots.get(offset, ())[:2] == (name, offset) and slots[offset][2] \
                        and (changed.intersection(slot) or start in special and exposed.intersection(slot)) \
                        and (start, name) not in lost:
                    lost.append((start, name))
                set_register(name)
            offset += size
    return len(functions), len(special), lost


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--objdump', required=True)
    parser.add_argument('modules', nargs='+')
    args = parser.parse_args()
    failed = False
    for module in args.modules:
        with subprocess.Popen([args.objdump, '-d', '--triple=aarch64', '--no-show-raw-insn', module],
                              stdout=subprocess.PIPE, text=True) as process:
            functions, special, lost = scan(process.stdout)
        if process.returncode or not special:
            print(f'{module}: found no preserve_all functions', file=sys.stderr)
            failed = True
        for address, name in lost:
            print(f'{module}: the function at {address} loses {name}', file=sys.stderr)
            failed = True
        print(f'{module}: {functions} functions checked, {special} of them preserve_all, {len(lost)} registers lost')
    return failed


if __name__ == '__main__':
    sys.exit(main())
