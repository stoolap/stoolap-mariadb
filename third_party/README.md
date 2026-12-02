# Vendored upstream headers

These headers were vendored when Homebrew's MariaDB 11.4 shipped the
server-side headers without the `wsrep` dev headers that `sql_class.h`
(and the entire `select_handler.h` include cascade) transitively
requires. They are a fallback now: the build uses them only for a header
tree without the server's own.

## wsrep-lib/

Source: <https://github.com/codership/wsrep-lib> commit
`5eeef4009d52455c44b607e852cb23fbb6e84c99` (the commit pinned by MariaDB
11.4.13 and 11.8.9 onwards).

License: GPL-2.0 (see `wsrep-lib/COPYING` and `wsrep-lib/LICENSE`).

Local patch: `client_service.hpp` declares the pure virtual
`notify_state_change()` (new in this commit) only under
`WSREP_LIB_HAS_NOTIFY_STATE_CHANGE`, which `CMakeLists.txt` defines for
MariaDB 11.4.13+ and 11.8.9+. MariaDB 11.4.10 - 11.4.12 and 11.8.6 - 11.8.8
pin wsrep-lib `7010f0a`, which lacks it; their `Wsrep_client_service`
doesn't implement it and would otherwise become abstract.

The vendored copy is used only where the server's own wsrep headers are
not found beside its private headers. MariaDB's own packages, Homebrew's
current `mariadb@11.4` and `mariadb@11.8` (11.4.14 and 11.8.10 in CI) and
a header tree made by `scripts/server-headers.sh` all carry them, so no
build CI runs uses the vendored copy.

Only the public `include/wsrep/*.hpp` files are vendored. Source files,
tests, and CMake glue are not.

## wsrep-API/

Source: <https://github.com/codership/wsrep-API> commit
`65608d3f503ba9f4c170fc4e01c539be9fafd46c` (the commit pinned by
wsrep-lib at the version above).

License: GPL-2.0-only (see `wsrep-API/COPYING`). The current upstream
distribution headers carry the same GPL-2.0 notice as wsrep-lib.

Only the public `*.h` files are vendored.

## Why vendor?

These headers are ABI-stable enough that the plugin's `select_handler`
subclass compiles against the brewed server's binary without surprises,
and avoiding a build-time clone keeps the build offline-friendly.
