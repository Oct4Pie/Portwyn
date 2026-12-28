/* Seek at random during playback and check that the right frame follows.
 * media-seek mf|directshow FILE REPORT SEEKS
 * media-seek refuse - REPORT 1   a source that refuses to start after a seek
 * Synthetic 25 fps clips only; run in a disposable prefix. */
#define COBJMACROS
#include <windows.h>
#include <mfapi.h>
#include <mfidl.h>
#include <mferror.h>
#include <mfreadwrite.h>
#include <dshow.h>
#include <qedit.h>
#include <stdio.h>

#define FRAME 400000   /* 25 fps, in 100 ns */
#define FRAMES 4096
#define STALL_MS 15000

static FILE *report;
static volatile LONG progress, seeks;
static struct { LONGLONG time; DWORD hash; } known[FRAMES];
static unsigned known_count;
static unsigned rand_state = 1;

static unsigned rnd(unsigned limit)
{
    rand_state = rand_state * 1103515245u + 12345u;
    return (rand_state >> 16) % limit;
}

static DWORD WINAPI watchdog(void *unused)
{
    LONG seen = -1;
    DWORD since = GetTickCount();
    (void)unused;
    for (;;)
    {
        Sleep(100);
        if (progress != seen) { seen = progress; since = GetTickCount(); }
        else if (GetTickCount() - since > STALL_MS)
        {
            fprintf(report, "MEDIA_SEEK_STALL seek=%ld\n", seeks);
            fflush(report);
            TerminateProcess(GetCurrentProcess(), 3);
        }
    }
    return 0;
}

static DWORD hash_bytes(const BYTE *data, DWORD size)
{
    DWORD hash = 2166136261u;
    while (size--) hash = (hash ^ *data++) * 16777619u;
    return hash;
}

/* Mean Y, U and V of each 16x16 block, compared with the source picture by media_regression.py. */
static void print_picture(const BYTE *data)
{
    fprintf(report, "MEDIA_PICTURE ");
    for (unsigned row = 0; row < 96; row += 16)
        for (unsigned column = 0; column < 128; column += 16)
        {
            unsigned y = 0, u = 0, v = 0;
            for (unsigned i = 0; i < 256; ++i) y += data[(row + i / 16) * 128 + column + i % 16];
            for (unsigned i = 0; i < 64; ++i)
            {
                const BYTE *uv = data + 128 * 96 + (row / 2 + i / 8) * 128 + column + i % 8 * 2;
                u += uv[0]; v += uv[1];
            }
            fprintf(report, "%02x%02x%02x", y / 256, u / 64, v / 64);
        }
    fprintf(report, "\n");
}

static HRESULT read_sample(IMFSourceReader *reader, DWORD stream, BOOL video, LONGLONG *time, DWORD *hash,
        BOOL *end, BOOL picture)
{
    IMFSample *sample = NULL;
    IMFMediaBuffer *buffer = NULL;
    DWORD flags = 0, size;
    BYTE *data;
    HRESULT hr;

    *end = FALSE;
    do
    {
        hr = IMFSourceReader_ReadSample(reader, stream, 0, NULL, &flags, time, &sample);
        InterlockedIncrement(&progress);
        if (FAILED(hr)) return hr;
        if (flags & MF_SOURCE_READERF_ERROR) { hr = E_FAIL; break; }
        if (flags & MF_SOURCE_READERF_ENDOFSTREAM) *end = TRUE;
    } while (!sample && !*end);
    if (!sample) return hr;
    if (SUCCEEDED(hr)) hr = IMFSample_ConvertToContiguousBuffer(sample, &buffer);
    if (SUCCEEDED(hr)) hr = IMFMediaBuffer_Lock(buffer, &data, NULL, &size);
    if (SUCCEEDED(hr))
    {
        *hash = hash_bytes(data, size);
        if (picture && video && size == 128 * 96 * 3 / 2) print_picture(data);
        IMFMediaBuffer_Unlock(buffer);
    }
    if (buffer) IMFMediaBuffer_Release(buffer);
    IMFSample_Release(sample);
    return hr;
}

/* The nearest frame of the first pass. */
static int find_time(LONGLONG time)
{
    int best = 0;
    for (unsigned i = 1; i < known_count; ++i)
        if (llabs(known[i].time - time) < llabs(known[best].time - time)) best = i;
    return best;
}

static HRESULT seek_reader(const WCHAR *path, unsigned count)
{
    IMFSourceReader *reader = NULL;
    IMFMediaType *type = NULL;
    DWORD stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM, hash = 0;
    unsigned late = 0, wrong = 0, stale = 0, left;
    LONGLONG time, worst = 0;
    BOOL video = TRUE, end;
    HRESULT hr = MFCreateSourceReaderFromURL(path, NULL, &reader);

    if (FAILED(hr)) return hr;
    IMFSourceReader_SetStreamSelection(reader, MF_SOURCE_READER_ALL_STREAMS, FALSE);
    if (FAILED(IMFSourceReader_SetStreamSelection(reader, stream, TRUE)))
    {
        video = FALSE;
        stream = MF_SOURCE_READER_FIRST_AUDIO_STREAM;
        if (FAILED(hr = IMFSourceReader_SetStreamSelection(reader, stream, TRUE))) goto done;
    }
    if (FAILED(hr = MFCreateMediaType(&type))) goto done;
    IMFMediaType_SetGUID(type, &MF_MT_MAJOR_TYPE, video ? &MFMediaType_Video : &MFMediaType_Audio);
    IMFMediaType_SetGUID(type, &MF_MT_SUBTYPE, video ? &MFVideoFormat_NV12 : &MFAudioFormat_PCM);
    if (FAILED(hr = IMFSourceReader_SetCurrentMediaType(reader, stream, NULL, type))) goto done;
    do
    {
        hr = read_sample(reader, stream, video, &time, &hash, &end, known_count == 25);
        if (FAILED(hr)) goto done;
        if (!end && known_count < FRAMES)
        {
            known[known_count].time = time;
            known[known_count++].hash = hash;
        }
    } while (!end);
    if (known_count < 10) { hr = E_FAIL; goto done; }

    for (unsigned i = 0; i < count; ++i)
    {
        /* From inside a frame, so that rounding can't pick its neighbour. */
        unsigned target = rnd(known_count - 2);
        PROPVARIANT position = {0};
        LONGLONG before = time;
        position.vt = VT_I8;
        position.hVal.QuadPart = known[target].time + (video ? FRAME / 2 : 0);
        ++seeks;
        if (FAILED(hr = IMFSourceReader_SetCurrentPosition(reader, &GUID_NULL, &position)))
        {
            fprintf(report, "MEDIA_SEEK_FAILED seek=%u\n", i);
            goto done;
        }
        InterlockedIncrement(&progress);
        if (FAILED(hr = read_sample(reader, stream, video, &time, &hash, &end, FALSE))) goto done;
        /* Frames the decoder still held may come first. The source then starts at or before the target. */
        for (left = 0; !end && left < 32 && time > position.hVal.QuadPart + (video ? FRAME / 2 : 1000000); ++left)
            if (FAILED(hr = read_sample(reader, stream, video, &time, &hash, &end, FALSE))) goto done;
        if (left > stale) stale = left;
        if (end || left == 32)
        {
            if (!late++) fprintf(report, "MEDIA_SEEK_LATE seek=%u before=%lld target=%lld got=%lld end=%d\n",
                    i, before, position.hVal.QuadPart, time, end);
            continue;
        }
        while (video && !end && time + FRAME / 2 < known[target].time)
            if (FAILED(hr = read_sample(reader, stream, video, &time, &hash, &end, FALSE))) goto done;
        if (llabs(time - position.hVal.QuadPart) > worst) worst = llabs(time - position.hVal.QuadPart);
        if (video && (end || known[find_time(time)].hash != hash))
        {
            if (!wrong++) fprintf(report, "MEDIA_SEEK_WRONG seek=%u target=%lld got=%lld end=%d\n", i, known[target].time, time, end);
            continue;
        }
        for (unsigned more = rnd(5); more && !end; --more)
            if (FAILED(hr = read_sample(reader, stream, video, &time, &hash, &end, FALSE))) goto done;
    }
    fprintf(report, "MEDIA_SEEK kind=%s frames=%u seeks=%u late=%u wrong=%u stale=%u worst=%lld\n",
            video ? "video" : "audio", known_count, count, late, wrong, stale, worst);
    if (late || wrong || (!video && worst > 5000000)) hr = E_FAIL;
done:
    if (type) IMFMediaType_Release(type);
    IMFSourceReader_Release(reader);
    return hr;
}

/* A PCM source whose second start fails. */
struct refusing_source
{
    IMFMediaSource source;
    IMFMediaStream stream;
    IMFMediaEventQueue *events, *stream_events;
    IMFPresentationDescriptor *presentation;
    IMFStreamDescriptor *descriptor;
    LONG starts;
    LONGLONG time;
};
#define FROM_SOURCE(iface) CONTAINING_RECORD(iface, struct refusing_source, source)
#define FROM_STREAM(iface) CONTAINING_RECORD(iface, struct refusing_source, stream)

static HRESULT STDMETHODCALLTYPE source_query(IMFMediaSource *iface, REFIID iid, void **out)
{
    if (!IsEqualGUID(iid, &IID_IUnknown) && !IsEqualGUID(iid, &IID_IMFMediaEventGenerator)
            && !IsEqualGUID(iid, &IID_IMFMediaSource)) { *out = NULL; return E_NOINTERFACE; }
    *out = iface;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE stream_query(IMFMediaStream *iface, REFIID iid, void **out)
{
    if (!IsEqualGUID(iid, &IID_IUnknown) && !IsEqualGUID(iid, &IID_IMFMediaEventGenerator)
            && !IsEqualGUID(iid, &IID_IMFMediaStream)) { *out = NULL; return E_NOINTERFACE; }
    *out = iface;
    return S_OK;
}
/* Lives until the process ends. */
static ULONG STDMETHODCALLTYPE source_ref(IMFMediaSource *iface) { (void)iface; return 2; }
static ULONG STDMETHODCALLTYPE stream_ref(IMFMediaStream *iface) { (void)iface; return 2; }

#define EVENT_METHODS(name, type, from, queue) \
static HRESULT STDMETHODCALLTYPE name##_get(type *iface, DWORD flags, IMFMediaEvent **event) \
{ return IMFMediaEventQueue_GetEvent(from(iface)->queue, flags, event); } \
static HRESULT STDMETHODCALLTYPE name##_begin(type *iface, IMFAsyncCallback *callback, IUnknown *state) \
{ return IMFMediaEventQueue_BeginGetEvent(from(iface)->queue, callback, state); } \
static HRESULT STDMETHODCALLTYPE name##_end(type *iface, IMFAsyncResult *result, IMFMediaEvent **event) \
{ return IMFMediaEventQueue_EndGetEvent(from(iface)->queue, result, event); } \
static HRESULT STDMETHODCALLTYPE name##_put(type *iface, MediaEventType event, REFGUID extended, HRESULT hr, const PROPVARIANT *value) \
{ return IMFMediaEventQueue_QueueEventParamVar(from(iface)->queue, event, extended, hr, value); }
EVENT_METHODS(source, IMFMediaSource, FROM_SOURCE, events)
EVENT_METHODS(stream, IMFMediaStream, FROM_STREAM, stream_events)

static HRESULT STDMETHODCALLTYPE source_flags(IMFMediaSource *iface, DWORD *flags)
{ (void)iface; *flags = MFMEDIASOURCE_CAN_SEEK; return S_OK; }
static HRESULT STDMETHODCALLTYPE source_presentation(IMFMediaSource *iface, IMFPresentationDescriptor **out)
{ return IMFPresentationDescriptor_Clone(FROM_SOURCE(iface)->presentation, out); }
static HRESULT STDMETHODCALLTYPE source_start(IMFMediaSource *iface, IMFPresentationDescriptor *presentation,
        const GUID *format, const PROPVARIANT *position)
{
    struct refusing_source *source = FROM_SOURCE(iface);
    (void)presentation; (void)format;
    if (InterlockedIncrement(&source->starts) > 1) return MF_E_INVALIDREQUEST;
    IMFMediaEventQueue_QueueEventParamUnk(source->events, MENewStream, &GUID_NULL, S_OK, (IUnknown *)&source->stream);
    IMFMediaEventQueue_QueueEventParamVar(source->events, MESourceStarted, &GUID_NULL, S_OK, position);
    return IMFMediaEventQueue_QueueEventParamVar(source->stream_events, MEStreamStarted, &GUID_NULL, S_OK, position);
}
static HRESULT STDMETHODCALLTYPE source_stop(IMFMediaSource *iface)
{ return IMFMediaEventQueue_QueueEventParamVar(FROM_SOURCE(iface)->events, MESourceStopped, &GUID_NULL, S_OK, NULL); }
static HRESULT STDMETHODCALLTYPE source_pause(IMFMediaSource *iface) { (void)iface; return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE source_shutdown(IMFMediaSource *iface) { (void)iface; return S_OK; }

static HRESULT STDMETHODCALLTYPE stream_source(IMFMediaStream *iface, IMFMediaSource **out)
{ *out = &FROM_STREAM(iface)->source; return S_OK; }
static HRESULT STDMETHODCALLTYPE stream_descriptor(IMFMediaStream *iface, IMFStreamDescriptor **out)
{ *out = FROM_STREAM(iface)->descriptor; IMFStreamDescriptor_AddRef(*out); return S_OK; }
static HRESULT STDMETHODCALLTYPE stream_request(IMFMediaStream *iface, IUnknown *token)
{
    struct refusing_source *source = FROM_STREAM(iface);
    IMFMediaBuffer *buffer;
    IMFSample *sample;
    HRESULT hr;
    if (FAILED(hr = MFCreateMemoryBuffer(8820, &buffer))) return hr;
    IMFMediaBuffer_SetCurrentLength(buffer, 8820);
    if (FAILED(hr = MFCreateSample(&sample))) return hr;
    IMFSample_AddBuffer(sample, buffer);
    IMFSample_SetSampleTime(sample, source->time);
    IMFSample_SetSampleDuration(sample, 1000000);
    if (token) IMFSample_SetUnknown(sample, &MFSampleExtension_Token, token);
    source->time += 1000000;
    hr = IMFMediaEventQueue_QueueEventParamUnk(source->stream_events, MEMediaSample, &GUID_NULL, S_OK, (IUnknown *)sample);
    IMFSample_Release(sample);
    IMFMediaBuffer_Release(buffer);
    return hr;
}

static IMFMediaSourceVtbl source_vtbl = {source_query, source_ref, source_ref, source_get, source_begin, source_end,
        source_put, source_flags, source_presentation, source_start, source_stop, source_pause, source_shutdown};
static IMFMediaStreamVtbl stream_vtbl = {stream_query, stream_ref, stream_ref, stream_get, stream_begin, stream_end,
        stream_put, stream_source, stream_descriptor, stream_request};

static HRESULT seek_refused(void)
{
    static struct refusing_source source;
    WAVEFORMATEX wave = {WAVE_FORMAT_PCM, 1, 44100, 88200, 2, 16, 0};
    IMFMediaTypeHandler *handler;
    IMFSourceReader *reader;
    IMFMediaType *type;
    PROPVARIANT position = {0};
    LONGLONG time = 0;
    DWORD hash;
    BOOL end;
    HRESULT hr, seek, read;

    source.source.lpVtbl = &source_vtbl;
    source.stream.lpVtbl = &stream_vtbl;
    if (FAILED(hr = MFCreateMediaType(&type))
            || FAILED(hr = MFInitMediaTypeFromWaveFormatEx(type, &wave, sizeof(wave)))
            || FAILED(hr = MFCreateStreamDescriptor(0, 1, &type, &source.descriptor))
            || FAILED(hr = IMFStreamDescriptor_GetMediaTypeHandler(source.descriptor, &handler))
            || FAILED(hr = IMFMediaTypeHandler_SetCurrentMediaType(handler, type))
            || FAILED(hr = MFCreatePresentationDescriptor(1, &source.descriptor, &source.presentation))
            || FAILED(hr = IMFPresentationDescriptor_SelectStream(source.presentation, 0))
            || FAILED(hr = MFCreateEventQueue(&source.events))
            || FAILED(hr = MFCreateEventQueue(&source.stream_events))
            || FAILED(hr = MFCreateSourceReaderFromMediaSource(&source.source, NULL, &reader))
            || FAILED(hr = read_sample(reader, MF_SOURCE_READER_FIRST_AUDIO_STREAM, FALSE, &time, &hash, &end, FALSE)))
        return hr;
    position.vt = VT_I8;
    ++seeks;
    seek = IMFSourceReader_SetCurrentPosition(reader, &GUID_NULL, &position);
    InterlockedIncrement(&progress);
    /* It may fail or go on from the old place, but it has to return. */
    read = read_sample(reader, MF_SOURCE_READER_FIRST_AUDIO_STREAM, FALSE, &time, &hash, &end, FALSE);
    fprintf(report, "MEDIA_SEEK kind=refuse starts=%ld seek=%08lx read=%08lx\n", source.starts, (unsigned long)seek, (unsigned long)read);
    return source.starts > 1 ? S_OK : E_FAIL;
}

/* DirectShow: the grabber sees each frame on its way to the renderer. */
static CRITICAL_SECTION lock;
static BOOL learning = TRUE;
static LONGLONG wanted = -1;
static unsigned after_seek;

static HRESULT STDMETHODCALLTYPE grab_query(ISampleGrabberCB *iface, REFIID iid, void **out)
{
    if (!IsEqualGUID(iid, &IID_IUnknown) && !IsEqualGUID(iid, &IID_ISampleGrabberCB)) { *out = NULL; return E_NOINTERFACE; }
    *out = iface;
    return S_OK;
}
static ULONG STDMETHODCALLTYPE grab_ref(ISampleGrabberCB *iface) { (void)iface; return 2; }
static HRESULT STDMETHODCALLTYPE grab_sample(ISampleGrabberCB *iface, double time, IMediaSample *sample)
{ (void)iface; (void)time; (void)sample; return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE grab_buffer(ISampleGrabberCB *iface, double seconds, BYTE *data, long size)
{
    DWORD hash = hash_bytes(data, size);
    (void)iface;
    EnterCriticalSection(&lock);
    if (learning)
    {
        if (known_count < FRAMES)
        {
            known[known_count].time = (LONGLONG)(seconds * 10000000);
            known[known_count++].hash = hash;
        }
    }
    else if (wanted >= 0)
    {
        ++after_seek;
        for (unsigned i = 0; i < known_count; ++i)
            /* The right picture, at most two frames from the target. */
            if (known[i].hash == hash && llabs(known[i].time - wanted) <= 2 * FRAME) { wanted = -1; break; }
    }
    LeaveCriticalSection(&lock);
    return S_OK;
}
static ISampleGrabberCBVtbl grab_vtbl = {grab_query, grab_ref, grab_ref, grab_sample, grab_buffer};
static ISampleGrabberCB grab_callback = {&grab_vtbl};

static void pump(DWORD duration)
{
    DWORD start = GetTickCount();
    do
    {
        MSG message;
        while (PeekMessageW(&message, NULL, 0, 0, PM_REMOVE)) { TranslateMessage(&message); DispatchMessageW(&message); }
        Sleep(1);
    } while (GetTickCount() - start < duration);
}

static HRESULT seek_directshow(const WCHAR *path, unsigned count)
{
    IGraphBuilder *graph;
    IBaseFilter *filter;
    ISampleGrabber *grabber;
    IMediaControl *control;
    IMediaSeeking *seeking;
    AM_MEDIA_TYPE type = {0};
    unsigned missed = 0, stale = 0, settled;
    HRESULT hr;

    InitializeCriticalSection(&lock);
    type.majortype = MEDIATYPE_Video;
    if (FAILED(hr = CoCreateInstance(&CLSID_FilterGraph, NULL, CLSCTX_INPROC_SERVER, &IID_IGraphBuilder, (void **)&graph))
            || FAILED(hr = CoCreateInstance(&CLSID_SampleGrabber, NULL, CLSCTX_INPROC_SERVER, &IID_IBaseFilter, (void **)&filter))
            || FAILED(hr = IBaseFilter_QueryInterface(filter, &IID_ISampleGrabber, (void **)&grabber))
            || FAILED(hr = ISampleGrabber_SetMediaType(grabber, &type))
            || FAILED(hr = ISampleGrabber_SetCallback(grabber, &grab_callback, 1))
            || FAILED(hr = IGraphBuilder_AddFilter(graph, filter, L"grabber"))
            || FAILED(hr = IGraphBuilder_RenderFile(graph, path, NULL))
            || FAILED(hr = ISampleGrabber_GetConnectedMediaType(grabber, &type))
            || FAILED(hr = IGraphBuilder_QueryInterface(graph, &IID_IMediaControl, (void **)&control))
            || FAILED(hr = IGraphBuilder_QueryInterface(graph, &IID_IMediaSeeking, (void **)&seeking))
            || FAILED(hr = IMediaControl_Run(control)))
        return hr;
    /* The first pass ends when no frame has come for a second. */
    do
    {
        settled = known_count;
        InterlockedIncrement(&progress);
        pump(1000);
    } while (known_count != settled || !settled);
    if (known_count < 10) return E_FAIL;
    learning = FALSE;

    for (unsigned i = 0; i < count; ++i)
    {
        LONGLONG target = known[rnd(known_count - 2)].time;
        DWORD start;
        BOOL found;
        ++seeks;
        /* No match counts until the flush is over. */
        hr = IMediaSeeking_SetPositions(seeking, &target, AM_SEEKING_AbsolutePositioning, NULL, AM_SEEKING_NoPositioning);
        InterlockedIncrement(&progress);
        if (FAILED(hr)) { fprintf(report, "MEDIA_SEEK_FAILED seek=%u\n", i); break; }
        EnterCriticalSection(&lock);
        wanted = target;
        after_seek = 0;
        LeaveCriticalSection(&lock);
        start = GetTickCount();
        do
        {
            pump(1);
            EnterCriticalSection(&lock);
            found = wanted < 0;
            LeaveCriticalSection(&lock);
        } while (!found && GetTickCount() - start < 3000);
        if (!found)
        {
            if (after_seek) ++stale; else ++missed;
            if (missed + stale == 1)
                fprintf(report, "MEDIA_SEEK_WRONG seek=%u target=%lld frames_after=%u\n", i, target, after_seek);
            if (missed + stale == 5) { hr = E_FAIL; break; }
        }
        InterlockedIncrement(&progress);
        pump(rnd(80));
    }
    IMediaControl_Stop(control);
    fprintf(report, "MEDIA_SEEK kind=directshow frames=%u seeks=%ld late=%u wrong=%u stale=0 worst=0\n", known_count, seeks, missed, stale);
    return FAILED(hr) || missed || stale ? E_FAIL : S_OK;
}

int wmain(int argc, WCHAR **argv)
{
    unsigned count;
    HRESULT hr;
    if (argc != 5 || !(count = _wtoi(argv[4])) || !(report = _wfopen(argv[3], L"w"))) return 2;
    setvbuf(report, NULL, _IONBF, 0);
    CloseHandle(CreateThread(NULL, 0, watchdog, NULL, 0, NULL));
    if (!wcscmp(argv[1], L"directshow"))
    {
        CoInitializeEx(NULL, COINIT_APARTMENTTHREADED);
        hr = seek_directshow(argv[2], count);
    }
    else
    {
        CoInitializeEx(NULL, COINIT_MULTITHREADED);
        if (SUCCEEDED(hr = MFStartup(MF_VERSION, MFSTARTUP_FULL)))
            hr = !wcscmp(argv[1], L"refuse") ? seek_refused() : seek_reader(argv[2], count);
    }
    fprintf(report, "MEDIA_RESULT kind=seek hr=%08lx seeks=%ld\n", (unsigned long)hr, seeks);
    fclose(report);
    /* No teardown: a stuck one is another test's subject. */
    TerminateProcess(GetCurrentProcess(), FAILED(hr));
    return 1;
}
