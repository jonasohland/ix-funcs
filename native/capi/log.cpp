#include <ix/capi.h>
#include <ix/log.hpp>

void ix_log_set_handler(ix_log_handler const *handler) {
  ix::log::setHandler(
      {.registerSite = handler->register_site, .write = handler->write});
}
