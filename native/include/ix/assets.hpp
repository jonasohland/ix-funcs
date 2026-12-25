#pragma once

#include <cassert>
#include <cstddef>
#include <cstdint>
#include <span>

#include <ix/types.h>

namespace ix
{
    // Declares an asset slot of a processor.
    struct AssetSlot
    {
        char const* name;
        ix_location location;
        std::size_t infoSize;
        std::size_t objectSize;
    };

    // Raw data. Info is the generated struct of its description.
    template<typename Info>
    constexpr AssetSlot assetSlot(char const* name, ix_location location)
    {
        return {name, location, sizeof(Info), 0};
    }

    // Object is the generated struct of a message.
    template<typename Object>
    constexpr AssetSlot objectSlot(char const* name)
    {
        return {name, IX_LOCATION_HOST, 0, sizeof(Object)};
    }

    template<typename Info>
    struct Asset
    {
        // Is null if the slot is empty.
        Info const* info;
        std::span<std::byte const> data;
    };

    // The assets of one tick, in the order of the slots. An asset is valid until the work of the tick in
    // the stream has finished, but its description only until process returns.
    struct Assets
    {
        std::span<AssetSlot const> slots;
        ix_asset const* assets;

        template<typename Info>
        Asset<Info> get(std::size_t position) const
        {
            assert(position < slots.size() && slots[position].infoSize == sizeof(Info));
            auto const& asset = assets[position];
            return {static_cast<Info const*>(asset.info), {static_cast<std::byte const*>(asset.data), asset.size}};
        }

        // Returns null if the slot is empty.
        template<typename Object>
        Object const* object(std::size_t position) const
        {
            assert(position < slots.size() && slots[position].objectSize == sizeof(Object));
            return static_cast<Object const*>(assets[position].data);
        }

        // Is different after each change of the slot.
        std::uint64_t version(std::size_t position) const
        {
            assert(position < slots.size());
            return assets[position].version;
        }
    };
}
