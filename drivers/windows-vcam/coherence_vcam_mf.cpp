#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif

#include <windows.h>
#include <objbase.h>
#include <initguid.h>
#include <mfapi.h>
#include <mferror.h>
#include <mfidl.h>
#include <mfobjects.h>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdint>
#include <cstring>
#include <mutex>
#include <thread>
#include <vector>

#include "coherence_logo_data.h"

// {7E4C9A12-3F2B-4D8E-9A5C-1D6F8B2E4747}
static const GUID CLSID_CoherenceVcamMf = {
    0x7e4c9a12, 0x3f2b, 0x4d8e, {0x9a, 0x5c, 0x1d, 0x6f, 0x8b, 0x2e, 0x47, 0x47}
};

namespace {

constexpr wchar_t kMfSourceName[] = L"Coherence Camera";
constexpr wchar_t kShmGlobalName[] = L"Global\\CoherenceVcamFrameV3";
constexpr wchar_t kShmLocalName[] = L"Local\\CoherenceVcamFrameV3";
constexpr wchar_t kDemandLocalName[] = L"Local\\CoherenceVcamDemandV2";
constexpr uint32_t kShmMagic = 0x43485633; // "CHV3"
constexpr uint32_t kShmVersion = 3;
constexpr uint32_t kDemandMagic = 0x43484432; // "CHD2"
constexpr uint32_t kDemandVersion = 2;
constexpr uint32_t kShmFlagFill = 1U << 0;
constexpr uint32_t kMaxShmWidth = 3840;
constexpr uint32_t kMaxShmHeight = 2160;
constexpr size_t kMaxShmDataBytes = (kMaxShmWidth * kMaxShmHeight * 3) / 2;

std::atomic<LONG> g_mfDllRefCount{0};
HMODULE g_mfModule = nullptr;

#pragma pack(push, 1)
struct CoherenceVcamSlot {
    volatile uint64_t seq;
    uint32_t width;
    uint32_t height;
    uint32_t format;
    uint32_t flags;
    uint64_t timestamp_us;
    uint8_t data[kMaxShmDataBytes];
};

struct CoherenceVcamShm {
    uint32_t magic;
    uint32_t version;
    volatile uint32_t active;
    volatile uint32_t front_idx;
    volatile uint64_t global_seq;
    CoherenceVcamSlot slots[2];
};

struct CoherenceVcamDemandShm {
    uint32_t magic;
    uint32_t version;
    volatile LONG consumer_count;
    volatile LONG requested_width;
    volatile LONG requested_height;
    volatile LONG requested_fps;
};
#pragma pack(pop)

class MfDemandGuard {
public:
    ~MfDemandGuard() { SetActive(false); }

    void SetActive(bool active, uint32_t reqW = 0, uint32_t reqH = 0, uint32_t reqFps = 0) {
        if (active == m_active) return;
        EnsureOpen();
        if (m_shm && m_shm->magic == kDemandMagic && m_shm->version == kDemandVersion) {
            if (active) {
                InterlockedExchange(&m_shm->requested_width, static_cast<LONG>(reqW));
                InterlockedExchange(&m_shm->requested_height, static_cast<LONG>(reqH));
                InterlockedExchange(&m_shm->requested_fps, static_cast<LONG>(reqFps));
                InterlockedIncrement(&m_shm->consumer_count);
            } else {
                LONG next = InterlockedDecrement(&m_shm->consumer_count);
                if (next <= 0) {
                    if (next < 0) InterlockedCompareExchange(&m_shm->consumer_count, 0, next);
                    InterlockedExchange(&m_shm->requested_width, 0);
                    InterlockedExchange(&m_shm->requested_height, 0);
                    InterlockedExchange(&m_shm->requested_fps, 0);
                }
            }
        }
        m_active = active;
    }

private:
    void EnsureOpen() {
        if (m_shm) return;
        m_mapping = OpenFileMappingW(FILE_MAP_ALL_ACCESS, FALSE, kDemandLocalName);
        if (!m_mapping) return;
        m_shm = static_cast<CoherenceVcamDemandShm*>(
            MapViewOfFile(m_mapping, FILE_MAP_ALL_ACCESS, 0, 0, sizeof(CoherenceVcamDemandShm)));
        if (!m_shm) {
            CloseHandle(m_mapping);
            m_mapping = nullptr;
        }
    }

    HANDLE m_mapping = nullptr;
    CoherenceVcamDemandShm* m_shm = nullptr;
    bool m_active = false;
};

enum class MfShmReadResult {
    Inactive,
    Unchanged,
    Contended,
    NewFrame,
};

class MfShmReader {
public:
    ~MfShmReader() { Close(); }

    MfShmReadResult ReadLatestI420(std::vector<uint8_t>& outI420, int& outW, int& outH, bool& outFill) {
        if (!EnsureOpen()) return MfShmReadResult::Inactive;
        MemoryBarrier();
        if (m_shm->active == 0) {
            m_lastGlobalSeq = 0;
            m_hasFrame = false;
            return MfShmReadResult::Inactive;
        }

        const uint64_t gseq = m_shm->global_seq;
        if (m_hasFrame && gseq != 0 && gseq == m_lastGlobalSeq) {
            return MfShmReadResult::Unchanged;
        }

        for (int attempt = 0; attempt < 6; ++attempt) {
            uint32_t front = m_shm->front_idx;
            if (front > 1) {
                std::this_thread::yield();
                continue;
            }
            const CoherenceVcamSlot& slot = m_shm->slots[front];
            uint64_t seq1 = slot.seq;
            if (seq1 == 0 || (seq1 & 1ULL) != 0) {
                std::this_thread::yield();
                continue;
            }
            MemoryBarrier();
            if (m_shm->active == 0) {
                m_lastGlobalSeq = 0;
                m_hasFrame = false;
                return MfShmReadResult::Inactive;
            }

            uint32_t w = slot.width;
            uint32_t h = slot.height;
            if (w < 16 || h < 16 || w > 3840 || h > 3840 || (w & 1) != 0 || (h & 1) != 0) {
                return m_hasFrame ? MfShmReadResult::Contended : MfShmReadResult::Inactive;
            }
            const size_t need = (static_cast<size_t>(w) * h * 3) / 2;
            if (need > kMaxShmDataBytes) return MfShmReadResult::Inactive;

            const bool fill = (slot.flags & kShmFlagFill) != 0U;
            outI420.resize(need);
            std::memcpy(outI420.data(), slot.data, need);
            MemoryBarrier();
            uint64_t seq2 = slot.seq;
            if (seq1 == seq2 && (seq2 & 1ULL) == 0) {
                outW = static_cast<int>(w);
                outH = static_cast<int>(h);
                outFill = fill;
                m_lastGlobalSeq = m_shm->global_seq;
                m_hasFrame = true;
                return MfShmReadResult::NewFrame;
            }
            std::this_thread::sleep_for(std::chrono::microseconds(250));
        }

        return m_hasFrame ? MfShmReadResult::Contended : MfShmReadResult::Inactive;
    }

private:
    bool EnsureOpen() {
        if (m_shm) return true;
        m_mapping = OpenFileMappingW(FILE_MAP_READ, FALSE, kShmGlobalName);
        if (!m_mapping) {
            m_mapping = OpenFileMappingW(FILE_MAP_READ, FALSE, kShmLocalName);
        }
        if (!m_mapping) return false;
        m_shm = static_cast<const CoherenceVcamShm*>(
            MapViewOfFile(m_mapping, FILE_MAP_READ, 0, 0, sizeof(CoherenceVcamShm)));
        if (!m_shm || m_shm->magic != kShmMagic || m_shm->version != kShmVersion) {
            Close();
            return false;
        }
        return true;
    }

    void Close() {
        if (m_shm) { UnmapViewOfFile(m_shm); m_shm = nullptr; }
        if (m_mapping) { CloseHandle(m_mapping); m_mapping = nullptr; }
        m_lastGlobalSeq = 0;
        m_hasFrame = false;
    }

    HANDLE m_mapping = nullptr;
    const CoherenceVcamShm* m_shm = nullptr;
    uint64_t m_lastGlobalSeq = 0;
    bool m_hasFrame = false;
};

void RenderLogoStandbyNv12(uint8_t* dst, int w, int h) {
    const size_t ySize = static_cast<size_t>(w) * h;
    std::memset(dst, 16, ySize);
    std::memset(dst + ySize, 128, ySize / 2);

    const int logoSize = std::max(64, std::min(w, h) / 4);
    const int ox = (w - logoSize) / 2;
    const int oy = (h - logoSize) / 2;

    for (int y = 0; y < logoSize; ++y) {
        const int sy = (y * kCoherenceLogoSize) / logoSize;
        for (int x = 0; x < logoSize; ++x) {
            const int sx = (x * kCoherenceLogoSize) / logoSize;
            const uint8_t alpha = kCoherenceLogoMask[sy * kCoherenceLogoSize + sx];
            if (alpha > 0) {
                const int px = ox + x;
                const int py = oy + y;
                dst[static_cast<size_t>(py) * w + px] = static_cast<uint8_t>(
                    16 + ((215 - 16) * alpha) / 255);
                if ((px & 1) == 0 && (py & 1) == 0) {
                    const size_t uvOff = ySize + (static_cast<size_t>(py / 2) * w) + px;
                    dst[uvOff] = static_cast<uint8_t>(128 + ((124 - 128) * alpha) / 255);
                    dst[uvOff + 1] = static_cast<uint8_t>(128 + ((142 - 128) * alpha) / 255);
                }
            }
        }
    }
}

void AspectFitI420ToNv12(
    const uint8_t* srcI420,
    int sw,
    int sh,
    uint8_t* dstNv12,
    int dw,
    int dh,
    bool fill
) {
    const size_t dySize = static_cast<size_t>(dw) * dh;
    std::memset(dstNv12, 16, dySize);
    std::memset(dstNv12 + dySize, 128, dySize / 2);

    int sx0 = 0, sy0 = 0, cropW = sw, cropH = sh;
    int fitW = dw, fitH = dh, offX = 0, offY = 0;

    if (fill) {
        if (static_cast<int64_t>(sw) * dh > static_cast<int64_t>(dw) * sh) {
            cropH = sh;
            cropW = std::max(2, static_cast<int>((static_cast<int64_t>(sh) * dw) / dh) & ~1);
            cropW = std::min(cropW, sw);
            sx0 = ((sw - cropW) / 2) & ~1;
        } else {
            cropW = sw;
            cropH = std::max(2, static_cast<int>((static_cast<int64_t>(sw) * dh) / dw) & ~1);
            cropH = std::min(cropH, sh);
            sy0 = ((sh - cropH) / 2) & ~1;
        }
        fitW = dw & ~1;
        fitH = dh & ~1;
    } else {
        const double scale = std::min(static_cast<double>(dw) / sw, static_cast<double>(dh) / sh);
        fitW = std::max(2, static_cast<int>(sw * scale) & ~1);
        fitH = std::max(2, static_cast<int>(sh * scale) & ~1);
        offX = ((dw - fitW) / 2) & ~1;
        offY = ((dh - fitH) / 2) & ~1;
    }

    const size_t sySize = static_cast<size_t>(sw) * sh;
    const uint8_t* srcY = srcI420;
    const uint8_t* srcU = srcI420 + sySize;
    const uint8_t* srcV = srcU + sySize / 4;

    for (int y = 0; y < fitH; ++y) {
        const int sy = std::min(sh - 1, sy0 + (y * cropH) / fitH);
        uint8_t* drow = dstNv12 + static_cast<size_t>(offY + y) * dw + offX;
        const uint8_t* srow = srcY + static_cast<size_t>(sy) * sw;
        for (int x = 0; x < fitW; ++x) {
            const int sx = std::min(sw - 1, sx0 + (x * cropW) / fitW);
            drow[x] = srow[sx];
        }
    }

    const int swUv = sw / 2;
    const int cropUvW = cropW / 2;
    const int cropUvH = cropH / 2;
    const int sx0Uv = sx0 / 2;
    const int sy0Uv = sy0 / 2;
    const int fitUvW = fitW / 2;
    const int fitUvH = fitH / 2;
    for (int y = 0; y < fitUvH; ++y) {
        const int sy = std::min((sh / 2) - 1, sy0Uv + (y * cropUvH) / fitUvH);
        uint8_t* dUvRow = dstNv12 + dySize + static_cast<size_t>((offY / 2) + y) * dw + offX;
        const uint8_t* su = srcU + static_cast<size_t>(sy) * swUv;
        const uint8_t* sv = srcV + static_cast<size_t>(sy) * swUv;
        for (int x = 0; x < fitUvW; ++x) {
            const int sx = std::min(swUv - 1, sx0Uv + (x * cropUvW) / fitUvW);
            dUvRow[x * 2 + 0] = su[sx];
            dUvRow[x * 2 + 1] = sv[sx];
        }
    }
}

HRESULT CreateNv12MediaType(UINT32 w, UINT32 h, UINT32 fps, IMFMediaType** ppType) {
    IMFMediaType* mt = nullptr;
    HRESULT hr = MFCreateMediaType(&mt);
    if (FAILED(hr)) return hr;
    mt->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
    mt->SetGUID(MF_MT_SUBTYPE, MFVideoFormat_NV12);
    mt->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive);
    mt->SetUINT32(MF_MT_ALL_SAMPLES_INDEPENDENT, TRUE);
    mt->SetUINT32(MF_MT_DEFAULT_STRIDE, w);
    mt->SetUINT32(MF_MT_SAMPLE_SIZE, (w * h * 3) / 2);
    MFSetAttributeSize(mt, MF_MT_FRAME_SIZE, w, h);
    MFSetAttributeRatio(mt, MF_MT_FRAME_RATE, fps, 1);
    MFSetAttributeRatio(mt, MF_MT_PIXEL_ASPECT_RATIO, 1, 1);
    *ppType = mt;
    return S_OK;
}

class CoherenceMfSource;

class CoherenceMfStream final : public IMFMediaStream {
public:
    CoherenceMfStream(CoherenceMfSource* parent, IMFStreamDescriptor* sd)
        : m_parent(parent), m_sd(sd) {
        g_mfDllRefCount.fetch_add(1);
        if (m_sd) m_sd->AddRef();
        MFCreateEventQueue(&m_events);
    }

    ~CoherenceMfStream() {
        m_demand.SetActive(false);
        if (m_events) {
            m_events->Shutdown();
            m_events->Release();
        }
        if (m_sd) m_sd->Release();
        g_mfDllRefCount.fetch_sub(1);
    }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == IID_IUnknown || riid == IID_IMFMediaEventGenerator || riid == IID_IMFMediaStream) {
            *ppv = static_cast<IMFMediaStream*>(this);
            AddRef();
            return S_OK;
        }
        *ppv = nullptr;
        return E_NOINTERFACE;
    }

    ULONG STDMETHODCALLTYPE AddRef() override { return static_cast<ULONG>(m_ref.fetch_add(1) + 1); }
    ULONG STDMETHODCALLTYPE Release() override {
        const LONG r = m_ref.fetch_sub(1) - 1;
        if (r == 0) delete this;
        return static_cast<ULONG>(r);
    }

    HRESULT STDMETHODCALLTYPE BeginGetEvent(IMFAsyncCallback* pCallback, IUnknown* punkState) override {
        std::lock_guard<std::mutex> lock(m_lock);
        return m_events ? m_events->BeginGetEvent(pCallback, punkState) : MF_E_SHUTDOWN;
    }
    HRESULT STDMETHODCALLTYPE EndGetEvent(IMFAsyncResult* pResult, IMFMediaEvent** ppEvent) override {
        std::lock_guard<std::mutex> lock(m_lock);
        return m_events ? m_events->EndGetEvent(pResult, ppEvent) : MF_E_SHUTDOWN;
    }
    HRESULT STDMETHODCALLTYPE GetEvent(DWORD dwFlags, IMFMediaEvent** ppEvent) override {
        IMFMediaEventQueue* q = nullptr;
        {
            std::lock_guard<std::mutex> lock(m_lock);
            if (!m_events) return MF_E_SHUTDOWN;
            q = m_events;
            q->AddRef();
        }
        HRESULT hr = q->GetEvent(dwFlags, ppEvent);
        q->Release();
        return hr;
    }
    HRESULT STDMETHODCALLTYPE QueueEvent(MediaEventType met, REFGUID guidExtendedType, HRESULT hrStatus, const PROPVARIANT* pvValue) override {
        std::lock_guard<std::mutex> lock(m_lock);
        return m_events ? m_events->QueueEventParamVar(met, guidExtendedType, hrStatus, pvValue) : MF_E_SHUTDOWN;
    }

    HRESULT STDMETHODCALLTYPE GetMediaSource(IMFMediaSource** ppMediaSource) override;

    HRESULT STDMETHODCALLTYPE GetStreamDescriptor(IMFStreamDescriptor** ppStreamDescriptor) override {
        if (!ppStreamDescriptor) return E_POINTER;
        if (!m_sd) return MF_E_SHUTDOWN;
        *ppStreamDescriptor = m_sd;
        m_sd->AddRef();
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE RequestSample(IUnknown* pToken) override {
        std::lock_guard<std::mutex> lock(m_lock);
        if (m_shutdown) return MF_E_SHUTDOWN;
        if (!m_started) return MF_E_INVALIDREQUEST;

        UINT32 w = 1280, h = 720, fpsNum = 30, fpsDen = 1;
        if (IMFMediaTypeHandler* handler = nullptr; SUCCEEDED(m_sd->GetMediaTypeHandler(&handler)) && handler) {
            IMFMediaType* cur = nullptr;
            if (SUCCEEDED(handler->GetCurrentMediaType(&cur)) && cur) {
                MFGetAttributeSize(cur, MF_MT_FRAME_SIZE, &w, &h);
                MFGetAttributeRatio(cur, MF_MT_FRAME_RATE, &fpsNum, &fpsDen);
                cur->Release();
            }
            handler->Release();
        }
        const UINT32 fps = (fpsDen > 0 && fpsNum / fpsDen > 0) ? (fpsNum / fpsDen) : 30;
        const auto interval = std::chrono::microseconds(1000000LL / fps);
        const LONGLONG sampleDur = 10000000LL / fps;

        auto now = std::chrono::steady_clock::now();
        if (m_hasTick && now < m_nextTick) {
            std::this_thread::sleep_until(m_nextTick);
            now = std::chrono::steady_clock::now();
        }
        m_nextTick = now + interval;
        m_hasTick = true;

        const DWORD bufSize = (w * h * 3) / 2;
        IMFMediaBuffer* buf = nullptr;
        HRESULT hr = MFCreateMemoryBuffer(bufSize, &buf);
        if (FAILED(hr)) return hr;

        BYTE* ptr = nullptr;
        if (SUCCEEDED(buf->Lock(&ptr, nullptr, nullptr)) && ptr) {
            int sw = 0, sh = 0;
            bool fillFraming = false;
            const MfShmReadResult res = m_reader.ReadLatestI420(m_rawI420, sw, sh, fillFraming);
            if (res == MfShmReadResult::NewFrame) {
                m_liveNv12.resize(bufSize);
                AspectFitI420ToNv12(m_rawI420.data(), sw, sh, m_liveNv12.data(), static_cast<int>(w), static_cast<int>(h), fillFraming);
                m_liveW = w;
                m_liveH = h;
                m_hasLiveNv12 = true;
                std::memcpy(ptr, m_liveNv12.data(), bufSize);
            } else if ((res == MfShmReadResult::Unchanged || res == MfShmReadResult::Contended)
                       && m_hasLiveNv12 && m_liveW == w && m_liveH == h && m_liveNv12.size() == bufSize) {
                std::memcpy(ptr, m_liveNv12.data(), bufSize);
            } else {
                m_hasLiveNv12 = false;
                RenderLogoStandbyNv12(ptr, static_cast<int>(w), static_cast<int>(h));
            }
            buf->Unlock();
            buf->SetCurrentLength(bufSize);
        }

        IMFSample* sample = nullptr;
        hr = MFCreateSample(&sample);
        if (SUCCEEDED(hr) && sample) {
            sample->AddBuffer(buf);
            sample->SetSampleTime(static_cast<LONGLONG>(m_frameIndex) * sampleDur);
            sample->SetSampleDuration(sampleDur);
            sample->SetUINT32(MFSampleExtension_CleanPoint, TRUE);
            if (pToken) {
                sample->SetUnknown(MFSampleExtension_Token, pToken);
            }
            hr = m_events ? m_events->QueueEventParamUnk(MEMediaSample, GUID_NULL, S_OK, sample) : MF_E_SHUTDOWN;
            sample->Release();
            ++m_frameIndex;
        }
        buf->Release();
        return hr;
    }

    HRESULT Start(const PROPVARIANT* varStart) {
        std::lock_guard<std::mutex> lock(m_lock);
        m_started = true;
        m_hasTick = false;
        UINT32 w = 1280, h = 720, fpsNum = 30, fpsDen = 1;
        if (IMFMediaTypeHandler* handler = nullptr; SUCCEEDED(m_sd->GetMediaTypeHandler(&handler)) && handler) {
            IMFMediaType* cur = nullptr;
            if (SUCCEEDED(handler->GetCurrentMediaType(&cur)) && cur) {
                MFGetAttributeSize(cur, MF_MT_FRAME_SIZE, &w, &h);
                MFGetAttributeRatio(cur, MF_MT_FRAME_RATE, &fpsNum, &fpsDen);
                cur->Release();
            }
            handler->Release();
        }
        const UINT32 fps = (fpsDen > 0 && fpsNum / fpsDen > 0) ? (fpsNum / fpsDen) : 30;
        m_demand.SetActive(true, w, h, fps);
        return m_events ? m_events->QueueEventParamVar(MEStreamStarted, GUID_NULL, S_OK, varStart) : MF_E_SHUTDOWN;
    }

    HRESULT Stop() {
        std::lock_guard<std::mutex> lock(m_lock);
        m_started = false;
        m_demand.SetActive(false);
        return m_events ? m_events->QueueEventParamVar(MEStreamStopped, GUID_NULL, S_OK, nullptr) : MF_E_SHUTDOWN;
    }

    HRESULT Pause() {
        std::lock_guard<std::mutex> lock(m_lock);
        return m_events ? m_events->QueueEventParamVar(MEStreamPaused, GUID_NULL, S_OK, nullptr) : MF_E_SHUTDOWN;
    }

    void Shutdown() {
        std::lock_guard<std::mutex> lock(m_lock);
        m_shutdown = true;
        m_started = false;
        m_demand.SetActive(false);
        if (m_events) m_events->Shutdown();
    }

private:
    std::atomic<LONG> m_ref{1};
    std::mutex m_lock;
    CoherenceMfSource* m_parent = nullptr;
    IMFStreamDescriptor* m_sd = nullptr;
    IMFMediaEventQueue* m_events = nullptr;
    MfShmReader m_reader;
    MfDemandGuard m_demand;
    std::vector<uint8_t> m_rawI420;
    std::vector<uint8_t> m_liveNv12;
    UINT32 m_liveW = 0;
    UINT32 m_liveH = 0;
    bool m_hasLiveNv12 = false;
    std::chrono::steady_clock::time_point m_nextTick{};
    bool m_hasTick = false;
    bool m_started = false;
    bool m_shutdown = false;
    uint64_t m_frameIndex = 0;
};

class CoherenceMfSource final : public IMFMediaSource, public IMFAttributes {
public:
    CoherenceMfSource() {
        g_mfDllRefCount.fetch_add(1);
        MFCreateEventQueue(&m_events);
        MFCreateAttributes(&m_attrs, 4);

        IMFMediaType* types[8]{};
        CreateNv12MediaType(1280, 720, 30, &types[0]);
        CreateNv12MediaType(1920, 1080, 30, &types[1]);
        CreateNv12MediaType(1280, 720, 60, &types[2]);
        CreateNv12MediaType(1920, 1080, 60, &types[3]);
        CreateNv12MediaType(2560, 1440, 30, &types[4]);
        CreateNv12MediaType(3840, 2160, 30, &types[5]);
        CreateNv12MediaType(848, 480, 30, &types[6]);
        CreateNv12MediaType(640, 480, 30, &types[7]);

        IMFStreamDescriptor* sd = nullptr;
        if (SUCCEEDED(MFCreateStreamDescriptor(0, 8, types, &sd)) && sd) {
            IMFMediaTypeHandler* handler = nullptr;
            if (SUCCEEDED(sd->GetMediaTypeHandler(&handler)) && handler) {
                handler->SetCurrentMediaType(types[0]);
                handler->Release();
            }
            MFCreatePresentationDescriptor(1, &sd, &m_pd);
            if (m_pd) {
                m_pd->SelectStream(0);
            }
            m_stream = new CoherenceMfStream(this, sd);
            sd->Release();
        }
        for (auto* t : types) if (t) t->Release();
    }

    ~CoherenceMfSource() {
        Shutdown();
        if (m_stream) { m_stream->Release(); m_stream = nullptr; }
        if (m_pd) { m_pd->Release(); m_pd = nullptr; }
        if (m_attrs) { m_attrs->Release(); m_attrs = nullptr; }
        if (m_events) { m_events->Release(); m_events = nullptr; }
        g_mfDllRefCount.fetch_sub(1);
    }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == IID_IUnknown || riid == IID_IMFMediaEventGenerator || riid == IID_IMFMediaSource) {
            *ppv = static_cast<IMFMediaSource*>(this);
        } else if (riid == IID_IMFAttributes) {
            *ppv = static_cast<IMFAttributes*>(this);
        } else {
            *ppv = nullptr;
            return E_NOINTERFACE;
        }
        AddRef();
        return S_OK;
    }

    ULONG STDMETHODCALLTYPE AddRef() override { return static_cast<ULONG>(m_ref.fetch_add(1) + 1); }
    ULONG STDMETHODCALLTYPE Release() override {
        const LONG r = m_ref.fetch_sub(1) - 1;
        if (r == 0) delete this;
        return static_cast<ULONG>(r);
    }

    HRESULT STDMETHODCALLTYPE BeginGetEvent(IMFAsyncCallback* pCallback, IUnknown* punkState) override {
        return m_events ? m_events->BeginGetEvent(pCallback, punkState) : MF_E_SHUTDOWN;
    }
    HRESULT STDMETHODCALLTYPE EndGetEvent(IMFAsyncResult* pResult, IMFMediaEvent** ppEvent) override {
        return m_events ? m_events->EndGetEvent(pResult, ppEvent) : MF_E_SHUTDOWN;
    }
    HRESULT STDMETHODCALLTYPE GetEvent(DWORD dwFlags, IMFMediaEvent** ppEvent) override {
        return m_events ? m_events->GetEvent(dwFlags, ppEvent) : MF_E_SHUTDOWN;
    }
    HRESULT STDMETHODCALLTYPE QueueEvent(MediaEventType met, REFGUID guidExtendedType, HRESULT hrStatus, const PROPVARIANT* pvValue) override {
        return m_events ? m_events->QueueEventParamVar(met, guidExtendedType, hrStatus, pvValue) : MF_E_SHUTDOWN;
    }

    HRESULT STDMETHODCALLTYPE GetCharacteristics(DWORD* pdwCharacteristics) override {
        if (!pdwCharacteristics) return E_POINTER;
        *pdwCharacteristics = MFMEDIASOURCE_IS_LIVE;
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE CreatePresentationDescriptor(IMFPresentationDescriptor** ppPresentationDescriptor) override {
        if (!ppPresentationDescriptor) return E_POINTER;
        if (!m_pd) return MF_E_SHUTDOWN;
        return m_pd->Clone(ppPresentationDescriptor);
    }

    HRESULT STDMETHODCALLTYPE Start(IMFPresentationDescriptor*, const GUID*, const PROPVARIANT* pvarStartPosition) override {
        std::lock_guard<std::mutex> lock(m_lock);
        if (m_shutdown) return MF_E_SHUTDOWN;
        if (m_stream) {
            if (!m_streamNotified) {
                m_streamNotified = true;
                m_events->QueueEventParamUnk(MENewStream, GUID_NULL, S_OK, static_cast<IMFMediaStream*>(m_stream));
            }
            m_stream->Start(pvarStartPosition);
        }
        return m_events ? m_events->QueueEventParamVar(MESourceStarted, GUID_NULL, S_OK, pvarStartPosition) : MF_E_SHUTDOWN;
    }

    HRESULT STDMETHODCALLTYPE Stop() override {
        std::lock_guard<std::mutex> lock(m_lock);
        if (m_stream) m_stream->Stop();
        return m_events ? m_events->QueueEventParamVar(MESourceStopped, GUID_NULL, S_OK, nullptr) : MF_E_SHUTDOWN;
    }

    HRESULT STDMETHODCALLTYPE Pause() override {
        std::lock_guard<std::mutex> lock(m_lock);
        if (m_stream) m_stream->Pause();
        return m_events ? m_events->QueueEventParamVar(MESourcePaused, GUID_NULL, S_OK, nullptr) : MF_E_SHUTDOWN;
    }

    HRESULT STDMETHODCALLTYPE Shutdown() override {
        std::lock_guard<std::mutex> lock(m_lock);
        m_shutdown = true;
        if (m_stream) m_stream->Shutdown();
        if (m_events) m_events->Shutdown();
        return S_OK;
    }

    // IMFAttributes forwarding
    HRESULT STDMETHODCALLTYPE GetItem(REFGUID k, PROPVARIANT* v) override { return m_attrs->GetItem(k, v); }
    HRESULT STDMETHODCALLTYPE GetItemType(REFGUID k, MF_ATTRIBUTE_TYPE* t) override { return m_attrs->GetItemType(k, t); }
    HRESULT STDMETHODCALLTYPE CompareItem(REFGUID k, REFPROPVARIANT v, BOOL* r) override { return m_attrs->CompareItem(k, v, r); }
    HRESULT STDMETHODCALLTYPE Compare(IMFAttributes* t, MF_ATTRIBUTES_MATCH_TYPE m, BOOL* r) override { return m_attrs->Compare(t, m, r); }
    HRESULT STDMETHODCALLTYPE GetUINT32(REFGUID k, UINT32* v) override { return m_attrs->GetUINT32(k, v); }
    HRESULT STDMETHODCALLTYPE GetUINT64(REFGUID k, UINT64* v) override { return m_attrs->GetUINT64(k, v); }
    HRESULT STDMETHODCALLTYPE GetDouble(REFGUID k, double* v) override { return m_attrs->GetDouble(k, v); }
    HRESULT STDMETHODCALLTYPE GetGUID(REFGUID k, GUID* v) override { return m_attrs->GetGUID(k, v); }
    HRESULT STDMETHODCALLTYPE GetStringLength(REFGUID k, UINT32* l) override { return m_attrs->GetStringLength(k, l); }
    HRESULT STDMETHODCALLTYPE GetString(REFGUID k, LPWSTR s, UINT32 c, UINT32* l) override { return m_attrs->GetString(k, s, c, l); }
    HRESULT STDMETHODCALLTYPE GetAllocatedString(REFGUID k, LPWSTR* s, UINT32* l) override { return m_attrs->GetAllocatedString(k, s, l); }
    HRESULT STDMETHODCALLTYPE GetBlobSize(REFGUID k, UINT32* s) override { return m_attrs->GetBlobSize(k, s); }
    HRESULT STDMETHODCALLTYPE GetBlob(REFGUID k, UINT8* b, UINT32 cb, UINT32* l) override { return m_attrs->GetBlob(k, b, cb, l); }
    HRESULT STDMETHODCALLTYPE GetAllocatedBlob(REFGUID k, UINT8** b, UINT32* l) override { return m_attrs->GetAllocatedBlob(k, b, l); }
    HRESULT STDMETHODCALLTYPE GetUnknown(REFGUID k, REFIID i, LPVOID* p) override { return m_attrs->GetUnknown(k, i, p); }
    HRESULT STDMETHODCALLTYPE SetItem(REFGUID k, REFPROPVARIANT v) override { return m_attrs->SetItem(k, v); }
    HRESULT STDMETHODCALLTYPE DeleteItem(REFGUID k) override { return m_attrs->DeleteItem(k); }
    HRESULT STDMETHODCALLTYPE DeleteAllItems() override { return m_attrs->DeleteAllItems(); }
    HRESULT STDMETHODCALLTYPE SetUINT32(REFGUID k, UINT32 v) override { return m_attrs->SetUINT32(k, v); }
    HRESULT STDMETHODCALLTYPE SetUINT64(REFGUID k, UINT64 v) override { return m_attrs->SetUINT64(k, v); }
    HRESULT STDMETHODCALLTYPE SetDouble(REFGUID k, double v) override { return m_attrs->SetDouble(k, v); }
    HRESULT STDMETHODCALLTYPE SetGUID(REFGUID k, REFGUID v) override { return m_attrs->SetGUID(k, v); }
    HRESULT STDMETHODCALLTYPE SetString(REFGUID k, LPCWSTR v) override { return m_attrs->SetString(k, v); }
    HRESULT STDMETHODCALLTYPE SetBlob(REFGUID k, const UINT8* b, UINT32 cb) override { return m_attrs->SetBlob(k, b, cb); }
    HRESULT STDMETHODCALLTYPE SetUnknown(REFGUID k, IUnknown* p) override { return m_attrs->SetUnknown(k, p); }
    HRESULT STDMETHODCALLTYPE LockStore() override { return m_attrs->LockStore(); }
    HRESULT STDMETHODCALLTYPE UnlockStore() override { return m_attrs->UnlockStore(); }
    HRESULT STDMETHODCALLTYPE GetCount(UINT32* c) override { return m_attrs->GetCount(c); }
    HRESULT STDMETHODCALLTYPE GetItemByIndex(UINT32 i, GUID* k, PROPVARIANT* v) override { return m_attrs->GetItemByIndex(i, k, v); }
    HRESULT STDMETHODCALLTYPE CopyAllItems(IMFAttributes* d) override { return m_attrs->CopyAllItems(d); }

private:
    std::atomic<LONG> m_ref{1};
    std::mutex m_lock;
    IMFMediaEventQueue* m_events = nullptr;
    IMFAttributes* m_attrs = nullptr;
    IMFPresentationDescriptor* m_pd = nullptr;
    CoherenceMfStream* m_stream = nullptr;
    bool m_streamNotified = false;
    bool m_shutdown = false;
};

HRESULT STDMETHODCALLTYPE CoherenceMfStream::GetMediaSource(IMFMediaSource** ppMediaSource) {
    if (!ppMediaSource) return E_POINTER;
    if (!m_parent) return MF_E_SHUTDOWN;
    *ppMediaSource = static_cast<IMFMediaSource*>(m_parent);
    m_parent->AddRef();
    return S_OK;
}

class MfClassFactory final : public IClassFactory {
public:
    MfClassFactory() { g_mfDllRefCount.fetch_add(1); }
    ~MfClassFactory() { g_mfDllRefCount.fetch_sub(1); }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == IID_IUnknown || riid == IID_IClassFactory) {
            *ppv = static_cast<IClassFactory*>(this);
            AddRef();
            return S_OK;
        }
        *ppv = nullptr;
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return static_cast<ULONG>(m_ref.fetch_add(1) + 1); }
    ULONG STDMETHODCALLTYPE Release() override {
        const LONG r = m_ref.fetch_sub(1) - 1;
        if (r == 0) delete this;
        return static_cast<ULONG>(r);
    }

    HRESULT STDMETHODCALLTYPE CreateInstance(IUnknown* pUnkOuter, REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (pUnkOuter) return CLASS_E_NOAGGREGATION;
        auto* src = new CoherenceMfSource();
        const HRESULT hr = src->QueryInterface(riid, ppv);
        src->Release();
        return hr;
    }
    HRESULT STDMETHODCALLTYPE LockServer(BOOL fLock) override {
        if (fLock) g_mfDllRefCount.fetch_add(1);
        else g_mfDllRefCount.fetch_sub(1);
        return S_OK;
    }

private:
    std::atomic<LONG> m_ref{1};
};

HRESULT WriteRegStr(HKEY root, const wchar_t* subkey, const wchar_t* valueName, const wchar_t* data) {
    HKEY key = nullptr;
    const LONG rc = RegCreateKeyExW(root, subkey, 0, nullptr, REG_OPTION_NON_VOLATILE, KEY_WRITE, nullptr, &key, nullptr);
    if (rc != ERROR_SUCCESS) return HRESULT_FROM_WIN32(rc);
    const DWORD bytes = static_cast<DWORD>((std::wcslen(data) + 1) * sizeof(wchar_t));
    const LONG setRc = RegSetValueExW(key, valueName, 0, REG_SZ, reinterpret_cast<const BYTE*>(data), bytes);
    RegCloseKey(key);
    return HRESULT_FROM_WIN32(setRc);
}

} // namespace

extern "C" BOOL WINAPI DllMain(HINSTANCE hinstDLL, DWORD fdwReason, LPVOID) {
    if (fdwReason == DLL_PROCESS_ATTACH) {
        g_mfModule = hinstDLL;
        DisableThreadLibraryCalls(hinstDLL);
    }
    return TRUE;
}

extern "C" HRESULT STDAPICALLTYPE DllCanUnloadNow() {
    return g_mfDllRefCount.load() == 0 ? S_OK : S_FALSE;
}

extern "C" HRESULT STDAPICALLTYPE DllGetClassObject(REFCLSID rclsid, REFIID riid, LPVOID* ppv) {
    if (!ppv) return E_POINTER;
    if (rclsid != CLSID_CoherenceVcamMf) return CLASS_E_CLASSNOTAVAILABLE;
    auto* factory = new MfClassFactory();
    const HRESULT hr = factory->QueryInterface(riid, ppv);
    factory->Release();
    return hr;
}

extern "C" HRESULT STDAPICALLTYPE DllRegisterServer() {
    wchar_t dllPath[MAX_PATH]{};
    if (GetModuleFileNameW(g_mfModule, dllPath, MAX_PATH) == 0) {
        return HRESULT_FROM_WIN32(GetLastError());
    }
    wchar_t clsidStr[64]{};
    if (StringFromGUID2(CLSID_CoherenceVcamMf, clsidStr, 64) == 0) return E_FAIL;

    wchar_t keyPath[256]{};
    swprintf_s(keyPath, L"Software\\Classes\\CLSID\\%s", clsidStr);
    HRESULT hr = WriteRegStr(HKEY_LOCAL_MACHINE, keyPath, nullptr, kMfSourceName);
    if (FAILED(hr)) return hr;

    wchar_t inprocPath[256]{};
    swprintf_s(inprocPath, L"Software\\Classes\\CLSID\\%s\\InprocServer32", clsidStr);
    hr = WriteRegStr(HKEY_LOCAL_MACHINE, inprocPath, nullptr, dllPath);
    if (FAILED(hr)) return hr;
    return WriteRegStr(HKEY_LOCAL_MACHINE, inprocPath, L"ThreadingModel", L"Both");
}

extern "C" HRESULT STDAPICALLTYPE DllUnregisterServer() {
    wchar_t clsidStr[64]{};
    if (StringFromGUID2(CLSID_CoherenceVcamMf, clsidStr, 64) > 0) {
        wchar_t keyPath[256]{};
        swprintf_s(keyPath, L"Software\\Classes\\CLSID\\%s", clsidStr);
        RegDeleteTreeW(HKEY_LOCAL_MACHINE, keyPath);
    }
    return S_OK;
}
