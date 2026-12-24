#pragma once

#include <cassert>
#include <cstdint>
#include <span>

#include <ix/types.h>

namespace ix
{
    using Tick = ix_tick;
    using VideoFormat = ix_video_format;

    struct Host
    {
        static constexpr auto location = IX_LOCATION_HOST;
    };

    struct Gpu
    {
        static constexpr auto location = IX_LOCATION_GPU;
    };

    template<typename Location>
    struct Frame
    {
        VideoFormat format;
        void const* planes[2];
    };

    template<typename Location>
    struct MutableFrame
    {
        VideoFormat format;
        void* planes[2];
    };

    // Declares an input or output of a processor.
    struct Slot
    {
        char const* name;
        ix_media media;
        ix_location location;
    };

    struct Input
    {
        Slot slot;
        ix_input_state state;
        std::int64_t ageNs;
        // frames[-before] to frames[after] are valid.
        ix_video_frame const* frames;
        std::uint32_t before;
        std::uint32_t after;
        float phase;

        template<typename Location>
        Frame<Location> video(std::int32_t offset = 0) const
        {
            assert(slot.media == IX_MEDIA_VIDEO && slot.location == Location::location);
            auto const& frame = frames[offset];
            return {frame.format, {frame.planes[0], frame.planes[1]}};
        }
    };

    struct Output
    {
        Slot slot;
        VideoFormat format;
        void* planes[2];

        template<typename Location>
        MutableFrame<Location> video() const
        {
            assert(slot.media == IX_MEDIA_VIDEO && slot.location == Location::location);
            return {format, {planes[0], planes[1]}};
        }
    };

    using Inputs = std::span<Input const>;
    using Outputs = std::span<Output const>;
}
