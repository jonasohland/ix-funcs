#pragma once

#include <cstddef>
#include <format>
#include <iterator>
#include <string_view>
#include <utility>

#include <ix/types.h>

// Log statements with the syntax of std::format:
//
//   IX_LOG_INFO("created for {}x{}", width, height);
//
// The arguments are only evaluated if the statement is enabled. The message is formatted
// in a buffer on the stack, and the part after 1024 bytes is cut off.
#define IX_LOG_ERROR(...) IX_LOG(IX_LOG_LEVEL_ERROR, __VA_ARGS__)
#define IX_LOG_WARN(...) IX_LOG(IX_LOG_LEVEL_WARN, __VA_ARGS__)
#define IX_LOG_INFO(...) IX_LOG(IX_LOG_LEVEL_INFO, __VA_ARGS__)
#define IX_LOG_DEBUG(...) IX_LOG(IX_LOG_LEVEL_DEBUG, __VA_ARGS__)
#define IX_LOG_TRACE(...) IX_LOG(IX_LOG_LEVEL_TRACE, __VA_ARGS__)

// The target is set for each library in CMake.
#ifndef IX_LOG_TARGET
#define IX_LOG_TARGET "ix_native"
#endif

#define IX_LOG(level, ...)                                                                              \
    do                                                                                                  \
    {                                                                                                   \
        static constinit auto ixLogSite =                                                               \
            ix_log_site{IX_LOG_TARGET, __FILE__, __LINE__, level, IX_LOG_INTEREST_UNKNOWN, nullptr};    \
        if (::ix::log::enabled(ixLogSite))                                                              \
        {                                                                                               \
            ::ix::log::print(ixLogSite, __VA_ARGS__);                                                   \
        }                                                                                               \
    }                                                                                                   \
    while (false)

namespace ix::log
{
    using Site = ix_log_site;

    struct Handler
    {
        // Sets the interest of the site, and changes it later if the configuration changes.
        void (*registerSite)(Site* site);
        void (*write)(Site const* site, char const* message, std::size_t length);
    };

    // Can be called once. Without a handler, messages are written to stderr up to level info.
    void setHandler(Handler const& handler) noexcept;

    // Registers the site if necessary.
    bool enabledSlow(Site& site) noexcept;

    void write(Site const& site, std::string_view message) noexcept;

    inline bool enabled(Site& site) noexcept
    {
        auto const interest = __atomic_load_n(&site.interest, __ATOMIC_ACQUIRE);
        return interest != IX_LOG_INTEREST_NEVER && (interest != IX_LOG_INTEREST_UNKNOWN || enabledSlow(site));
    }

    template<typename... Args>
    void print(Site const& site, std::format_string<Args...> format, Args&&... args) noexcept
    {
        char buffer[1024];
        try
        {
            auto const end = std::format_to_n(buffer, std::size(buffer), format, std::forward<Args>(args)...).out;
            write(site, {buffer, end});
        }
        catch (...)
        {
            write(site, "a log message could not be formatted");
        }
    }
}
