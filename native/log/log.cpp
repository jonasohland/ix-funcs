#include <ix/log.hpp>

#include <atomic>
#include <cstdio>
#include <mutex>

namespace ix::log
{
    namespace
    {
        constinit auto handlerStorage = Handler{};
        constinit auto handler = std::atomic<Handler const*>{nullptr};
        constinit auto mutex = std::mutex{};

        constexpr char const* LEVELS[] = {"ERROR", "WARN", "INFO", "DEBUG", "TRACE"};
    }

    void setHandler(Handler const& newHandler) noexcept
    {
        auto const lock = std::scoped_lock{mutex};
        if (handler.load(std::memory_order_relaxed) == nullptr)
        {
            handlerStorage = newHandler;
            handler.store(&handlerStorage, std::memory_order_release);
        }
    }

    bool enabledSlow(Site& site) noexcept
    {
        auto const* current = handler.load(std::memory_order_acquire);
        if (current == nullptr)
        {
            return site.level <= IX_LOG_LEVEL_INFO;
        }

        auto const lock = std::scoped_lock{mutex};
        if (__atomic_load_n(&site.interest, __ATOMIC_ACQUIRE) == IX_LOG_INTEREST_UNKNOWN)
        {
            current->registerSite(&site);
        }
        return __atomic_load_n(&site.interest, __ATOMIC_ACQUIRE) == IX_LOG_INTEREST_SOMETIMES;
    }

    void write(Site const& site, std::string_view message) noexcept
    {
        // A site without a call site was enabled before the handler was set.
        if (auto const* current = handler.load(std::memory_order_acquire); current != nullptr && site.callsite != nullptr)
        {
            current->write(&site, message.data(), message.size());
            return;
        }
        std::fprintf(stderr, "%s %s: %.*s\n", LEVELS[site.level], site.target, static_cast<int>(message.size()), message.data());
    }
}
