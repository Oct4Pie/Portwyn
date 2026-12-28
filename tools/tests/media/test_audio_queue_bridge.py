"""The Mac audio callback reports the size that was played. No sound is made."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
HARNESS = r"""
#include <pthread.h>
#include <stdio.h>
static void refill(void);
/* The writer takes the buffer as soon as the callback lets go of the lock. */
static int unlock_and_refill(pthread_mutex_t *lock) {
    int result = pthread_mutex_unlock(lock);
    refill();
    return result;
}
#define pthread_mutex_unlock unlock_and_refill
#include "audio_queue_bridge.c"
#undef pthread_mutex_unlock

static AudioQueueBuffer buffer = {.mAudioDataByteSize = 1024};
static PortwynAudioOutput output = {
    .lock = PTHREAD_MUTEX_INITIALIZER, .available = PTHREAD_COND_INITIALIZER};
static void refill(void) {
    if (!output.in_use[0]) {
        output.in_use[0] = 1;
        buffer.mAudioDataByteSize = 4096;
    }
}
static void finished(void *context, uint32_t bytes) {
    (void)context;
    printf("%u\n", bytes);
}
int main(void) {
    output.buffers[0] = &buffer;
    output.in_use[0] = 1;
    output.finished = finished;
    output_callback(&output, NULL, &buffer);
    return 0;
}
"""


@unittest.skipUnless(sys.platform == 'darwin', 'AudioToolbox is macOS only')
class AudioQueueBridgeTests(unittest.TestCase):
    def test_a_buffer_refilled_at_once_counts_with_the_size_that_played(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / 'harness.c'
            program = Path(directory) / 'harness'
            source.write_text(HARNESS)
            subprocess.run(
                ['cc', '-I', ROOT / 'crates/portwyn-vmm/src', source, '-o', program,
                 '-framework', 'AudioToolbox'], check=True)
            played = subprocess.run([program], check=True, capture_output=True, text=True)
        self.assertEqual(played.stdout, '1024\n')


if __name__ == '__main__':
    unittest.main()
