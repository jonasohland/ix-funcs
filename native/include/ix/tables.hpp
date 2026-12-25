#pragma once

#include <cassert>
#include <cstddef>
#include <cstdint>
#include <span>

#include <ix/types.h>

namespace ix
{
    // Declares a table of a processor.
    struct TableSlot
    {
        char const* name;
        std::size_t rowSize;
    };

    // Row is the generated struct.
    template<typename Row>
    constexpr TableSlot tableSlot(char const* name)
    {
        return {name, sizeof(Row)};
    }

    template<typename Row>
    struct Table
    {
        std::span<Row const> rows;
        // All rows can have changed since the previous tick. This is always so in the first tick.
        bool allChanged;
        // The indexes of the changed rows if allChanged is false. An index can be in it several times.
        std::span<std::uint32_t const> changed;

        // Calls the function with the index and the row.
        template<typename Function>
        void forEachChanged(Function&& function) const
        {
            if (allChanged)
            {
                for (auto index = std::uint32_t{0}; index < rows.size(); ++index)
                {
                    function(index, rows[index]);
                }
                return;
            }
            for (auto const index : changed)
            {
                function(index, rows[index]);
            }
        }
    };

    // The tables of one tick, in the order of the slots.
    struct Tables
    {
        std::span<TableSlot const> slots;
        ix_table const* tables;
        // The version of the last update.
        std::uint64_t version;

        template<typename Row>
        Table<Row> get(std::size_t position) const
        {
            assert(position < slots.size() && slots[position].rowSize == sizeof(Row));
            auto const& table = tables[position];
            return {
                .rows = {static_cast<Row const*>(table.rows), table.row_count},
                .allChanged = table.changed == nullptr,
                .changed = {table.changed, table.changed_count},
            };
        }
    };
}
