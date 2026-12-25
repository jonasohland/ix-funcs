#pragma once

#include <array>
#include <cstddef>
#include <utility>

#include <ix/capi.h>
#include <ix/media.hpp>

namespace ix::capi
{
    inline Input fromC(Slot const& slot, ix_input const& input)
    {
        return {
            .slot = slot,
            .state = static_cast<ix_input_state>(input.state),
            .ageNs = input.age_ns,
            .frames = input.video.frames,
            .before = input.video.before,
            .after = input.video.after,
            .phase = input.video.phase,
        };
    }

    inline Output fromC(Slot const& slot, ix_output const& output)
    {
        return {
            .slot = slot,
            .layout = output.video.layout,
            .planes = {output.video.planes[0], output.video.planes[1]},
        };
    }

    // The array of media has one element for each slot.
    template<typename Media, std::size_t N>
    auto fromC(Slot const (&slots)[N], Media const* media)
    {
        return [&]<std::size_t... I>(std::index_sequence<I...>) {
            return std::array{fromC(slots[I], media[I])...};
        }(std::make_index_sequence<N>{});
    }
}
