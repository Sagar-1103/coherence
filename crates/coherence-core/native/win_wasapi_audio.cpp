#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif

#include <windows.h>
#include <objbase.h>
#include <initguid.h>
#include <propkey.h>
#include <mmdeviceapi.h>
#include <audioclient.h>
#include <functiondiscoverykeys_devpkey.h>
#include <mmreg.h>
#include <ksmedia.h>

#include <algorithm>
#include <cctype>
#include <cstdint>
#include <cstring>
#include <string>
#include <vector>

namespace {

std::string WideToUtf8(const wchar_t* wstr) {
    if (!wstr || !wstr[0]) return {};
    int needed = WideCharToMultiByte(CP_UTF8, 0, wstr, -1, nullptr, 0, nullptr, nullptr);
    if (needed <= 1) return {};
    std::string out(static_cast<size_t>(needed - 1), '\0');
    WideCharToMultiByte(CP_UTF8, 0, wstr, -1, out.data(), needed, nullptr, nullptr);
    return out;
}

std::wstring Utf8ToWide(const char* str) {
    if (!str || !str[0]) return {};
    int needed = MultiByteToWideChar(CP_UTF8, 0, str, -1, nullptr, 0);
    if (needed <= 1) return {};
    std::wstring out(static_cast<size_t>(needed - 1), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, str, -1, out.data(), needed);
    return out;
}

std::string ToLowerAscii(const std::string& s) {
    std::string lower;
    lower.reserve(s.size());
    for (unsigned char ch : s) {
        lower.push_back(static_cast<char>(std::tolower(ch)));
    }
    return lower;
}

int VirtualAudioScore(const std::string& name) {
    const std::string lower = ToLowerAscii(name);
    if (lower.find("16ch") != std::string::npos ||
        lower.find("nvidia") != std::string::npos ||
        lower.find("steam") != std::string::npos ||
        lower.find("oculus") != std::string::npos) {
        return 0;
    }
    if (lower.find("cable input") != std::string::npos) return 100;
    if (lower.find("voicemeeter") != std::string::npos) return 80;
    if (lower.find("vb-audio") != std::string::npos) return 60;
    if (lower.find("virtual") != std::string::npos) return 40;
    return 0;
}

bool LooksLikeVirtualAudio(const std::string& name) {
    return VirtualAudioScore(name) > 0;
}

std::wstring ReadDeviceFriendlyName(IMMDevice* device) {
    IPropertyStore* props = nullptr;
    if (FAILED(device->OpenPropertyStore(STGM_READ, &props)) || !props) {
        return L"Audio Output";
    }
    PROPVARIANT varName;
    PropVariantInit(&varName);
    std::wstring result = L"Audio Output";
    if (SUCCEEDED(props->GetValue(PKEY_Device_FriendlyName, &varName))) {
        if (varName.vt == VT_LPWSTR && varName.pwszVal) {
            result = varName.pwszVal;
        }
    }
    PropVariantClear(&varName);
    props->Release();
    return result;
}

std::wstring ReadDeviceId(IMMDevice* device) {
    LPWSTR rawId = nullptr;
    if (FAILED(device->GetId(&rawId)) || !rawId) {
        return {};
    }
    std::wstring id(rawId);
    CoTaskMemFree(rawId);
    return id;
}

enum class WasapiSampleFormat {
    Float32,
    Pcm16,
    Pcm32,
};

struct CoherenceWasapiOut {
    bool com_inited = false;
    IMMDeviceEnumerator* enumerator = nullptr;
    IMMDevice* device = nullptr;
    IAudioClient* client = nullptr;
    IAudioRenderClient* render = nullptr;
    UINT32 buffer_frames = 0;
    UINT32 dst_rate = 48000;
    UINT16 dst_channels = 2;
    WasapiSampleFormat format = WasapiSampleFormat::Float32;
    double src_phase = 0.0;
    int16_t last_sample = 0;
};

void DestroyWasapiOut(CoherenceWasapiOut* ctx) {
    if (!ctx) return;
    if (ctx->client) {
        ctx->client->Stop();
    }
    if (ctx->render) ctx->render->Release();
    if (ctx->client) ctx->client->Release();
    if (ctx->device) ctx->device->Release();
    if (ctx->enumerator) ctx->enumerator->Release();
    if (ctx->com_inited) {
        CoUninitialize();
    }
    delete ctx;
}

} // namespace

extern "C" {

struct CoherenceAudioDeviceC {
    char id[256];
    char name[256];
    uint8_t is_virtual;
    uint8_t is_default;
};

int32_t coherence_audio_list_outputs(CoherenceAudioDeviceC* out_buf, int32_t max_count) {
    if (!out_buf || max_count <= 0) return 0;

    HRESULT coHr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    bool comInited = (coHr == S_OK || coHr == S_FALSE);

    IMMDeviceEnumerator* enumerator = nullptr;
    HRESULT hr = CoCreateInstance(
        __uuidof(MMDeviceEnumerator),
        nullptr,
        CLSCTX_ALL,
        IID_PPV_ARGS(&enumerator)
    );
    if (FAILED(hr) || !enumerator) {
        if (comInited) CoUninitialize();
        return -1;
    }

    std::wstring defaultId;
    IMMDevice* defDev = nullptr;
    if (SUCCEEDED(enumerator->GetDefaultAudioEndpoint(eRender, eMultimedia, &defDev)) && defDev) {
        defaultId = ReadDeviceId(defDev);
        defDev->Release();
    }

    IMMDeviceCollection* coll = nullptr;
    hr = enumerator->EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE, &coll);
    if (FAILED(hr) || !coll) {
        enumerator->Release();
        if (comInited) CoUninitialize();
        return -1;
    }

    UINT count = 0;
    coll->GetCount(&count);
    int32_t written = 0;

    for (UINT i = 0; i < count && written < max_count; ++i) {
        IMMDevice* dev = nullptr;
        if (FAILED(coll->Item(i, &dev)) || !dev) continue;

        std::string idUtf8 = WideToUtf8(ReadDeviceId(dev).c_str());
        std::wstring wideId = ReadDeviceId(dev);
        std::string nameUtf8 = WideToUtf8(ReadDeviceFriendlyName(dev).c_str());
        dev->Release();

        if (idUtf8.empty() || idUtf8.size() >= 255) continue;

        CoherenceAudioDeviceC& entry = out_buf[written++];
        std::memset(&entry, 0, sizeof(entry));
        std::memcpy(entry.id, idUtf8.data(), std::min<size_t>(idUtf8.size(), 255));
        std::memcpy(entry.name, nameUtf8.data(), std::min<size_t>(nameUtf8.size(), 255));
        entry.is_virtual = LooksLikeVirtualAudio(nameUtf8) ? 1 : 0;
        entry.is_default = (!defaultId.empty() && wideId == defaultId) ? 1 : 0;
    }

    coll->Release();
    enumerator->Release();
    if (comInited) CoUninitialize();
    return written;
}

void* coherence_audio_wasapi_open(const char* device_id_utf8) {
    auto* ctx = new CoherenceWasapiOut();
    HRESULT coHr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    ctx->com_inited = (coHr == S_OK || coHr == S_FALSE);

    HRESULT hr = CoCreateInstance(
        __uuidof(MMDeviceEnumerator),
        nullptr,
        CLSCTX_ALL,
        IID_PPV_ARGS(&ctx->enumerator)
    );
    if (FAILED(hr) || !ctx->enumerator) {
        DestroyWasapiOut(ctx);
        return nullptr;
    }

    std::wstring targetId = Utf8ToWide(device_id_utf8);
    if (targetId.empty()) {
        // Auto mode: prefer 2ch "CABLE Input (VB-Audio Virtual Cable)" over multi-channel/other virtual pins.
        CoherenceAudioDeviceC devs[32]{};
        int32_t count = coherence_audio_list_outputs(devs, 32);
        int bestScore = 0;
        for (int32_t i = 0; i < count; ++i) {
            const int score = VirtualAudioScore(devs[i].name);
            if (score > bestScore) {
                bestScore = score;
                targetId = Utf8ToWide(devs[i].id);
            }
        }
        if (targetId.empty()) {
            DestroyWasapiOut(ctx);
            return nullptr;
        }
    }

    hr = ctx->enumerator->GetDevice(targetId.c_str(), &ctx->device);
    if (FAILED(hr) || !ctx->device) {
        DestroyWasapiOut(ctx);
        return nullptr;
    }

    hr = ctx->device->Activate(__uuidof(IAudioClient), CLSCTX_ALL, nullptr, reinterpret_cast<void**>(&ctx->client));
    if (FAILED(hr) || !ctx->client) {
        DestroyWasapiOut(ctx);
        return nullptr;
    }

    WAVEFORMATEX* mixFmt = nullptr;
    hr = ctx->client->GetMixFormat(&mixFmt);
    if (FAILED(hr) || !mixFmt) {
        DestroyWasapiOut(ctx);
        return nullptr;
    }

    ctx->dst_rate = mixFmt->nSamplesPerSec ? mixFmt->nSamplesPerSec : 48000;
    ctx->dst_channels = mixFmt->nChannels ? mixFmt->nChannels : 2;
    if (mixFmt->wFormatTag == WAVE_FORMAT_IEEE_FLOAT) {
        ctx->format = WasapiSampleFormat::Float32;
    } else if (mixFmt->wFormatTag == WAVE_FORMAT_EXTENSIBLE && mixFmt->cbSize >= 22) {
        const auto* ext = reinterpret_cast<const WAVEFORMATEXTENSIBLE*>(mixFmt);
        if (IsEqualGUID(ext->SubFormat, KSDATAFORMAT_SUBTYPE_IEEE_FLOAT)) {
            ctx->format = WasapiSampleFormat::Float32;
        } else if (mixFmt->wBitsPerSample == 32) {
            ctx->format = WasapiSampleFormat::Pcm32;
        } else {
            ctx->format = WasapiSampleFormat::Pcm16;
        }
    } else if (mixFmt->wBitsPerSample == 32) {
        ctx->format = WasapiSampleFormat::Pcm32;
    } else {
        ctx->format = WasapiSampleFormat::Pcm16;
    }

    // 60ms shared buffer gives resilient glitch-free playback over Wi-Fi jitter.
    const REFERENCE_TIME bufferDuration = 600000;
    hr = ctx->client->Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        0,
        bufferDuration,
        0,
        mixFmt,
        nullptr
    );
    CoTaskMemFree(mixFmt);
    if (FAILED(hr)) {
        DestroyWasapiOut(ctx);
        return nullptr;
    }

    if (FAILED(ctx->client->GetBufferSize(&ctx->buffer_frames)) || ctx->buffer_frames == 0) {
        DestroyWasapiOut(ctx);
        return nullptr;
    }

    hr = ctx->client->GetService(IID_PPV_ARGS(&ctx->render));
    if (FAILED(hr) || !ctx->render) {
        DestroyWasapiOut(ctx);
        return nullptr;
    }

    hr = ctx->client->Start();
    if (FAILED(hr)) {
        DestroyWasapiOut(ctx);
        return nullptr;
    }

    return ctx;
}

int32_t coherence_audio_wasapi_write(
    void* handle,
    const int16_t* mono_48k,
    uint32_t frame_count,
    float gain
) {
    if (!handle || !mono_48k || frame_count == 0) return 0;
    auto* ctx = static_cast<CoherenceWasapiOut*>(handle);

    UINT32 padding = 0;
    HRESULT hr = ctx->client->GetCurrentPadding(&padding);
    if (hr == AUDCLNT_E_DEVICE_INVALIDATED || FAILED(hr)) {
        return -1;
    }
    if (padding >= ctx->buffer_frames) {
        return 0;
    }
    const UINT32 available = ctx->buffer_frames - padding;

    UINT32 desiredOut = (ctx->dst_rate == 48000)
        ? frame_count
        : static_cast<UINT32>((static_cast<uint64_t>(frame_count) * ctx->dst_rate + 24000) / 48000);
    if (desiredOut == 0) return 0;
    if (desiredOut > available) {
        desiredOut = available;
    }

    BYTE* dstBytes = nullptr;
    hr = ctx->render->GetBuffer(desiredOut, &dstBytes);
    if (hr == AUDCLNT_E_DEVICE_INVALIDATED || FAILED(hr) || !dstBytes) {
        return -1;
    }

    const double step = 48000.0 / static_cast<double>(ctx->dst_rate);
    const float clampedGain = std::clamp(gain, 0.0f, 3.0f);
    const uint16_t ch = ctx->dst_channels;

    if (ctx->dst_rate == 48000 && desiredOut == frame_count) {
        for (UINT32 i = 0; i < desiredOut; ++i) {
            const float norm = std::clamp((static_cast<float>(mono_48k[i]) / 32768.0f) * clampedGain, -1.0f, 1.0f);
            if (ctx->format == WasapiSampleFormat::Float32) {
                float* out = reinterpret_cast<float*>(dstBytes) + i * ch;
                for (UINT16 c = 0; c < ch; ++c) out[c] = norm;
            } else if (ctx->format == WasapiSampleFormat::Pcm32) {
                int32_t* out = reinterpret_cast<int32_t*>(dstBytes) + i * ch;
                const int32_t s32 = static_cast<int32_t>(norm * 2147483647.0f);
                for (UINT16 c = 0; c < ch; ++c) out[c] = s32;
            } else {
                int16_t* out = reinterpret_cast<int16_t*>(dstBytes) + i * ch;
                const int16_t s16 = static_cast<int16_t>(norm * 32767.0f);
                for (UINT16 c = 0; c < ch; ++c) out[c] = s16;
            }
        }
        ctx->last_sample = mono_48k[frame_count - 1];
    } else {
        double pos = 0.0;
        for (UINT32 i = 0; i < desiredOut; ++i) {
            const uint32_t idx0 = std::min<uint32_t>(static_cast<uint32_t>(pos), frame_count - 1);
            const uint32_t idx1 = std::min<uint32_t>(idx0 + 1, frame_count - 1);
            const double frac = pos - static_cast<double>(idx0);
            const double interp =
                static_cast<double>(mono_48k[idx0]) * (1.0 - frac) +
                static_cast<double>(mono_48k[idx1]) * frac;
            const float norm = std::clamp((static_cast<float>(interp) / 32768.0f) * clampedGain, -1.0f, 1.0f);

            if (ctx->format == WasapiSampleFormat::Float32) {
                float* out = reinterpret_cast<float*>(dstBytes) + i * ch;
                for (UINT16 c = 0; c < ch; ++c) out[c] = norm;
            } else if (ctx->format == WasapiSampleFormat::Pcm32) {
                int32_t* out = reinterpret_cast<int32_t*>(dstBytes) + i * ch;
                const int32_t s32 = static_cast<int32_t>(norm * 2147483647.0f);
                for (UINT16 c = 0; c < ch; ++c) out[c] = s32;
            } else {
                int16_t* out = reinterpret_cast<int16_t*>(dstBytes) + i * ch;
                const int16_t s16 = static_cast<int16_t>(norm * 32767.0f);
                for (UINT16 c = 0; c < ch; ++c) out[c] = s16;
            }
            pos += step;
        }
        ctx->last_sample = mono_48k[frame_count - 1];
    }

    hr = ctx->render->ReleaseBuffer(desiredOut, 0);
    if (FAILED(hr)) {
        return -1;
    }
    return static_cast<int32_t>(desiredOut);
}

void coherence_audio_wasapi_close(void* handle) {
    DestroyWasapiOut(static_cast<CoherenceWasapiOut*>(handle));
}

} // extern "C"
