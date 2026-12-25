#pragma once

#include <concepts>

#include <ix/gpu.hpp>
#include <ix/media.hpp>
#include <ix/tables.hpp>

namespace ix
{
    // For processors without parameters, values or status.
    struct None
    {};

    template<typename T>
    concept HasTables = requires { T::tables; };

    // The processing of one loop. The class also has the members
    //
    //   static constexpr ix::Slot inputs[], outputs[];
    //   static constexpr ix::TableSlot tables[];  // only if it uses tables
    //   void readStatus(Status&);  // only if Status is not None
    //
    // With tables, process has the argument Tables after the values.
    // An exception in process ends the media function.
    template<typename T>
    concept Processor = std::constructible_from<T, typename T::Config const&> &&
        requires(T processor,
            Tick const& tick,
            typename T::Params const& params,
            typename T::Values const& values,
            typename T::Status& status,
            Inputs in,
            Tables tables,
            Outputs out,
            Stream& stream) {
            T::inputs;
            T::outputs;
            requires (HasTables<T> && requires { processor.process(tick, params, values, tables, in, out, stream); }) ||
                (!HasTables<T> && requires { processor.process(tick, params, values, in, out, stream); });
            requires std::same_as<typename T::Status, None> || requires { processor.readStatus(status); };
        };
}
