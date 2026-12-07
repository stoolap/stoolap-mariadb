cmake_minimum_required(VERSION 3.16)
project(stoolap_mariadb CXX)

list(APPEND CMAKE_MODULE_PATH "${CMAKE_SOURCE_DIR}/cmake")

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)

# Default to Release. The bridge does enough small-allocation / Field /
# string work per row that an unoptimized -O0 plugin can run several times
# slower than the same code at -O3, which would silently make stoolap look
# slower than it is in benchmarks. Pass `-DCMAKE_BUILD_TYPE=Debug` to
# override for development.
if(NOT CMAKE_BUILD_TYPE AND NOT CMAKE_CONFIGURATION_TYPES)
    set(CMAKE_BUILD_TYPE Release CACHE STRING
        "Default build type" FORCE)
    set_property(CACHE CMAKE_BUILD_TYPE PROPERTY STRINGS
        Debug Release RelWithDebInfo MinSizeRel)
endif()

# ---------------------------------------------------------------------------
# Inputs
#
# MariaDB_ROOT    MariaDB install prefix. MARIADB_PREFIX is accepted as a
#                 backwards-compatible alias.
# STOOLAP_DIR     Optional: a local stoolap checkout to build against
#                 instead of the crates.io release rust/Cargo.toml names.
# ---------------------------------------------------------------------------

find_package(MariaDB REQUIRED)
set(MARIADB_PREFIX "${MariaDB_ROOT}")
set(MARIADB_INCLUDE_DIRS ${MariaDB_INCLUDE_DIRS})
set(MARIADB_PLUGIN_DIR "${MariaDB_PLUGIN_DIR}")
message(STATUS "MariaDB prefix: ${MARIADB_PREFIX}")

# ---------------------------------------------------------------------------
# The engine: rust/ is the plugin's Rust crate, which links stoolap as a
# Rust crate and is linked into ha_stoolap.so as a static library.
# ---------------------------------------------------------------------------

find_program(CARGO cargo REQUIRED)
set(RUST_TARGET_DIR "${CMAKE_BINARY_DIR}/rust-target")
set(RUST_STATICLIB
    "${RUST_TARGET_DIR}/release/${CMAKE_STATIC_LIBRARY_PREFIX}stoolap_mariadb${CMAKE_STATIC_LIBRARY_SUFFIX}")
set(CARGO_ARGS build --release --manifest-path "${CMAKE_SOURCE_DIR}/rust/Cargo.toml"
    --target-dir "${RUST_TARGET_DIR}")
# A PATH cache entry: a relative -DSTOOLAP_DIR becomes absolute against
# the directory cmake ran in, not rust/ where cargo runs.
set(STOOLAP_DIR "" CACHE PATH "Local stoolap checkout to build against")
if(STOOLAP_DIR)
    message(STATUS "stoolap: local checkout ${STOOLAP_DIR}")
    list(APPEND CARGO_ARGS --config
        "patch.crates-io.stoolap.path='${STOOLAP_DIR}'")
else()
    message(STATUS "stoolap: crates.io release (rust/Cargo.toml)")
endif()
# Always runs: cargo decides what is out of date.
add_custom_target(stoolap_mariadb_rust ALL
    COMMAND ${CARGO} ${CARGO_ARGS}
    BYPRODUCTS "${RUST_STATICLIB}"
    WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}/rust"
    COMMENT "Building the Rust crate (cargo)"
    USES_TERMINAL
    VERBATIM)
add_library(stoolap_mariadb_rs STATIC IMPORTED)
set_target_properties(stoolap_mariadb_rs PROPERTIES
    IMPORTED_LOCATION "${RUST_STATICLIB}")
add_dependencies(stoolap_mariadb_rs stoolap_mariadb_rust)

# ---------------------------------------------------------------------------
# Compile flags expected by MariaDB plugin headers
# ---------------------------------------------------------------------------

add_compile_definitions(
    MYSQL_DYNAMIC_PLUGIN
    HAVE_CONFIG_H
    DBUG_OFF      # match release-build server: no _db_keyword_ etc.
    NDEBUG
)

if(CMAKE_CXX_COMPILER_ID MATCHES "GNU|Clang|AppleClang")
    add_compile_options(
        -fno-strict-aliasing
        -Wall
        -Wno-unused-parameter
    )
endif()

# ---------------------------------------------------------------------------
# Plugin target: ha_stoolap.so
# ---------------------------------------------------------------------------

add_library(ha_stoolap MODULE
    src/ha_stoolap.cc
    src/ha_stoolap_select.cc
    src/stoolap_sqlgen.cc
    src/stoolap_bridge.cc
    src/stoolap_thd_context.cc
    src/stoolap_thd_inspect.cc
)

# sql_class.h needs the wsrep-lib / wsrep-API headers (the `wsrep::` C++
# types live in a repo MariaDB pulls as a submodule). A header tree made by
# scripts/server-headers.sh, MariaDB's own packages and Homebrew's current
# ones carry the server's own; a header tree without them falls back to
# the copy of 11.4.13's vendored under third_party/ (see its README.md).
list(GET MARIADB_INCLUDE_DIRS -1 _mariadb_private)
if(EXISTS "${_mariadb_private}/wsrep/client_service.hpp")
    set(WSREP_INCLUDE_DIRS)
    message(STATUS "wsrep headers: the server's own")
else()
    set(WSREP_INCLUDE_DIRS
        "${CMAKE_SOURCE_DIR}/third_party/wsrep-lib/include"
        "${CMAKE_SOURCE_DIR}/third_party/wsrep-API")
    message(STATUS "wsrep headers: vendored (third_party/)")
endif()

find_file(MARIADB_MYSQL_VERSION_H mysql_version.h
    PATHS ${MARIADB_INCLUDE_DIRS} NO_DEFAULT_PATH)
if(NOT MARIADB_MYSQL_VERSION_H)
    message(FATAL_ERROR "mysql_version.h not found in ${MARIADB_INCLUDE_DIRS}")
endif()
file(STRINGS "${MARIADB_MYSQL_VERSION_H}" _mariadb_version_line
    REGEX "^#define[ \t]+MYSQL_VERSION_ID[ \t]+[0-9]+")
string(REGEX MATCH "[0-9]+$" MARIADB_VERSION_ID "${_mariadb_version_line}")
message(STATUS "MariaDB version id: ${MARIADB_VERSION_ID}")
math(EXPR _mariadb_series "${MARIADB_VERSION_ID} / 100")
# The exact server version the plugin loads into (a storage engine loads
# only into the version it was built for): release packages are named by it
math(EXPR _mariadb_major "${MARIADB_VERSION_ID} / 10000")
math(EXPR _mariadb_minor "${MARIADB_VERSION_ID} / 100 % 100")
math(EXPR _mariadb_patch "${MARIADB_VERSION_ID} % 100")
file(WRITE "${CMAKE_BINARY_DIR}/mariadb-version.txt"
    "${_mariadb_major}.${_mariadb_minor}.${_mariadb_patch}\n")
if(NOT _mariadb_series EQUAL 1104 AND NOT _mariadb_series EQUAL 1108)
    message(WARNING
        "MariaDB 11.4.x and 11.8.x are supported (found ${MARIADB_VERSION_ID})")
endif()
# The vendored wsrep-lib (5eeef40, pinned from 11.4.13 and 11.8.9 on)
# declares the pure virtual client_service::notify_state_change(), which
# those servers override and older ones (7010f0a) don't implement
if(WSREP_INCLUDE_DIRS AND
   ((_mariadb_series EQUAL 1104 AND MARIADB_VERSION_ID VERSION_GREATER_EQUAL 110413) OR
    (_mariadb_series EQUAL 1108 AND MARIADB_VERSION_ID VERSION_GREATER_EQUAL 110809)))
    target_compile_definitions(ha_stoolap PRIVATE
        WSREP_LIB_HAS_NOTIFY_STATE_CHANGE)
endif()

# The plugin's release is rust/Cargo.toml's version: the string MariaDB
# shows as PLUGIN_AUTH_VERSION, and the number it shows as PLUGIN_VERSION,
# which it reads as major in the high byte and minor in the low one
file(STRINGS "${CMAKE_SOURCE_DIR}/rust/Cargo.toml" _plugin_version_line
    REGEX "^version = \"[0-9]+\\.[0-9]+\\.[0-9]+\"" LIMIT_COUNT 1)
string(REGEX MATCH "([0-9]+)\\.([0-9]+)\\.([0-9]+)" STOOLAP_PLUGIN_VERSION
    "${_plugin_version_line}")
math(EXPR _plugin_version_num "${CMAKE_MATCH_1} * 256 + ${CMAKE_MATCH_2}")
message(STATUS "Plugin version: ${STOOLAP_PLUGIN_VERSION}")
target_compile_definitions(ha_stoolap PRIVATE
    STOOLAP_PLUGIN_VERSION="${STOOLAP_PLUGIN_VERSION}"
    STOOLAP_PLUGIN_VERSION_NUM=${_plugin_version_num})

target_include_directories(ha_stoolap PRIVATE
    ${WSREP_INCLUDE_DIRS}
    ${MARIADB_INCLUDE_DIRS}
    "${CMAKE_SOURCE_DIR}/rust/include"
    src
)

add_dependencies(ha_stoolap stoolap_mariadb_rust)
# The system libraries Rust's std needs (rustc --print native-static-libs).
if(APPLE)
    target_link_libraries(ha_stoolap PRIVATE stoolap_mariadb_rs
        iconv "-framework CoreFoundation" c m)
    target_link_options(ha_stoolap PRIVATE -Wl,-dead_strip)
else()
    target_link_libraries(ha_stoolap PRIVATE stoolap_mariadb_rs
        gcc_s util rt pthread m dl c)
    target_link_options(ha_stoolap PRIVATE -Wl,--gc-sections)
endif()

set_target_properties(ha_stoolap PROPERTIES
    PREFIX ""
    OUTPUT_NAME "ha_stoolap"
)

if(APPLE)
    set_target_properties(ha_stoolap PROPERTIES
        SUFFIX ".so"
    )
    # Server symbols (handler, sql_print_*, etc.) are resolved by mariadbd at
    # dlopen() time; defer them past static link.
    target_link_options(ha_stoolap PRIVATE -undefined dynamic_lookup)
    # Re-sign with an explicit ad-hoc codesign. ld's "linker-signed" cdhash
    # (flags=0x20002) is rejected by macOS 26.x at dlopen with SIGKILL "Code
    # Signature Invalid"; only an explicit `codesign --sign -` adhoc
    # (flags=0x2) loads cleanly. Strip first to drop the linker hash, then
    # resign so the cdhash is recomputed.
    add_custom_command(TARGET ha_stoolap POST_BUILD
        COMMAND codesign --remove-signature $<TARGET_FILE:ha_stoolap>
        COMMAND codesign --sign - $<TARGET_FILE:ha_stoolap>
        COMMENT "Re-signing plugin with adhoc codesign (macOS dyld requirement)"
        VERBATIM
    )
else()
    # Defer ALL unresolved server symbols (handler::ha_thd, sql_print_*,
    # thd_test_options, my_free, etc.) to dlopen() time inside mariadbd.
    # `ignore-in-shared-libs` only relaxes symbols imported via -lfoo
    # entries; the server symbols are referenced directly from our .o
    # files and need `ignore-all` to skip the link-time check. Modern
    # Ubuntu's default linker policy is --no-undefined for shared
    # modules, which surfaces these as link errors without this flag.
    target_link_options(ha_stoolap PRIVATE -Wl,--unresolved-symbols=ignore-all)
endif()

# ---------------------------------------------------------------------------
# Optional install target: copies the plugin into MariaDB's plugin_dir.
# Defaults to mariadb_config --plugindir.
# ---------------------------------------------------------------------------

if(MARIADB_PLUGIN_DIR)
    message(STATUS "Plugin dir (install target): ${MARIADB_PLUGIN_DIR}")
    install(TARGETS ha_stoolap LIBRARY DESTINATION "${MARIADB_PLUGIN_DIR}")
endif()
