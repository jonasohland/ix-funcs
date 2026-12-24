#pragma once

#include <cstdio>
#include <exception>
#include <new>

#include <ix/capi.h>

namespace ix::capi
{
    // Calls the function and converts exceptions to a status and a message.
    template<typename Function>
    ix_status guarded(ix_error* error, ix_status failure, Function&& function) noexcept
    {
        try
        {
            function();
            return IX_OK;
        }
        catch (std::bad_alloc const&)
        {
            std::snprintf(error->message, sizeof(error->message), "out of memory");
            return IX_ERR_OUT_OF_MEMORY;
        }
        catch (std::exception const& exception)
        {
            std::snprintf(error->message, sizeof(error->message), "%s", exception.what());
            return failure;
        }
        catch (...)
        {
            std::snprintf(error->message, sizeof(error->message), "unknown exception");
            return IX_ERR_INTERNAL;
        }
    }
}
