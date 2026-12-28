/* windows_media_loop loop|aloop|aloop3|restart|any|anyoff|both FILE REPORT COUNT: play to the end, seek to the start, again.
 * windows_media_loop arefuse - REPORT COUNT: asynchronous seeks that the source refuses.
 * any, anyoff and both play sound and picture together: any reads the next stream, anyoff also deselects a stream
 * at its end, both reads each stream asynchronously. Every pass has to return all frames of both.
 * aloop3 keeps three reads open. restart seeks to the start after 20 frames; no older frame may follow. */
#define wmain seek_main
#include "windows_media_seek.c"
#undef wmain

static HRESULT open_reader(const WCHAR *path, IMFAttributes *attributes, IMFSourceReader **reader, DWORD *stream)
{
    IMFMediaType *type;
    BOOL video = TRUE;
    HRESULT hr = MFCreateSourceReaderFromURL(path, attributes, reader);
    if (FAILED(hr)) return hr;
    *stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM;
    IMFSourceReader_SetStreamSelection(*reader, MF_SOURCE_READER_ALL_STREAMS, FALSE);
    if (FAILED(IMFSourceReader_SetStreamSelection(*reader, *stream, TRUE)))
    {
        video = FALSE;
        *stream = MF_SOURCE_READER_FIRST_AUDIO_STREAM;
        IMFSourceReader_SetStreamSelection(*reader, *stream, TRUE);
    }
    MFCreateMediaType(&type);
    IMFMediaType_SetGUID(type, &MF_MT_MAJOR_TYPE, video ? &MFMediaType_Video : &MFMediaType_Audio);
    IMFMediaType_SetGUID(type, &MF_MT_SUBTYPE, video ? &MFVideoFormat_NV12 : &MFAudioFormat_PCM);
    return IMFSourceReader_SetCurrentMediaType(*reader, *stream, NULL, type);
}

static CRITICAL_SECTION cs;
static CONDITION_VARIABLE cv;
static int most = 1, disordered, outstanding, frames, ended, errors;
static LONGLONG first, last;
static HRESULT STDMETHODCALLTYPE cb_query(IMFSourceReaderCallback *i, REFIID iid, void **o) { (void)iid; *o = i; return S_OK; }
static ULONG STDMETHODCALLTYPE cb_ref(IMFSourceReaderCallback *i) { (void)i; return 2; }
static HRESULT STDMETHODCALLTYPE cb_sample(IMFSourceReaderCallback *i, HRESULT hr, DWORD s, DWORD flags, LONGLONG time, IMFSample *sample)
{
    (void)i; (void)s;
    EnterCriticalSection(&cs);
    outstanding--;
    if (FAILED(hr) || (flags & MF_SOURCE_READERF_ERROR)) errors++;
    if (sample)
    {
        if (!frames++) first = time;
        else if (time < last) disordered++;
        last = time;
    }
    if (flags & MF_SOURCE_READERF_ENDOFSTREAM) ended++;
    WakeAllConditionVariable(&cv);
    LeaveCriticalSection(&cs);
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE cb_flush(IMFSourceReaderCallback *i, DWORD s) { (void)i; (void)s; return S_OK; }
static HRESULT STDMETHODCALLTYPE cb_event(IMFSourceReaderCallback *i, DWORD s, IMFMediaEvent *e) { (void)i; (void)s; (void)e; return S_OK; }
static IMFSourceReaderCallbackVtbl cb_vtbl = {cb_query, cb_ref, cb_ref, cb_sample, cb_flush, cb_event};
static IMFSourceReaderCallback callback = {&cb_vtbl};

/* Up to `most` requests at a time until the end, then all of them have to finish. */
static HRESULT pass_async(IMFSourceReader *reader, DWORD stream)
{
    HRESULT hr = S_OK;
    BOOL ok = TRUE;
    EnterCriticalSection(&cs);
    frames = ended = errors = 0;
    while (ok && !ended && !errors)
    {
        if (outstanding < most)
        {
            outstanding++;
            LeaveCriticalSection(&cs);
            hr = IMFSourceReader_ReadSample(reader, stream, 0, NULL, NULL, NULL, NULL);
            EnterCriticalSection(&cs);
            if (FAILED(hr)) { outstanding--; break; }
        }
        else ok = SleepConditionVariableCS(&cv, &cs, 5000);
        InterlockedIncrement(&progress);
    }
    while (ok && outstanding) ok = SleepConditionVariableCS(&cv, &cs, 5000);
    if (!ok) { fprintf(report, "LOOP_STUCK pass=%ld outstanding=%d frames=%d\n", seeks, outstanding, frames); hr = E_FAIL; }
    if (errors) { fprintf(report, "LOOP_ERROR pass=%ld\n", seeks); hr = E_FAIL; }
    LeaveCriticalSection(&cs);
    return hr;
}

static HRESULT pass_sync(IMFSourceReader *reader, DWORD stream, int limit)
{
    HRESULT hr;
    frames = 0;
    for (;;)
    {
        IMFSample *sample = NULL;
        DWORD flags;
        LONGLONG time;
        if (FAILED(hr = IMFSourceReader_ReadSample(reader, stream, 0, NULL, &flags, &time, &sample))) return hr;
        InterlockedIncrement(&progress);
        if (sample) { if (!frames++) first = time; IMFSample_Release(sample); }
        if (flags & MF_SOURCE_READERF_ERROR) return E_FAIL;
        if ((flags & MF_SOURCE_READERF_ENDOFSTREAM) || frames == limit) return S_OK;
    }
}

static HRESULT loops(const WCHAR *path, unsigned count, BOOL async, int limit)
{
    IMFSourceReader *reader;
    IMFAttributes *attributes = NULL;
    PROPVARIANT position = {0};
    DWORD stream;
    unsigned i, bad = 0;
    int all = 0;
    LONGLONG start = 0;
    HRESULT hr;
    if (async)
    {
        MFCreateAttributes(&attributes, 1);
        IMFAttributes_SetUnknown(attributes, &MF_SOURCE_READER_ASYNC_CALLBACK, (IUnknown *)&callback);
    }
    if (FAILED(hr = open_reader(path, attributes, &reader, &stream))) return hr;
    position.vt = VT_I8;
    for (i = 0; i <= count; i++)
    {
        if (i && FAILED(hr = IMFSourceReader_SetCurrentPosition(reader, &GUID_NULL, &position)))
        { fprintf(report, "LOOP_REFUSED pass=%u\n", i); return hr; }
        seeks = i;
        if (FAILED(hr = async ? pass_async(reader, stream) : pass_sync(reader, stream, limit))) return hr;
        if (!i) { all = frames; start = first; }
        else if ((frames != all || first != start) && !bad++)
            fprintf(report, "LOOP_WRONG pass=%u frames=%d of %d first=%lld of %lld\n", i, frames, all, first, start);
    }
    fprintf(report, "LOOP frames=%d loops=%u bad=%u disordered=%d\n", all, count, bad, disordered);
    return bad || disordered ? E_FAIL : S_OK;
}

static struct { int samples, ended, outstanding; } streams[2];
static HRESULT STDMETHODCALLTYPE both_sample(IMFSourceReaderCallback *i, HRESULT hr, DWORD s, DWORD flags, LONGLONG time, IMFSample *sample)
{
    (void)i; (void)time;
    EnterCriticalSection(&cs);
    if (FAILED(hr) || (flags & MF_SOURCE_READERF_ERROR) || s > 1) errors++;
    else
    {
        streams[s].outstanding--;
        streams[s].samples += !!sample;
        streams[s].ended |= !!(flags & MF_SOURCE_READERF_ENDOFSTREAM);
    }
    WakeAllConditionVariable(&cv);
    LeaveCriticalSection(&cs);
    return S_OK;
}
static IMFSourceReaderCallbackVtbl both_vtbl = {cb_query, cb_ref, cb_ref, both_sample, cb_flush, cb_event};
static IMFSourceReaderCallback both_callback = {&both_vtbl};

static HRESULT set_output(IMFSourceReader *reader, DWORD index)
{
    IMFMediaType *native, *type;
    GUID major;
    HRESULT hr = IMFSourceReader_GetNativeMediaType(reader, index, 0, &native);
    if (FAILED(hr)) return hr;
    IMFMediaType_GetMajorType(native, &major);
    MFCreateMediaType(&type);
    IMFMediaType_SetGUID(type, &MF_MT_MAJOR_TYPE, &major);
    IMFMediaType_SetGUID(type, &MF_MT_SUBTYPE, IsEqualGUID(&major, &MFMediaType_Video) ? &MFVideoFormat_NV12 : &MFAudioFormat_PCM);
    return IMFSourceReader_SetCurrentMediaType(reader, index, NULL, type);
}

static HRESULT together(const WCHAR *path, unsigned count, const WCHAR *mode)
{
    BOOL async = !wcscmp(mode, L"both"), deselect = !wcscmp(mode, L"anyoff");
    IMFAttributes *attributes = NULL;
    IMFSourceReader *reader;
    PROPVARIANT position = {0};
    int all[2] = {0};
    unsigned i, bad = 0;
    HRESULT hr;
    if (async)
    {
        MFCreateAttributes(&attributes, 1);
        IMFAttributes_SetUnknown(attributes, &MF_SOURCE_READER_ASYNC_CALLBACK, (IUnknown *)&both_callback);
    }
    if (FAILED(hr = MFCreateSourceReaderFromURL(path, attributes, &reader))) return hr;
    for (i = 0; i < 2; i++) if (FAILED(hr = set_output(reader, i))) return hr;
    position.vt = VT_I8;
    for (i = 0; i <= count; i++)
    {
        int ends = 0;
        IMFSourceReader_SetStreamSelection(reader, MF_SOURCE_READER_ALL_STREAMS, TRUE);
        if (i && FAILED(hr = IMFSourceReader_SetCurrentPosition(reader, &GUID_NULL, &position)))
        { fprintf(report, "BOTH_REFUSED pass=%u\n", i); return hr; }
        seeks = i;
        memset(streams, 0, sizeof(streams));
        if (async)
        {
            BOOL ok = TRUE;
            EnterCriticalSection(&cs);
            while (ok && !errors && !(streams[0].ended && streams[1].ended && !streams[0].outstanding && !streams[1].outstanding))
            {
                int s;
                for (s = 0; s < 2 && (streams[s].outstanding || streams[s].ended); s++) ;
                if (s == 2) { ok = SleepConditionVariableCS(&cv, &cs, 5000); continue; }
                streams[s].outstanding++;
                LeaveCriticalSection(&cs);
                hr = IMFSourceReader_ReadSample(reader, s, 0, NULL, NULL, NULL, NULL);
                EnterCriticalSection(&cs);
                if (FAILED(hr)) errors++;
                InterlockedIncrement(&progress);
            }
            LeaveCriticalSection(&cs);
            if (!ok || errors) { fprintf(report, "BOTH_STUCK pass=%u errors=%d samples=%d,%d\n", i, errors, streams[0].samples, streams[1].samples); return E_FAIL; }
        }
        /* Without deselection the end of one stream may be returned again and again. */
        else while (deselect ? !(streams[0].ended && streams[1].ended) : ends < 8)
        {
            IMFSample *sample = NULL;
            DWORD s = 9, flags = 0;
            LONGLONG time;
            hr = IMFSourceReader_ReadSample(reader, MF_SOURCE_READER_ANY_STREAM, 0, &s, &flags, &time, &sample);
            InterlockedIncrement(&progress);
            if (FAILED(hr) || (flags & MF_SOURCE_READERF_ERROR) || s > 1)
            { fprintf(report, "BOTH_ERROR pass=%u hr=%08lx flags=%lx samples=%d,%d\n", i, (unsigned long)hr, flags, streams[0].samples, streams[1].samples); return E_FAIL; }
            if (sample) { streams[s].samples++; ends = 0; IMFSample_Release(sample); }
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM)
            {
                streams[s].ended = 1; ends++;
                if (deselect) IMFSourceReader_SetStreamSelection(reader, s, FALSE);
            }
        }
        if (!i) { all[0] = streams[0].samples; all[1] = streams[1].samples; }
        else if ((all[0] != streams[0].samples || all[1] != streams[1].samples) && !bad++)
            fprintf(report, "BOTH_WRONG pass=%u samples=%d,%d of %d,%d\n", i, streams[0].samples, streams[1].samples, all[0], all[1]);
    }
    fprintf(report, "BOTH samples=%d,%d loops=%u bad=%u\n", all[0], all[1], count, bad);
    return bad ? E_FAIL : S_OK;
}

static HRESULT refuse_async(unsigned count)
{
    static struct refusing_source source;
    WAVEFORMATEX wave = {WAVE_FORMAT_PCM, 1, 44100, 88200, 2, 16, 0};
    IMFAttributes *attributes;
    IMFMediaTypeHandler *handler;
    IMFSourceReader *reader;
    IMFMediaType *type;
    PROPVARIANT position = {0};
    HRESULT hr;
    unsigned i;
    source.source.lpVtbl = &source_vtbl;
    source.stream.lpVtbl = &stream_vtbl;
    MFCreateAttributes(&attributes, 1);
    IMFAttributes_SetUnknown(attributes, &MF_SOURCE_READER_ASYNC_CALLBACK, (IUnknown *)&callback);
    MFCreateMediaType(&type);
    MFInitMediaTypeFromWaveFormatEx(type, &wave, sizeof(wave));
    MFCreateStreamDescriptor(0, 1, &type, &source.descriptor);
    IMFStreamDescriptor_GetMediaTypeHandler(source.descriptor, &handler);
    IMFMediaTypeHandler_SetCurrentMediaType(handler, type);
    MFCreatePresentationDescriptor(1, &source.descriptor, &source.presentation);
    IMFPresentationDescriptor_SelectStream(source.presentation, 0);
    MFCreateEventQueue(&source.events);
    MFCreateEventQueue(&source.stream_events);
    if (FAILED(hr = MFCreateSourceReaderFromMediaSource(&source.source, attributes, &reader))) return hr;
    position.vt = VT_I8;
    for (i = 0; i <= count; i++)
    {
        BOOL ok = TRUE;
        if (i && FAILED(hr = IMFSourceReader_SetCurrentPosition(reader, &GUID_NULL, &position))) return hr;
        seeks = i;
        EnterCriticalSection(&cs); outstanding++; LeaveCriticalSection(&cs);
        if (FAILED(hr = IMFSourceReader_ReadSample(reader, MF_SOURCE_READER_FIRST_AUDIO_STREAM, 0, NULL, NULL, NULL, NULL))) return hr;
        EnterCriticalSection(&cs);
        while (ok && outstanding) ok = SleepConditionVariableCS(&cv, &cs, 5000);
        LeaveCriticalSection(&cs);
        if (!ok) { fprintf(report, "LOOP_STUCK refuse=%u\n", i); return E_FAIL; }
        InterlockedIncrement(&progress);
    }
    fprintf(report, "LOOP refused=%u starts=%ld\n", count, source.starts);
    return source.starts > (LONG)count ? S_OK : E_FAIL;
}

int wmain(int argc, WCHAR **argv)
{
    HRESULT hr;
    if (argc != 5) return 2;
    if (!wcscmp(argv[1], L"mf") || !wcscmp(argv[1], L"refuse") || !wcscmp(argv[1], L"directshow")) return seek_main(argc, argv);
    if (!(report = _wfopen(argv[3], L"w"))) return 2;
    setvbuf(report, NULL, _IONBF, 0);
    InitializeCriticalSection(&cs);
    if (!wcscmp(argv[1], L"aloop3")) most = 3;
    CloseHandle(CreateThread(NULL, 0, watchdog, NULL, 0, NULL));
    CoInitializeEx(NULL, COINIT_MULTITHREADED);
    if (SUCCEEDED(hr = MFStartup(MF_VERSION, MFSTARTUP_FULL)))
        hr = !wcsncmp(argv[1], L"any", 3) || !wcscmp(argv[1], L"both") ? together(argv[2], _wtoi(argv[4]), argv[1]) : argv[1][1] == 'r' ? refuse_async(_wtoi(argv[4])) : loops(argv[2], _wtoi(argv[4]), argv[1][0] == 'a', argv[1][0] == 'r' ? 20 : -1);
    fprintf(report, "MEDIA_RESULT kind=loop hr=%08lx seeks=%ld\n", (unsigned long)hr, seeks);
    fclose(report);
    TerminateProcess(GetCurrentProcess(), FAILED(hr));
    return 1;
}
