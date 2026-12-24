#pragma once

#include <cassert>
#include <concepts>
#include <cstdint>
#include <span>

#include <ix/api.h>
#include <ix/error.hpp>
#include <ix/gpu.hpp>

namespace ix
{
    using Tick = ix_tick;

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
        ix_video_format format;
        void const* planes[2];
    };

    template<typename Location>
    struct MutableFrame
    {
        ix_video_format format;
        void* planes[2];
    };

    // For processors without values or status.
    struct None
    {};

    class Inputs
    {
    public:
        Inputs(ix_input const* inputs, std::span<ix_slot const> slots)
            : _inputs{inputs}
            , _slots{slots}
        {}

        template<typename Location>
        Frame<Location> video(std::size_t slot, std::int32_t offset = 0) const
        {
            assert(_slots[slot].media == IX_MEDIA_VIDEO && _slots[slot].location == Location::location);
            auto const& frame = _inputs[slot].video.frames[offset];
            return {frame.format, {frame.planes[0], frame.planes[1]}};
        }

    private:
        ix_input const* _inputs;
        std::span<ix_slot const> _slots;
    };

    class Outputs
    {
    public:
        Outputs(ix_output* outputs, std::span<ix_slot const> slots)
            : _outputs{outputs}
            , _slots{slots}
        {}

        template<typename Location>
        MutableFrame<Location> video(std::size_t slot) const
        {
            assert(_slots[slot].media == IX_MEDIA_VIDEO && _slots[slot].location == Location::location);
            auto const& video = _outputs[slot].video;
            return {video.format, {video.planes[0], video.planes[1]}};
        }

    private:
        ix_output* _outputs;
        std::span<ix_slot const> _slots;
    };

    // Adapts a GPU processor class to the C API. The class has:
    //
    //   using Config, Params, Values, Status;
    //   static constexpr ix_slot inputs[], outputs[];
    //   explicit Processor(Config const&);
    //   void process(Tick const&, Params const&, Values const&, Inputs const&, Outputs const&, cudaStream_t);
    //   void readStatus(Status&);  // only if Status is not None
    template<typename Processor>
    class Adapter
    {
        using Config = typename Processor::Config;
        using Params = typename Processor::Params;
        using Values = typename Processor::Values;
        using Status = typename Processor::Status;

        static constexpr auto hasStatus = !std::same_as<Status, None>;

        struct Instance
        {
            std::int32_t gpu;
            Processor processor;
        };

        template<typename T>
        static constexpr std::size_t sizeOf = std::same_as<T, None> ? 0 : sizeof(T);

        template<typename T>
        static T const& get(void const* data)
        {
            static constexpr auto none = None{};
            if constexpr (std::same_as<T, None>)
            {
                return none;
            }
            else
            {
                return *static_cast<T const*>(data);
            }
        }

        static ix_status create(void const* config, std::int32_t gpu, ix_processor** processor, ix_error* error)
        {
            return guarded(error, IX_ERR_INTERNAL, [&] {
                useGpu(gpu);
                *processor = reinterpret_cast<ix_processor*>(new Instance{gpu, Processor{get<Config>(config)}});
            });
        }

        static ix_status process(ix_processor* processor, ix_process_info const* info, ix_error* error)
        {
            return guarded(error, IX_ERR_INTERNAL, [&] {
                auto* instance = reinterpret_cast<Instance*>(processor);
                useGpu(instance->gpu);
                instance->processor.process(info->tick,
                    get<Params>(info->params),
                    get<Values>(info->values),
                    Inputs{info->inputs, Processor::inputs},
                    Outputs{info->outputs, Processor::outputs},
                    native(info->stream));
            });
        }

        static void readStatus(ix_processor* processor, void* status)
        {
            if constexpr (hasStatus)
            {
                reinterpret_cast<Instance*>(processor)->processor.readStatus(*static_cast<Status*>(status));
            }
        }

        static void destroy(ix_processor* processor)
        {
            delete reinterpret_cast<Instance*>(processor);
        }

    public:
        static constexpr ix_processor_type type(char const* name)
        {
            return {
                .name = name,
                .inputs = std::data(Processor::inputs),
                .input_count = std::size(Processor::inputs),
                .outputs = std::data(Processor::outputs),
                .output_count = std::size(Processor::outputs),
                .config_size = sizeOf<Config>,
                .params_size = sizeOf<Params>,
                .values_size = sizeOf<Values>,
                .status_size = sizeOf<Status>,
                .create = create,
                .process = process,
                .read_status = hasStatus ? readStatus : nullptr,
                .destroy = destroy,
            };
        }
    };
}
