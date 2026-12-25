// Calls a processor with a table through its C functions, without a GPU.

#include <cstdio>
#include <stdexcept>
#include <string_view>

#include <ix/capi/processor.hpp>

namespace ix
{
    // Replaces the function in ix_gpu, which fails without a GPU.
    void useGpu(std::int32_t)
    {}
}

namespace
{
    struct Gain
    {
        float gain;
        std::uint32_t mute;
    };

    struct Seen
    {
        int count;
        float sum;
        bool all;
        std::uint64_t version;

        bool operator==(Seen const&) const = default;
    };

    auto seen = Seen{};

    class WithTable
    {
    public:
        using Config = ix::None;
        using Params = ix::None;
        using Values = ix::None;
        using Status = ix::None;

        static constexpr ix::Slot inputs[] = {{"input", IX_MEDIA_VIDEO, IX_LOCATION_HOST}};
        static constexpr ix::Slot outputs[] = {{"output", IX_MEDIA_VIDEO, IX_LOCATION_HOST}};
        static constexpr ix::TableSlot tables[] = {ix::tableSlot<Gain>("gains")};

        explicit WithTable(Config const&) {}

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

    class WithoutTable
    {
    public:
        using Config = ix::None;
        using Params = ix::None;
        using Values = ix::None;
        using Status = ix::None;

        static constexpr ix::Slot inputs[] = {{"input", IX_MEDIA_VIDEO, IX_LOCATION_HOST}};
        static constexpr ix::Slot outputs[] = {{"output", IX_MEDIA_VIDEO, IX_LOCATION_HOST}};

        explicit WithoutTable(Config const&) {}

        void process(ix::Tick const&, Params const&, Values const&, ix::Inputs, ix::Outputs, ix::Stream&) {}
    };

    // Declares a table, but process has no argument for it.
    class Wrong : public WithoutTable
    {
    public:
        using WithoutTable::WithoutTable;
        static constexpr ix::TableSlot tables[] = {ix::tableSlot<Gain>("gains")};
    };

    static_assert(ix::Processor<WithTable>);
    static_assert(ix::Processor<WithoutTable>);
    static_assert(!ix::Processor<Wrong>);
    static_assert(ix::capi::ProcessorType<WithoutTable>::make("without").table_count == 0);

    void check(bool condition, char const* what)
    {
        if (!condition)
        {
            throw std::runtime_error{what};
        }
    }

    void run()
    {
        static constexpr auto type = ix::capi::ProcessorType<WithTable>::make("with-table");
        check(type.table_count == 1, "number of tables");
        check(type.tables[0].name == std::string_view{"gains"}, "name of the table");
        check(type.tables[0].row_size == sizeof(Gain), "size of a row");

        auto error = ix_error{};
        auto* processor = static_cast<ix_processor*>(nullptr);
        check(type.create(nullptr, 0, &processor, &error) == IX_OK, "create");

        Gain rows[] = {{1, 0}, {2, 0}, {4, 0}};
        std::uint32_t const changed[] = {2, 0};
        auto table = ix_table{.rows = rows, .row_count = 3, .changed = nullptr, .changed_count = 0};
        auto const input = ix_input{};
        auto output = ix_output{};
        // The processor does not use the stream.
        alignas(ix::Stream) std::byte stream[sizeof(ix::Stream)] = {};
        auto info = ix_process_info{};
        info.inputs = &input;
        info.outputs = &output;
        info.tables = &table;
        info.tables_version = 9;
        info.stream = reinterpret_cast<ix_stream*>(stream);

        check(type.process(processor, &info, &error) == IX_OK, "process with all rows");
        check(seen == Seen{.count = 3, .sum = 7, .all = true, .version = 9}, "all rows");

        table.changed = changed;
        table.changed_count = 2;
        check(type.process(processor, &info, &error) == IX_OK, "process with changed rows");
        check(seen == Seen{.count = 2, .sum = 5, .all = false, .version = 9}, "changed rows");

        table.changed_count = 0;
        check(type.process(processor, &info, &error) == IX_OK, "process without changes");
        check(seen == Seen{.count = 0, .sum = 0, .all = false, .version = 9}, "no changed rows");

        rows[2].gain = -1;
        table.changed_count = 1;
        check(type.process(processor, &info, &error) != IX_OK, "an exception becomes a status");
        check(error.message == std::string_view{"negative gain"}, "message of the exception");
        type.destroy(processor);
    }
}

int main()
{
    try
    {
        run();
        return 0;
    }
    catch (std::exception const& exception)
    {
        std::fprintf(stderr, "failed: %s\n", exception.what());
        return 1;
    }
}
