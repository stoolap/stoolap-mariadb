#!/bin/sh
# Makes the private MariaDB server headers a storage engine is built against
# (handler.h, sql_class.h, ...) from the server's source, for a server whose
# dev package leaves them out (Ubuntu's and Debian's libmariadbd-dev do).
#
#   scripts/server-headers.sh SOURCE_DIR PREFIX [CMAKE_ARGS...]
#
# SOURCE_DIR is the server's source tree, unpacked, at the exact version of
# the server the plugin will load into: a storage engine loads only into
# the server version it was built for. Take the distribution's own source
# package where there is one (its patches applied), or MariaDB's tarball.
# CMAKE_ARGS are passed to the configure step: give the distribution's
# configure options where they change the server's layout, and
# -DCMAKE_INSTALL_PREFIX when the server is not installed under /usr.
#
# Only the configure step and two small header generators run; the server
# itself is not built. The headers land under PREFIX/include/mariadb, and
# the plugin is configured with
#   cmake -S . -B build -DMariaDB_INCLUDE_DIR=PREFIX/include/mariadb/server/private
set -eu

if [ $# -lt 2 ]; then
    sed -n '2,19p' "$0" | sed 's/^# \{0,1\}//'
    exit 2
fi
src=$(cd "$1" && pwd)
prefix=$2
shift 2
build="$prefix/.build"

cmake -S "$src" -B "$build" -DBUILD_CONFIG=mysql_release \
    -DCMAKE_BUILD_TYPE=RelWithDebInfo -DINSTALL_LAYOUT=DEB \
    -DCMAKE_INSTALL_PREFIX=/usr "$@"
cmake --build "$build" --target GenError GenServerSource
for dir in include sql; do
    cmake -DCMAKE_INSTALL_COMPONENT=Development \
        -DCMAKE_INSTALL_PREFIX="$prefix" -P "$build/$dir/cmake_install.cmake"
done

# sql_class.h needs the wsrep-lib headers the server pins, which no
# component installs
private="$prefix/include/mariadb/server/private"
cp -R "$src/wsrep-lib/include/wsrep" "$private/"
cp "$src"/wsrep-lib/wsrep-API/v26/*.h "$private/"
rm -rf "$build"

grep -h MYSQL_VERSION_ID "$prefix/include/mariadb/server/mysql_version.h"
echo "cmake -S . -B build -DMariaDB_INCLUDE_DIR=$private"
