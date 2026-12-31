#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif

#include <windows.h>
#include <objbase.h>
#include <dshow.h>
#include <dvdmedia.h>
#include <uuids.h>
#include <initguid.h>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdint>
#include <cstring>
#include <mutex>
#include <thread>
#include <vector>

#include "coherence_logo_data.h"

// {7E4C9A10-3F2B-4D8E-9A5C-1D6F8B2E4747}
static const GUID CLSID_CoherenceVcam = {
    0x7e4c9a10, 0x3f2b, 0x4d8e, {0x9a, 0x5c, 0x1d, 0x6f, 0x8b, 0x2e, 0x47, 0x47}
};

// {7E4C9A11-3F2B-4D8E-9A5C-1D6F8B2E4747}
static const GUID CLSID_CoherenceAudio = {
    0x7e4c9a11, 0x3f2b, 0x4d8e, {0x9a, 0x5c, 0x1d, 0x6f, 0x8b, 0x2e, 0x47, 0x47}
};

// Some SDK configurations omit MEDIASUBTYPE_NV12 in uuids.h unless ksmedia is included.
// Standard NV12 FOURCC GUID: 3231564E-0000-0010-8000-00AA00389B71
static const GUID CLSID_CoherenceSubtypeNV12 = {
    0x3231564E, 0x0000, 0x0010, {0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71}
};

namespace {

constexpr wchar_t kFilterName[] = L"Coherence Camera";
constexpr wchar_t kPinName[] = L"Capture";
constexpr wchar_t kShmName[] = L"Local\\CoherenceVcamFrameV3";
constexpr wchar_t kDemandShmName[] = L"Local\\CoherenceVcamDemandV2";
constexpr uint32_t kShmMagic = 0x43485633; // "CHV3"
constexpr uint32_t kShmVersion = 3;
constexpr uint32_t kDemandMagic = 0x43484432; // "CHD2"
constexpr uint32_t kDemandVersion = 2;
constexpr uint32_t kShmFlagFill = 1U << 0;
constexpr uint32_t kMaxShmWidth = 3840;
constexpr uint32_t kMaxShmHeight = 2160;
constexpr size_t kMaxShmDataBytes = (kMaxShmWidth * kMaxShmHeight * 3) / 2;

#pragma pack(push, 1)
struct CoherenceVcamSlot {
    volatile uint64_t seq;
    uint32_t width;
    uint32_t height;
    uint32_t format; // 1 = I420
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

class DemandTracker {
public:
    ~DemandTracker() { SetActive(false); }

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
        m_mapping = OpenFileMappingW(FILE_MAP_ALL_ACCESS, FALSE, kDemandShmName);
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

enum class PixelFormatKind {
    Nv12,
    Yuy2,
    Rgb32,
};

struct StreamCapSpec {
    int width;
    int height;
    int default_fps;
    PixelFormatKind format;
};

constexpr StreamCapSpec kStreamCaps[] = {
    {1280, 720, 30, PixelFormatKind::Nv12},
    {1280, 720, 30, PixelFormatKind::Yuy2},
    {1280, 720, 30, PixelFormatKind::Rgb32},
    {1280, 720, 60, PixelFormatKind::Nv12},
    {1280, 720, 60, PixelFormatKind::Yuy2},
    {1280, 720, 60, PixelFormatKind::Rgb32},
    {1920, 1080, 30, PixelFormatKind::Nv12},
    {1920, 1080, 30, PixelFormatKind::Yuy2},
    {1920, 1080, 30, PixelFormatKind::Rgb32},
    {1920, 1080, 60, PixelFormatKind::Nv12},
    {1920, 1080, 60, PixelFormatKind::Yuy2},
    {1920, 1080, 60, PixelFormatKind::Rgb32},
    {2560, 1440, 30, PixelFormatKind::Nv12},
    {2560, 1440, 30, PixelFormatKind::Yuy2},
    {2560, 1440, 30, PixelFormatKind::Rgb32},
    {3840, 2160, 30, PixelFormatKind::Nv12},
    {3840, 2160, 30, PixelFormatKind::Yuy2},
    {3840, 2160, 30, PixelFormatKind::Rgb32},
    {848, 480, 30, PixelFormatKind::Nv12},
    {848, 480, 30, PixelFormatKind::Yuy2},
    {848, 480, 30, PixelFormatKind::Rgb32},
    {640, 480, 30, PixelFormatKind::Nv12},
    {640, 480, 30, PixelFormatKind::Yuy2},
    {640, 480, 30, PixelFormatKind::Rgb32},
    {640, 360, 30, PixelFormatKind::Nv12},
    {640, 360, 30, PixelFormatKind::Yuy2},
    {640, 360, 30, PixelFormatKind::Rgb32},
};
constexpr int kNumStreamCaps = static_cast<int>(sizeof(kStreamCaps) / sizeof(kStreamCaps[0]));

HMODULE g_hModule = nullptr;
std::atomic<LONG> g_dllRefCount{0};

inline void FreeMediaTypeContents(AM_MEDIA_TYPE& mt) {
    if (mt.cbFormat != 0 && mt.pbFormat != nullptr) {
        CoTaskMemFree(mt.pbFormat);
        mt.pbFormat = nullptr;
        mt.cbFormat = 0;
    }
    if (mt.pUnk != nullptr) {
        mt.pUnk->Release();
        mt.pUnk = nullptr;
    }
}

inline void DeleteMediaTypeAlloc(AM_MEDIA_TYPE* pmt) {
    if (pmt != nullptr) {
        FreeMediaTypeContents(*pmt);
        CoTaskMemFree(pmt);
    }
}

inline HRESULT CopyMediaTypeTo(AM_MEDIA_TYPE* dst, const AM_MEDIA_TYPE* src) {
    if (!dst || !src) return E_POINTER;
    *dst = *src;
    dst->pUnk = nullptr;
    if (src->cbFormat > 0 && src->pbFormat != nullptr) {
        dst->pbFormat = static_cast<BYTE*>(CoTaskMemAlloc(src->cbFormat));
        if (!dst->pbFormat) return E_OUTOFMEMORY;
        std::memcpy(dst->pbFormat, src->pbFormat, src->cbFormat);
    } else {
        dst->pbFormat = nullptr;
        dst->cbFormat = 0;
    }
    if (src->pUnk) {
        dst->pUnk = src->pUnk;
        dst->pUnk->AddRef();
    }
    return S_OK;
}

inline AM_MEDIA_TYPE* CloneMediaTypeAlloc(const AM_MEDIA_TYPE* src) {
    if (!src) return nullptr;
    auto* mt = static_cast<AM_MEDIA_TYPE*>(CoTaskMemAlloc(sizeof(AM_MEDIA_TYPE)));
    if (!mt) return nullptr;
    if (FAILED(CopyMediaTypeTo(mt, src))) {
        CoTaskMemFree(mt);
        return nullptr;
    }
    return mt;
}

inline GUID SubtypeFor(PixelFormatKind fmt) {
    switch (fmt) {
    case PixelFormatKind::Nv12:
        return CLSID_CoherenceSubtypeNV12;
    case PixelFormatKind::Yuy2:
        return MEDIASUBTYPE_YUY2;
    case PixelFormatKind::Rgb32:
        return MEDIASUBTYPE_RGB32;
    }
    return CLSID_CoherenceSubtypeNV12;
}

inline bool ParseVideoFormatInfo(
    const AM_MEDIA_TYPE* pmt,
    int& outWidth,
    int& outHeight,
    int64_t& outAvgTimePerFrame,
    PixelFormatKind& outFormat,
    bool& outTopDownRgb
) {
    if (!pmt || pmt->majortype != MEDIATYPE_Video || !pmt->pbFormat) {
        return false;
    }

    if (pmt->subtype == CLSID_CoherenceSubtypeNV12) {
        outFormat = PixelFormatKind::Nv12;
    } else if (pmt->subtype == MEDIASUBTYPE_YUY2) {
        outFormat = PixelFormatKind::Yuy2;
    } else if (pmt->subtype == MEDIASUBTYPE_RGB32) {
        outFormat = PixelFormatKind::Rgb32;
    } else {
        return false;
    }

    BITMAPINFOHEADER bih{};
    REFERENCE_TIME avgTime = 333333; // 30 fps default
    if (pmt->formattype == FORMAT_VideoInfo && pmt->cbFormat >= sizeof(VIDEOINFOHEADER)) {
        const auto* vih = reinterpret_cast<const VIDEOINFOHEADER*>(pmt->pbFormat);
        bih = vih->bmiHeader;
        if (vih->AvgTimePerFrame > 0) avgTime = vih->AvgTimePerFrame;
    } else if (pmt->formattype == FORMAT_VideoInfo2 && pmt->cbFormat >= sizeof(VIDEOINFOHEADER2)) {
        const auto* vih2 = reinterpret_cast<const VIDEOINFOHEADER2*>(pmt->pbFormat);
        bih = vih2->bmiHeader;
        if (vih2->AvgTimePerFrame > 0) avgTime = vih2->AvgTimePerFrame;
    } else {
        return false;
    }

    const int w = bih.biWidth;
    const int h = bih.biHeight < 0 ? -bih.biHeight : bih.biHeight;
    if (w < 160 || w > static_cast<int>(kMaxShmWidth) || (w & 1) != 0) return false;
    if (h < 120 || h > static_cast<int>(kMaxShmHeight) || (h & 1) != 0) return false;

    outWidth = w;
    outHeight = h;
    outAvgTimePerFrame = std::clamp<int64_t>(avgTime, 166666, 1000000);
    outTopDownRgb = (bih.biHeight < 0);
    return true;
}

inline HRESULT BuildMediaType(const StreamCapSpec& spec, AM_MEDIA_TYPE** ppmt) {
    if (!ppmt) return E_POINTER;
    auto* mt = static_cast<AM_MEDIA_TYPE*>(CoTaskMemAlloc(sizeof(AM_MEDIA_TYPE)));
    if (!mt) return E_OUTOFMEMORY;
    std::memset(mt, 0, sizeof(AM_MEDIA_TYPE));

    auto* vih = static_cast<VIDEOINFOHEADER*>(CoTaskMemAlloc(sizeof(VIDEOINFOHEADER)));
    if (!vih) {
        CoTaskMemFree(mt);
        return E_OUTOFMEMORY;
    }
    std::memset(vih, 0, sizeof(VIDEOINFOHEADER));

    vih->rcSource = {0, 0, spec.width, spec.height};
    vih->rcTarget = {0, 0, spec.width, spec.height};
    vih->AvgTimePerFrame = 10000000LL / spec.default_fps;
    vih->bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    vih->bmiHeader.biWidth = spec.width;
    vih->bmiHeader.biHeight = spec.height;
    vih->bmiHeader.biPlanes = 1;

    switch (spec.format) {
    case PixelFormatKind::Nv12:
        vih->bmiHeader.biBitCount = 12;
        vih->bmiHeader.biCompression = MAKEFOURCC('N', 'V', '1', '2');
        vih->bmiHeader.biSizeImage = static_cast<DWORD>((spec.width * spec.height * 3) / 2);
        break;
    case PixelFormatKind::Yuy2:
        vih->bmiHeader.biBitCount = 16;
        vih->bmiHeader.biCompression = MAKEFOURCC('Y', 'U', 'Y', '2');
        vih->bmiHeader.biSizeImage = static_cast<DWORD>(spec.width * spec.height * 2);
        break;
    case PixelFormatKind::Rgb32:
        vih->bmiHeader.biBitCount = 32;
        vih->bmiHeader.biCompression = BI_RGB;
        vih->bmiHeader.biSizeImage = static_cast<DWORD>(spec.width * spec.height * 4);
        break;
    }

    vih->dwBitRate = vih->bmiHeader.biSizeImage * 8 * static_cast<DWORD>(spec.default_fps);

    mt->majortype = MEDIATYPE_Video;
    mt->subtype = SubtypeFor(spec.format);
    mt->bFixedSizeSamples = TRUE;
    mt->bTemporalCompression = FALSE;
    mt->lSampleSize = vih->bmiHeader.biSizeImage;
    mt->formattype = FORMAT_VideoInfo;
    mt->cbFormat = sizeof(VIDEOINFOHEADER);
    mt->pbFormat = reinterpret_cast<BYTE*>(vih);

    *ppmt = mt;
    return S_OK;
}

enum class ShmReadResult {
    Inactive,
    Unchanged,
    Contended,
    NewFrame,
};

class ShmReader {
public:
    ~ShmReader() { Close(); }

    ShmReadResult ReadLatestI420(std::vector<uint8_t>& outI420, int& outW, int& outH, bool& outFill) {
        if (!m_view && !TryOpen()) {
            return ShmReadResult::Inactive;
        }
        const auto* shm = reinterpret_cast<const CoherenceVcamShm*>(m_view);
        std::atomic_thread_fence(std::memory_order_acquire);
        if (shm->magic != kShmMagic || shm->version != kShmVersion || shm->active == 0) {
            m_lastGlobalSeq = 0;
            m_hasFrame = false;
            return ShmReadResult::Inactive;
        }

        const uint64_t gseq = shm->global_seq;
        if (m_hasFrame && gseq != 0 && gseq == m_lastGlobalSeq) {
            return ShmReadResult::Unchanged;
        }

        for (int attempt = 0; attempt < 6; ++attempt) {
            const uint32_t idx = shm->front_idx & 1U;
            const auto& slot = shm->slots[idx];

            const uint64_t seq1 = slot.seq;
            if ((seq1 & 1ULL) != 0ULL || seq1 == 0ULL) {
                std::this_thread::yield();
                continue;
            }
            std::atomic_thread_fence(std::memory_order_acquire);

            if (shm->active == 0) {
                m_lastGlobalSeq = 0;
                m_hasFrame = false;
                return ShmReadResult::Inactive;
            }

            const uint32_t w = slot.width;
            const uint32_t h = slot.height;
            if (w < 16 || h < 16 || w > 3840 || h > 3840 || (w & 1) != 0 || (h & 1) != 0) {
                return m_hasFrame ? ShmReadResult::Contended : ShmReadResult::Inactive;
            }
            const size_t needed = (static_cast<size_t>(w) * static_cast<size_t>(h) * 3) / 2;
            if (needed > kMaxShmDataBytes) {
                return ShmReadResult::Inactive;
            }

            const bool fill = (slot.flags & kShmFlagFill) != 0U;
            outI420.resize(needed);
            std::memcpy(outI420.data(), slot.data, needed);

            std::atomic_thread_fence(std::memory_order_acquire);
            const uint64_t seq2 = slot.seq;
            if (seq1 == seq2 && (seq2 & 1ULL) == 0ULL) {
                outW = static_cast<int>(w);
                outH = static_cast<int>(h);
                outFill = fill;
                m_lastGlobalSeq = shm->global_seq;
                m_hasFrame = true;
                return ShmReadResult::NewFrame;
            }
            std::this_thread::sleep_for(std::chrono::microseconds(250));
        }
        return m_hasFrame ? ShmReadResult::Contended : ShmReadResult::Inactive;
    }

private:
    bool TryOpen() {
        const auto now = std::chrono::steady_clock::now();
        if (now - m_lastAttempt < std::chrono::milliseconds(250)) {
            return false;
        }
        m_lastAttempt = now;

        m_mapping = OpenFileMappingW(FILE_MAP_READ, FALSE, kShmName);
        if (!m_mapping) return false;

        m_view = MapViewOfFile(m_mapping, FILE_MAP_READ, 0, 0, sizeof(CoherenceVcamShm));
        if (!m_view) {
            CloseHandle(m_mapping);
            m_mapping = nullptr;
            return false;
        }
        return true;
    }

    void Close() {
        if (m_view) {
            UnmapViewOfFile(m_view);
            m_view = nullptr;
        }
        if (m_mapping) {
            CloseHandle(m_mapping);
            m_mapping = nullptr;
        }
    }

    HANDLE m_mapping = nullptr;
    void* m_view = nullptr;
    uint64_t m_lastGlobalSeq = 0;
    bool m_hasFrame = false;
    std::chrono::steady_clock::time_point m_lastAttempt{};
};

inline uint8_t SampleLogoMask(int x, int y, int targetSize) {
    // Bilinear sample from kCoherenceLogoMask[kCoherenceLogoSize x kCoherenceLogoSize].
    const float fx = (static_cast<float>(x) + 0.5f) * static_cast<float>(kCoherenceLogoSize) / static_cast<float>(targetSize) - 0.5f;
    const float fy = (static_cast<float>(y) + 0.5f) * static_cast<float>(kCoherenceLogoSize) / static_cast<float>(targetSize) - 0.5f;
    const int x0 = std::clamp(static_cast<int>(fx), 0, kCoherenceLogoSize - 1);
    const int y0 = std::clamp(static_cast<int>(fy), 0, kCoherenceLogoSize - 1);
    const int x1 = std::min(x0 + 1, kCoherenceLogoSize - 1);
    const int y1 = std::min(y0 + 1, kCoherenceLogoSize - 1);
    const float tx = std::max(0.0f, fx - static_cast<float>(x0));
    const float ty = std::max(0.0f, fy - static_cast<float>(y0));

    const float c00 = static_cast<float>(kCoherenceLogoMask[y0 * kCoherenceLogoSize + x0]);
    const float c10 = static_cast<float>(kCoherenceLogoMask[y0 * kCoherenceLogoSize + x1]);
    const float c01 = static_cast<float>(kCoherenceLogoMask[y1 * kCoherenceLogoSize + x0]);
    const float c11 = static_cast<float>(kCoherenceLogoMask[y1 * kCoherenceLogoSize + x1]);
    const float top = c00 + (c10 - c00) * tx;
    const float bot = c01 + (c11 - c01) * tx;
    return static_cast<uint8_t>(std::clamp(static_cast<int>(top + (bot - top) * ty + 0.5f), 0, 255));
}

// Renders a clean Coherence standby slate with the exact centered Coherence logo.
inline void GenerateStandbyI420(std::vector<uint8_t>& outI420, int w, int h, uint64_t frameIdx) {
    const size_t ySize = static_cast<size_t>(w) * static_cast<size_t>(h);
    const size_t uvSize = ySize / 4;
    outI420.resize(ySize + uvSize * 2);

    uint8_t* dstY = outI420.data();
    uint8_t* dstU = dstY + ySize;
    uint8_t* dstV = dstU + uvSize;

    // Studio slate (#1D1F1E -> Y=36, U=128, V=128) with subtle center glow (up to Y=46)
    // so it stays sleek in video grids without tripping dark-lens detectors.
    const int cx = w / 2;
    const int cy = h / 2;
    const int maxR2 = cx * cx + cy * cy;
    for (int y = 0; y < h; ++y) {
        const int dy = y - cy;
        uint8_t* row = dstY + static_cast<size_t>(y) * w;
        for (int x = 0; x < w; ++x) {
            const int dx = x - cx;
            const int r2 = dx * dx + dy * dy;
            const int glow = maxR2 > 0 ? ((maxR2 - std::min(r2, maxR2)) * 10) / maxR2 : 0;
            row[x] = static_cast<uint8_t>(36 + glow);
        }
    }
    std::memset(dstU, 128, uvSize);
    std::memset(dstV, 128, uvSize);

    // Draw ONLY the exact Coherence logo centered cleanly in Blush (#F1D3D3 -> Y=214, U=129, V=141).
    const int logoSize = std::max(72, (std::min(w, h) * 22) / 100) & ~1;
    const int x0 = ((w - logoSize) / 2) & ~1;
    const int y0 = ((h - logoSize) / 2) & ~1;
    const int pulse = ((frameIdx / 5) % 24) < 12 ? 0 : -8;
    const int fgY = 214 + pulse;

    for (int ly = 0; ly < logoSize; ++ly) {
        const int y = y0 + ly;
        if (y < 0 || y >= h) continue;
        uint8_t* yRow = dstY + static_cast<size_t>(y) * w;
        for (int lx = 0; lx < logoSize; ++lx) {
            const int x = x0 + lx;
            if (x < 0 || x >= w) continue;
            const int cov = SampleLogoMask(lx, ly, logoSize);
            if (cov > 0) {
                const int bgY = yRow[x];
                yRow[x] = static_cast<uint8_t>(bgY + ((fgY - bgY) * cov) / 255);
            }
        }
    }

    const int uvW = w / 2;
    const int uvH = h / 2;
    const int uvLogo = logoSize / 2;
    const int uvX0 = x0 / 2;
    const int uvY0 = y0 / 2;
    for (int uy = 0; uy < uvLogo; ++uy) {
        const int y = uvY0 + uy;
        if (y < 0 || y >= uvH) continue;
        uint8_t* uRow = dstU + static_cast<size_t>(y) * uvW;
        uint8_t* vRow = dstV + static_cast<size_t>(y) * uvW;
        for (int ux = 0; ux < uvLogo; ++ux) {
            const int x = uvX0 + ux;
            if (x < 0 || x >= uvW) continue;
            const int c0 = SampleLogoMask(ux * 2, uy * 2, logoSize);
            const int c1 = SampleLogoMask(ux * 2 + 1, uy * 2, logoSize);
            const int c2 = SampleLogoMask(ux * 2, uy * 2 + 1, logoSize);
            const int c3 = SampleLogoMask(ux * 2 + 1, uy * 2 + 1, logoSize);
            const int cov = (c0 + c1 + c2 + c3) / 4;
            if (cov > 0) {
                uRow[x] = static_cast<uint8_t>(128 + ((129 - 128) * cov) / 255);
                vRow[x] = static_cast<uint8_t>(128 + ((141 - 128) * cov) / 255);
            }
        }
    }
}

struct AspectFitCache {
    int sw = 0;
    int sh = 0;
    int dw = 0;
    int dh = 0;
    bool fill = false;
    int sx0 = 0;
    int sy0 = 0;
    int cropW = 0;
    int cropH = 0;
    int fitW = 0;
    int fitH = 0;
    int ox = 0;
    int oy = 0;
    std::vector<int> yX0;
    std::vector<uint8_t> yWX;
    std::vector<int> yY0;
    std::vector<uint8_t> yWY;
    std::vector<int> uvX;
    std::vector<int> uvY;

    void Ensure(int inSw, int inSh, int inDw, int inDh, bool inFill) {
        if (sw == inSw && sh == inSh && dw == inDw && dh == inDh && fill == inFill) return;
        sw = inSw;
        sh = inSh;
        dw = inDw;
        dh = inDh;
        fill = inFill;

        if (inFill) {
            if (static_cast<int64_t>(sw) * dh > static_cast<int64_t>(dw) * sh) {
                cropH = sh;
                cropW = std::max(2, static_cast<int>((static_cast<int64_t>(sh) * dw) / dh) & ~1);
                cropW = std::min(cropW, sw);
                sx0 = ((sw - cropW) / 2) & ~1;
                sy0 = 0;
            } else {
                cropW = sw;
                cropH = std::max(2, static_cast<int>((static_cast<int64_t>(sw) * dh) / dw) & ~1);
                cropH = std::min(cropH, sh);
                sx0 = 0;
                sy0 = ((sh - cropH) / 2) & ~1;
            }
            fitW = dw & ~1;
            fitH = dh & ~1;
            ox = 0;
            oy = 0;
        } else {
            sx0 = 0;
            sy0 = 0;
            cropW = sw;
            cropH = sh;
            fitW = dw;
            fitH = (sh * dw) / sw;
            if (fitH > dh) {
                fitH = dh;
                fitW = (sw * dh) / sh;
            }
            fitW &= ~1;
            fitH &= ~1;
            ox = ((dw - fitW) / 2) & ~1;
            oy = ((dh - fitH) / 2) & ~1;
        }

        if (fitW < 2 || fitH < 2 || cropW < 2 || cropH < 2) return;

        yX0.resize(static_cast<size_t>(fitW));
        yWX.resize(static_cast<size_t>(fitW));
        for (int x = 0; x < fitW; ++x) {
            const int fp = (x * (cropW - 1) * 256) / std::max(1, fitW - 1);
            yX0[static_cast<size_t>(x)] = sx0 + (fp >> 8);
            yWX[static_cast<size_t>(x)] = static_cast<uint8_t>(fp & 255);
        }

        yY0.resize(static_cast<size_t>(fitH));
        yWY.resize(static_cast<size_t>(fitH));
        for (int y = 0; y < fitH; ++y) {
            const int fp = (y * (cropH - 1) * 256) / std::max(1, fitH - 1);
            yY0[static_cast<size_t>(y)] = sy0 + (fp >> 8);
            yWY[static_cast<size_t>(y)] = static_cast<uint8_t>(fp & 255);
        }

        const int fitUvW = fitW / 2;
        const int fitUvH = fitH / 2;
        const int cropUvW = cropW / 2;
        const int cropUvH = cropH / 2;
        const int sx0Uv = sx0 / 2;
        const int sy0Uv = sy0 / 2;
        uvX.resize(static_cast<size_t>(fitUvW));
        for (int x = 0; x < fitUvW; ++x) {
            uvX[static_cast<size_t>(x)] = sx0Uv + (x * cropUvW) / fitUvW;
        }
        uvY.resize(static_cast<size_t>(fitUvH));
        for (int y = 0; y < fitUvH; ++y) {
            uvY[static_cast<size_t>(y)] = sy0Uv + (y * cropUvH) / fitUvH;
        }
    }
};

// Scales & aspect-fits (or center-crops to fill) source I420 into negotiated dst I420 using cached fixed-point bilinear luma.
inline void AspectFitI420(
    const uint8_t* src,
    int sw,
    int sh,
    std::vector<uint8_t>& scratchI420,
    int dw,
    int dh,
    bool fill,
    AspectFitCache& cache
) {
    const size_t dstYSize = static_cast<size_t>(dw) * static_cast<size_t>(dh);
    const size_t dstUvSize = dstYSize / 4;
    scratchI420.resize(dstYSize + dstUvSize * 2);

    if (sw == dw && sh == dh) {
        std::memcpy(scratchI420.data(), src, scratchI420.size());
        return;
    }

    cache.Ensure(sw, sh, dw, dh, fill);
    if (cache.fitW < 2 || cache.fitH < 2) return;

    uint8_t* dstY = scratchI420.data();
    uint8_t* dstU = dstY + dstYSize;
    uint8_t* dstV = dstU + dstUvSize;

    std::memset(dstY, 16, dstYSize);
    std::memset(dstU, 128, dstUvSize);
    std::memset(dstV, 128, dstUvSize);

    const uint8_t* srcY = src;
    const uint8_t* srcU = srcY + static_cast<size_t>(sw) * sh;
    const uint8_t* srcV = srcU + (static_cast<size_t>(sw) * sh) / 4;

    for (int y = 0; y < cache.fitH; ++y) {
        const int sy0 = cache.yY0[static_cast<size_t>(y)];
        const int sy1 = std::min(sy0 + 1, sh - 1);
        const int wy = cache.yWY[static_cast<size_t>(y)];
        const int iwy = 256 - wy;
        const uint8_t* row0 = srcY + static_cast<size_t>(sy0) * sw;
        const uint8_t* row1 = srcY + static_cast<size_t>(sy1) * sw;
        uint8_t* dRow = dstY + static_cast<size_t>(cache.oy + y) * dw + cache.ox;

        for (int x = 0; x < cache.fitW; ++x) {
            const int sx0 = cache.yX0[static_cast<size_t>(x)];
            const int sx1 = std::min(sx0 + 1, sw - 1);
            const int wx = cache.yWX[static_cast<size_t>(x)];
            const int iwx = 256 - wx;
            const int top = row0[sx0] * iwx + row0[sx1] * wx;
            const int bot = row1[sx0] * iwx + row1[sx1] * wx;
            dRow[x] = static_cast<uint8_t>((top * iwy + bot * wy + 32768) >> 16);
        }
    }

    const int srcUvW = sw / 2;
    const int dstUvW = dw / 2;
    const int fitUvW = cache.fitW / 2;
    const int fitUvH = cache.fitH / 2;
    const int oxUv = cache.ox / 2;
    const int oyUv = cache.oy / 2;

    for (int y = 0; y < fitUvH; ++y) {
        const int sy = cache.uvY[static_cast<size_t>(y)];
        const uint8_t* suRow = srcU + static_cast<size_t>(sy) * srcUvW;
        const uint8_t* svRow = srcV + static_cast<size_t>(sy) * srcUvW;
        uint8_t* duRow = dstU + static_cast<size_t>(oyUv + y) * dstUvW + oxUv;
        uint8_t* dvRow = dstV + static_cast<size_t>(oyUv + y) * dstUvW + oxUv;
        for (int x = 0; x < fitUvW; ++x) {
            const int sx = cache.uvX[static_cast<size_t>(x)];
            duRow[x] = suRow[sx];
            dvRow[x] = svRow[sx];
        }
    }
}

inline void ConvertI420ToOutput(
    const uint8_t* i420,
    int w,
    int h,
    PixelFormatKind fmt,
    bool topDownRgb,
    uint8_t* outBuf,
    LONG outCapacity,
    LONG& outActualBytes
) {
    const size_t ySize = static_cast<size_t>(w) * static_cast<size_t>(h);
    const size_t uvSize = ySize / 4;
    const uint8_t* srcY = i420;
    const uint8_t* srcU = srcY + ySize;
    const uint8_t* srcV = srcU + uvSize;

    if (fmt == PixelFormatKind::Nv12) {
        const LONG needed = static_cast<LONG>(ySize + uvSize * 2);
        if (outCapacity < needed) {
            outActualBytes = 0;
            return;
        }
        std::memcpy(outBuf, srcY, ySize);
        uint8_t* dstUV = outBuf + ySize;
        for (size_t i = 0; i < uvSize; ++i) {
            dstUV[i * 2] = srcU[i];
            dstUV[i * 2 + 1] = srcV[i];
        }
        outActualBytes = needed;
    } else if (fmt == PixelFormatKind::Yuy2) {
        const LONG needed = static_cast<LONG>(ySize * 2);
        if (outCapacity < needed) {
            outActualBytes = 0;
            return;
        }
        const int uvW = w / 2;
        uint8_t* dst = outBuf;
        for (int y = 0; y < h; ++y) {
            const uint8_t* yRow = srcY + static_cast<size_t>(y) * w;
            const uint8_t* uRow = srcU + static_cast<size_t>(y / 2) * uvW;
            const uint8_t* vRow = srcV + static_cast<size_t>(y / 2) * uvW;
            for (int x = 0; x < uvW; ++x) {
                *dst++ = yRow[x * 2];
                *dst++ = uRow[x];
                *dst++ = yRow[x * 2 + 1];
                *dst++ = vRow[x];
            }
        }
        outActualBytes = needed;
    } else {
        const LONG needed = static_cast<LONG>(ySize * 4);
        if (outCapacity < needed) {
            outActualBytes = 0;
            return;
        }
        const int uvW = w / 2;
        for (int y = 0; y < h; ++y) {
            const int dstYIdx = topDownRgb ? y : (h - 1 - y);
            const uint8_t* yRow = srcY + static_cast<size_t>(y) * w;
            const uint8_t* uRow = srcU + static_cast<size_t>(y / 2) * uvW;
            const uint8_t* vRow = srcV + static_cast<size_t>(y / 2) * uvW;
            uint8_t* dRow = outBuf + static_cast<size_t>(dstYIdx) * w * 4;
            for (int x = 0; x < w; ++x) {
                const int c = static_cast<int>(yRow[x]) - 16;
                const int d = static_cast<int>(uRow[x / 2]) - 128;
                const int e = static_cast<int>(vRow[x / 2]) - 128;
                // BT.709 limited-range YUV -> RGB32 matching Android HD encoder colorimetry.
                const int r = std::clamp((298 * c + 459 * e + 128) >> 8, 0, 255);
                const int g = std::clamp((298 * c - 55 * d - 136 * e + 128) >> 8, 0, 255);
                const int b = std::clamp((298 * c + 541 * d + 128) >> 8, 0, 255);
                dRow[x * 4 + 0] = static_cast<uint8_t>(b);
                dRow[x * 4 + 1] = static_cast<uint8_t>(g);
                dRow[x * 4 + 2] = static_cast<uint8_t>(r);
                dRow[x * 4 + 3] = 255;
            }
        }
        outActualBytes = needed;
    }
}

class CoherenceVcamPin;

class CoherenceVcamFilter final : public IBaseFilter, public IAMFilterMiscFlags {
public:
    CoherenceVcamFilter();
    ~CoherenceVcamFilter();

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override;
    ULONG STDMETHODCALLTYPE AddRef() override;
    ULONG STDMETHODCALLTYPE Release() override;

    HRESULT STDMETHODCALLTYPE GetClassID(CLSID* pClassID) override;

    HRESULT STDMETHODCALLTYPE Stop() override;
    HRESULT STDMETHODCALLTYPE Pause() override;
    HRESULT STDMETHODCALLTYPE Run(REFERENCE_TIME tStart) override;
    HRESULT STDMETHODCALLTYPE GetState(DWORD dwMilliSecsTimeout, FILTER_STATE* State) override;
    HRESULT STDMETHODCALLTYPE SetSyncSource(IReferenceClock* pClock) override;
    HRESULT STDMETHODCALLTYPE GetSyncSource(IReferenceClock** pClock) override;

    HRESULT STDMETHODCALLTYPE EnumPins(IEnumPins** ppEnum) override;
    HRESULT STDMETHODCALLTYPE FindPin(LPCWSTR Id, IPin** ppPin) override;
    HRESULT STDMETHODCALLTYPE QueryFilterInfo(FILTER_INFO* pInfo) override;
    HRESULT STDMETHODCALLTYPE JoinFilterGraph(IFilterGraph* pGraph, LPCWSTR pName) override;
    HRESULT STDMETHODCALLTYPE QueryVendorInfo(LPWSTR* pVendorInfo) override;

    ULONG STDMETHODCALLTYPE GetMiscFlags() override { return AM_FILTER_MISC_FLAGS_IS_SOURCE; }

    FILTER_STATE CurrentState() const { return m_state.load(); }

private:
    std::atomic<LONG> m_ref{1};
    std::mutex m_lock;
    std::atomic<FILTER_STATE> m_state{State_Stopped};
    IFilterGraph* m_graph = nullptr; // Weak ref per DirectShow COM contract
    IReferenceClock* m_clock = nullptr;
    wchar_t m_name[128]{};
    CoherenceVcamPin* m_pin = nullptr;
};

class CoherenceVcamPin final : public IPin, public IAMStreamConfig, public IKsPropertySet, public IQualityControl {
public:
    explicit CoherenceVcamPin(CoherenceVcamFilter* filter);
    ~CoherenceVcamPin();

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override;
    ULONG STDMETHODCALLTYPE AddRef() override;
    ULONG STDMETHODCALLTYPE Release() override;

    HRESULT STDMETHODCALLTYPE Connect(IPin* pReceivePin, const AM_MEDIA_TYPE* pmt) override;
    HRESULT STDMETHODCALLTYPE ReceiveConnection(IPin*, const AM_MEDIA_TYPE*) override { return E_UNEXPECTED; }
    HRESULT STDMETHODCALLTYPE Disconnect() override;
    HRESULT STDMETHODCALLTYPE ConnectedTo(IPin** pPin) override;
    HRESULT STDMETHODCALLTYPE ConnectionMediaType(AM_MEDIA_TYPE* pmt) override;
    HRESULT STDMETHODCALLTYPE QueryPinInfo(PIN_INFO* pInfo) override;
    HRESULT STDMETHODCALLTYPE QueryDirection(PIN_DIRECTION* pPinDir) override;
    HRESULT STDMETHODCALLTYPE QueryId(LPWSTR* Id) override;
    HRESULT STDMETHODCALLTYPE QueryAccept(const AM_MEDIA_TYPE* pmt) override;
    HRESULT STDMETHODCALLTYPE EnumMediaTypes(IEnumMediaTypes** ppEnum) override;
    HRESULT STDMETHODCALLTYPE QueryInternalConnections(IPin**, ULONG*) override { return E_NOTIMPL; }
    HRESULT STDMETHODCALLTYPE EndOfStream() override { return S_OK; }
    HRESULT STDMETHODCALLTYPE BeginFlush() override { return S_OK; }
    HRESULT STDMETHODCALLTYPE EndFlush() override { return S_OK; }
    HRESULT STDMETHODCALLTYPE NewSegment(REFERENCE_TIME, REFERENCE_TIME, double) override { return S_OK; }

    HRESULT STDMETHODCALLTYPE SetFormat(AM_MEDIA_TYPE* pmt) override;
    HRESULT STDMETHODCALLTYPE GetFormat(AM_MEDIA_TYPE** ppmt) override;
    HRESULT STDMETHODCALLTYPE GetNumberOfCapabilities(int* piCount, int* piSize) override;
    HRESULT STDMETHODCALLTYPE GetStreamCaps(int iIndex, AM_MEDIA_TYPE** ppmt, BYTE* pSCC) override;

    HRESULT STDMETHODCALLTYPE Set(REFGUID, DWORD, LPVOID, DWORD, LPVOID, DWORD) override {
        return E_PROP_SET_UNSUPPORTED;
    }
    HRESULT STDMETHODCALLTYPE Get(REFGUID guidPropSet, DWORD dwPropID, LPVOID, DWORD, LPVOID pPropData, DWORD cbPropData, DWORD* pcbReturned) override;
    HRESULT STDMETHODCALLTYPE QuerySupported(REFGUID guidPropSet, DWORD dwPropID, DWORD* pTypeSupport) override;

    HRESULT STDMETHODCALLTYPE Notify(IBaseFilter*, Quality) override { return S_OK; }
    HRESULT STDMETHODCALLTYPE SetSink(IQualityControl*) override { return S_OK; }

    void StartStreaming();
    void StopStreaming();

private:
    void PushWorker();

    std::atomic<LONG> m_ref{1};
    CoherenceVcamFilter* m_filter = nullptr; // Weak back-pointer owned by filter
    std::mutex m_lock;

    IPin* m_connected = nullptr;
    IMemInputPin* m_inputPin = nullptr;
    IMemAllocator* m_allocator = nullptr;

    AM_MEDIA_TYPE* m_preferredMt = nullptr;
    AM_MEDIA_TYPE* m_connectedMt = nullptr;

    int m_width = 1280;
    int m_height = 720;
    int64_t m_avgTimePerFrame = 333333;
    PixelFormatKind m_format = PixelFormatKind::Nv12;
    bool m_topDownRgb = false;

    std::atomic<bool> m_streaming{false};
    std::thread m_worker;
    DemandTracker m_demand;
};

class EnumPinsImpl final : public IEnumPins {
public:
    explicit EnumPinsImpl(IPin* pin, ULONG pos = 0) : m_pin(pin), m_pos(pos) {
        g_dllRefCount.fetch_add(1);
        if (m_pin) m_pin->AddRef();
    }
    ~EnumPinsImpl() {
        if (m_pin) m_pin->Release();
        g_dllRefCount.fetch_sub(1);
    }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == IID_IUnknown || riid == IID_IEnumPins) {
            *ppv = static_cast<IEnumPins*>(this);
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

    HRESULT STDMETHODCALLTYPE Next(ULONG cPins, IPin** ppPins, ULONG* pcFetched) override {
        if (!ppPins) return E_POINTER;
        if (pcFetched) *pcFetched = 0;
        if (cPins == 0) return S_OK;
        if (m_pos == 0 && m_pin) {
            ppPins[0] = m_pin;
            m_pin->AddRef();
            m_pos = 1;
            if (pcFetched) *pcFetched = 1;
            return cPins == 1 ? S_OK : S_FALSE;
        }
        return S_FALSE;
    }
    HRESULT STDMETHODCALLTYPE Skip(ULONG cPins) override {
        if (cPins == 0) return S_OK;
        if (m_pos == 0 && cPins == 1) {
            m_pos = 1;
            return S_OK;
        }
        m_pos = 1;
        return S_FALSE;
    }
    HRESULT STDMETHODCALLTYPE Reset() override {
        m_pos = 0;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE Clone(IEnumPins** ppEnum) override {
        if (!ppEnum) return E_POINTER;
        *ppEnum = new EnumPinsImpl(m_pin, m_pos);
        return S_OK;
    }

private:
    std::atomic<LONG> m_ref{1};
    IPin* m_pin = nullptr;
    ULONG m_pos = 0;
};

class EnumMediaTypesImpl final : public IEnumMediaTypes {
public:
    explicit EnumMediaTypesImpl(int pos = 0) : m_pos(pos) {
        g_dllRefCount.fetch_add(1);
    }
    ~EnumMediaTypesImpl() {
        g_dllRefCount.fetch_sub(1);
    }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == IID_IUnknown || riid == IID_IEnumMediaTypes) {
            *ppv = static_cast<IEnumMediaTypes*>(this);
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

    HRESULT STDMETHODCALLTYPE Next(ULONG cMediaTypes, AM_MEDIA_TYPE** ppMediaTypes, ULONG* pcFetched) override {
        if (!ppMediaTypes) return E_POINTER;
        ULONG fetched = 0;
        while (fetched < cMediaTypes && m_pos < kNumStreamCaps) {
            AM_MEDIA_TYPE* mt = nullptr;
            if (FAILED(BuildMediaType(kStreamCaps[m_pos], &mt))) break;
            ppMediaTypes[fetched++] = mt;
            ++m_pos;
        }
        if (pcFetched) *pcFetched = fetched;
        return fetched == cMediaTypes ? S_OK : S_FALSE;
    }
    HRESULT STDMETHODCALLTYPE Skip(ULONG cMediaTypes) override {
        m_pos = std::min(kNumStreamCaps, m_pos + static_cast<int>(cMediaTypes));
        return m_pos < kNumStreamCaps ? S_OK : S_FALSE;
    }
    HRESULT STDMETHODCALLTYPE Reset() override {
        m_pos = 0;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE Clone(IEnumMediaTypes** ppEnum) override {
        if (!ppEnum) return E_POINTER;
        *ppEnum = new EnumMediaTypesImpl(m_pos);
        return S_OK;
    }

private:
    std::atomic<LONG> m_ref{1};
    int m_pos = 0;
};

// ---------------- CoherenceVcamFilter ----------------

CoherenceVcamFilter::CoherenceVcamFilter() {
    g_dllRefCount.fetch_add(1);
    std::wcscpy(m_name, kFilterName);
    m_pin = new CoherenceVcamPin(this);
}

CoherenceVcamFilter::~CoherenceVcamFilter() {
    if (m_pin) {
        m_pin->StopStreaming();
        m_pin->Release();
        m_pin = nullptr;
    }
    if (m_clock) {
        m_clock->Release();
        m_clock = nullptr;
    }
    g_dllRefCount.fetch_sub(1);
}

HRESULT STDMETHODCALLTYPE CoherenceVcamFilter::QueryInterface(REFIID riid, void** ppv) {
    if (!ppv) return E_POINTER;
    if (riid == IID_IUnknown || riid == IID_IPersist || riid == IID_IMediaFilter || riid == IID_IBaseFilter) {
        *ppv = static_cast<IBaseFilter*>(this);
        AddRef();
        return S_OK;
    }
    if (riid == IID_IAMFilterMiscFlags) {
        *ppv = static_cast<IAMFilterMiscFlags*>(this);
        AddRef();
        return S_OK;
    }
    *ppv = nullptr;
    return E_NOINTERFACE;
}

ULONG STDMETHODCALLTYPE CoherenceVcamFilter::AddRef() {
    return static_cast<ULONG>(m_ref.fetch_add(1) + 1);
}

ULONG STDMETHODCALLTYPE CoherenceVcamFilter::Release() {
    const LONG r = m_ref.fetch_sub(1) - 1;
    if (r == 0) delete this;
    return static_cast<ULONG>(r);
}

HRESULT STDMETHODCALLTYPE CoherenceVcamFilter::GetClassID(CLSID* pClassID) {
    if (!pClassID) return E_POINTER;
    *pClassID = CLSID_CoherenceVcam;
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamFilter::Stop() {
    std::lock_guard<std::mutex> guard(m_lock);
    m_state.store(State_Stopped);
    if (m_pin) m_pin->StopStreaming();
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamFilter::Pause() {
    std::lock_guard<std::mutex> guard(m_lock);
    if (m_state.load() == State_Stopped && m_pin) {
        m_pin->StartStreaming();
    }
    m_state.store(State_Paused);
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamFilter::Run(REFERENCE_TIME) {
    std::lock_guard<std::mutex> guard(m_lock);
    if (m_pin) {
        m_pin->StartStreaming();
    }
    m_state.store(State_Running);
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamFilter::GetState(DWORD, FILTER_STATE* State) {
    if (!State) return E_POINTER;
    *State = m_state.load();
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamFilter::SetSyncSource(IReferenceClock* pClock) {
    std::lock_guard<std::mutex> guard(m_lock);
    if (m_clock) m_clock->Release();
    m_clock = pClock;
    if (m_clock) m_clock->AddRef();
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamFilter::GetSyncSource(IReferenceClock** pClock) {
    if (!pClock) return E_POINTER;
    std::lock_guard<std::mutex> guard(m_lock);
    *pClock = m_clock;
    if (*pClock) (*pClock)->AddRef();
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamFilter::EnumPins(IEnumPins** ppEnum) {
    if (!ppEnum) return E_POINTER;
    *ppEnum = new EnumPinsImpl(static_cast<IPin*>(m_pin));
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamFilter::FindPin(LPCWSTR Id, IPin** ppPin) {
    if (!Id || !ppPin) return E_POINTER;
    if (std::wcscmp(Id, kPinName) == 0 || std::wcscmp(Id, L"0") == 0) {
        *ppPin = static_cast<IPin*>(m_pin);
        (*ppPin)->AddRef();
        return S_OK;
    }
    *ppPin = nullptr;
    return VFW_E_NOT_FOUND;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamFilter::QueryFilterInfo(FILTER_INFO* pInfo) {
    if (!pInfo) return E_POINTER;
    std::lock_guard<std::mutex> guard(m_lock);
    std::wcsncpy(pInfo->achName, m_name, 127);
    pInfo->achName[127] = L'\0';
    pInfo->pGraph = m_graph;
    if (pInfo->pGraph) pInfo->pGraph->AddRef();
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamFilter::JoinFilterGraph(IFilterGraph* pGraph, LPCWSTR pName) {
    std::lock_guard<std::mutex> guard(m_lock);
    m_graph = pGraph;
    if (pName) {
        std::wcsncpy(m_name, pName, 127);
        m_name[127] = L'\0';
    } else {
        std::wcscpy(m_name, kFilterName);
    }
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamFilter::QueryVendorInfo(LPWSTR* pVendorInfo) {
    if (!pVendorInfo) return E_POINTER;
    constexpr wchar_t kVendor[] = L"Coherence";
    const size_t bytes = sizeof(kVendor);
    *pVendorInfo = static_cast<LPWSTR>(CoTaskMemAlloc(bytes));
    if (!*pVendorInfo) return E_OUTOFMEMORY;
    std::memcpy(*pVendorInfo, kVendor, bytes);
    return S_OK;
}

// ---------------- CoherenceVcamPin ----------------

CoherenceVcamPin::CoherenceVcamPin(CoherenceVcamFilter* filter) : m_filter(filter) {
    g_dllRefCount.fetch_add(1);
    BuildMediaType(kStreamCaps[0], &m_preferredMt);
}

CoherenceVcamPin::~CoherenceVcamPin() {
    StopStreaming();
    Disconnect();
    DeleteMediaTypeAlloc(m_preferredMt);
    DeleteMediaTypeAlloc(m_connectedMt);
    g_dllRefCount.fetch_sub(1);
}

HRESULT STDMETHODCALLTYPE CoherenceVcamPin::QueryInterface(REFIID riid, void** ppv) {
    if (!ppv) return E_POINTER;
    if (riid == IID_IUnknown || riid == IID_IPin) {
        *ppv = static_cast<IPin*>(this);
        AddRef();
        return S_OK;
    }
    if (riid == IID_IAMStreamConfig) {
        *ppv = static_cast<IAMStreamConfig*>(this);
        AddRef();
        return S_OK;
    }
    if (riid == IID_IKsPropertySet) {
        *ppv = static_cast<IKsPropertySet*>(this);
        AddRef();
        return S_OK;
    }
    if (riid == IID_IQualityControl) {
        *ppv = static_cast<IQualityControl*>(this);
        AddRef();
        return S_OK;
    }
    *ppv = nullptr;
    return E_NOINTERFACE;
}

ULONG STDMETHODCALLTYPE CoherenceVcamPin::AddRef() {
    if (m_filter) m_filter->AddRef();
    return static_cast<ULONG>(m_ref.fetch_add(1) + 1);
}

ULONG STDMETHODCALLTYPE CoherenceVcamPin::Release() {
    if (m_filter) m_filter->Release();
    const LONG r = m_ref.fetch_sub(1) - 1;
    if (r == 0) delete this;
    return static_cast<ULONG>(r);
}

HRESULT STDMETHODCALLTYPE CoherenceVcamPin::QueryAccept(const AM_MEDIA_TYPE* pmt) {
    int w = 0, h = 0;
    int64_t avg = 0;
    PixelFormatKind fmt = PixelFormatKind::Nv12;
    bool td = false;
    return ParseVideoFormatInfo(pmt, w, h, avg, fmt, td) ? S_OK : S_FALSE;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamPin::Connect(IPin* pReceivePin, const AM_MEDIA_TYPE* pmt) {
    if (!pReceivePin) return E_POINTER;
    std::lock_guard<std::mutex> guard(m_lock);
    if (m_connected) return VFW_E_ALREADY_CONNECTED;

    PIN_DIRECTION dir = PINDIR_OUTPUT;
    if (FAILED(pReceivePin->QueryDirection(&dir)) || dir != PINDIR_INPUT) {
        return VFW_E_NO_ACCEPTABLE_TYPES;
    }

    const AM_MEDIA_TYPE* candidate = pmt ? pmt : m_preferredMt;
    int w = 0, h = 0;
    int64_t avg = 0;
    PixelFormatKind fmt = PixelFormatKind::Nv12;
    bool td = false;
    if (!ParseVideoFormatInfo(candidate, w, h, avg, fmt, td)) {
        return VFW_E_TYPE_NOT_ACCEPTED;
    }

    HRESULT hr = pReceivePin->ReceiveConnection(static_cast<IPin*>(this), candidate);
    if (FAILED(hr)) return hr;

    IMemInputPin* inputPin = nullptr;
    hr = pReceivePin->QueryInterface(IID_IMemInputPin, reinterpret_cast<void**>(&inputPin));
    if (FAILED(hr) || !inputPin) {
        pReceivePin->Disconnect();
        return VFW_E_NO_TRANSPORT;
    }

    IMemAllocator* allocator = nullptr;
    hr = inputPin->GetAllocator(&allocator);
    if (FAILED(hr) || !allocator) {
        hr = CoCreateInstance(CLSID_MemoryAllocator, nullptr, CLSCTX_INPROC_SERVER, IID_IMemAllocator, reinterpret_cast<void**>(&allocator));
    }
    if (FAILED(hr) || !allocator) {
        inputPin->Release();
        pReceivePin->Disconnect();
        return VFW_E_NO_ALLOCATOR;
    }

    const LONG bufSize = static_cast<LONG>(
        fmt == PixelFormatKind::Nv12 ? (w * h * 3) / 2
        : fmt == PixelFormatKind::Yuy2 ? (w * h * 2)
        : (w * h * 4)
    );

    ALLOCATOR_PROPERTIES req{};
    req.cBuffers = 3;
    req.cbBuffer = bufSize;
    req.cbAlign = 1;
    req.cbPrefix = 0;

    ALLOCATOR_PROPERTIES actual{};
    hr = allocator->SetProperties(&req, &actual);
    if (SUCCEEDED(hr)) {
        hr = inputPin->NotifyAllocator(allocator, FALSE);
    }
    if (FAILED(hr)) {
        allocator->Release();
        inputPin->Release();
        pReceivePin->Disconnect();
        return hr;
    }

    DeleteMediaTypeAlloc(m_connectedMt);
    m_connectedMt = CloneMediaTypeAlloc(candidate);
    m_connected = pReceivePin;
    m_connected->AddRef();
    m_inputPin = inputPin;
    m_allocator = allocator;

    m_width = w;
    m_height = h;
    m_avgTimePerFrame = avg;
    m_format = fmt;
    m_topDownRgb = td;

    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamPin::Disconnect() {
    std::lock_guard<std::mutex> guard(m_lock);
    if (m_allocator) {
        m_allocator->Decommit();
        m_allocator->Release();
        m_allocator = nullptr;
    }
    if (m_inputPin) {
        m_inputPin->Release();
        m_inputPin = nullptr;
    }
    if (m_connected) {
        m_connected->Release();
        m_connected = nullptr;
    }
    DeleteMediaTypeAlloc(m_connectedMt);
    m_connectedMt = nullptr;
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamPin::ConnectedTo(IPin** pPin) {
    if (!pPin) return E_POINTER;
    std::lock_guard<std::mutex> guard(m_lock);
    if (!m_connected) {
        *pPin = nullptr;
        return VFW_E_NOT_CONNECTED;
    }
    *pPin = m_connected;
    (*pPin)->AddRef();
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamPin::ConnectionMediaType(AM_MEDIA_TYPE* pmt) {
    if (!pmt) return E_POINTER;
    std::lock_guard<std::mutex> guard(m_lock);
    if (!m_connected || !m_connectedMt) {
        std::memset(pmt, 0, sizeof(AM_MEDIA_TYPE));
        return VFW_E_NOT_CONNECTED;
    }
    return CopyMediaTypeTo(pmt, m_connectedMt);
}

HRESULT STDMETHODCALLTYPE CoherenceVcamPin::QueryPinInfo(PIN_INFO* pInfo) {
    if (!pInfo) return E_POINTER;
    pInfo->pFilter = static_cast<IBaseFilter*>(m_filter);
    if (pInfo->pFilter) pInfo->pFilter->AddRef();
    pInfo->dir = PINDIR_OUTPUT;
    std::wcscpy(pInfo->achName, kPinName);
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamPin::QueryDirection(PIN_DIRECTION* pPinDir) {
    if (!pPinDir) return E_POINTER;
    *pPinDir = PINDIR_OUTPUT;
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamPin::QueryId(LPWSTR* Id) {
    if (!Id) return E_POINTER;
    const size_t bytes = sizeof(kPinName);
    *Id = static_cast<LPWSTR>(CoTaskMemAlloc(bytes));
    if (!*Id) return E_OUTOFMEMORY;
    std::memcpy(*Id, kPinName, bytes);
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamPin::EnumMediaTypes(IEnumMediaTypes** ppEnum) {
    if (!ppEnum) return E_POINTER;
    *ppEnum = new EnumMediaTypesImpl(0);
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamPin::SetFormat(AM_MEDIA_TYPE* pmt) {
    if (!pmt) return E_POINTER;
    std::lock_guard<std::mutex> guard(m_lock);
    if (m_filter && m_filter->CurrentState() != State_Stopped) {
        return VFW_E_WRONG_STATE;
    }
    int w = 0, h = 0;
    int64_t avg = 0;
    PixelFormatKind fmt = PixelFormatKind::Nv12;
    bool td = false;
    if (!ParseVideoFormatInfo(pmt, w, h, avg, fmt, td)) {
        return VFW_E_INVALIDMEDIATYPE;
    }
    DeleteMediaTypeAlloc(m_preferredMt);
    m_preferredMt = CloneMediaTypeAlloc(pmt);
    m_width = w;
    m_height = h;
    m_avgTimePerFrame = avg;
    m_format = fmt;
    m_topDownRgb = td;
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamPin::GetFormat(AM_MEDIA_TYPE** ppmt) {
    if (!ppmt) return E_POINTER;
    std::lock_guard<std::mutex> guard(m_lock);
    *ppmt = CloneMediaTypeAlloc(m_connectedMt ? m_connectedMt : m_preferredMt);
    return *ppmt ? S_OK : E_OUTOFMEMORY;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamPin::GetNumberOfCapabilities(int* piCount, int* piSize) {
    if (!piCount || !piSize) return E_POINTER;
    *piCount = kNumStreamCaps;
    *piSize = sizeof(VIDEO_STREAM_CONFIG_CAPS);
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamPin::GetStreamCaps(int iIndex, AM_MEDIA_TYPE** ppmt, BYTE* pSCC) {
    if (!ppmt || !pSCC) return E_POINTER;
    if (iIndex < 0 || iIndex >= kNumStreamCaps) return S_FALSE;

    const auto& spec = kStreamCaps[iIndex];
    const HRESULT hr = BuildMediaType(spec, ppmt);
    if (FAILED(hr)) return hr;

    auto* scc = reinterpret_cast<VIDEO_STREAM_CONFIG_CAPS*>(pSCC);
    std::memset(scc, 0, sizeof(VIDEO_STREAM_CONFIG_CAPS));
    scc->guid = FORMAT_VideoInfo;
    scc->VideoStandard = AnalogVideo_None;
    scc->InputSize = {spec.width, spec.height};
    scc->MinCroppingSize = {spec.width, spec.height};
    scc->MaxCroppingSize = {spec.width, spec.height};
    scc->CropGranularityX = 2;
    scc->CropGranularityY = 2;
    scc->CropAlignX = 2;
    scc->CropAlignY = 2;
    scc->MinOutputSize = {spec.width, spec.height};
    scc->MaxOutputSize = {spec.width, spec.height};
    scc->OutputGranularityX = 2;
    scc->OutputGranularityY = 2;
    scc->StretchTapsX = 1;
    scc->StretchTapsY = 1;
    scc->ShrinkTapsX = 1;
    scc->ShrinkTapsY = 1;
    scc->MinFrameInterval = 166666; // 60 fps
    scc->MaxFrameInterval = 1000000; // 10 fps
    const LONG bytesPerFrame = static_cast<LONG>(
        spec.format == PixelFormatKind::Nv12 ? (spec.width * spec.height * 3) / 2
        : spec.format == PixelFormatKind::Yuy2 ? (spec.width * spec.height * 2)
        : (spec.width * spec.height * 4)
    );
    scc->MinBitsPerSecond = bytesPerFrame * 8 * 10;
    scc->MaxBitsPerSecond = bytesPerFrame * 8 * 60;
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamPin::Get(
    REFGUID guidPropSet,
    DWORD dwPropID,
    LPVOID,
    DWORD,
    LPVOID pPropData,
    DWORD cbPropData,
    DWORD* pcbReturned
) {
    if (guidPropSet != AMPROPSETID_Pin) return E_PROP_SET_UNSUPPORTED;
    if (dwPropID != AMPROPERTY_PIN_CATEGORY) return E_PROP_ID_UNSUPPORTED;
    if (pcbReturned) *pcbReturned = sizeof(GUID);
    if (!pPropData) return S_OK;
    if (cbPropData < sizeof(GUID)) return HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER);
    *reinterpret_cast<GUID*>(pPropData) = PIN_CATEGORY_CAPTURE;
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceVcamPin::QuerySupported(REFGUID guidPropSet, DWORD dwPropID, DWORD* pTypeSupport) {
    if (guidPropSet != AMPROPSETID_Pin) return E_PROP_SET_UNSUPPORTED;
    if (dwPropID != AMPROPERTY_PIN_CATEGORY) return E_PROP_ID_UNSUPPORTED;
    if (pTypeSupport) *pTypeSupport = KSPROPERTY_SUPPORT_GET;
    return S_OK;
}

void CoherenceVcamPin::StartStreaming() {
    if (m_streaming.exchange(true)) return;
    const uint32_t fps = m_avgTimePerFrame > 0
        ? static_cast<uint32_t>((10'000'000LL + m_avgTimePerFrame / 2) / m_avgTimePerFrame)
        : 30U;
    m_demand.SetActive(true, static_cast<uint32_t>(m_width), static_cast<uint32_t>(m_height), fps);
    if (m_allocator) {
        m_allocator->Commit();
    }
    m_worker = std::thread([this]() { PushWorker(); });
}

void CoherenceVcamPin::StopStreaming() {
    if (!m_streaming.exchange(false)) return;
    m_demand.SetActive(false);
    if (m_allocator) {
        m_allocator->Decommit();
    }
    if (m_worker.joinable()) {
        m_worker.join();
    }
}

void CoherenceVcamPin::PushWorker() {
    CoInitializeEx(nullptr, COINIT_MULTITHREADED);

    ShmReader reader;
    AspectFitCache fitCache;
    std::vector<uint8_t> rawI420;
    std::vector<uint8_t> fitI420;
    std::vector<uint8_t> standbyI420;

    const auto interval = std::chrono::microseconds(m_avgTimePerFrame / 10);
    auto nextTick = std::chrono::steady_clock::now();
    uint64_t frameIdx = 0;
    bool hasLiveFit = false;
    int fitTargetW = 0;
    int fitTargetH = 0;
    int standbyW = 0;
    int standbyH = 0;
    int standbyPulseBucket = -1;

    while (m_streaming.load()) {
        if (m_filter && m_filter->CurrentState() == State_Running && m_allocator && m_inputPin) {
            IMediaSample* sample = nullptr;
            const HRESULT hrBuf = m_allocator->GetBuffer(&sample, nullptr, nullptr, 0);
            if (FAILED(hrBuf) || !sample) {
                std::this_thread::sleep_for(std::chrono::milliseconds(5));
                continue;
            }

            BYTE* outPtr = nullptr;
            const LONG cap = sample->GetSize();
            if (SUCCEEDED(sample->GetPointer(&outPtr)) && outPtr != nullptr && cap > 0) {
                int sw = 0, sh = 0;
                bool fillFraming = false;
                const uint8_t* srcPtr = nullptr;
                const ShmReadResult readRes = reader.ReadLatestI420(rawI420, sw, sh, fillFraming);
                if (readRes == ShmReadResult::NewFrame) {
                    AspectFitI420(rawI420.data(), sw, sh, fitI420, m_width, m_height, fillFraming, fitCache);
                    hasLiveFit = true;
                    fitTargetW = m_width;
                    fitTargetH = m_height;
                    srcPtr = fitI420.data();
                } else if ((readRes == ShmReadResult::Unchanged || readRes == ShmReadResult::Contended)
                           && hasLiveFit && fitTargetW == m_width && fitTargetH == m_height) {
                    srcPtr = fitI420.data();
                } else {
                    hasLiveFit = false;
                    const int pulseBucket = static_cast<int>((frameIdx / 5) % 24 < 12 ? 0 : 1);
                    if (standbyW != m_width || standbyH != m_height || standbyPulseBucket != pulseBucket) {
                        GenerateStandbyI420(standbyI420, m_width, m_height, frameIdx);
                        standbyW = m_width;
                        standbyH = m_height;
                        standbyPulseBucket = pulseBucket;
                    }
                    srcPtr = standbyI420.data();
                }

                LONG actualBytes = 0;
                ConvertI420ToOutput(
                    srcPtr,
                    m_width,
                    m_height,
                    m_format,
                    m_topDownRgb,
                    outPtr,
                    cap,
                    actualBytes
                );

                if (actualBytes > 0) {
                    sample->SetActualDataLength(actualBytes);
                    REFERENCE_TIME tStart = static_cast<REFERENCE_TIME>(frameIdx) * m_avgTimePerFrame;
                    REFERENCE_TIME tEnd = tStart + m_avgTimePerFrame;
                    sample->SetTime(&tStart, &tEnd);
                    sample->SetSyncPoint(TRUE);
                    const HRESULT hrDeliver = m_inputPin->Receive(sample);
                    if (FAILED(hrDeliver)) {
                        sample->Release();
                        break;
                    }
                }
            }
            sample->Release();
            ++frameIdx;
        }

        nextTick += interval;
        const auto now = std::chrono::steady_clock::now();
        if (now < nextTick) {
            std::this_thread::sleep_until(nextTick);
        } else {
            nextTick = now;
        }
    }

    CoUninitialize();
}

// ---------------- Coherence Audio DirectShow Filter ----------------

constexpr wchar_t kAudioFilterName[] = L"Coherence Audio";
constexpr wchar_t kAudioPinName[] = L"Capture";
constexpr wchar_t kAudioShmName[] = L"Local\\CoherenceVcamAudioV1";
constexpr uint32_t kAudioShmMagic = 0x43484131; // "CHA1"
constexpr uint32_t kAudioShmVersion = 1;
constexpr uint32_t kAudioSampleRate = 48000;
constexpr size_t kAudioRingSamples = 48000;
constexpr size_t kAudioFrameSamples = 960; // 20 ms mono PCM16

#pragma pack(push, 8)
struct CoherenceAudioShm {
    uint32_t magic;
    uint32_t version;
    volatile uint32_t active;
    uint32_t sample_rate;
    uint16_t channels;
    uint16_t bits_per_sample;
    uint32_t _pad;
    volatile uint64_t write_cursor;
    int16_t ring[kAudioRingSamples];
};
#pragma pack(pop)

class AudioShmReader {
public:
    ~AudioShmReader() { Close(); }

    void ReadFrame(int16_t* dst, size_t count) {
        if (!dst || count == 0) return;
        if (!EnsureOpen()) {
            std::memset(dst, 0, count * sizeof(int16_t));
            return;
        }
        const uint32_t active = m_shm->active;
        MemoryBarrier();
        if (active == 0) {
            m_primed = false;
            std::memset(dst, 0, count * sizeof(int16_t));
            return;
        }
        const uint64_t writeCursor = m_shm->write_cursor;
        MemoryBarrier();

        if (!m_primed || writeCursor < m_readCursor || (writeCursor - m_readCursor) > 24000) {
            m_readCursor = (writeCursor >= count * 2) ? (writeCursor - count * 2) : 0;
            m_primed = true;
        }

        if (m_readCursor + count <= writeCursor) {
            for (size_t i = 0; i < count; ++i) {
                dst[i] = m_shm->ring[(m_readCursor + i) % kAudioRingSamples];
            }
            m_readCursor += count;
        } else {
            std::memset(dst, 0, count * sizeof(int16_t));
        }
    }

private:
    bool EnsureOpen() {
        if (m_shm) return true;
        m_mapping = OpenFileMappingW(FILE_MAP_READ, FALSE, kAudioShmName);
        if (!m_mapping) return false;
        m_shm = static_cast<const CoherenceAudioShm*>(
            MapViewOfFile(m_mapping, FILE_MAP_READ, 0, 0, sizeof(CoherenceAudioShm)));
        if (!m_shm) {
            CloseHandle(m_mapping);
            m_mapping = nullptr;
            return false;
        }
        if (m_shm->magic != kAudioShmMagic || m_shm->version != kAudioShmVersion) {
            Close();
            return false;
        }
        return true;
    }

    void Close() {
        if (m_shm) {
            UnmapViewOfFile(m_shm);
            m_shm = nullptr;
        }
        if (m_mapping) {
            CloseHandle(m_mapping);
            m_mapping = nullptr;
        }
        m_primed = false;
    }

    HANDLE m_mapping = nullptr;
    const CoherenceAudioShm* m_shm = nullptr;
    uint64_t m_readCursor = 0;
    bool m_primed = false;
};

inline HRESULT BuildAudioMediaType(AM_MEDIA_TYPE** ppmt) {
    if (!ppmt) return E_POINTER;
    auto* mt = static_cast<AM_MEDIA_TYPE*>(CoTaskMemAlloc(sizeof(AM_MEDIA_TYPE)));
    if (!mt) return E_OUTOFMEMORY;
    std::memset(mt, 0, sizeof(AM_MEDIA_TYPE));

    auto* wfx = static_cast<WAVEFORMATEX*>(CoTaskMemAlloc(sizeof(WAVEFORMATEX)));
    if (!wfx) {
        CoTaskMemFree(mt);
        return E_OUTOFMEMORY;
    }
    std::memset(wfx, 0, sizeof(WAVEFORMATEX));
    wfx->wFormatTag = WAVE_FORMAT_PCM;
    wfx->nChannels = 1;
    wfx->nSamplesPerSec = kAudioSampleRate;
    wfx->wBitsPerSample = 16;
    wfx->nBlockAlign = 2;
    wfx->nAvgBytesPerSec = kAudioSampleRate * 2;
    wfx->cbSize = 0;

    mt->majortype = MEDIATYPE_Audio;
    mt->subtype = MEDIASUBTYPE_PCM;
    mt->bFixedSizeSamples = TRUE;
    mt->bTemporalCompression = FALSE;
    mt->lSampleSize = 2;
    mt->formattype = FORMAT_WaveFormatEx;
    mt->cbFormat = sizeof(WAVEFORMATEX);
    mt->pbFormat = reinterpret_cast<BYTE*>(wfx);
    *ppmt = mt;
    return S_OK;
}

inline bool IsValidAudioMediaType(const AM_MEDIA_TYPE* pmt) {
    if (!pmt || !pmt->pbFormat) return false;
    if (pmt->majortype != MEDIATYPE_Audio || pmt->subtype != MEDIASUBTYPE_PCM) return false;
    if (pmt->formattype != FORMAT_WaveFormatEx || pmt->cbFormat < sizeof(WAVEFORMATEX)) return false;
    const auto* wfx = reinterpret_cast<const WAVEFORMATEX*>(pmt->pbFormat);
    return wfx->wFormatTag == WAVE_FORMAT_PCM &&
           wfx->nChannels == 1 &&
           wfx->nSamplesPerSec == kAudioSampleRate &&
           wfx->wBitsPerSample == 16;
}

class AudioMediaTypeEnum final : public IEnumMediaTypes {
public:
    explicit AudioMediaTypeEnum(ULONG pos = 0) : m_pos(pos) { g_dllRefCount.fetch_add(1); }
    ~AudioMediaTypeEnum() { g_dllRefCount.fetch_sub(1); }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == IID_IUnknown || riid == IID_IEnumMediaTypes) {
            *ppv = static_cast<IEnumMediaTypes*>(this);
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

    HRESULT STDMETHODCALLTYPE Next(ULONG cMediaTypes, AM_MEDIA_TYPE** ppMediaTypes, ULONG* pcFetched) override {
        if (!ppMediaTypes) return E_POINTER;
        if (pcFetched) *pcFetched = 0;
        ULONG fetched = 0;
        if (m_pos == 0 && cMediaTypes > 0) {
            AM_MEDIA_TYPE* mt = nullptr;
            if (SUCCEEDED(BuildAudioMediaType(&mt)) && mt) {
                ppMediaTypes[0] = mt;
                ++fetched;
                ++m_pos;
            }
        }
        if (pcFetched) *pcFetched = fetched;
        return fetched == cMediaTypes ? S_OK : S_FALSE;
    }
    HRESULT STDMETHODCALLTYPE Skip(ULONG cMediaTypes) override {
        m_pos = std::min<ULONG>(1, m_pos + cMediaTypes);
        return m_pos < 1 ? S_OK : S_FALSE;
    }
    HRESULT STDMETHODCALLTYPE Reset() override {
        m_pos = 0;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE Clone(IEnumMediaTypes** ppEnum) override {
        if (!ppEnum) return E_POINTER;
        *ppEnum = new AudioMediaTypeEnum(m_pos);
        return S_OK;
    }

private:
    std::atomic<LONG> m_ref{1};
    ULONG m_pos = 0;
};

class CoherenceAudioPin;

class CoherenceAudioFilter final : public IBaseFilter, public IAMFilterMiscFlags {
public:
    CoherenceAudioFilter();
    ~CoherenceAudioFilter();

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override;
    ULONG STDMETHODCALLTYPE AddRef() override;
    ULONG STDMETHODCALLTYPE Release() override;

    HRESULT STDMETHODCALLTYPE GetClassID(CLSID* pClassID) override {
        if (!pClassID) return E_POINTER;
        *pClassID = CLSID_CoherenceAudio;
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE Stop() override;
    HRESULT STDMETHODCALLTYPE Pause() override;
    HRESULT STDMETHODCALLTYPE Run(REFERENCE_TIME) override;
    HRESULT STDMETHODCALLTYPE GetState(DWORD, FILTER_STATE* State) override {
        if (!State) return E_POINTER;
        *State = m_state.load();
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE SetSyncSource(IReferenceClock* pClock) override {
        std::lock_guard<std::mutex> guard(m_lock);
        if (m_clock) m_clock->Release();
        m_clock = pClock;
        if (m_clock) m_clock->AddRef();
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE GetSyncSource(IReferenceClock** pClock) override {
        if (!pClock) return E_POINTER;
        std::lock_guard<std::mutex> guard(m_lock);
        *pClock = m_clock;
        if (m_clock) m_clock->AddRef();
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE EnumPins(IEnumPins** ppEnum) override;
    HRESULT STDMETHODCALLTYPE FindPin(LPCWSTR Id, IPin** ppPin) override;
    HRESULT STDMETHODCALLTYPE QueryFilterInfo(FILTER_INFO* pInfo) override {
        if (!pInfo) return E_POINTER;
        std::lock_guard<std::mutex> guard(m_lock);
        wcscpy_s(pInfo->achName, m_name);
        pInfo->pGraph = m_graph;
        if (m_graph) m_graph->AddRef();
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE JoinFilterGraph(IFilterGraph* pGraph, LPCWSTR pName) override {
        std::lock_guard<std::mutex> guard(m_lock);
        m_graph = pGraph;
        if (pName && pName[0]) wcscpy_s(m_name, pName);
        else wcscpy_s(m_name, kAudioFilterName);
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE QueryVendorInfo(LPWSTR* pVendorInfo) override {
        if (!pVendorInfo) return E_POINTER;
        *pVendorInfo = nullptr;
        return E_NOTIMPL;
    }

    ULONG STDMETHODCALLTYPE GetMiscFlags() override { return AM_FILTER_MISC_FLAGS_IS_SOURCE; }
    FILTER_STATE CurrentState() const { return m_state.load(); }

private:
    std::atomic<LONG> m_ref{1};
    std::mutex m_lock;
    std::atomic<FILTER_STATE> m_state{State_Stopped};
    IFilterGraph* m_graph = nullptr;
    IReferenceClock* m_clock = nullptr;
    wchar_t m_name[128]{};
    CoherenceAudioPin* m_pin = nullptr;
};

class CoherenceAudioPin final : public IPin, public IAMStreamConfig, public IKsPropertySet {
public:
    explicit CoherenceAudioPin(CoherenceAudioFilter* filter) : m_filter(filter) {
        g_dllRefCount.fetch_add(1);
        BuildAudioMediaType(&m_preferredMt);
    }
    ~CoherenceAudioPin() {
        StopStreaming();
        Disconnect();
        DeleteMediaTypeAlloc(m_preferredMt);
        g_dllRefCount.fetch_sub(1);
    }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == IID_IUnknown || riid == IID_IPin) *ppv = static_cast<IPin*>(this);
        else if (riid == IID_IAMStreamConfig) *ppv = static_cast<IAMStreamConfig*>(this);
        else if (riid == IID_IKsPropertySet) *ppv = static_cast<IKsPropertySet*>(this);
        else { *ppv = nullptr; return E_NOINTERFACE; }
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return static_cast<ULONG>(m_ref.fetch_add(1) + 1); }
    ULONG STDMETHODCALLTYPE Release() override {
        const LONG r = m_ref.fetch_sub(1) - 1;
        if (r == 0) delete this;
        return static_cast<ULONG>(r);
    }

    HRESULT STDMETHODCALLTYPE Connect(IPin* pReceivePin, const AM_MEDIA_TYPE* pmt) override {
        if (!pReceivePin) return E_POINTER;
        std::lock_guard<std::mutex> guard(m_lock);
        if (m_connected) return VFW_E_ALREADY_CONNECTED;
        const AM_MEDIA_TYPE* candidate = pmt ? pmt : m_preferredMt;
        if (!IsValidAudioMediaType(candidate)) return VFW_E_TYPE_NOT_ACCEPTED;

        HRESULT hr = pReceivePin->ReceiveConnection(static_cast<IPin*>(this), candidate);
        if (FAILED(hr)) return hr;

        IMemInputPin* inputPin = nullptr;
        hr = pReceivePin->QueryInterface(IID_IMemInputPin, reinterpret_cast<void**>(&inputPin));
        if (FAILED(hr) || !inputPin) {
            pReceivePin->Disconnect();
            return VFW_E_NO_TRANSPORT;
        }

        IMemAllocator* allocator = nullptr;
        hr = inputPin->GetAllocator(&allocator);
        if (FAILED(hr) || !allocator) {
            hr = CoCreateInstance(CLSID_MemoryAllocator, nullptr, CLSCTX_INPROC_SERVER, IID_IMemAllocator, reinterpret_cast<void**>(&allocator));
        }
        if (FAILED(hr) || !allocator) {
            inputPin->Release();
            pReceivePin->Disconnect();
            return VFW_E_NO_ALLOCATOR;
        }

        ALLOCATOR_PROPERTIES req{};
        req.cBuffers = 4;
        req.cbBuffer = static_cast<LONG>(kAudioFrameSamples * sizeof(int16_t) * 2);
        req.cbAlign = 2;
        ALLOCATOR_PROPERTIES actual{};
        hr = allocator->SetProperties(&req, &actual);
        if (SUCCEEDED(hr)) hr = inputPin->NotifyAllocator(allocator, FALSE);
        if (FAILED(hr)) {
            allocator->Release();
            inputPin->Release();
            pReceivePin->Disconnect();
            return hr;
        }

        DeleteMediaTypeAlloc(m_connectedMt);
        m_connectedMt = CloneMediaTypeAlloc(candidate);
        m_connected = pReceivePin;
        m_connected->AddRef();
        m_inputPin = inputPin;
        m_allocator = allocator;
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE ReceiveConnection(IPin*, const AM_MEDIA_TYPE*) override { return E_UNEXPECTED; }

    HRESULT STDMETHODCALLTYPE Disconnect() override {
        std::lock_guard<std::mutex> guard(m_lock);
        if (m_allocator) { m_allocator->Decommit(); m_allocator->Release(); m_allocator = nullptr; }
        if (m_inputPin) { m_inputPin->Release(); m_inputPin = nullptr; }
        if (m_connected) { m_connected->Release(); m_connected = nullptr; }
        DeleteMediaTypeAlloc(m_connectedMt);
        m_connectedMt = nullptr;
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE ConnectedTo(IPin** pPin) override {
        if (!pPin) return E_POINTER;
        std::lock_guard<std::mutex> guard(m_lock);
        if (!m_connected) { *pPin = nullptr; return VFW_E_NOT_CONNECTED; }
        *pPin = m_connected;
        (*pPin)->AddRef();
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE ConnectionMediaType(AM_MEDIA_TYPE* pmt) override {
        if (!pmt) return E_POINTER;
        std::lock_guard<std::mutex> guard(m_lock);
        if (!m_connectedMt) { std::memset(pmt, 0, sizeof(AM_MEDIA_TYPE)); return VFW_E_NOT_CONNECTED; }
        return CopyMediaTypeTo(pmt, m_connectedMt);
    }

    HRESULT STDMETHODCALLTYPE QueryPinInfo(PIN_INFO* pInfo) override {
        if (!pInfo) return E_POINTER;
        pInfo->pFilter = static_cast<IBaseFilter*>(m_filter);
        if (pInfo->pFilter) pInfo->pFilter->AddRef();
        pInfo->dir = PINDIR_OUTPUT;
        wcscpy_s(pInfo->achName, kAudioPinName);
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE QueryDirection(PIN_DIRECTION* pPinDir) override {
        if (!pPinDir) return E_POINTER;
        *pPinDir = PINDIR_OUTPUT;
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE QueryId(LPWSTR* Id) override {
        if (!Id) return E_POINTER;
        const size_t bytes = (std::wcslen(kAudioPinName) + 1) * sizeof(wchar_t);
        *Id = static_cast<LPWSTR>(CoTaskMemAlloc(bytes));
        if (!*Id) return E_OUTOFMEMORY;
        std::memcpy(*Id, kAudioPinName, bytes);
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE QueryAccept(const AM_MEDIA_TYPE* pmt) override {
        return IsValidAudioMediaType(pmt) ? S_OK : S_FALSE;
    }

    HRESULT STDMETHODCALLTYPE EnumMediaTypes(IEnumMediaTypes** ppEnum) override {
        if (!ppEnum) return E_POINTER;
        *ppEnum = new AudioMediaTypeEnum(0);
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE QueryInternalConnections(IPin**, ULONG*) override { return E_NOTIMPL; }
    HRESULT STDMETHODCALLTYPE EndOfStream() override { return S_OK; }
    HRESULT STDMETHODCALLTYPE BeginFlush() override { return S_OK; }
    HRESULT STDMETHODCALLTYPE EndFlush() override { return S_OK; }
    HRESULT STDMETHODCALLTYPE NewSegment(REFERENCE_TIME, REFERENCE_TIME, double) override { return S_OK; }

    HRESULT STDMETHODCALLTYPE SetFormat(AM_MEDIA_TYPE* pmt) override {
        if (!IsValidAudioMediaType(pmt)) return VFW_E_INVALIDMEDIATYPE;
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE GetFormat(AM_MEDIA_TYPE** ppmt) override {
        if (!ppmt) return E_POINTER;
        return BuildAudioMediaType(ppmt);
    }

    HRESULT STDMETHODCALLTYPE GetNumberOfCapabilities(int* piCount, int* piSize) override {
        if (!piCount || !piSize) return E_POINTER;
        *piCount = 1;
        *piSize = sizeof(AUDIO_STREAM_CONFIG_CAPS);
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE GetStreamCaps(int iIndex, AM_MEDIA_TYPE** ppmt, BYTE* pSCC) override {
        if (iIndex < 0 || iIndex >= 1) return S_FALSE;
        if (!ppmt || !pSCC) return E_POINTER;
        HRESULT hr = BuildAudioMediaType(ppmt);
        if (FAILED(hr)) return hr;
        auto* scc = reinterpret_cast<AUDIO_STREAM_CONFIG_CAPS*>(pSCC);
        std::memset(scc, 0, sizeof(AUDIO_STREAM_CONFIG_CAPS));
        scc->guid = MEDIATYPE_Audio;
        scc->MinimumChannels = 1;
        scc->MaximumChannels = 1;
        scc->ChannelsGranularity = 1;
        scc->MinimumBitsPerSample = 16;
        scc->MaximumBitsPerSample = 16;
        scc->BitsPerSampleGranularity = 16;
        scc->MinimumSampleFrequency = kAudioSampleRate;
        scc->MaximumSampleFrequency = kAudioSampleRate;
        scc->SampleFrequencyGranularity = 1;
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE Set(REFGUID, DWORD, LPVOID, DWORD, LPVOID, DWORD) override {
        return E_PROP_SET_UNSUPPORTED;
    }

    HRESULT STDMETHODCALLTYPE Get(REFGUID guidPropSet, DWORD dwPropID, LPVOID, DWORD, LPVOID pPropData, DWORD cbPropData, DWORD* pcbReturned) override {
        if (guidPropSet != AMPROPSETID_Pin) return E_PROP_SET_UNSUPPORTED;
        if (dwPropID != AMPROPERTY_PIN_CATEGORY) return E_PROP_ID_UNSUPPORTED;
        if (pcbReturned) *pcbReturned = sizeof(GUID);
        if (!pPropData) return S_OK;
        if (cbPropData < sizeof(GUID)) return HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER);
        *reinterpret_cast<GUID*>(pPropData) = PIN_CATEGORY_CAPTURE;
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE QuerySupported(REFGUID guidPropSet, DWORD dwPropID, DWORD* pTypeSupport) override {
        if (guidPropSet != AMPROPSETID_Pin) return E_PROP_SET_UNSUPPORTED;
        if (dwPropID != AMPROPERTY_PIN_CATEGORY) return E_PROP_ID_UNSUPPORTED;
        if (pTypeSupport) *pTypeSupport = KSPROPERTY_SUPPORT_GET;
        return S_OK;
    }

    void StartStreaming() {
        if (m_streaming.exchange(true)) return;
        if (m_allocator) m_allocator->Commit();
        m_worker = std::thread([this]() { PushWorker(); });
    }

    void StopStreaming() {
        if (!m_streaming.exchange(false)) return;
        if (m_allocator) m_allocator->Decommit();
        if (m_worker.joinable()) m_worker.join();
    }

private:
    void PushWorker() {
        CoInitializeEx(nullptr, COINIT_MULTITHREADED);
        AudioShmReader reader;
        int16_t frame[kAudioFrameSamples]{};
        const auto interval = std::chrono::milliseconds(20);
        auto nextTick = std::chrono::steady_clock::now();
        uint64_t pktIdx = 0;

        while (m_streaming.load()) {
            if (m_filter && m_filter->CurrentState() == State_Running && m_allocator && m_inputPin) {
                IMediaSample* sample = nullptr;
                if (FAILED(m_allocator->GetBuffer(&sample, nullptr, nullptr, 0)) || !sample) {
                    std::this_thread::sleep_for(std::chrono::milliseconds(5));
                    continue;
                }
                BYTE* outPtr = nullptr;
                const LONG cap = sample->GetSize();
                const LONG bytes = static_cast<LONG>(kAudioFrameSamples * sizeof(int16_t));
                if (SUCCEEDED(sample->GetPointer(&outPtr)) && outPtr && cap >= bytes) {
                    reader.ReadFrame(frame, kAudioFrameSamples);
                    std::memcpy(outPtr, frame, bytes);
                    sample->SetActualDataLength(bytes);
                    REFERENCE_TIME tStart = static_cast<REFERENCE_TIME>(pktIdx) * 200000LL;
                    REFERENCE_TIME tEnd = tStart + 200000LL;
                    sample->SetTime(&tStart, &tEnd);
                    sample->SetSyncPoint(TRUE);
                    if (FAILED(m_inputPin->Receive(sample))) {
                        sample->Release();
                        break;
                    }
                }
                sample->Release();
                ++pktIdx;
            }
            nextTick += interval;
            const auto now = std::chrono::steady_clock::now();
            if (now < nextTick) std::this_thread::sleep_until(nextTick);
            else nextTick = now;
        }
        CoUninitialize();
    }

    std::atomic<LONG> m_ref{1};
    CoherenceAudioFilter* m_filter = nullptr;
    std::mutex m_lock;
    IPin* m_connected = nullptr;
    IMemInputPin* m_inputPin = nullptr;
    IMemAllocator* m_allocator = nullptr;
    AM_MEDIA_TYPE* m_preferredMt = nullptr;
    AM_MEDIA_TYPE* m_connectedMt = nullptr;
    std::atomic<bool> m_streaming{false};
    std::thread m_worker;
    DemandTracker m_demand;
};

CoherenceAudioFilter::CoherenceAudioFilter() {
    g_dllRefCount.fetch_add(1);
    wcscpy_s(m_name, kAudioFilterName);
    m_pin = new CoherenceAudioPin(this);
}

CoherenceAudioFilter::~CoherenceAudioFilter() {
    if (m_clock) { m_clock->Release(); m_clock = nullptr; }
    if (m_pin) { m_pin->Release(); m_pin = nullptr; }
    g_dllRefCount.fetch_sub(1);
}

HRESULT STDMETHODCALLTYPE CoherenceAudioFilter::QueryInterface(REFIID riid, void** ppv) {
    if (!ppv) return E_POINTER;
    if (riid == IID_IUnknown || riid == IID_IBaseFilter || riid == IID_IMediaFilter || riid == IID_IPersist) {
        *ppv = static_cast<IBaseFilter*>(this);
        AddRef();
        return S_OK;
    }
    if (riid == IID_IAMFilterMiscFlags) {
        *ppv = static_cast<IAMFilterMiscFlags*>(this);
        AddRef();
        return S_OK;
    }
    *ppv = nullptr;
    return E_NOINTERFACE;
}

ULONG STDMETHODCALLTYPE CoherenceAudioFilter::AddRef() { return static_cast<ULONG>(m_ref.fetch_add(1) + 1); }
ULONG STDMETHODCALLTYPE CoherenceAudioFilter::Release() {
    const LONG r = m_ref.fetch_sub(1) - 1;
    if (r == 0) delete this;
    return static_cast<ULONG>(r);
}

HRESULT STDMETHODCALLTYPE CoherenceAudioFilter::Stop() {
    m_state.store(State_Stopped);
    if (m_pin) m_pin->StopStreaming();
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceAudioFilter::Pause() {
    m_state.store(State_Paused);
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceAudioFilter::Run(REFERENCE_TIME) {
    m_state.store(State_Running);
    if (m_pin) m_pin->StartStreaming();
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceAudioFilter::EnumPins(IEnumPins** ppEnum) {
    if (!ppEnum) return E_POINTER;
    *ppEnum = new EnumPinsImpl(static_cast<IPin*>(m_pin), 0);
    return S_OK;
}

HRESULT STDMETHODCALLTYPE CoherenceAudioFilter::FindPin(LPCWSTR Id, IPin** ppPin) {
    if (!ppPin) return E_POINTER;
    if (Id && std::wcscmp(Id, kAudioPinName) == 0 && m_pin) {
        *ppPin = static_cast<IPin*>(m_pin);
        (*ppPin)->AddRef();
        return S_OK;
    }
    *ppPin = nullptr;
    return VFW_E_NOT_FOUND;
}

// ---------------- Class Factory & Registry ----------------

class ClassFactoryImpl final : public IClassFactory {
public:
    explicit ClassFactoryImpl(bool isAudio) : m_isAudio(isAudio) { g_dllRefCount.fetch_add(1); }
    ~ClassFactoryImpl() { g_dllRefCount.fetch_sub(1); }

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
        if (m_isAudio) {
            auto* filter = new CoherenceAudioFilter();
            const HRESULT hr = filter->QueryInterface(riid, ppv);
            filter->Release();
            return hr;
        }
        auto* filter = new CoherenceVcamFilter();
        const HRESULT hr = filter->QueryInterface(riid, ppv);
        filter->Release();
        return hr;
    }
    HRESULT STDMETHODCALLTYPE LockServer(BOOL fLock) override {
        if (fLock) g_dllRefCount.fetch_add(1);
        else g_dllRefCount.fetch_sub(1);
        return S_OK;
    }

private:
    std::atomic<LONG> m_ref{1};
    bool m_isAudio = false;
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
        g_hModule = hinstDLL;
        DisableThreadLibraryCalls(hinstDLL);
    }
    return TRUE;
}

extern "C" HRESULT STDAPICALLTYPE DllCanUnloadNow() {
    return g_dllRefCount.load() == 0 ? S_OK : S_FALSE;
}

extern "C" HRESULT STDAPICALLTYPE DllGetClassObject(REFCLSID rclsid, REFIID riid, LPVOID* ppv) {
    if (!ppv) return E_POINTER;
    if (rclsid != CLSID_CoherenceVcam && rclsid != CLSID_CoherenceAudio) {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    auto* factory = new ClassFactoryImpl(rclsid == CLSID_CoherenceAudio);
    const HRESULT hr = factory->QueryInterface(riid, ppv);
    factory->Release();
    return hr;
}

extern "C" HRESULT STDAPICALLTYPE DllRegisterServer() {
    wchar_t dllPath[MAX_PATH]{};
    if (GetModuleFileNameW(g_hModule, dllPath, MAX_PATH) == 0) {
        return HRESULT_FROM_WIN32(GetLastError());
    }

    auto writeInproc = [&](const GUID& clsid, const wchar_t* friendlyName) -> HRESULT {
        wchar_t clsidStr[64]{};
        if (StringFromGUID2(clsid, clsidStr, 64) == 0) return E_FAIL;
        wchar_t keyPath[256]{};
        swprintf_s(keyPath, L"Software\\Classes\\CLSID\\%s", clsidStr);
        HRESULT hr = WriteRegStr(HKEY_LOCAL_MACHINE, keyPath, nullptr, friendlyName);
        if (FAILED(hr)) return hr;
        wchar_t inprocPath[256]{};
        swprintf_s(inprocPath, L"Software\\Classes\\CLSID\\%s\\InprocServer32", clsidStr);
        hr = WriteRegStr(HKEY_LOCAL_MACHINE, inprocPath, nullptr, dllPath);
        if (FAILED(hr)) return hr;
        return WriteRegStr(HKEY_LOCAL_MACHINE, inprocPath, L"ThreadingModel", L"Both");
    };

    HRESULT hr = writeInproc(CLSID_CoherenceVcam, kFilterName);
    if (FAILED(hr)) return hr;
    hr = writeInproc(CLSID_CoherenceAudio, kAudioFilterName);
    if (FAILED(hr)) return hr;

    const HRESULT coHr = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
    IFilterMapper2* mapper = nullptr;
    hr = CoCreateInstance(CLSID_FilterMapper2, nullptr, CLSCTX_INPROC_SERVER, IID_IFilterMapper2, reinterpret_cast<void**>(&mapper));
    if (SUCCEEDED(hr) && mapper) {
        const REGPINTYPES pinTypes[] = {
            {&MEDIATYPE_Video, &CLSID_CoherenceSubtypeNV12},
            {&MEDIATYPE_Video, &MEDIASUBTYPE_YUY2},
            {&MEDIATYPE_Video, &MEDIASUBTYPE_RGB32},
        };
        REGFILTERPINS2 pinReg{};
        pinReg.dwFlags = REG_PINFLAG_B_OUTPUT;
        pinReg.cInstances = 1;
        pinReg.nMediaTypes = 3;
        pinReg.lpMediaType = pinTypes;
        pinReg.clsPinCategory = &PIN_CATEGORY_CAPTURE;

        REGFILTER2 rf2{};
        rf2.dwVersion = 2;
        rf2.dwMerit = MERIT_DO_NOT_USE;
        rf2.cPins2 = 1;
        rf2.rgPins2 = &pinReg;

        hr = mapper->RegisterFilter(
            CLSID_CoherenceVcam,
            kFilterName,
            nullptr,
            &CLSID_VideoInputDeviceCategory,
            kFilterName,
            &rf2
        );

        const REGPINTYPES audioPinTypes[] = {
            {&MEDIATYPE_Audio, &MEDIASUBTYPE_PCM},
        };
        REGFILTERPINS2 audioPinReg{};
        audioPinReg.dwFlags = REG_PINFLAG_B_OUTPUT;
        audioPinReg.cInstances = 1;
        audioPinReg.nMediaTypes = 1;
        audioPinReg.lpMediaType = audioPinTypes;
        audioPinReg.clsPinCategory = &PIN_CATEGORY_CAPTURE;

        REGFILTER2 audioRf2{};
        audioRf2.dwVersion = 2;
        audioRf2.dwMerit = MERIT_DO_NOT_USE;
        audioRf2.cPins2 = 1;
        audioRf2.rgPins2 = &audioPinReg;

        const HRESULT hrAudio = mapper->RegisterFilter(
            CLSID_CoherenceAudio,
            kAudioFilterName,
            nullptr,
            &CLSID_AudioInputDeviceCategory,
            kAudioFilterName,
            &audioRf2
        );
        if (SUCCEEDED(hr) && FAILED(hrAudio)) {
            hr = hrAudio;
        }
        mapper->Release();
    }
    if (SUCCEEDED(coHr)) {
        CoUninitialize();
    }
    return hr;
}

extern "C" HRESULT STDAPICALLTYPE DllUnregisterServer() {
    const HRESULT coHr = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
    IFilterMapper2* mapper = nullptr;
    HRESULT hr = CoCreateInstance(CLSID_FilterMapper2, nullptr, CLSCTX_INPROC_SERVER, IID_IFilterMapper2, reinterpret_cast<void**>(&mapper));
    if (SUCCEEDED(hr) && mapper) {
        mapper->UnregisterFilter(&CLSID_VideoInputDeviceCategory, kFilterName, CLSID_CoherenceVcam);
        mapper->UnregisterFilter(&CLSID_AudioInputDeviceCategory, kAudioFilterName, CLSID_CoherenceAudio);
        mapper->Release();
    }
    if (SUCCEEDED(coHr)) {
        CoUninitialize();
    }

    for (const GUID& clsid : {CLSID_CoherenceVcam, CLSID_CoherenceAudio}) {
        wchar_t clsidStr[64]{};
        if (StringFromGUID2(clsid, clsidStr, 64) > 0) {
            wchar_t keyPath[256]{};
            swprintf_s(keyPath, L"Software\\Classes\\CLSID\\%s", clsidStr);
            RegDeleteTreeW(HKEY_LOCAL_MACHINE, keyPath);
        }
    }
    return S_OK;
}
