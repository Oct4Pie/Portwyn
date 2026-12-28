"""Run the patched part of winepulse's stop."""
from pathlib import Path
import subprocess
import tempfile
import unittest

PATCH = Path(__file__).resolve().parents[3] / 'patches/proton-exp11/0065-wine-pause-stopped-recordings.patch'


def stop(source):
    with tempfile.TemporaryDirectory() as directory:
        exe = Path(directory) / 'test'
        subprocess.run(['cc', '-std=gnu11', '-Wall', '-Werror', '-Wno-unused-function', '-x', 'c', '-', '-o', exe],
                       input=source, text=True, check=True)
        return subprocess.run([exe], capture_output=True, text=True, timeout=60)


class StoppedRecording(unittest.TestCase):
    def test_stop_pauses_recordings_and_playback(self):
        lines = PATCH.read_text().split('\n@@ ')[1].splitlines()[1:]
        body = '\n'.join(line[1:] for line in lines if not line.startswith('-'))
        body = body[body.index('    params->result = S_OK;'):body.index('    if (SUCCEEDED(')]
        result = stop(PROGRAM.replace('BODY', body))
        self.assertEqual(result.returncode, 0, result.stderr)


PROGRAM = r"""
#include <assert.h>
enum { eRender, eCapture };
enum { S_OK, E_FAIL };
struct stream { int dataflow, *stream; };
struct params { int result; };
static int works;
static void pulse_op_cb(void) {}
static int pa_stream_cork(int *corked, int on, void (*cb)(void), int *success) {
    if (works) *corked = on;
    *success = works;
    return 1;
}
static int wait_pa_operation_complete(int operation) { return operation; }
static void stop(struct stream *stream, struct params *params) {
    int success;
BODY
}
int main(void) {
    for (int flow = eRender; flow <= eCapture; flow++)
        for (works = 0; works < 2; works++) {
            int corked = 0;
            struct stream stream = { flow, &corked };
            struct params params = { -1 };
            stop(&stream, &params);
            assert(corked == works && params.result == (works ? S_OK : E_FAIL));
        }
}
"""


if __name__ == '__main__':
    unittest.main()
