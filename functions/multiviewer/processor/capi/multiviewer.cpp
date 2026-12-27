#include "multiviewer.h"

#include <ix/capi/processor.hpp>

#include "../multiviewer.hpp"

ix_processor_type const *ix_multiviewer() {
  static constexpr auto type
      = ix::capi::ProcessorType<Multiviewer>::make("multiviewer");
  return &type;
}
