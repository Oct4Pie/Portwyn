"""Standalone TrackMania's launcher and game share settings, not unrelated programs."""
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest


SOURCE = Path(__file__).resolve().parents[3] / "guest/runtime/portwyn-open-exe"
MAIN, LAUNCHER = "TmForever.exe", "TmForeverLauncher.exe"
REPLAY = "GameData/Tracks/Replays/Bench.Replay.Gbx"


class StandalonePrefixTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.game = self.root / "Downloads" / "Stadium game"
        self.game.mkdir(parents=True)
        for name in (MAIN, LAUNCHER, REPLAY, "Unrelated.exe"):
            target = self.game / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.touch()
        helpers = self.root / "bin"
        helpers.mkdir()
        self.env = dict(HOME=str(self.root), PATH=f"{helpers}:{os.defpath}",
                        RECORDED=str(self.root / "recorded"))
        for name, body in {
            "portwyn-steam-prefix": "import os\nprint(os.getenv('STORE_RESULT', ''))",
            "portwyn-title-key": "print('test-title')",
            "portwyn-run-logged": "import os, pathlib\n"
                "pathlib.Path(os.environ['RECORDED']).write_text(os.environ['STEAM_COMPAT_DATA_PATH'])",
            "md5sum": "import hashlib,sys\nprint(hashlib.md5(sys.stdin.buffer.read()).hexdigest())",
        }.items():
            file = helpers / name
            file.write_text(f"#!{sys.executable}\n{body}\n")
            file.chmod(0o700)
        self.entry = self.root / "launcher"
        self.entry.write_text(SOURCE.read_text().replace("/usr/local/bin/portwyn-", f"{helpers}/portwyn-"))

    def path(self, exe):
        key = hashlib.md5(os.fsencode(self.game)).hexdigest()[:12]
        return self.root / ".local/share/portwyn/proton-prefixes" / f"{Path(exe).stem}-{key}"

    def launch(self, exe):
        subprocess.run(["/bin/sh", self.entry, self.game / exe], env=self.env,
                       capture_output=True, check=True, timeout=10)
        return Path(Path(self.env["RECORDED"]).read_text())

    def test_a_relative_path_names_the_same_game(self):
        chosen = self.launch("Unrelated.exe")
        subprocess.run(["/bin/sh", self.entry, "Unrelated.exe"], env=self.env, cwd=self.game,
                       capture_output=True, check=True, timeout=30)
        self.assertEqual(Path(Path(self.env["RECORDED"]).read_text()).parent, chosen.parent)
        # The working directory can be spelled through a link (macOS's /var).
        log = (self.root / ".cache" / "portwyn/games/Unrelated.log").read_text()
        programs = [line.split(None, 1)[1] for line in log.splitlines() if line.startswith("program:")]
        self.assertEqual([Path(program).is_absolute() for program in programs], [True, True])
        self.assertTrue(os.path.samefile(*programs))

    def test_verbose_logs_keep_the_newest_twenty_runs_of_each_program(self):
        if sys.platform == "darwin":  # Its head can't count from the end.
            head = self.root / "bin/head"
            head.write_text(f"#!{sys.executable}\nimport sys\nlines = sys.stdin.readlines()\n"
                            "sys.stdout.writelines(lines[:int(sys.argv[2])])\n")
            head.chmod(0o700)
        logs = self.root / "verbose"
        for program in ("Unrelated", "Other"):
            for run in range(25):
                (logs / program / f"2020010{run // 10}T00000{run % 10}Z-1").mkdir(parents=True)
        self.env.update(PROTON_LOG="1", PROTON_LOG_DIR=str(logs))
        self.launch("Unrelated.exe")
        kept = sorted(run.name for run in (logs / "Unrelated").iterdir())
        self.assertEqual(len(kept), 20)
        self.assertEqual(kept[0], "20200100T000006Z-1")
        self.assertFalse(kept[-1].startswith("2020"), "the new run's folder went")
        self.assertEqual(len(list((logs / "Other").iterdir())), 25)

    def test_names_without_latin_letters_get_their_own_prefix(self):
        prefixes = self.path("x").parent
        games = ["\u6771\u65b9.exe", "\u30b2\u30fc\u30e0.exe", "..exe", "...exe"]
        for name in games:
            (self.game / name).touch()
        chosen = [self.launch(name) for name in games]
        self.assertEqual(len(set(chosen)), 4)
        self.assertTrue(all(path.parent == prefixes and path.name.startswith("program-") for path in chosen))
        self.assertEqual([self.launch(name) for name in games], chosen)
        # A prefix from before keeps its game.
        self.path("program.exe").mkdir()
        (self.game / "\u9b54.exe").touch()
        self.assertEqual(self.launch("\u9b54.exe"), self.path("program.exe"))

    def test_first_run_in_either_order_selects_main(self):
        for first, second in ((LAUNCHER, MAIN), (MAIN, LAUNCHER)):
            expected = self.path(MAIN)
            self.assertEqual(self.launch(first), expected)
            self.assertEqual(self.launch(second), expected)
            self.assertFalse(self.path(LAUNCHER).exists())
            expected.rmdir()

    def test_unique_legacy_launcher_is_kept_and_main_uses_it(self):
        legacy = self.path(LAUNCHER)
        legacy.mkdir(parents=True)
        (legacy / "keep").write_text("settings")
        self.assertEqual(self.launch(MAIN), legacy)
        self.assertEqual(self.launch(LAUNCHER), legacy)
        self.assertFalse(self.path(MAIN).exists())
        self.assertEqual((legacy / "keep").read_text(), "settings")

    def test_two_existing_prefixes_are_not_merged(self):
        for exe in (MAIN, LAUNCHER):
            self.path(exe).mkdir(parents=True)
            (self.path(exe) / "keep").write_text(exe)
        for exe in (LAUNCHER, MAIN):
            self.assertEqual(self.launch(exe), self.path(exe))
            self.assertEqual((self.path(exe) / "keep").read_text(), exe)

    def test_unrelated_program_and_loose_exes_keep_independent_paths(self):
        self.assertEqual(self.launch("Unrelated.exe"), self.path("Unrelated.exe"))
        (self.game / REPLAY).unlink()
        self.assertEqual(self.launch(LAUNCHER), self.path(LAUNCHER))
        self.assertEqual(self.launch(MAIN), self.path(MAIN))

    def test_symlinked_sibling_prefix_is_not_selected(self):
        other = self.root / "different-game"
        other.mkdir()
        self.path(MAIN).parent.mkdir(parents=True)
        self.path(MAIN).symlink_to(other, target_is_directory=True)
        self.assertEqual(self.launch(LAUNCHER), self.path(LAUNCHER))
        self.assertEqual(list(other.iterdir()), [])

    def test_known_steam_install_keeps_store_owned_prefix(self):
        store_prefix = self.root / "steamapps/compatdata/11020"
        self.env["STORE_RESULT"] = f"11020\n{store_prefix}"
        self.assertEqual(self.launch(LAUNCHER), store_prefix)
        self.assertFalse(self.path(MAIN).exists())


class ControllerHelper(unittest.TestCase):
    def test_xalia_starts_only_with_a_controller_or_a_player_choice(self):
        source = SOURCE.with_name('proton-run').read_text()
        block = source[source.index('if test -z "${PROTON_USE_XALIA+set}"'):]
        block = block[:block.index('\nfi\n') + 4]
        with tempfile.TemporaryDirectory() as directory:
            script = 'set -eu\n' + block.replace('/dev/input', directory) + 'printf "%s" "${PROTON_USE_XALIA-unset}"'

            def run(**env):
                return subprocess.run(['sh', '-c', script], env=env, capture_output=True, text=True, check=True).stdout
            self.assertEqual(run(), '0')
            self.assertEqual(run(PROTON_USE_XALIA='1'), '1')
            for name in ('js0', 'js1'):
                (Path(directory) / name).touch()
            self.assertEqual(run(), 'unset')
            self.assertEqual(run(PROTON_USE_XALIA='0'), '0')


class StoreIdentity(unittest.TestCase):
    def test_a_heroic_game_never_carries_a_steam_id(self):
        source = SOURCE.with_name('proton-run').read_text()
        start = source.index('if test "${PORTWYN_HEROIC:-0}" = 1; then')
        end = source.index('export PROTON_USE_ARM64=1', start)
        script = 'set -eu\n' + source[start:end] + 'echo "$SteamAppId $SteamGameId ${STEAM_COMPAT_APP_ID-unset}"'

        def run(**env):
            return subprocess.run(['sh', '-c', script], capture_output=True, text=True, check=True,
                                  env=dict(steam_verb='waitforexitandrun', shader_replay='0', steam_driver_probe='0',
                                           PORTWYN_STEAM_TOOL_ROOT='/tool', SteamAppId='620', SteamGameId='620',
                                           STEAM_COMPAT_APP_ID='620') | env).stdout.split()
        self.assertEqual(run(), ['620', '620', '620'])
        self.assertEqual(run(PORTWYN_HEROIC='1'), ['0', '0', '0'])


class ExecutableFormatTests(unittest.TestCase):
    def test_the_kernel_hands_windows_programs_to_the_launcher(self):
        init = (SOURCE.parent / 'portwyn-runtime-init').read_text()
        line = re.search(r"printf '(:.*)' > /proc/sys/fs/binfmt_misc/register", init)[1]
        line = subprocess.run(['sh', '-c', f"printf '{line}'"], check=True, capture_output=True).stdout
        # Documentation/admin-guide/binfmt-misc.rst: :name:type:offset:magic:mask:interpreter:flags
        name, kind, offset, magic, mask, interpreter, flags = line.rstrip(b'\n').split(b':')[1:]
        self.assertEqual((name, kind, mask), (b'portwyn-pe', b'M', b''))
        start = int(offset or 0)
        self.assertEqual(bytes.fromhex('4d5a9000')[start:start + len(magic)], magic)
        self.assertNotEqual(b'\x7fELF'[start:start + len(magic)], magic)
        # P and C would change what the launcher gets as arguments and who it runs as.
        self.assertEqual(flags, b'')
        builder = (SOURCE.parents[2] / 'scripts/build-runtime-guest').read_text()
        self.assertIn(f'"$stage{interpreter.decode()}"', builder)


if __name__ == "__main__":
    unittest.main()
