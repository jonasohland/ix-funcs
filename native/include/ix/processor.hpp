#pragma once

#include <algorithm>
#include <concepts>
#include <stdexcept>

#include <ix/assets.hpp>
#include <ix/media.hpp>
#include <ix/stream.hpp>
#include <ix/tables.hpp>

namespace ix {
// For processors without parameters, values or status.
struct None {};

// Is thrown by finish if an input could not be used, for example a damaged
// codestream. The loop commits the outputs as invalid and continues.
struct InvalidInput : std::runtime_error {
  using std::runtime_error::runtime_error;
};

template <typename T>
concept HasTables = requires { T::tables; };

template <typename T>
concept HasAssets = requires { T::assets; };

// Whether an input, output or asset is on the GPU.
template <typename T>
inline constexpr bool USES_GPU = [] {
  auto const isGpu
      = [](auto const &slot) { return slot.location == IX_LOCATION_GPU; };
  auto result = std::ranges::any_of(T::inputs, isGpu)
                || std::ranges::any_of(T::outputs, isGpu);
  if constexpr (HasAssets<T>) {
    result = result || std::ranges::any_of(T::assets, isGpu);
  }
  return result;
}();

// Whether process calls waitFor for each input before it uses the frame. The
// others are called after the stream waits for all inputs.
template <typename T>
inline constexpr bool WAITS_FOR_INPUTS = [] {
  if constexpr (requires { T::waitsForInputs; }) {
    return T::waitsForInputs;
  } else {
    return false;
  }
}();

// Whether process has the additional arguments after the values.
template <typename T, typename... Optional>
concept HasProcess
    = requires(T processor, Tick const &tick, typename T::Params const &params,
               typename T::Values const &values, Optional const &...optional,
               Inputs in, Outputs out, Stream &stream) {
        requires(USES_GPU<T> && requires {
                  processor.process(tick, params, values, optional..., in, out,
                                    stream);
                }) || (!USES_GPU<T> && requires {
                  processor.process(tick, params, values, optional..., in, out);
                });
      };

// The processing of one loop. The class also has the members
//
//   static constexpr ix::Slot inputs[], outputs[];
//   static constexpr ix::TableSlot tables[];  // only if it uses tables
//   static constexpr ix::AssetSlot assets[];  // only if it uses assets
//   static constexpr bool waitsForInputs;  // optional, see WAITS_FOR_INPUTS
//   void readStatus(Status&);  // only if Status is not None
//   void finish();  // optional, called after the work of process has finished
//                   // and before the outputs are committed. Does not block.
//                   // Can throw InvalidInput
//
// With tables, process has the argument Tables after the values, and with
// assets then Assets. A processor that only uses the host has no argument
// Stream, and the function does not need CUDA. An exception in process ends the
// media function.
template <typename T>
concept Processor
    = std::constructible_from<T, typename T::Config const &>
      && requires(T processor, typename T::Status &status) {
           T::inputs;
           T::outputs;
           requires(HasTables<T> && HasAssets<T>
                    && HasProcess<T, Tables, Assets>)
                       || (HasTables<T> && !HasAssets<T>
                           && HasProcess<T, Tables>)
                       || (!HasTables<T> && HasAssets<T>
                           && HasProcess<T, Assets>)
                       || (!HasTables<T> && !HasAssets<T> && HasProcess<T>);
           requires std::same_as<typename T::Status, None>
                        || requires { processor.readStatus(status); };
         };
} // namespace ix
