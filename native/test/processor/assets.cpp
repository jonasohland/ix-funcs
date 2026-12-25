#include <string_view>

#include "support.hpp"

namespace
{
    struct Size
    {
        std::uint32_t size;
    };

    struct Seen
    {
        std::uint32_t size;
        std::size_t bytes;
        float gain;
        std::uint64_t version;

        bool operator==(Seen const&) const = default;
    };

    auto seen = Seen{};
    auto seenTablesVersion = std::uint64_t{0};

    void see(ix::Assets const& assets)
    {
        auto const raw = assets.get<Size>(0);
        auto const* object = assets.object<Gain>(1);
        seen = {
            .size = raw.info ? raw.info->size : 0,
            .bytes = raw.data.size(),
            .gain = object ? object->gain : 0,
            .version = assets.version(0),
        };
    }

    class WithAssets : public Plain
    {
    public:
        using Plain::Plain;
        static constexpr ix::AssetSlot assets[] = {
            ix::assetSlot<Size>("raw", IX_LOCATION_HOST), ix::objectSlot<Gain>("object")};

        void process(ix::Tick const&, Params const&, Values const&, ix::Assets assets, ix::Inputs, ix::Outputs, ix::Stream&)
        {
            see(assets);
        }
    };

    class WithBoth : public WithAssets
    {
    public:
        using WithAssets::WithAssets;
        static constexpr ix::TableSlot tables[] = {ix::tableSlot<Gain>("gains")};

        void process(ix::Tick const&,
            Params const&,
            Values const&,
            ix::Tables tables,
            ix::Assets assets,
            ix::Inputs,
            ix::Outputs,
            ix::Stream&)
        {
            see(assets);
            seenTablesVersion = tables.version;
        }
    };

    static_assert(ix::Processor<WithAssets>);
    static_assert(ix::Processor<WithBoth>);

    template<typename T>
    void testType()
    {
        constexpr auto const& type = Instance<T>::type;
        check(type.asset_count == 2, "number of asset slots");
        check(type.assets[0].name == std::string_view{"raw"}, "name of the asset slot");
        check(type.assets[0].info_size == sizeof(Size) && type.assets[0].object_size == 0, "sizes of the raw slot");
        check(type.assets[1].info_size == 0 && type.assets[1].object_size == sizeof(Gain), "sizes of the object slot");
    }

    template<typename T>
    void testProcess()
    {
        auto const size = Size{3};
        auto const gain = Gain{2, 0};
        ix_asset assets[] = {
            {.info = &size, .data = "abc", .size = 3, .version = 4},
            {.info = nullptr, .data = &gain, .size = sizeof(gain), .version = 1},
        };
        auto const table = ix_table{};

        auto instance = Instance<T>{};
        instance.info.tables = &table;
        instance.info.tables_version = 9;
        instance.info.assets = assets;

        check(instance.process() == IX_OK, "process with assets");
        check(seen == Seen{.size = 3, .bytes = 3, .gain = 2, .version = 4}, "assets");

        assets[0] = {.info = nullptr, .data = nullptr, .size = 0, .version = 5};
        assets[1] = {};
        check(instance.process() == IX_OK, "process with empty slots");
        check(seen == Seen{.size = 0, .bytes = 0, .gain = 0, .version = 5}, "empty slots");
    }
}

void testAssets()
{
    testType<WithAssets>();
    testProcess<WithAssets>();
    check(seenTablesVersion == 0, "no tables");

    testType<WithBoth>();
    testProcess<WithBoth>();
    check(seenTablesVersion == 9, "version of the tables");
}
