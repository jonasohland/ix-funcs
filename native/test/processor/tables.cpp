#include <string_view>

#include "support.hpp"

namespace
{
    struct Seen
    {
        int count;
        float sum;
        bool all;
        std::uint64_t version;

        bool operator==(Seen const&) const = default;
    };

    auto seen = Seen{};

    class WithTable : public Plain
    {
    public:
        using Plain::Plain;
        static constexpr ix::TableSlot tables[] = {ix::tableSlot<Gain>("gains")};

        void process(ix::Tick const&, Params const&, Values const&, ix::Tables tables, ix::Inputs, ix::Outputs, ix::Stream&)
        {
            auto const gains = tables.get<Gain>(0);
            seen = {.count = 0, .sum = 0, .all = gains.allChanged, .version = tables.version};
            gains.forEachChanged([](std::uint32_t, Gain const& row) {
                if (row.gain < 0)
                {
                    throw std::invalid_argument{"negative gain"};
                }
                ++seen.count;
                seen.sum += row.gain;
            });
        }
    };

    // Declares a table, but process has no argument for it.
    class Wrong : public Plain
    {
    public:
        using Plain::Plain;
        static constexpr ix::TableSlot tables[] = {ix::tableSlot<Gain>("gains")};
    };

    static_assert(ix::Processor<Plain>);
    static_assert(ix::Processor<WithTable>);
    static_assert(!ix::Processor<Wrong>);
    static_assert(Instance<Plain>::type.table_count == 0);

    void testType()
    {
        constexpr auto const& type = Instance<WithTable>::type;
        check(type.table_count == 1, "number of tables");
        check(type.tables[0].name == std::string_view{"gains"}, "name of the table");
        check(type.tables[0].row_size == sizeof(Gain), "size of a row");
    }

    void testProcess()
    {
        Gain rows[] = {{1, 0}, {2, 0}, {4, 0}};
        std::uint32_t const changed[] = {2, 0};
        auto table = ix_table{.rows = rows, .row_count = 3, .changed = nullptr, .changed_count = 0};

        auto instance = Instance<WithTable>{};
        instance.info.tables = &table;
        instance.info.tables_version = 9;

        check(instance.process() == IX_OK, "process with all rows");
        check(seen == Seen{.count = 3, .sum = 7, .all = true, .version = 9}, "all rows");

        table.changed = changed;
        table.changed_count = 2;
        check(instance.process() == IX_OK, "process with changed rows");
        check(seen == Seen{.count = 2, .sum = 5, .all = false, .version = 9}, "changed rows");

        table.changed_count = 0;
        check(instance.process() == IX_OK, "process without changes");
        check(seen == Seen{.count = 0, .sum = 0, .all = false, .version = 9}, "no changed rows");

        rows[2].gain = -1;
        table.changed_count = 1;
        check(instance.process() != IX_OK, "an exception becomes a status");
        check(instance.error.message == std::string_view{"negative gain"}, "message of the exception");
    }
}

void testTables()
{
    testType();
    testProcess();
}
