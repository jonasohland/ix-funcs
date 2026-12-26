#include "video_lut.hpp"

#include <stdexcept>

#include <ix/av/copy.hpp>
#include <ix/log.hpp>

VideoLut::VideoLut(Config const& config)
    : _inputCoding{ix::av::colorCoding(config.input)}
    , _outputCoding{ix::av::colorCoding(config.output)}
{
    IX_LOG_INFO("created for {}x{} v210", config.input.width, config.input.height);
}

void VideoLut::load(ix::Assets const& luts, std::size_t position, ix::Stream& stream)
{
    auto& loaded = _luts[position];
    if (luts.version(position) == loaded.version)
    {
        return;
    }
    auto const lut = luts.get<ix_video_lut_lut>(position);
    if (lut.data.size() > loaded.memory.size())
    {
        throw std::invalid_argument{"the LUT is too large"};
    }
    if (lut.info)
    {
        stream.copy(loaded.memory.data(), lut.data.data(), lut.data.size());
    }
    loaded.size = lut.info ? lut.info->size : 0;
    loaded.version = luts.version(position);
    IX_LOG_DEBUG("{} has the size {}", assets[position].name, loaded.size);
}

void VideoLut::process(ix::Tick const&,
    Params const& params,
    Values const&,
    ix::Assets luts,
    ix::Inputs in,
    ix::Outputs out,
    ix::Stream& stream)
{
    // A slot is also copied if it is not selected, so that a change of the slot needs no copy.
    for (auto position = std::size_t{0}; position < std::size(_luts); ++position)
    {
        load(luts, position, stream);
    }

    auto const position = params.slot == IX_VIDEO_LUT_SLOT_B ? 1 : 0;
    auto const& lut = _luts[position];
    auto const isMissing = params.enabled && lut.size == 0;
    if (isMissing && !_isMissing)
    {
        IX_LOG_WARN("{} is selected but empty, the frames are copied", assets[position].name);
    }
    _isMissing = isMissing;

    auto const input = in[0].video<ix::Gpu>();
    auto const output = out[0].video<ix::Gpu>();
    if (params.enabled && !isMissing)
    {
        ix::av::applyLut(stream, input, _inputCoding, output, _outputCoding, {static_cast<float4 const*>(lut.memory.data()), lut.size});
    }
    else
    {
        ix::av::copy(stream, input, output);
    }
}
