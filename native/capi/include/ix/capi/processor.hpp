#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <utility>

#include <ix/capi.h>
#include <ix/capi/guarded.hpp>
#include <ix/processor.hpp>

namespace ix::capi
{
    inline Stream& unwrap(ix_stream* stream)
    {
        return *reinterpret_cast<Stream*>(stream);
    }

    // The C functions for a processor class.
    template<Processor T>
    class ProcessorType
    {
        static constexpr auto INPUTS = std::size(T::inputs);
        static constexpr auto OUTPUTS = std::size(T::outputs);
        static constexpr auto TABLES = [] {
            if constexpr (HasTables<T>)
            {
                return std::size(T::tables);
            }
            else
            {
                return std::size_t{0};
            }
        }();
        static constexpr auto ASSETS = [] {
            if constexpr (HasAssets<T>)
            {
                return std::size(T::assets);
            }
            else
            {
                return std::size_t{0};
            }
        }();
        static constexpr auto HAS_STATUS = !std::same_as<typename T::Status, None>;

        struct Instance
        {
            std::int32_t gpu;
            T processor;
        };

        template<typename Data>
        static constexpr std::size_t SIZE = std::same_as<Data, None> ? 0 : sizeof(Data);

        template<std::size_t N>
        static constexpr std::array<ix_slot, N> convert(Slot const (&slots)[N])
        {
            auto result = std::array<ix_slot, N>{};
            for (auto i = std::size_t{0}; i < N; ++i)
            {
                result[i] = {slots[i].name, slots[i].media, slots[i].location};
            }
            return result;
        }

        static constexpr auto INPUT_SLOTS = convert(T::inputs);
        static constexpr auto OUTPUT_SLOTS = convert(T::outputs);

        static constexpr auto TABLE_SLOTS = [] {
            auto result = std::array<ix_table_slot, TABLES>{};
            if constexpr (HasTables<T>)
            {
                for (auto i = std::size_t{0}; i < TABLES; ++i)
                {
                    result[i] = {T::tables[i].name, T::tables[i].rowSize};
                }
            }
            return result;
        }();

        static constexpr auto ASSET_SLOTS = [] {
            auto result = std::array<ix_asset_slot, ASSETS>{};
            if constexpr (HasAssets<T>)
            {
                for (auto i = std::size_t{0}; i < ASSETS; ++i)
                {
                    auto const& slot = T::assets[i];
                    result[i] = {slot.name, slot.location, slot.infoSize, slot.objectSize};
                }
            }
            return result;
        }();

        // Audio and data slots are not implemented yet.
        static constexpr bool onlyVideo(auto const& slots)
        {
            for (auto const& slot : slots)
            {
                if (slot.media != IX_MEDIA_VIDEO)
                {
                    return false;
                }
            }
            return true;
        }
        static_assert(onlyVideo(T::inputs) && onlyVideo(T::outputs));

        static Input convert(Slot const& slot, ix_input const& input)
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

        static Output convert(Slot const& slot, ix_output const& output)
        {
            return {slot, output.video.layout, {output.video.planes[0], output.video.planes[1]}};
        }

        template<typename Data>
        static Data const& unwrapData(void const* data)
        {
            static constexpr auto none = None{};
            if constexpr (std::same_as<Data, None>)
            {
                return none;
            }
            else
            {
                return *static_cast<Data const*>(data);
            }
        }

        static ix_status create(void const* config, std::int32_t gpu, ix_processor** processor, ix_error* error)
        {
            return guarded(error, IX_ERR_INTERNAL, [&] {
                useGpu(gpu);
                *processor = reinterpret_cast<ix_processor*>(new Instance{gpu, T{unwrapData<typename T::Config>(config)}});
            });
        }

        static ix_status process(ix_processor* processor, ix_process_info const* info, ix_error* error)
        {
            return guarded(error, IX_ERR_INTERNAL, [&] {
                auto* instance = reinterpret_cast<Instance*>(processor);
                auto const inputs = [&]<std::size_t... I>(std::index_sequence<I...>) {
                    return std::array<Input, INPUTS>{convert(T::inputs[I], info->inputs[I])...};
                }(std::make_index_sequence<INPUTS>{});
                auto const outputs = [&]<std::size_t... I>(std::index_sequence<I...>) {
                    return std::array<Output, OUTPUTS>{convert(T::outputs[I], info->outputs[I])...};
                }(std::make_index_sequence<OUTPUTS>{});

                useGpu(instance->gpu);
                auto const& params = unwrapData<typename T::Params>(info->params);
                auto const& values = unwrapData<typename T::Values>(info->values);
                auto& stream = unwrap(info->stream);
                auto tables = Tables{};
                if constexpr (HasTables<T>)
                {
                    tables = {T::tables, info->tables, info->tables_version};
                }
                auto assets = Assets{};
                if constexpr (HasAssets<T>)
                {
                    assets = {T::assets, info->assets};
                }
                withOptional<T>(tables, assets, [&](auto const&... optional) {
                    instance->processor.process(info->tick, params, values, optional..., inputs, outputs, stream);
                });
            });
        }

        static void readStatus(ix_processor* processor, void* status)
        {
            if constexpr (HAS_STATUS)
            {
                reinterpret_cast<Instance*>(processor)->processor.readStatus(*static_cast<typename T::Status*>(status));
            }
        }

        static void destroy(ix_processor* processor)
        {
            delete reinterpret_cast<Instance*>(processor);
        }

    public:
        static constexpr ix_processor_type make(char const* name)
        {
            return {
                .name = name,
                .inputs = INPUT_SLOTS.data(),
                .input_count = INPUTS,
                .outputs = OUTPUT_SLOTS.data(),
                .output_count = OUTPUTS,
                .tables = TABLE_SLOTS.data(),
                .table_count = TABLES,
                .assets = ASSET_SLOTS.data(),
                .asset_count = ASSETS,
                .config_size = SIZE<typename T::Config>,
                .params_size = SIZE<typename T::Params>,
                .values_size = SIZE<typename T::Values>,
                .status_size = SIZE<typename T::Status>,
                .create = create,
                .process = process,
                .read_status = HAS_STATUS ? readStatus : nullptr,
                .destroy = destroy,
            };
        }
    };
}
