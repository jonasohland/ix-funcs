#pragma once

#include <video_lut.native.h>

#include <ix/av/lut.hpp>
#include <ix/processor.hpp>

class VideoLut
{
public:
    using Config = ix_video_lut_config;
    using Params = ix_video_lut_params;
    using Values = ix::None;
    using Status = ix::None;

    static constexpr ix::Slot inputs[] = {{"input", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};
    static constexpr ix::Slot outputs[] = {{"output", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};
    static constexpr ix::AssetSlot assets[] = {
        ix::assetSlot<ix_video_lut_lut>("lut_a", IX_LOCATION_HOST), ix::assetSlot<ix_video_lut_lut>("lut_b", IX_LOCATION_HOST)};

    explicit VideoLut(Config const& config);

    void process(ix::Tick const& tick,
        Params const& params,
        Values const& values,
        ix::Assets luts,
        ix::Inputs in,
        ix::Outputs out,
        ix::Stream& stream);

private:
    // The maximum in the message Lut.
    static constexpr std::size_t MAX_LUT_SIZE = 65;

    // The copy of an asset on the GPU.
    struct LoadedLut
    {
        ix::GpuMemory memory{ix::av::Lut::bytes(MAX_LUT_SIZE)};
        // Is 0 if the slot is empty.
        std::uint32_t size = 0;
        std::uint64_t version = 0;
    };

    void load(ix::Assets const& luts, std::size_t position, ix::Stream& stream);

    ix::av::ColorCoding _inputCoding;
    ix::av::ColorCoding _outputCoding;
    LoadedLut _luts[std::size(assets)];
    bool _isMissing = false;
};
