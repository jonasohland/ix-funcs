// Log statements for the tests of ix-processor.

#include <string>

#include <ix/log.hpp>

extern "C" std::uint32_t ix_test_log()
{
    auto evaluated = std::uint32_t{0};
    IX_LOG_INFO("value {}", 42);
    IX_LOG_DEBUG("debug {}", ++evaluated);
    return evaluated;
}

extern "C" void ix_test_log_long()
{
    IX_LOG_WARN("{}", std::string(2000, 'x'));
}
