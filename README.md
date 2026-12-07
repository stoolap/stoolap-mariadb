# stoolap-mariadb

[![CI](https://github.com/stoolap/stoolap-mariadb/actions/workflows/ci.yml/badge.svg)](https://github.com/stoolap/stoolap-mariadb/actions/workflows/ci.yml)

A MariaDB storage engine plugin (`ha_stoolap.so`), for MariaDB 11.4 and
11.8, backed by
[Stoolap](https://github.com/stoolap/stoolap), an embedded SQL engine
written in Rust. `CREATE TABLE ... ENGINE=STOOLAP` stores a table in
Stoolap; MariaDB's parser, optimizer, protocol and tools stay in front
of it.

Two things make it fast:
- **Whole statements run in Stoolap.** SELECTs, derived tables, set
  operations, UPDATE and DELETE are written as Stoolap SQL from MariaDB's
  parsed Item tree and run by Stoolap's executor. A construct with no
  exact Stoolap equivalent is not guessed at: the statement stays with
  MariaDB.
- **Row access goes below SQL.** The handler's scans, key lookups and
  writes go through the plugin's Rust crate (`rust/`) straight to
  Stoolap's table handles, and rows are decoded into MariaDB's record
  format in Rust, with no SQL parse or plan per call.

The aim is InnoDB's behaviour, not just its syntax: results, errors,
affected-row counts and constraint checks should match. The remaining
differences are listed under [Known differences](#known-differences),
most with a scenario in `tests/diff/` that fails once it is fixed.

## Status

Alpha (`MariaDB_PLUGIN_MATURITY_ALPHA`). MariaDB 11.4 and 11.8; the
build warns on any other series.

CI builds and runs the suite against the current MariaDB 11.4 and 11.8
releases on Ubuntu (MariaDB's repository) and macOS (Homebrew), and
against Ubuntu 26.04's own MariaDB 11.8 with the server headers made from
its source package ([Server headers](#server-headers)). Each runs twice:
on the in-memory DSN and on persistent `file://` storage (23 case files,
about 1,150 assertions each). The suite
includes a differential harness that runs every `tests/diff/*.sql`
scenario on STOOLAP and on InnoDB and compares each statement's rows,
errno and affected-row count, and a restart test that stops and kills
its own server on `file://` storage and checks what survives.

## Architecture

```
                 +----------------------------------+
                 |        mariadbd (GPL-2.0)        |
                 |  parser / optimizer / handler    |
                 +----------------+-----------------+
                                  | INSTALL PLUGIN (dlopen)
                                  v
                 +----------------------------------+
                 |   ha_stoolap.so (Apache-2.0)     |
                 |                                  |
                 |  src/  C++ shims over MariaDB    |
                 |    ha_stoolap.cc     handler     |
                 |    ha_stoolap_select pushdown,   |
                 |                      direct DML  |
                 |    stoolap_sqlgen    Item tree   |
                 |                      -> SQL      |
                 |                |  C ABI          |
                 |                v  (rust/include) |
                 |  rust/  the plugin's crate:      |
                 |    reads, writes, DDL, errors    |
                 |    stoolap crate, linked in      |
                 +----------------------------------+
```

The C++ side is kept to what needs MariaDB's types; logic that does not
lives in the Rust crate. Design notes live in block comments next to the
code they explain.

### Source layout

```
CMakeLists.txt              Build glue: finds MariaDB's headers, builds rust/
                            with cargo and links it in, sets ABI flags,
                            wires the vendored third_party/ headers.
rust/                       The plugin's Rust crate (static library), with
                            the Stoolap release from crates.io that
                            rust/Cargo.toml names as a dependency. Its C
                            ABI is rust/include/stoolap_mariadb.h.
  src/session.rs            One plugin session: its executor and open
                            transaction, shared by SQL and direct access.
  src/read.rs, key.rs       Scans and key lookups on table handles; key
                            bounds into conditions.
  src/record.rs             Rows straight between Stoolap and a MariaDB
                            record buffer.
  src/write.rs              Inserts (batched, UNIQUE checked per batch),
                            updates and deletes by row id.
  src/sql_write.rs          Writes through SQL, for tables a FOREIGN KEY
                            names.
  src/ddl.rs                CREATE TABLE / indexes / FOREIGN KEYs from
                            MariaDB's definitions; DROP with its checks.
  src/ffi/                  The C functions, and error classes taken from
                            Stoolap's error values (ffi/error.rs).
src/
  ha_stoolap.{h,cc}         The handler: row access, indexes, DDL,
                            transactions, direct DML hooks, system and
                            status variables.
  ha_stoolap_select.{h,cc}  select_handler / derived_handler / unit handler
                            factories and the direct UPDATE / DELETE path.
  stoolap_sqlgen.{h,cc}     Stoolap SQL from MariaDB's Item tree: SELECT,
                            set operations, derived tables, UPDATE, DELETE.
  stoolap_types.h           How each MariaDB type is stored in Stoolap.
  stoolap_bridge.{h,cc}     RAII wrappers over the C ABI, the process-wide
                            engine handle, statistics counters, table
                            names, and the ids of an AUTO_INCREMENT column
                            other than the PRIMARY KEY.
  stoolap_thd_context.{h,cc} Per-connection state: the session's engine
                            handle, its transaction and record-count
                            cache.
  stoolap_thd_inspect.{h,cc} The few readers of THD / LEX internals
                            (FOREIGN KEYs from the parser, ALTER renames).
  stoolap_packet.h          Stoolap's packed values into MariaDB's fields,
                            as stored, whatever the session's sql_mode.
third_party/                Vendored wsrep headers MariaDB's headers need
                            (see NOTICE).
tests/                      Python integration harness (see Testing).
benchmarks/bench.py         STOOLAP vs InnoDB dashboard (see Performance).
```

### Whole-statement pushdown

| MariaDB hook | Statement | What runs in Stoolap |
| --- | --- | --- |
| `select_handler` | SELECT | The whole query, when every table is a Stoolap table and every expression translates. |
| `derived_handler` | FROM subquery | The derived table, so an InnoDB query can join a Stoolap result. |
| unit handler | UNION / INTERSECT / EXCEPT [ALL] | The whole unit, when every leg is Stoolap-only. |
| `direct_update_rows` / `direct_delete_rows` (and `cond_push`) | UPDATE / DELETE | The statement, from its pushed condition and SET list (see below). |

`stoolap_sqlgen` writes the Stoolap SQL from MariaDB's Item tree, so
each construct is translated or the statement stays with MariaDB:
- NULL ordering is explicit (`ASC NULLS FIRST` / `DESC NULLS LAST`),
  `<=>` becomes `IS NOT DISTINCT FROM`, literals are single-quoted, and
  a prepared statement's parameters are written as their bound values.
- `CONCAT` becomes `||`, an integer branch of a DOUBLE `IF` / `CASE` /
  `COALESCE` is cast to FLOAT, a GROUP BY without ORDER BY is ordered by
  its keys as MariaDB does, and an EXISTS subquery selects `1`.
- UNION / INTERSECT / EXCEPT keep their written order (both engines
  apply INTERSECT first); a deduplicating operation pushes only when
  every result column compares the same way in both engines.
- Comparisons, GROUP BY, ORDER BY, DISTINCT and MIN / MAX push only for
  types that compare the same way in both engines: integers, doubles,
  DATE / DATETIME / TIME / TIMESTAMP, and utf8 strings under a binary
  NO PAD collation (or any collation with
  `stoolap_trust_binary_strings = 1`).
- A DATE / DATETIME or TIME column against a string constant pushes with
  the constant converted the way MariaDB's comparison would, unless it
  parses with a warning or has a zero date part.
- Integer `/`, DECIMAL arithmetic, `LENGTH`, `ROUND`, `SUBSTRING`, CAST,
  `TRIM`, `UPPER` / `LOWER`, `WITH TIES`, `SQL_CALC_FOUND_ROWS` and other
  constructs without an exact equivalent are not pushed.

With `SET stoolap_explain_pushdown = 1` the error log shows the pushed
SQL with Stoolap's plan, and why a query was not pushed.

### Direct UPDATE and DELETE

A single-table UPDATE or DELETE runs as one Stoolap statement, written
from the condition MariaDB pushes and the SET list, inside the session's
transaction. It keeps what MariaDB does around each row:
- **Rows changed and rows found.** Only the rows a SET changes are
  written and counted as affected; "Rows matched" counts the rows the
  condition found (a client with `CLIENT_FOUND_ROWS` gets those as its
  affected rows).
- **Strict mode.** A value too large or too long for its column fails
  with 1264 / 1406 naming the column, as MariaDB's would, and NULL into
  NOT NULL with 1048. Outside strict mode the value is clipped to the
  column, as MariaDB stores it (without MariaDB's warning).

What it cannot do the same way stays on MariaDB's row-by-row path (the
row pump), which applies MariaDB's own rules: a table with CHECK
constraints or `ON UPDATE CURRENT_TIMESTAMP` columns, an UPDATE of a
PRIMARY KEY or UNIQUE column (MariaDB checks each row's keys as it
writes it, and fails the statement, not the COMMIT), a value that needs
conversion to its column's type, a target MariaDB rounds or checks
specially (FLOAT, `DOUBLE(M,D)`, YEAR, CHAR, dates and times), a SET
value reading a column the
same SET assigned before it (MariaDB reads the new value, Stoolap the old
row), `DELETE IGNORE`, ORDER BY / LIMIT, multi-table statements, triggers
and row-based binary logging. So does one row named by its primary key
(`WHERE id = 5`): the row pump reads and writes it by its key, faster
than a statement Stoolap parses and plans for one row.

DELETE without WHERE is such a statement too: inside the transaction,
with the foreign keys' ON DELETE actions. `TRUNCATE TABLE` runs Stoolap's
TRUNCATE and resets AUTO_INCREMENT; on a table a FOREIGN KEY names, it
is refused only while a child row names one of its rows (see
[Known differences](#known-differences)).

### Value storage

Each column is stored so that Stoolap's comparisons and order match
MariaDB's (`src/stoolap_types.h`):

| MariaDB type | Stoolap column | Value |
| --- | --- | --- |
| DATE, DATETIME, TIME | INTEGER | MariaDB's `pack_time()` value: years 0000-9999, zero and partial dates, negative and >99 h times; a DATE is the DATETIME at midnight |
| TIMESTAMP | INTEGER | UTC microseconds since the epoch, independent of `time_zone` |
| ENUM / SET | INTEGER | the index / bit mask MariaDB sorts by |
| BINARY / VARBINARY / BLOB, and text in latin1 etc. | TEXT | uppercase hex of the bytes, which keeps their order |
| DECIMAL | TEXT | the decimal string |
| INET6, UUID and other plugin types | TEXT | their text form |
| integers, YEAR, BIT, doubles, utf8 text | INTEGER / FLOAT / TEXT | as is (a `BIGINT UNSIGNED` up to 2^63 - 1) |

A pushed query or a direct UPDATE that would compare or compute with
the stored form of a DECIMAL or hex-encoded column stays with MariaDB.
Tables created by an older build of the plugin must be re-created.

## Feature matrix

### DDL

| Feature | Status |
| --- | --- |
| Numeric, string, BLOB, DATE / TIME / DATETIME / TIMESTAMP, DECIMAL, ENUM / SET, JSON columns | Yes (stored as in [Value storage](#value-storage)) |
| Character sets other than utf8 | Yes (stored as hex; not pushed) |
| `PRIMARY KEY` on one column stored as an INTEGER: integers, DATE / DATETIME / TIME / TIMESTAMP, ENUM / SET, YEAR, BIT | Yes |
| `PRIMARY KEY` on one column of another type: strings, BINARY, DECIMAL, FLOAT / DOUBLE | Refused (1296): Stoolap's single-column PRIMARY KEY is an INTEGER. A composite PRIMARY KEY may hold any type |
| Composite `PRIMARY KEY`; `UNIQUE`, single-column or composite | Yes |
| `KEY` / `CREATE INDEX`, single-column or composite | Yes (one Stoolap index over all parts) |
| `UNIQUE` on a case-insensitive collation (`_ci`, `VARCHAR` / `CHAR`) | Yes: kept on a hidden column of each value's collation key (its `WEIGHT_STRING`), so it refuses what the collation holds equal; exact lookups by the key read it |
| `PRIMARY KEY` on a case-insensitive collation; `UNIQUE` on a case-insensitive `TEXT`, a `CHAR` under a `NO PAD` collation, or under a Czech or big5 collation | Refused (Stoolap compares bytes: use a `_bin` collation) |
| `PRIMARY KEY` / `UNIQUE` over a column prefix (`a(3)`) | Refused (Stoolap enforces whole values) |
| `FOREIGN KEY` | Yes: single-column, to a PRIMARY KEY or UNIQUE column, of another table or its own; RESTRICT, NO ACTION, CASCADE, SET NULL |
| Composite `FOREIGN KEY` | Refused |
| FOREIGN KEYs through a copying `ALTER TABLE` | A table's own keys are kept, following renamed columns (a table other tables' keys name is refused, see [Known differences](#known-differences)); the copy is checked whole once its rows are in (1452), so the order they are copied in does not matter; dropping a key column is refused |
| `DROP TABLE` of a referenced parent | Refused with 1451, as InnoDB does, and also under `foreign_key_checks = 0`, where InnoDB drops it (see [Known differences](#known-differences)); `DROP DATABASE` drops its own children first |
| `RENAME TABLE` | Yes (children's FOREIGN KEYs follow the parent) |
| `ALTER TABLE` ADD / DROP / CHANGE COLUMN, ADD / DROP INDEX | Yes |
| `ALTER TABLE` in place (`ALGORITHM=INPLACE`) | One column added at the end (with a constant default), dropped or renamed, non-unique indexes added and dropped, `AUTO_INCREMENT = n`, defaults changed (`INSTANT`); any other ALTER, or one changing more than one column, copies the table, as does a column change of a table with a case-insensitive `UNIQUE` key |
| `TRUNCATE TABLE` | Yes (resets AUTO_INCREMENT) |
| `AUTO_INCREMENT` | Yes (see [Known differences](#known-differences)) |
| Generated columns (VIRTUAL / STORED) | Refused (1910) |
| `COMPRESSED` BLOB / TEXT | Refused (`COMPRESSED` VARCHAR works) |
| Table names past Stoolap's 255-byte limit | Yes (shortened with a hash) |

### DML

| Feature | Status |
| --- | --- |
| `INSERT`, multi-row `INSERT`, `INSERT ... SELECT` | Yes (multi-row inserts batched, UNIQUE keys checked once per batch) |
| `INSERT ... ON DUPLICATE KEY UPDATE`, `REPLACE`, `INSERT IGNORE` | Yes (row by row, so MariaDB drives each duplicate) |
| `UPDATE` / `DELETE` | Yes (direct when possible, see [Direct UPDATE and DELETE](#direct-update-and-delete)) |
| `UPDATE` / `DELETE` with `ORDER BY` / `LIMIT`, multi-table | Yes (row pump) |
| `LAST_INSERT_ID()` | Yes |

### Queries

| Feature | Status |
| --- | --- |
| Whole SELECT, derived table and set-operation pushdown | Yes (constructs with an exact translation) |
| Joins (INNER, LEFT, RIGHT, CROSS, self), subqueries (scalar, IN, EXISTS, NOT IN / NOT EXISTS), CTEs | Yes |
| Aggregates, GROUP BY, HAVING, window functions and frames | Yes |
| Index range scans, MIN / MAX through `index_first` / `index_last` | Yes |
| Prepared statements (text and binary protocol) | Yes |
| `EXPLAIN` | Shows `PUSHED SELECT` / `PUSHED DERIVED` / `PUSHED UNION` |

### Transactions

| Feature | Status |
| --- | --- |
| `BEGIN` / `COMMIT` / `ROLLBACK`, autocommit | Yes |
| A failed statement inside a transaction | Undone as a whole; the transaction goes on |
| `READ COMMITTED` | Yes (`READ UNCOMMITTED` runs as READ COMMITTED; Stoolap is MVCC) |
| `REPEATABLE READ`, `SERIALIZABLE` | Yes (a Stoolap snapshot transaction) |
| `START TRANSACTION WITH CONSISTENT SNAPSHOT` | Yes |
| `SAVEPOINT` / `RELEASE SAVEPOINT` / `ROLLBACK TO SAVEPOINT` | Yes |
| Write-write conflicts | `ER_LOCK_DEADLOCK` (1213), also for a row the row pump read that another transaction changed before the write |
| Crash recovery (`file://` DSN) | Yes (WAL replay at open) |
| XA / two-phase commit | No |

### Errors

Each Stoolap error is classified from its error value (`rust/src/ffi/error.rs`,
by its wording only where no value is kept) and raised as MariaDB's own:

| Stoolap error | MariaDB error |
| --- | --- |
| PRIMARY KEY / UNIQUE violation | `ER_DUP_ENTRY` 1062, naming the key |
| Missing parent row | `ER_NO_REFERENCED_ROW_2` 1452 |
| Parent row or table still referenced | `ER_ROW_IS_REFERENCED_2` 1451 |
| Write conflict, aborted transaction, schema change mid-statement (what Stoolap calls retryable) | `ER_LOCK_DEADLOCK` 1213: retry the transaction |
| Write to a table Stoolap's open left read-only | `ER_OPEN_AS_READONLY` 1036 |
| Table exists / table not found | 1050 / 1146 |
| Integer arithmetic past BIGINT (`+ - *`, negation, ABS), DOUBLE arithmetic past the largest DOUBLE | `ER_DATA_OUT_OF_RANGE` 1690, naming the operands |
| Anything else | 1296 with Stoolap's message |

An error found at COMMIT is raised with the same class. A write conflict
fails at once instead of waiting for the other transaction, as InnoDB's
lock wait would. A message no class covers increments
`Stoolap_unmapped_errors`.

## Known differences

Differences from InnoDB that remain. Each has a scenario in `tests/diff/`
marked `-- known-diff-file:` (or `-- known-diff:` on its statements),
which fails once the scenario matches, so the list stays current.

Types and keys:
- **A single-column PRIMARY KEY** must be stored as an INTEGER (see the
  [DDL table](#ddl)): a `VARCHAR`, `BINARY`, `DECIMAL` or `DOUBLE` one is
  refused (1296). A composite PRIMARY KEY may hold any type.
- **A `BIGINT UNSIGNED` value past 2^63 - 1** is refused (1112): Stoolap's
  INTEGER is signed 64-bit.
- **`utf8mb4_bin` UNIQUE** ignores PAD SPACE (`'a'` and `'a '` are both
  accepted).
- **`HA_READ_PREFIX_LAST`** (MAX with a prefix bound) is not supported.

AUTO_INCREMENT:
- **AUTO_INCREMENT on a column other than the PRIMARY KEY** is recomputed
  from `MAX(col) + 1` after a copying ALTER, a RENAME or an index change,
  so the ids of deleted top rows are handed out again. A PRIMARY KEY's
  ids come from Stoolap's own counter and match InnoDB's.

FOREIGN KEYs:
- **A FOREIGN KEY to an indexed non-unique column** is refused.
- **A FOREIGN KEY to a case-insensitive `UNIQUE` column** is refused
  (1296): Stoolap keeps that key on the hidden key column, so it finds no
  UNIQUE index on the column the key names.
- **A FOREIGN KEY on a case-insensitive `UNIQUE` column** with ON UPDATE
  CASCADE / SET NULL or ON DELETE SET NULL is refused (1296): Stoolap's
  actions would write the column without its hidden key.
- **A row whose FOREIGN KEY names that row itself** is deleted, or its
  key moved together with the value naming it, as that leaves no row
  naming a missing one; InnoDB refuses both (1451), also under RESTRICT.
- **An ON UPDATE CASCADE or SET NULL that comes back into its own table**
  (a key naming its own table, or a chain of keys that returns to it)
  runs, as in PostgreSQL; InnoDB refuses it (1451).
- **On a table a FOREIGN KEY names that has no primary key**, the row
  pump cannot name a row: an UPDATE with ORDER BY / LIMIT fails (1296),
  and an UPDATE of a UNIQUE column is checked as a set.
- **`TRUNCATE` of a table a FOREIGN KEY names** is refused (1451) only
  while a child row names one of its rows; InnoDB refuses it always
  (1701).
- **A parent whose child stays is not dropped under
  `foreign_key_checks = 0`** (1451). InnoDB drops it and keeps the child's
  key naming no table, which Stoolap cannot keep. Listed with its children
  in one `DROP TABLE`, it is dropped.

DDL and locking:
- **A copying `ALTER TABLE`** reports the rows it copied as affected
  rows; InnoDB, which rebuilds the table in place (`FORCE`, ...),
  reports 0.
- **A copying `ALTER TABLE` of a table another table's FOREIGN KEY names**
  is refused (1296): MariaDB swaps the copy in by renames, and a Stoolap
  rename takes the keys with the table, by design
  ([stoolap#987](https://github.com/stoolap/stoolap/issues/987)). An
  ALTER done in place keeps the table, and runs.
- **A copying `ALTER TABLE` does not run online**: `LOCK=NONE` is refused
  (1846), and writes wait for the ALTER. MariaDB replays the writes made
  during an online ALTER from their row events, which a direct UPDATE or
  DELETE does not write.
- **`LOCK TABLES` with `autocommit = 0`** runs the statements after
  COMMIT in autocommit.

Also, without a scenario:
- **Case-insensitive collations** compare in MariaDB, not in Stoolap: a
  query or UPDATE that compares such strings stays with MariaDB, unless
  `stoolap_trust_binary_strings = 1`.
- **"Rows matched"** of a direct UPDATE comes from a count before the
  UPDATE; in autocommit, a commit between the two can make it off.
  Affected rows are exact.
- **A strict-mode range or length error** from a direct UPDATE names row
  1, since the failing row is not known.
- **Tables a FOREIGN KEY names** are written through SQL, so Stoolap's
  executor checks the keys: slower than the direct write path.
- **A child INSERT beside an uncommitted parent DELETE** fails at once
  with 1213; InnoDB waits for the parent's lock and fails with 1452 once
  the DELETE commits. Neither leaves an orphan row.
- **`ALTER TABLE ... AUTO_INCREMENT = N`** below the next id stops past
  the ids of rows deleted after Stoolap wrote them to disk (`file://`),
  until compaction drops them; InnoDB goes down to `MAX + 1`. The test
  runner cannot make Stoolap write rows to disk.

## Build

### Prerequisites

1. **MariaDB 11.4 or 11.8 private server headers** (`handler.h`,
   `sql_class.h`, ...), from the same version as the server the plugin
   will load into. `cmake/FindMariaDB.cmake` finds the common layouts:

   | Platform | Install | Found at |
   | --- | --- | --- |
   | macOS (Homebrew) | `brew install mariadb@11.4` or `mariadb@11.8` | `/opt/homebrew/opt/mariadb@11.x` (Apple Silicon) or `/usr/local/opt/mariadb@11.x` (Intel) |
   | Debian / Ubuntu, [MariaDB's repository](https://r.mariadb.com/downloads/mariadb_repo_setup) | `sudo apt-get install mariadb-server libmariadb-dev libmariadbd-dev` | `/usr/include/mariadb/server/private/` |
   | Debian / Ubuntu, the distribution's own packages | their dev packages leave the private headers out: see [Server headers](#server-headers) | |
   | Red Hat / Fedora | `sudo dnf install mariadb-server mariadb-server-devel` | `/usr/include/mariadb/server/private/` |
   | Source build | `cmake --install build --prefix "$PREFIX"`, then `-DMariaDB_ROOT="$PREFIX"` | `$PREFIX/include/{mysql,mariadb}/server/private/` |

   It also tries `mariadb_config --prefix`. Pass `-DMariaDB_ROOT=<prefix>`
   to override (`MARIADB_PREFIX` is accepted too), or
   `-DMariaDB_INCLUDE_DIR=<dir>` with the directory that holds `handler.h`.

2. **A stable Rust toolchain** (`cargo`), 1.89 or newer. The build takes Stoolap from
   crates.io, at the release `rust/Cargo.toml` names. CI's nightly run
   builds against Stoolap's main branch instead, so upstream changes that
   break the crate show up there first.

### Compile

```sh
cmake -S . -B build
cmake --build build -j
```

The output is `build/ha_stoolap.so` (`.so` on macOS too: MariaDB's
plugin loader looks for that suffix). Pass `-DSTOOLAP_DIR=../stoolap`
to build against a local Stoolap checkout.

The plugin loads only into the exact server version whose headers it was
built against (see [Install](#install)); `build/mariadb-version.txt`
names it.

### Server headers

Ubuntu's and Debian's own `libmariadbd-dev` and `libmariadb-dev` leave
out the private headers a storage engine is built against.
`scripts/server-headers.sh` makes them from the server's source, at the
installed server's exact version, without building the server. On
Ubuntu 26.04 with its own MariaDB 11.8:

```sh
sudo apt-get install -y mariadb-server dpkg-dev cmake g++ bison pkg-config \
    libssl-dev libncurses-dev zlib1g-dev libpcre2-dev liburing-dev libaio-dev \
    libpam0g-dev libsnappy-dev liblzo2-dev
# The source package of the installed version, with Ubuntu's patches
# (apt-get source needs a deb-src line; downloading the .dsc, the orig and
# the debian tarballs from the Ubuntu archive and `dpkg-source -x` does too)
apt-get source "mariadb=$(dpkg-query -W -f='${Version}' mariadb-server)"
scripts/server-headers.sh mariadb-11.8.6 "$HOME/mariadb-headers" \
    -DCONC_DEFAULT_CHARSET=utf8mb4 -DPLUGIN_AWS_KEY_MANAGEMENT=NO \
    -DPLUGIN_COLUMNSTORE=NO -DWITH_NUMA=AUTO -DIGNORE_AIO_CHECK=ON \
    -DWITH_URING=ON -DWITH_LIBAIO=ON -DWITH_INNODB_SNAPPY=ON \
    -DHAVE_SYSTEM_LIBFMT_EXITCODE=0 -DWITH_SBOM=NO -DDEB=ubuntu
cmake -S . -B build \
    -DMariaDB_INCLUDE_DIR="$HOME/mariadb-headers/include/mariadb/server/private"
cmake --build build -j
```

The options after the headers' prefix are the ones `debian/rules` gives
the server's configure step, so the generated configuration headers match
the packaged server. For another distribution take its own source package
and configure options, or MariaDB's source tarball of the same version.
CI runs this path on Ubuntu 26.04 (`test-distro` in
`.github/workflows/ci.yml`).

### Build flags

Set in `CMakeLists.txt`; worth knowing when something fails to load:
- `DBUG_OFF` and `NDEBUG`: release `mariadbd` binaries do not export
  the `DBUG_*` symbols.
- No `-fvisibility=hidden`: `maria_declare_plugin` emits its symbols
  without default visibility, and the server would not find them.
- No `-fno-rtti`: MariaDB's `field.h` uses `dynamic_cast`.
- `sql_class.h`, which the code reading THD / LEX internals includes,
  needs the wsrep-lib headers the server pins. The build takes the
  server's own from beside its private headers (MariaDB's packages,
  Homebrew's and `scripts/server-headers.sh` all provide them), and the
  copy vendored under `third_party/` only where they are missing.
- MariaDB 11.8 changed a few server interfaces (handlerton callbacks,
  character set helpers, identifier types); `src/stoolap_compat.h` holds
  both spellings behind `MYSQL_VERSION_ID`.
- Server symbols resolve when `mariadbd` loads the plugin
  (`-undefined dynamic_lookup` on macOS,
  `--unresolved-symbols=ignore-in-shared-libs` on Linux); on macOS the
  `.so` is ad-hoc signed, which dyld requires.

## Install

Each [release](https://github.com/stoolap/stoolap-mariadb/releases) has
`ha_stoolap.so` for MariaDB 11.4 and 11.8, built for macOS (arm64,
Homebrew's MariaDB) and Linux (x86_64, MariaDB's repository on Ubuntu
24.04). Each package is named by the exact server version it was built
against, such as `stoolap-mariadb-v0.5.2-mariadb-11.8.10-linux-x86_64`,
and loads only into that version: a storage engine declares the server
version it was built for, and the server refuses one built for any other,
another patch release of the same series included ("API version for
STORAGE ENGINE plugin STOOLAP not supported by this version of the
server"). For any other server version, distribution servers included,
build the plugin from source ([Build](#build)).

Stoolap is linked into `ha_stoolap.so`, so it is the only file to copy:

```sh
sudo install -m 0755 build/ha_stoolap.so "$(mariadb_config --plugindir)/"
```

The plugin directory is `/opt/homebrew/opt/mariadb@11.x/lib/plugin` on
Homebrew, `/usr/lib/mysql/plugin` on Debian / Ubuntu and
`/usr/lib64/mysql/plugin` on Red Hat / Fedora (CMake reports it as
`MariaDB_PLUGIN_DIR`; `SHOW VARIABLES LIKE 'plugin_dir'` asks the
server). Keep the plugin there on Ubuntu and Debian: their AppArmor
profile lets `mariadbd` load plugins only from its own plugin directory,
and a plugin elsewhere fails with "failed to map segment from shared
object".

The plugin is alpha and the server loads GAMMA and above by default, so
start `mariadbd` with `--plugin-maturity=alpha`, then:

```sql
INSTALL PLUGIN stoolap SONAME 'ha_stoolap.so';
SHOW ENGINES;                      -- STOOLAP is listed
CREATE TABLE t (id INT PRIMARY KEY, v INT) ENGINE=STOOLAP;
```

### Upgrading

Plugin 0.5.2 links Stoolap 0.5.2. A `file://` database it has opened does
not open with plugin 0.5.1 or earlier: Stoolap 0.5.2 moves each table's
files under an id of its own and writes manifest version 9, which 0.5.1
refuses ("unsupported manifest version 9"). Copy the database directory
before the upgrade if you may need to go back, and do not run the
`--reset-volumes --restore` that 0.5.1's error suggests on it. The first
open after the upgrade moves the existing tables once.

### Configuration

| Variable | Scope | Default | Effect |
| --- | --- | --- | --- |
| `stoolap_dsn` | startup only (`--stoolap-dsn=...`) | `memory://` | Stoolap's DSN; `file:///path` for persistent storage. |
| `stoolap_perf_trace` | global | `OFF` | Fill the `Stoolap_perf_*` timing counters (costs ~50 ns per pushed row). |
| `stoolap_trust_binary_strings` | session | `OFF` | Push string comparisons, sorts and groups on any collation as byte comparisons. Only for data where that is the same (ASCII, one case). |
| `stoolap_explain_pushdown` | session | `OFF` | Log each pushed SQL with Stoolap's plan, and why a query was not pushed. |

### Status counters (`SHOW STATUS LIKE 'Stoolap_%'`)

| Name | Meaning |
| --- | --- |
| `Stoolap_pushdown_hits` / `Stoolap_pushdown_misses` | Queries the pushdown handlers took / left to MariaDB. |
| `Stoolap_direct_modify_hits` | UPDATE / DELETE statements that ran directly. |
| `Stoolap_records_live_counts` | Row counts the record-count caches could not answer. |
| `Stoolap_buffered_scans` / `Stoolap_buffered_rows` | Direct table reads and the rows they delivered. |
| `Stoolap_unmapped_errors` | Stoolap errors no class covers (see `case_18_error_mapping`). |
| `Stoolap_perf_*` | Pushdown timings, filled with `stoolap_perf_trace = ON`. |

## Testing

```sh
pip install mysql-connector-python      # Python 3.13 (CI's; 3.15 breaks the connector)

python3 tests/runner.py                 # every tests/cases/case_*.py
python3 tests/runner.py 06_pushdown     # cases whose name contains this
KEEP_RUNNING=1 python3 tests/runner.py  # leave the server up afterwards
REUSE_RUNNING=1 python3 tests/runner.py # reuse a server left up
STOOLAP_DSN=file:///tmp/stoolap-test-stoolap-py python3 tests/runner.py
                                        # against persistent storage
STOOLAP_PLUGIN=/path/ha_stoolap.so python3 tests/runner.py
                                        # test another build
```

The runner starts a private `mariadbd` (`--no-defaults`, datadir
`/tmp/stoolap-test-data`, socket `/tmp/stoolap-test.sock`), loads the
plugin and runs each case file in its own database. `--no-defaults`
matters: a system `my.cnf` can carry options this server rejects.

Against a server installed under `/usr` (Debian / Ubuntu), name its
programs and a plugin directory: `MARIADB_PREFIX=/usr
MARIADBD_BIN=/usr/sbin/mariadbd MARIADB_BIN=/usr/bin/mariadb
MARIADB_INSTALL_DB_BIN=/usr/bin/mariadb-install-db
MARIADB_PLUGIN_DIR=<dir>`. The runner copies the plugin into that
directory. Ubuntu's AppArmor profile for `/usr/sbin/mariadbd` loads
plugins only from the server's own plugin directory: either let the
runner write there, or point `MARIADBD_BIN` at a copy of `mariadbd`
outside `/usr/sbin`, which the profile does not cover.

`case_22_restart` starts a second server of its own on `file://`
storage, stops it cleanly and kills it, and checks that committed rows,
indexes, FOREIGN KEYs and AUTO_INCREMENT survive and uncommitted ones do
not.

`case_21_differential` runs every `tests/diff/*.sql` scenario statement
by statement on STOOLAP and on InnoDB and requires the same rows, errno
and affected-row count, then the same table contents. A `-- known-diff`
note marks an accepted difference and fails once it no longer differs.
To add a regression for a difference from InnoDB, add a scenario there.

## Performance

`benchmarks/bench.py` runs the same workload on STOOLAP and InnoDB under
one server (10K rows; the shapes of Stoolap's own
`examples/benchmark.rs`). One run of v0.5.0 (Stoolap 0.5.0) on an Apple
M5, MariaDB 11.4.13, in-memory DSN: Stoolap won 46 operations and InnoDB
none, the rest tied. Some of them:

| Operation | STOOLAP | InnoDB | Ratio |
| --- | ---: | ---: | ---: |
| Nested subquery (3 levels) | 235 us | 16307 us | 69x |
| Compare with subquery | 179 us | 5625 us | 31x |
| Window ROW_NUMBER (PK) | 77 us | 2178 us | 28x |
| NOT IN subquery | 195 us | 4365 us | 22x |
| UNION ALL | 82 us | 1604 us | 20x |
| INNER JOIN | 125 us | 1285 us | 10x |
| Aggregation (GROUP BY) | 204 us | 1380 us | 6.8x |
| UPDATE complex (a range) | 181 us | 446 us | 2.5x |
| Batch INSERT (100 rows) | 390 us | 562 us | 1.4x |
| DELETE by ID | 20 us | 23 us | 1.18x |
| INSERT single | 23 us | 26 us | 1.17x |
| UPDATE by ID | 21 us | 25 us | 1.17x |
| SELECT by ID | 34 us | 31 us | 0.93x |

Analytical shapes (joins, subqueries, window functions, aggregates) are
where Stoolap's executor pulls ahead. Point lookups and writes are close
to InnoDB: there MariaDB's own per-statement work dominates. See
`benchmarks/README.md` for the full dashboard and its baseline check.

## Licensing

- The plugin (`src/`, `rust/`, the build files) is
  [Apache License 2.0](LICENSE).
- The vendored headers under `third_party/` are GPL-2.0 (see their
  `COPYING` files); they are needed only at compile time and ship
  unmodified.
- MariaDB Server is GPL-2.0 with a
  [FOSS License Exception](https://mariadb.com/foss-license-exception/)
  that permits Apache-2.0 plugins to link against it.
- Stoolap is Apache-2.0.

See [NOTICE](NOTICE) for the full attribution.
