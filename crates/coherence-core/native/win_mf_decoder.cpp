#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif

#include <windows.h>
#include <codecapi.h>
#include <d3d11.h>
#include <dxgi.h>
#include <mfapi.h>
#include <mferror.h>
#include <mfidl.h>
#include <mfobjects.h>
#include <mftransform.h>
#include <oleauto.h>
#include <wmcodecdsp.h>

#include <algorithm>
#include <cstdint>
#include <cstring>
#include <vector>

namespace {

inline bool IsSubType(const GUID& a, const GUID& b) {
    return IsEqualGUID(a, b) != 0;
}

inline void SafeRelease(IUnknown* p) {
    if (p) p->Release();
}

} // namespace

struct CoherenceMfDecoder {
    bool com_inited = false;
    bool mf_started = false;
    bool is_hardware = false;

    ID3D11Device* d3d_dev = nullptr;
    ID3D11DeviceContext* d3d_ctx = nullptr;
    ID3D11Texture2D* staging_tex = nullptr;
    UINT staging_w = 0;
    UINT staging_h = 0;
    DXGI_FORMAT staging_fmt = DXGI_FORMAT_UNKNOWN;

    IMFDXGIDeviceManager* dxgi_mgr = nullptr;
    IMFTransform* mft = nullptr;
    IMFSample* out_sample = nullptr;
    IMFMediaBuffer* out_cpu_buf = nullptr;
    bool mft_provides_samples = false;

    GUID out_subtype = GUID_NULL;
    uint32_t coded_w = 0;
    uint32_t coded_h = 0;
    uint32_t disp_w = 0;
    uint32_t disp_h = 0;
    uint32_t default_stride = 0;
};

static bool NegotiateOutputType(CoherenceMfDecoder* dec) {
    const GUID preferred[] = { MFVideoFormat_NV12, MFVideoFormat_IYUV };

    for (const GUID& want : preferred) {
        for (DWORD idx = 0; ; ++idx) {
            IMFMediaType* mt = nullptr;
            const HRESULT hr = dec->mft->GetOutputAvailableType(0, idx, &mt);
            if (FAILED(hr) || !mt) break;

            GUID sub = GUID_NULL;
            mt->GetGUID(MF_MT_SUBTYPE, &sub);
            if (IsSubType(sub, want)) {
                if (SUCCEEDED(dec->mft->SetOutputType(0, mt, 0))) {
                    dec->out_subtype = sub;
                    UINT32 w = 0, h = 0;
                    if (SUCCEEDED(MFGetAttributeSize(mt, MF_MT_FRAME_SIZE, &w, &h)) && w > 0 && h > 0) {
                        dec->coded_w = w;
                        dec->coded_h = h;
                    }
                    MFVideoArea area{};
                    UINT32 areaSize = 0;
                    if (SUCCEEDED(mt->GetBlob(MF_MT_MINIMUM_DISPLAY_APERTURE, reinterpret_cast<UINT8*>(&area), sizeof(area), &areaSize))
                        && areaSize == sizeof(area) && area.Area.cx > 0 && area.Area.cy > 0) {
                        dec->disp_w = static_cast<uint32_t>(area.Area.cx);
                        dec->disp_h = static_cast<uint32_t>(area.Area.cy);
                    } else {
                        dec->disp_w = dec->coded_w;
                        dec->disp_h = dec->coded_h;
                    }
                    UINT32 strideAttr = 0;
                    if (SUCCEEDED(mt->GetUINT32(MF_MT_DEFAULT_STRIDE, &strideAttr)) && strideAttr > 0) {
                        dec->default_stride = strideAttr;
                    } else {
                        dec->default_stride = dec->coded_w;
                    }
                    mt->Release();

                    // Refresh output stream sample buffer requirements.
                    MFT_OUTPUT_STREAM_INFO osi{};
                    if (SUCCEEDED(dec->mft->GetOutputStreamInfo(0, &osi))) {
                        dec->mft_provides_samples = ((osi.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES)) != 0);
                        if (!dec->mft_provides_samples) {
                            SafeRelease(dec->out_cpu_buf);
                            dec->out_cpu_buf = nullptr;
                            SafeRelease(dec->out_sample);
                            dec->out_sample = nullptr;

                            const DWORD bufBytes = std::max<DWORD>(osi.cbSize, dec->coded_w * dec->coded_h * 2);
                            if (SUCCEEDED(MFCreateSample(&dec->out_sample)) &&
                                SUCCEEDED(MFCreateMemoryBuffer(bufBytes, &dec->out_cpu_buf))) {
                                dec->out_sample->AddBuffer(dec->out_cpu_buf);
                            }
                        }
                    }
                    return true;
                }
            }
            mt->Release();
        }
    }
    return false;
}

static void RefreshCurrentOutputDimensions(CoherenceMfDecoder* dec) {
    IMFMediaType* cur = nullptr;
    if (FAILED(dec->mft->GetOutputCurrentType(0, &cur)) || !cur) return;

    GUID sub = GUID_NULL;
    if (SUCCEEDED(cur->GetGUID(MF_MT_SUBTYPE, &sub))) {
        dec->out_subtype = sub;
    }
    UINT32 w = 0, h = 0;
    if (SUCCEEDED(MFGetAttributeSize(cur, MF_MT_FRAME_SIZE, &w, &h)) && w > 0 && h > 0) {
        dec->coded_w = w;
        dec->coded_h = h;
    }
    MFVideoArea area{};
    UINT32 areaSize = 0;
    if (SUCCEEDED(cur->GetBlob(MF_MT_MINIMUM_DISPLAY_APERTURE, reinterpret_cast<UINT8*>(&area), sizeof(area), &areaSize))
        && areaSize == sizeof(area) && area.Area.cx > 0 && area.Area.cy > 0) {
        dec->disp_w = static_cast<uint32_t>(area.Area.cx);
        dec->disp_h = static_cast<uint32_t>(area.Area.cy);
    } else {
        dec->disp_w = dec->coded_w;
        dec->disp_h = dec->coded_h;
    }
    UINT32 strideAttr = 0;
    if (SUCCEEDED(cur->GetUINT32(MF_MT_DEFAULT_STRIDE, &strideAttr)) && strideAttr > 0) {
        dec->default_stride = strideAttr;
    } else {
        dec->default_stride = dec->coded_w;
    }
    cur->Release();
}

static bool CopySurfaceToI420(
    const uint8_t* src,
    size_t src_bytes,
    LONG pitch,
    uint32_t coded_h,
    uint32_t w,
    uint32_t h,
    const GUID& subtype,
    uint8_t* out_i420,
    size_t out_capacity,
    size_t* out_bytes
) {
    w &= ~1U;
    h &= ~1U;
    if (!src || !out_i420 || !out_bytes) return false;
    if (w < 16 || h < 16 || coded_h < h) return false;
    const size_t y_size = static_cast<size_t>(w) * h;
    const size_t uv_size = y_size / 4;
    const size_t total = y_size + uv_size * 2;
    if (out_capacity < total) return false;

    if (pitch == 0) return false;
    const size_t stride = pitch < 0 ? static_cast<size_t>(-static_cast<int64_t>(pitch)) : static_cast<size_t>(pitch);
    if (stride < w) return false;

    const uint32_t cw = w / 2;
    const uint32_t ch = h / 2;
    if (coded_h > SIZE_MAX / stride) return false;
    const size_t uv_offset = static_cast<size_t>(coded_h) * stride;

    if (IsSubType(subtype, MFVideoFormat_NV12)) {
        const size_t last_uv_row = ch > 0 ? static_cast<size_t>(ch - 1) : 0;
        if (last_uv_row > SIZE_MAX / stride) return false;
        const size_t uv_tail = last_uv_row * stride;
        if (uv_offset > SIZE_MAX - uv_tail) return false;
        const size_t min_base = uv_offset + uv_tail;
        if (min_base > SIZE_MAX - w || src_bytes < min_base + w) return false;
    } else if (IsSubType(subtype, MFVideoFormat_IYUV)) {
        const size_t uv_stride = stride / 2;
        if (uv_stride < cw) return false;
        const size_t coded_uv_rows = static_cast<size_t>(coded_h) / 2;
        if (coded_uv_rows > SIZE_MAX / uv_stride) return false;
        const size_t v_plane_delta = coded_uv_rows * uv_stride;
        const size_t last_uv_row = ch > 0 ? static_cast<size_t>(ch - 1) : 0;
        if (last_uv_row > SIZE_MAX / uv_stride) return false;
        const size_t v_tail = last_uv_row * uv_stride;
        if (uv_offset > SIZE_MAX - v_plane_delta) return false;
        const size_t v_start = uv_offset + v_plane_delta;
        if (v_start > SIZE_MAX - v_tail) return false;
        const size_t min_base = v_start + v_tail;
        if (min_base > SIZE_MAX - cw || src_bytes < min_base + cw) return false;
    } else {
        return false;
    }

    uint8_t* dstY = out_i420;
    uint8_t* dstU = dstY + y_size;
    uint8_t* dstV = dstU + uv_size;

    for (uint32_t y = 0; y < h; ++y) {
        std::memcpy(dstY + static_cast<size_t>(y) * w, src + static_cast<size_t>(y) * stride, w);
    }

    const uint8_t* srcUV = src + uv_offset;

    if (IsSubType(subtype, MFVideoFormat_NV12)) {
        for (uint32_t y = 0; y < ch; ++y) {
            const uint8_t* row = srcUV + static_cast<size_t>(y) * stride;
            uint8_t* du = dstU + static_cast<size_t>(y) * cw;
            uint8_t* dv = dstV + static_cast<size_t>(y) * cw;
            for (uint32_t x = 0; x < cw; ++x) {
                du[x] = row[x * 2];
                dv[x] = row[x * 2 + 1];
            }
        }
        *out_bytes = total;
        return true;
    }

    if (IsSubType(subtype, MFVideoFormat_IYUV)) {
        const size_t uv_stride = stride / 2;
        const uint8_t* srcU = src + uv_offset;
        const uint8_t* srcV = srcU + (static_cast<size_t>(coded_h) / 2) * uv_stride;
        for (uint32_t y = 0; y < ch; ++y) {
            std::memcpy(dstU + static_cast<size_t>(y) * cw, srcU + static_cast<size_t>(y) * uv_stride, cw);
            std::memcpy(dstV + static_cast<size_t>(y) * cw, srcV + static_cast<size_t>(y) * uv_stride, cw);
        }
        *out_bytes = total;
        return true;
    }

    return false;
}

static bool ExtractSampleToI420(
    CoherenceMfDecoder* dec,
    IMFSample* sample,
    uint8_t* out_i420,
    size_t out_capacity,
    uint32_t* out_w,
    uint32_t* out_h,
    size_t* out_bytes
) {
    IMFMediaBuffer* buf = nullptr;
    if (FAILED(sample->GetBufferByIndex(0, &buf)) || !buf) {
        return false;
    }

    bool ok = false;
    const uint32_t w = dec->disp_w > 0 ? dec->disp_w : dec->coded_w;
    const uint32_t h = dec->disp_h > 0 ? dec->disp_h : dec->coded_h;
    const uint32_t ch = dec->coded_h > 0 ? dec->coded_h : h;

    // 1. Check DXGI D3D11 GPU surface first (zero-CPU-copy until staging texture map).
    IMFDXGIBuffer* dxgiBuf = nullptr;
    if (dec->d3d_dev && dec->d3d_ctx && SUCCEEDED(buf->QueryInterface(IID_PPV_ARGS(&dxgiBuf))) && dxgiBuf) {
        ID3D11Texture2D* tex = nullptr;
        UINT subres = 0;
        if (SUCCEEDED(dxgiBuf->GetResource(IID_PPV_ARGS(&tex))) && tex) {
            dxgiBuf->GetSubresourceIndex(&subres);
            D3D11_TEXTURE2D_DESC desc{};
            tex->GetDesc(&desc);

            if (!dec->staging_tex || dec->staging_w != desc.Width || dec->staging_h != desc.Height || dec->staging_fmt != desc.Format) {
                SafeRelease(dec->staging_tex);
                dec->staging_tex = nullptr;
                D3D11_TEXTURE2D_DESC sdesc = desc;
                sdesc.ArraySize = 1;
                sdesc.MipLevels = 1;
                sdesc.BindFlags = 0;
                sdesc.MiscFlags = 0;
                sdesc.Usage = D3D11_USAGE_STAGING;
                sdesc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
                if (SUCCEEDED(dec->d3d_dev->CreateTexture2D(&sdesc, nullptr, &dec->staging_tex))) {
                    dec->staging_w = desc.Width;
                    dec->staging_h = desc.Height;
                    dec->staging_fmt = desc.Format;
                }
            }

            if (dec->staging_tex) {
                dec->d3d_ctx->CopySubresourceRegion(dec->staging_tex, 0, 0, 0, 0, tex, subres, nullptr);
                D3D11_MAPPED_SUBRESOURCE mapped{};
                if (SUCCEEDED(dec->d3d_ctx->Map(dec->staging_tex, 0, D3D11_MAP_READ, 0, &mapped))) {
                    const size_t mapped_bytes =
                        static_cast<size_t>(mapped.RowPitch) *
                        (static_cast<size_t>(desc.Height) + static_cast<size_t>(desc.Height) / 2);
                    ok = CopySurfaceToI420(
                        static_cast<const uint8_t*>(mapped.pData),
                        mapped_bytes,
                        static_cast<LONG>(mapped.RowPitch),
                        desc.Height,
                        std::min(w, desc.Width),
                        std::min(h, desc.Height),
                        dec->out_subtype,
                        out_i420,
                        out_capacity,
                        out_bytes
                    );
                    dec->d3d_ctx->Unmap(dec->staging_tex, 0);
                    if (ok) {
                        *out_w = std::min(w, desc.Width) & ~1U;
                        *out_h = std::min(h, desc.Height) & ~1U;
                    }
                }
            }
            tex->Release();
        }
        dxgiBuf->Release();
        buf->Release();
        return ok;
    }

    // 2. Fallback to IMF2DBuffer if exposed.
    IMF2DBuffer* buf2d = nullptr;
    if (SUCCEEDED(buf->QueryInterface(IID_PPV_ARGS(&buf2d))) && buf2d) {
        BYTE* scan0 = nullptr;
        LONG pitch = 0;
        if (SUCCEEDED(buf2d->Lock2D(&scan0, &pitch)) && scan0) {
            const size_t stride2d = pitch < 0 ? static_cast<size_t>(-static_cast<int64_t>(pitch)) : static_cast<size_t>(pitch);
            const size_t surface_bytes = stride2d * (static_cast<size_t>(ch) + static_cast<size_t>(ch) / 2);
            ok = CopySurfaceToI420(scan0, surface_bytes, pitch, ch, w, h, dec->out_subtype, out_i420, out_capacity, out_bytes);
            buf2d->Unlock2D();
            if (ok) {
                *out_w = w & ~1U;
                *out_h = h & ~1U;
            }
        }
        buf2d->Release();
        buf->Release();
        return ok;
    }

    // 3. Fallback to linear IMFMediaBuffer: enforce exact curLen across both Y and UV planes.
    BYTE* ptr = nullptr;
    DWORD curLen = 0;
    if (SUCCEEDED(buf->Lock(&ptr, nullptr, &curLen)) && ptr) {
        const LONG stride = static_cast<LONG>(dec->default_stride > 0 ? dec->default_stride : w);
        ok = CopySurfaceToI420(ptr, static_cast<size_t>(curLen), stride, ch, w, h, dec->out_subtype, out_i420, out_capacity, out_bytes);
        if (ok) {
            *out_w = w & ~1U;
            *out_h = h & ~1U;
        }
        buf->Unlock();
    }
    buf->Release();
    return ok;
}

static bool MatchCodecSubType(const GUID& sub, int codec_id) {
    return codec_id == 1 ? IsSubType(sub, MFVideoFormat_HEVC) : IsSubType(sub, MFVideoFormat_H264);
}

extern "C" CoherenceMfDecoder* coherence_mf_dec_create(int prefer_hardware, int codec_id, int* out_is_hardware) {
    if (out_is_hardware) *out_is_hardware = 0;
    auto* dec = new CoherenceMfDecoder();

    const HRESULT coHr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    if (SUCCEEDED(coHr)) {
        dec->com_inited = true;
    }
    if (FAILED(MFStartup(MF_VERSION))) {
        delete dec;
        return nullptr;
    }
    dec->mf_started = true;

    if (prefer_hardware) {
        D3D_FEATURE_LEVEL levels[] = { D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_0 };
        const UINT flags = D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT;
        if (SUCCEEDED(D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, flags, levels, 3, D3D11_SDK_VERSION, &dec->d3d_dev, nullptr, &dec->d3d_ctx))) {
            ID3D10Multithread* mt = nullptr;
            if (SUCCEEDED(dec->d3d_dev->QueryInterface(IID_PPV_ARGS(&mt))) && mt) {
                mt->SetMultithreadProtected(TRUE);
                mt->Release();
            }
            UINT resetToken = 0;
            if (SUCCEEDED(MFCreateDXGIDeviceManager(&resetToken, &dec->dxgi_mgr)) && dec->dxgi_mgr) {
                if (FAILED(dec->dxgi_mgr->ResetDevice(dec->d3d_dev, resetToken))) {
                    SafeRelease(dec->dxgi_mgr);
                    dec->dxgi_mgr = nullptr;
                }
            }
        }
    }

    if (prefer_hardware && dec->dxgi_mgr) {
        MFT_REGISTER_TYPE_INFO inType{
            MFMediaType_Video,
            codec_id == 1 ? MFVideoFormat_HEVC : MFVideoFormat_H264
        };
        IMFActivate** activates = nullptr;
        UINT32 count = 0;
        if (SUCCEEDED(MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, &inType, nullptr, &activates, &count))) {
            for (UINT32 i = 0; i < count; ++i) {
                if (!dec->mft && activates[i]) {
                    IMFTransform* cand = nullptr;
                    if (SUCCEEDED(activates[i]->ActivateObject(IID_PPV_ARGS(&cand))) && cand) {
                        if (SUCCEEDED(cand->ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, reinterpret_cast<ULONG_PTR>(dec->dxgi_mgr)))) {
                            dec->mft = cand;
                            dec->is_hardware = true;
                        } else {
                            cand->Release();
                        }
                    }
                }
                if (activates[i]) activates[i]->Release();
            }
            CoTaskMemFree(activates);
        }
    }

    if (!dec->mft && codec_id == 1) {
        MFT_REGISTER_TYPE_INFO inType{ MFMediaType_Video, MFVideoFormat_HEVC };
        IMFActivate** activates = nullptr;
        UINT32 count = 0;
        if (SUCCEEDED(MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER, &inType, nullptr, &activates, &count))) {
            for (UINT32 i = 0; i < count; ++i) {
                if (!dec->mft && activates[i]) {
                    IMFTransform* cand = nullptr;
                    if (SUCCEEDED(activates[i]->ActivateObject(IID_PPV_ARGS(&cand))) && cand) {
                        dec->mft = cand;
                    }
                }
                if (activates[i]) activates[i]->Release();
            }
            CoTaskMemFree(activates);
        }
    }

    if (!dec->mft && codec_id == 0) {
        if (FAILED(CoCreateInstance(CLSID_CMSH264DecoderMFT, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&dec->mft))) || !dec->mft) {
            SafeRelease(dec->dxgi_mgr);
            SafeRelease(dec->d3d_ctx);
            SafeRelease(dec->d3d_dev);
            if (dec->mf_started) MFShutdown();
            if (dec->com_inited) CoUninitialize();
            delete dec;
            return nullptr;
        }
        if (prefer_hardware && dec->dxgi_mgr) {
            IMFAttributes* attrs = nullptr;
            UINT32 d3dAware = 0;
            if (SUCCEEDED(dec->mft->GetAttributes(&attrs)) && attrs) {
                attrs->GetUINT32(MF_SA_D3D11_AWARE, &d3dAware);
                attrs->Release();
            }
            if (d3dAware) {
                if (SUCCEEDED(dec->mft->ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, reinterpret_cast<ULONG_PTR>(dec->dxgi_mgr)))) {
                    dec->is_hardware = true;
                }
            }
        }
    }

    if (!dec->mft) {
        SafeRelease(dec->dxgi_mgr);
        SafeRelease(dec->d3d_ctx);
        SafeRelease(dec->d3d_dev);
        if (dec->mf_started) MFShutdown();
        if (dec->com_inited) CoUninitialize();
        delete dec;
        return nullptr;
    }

    IMFAttributes* mftAttrs = nullptr;
    if (SUCCEEDED(dec->mft->GetAttributes(&mftAttrs)) && mftAttrs) {
        mftAttrs->SetUINT32(CODECAPI_AVLowLatencyMode, TRUE);
        mftAttrs->Release();
    }

    ICodecAPI* codecApi = nullptr;
    if (SUCCEEDED(dec->mft->QueryInterface(IID_PPV_ARGS(&codecApi))) && codecApi) {
        VARIANT v;
        VariantInit(&v);
        v.vt = VT_UI4;
        v.ulVal = 1;
        codecApi->SetValue(&CODECAPI_AVLowLatencyMode, &v);
        codecApi->Release();
    }

    IMFMediaType* inMt = nullptr;
    if (FAILED(MFCreateMediaType(&inMt)) || !inMt) {
        SafeRelease(dec->mft);
        SafeRelease(dec->dxgi_mgr);
        SafeRelease(dec->d3d_ctx);
        SafeRelease(dec->d3d_dev);
        if (dec->mf_started) MFShutdown();
        if (dec->com_inited) CoUninitialize();
        delete dec;
        return nullptr;
    }
    inMt->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
    inMt->SetGUID(MF_MT_SUBTYPE, codec_id == 1 ? MFVideoFormat_HEVC : MFVideoFormat_H264);
    inMt->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive);
    MFSetAttributeSize(inMt, MF_MT_FRAME_SIZE, 1280, 720);
    const HRESULT hrIn = dec->mft->SetInputType(0, inMt, 0);
    inMt->Release();

    if (FAILED(hrIn) || !NegotiateOutputType(dec)) {
        SafeRelease(dec->mft);
        SafeRelease(dec->dxgi_mgr);
        SafeRelease(dec->d3d_ctx);
        SafeRelease(dec->d3d_dev);
        if (dec->mf_started) MFShutdown();
        if (dec->com_inited) CoUninitialize();
        delete dec;
        return nullptr;
    }

    dec->mft->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
    dec->mft->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

    if (out_is_hardware) *out_is_hardware = dec->is_hardware ? 1 : 0;
    return dec;
}

extern "C" int coherence_mf_dec_decode(
    CoherenceMfDecoder* dec,
    const uint8_t* annex_b,
    size_t len,
    uint64_t timestamp_us,
    uint8_t* out_i420,
    size_t out_capacity,
    uint32_t* out_w,
    uint32_t* out_h,
    size_t* out_bytes
) {
    if (!dec || !dec->mft || !annex_b || len == 0 || !out_i420 || !out_w || !out_h || !out_bytes) {
        return -1;
    }

    IMFSample* inSample = nullptr;
    IMFMediaBuffer* inBuf = nullptr;
    if (FAILED(MFCreateSample(&inSample)) || !inSample) return -1;
    if (FAILED(MFCreateMemoryBuffer(static_cast<DWORD>(len), &inBuf)) || !inBuf) {
        inSample->Release();
        return -1;
    }

    BYTE* dst = nullptr;
    if (SUCCEEDED(inBuf->Lock(&dst, nullptr, nullptr)) && dst) {
        std::memcpy(dst, annex_b, len);
        inBuf->Unlock();
        inBuf->SetCurrentLength(static_cast<DWORD>(len));
    } else {
        inBuf->Release();
        inSample->Release();
        return -1;
    }
    inSample->AddBuffer(inBuf);
    inBuf->Release();
    inSample->SetSampleTime(static_cast<LONGLONG>(timestamp_us) * 10LL);

    HRESULT hrIn = dec->mft->ProcessInput(0, inSample, 0);
    if (hrIn == MF_E_NOTACCEPTING) {
        // Drain one cycle if MFT output queue was full, then retry ProcessInput.
        MFT_OUTPUT_DATA_BUFFER drain{};
        drain.pSample = dec->mft_provides_samples ? nullptr : dec->out_sample;
        DWORD status = 0;
        if (SUCCEEDED(dec->mft->ProcessOutput(0, 1, &drain, &status))) {
            if (dec->mft_provides_samples && drain.pSample) drain.pSample->Release();
            SafeRelease(drain.pEvents);
        }
        hrIn = dec->mft->ProcessInput(0, inSample, 0);
    }
    inSample->Release();
    if (FAILED(hrIn)) {
        return -1;
    }

    int gotFrame = 0;
    for (int iter = 0; iter < 4; ++iter) {
        MFT_OUTPUT_DATA_BUFFER outData{};
        outData.pSample = dec->mft_provides_samples ? nullptr : dec->out_sample;
        DWORD status = 0;
        const HRESULT hrOut = dec->mft->ProcessOutput(0, 1, &outData, &status);
        SafeRelease(outData.pEvents);

        if (hrOut == MF_E_TRANSFORM_STREAM_CHANGE) {
            if (dec->mft_provides_samples && outData.pSample) outData.pSample->Release();
            if (!NegotiateOutputType(dec)) {
                return -1;
            }
            continue;
        }
        if (hrOut == MF_E_TRANSFORM_NEED_MORE_INPUT) {
            if (dec->mft_provides_samples && outData.pSample) outData.pSample->Release();
            break;
        }
        if (FAILED(hrOut)) {
            if (dec->mft_provides_samples && outData.pSample) outData.pSample->Release();
            return gotFrame > 0 ? 1 : -1;
        }

        IMFSample* ready = outData.pSample;
        if (ready) {
            RefreshCurrentOutputDimensions(dec);
            if (ExtractSampleToI420(dec, ready, out_i420, out_capacity, out_w, out_h, out_bytes)) {
                gotFrame = 1;
            }
            if (dec->mft_provides_samples) {
                ready->Release();
            }
        }
    }

    return gotFrame;
}

extern "C" void coherence_mf_dec_destroy(CoherenceMfDecoder* dec) {
    if (!dec) return;
    if (dec->mft) {
        dec->mft->ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
        dec->mft->ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
    }
    SafeRelease(dec->out_cpu_buf);
    SafeRelease(dec->out_sample);
    SafeRelease(dec->mft);
    SafeRelease(dec->staging_tex);
    SafeRelease(dec->dxgi_mgr);
    SafeRelease(dec->d3d_ctx);
    SafeRelease(dec->d3d_dev);
    if (dec->mf_started) MFShutdown();
    if (dec->com_inited) CoUninitialize();
    delete dec;
}
