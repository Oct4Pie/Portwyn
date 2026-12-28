"""Native fixtures for the core collector, with no guest or real crash."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import importlib.machinery
import importlib.util
import io
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest import mock
import struct

ROOT = Path(__file__).resolve().parents[3]
loader = importlib.machinery.SourceFileLoader('core_dump', str(ROOT / 'guest/runtime/portwyn-core-dump'))
spec = importlib.util.spec_from_loader(loader.name, loader)
core_dump = importlib.util.module_from_spec(spec)
loader.exec_module(core_dump)


class CoreDumpTests(unittest.TestCase):
    def elf_fixture(self):
        status = bytearray(392)
        struct.pack_into('<h', status, 12, 5)
        struct.pack_into('<i', status, 32, 12)
        registers = [0] * 34
        registers[29:33] = [0x1080, 0x2000, 0x1010, 0x2000]
        struct.pack_into('<34Q', status, 112, *registers)
        notes = struct.pack('<III', 5, len(status), 1) + b'CORE\0\0\0\0' + status
        ident = b'\x7fELF\x02\x01\x01' + b'\0' * 9
        header = struct.pack('<16sHHIQQQIHHHHHH', ident, 4, 183, 1, 0, 64, 0, 0, 64, 56, 1, 0, 0, 0)
        return header + struct.pack('<IIQQQQQQ', 4, 0, 120, 0, 0, len(notes), 0, 4) + notes

    def test_notes_and_stacks_form_a_compact_readable_core(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / 'native.core').write_bytes(self.elf_fixture())
            (root / 'maps.txt').write_text('1000-3000 rw-p 0000 00:00 0\n')
            process = root / 'proc'
            process.mkdir()
            (process / 'mem').write_bytes(b'\0' * 4096 + b'stack' + b'\0' * 8187)
            notes, threads = core_dump.core_notes(root / 'native.core')
            self.assertEqual(threads[0]['tid'], 12)
            self.assertEqual(threads[0]['pc'], 0x2000)
            self.assertEqual(threads[0]['sp'], 0x1010)
            with (process / 'mem').open('rb') as memory:
                result = core_dump.diagnostic_core(root, memory.fileno())
            self.assertGreater(result['segments'], 0)
            self.assertLessEqual((root / 'diagnostic.core').stat().st_size, core_dump.MAX_DIAGNOSTIC_BYTES)
            saved_notes, saved_threads = core_dump.core_notes(root / 'diagnostic.core')
            self.assertEqual(notes, saved_notes)
            self.assertEqual(threads, saved_threads)
            self.assertIn(b'stack', (root / 'diagnostic.core').read_bytes())
            self.assertEqual((root / 'diagnostic.core').stat().st_mode & 0o777, 0o600)

    def test_malformed_notes_fail_and_thread_registers_survive_missing_memory(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            path = root / 'native.core'
            path.write_bytes(self.elf_fixture()[:-1])
            with self.assertRaisesRegex(ValueError, 'truncated ELF notes'):
                core_dump.core_notes(path)
            record, metadata = self.capture(root / 'cores', self.elf_fixture(), limit=4096)
            self.assertEqual(metadata['diagnostic_status'], 'stack-read-unavailable')
            self.assertEqual(json.loads((record / 'threads.json').read_text())[0]['signal'], 5)

    def capture(self, root, data=b'ELF core fixture', epoch=1, limit=32):
        read_fd, write_fd = os.pipe()
        os.write(write_fd, data)
        os.close(write_fd)
        try:
            return core_dump.collect(root, read_fd, ['12', '1000', '1000', '11', str(epoch)],
                                     proc_root=root.parent / 'proc', limit=limit, timeout=0.2)
        finally:
            os.close(read_fd)

    def test_capped_core_and_count_with_metadata(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / 'cores'
            for epoch in range(7):
                record, metadata = self.capture(root, b'x' * 64, epoch=epoch)
                self.assertEqual((record / 'native.core').stat().st_size, 32)
                self.assertEqual((record / 'native.core').stat().st_mode & 0o777, 0o600)
                self.assertEqual(metadata['status'], 'size-limit')
                self.assertEqual(json.loads((record / 'metadata.json').read_text())['signal'], 11)
            records = core_dump.owned_records(root)
            self.assertEqual(len(records), core_dump.MAX_RECORDS)
            self.assertEqual(sum((p / 'native.core').stat().st_size for p in records), 128)

    def test_eof_and_proc_maps_are_retained_without_environment(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / 'cores'
            process = Path(temporary) / 'proc' / '12'
            process.mkdir(parents=True)
            (process / 'maps').write_text('native wineserver mapping')
            (process / 'environ').write_text('secret')
            record, metadata = self.capture(root)
            self.assertEqual(metadata['status'], 'complete')
            self.assertEqual((record / 'maps.txt').read_text(), 'native wineserver mapping')
            self.assertFalse((record / 'environ.txt').exists())

    def test_stalled_pipe_finishes_with_a_timeout(self):
        with tempfile.TemporaryDirectory() as temporary:
            read_fd, write_fd = os.pipe()
            try:
                record, metadata = core_dump.collect(Path(temporary) / 'cores', read_fd,
                    ['12', '1000', '1000', '11', '1'], timeout=0.01)
                self.assertEqual(metadata['status'], 'pipe-timeout')
                self.assertEqual(metadata['max_core_bytes'], 64 * 1024 * 1024)
                self.assertEqual((record / 'native.core').stat().st_size, 0)
            finally:
                os.close(read_fd)
                os.close(write_fd)

    def test_symlink_destination_and_bad_kernel_fields_are_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / 'target').mkdir()
            (root / 'cores').symlink_to(root / 'target')
            with self.assertRaises(ValueError):
                self.capture(root / 'cores')
            with self.assertRaises(ValueError):
                core_dump.collect(root / 'cores', 0, ['not-a-pid'])

    def test_crash_cannot_wait_on_an_existing_collector(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            with (root / '.collector.lock').open('w') as lock:
                core_dump.fcntl.flock(lock, core_dump.fcntl.LOCK_EX | core_dump.fcntl.LOCK_NB)
                with self.assertRaises(BlockingIOError):
                    self.capture(root)

    def test_record_writes_never_follow_planted_links(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            cores = root / 'cores'
            record = cores / 'core-planted'
            record.mkdir(parents=True)
            process = root / 'proc' / '12'
            process.mkdir(parents=True)
            (process / 'comm').write_text('desktop-process\n')
            (process / 'maps').write_text('maps\n')
            outside = root / 'outside'
            outside.write_bytes(b'untouched')
            for name in ('comm.txt', 'maps.txt', 'threads.json', 'metadata.json'):
                (record / name).symlink_to(outside)
            with mock.patch.object(core_dump.tempfile, 'mkdtemp', return_value=str(record)):
                with self.assertRaises(FileExistsError):
                    self.capture(cores, self.elf_fixture(), limit=4096)
            self.assertEqual(outside.read_bytes(), b'untouched')
            for name in ('comm.txt', 'maps.txt', 'threads.json', 'metadata.json'):
                self.assertTrue((record / name).is_symlink())

    def test_capture_drops_privileges_before_accessing_the_share(self):
        credentials = mock.Mock()
        with mock.patch.object(core_dump.os, 'setgroups', credentials.groups), \
                mock.patch.object(core_dump.os, 'setresgid', credentials.gid, create=True), \
                mock.patch.object(core_dump.os, 'setresuid', credentials.uid, create=True), \
                mock.patch.object(Path, 'open', side_effect=[
                    io.BytesIO(b'Uid:\t1000\t1000\t1000\t1000\n'), OSError('no stack access'),
                ]), mock.patch.object(Path, 'is_dir', credentials.directory), \
                mock.patch.object(core_dump.os.path, 'ismount', credentials.mounted), \
                mock.patch.object(core_dump, 'collect', credentials.collect):
            core_dump.capture_as_portwyn(Path('/test/share/cores'), 0, ['1', '1000', '1000', '11', '2'])
        self.assertEqual(credentials.mock_calls[:5], [
            mock.call.groups([]), mock.call.gid(1000, 1000, 1000), mock.call.uid(1000, 1000, 1000),
            mock.call.directory(), mock.call.mounted(Path('/test')),
        ])
        credentials.collect.assert_called_once()
        with self.assertRaisesRegex(ValueError, 'only desktop-account cores'):
            core_dump.capture_as_portwyn(Path('/test/share/cores'), 0, ['1', '0', '0', '11', '2'])

    def test_summary_only_skips_the_pipe_and_share(self):
        fields = ['12', '1000', '1000', '11', '1']
        for mode in ([], ['--summary']):
            with self.subTest(mode=mode), mock.patch.object(core_dump.sys, 'argv', ['core-dump', *mode, *fields]), \
                    mock.patch.object(core_dump.os, 'readlink', return_value='/usr/bin/example'), \
                    mock.patch.object(core_dump, 'open', side_effect=OSError(), create=True), \
                    mock.patch.object(core_dump, 'log') as log, \
                    mock.patch.object(core_dump, 'capture_as_portwyn') as capture:
                core_dump.main()
                capture.assert_not_called()
                log.assert_called_once_with('PORTWYN_NATIVE_CRASH:{"signal":11,"module":"example","exit":139}', None)


if __name__ == '__main__':
    unittest.main()
