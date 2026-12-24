#include "video_invert.h"

#include <stdexcept>

#include <ix/av/invert.hpp>
#include <ix/processor.hpp>

namespace
{
    class VideoInvert
    {
    public:
        using Config = ix_video_invert_config;
        using Params = ix_video_invert_params;
        using Values = ix::None;
        using Status = ix::None;

        static constexpr ix_slot inputs[] = {{"input", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};
        static constexpr ix_slot outputs[] = {{"output", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};

        explicit VideoInvert(Config const& config)
        {
            if (config.format.pixel != IX_PIXEL_V210)
            {
                throw std::invalid_argument{"the pixel format is not v210"};
            }
        }

        void process(ix::Tick const&, Params const& params, Values const&, ix::Inputs const& in, ix::Outputs const& out, cudaStream_t stream)
        {
            ix::av::invert(stream, in.video<ix::Gpu>(0), out.video<ix::Gpu>(0), params.enabled != 0);
        }
    };

    constexpr auto TYPE = ix::Adapter<VideoInvert>::type("video-invert");
}

ix_processor_type const* ix_video_invert()
{
    return &TYPE;
}
