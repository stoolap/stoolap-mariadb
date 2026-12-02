# Finds MariaDB server-internal headers needed to build a storage engine:
# the "private" ones (handler.h, sql_class.h, ...), which some distribution
# dev packages leave out (see README, "Server headers").
#
# Probe order:
#   1. MariaDB_INCLUDE_DIR: the directory holding handler.h itself
#   2. MariaDB_ROOT (MARIADB_PREFIX is accepted too): a prefix with
#      include/mysql/server/private or include/mariadb/server/private
#   3. Homebrew ARM / Intel mariadb@11.4 and mariadb@11.8
#   4. /usr, in either layout (Debian/Ubuntu, Red Hat/Fedora)
#
# Exports:
#   MariaDB_FOUND
#   MariaDB_ROOT
#   MariaDB_INCLUDE_DIRS
#   MariaDB_PLUGIN_DIR
#   MariaDB_CONFIG

include(FindPackageHandleStandardArgs)

if(DEFINED MariaDB_INCLUDE_DIR)
    if(NOT EXISTS "${MariaDB_INCLUDE_DIR}/handler.h")
        message(FATAL_ERROR
            "MariaDB_INCLUDE_DIR=${MariaDB_INCLUDE_DIR} holds no handler.h")
    endif()
    get_filename_component(_server "${MariaDB_INCLUDE_DIR}" DIRECTORY)
    set(MariaDB_FOUND TRUE)
    if(NOT DEFINED MariaDB_ROOT)
        get_filename_component(MariaDB_ROOT "${_server}/../../.." ABSOLUTE)
    endif()
    set(MariaDB_INCLUDE_DIRS "${_server}" "${MariaDB_INCLUDE_DIR}")
endif()

set(_MariaDB_ROOT_CANDIDATES)
if(DEFINED MariaDB_ROOT)
    list(APPEND _MariaDB_ROOT_CANDIDATES "${MariaDB_ROOT}")
endif()
if(DEFINED MARIADB_PREFIX)
    # Backwards-compatible alias for existing build scripts. Prefer
    # -DMariaDB_ROOT= for new callers, but do not warn yet.
    list(APPEND _MariaDB_ROOT_CANDIDATES "${MARIADB_PREFIX}")
endif()
list(APPEND _MariaDB_ROOT_CANDIDATES
    "/opt/homebrew/opt/mariadb@11.4"
    "/usr/local/opt/mariadb@11.4"
    "/opt/homebrew/opt/mariadb@11.8"
    "/usr/local/opt/mariadb@11.8"
    "/usr"
)

foreach(_root IN LISTS _MariaDB_ROOT_CANDIDATES)
    foreach(_layout mysql mariadb)
        set(_server "${_root}/include/${_layout}/server")
        if(NOT MariaDB_FOUND AND EXISTS "${_server}/private/handler.h")
            set(MariaDB_FOUND TRUE)
            set(MariaDB_ROOT "${_root}")
            set(MariaDB_INCLUDE_DIRS "${_server}" "${_server}/private")
        endif()
    endforeach()
endforeach()

find_program(MariaDB_CONFIG
    NAMES mariadb_config mysql_config
    HINTS "${MariaDB_ROOT}/bin" /opt/homebrew/opt/mariadb@11.4/bin
          /usr/local/opt/mariadb@11.4/bin /opt/homebrew/opt/mariadb@11.8/bin
          /usr/local/opt/mariadb@11.8/bin /opt/homebrew/bin /usr/local/bin
)

if(MariaDB_CONFIG)
    if(NOT MariaDB_FOUND)
        execute_process(COMMAND "${MariaDB_CONFIG}" --prefix
                        OUTPUT_VARIABLE _mariadb_config_prefix
                        OUTPUT_STRIP_TRAILING_WHITESPACE)
        foreach(_layout mysql mariadb)
            set(_server "${_mariadb_config_prefix}/include/${_layout}/server")
            if(NOT MariaDB_FOUND AND EXISTS "${_server}/private/handler.h")
                set(MariaDB_FOUND TRUE)
                set(MariaDB_ROOT "${_mariadb_config_prefix}")
                set(MariaDB_INCLUDE_DIRS "${_server}" "${_server}/private")
            endif()
        endforeach()
    endif()
endif()

# The server's plugin directory. mariadb_config reports the client
# library's on Debian and Ubuntu, so it is asked last.
foreach(_plugin_dir
        "${MariaDB_ROOT}/lib/plugin"
        "/usr/lib/mysql/plugin"
        "/usr/lib64/mysql/plugin"
        "/usr/lib/mariadb/plugin"
        "/usr/lib64/mariadb/plugin")
    if(NOT MariaDB_PLUGIN_DIR AND EXISTS "${_plugin_dir}")
        set(MariaDB_PLUGIN_DIR "${_plugin_dir}")
    endif()
endforeach()
if(NOT MariaDB_PLUGIN_DIR AND MariaDB_CONFIG)
    execute_process(COMMAND "${MariaDB_CONFIG}" --plugindir
                    OUTPUT_VARIABLE MariaDB_PLUGIN_DIR
                    OUTPUT_STRIP_TRAILING_WHITESPACE
                    ERROR_QUIET)
endif()

find_package_handle_standard_args(MariaDB
    REQUIRED_VARS MariaDB_ROOT MariaDB_INCLUDE_DIRS
    FAIL_MESSAGE
        "Could not find MariaDB's private server headers (handler.h). Set -DMariaDB_INCLUDE_DIR=/path/to/server/private, or -DMariaDB_ROOT=/prefix with include/{mysql,mariadb}/server/private. scripts/server-headers.sh makes them from the server's source.")

mark_as_advanced(MariaDB_CONFIG MariaDB_PLUGIN_DIR)
