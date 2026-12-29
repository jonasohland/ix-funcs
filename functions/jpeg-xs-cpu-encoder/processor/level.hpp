#pragma once

#include <cstdint>

#include <ix/v1/media.native.h>

// Selects the level and the sublevel for the picture header, as in VSF TR-08.
// The result is the field Plev. Throws an exception if no level allows the
// format.
std::uint16_t selectLevel(ix_video_format const &format, float bitsPerPixel);
