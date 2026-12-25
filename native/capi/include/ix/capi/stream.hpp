#pragma once

#include <ix/capi.h>
#include <ix/gpu.hpp>

namespace ix::capi
{
    inline ix_stream* wrap(Stream* stream)
    {
        return reinterpret_cast<ix_stream*>(stream);
    }

    inline Stream& unwrap(ix_stream* stream)
    {
        return *reinterpret_cast<Stream*>(stream);
    }
}
