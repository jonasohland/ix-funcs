#pragma once

#include <algorithm>
#include <array>
#include <concepts>
#include <cstddef>
#include <cstdint>
#include <tuple>

#include <ix/capi.h>
#include <ix/capi/guarded.hpp>
#include <ix/capi/media.hpp>
#include <ix/capi/slots.hpp>
#include <ix/capi/stream.hpp>
#include <ix/processor.hpp>

namespace ix::capi {
template <typename Data> constexpr std::size_t DATA_SIZE = sizeof(Data);

template <> inline constexpr std::size_t DATA_SIZE<None> = 0;

template <typename Data> Data const &unwrapData(void const *data) {
  static constexpr auto none = None{};
  if constexpr (std::same_as<Data, None>) {
    return none;
  } else {
    return *static_cast<Data const *>(data);
  }
}

// The C functions for a processor class.
template <Processor T> class ProcessorType {
  struct Instance {
    std::int32_t gpu;
    T processor;
  };

  static constexpr auto INPUTS = toC(T::inputs);
  static constexpr auto OUTPUTS = toC(T::outputs);

  static constexpr auto TABLES = [] {
    if constexpr (HasTables<T>) {
      return toC(T::tables);
    } else {
      return std::array<ix_table_slot, 0>{};
    }
  }();

  static constexpr auto ASSETS = [] {
    if constexpr (HasAssets<T>) {
      return toC(T::assets);
    } else {
      return std::array<ix_asset_slot, 0>{};
    }
  }();

  static constexpr auto HAS_STATUS = !std::same_as<typename T::Status, None>;

  static constexpr auto HAS_FINISH
      = requires(T processor) { processor.finish(); };

  static constexpr bool isSupported(Slot const &slot) {
    return slot.media == IX_MEDIA_VIDEO || slot.location == IX_LOCATION_HOST;
  }
  static_assert(std::ranges::all_of(T::inputs, isSupported)
                && std::ranges::all_of(T::outputs, isSupported));

  static Instance &unwrapInstance(ix_processor *processor) {
    return *reinterpret_cast<Instance *>(processor);
  }

  static auto tablesArgument(ix_process_info const &info) {
    if constexpr (HasTables<T>) {
      return std::tuple{Tables{T::tables, info.tables, info.tables_version}};
    } else {
      return std::tuple{};
    }
  }

  static auto assetsArgument(ix_process_info const &info) {
    if constexpr (HasAssets<T>) {
      return std::tuple{Assets{T::assets, info.assets}};
    } else {
      return std::tuple{};
    }
  }

  static auto streamArgument(ix_process_info const &info) {
    if constexpr (USES_GPU<T>) {
      return std::tuple<Stream &>{unwrap(info.stream)};
    } else {
      return std::tuple{};
    }
  }

  static void selectGpu([[maybe_unused]] std::int32_t gpu) {
    if constexpr (USES_GPU<T>) {
      useGpu(gpu);
    }
  }

  static ix_status create(void const *config, std::int32_t gpu,
                          ix_processor **processor, ix_error *error) {
    return guarded(error, IX_ERR_INTERNAL, [&] {
      selectGpu(gpu);
      *processor = reinterpret_cast<ix_processor *>(
          new Instance{gpu, T{unwrapData<typename T::Config>(config)}});
    });
  }

  static ix_status process(ix_processor *processor, ix_process_info const *info,
                           ix_error *error) {
    return guarded(error, IX_ERR_INTERNAL, [&] {
      auto &instance = unwrapInstance(processor);
      auto const &params = unwrapData<typename T::Params>(info->params);
      auto const &values = unwrapData<typename T::Values>(info->values);
      auto const optionalArguments
          = std::tuple_cat(tablesArgument(*info), assetsArgument(*info));
      auto const inputs = fromC(T::inputs, info->inputs);
      auto const outputs = fromC(T::outputs, info->outputs);
      auto const media = std::tuple{Inputs{inputs}, Outputs{outputs}};

      selectGpu(instance.gpu);
      if constexpr (USES_GPU<T> && !WAITS_FOR_INPUTS<T>) {
        for (auto const &input : inputs) {
          waitFor(unwrap(info->stream), input);
        }
      }
      std::apply(
          [&](auto &&...arguments) {
            instance.processor.process(info->tick, params, values,
                                       arguments...);
          },
          std::tuple_cat(optionalArguments, media, streamArgument(*info)));
    });
  }

  static ix_status finish(ix_processor *processor, ix_error *error) {
    auto hasInvalidInput = false;
    auto const status = guarded(error, IX_ERR_INTERNAL, [&] {
      if constexpr (HAS_FINISH) {
        auto &instance = unwrapInstance(processor);
        selectGpu(instance.gpu);
        try {
          instance.processor.finish();
        } catch (InvalidInput const &) {
          hasInvalidInput = true;
          throw;
        }
      }
    });
    return hasInvalidInput ? IX_ERR_INVALID_INPUT : status;
  }

  static void readStatus(ix_processor *processor, void *status) {
    if constexpr (HAS_STATUS) {
      unwrapInstance(processor).processor.readStatus(
          *static_cast<typename T::Status *>(status));
    }
  }

  static void destroy(ix_processor *processor) {
    delete &unwrapInstance(processor);
  }

public:
  static constexpr ix_processor_type make(char const *name) {
    return {
        .name = name,
        .inputs = INPUTS.data(),
        .input_count = INPUTS.size(),
        .outputs = OUTPUTS.data(),
        .output_count = OUTPUTS.size(),
        .tables = TABLES.data(),
        .table_count = TABLES.size(),
        .assets = ASSETS.data(),
        .asset_count = ASSETS.size(),
        .config_size = DATA_SIZE<typename T::Config>,
        .params_size = DATA_SIZE<typename T::Params>,
        .values_size = DATA_SIZE<typename T::Values>,
        .status_size = DATA_SIZE<typename T::Status>,
        .create = create,
        .process = process,
        .finish = HAS_FINISH ? finish : nullptr,
        .read_status = HAS_STATUS ? readStatus : nullptr,
        .destroy = destroy,
    };
  }
};
} // namespace ix::capi
