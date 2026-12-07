"""CRUD smoke: INSERT / SELECT / UPDATE / DELETE / TRUNCATE / ALTER, plus
multi-row insert and INSERT...SELECT."""

import re
from pathlib import Path

def run(h):
    h.exec_script(f"""
CREATE TABLE t (
    id INT NOT NULL PRIMARY KEY,
    name VARCHAR(64) NOT NULL,
    qty INT
) ENGINE={h.engine};
""")

    h.section("INSERT / SELECT")
    h.assert_ok("single row",      "INSERT INTO t VALUES (1, 'a', 10)")
    h.assert_ok("multi-row",       "INSERT INTO t VALUES (2, 'b', 20), (3, 'c', NULL), (4, 'd', 40)")
    h.assert_scalar("row count",   "SELECT COUNT(*) FROM t", "4")
    h.assert_scalar("select scalar", "SELECT name FROM t WHERE id = 2", "b")
    h.assert_scalar("NULL preserved", "SELECT IFNULL(qty, 'NIL') FROM t WHERE id = 3", "NIL")
    h.assert_scalar("ORDER BY DESC", "SELECT id FROM t ORDER BY id DESC LIMIT 1", "4")

    h.section("UPDATE")
    h.assert_ok("update single",   "UPDATE t SET qty = 99 WHERE id = 1")
    h.assert_scalar("updated value", "SELECT qty FROM t WHERE id = 1", "99")
    h.assert_ok("update many",     "UPDATE t SET qty = qty + 1 WHERE id IN (2, 4)")
    h.assert_scalar("updated id 2", "SELECT qty FROM t WHERE id = 2", "21")
    h.assert_scalar("updated id 4", "SELECT qty FROM t WHERE id = 4", "41")
    h.assert_scalar("id 3 unchanged", "SELECT IFNULL(qty,'NIL') FROM t WHERE id = 3", "NIL")

    h.section("DELETE")
    h.assert_ok("delete one",      "DELETE FROM t WHERE id = 3")
    h.assert_scalar("after delete", "SELECT COUNT(*) FROM t", "3")
    h.assert_ok("delete range",    "DELETE FROM t WHERE id >= 2")
    h.assert_scalar("only id=1 remains", "SELECT id FROM t", "1")

    h.section("INSERT ... SELECT")
    h.exec_script(f"CREATE TABLE t2 (id INT PRIMARY KEY, name VARCHAR(64), qty INT) ENGINE={h.engine};")
    h.assert_ok("reseed source",   "INSERT INTO t VALUES (10,'x',100),(11,'y',110),(12,'z',120)")
    h.assert_ok("INSERT ... SELECT", "INSERT INTO t2 SELECT * FROM t")
    h.assert_scalar("copy size",   "SELECT COUNT(*) FROM t2", "4")
    h.assert_scalar("copy spot-check", "SELECT name FROM t2 WHERE id = 11", "y")

    h.section("TRUNCATE")
    h.assert_ok("truncate",        "TRUNCATE TABLE t2")
    h.assert_scalar("truncate emptied", "SELECT COUNT(*) FROM t2", "0")
    h.assert_ok("reuse after truncate", "INSERT INTO t2 VALUES (1,'fresh',1)")
    h.assert_scalar("post-truncate read", "SELECT name FROM t2", "fresh")

    h.section("ALTER TABLE")
    h.assert_ok("ADD COLUMN",      "ALTER TABLE t2 ADD COLUMN note VARCHAR(20) DEFAULT 'd'")
    h.assert_scalar("default applied", "SELECT note FROM t2 WHERE id = 1", "d")
    h.assert_ok("DROP COLUMN",     "ALTER TABLE t2 DROP COLUMN note")
    h.assert_err("drop missing column",
                 "ALTER TABLE t2 DROP COLUMN nope",
                 r"ERROR|missing|not exist|doesn't exist|cannot find|Unknown column")

    h.section("DROP TABLE")
    h.assert_ok("drop t2",         "DROP TABLE t2")
    h.assert_ok("drop IF EXISTS no-op", "DROP TABLE IF EXISTS noexist")

    h.section("No-PK row-pump UPDATE/DELETE by row id")
    # A table without a usable PRIMARY KEY names each row by stoolap's
    # row id: MariaDB's filesort+LIMIT path (UPDATE/DELETE ... ORDER BY
    # ... LIMIT N) changes exactly N rows, even among byte-identical
    # duplicates.
    h.exec_script(f"""
CREATE TABLE nopk (a INT NOT NULL, b INT NOT NULL) ENGINE={h.engine};
INSERT INTO nopk VALUES (1,10),(1,10),(2,20);
""")
    h.assert_ok("UPDATE ... ORDER BY LIMIT on no-PK",
                "UPDATE nopk SET b = b + 100 ORDER BY a LIMIT 1")
    h.assert_scalar("one duplicate updated",
                    "SELECT COUNT(*) FROM nopk WHERE b = 110", "1")
    h.assert_scalar("the other duplicate kept",
                    "SELECT COUNT(*) FROM nopk WHERE b = 10", "1")
    h.assert_ok("DELETE ... ORDER BY LIMIT on no-PK",
                "DELETE FROM nopk ORDER BY a LIMIT 1")
    h.assert_scalar("one row deleted", "SELECT COUNT(*) FROM nopk", "2")
    h.assert_scalar("of the a = 1 rows",
                    "SELECT COUNT(*) FROM nopk WHERE a = 1", "1")
    # Direct DML (WHERE-only, no ORDER BY/LIMIT) still works.
    h.assert_ok("WHERE-only UPDATE on no-PK still works (direct path)",
                "UPDATE nopk SET b = 999 WHERE a = 2")
    h.assert_scalar("WHERE-only UPDATE applied",
                    "SELECT b FROM nopk WHERE a = 2", "999")
    # PK tables are unaffected: row-pump UPDATE...LIMIT continues to
    # work when there's a single-column PK to identify rows uniquely.
    h.exec_script(f"""
CREATE TABLE pk (id INT NOT NULL PRIMARY KEY, b INT NOT NULL) ENGINE={h.engine};
INSERT INTO pk VALUES (1,10),(2,10),(3,10);
""")
    h.assert_ok("PK row-pump UPDATE LIMIT still works",
                "UPDATE pk SET b = b + 100 ORDER BY id LIMIT 1")
    h.assert_scalar("PK row-pump LIMIT touched exactly one row",
                    "SELECT COUNT(*) FROM pk WHERE b = 110", "1")

    h.section("Ordered row-pump UPDATE/DELETE scans past the first row")
    # ORDER BY <pk> LIMIT n drives the handler with index_first then
    # index_next; index_first must open the whole ordered stream, not a
    # one-row probe, or only the first row is touched.
    h.exec_script(f"""
CREATE TABLE ord (id INT NOT NULL PRIMARY KEY, n INT NOT NULL) ENGINE={h.engine};
INSERT INTO ord VALUES (1, 1), (2, 2), (3, 3), (4, 4), (5, 5);
""")
    h.assert_ok("UPDATE ORDER BY pk LIMIT 3",
                "UPDATE ord SET n = n + 100 ORDER BY id LIMIT 3")
    h.assert_scalar("UPDATE ORDER BY pk LIMIT 3 touched rows 1-3",
                    "SELECT GROUP_CONCAT(n ORDER BY id) FROM ord",
                    "101,102,103,4,5")
    h.assert_ok("DELETE ORDER BY pk LIMIT 2",
                "DELETE FROM ord ORDER BY id LIMIT 2")
    h.assert_scalar("DELETE ORDER BY pk LIMIT 2 removed rows 1-2",
                    "SELECT GROUP_CONCAT(id ORDER BY id) FROM ord", "3,4,5")
    h.assert_scalar("MIN/MAX still answered",
                    "SELECT CONCAT(MIN(id), '-', MAX(id)) FROM ord", "3-5")

    h.section("The plugin reports its release")
    # The release is rust/Cargo.toml's version. MariaDB shows the numeric
    # version as major.minor (high and low byte); the string is the release
    cargo = Path(__file__).resolve().parents[2] / "rust" / "Cargo.toml"
    release = re.search(r'^version = "([^"]+)"', cargo.read_text(),
                        re.MULTILINE).group(1)
    major, minor = release.split(".")[:2]
    h.assert_scalar("PLUGIN_VERSION is the release's major.minor",
                    "SELECT PLUGIN_VERSION FROM information_schema.PLUGINS "
                    "WHERE PLUGIN_NAME = 'STOOLAP'", f"{int(major)}.{int(minor)}")
    h.assert_scalar("PLUGIN_AUTH_VERSION is the release",
                    "SELECT PLUGIN_AUTH_VERSION FROM information_schema.PLUGINS "
                    "WHERE PLUGIN_NAME = 'STOOLAP'", release)
