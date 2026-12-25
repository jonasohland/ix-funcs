#pragma once

#include <concepts>

#include <ix/assets.hpp>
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

    template<typename T>
    concept HasAssets = requires { T::assets; };

    // Calls the function with the arguments of process that depend on the slots of T.
    template<typename T, typename Function>
    constexpr decltype(auto) withOptional(Tables const& tables, Assets const& assets, Function&& function)
    {
        if constexpr (HasTables<T> && HasAssets<T>)
        {
            return function(tables, assets);
        }
        else if constexpr (HasTables<T>)
        {
            return function(tables);
        }
        else if constexpr (HasAssets<T>)
        {
            return function(assets);
        }
        else
        {
            return function();
        }
    }

    // Whether process has the additional arguments after the values.
    template<typename T, typename... Optional>
    concept HasProcess = requires(T processor,
        Tick const& tick,
        typename T::Params const& params,
        typename T::Values const& values,
        Optional const&... optional,
        Inputs in,
        Outputs out,
        Stream& stream) { processor.process(tick, params, values, optional..., in, out, stream); };

    // The processing of one loop. The class also has the members
    //
    //   static constexpr ix::Slot inputs[], outputs[];
    //   static constexpr ix::TableSlot tables[];  // only if it uses tables
    //   static constexpr ix::AssetSlot assets[];  // only if it uses assets
    //   void readStatus(Status&);  // only if Status is not None
    //
    // With tables, process has the argument Tables after the values, and with assets then Assets.
    // An exception in process ends the media function.
    template<typename T>
    concept Processor = std::constructible_from<T, typename T::Config const&> &&
        requires(T processor, typename T::Status& status) {
            T::inputs;
            T::outputs;
            requires (HasTables<T> && HasAssets<T> && HasProcess<T, Tables, Assets>) ||
                (HasTables<T> && !HasAssets<T> && HasProcess<T, Tables>) ||
                (!HasTables<T> && HasAssets<T> && HasProcess<T, Assets>) ||
                (!HasTables<T> && !HasAssets<T> && HasProcess<T>);
            requires std::same_as<typename T::Status, None> || requires { processor.readStatus(status); };
        };
}
