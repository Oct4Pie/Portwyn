#include <AudioToolbox/AudioToolbox.h>
#include <errno.h>
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

enum {
    /* One per guest period (4 KiB at 1024 frames), more than a player queues. */
    PORTWYN_AUDIO_BUFFER_COUNT = 32,
    PORTWYN_AUDIO_BUFFER_BYTES = 4 * 1024,
};

/* A buffer still plays on time if it follows the last one within one device
   cycle (10.7 ms on the built-in speakers). */
static const uint64_t PORTWYN_AUDIO_DRY_NS = 10 * 1000 * 1000;

typedef struct {
    AudioQueueRef queue;
    AudioQueueBufferRef buffers[PORTWYN_AUDIO_BUFFER_COUNT];
    int in_use[PORTWYN_AUDIO_BUFFER_COUNT];
    pthread_mutex_t lock;
    pthread_cond_t available;
    int started;
    int stopping;
    /* When the last buffer came back; 0 before the first one. */
    uint64_t returned_at;
    void (*finished)(void *, uint32_t);
    void *context;
} PortwynAudioOutput;

static void output_callback(void *opaque, AudioQueueRef queue, AudioQueueBufferRef buffer) {
    (void)queue;
    PortwynAudioOutput *output = (PortwynAudioOutput *)opaque;
    if (output == NULL) {
        return;
    }
    /* A free buffer can be filled again at once. */
    UInt32 played = buffer->mAudioDataByteSize;
    pthread_mutex_lock(&output->lock);
    for (size_t index = 0; index < PORTWYN_AUDIO_BUFFER_COUNT; ++index) {
        if (output->buffers[index] == buffer) {
            output->in_use[index] = 0;
            output->returned_at = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
            break;
        }
    }
    pthread_cond_signal(&output->available);
    pthread_mutex_unlock(&output->lock);
    output->finished(output->context, played);
}

/* `finished` gets each played buffer's size, on a thread of macOS. */
void *portwyn_audio_output_new(uint32_t sample_rate, uint32_t channels, uint32_t bits_per_sample,
                             void (*finished)(void *, uint32_t), void *context) {
    if (finished == NULL || sample_rate == 0 || channels == 0 || bits_per_sample != 16) {
        return NULL;
    }
    PortwynAudioOutput *output = calloc(1, sizeof(*output));
    if (output == NULL) {
        return NULL;
    }
    output->finished = finished;
    output->context = context;
    if (pthread_mutex_init(&output->lock, NULL) != 0 ||
        pthread_cond_init(&output->available, NULL) != 0) {
        free(output);
        return NULL;
    }

    AudioStreamBasicDescription format = {0};
    format.mSampleRate = (Float64)sample_rate;
    format.mFormatID = kAudioFormatLinearPCM;
    format.mFormatFlags = kLinearPCMFormatFlagIsSignedInteger | kLinearPCMFormatFlagIsPacked;
    format.mFramesPerPacket = 1;
    format.mChannelsPerFrame = channels;
    format.mBitsPerChannel = bits_per_sample;
    format.mBytesPerFrame = channels * (bits_per_sample / 8);
    format.mBytesPerPacket = format.mBytesPerFrame;

    OSStatus status = AudioQueueNewOutput(
        &format, output_callback, output, NULL, NULL, 0, &output->queue);
    if (status != noErr) {
        pthread_cond_destroy(&output->available);
        pthread_mutex_destroy(&output->lock);
        free(output);
        return NULL;
    }
    for (size_t index = 0; index < PORTWYN_AUDIO_BUFFER_COUNT; ++index) {
        status = AudioQueueAllocateBuffer(
            output->queue, PORTWYN_AUDIO_BUFFER_BYTES, &output->buffers[index]);
        if (status != noErr) {
            AudioQueueDispose(output->queue, true);
            pthread_cond_destroy(&output->available);
            pthread_mutex_destroy(&output->lock);
            free(output);
            return NULL;
        }
    }
    return output;
}

/* Returns a free buffer index, -1 while stopping, or -2 once the deadline
   passed. */
static int acquire_buffer(PortwynAudioOutput *output, const struct timespec *deadline) {
    pthread_mutex_lock(&output->lock);
    for (;;) {
        if (output->stopping) {
            pthread_mutex_unlock(&output->lock);
            return -1;
        }
        for (size_t index = 0; index < PORTWYN_AUDIO_BUFFER_COUNT; ++index) {
            if (!output->in_use[index]) {
                output->in_use[index] = 1;
                pthread_mutex_unlock(&output->lock);
                return (int)index;
            }
        }
        if (pthread_cond_timedwait(&output->available, &output->lock, deadline) == ETIMEDOUT) {
            pthread_mutex_unlock(&output->lock);
            return -2;
        }
    }
}

/* The queue's clock runs on while it has nothing to play, and it skips new
   sound by as much. Start its timeline again after such a gap. */
static OSStatus restart_if_dry(PortwynAudioOutput *output) {
    pthread_mutex_lock(&output->lock);
    int dry = output->returned_at != 0 &&
              clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - output->returned_at >= PORTWYN_AUDIO_DRY_NS;
    for (size_t index = 0; index < PORTWYN_AUDIO_BUFFER_COUNT; ++index) {
        dry = dry && !output->in_use[index];
    }
    pthread_mutex_unlock(&output->lock);
    return dry ? AudioQueueReset(output->queue) : noErr;
}

/* Copies PCM into native buffers, waiting at most `timeout_ms` in total for
   free buffers. `*accepted` reports how many bytes were enqueued; a short
   count with status 0 means the deadline passed and the caller owns the
   remainder. Nonzero status is an AudioToolbox error or -1 for bad
   arguments/stopping. */
int portwyn_audio_output_write(void *opaque, const uint8_t *bytes, size_t length,
                             uint32_t timeout_ms, size_t *accepted) {
    PortwynAudioOutput *output = (PortwynAudioOutput *)opaque;
    if (output == NULL || bytes == NULL || length == 0 || accepted == NULL) {
        return -1;
    }
    *accepted = 0;
    /* pthread_cond_timedwait takes a CLOCK_REALTIME deadline. */
    struct timespec deadline;
    if (clock_gettime(CLOCK_REALTIME, &deadline) != 0) {
        return -1;
    }
    deadline.tv_sec += (time_t)(timeout_ms / 1000);
    deadline.tv_nsec += (long)(timeout_ms % 1000) * 1000000L;
    if (deadline.tv_nsec >= 1000000000L) {
        deadline.tv_sec += 1;
        deadline.tv_nsec -= 1000000000L;
    }
    OSStatus status = restart_if_dry(output);
    if (status != noErr) {
        return (int)status;
    }
    size_t offset = 0;
    while (offset < length) {
        int index = acquire_buffer(output, &deadline);
        if (index == -2) {
            return 0;
        }
        if (index < 0) {
            return -1;
        }
        size_t count = length - offset;
        if (count > PORTWYN_AUDIO_BUFFER_BYTES) {
            count = PORTWYN_AUDIO_BUFFER_BYTES;
        }
        AudioQueueBufferRef buffer = output->buffers[index];
        memcpy(buffer->mAudioData, bytes + offset, count);
        buffer->mAudioDataByteSize = (UInt32)count;
        status = AudioQueueEnqueueBuffer(output->queue, buffer, 0, NULL);
        if (status != noErr) {
            pthread_mutex_lock(&output->lock);
            output->in_use[index] = 0;
            pthread_cond_signal(&output->available);
            pthread_mutex_unlock(&output->lock);
            return (int)status;
        }
        offset += count;
        *accepted = offset;
        if (!output->started) {
            status = AudioQueueStart(output->queue, NULL);
            if (status != noErr) {
                return (int)status;
            }
            output->started = 1;
        }
    }
    return 0;
}

/* Call from the thread that writes. */
int portwyn_audio_output_pause(void *opaque) {
    PortwynAudioOutput *output = (PortwynAudioOutput *)opaque;
    if (!output->started) {
        return 0;
    }
    OSStatus status = AudioQueuePause(output->queue);
    if (status == noErr) {
        output->started = 0;
    }
    return (int)status;
}

void portwyn_audio_output_free(void *opaque) {
    PortwynAudioOutput *output = (PortwynAudioOutput *)opaque;
    if (output == NULL) {
        return;
    }
    pthread_mutex_lock(&output->lock);
    output->stopping = 1;
    pthread_cond_broadcast(&output->available);
    pthread_mutex_unlock(&output->lock);
    if (output->queue != NULL) {
        AudioQueueStop(output->queue, true);
        AudioQueueDispose(output->queue, true);
    }
    pthread_cond_destroy(&output->available);
    pthread_mutex_destroy(&output->lock);
    free(output);
}
