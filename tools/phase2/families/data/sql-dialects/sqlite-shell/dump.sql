-- Input for the sqlite3 shell: its own commands, pragmas and attached files.
.bail on
.mode csv
.print It's only "text
# a comment line of the shell
PRAGMA foreign_keys=OFF;
PRAGMA main.cache_size = -2000;
BEGIN TRANSACTION;
ATTACH DATABASE ':memory:' AS archive;
CREATE TABLE archive.old (id INTEGER PRIMARY KEY, body TEXT);
CREATE TABLE current (id INTEGER PRIMARY KEY, body TEXT);
INSERT INTO current VALUES (1, 'it''s; fine'), (2, NULL);
INSERT OR REPLACE INTO archive.old SELECT * FROM current WHERE id = ?1 OR body = :body;
.parameter init
CREATE VIEW both AS SELECT id FROM current
GO
SAVEPOINT here;
RELEASE here;
COMMIT;
EXPLAIN QUERY PLAN SELECT * FROM current;
DETACH archive;
CREATE TABLE last_one (id)
