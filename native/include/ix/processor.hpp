#pragma once

#include <concepts>

#include <ix/gpu.hpp>
#include <ix/media.hpp>

namespace ix
{
    // For processors without parameters, values or status.
    struct None
    {};

    // The processing of one loop. The class also has the members
    //
    //   static constexpr ix::Slot inputs[], outputs[];
    //   void readStatus(Status&);  // only if Status is not None
    //
    // An exception in process ends the media function.
    template<typename T>
    concept Processor = std::constructible_from<T, typename T::Config const&> &&
        requires(T processor,
            Tick const& tick,
            typename T::Params const& params,
            typename T::Values const& values,
            typename T::Status& status,
            Inputs in,
            Outputs out,
            Stream& stream) {
            T::inputs;
            T::outputs;
            processor.process(tick, params, values, in, out, stream);
            requires std::same_as<typename T::Status, None> || requires { processor.readStatus(status); };
        };
}
