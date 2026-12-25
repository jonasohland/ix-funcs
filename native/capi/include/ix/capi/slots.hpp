#pragma once

#include <array>
#include <cstddef>

#include <ix/assets.hpp>
#include <ix/capi.h>
#include <ix/media.hpp>
#include <ix/tables.hpp>

namespace ix::capi
{
    constexpr ix_slot toC(Slot const& slot)
    {
        return {slot.name, slot.media, slot.location};
    }

    constexpr ix_table_slot toC(TableSlot const& slot)
    {
        return {slot.name, slot.rowSize};
    }

    constexpr ix_asset_slot toC(AssetSlot const& slot)
    {
        return {slot.name, slot.location, slot.infoSize, slot.objectSize};
    }

    template<typename Declared, std::size_t N>
    constexpr auto toC(Declared const (&slots)[N])
    {
        auto result = std::array<decltype(toC(slots[0])), N>{};
        for (auto i = std::size_t{0}; i < N; ++i)
        {
            result[i] = toC(slots[i]);
        }
        return result;
    }
}
