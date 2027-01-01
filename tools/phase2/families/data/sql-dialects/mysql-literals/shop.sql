# A hash comment with an apostrophe: don't
CREATE TABLE notes (body VARCHAR(40) DEFAULT 'a\'b' COMMENT "say \"hi\"; it's", n INT); # trailing; comment
INSERT INTO notes (body, n) VALUES ('it''s', 1), ("two "" quotes", 2), ('back\\', 3), (N'n', 4), (_utf8mb4'x' COLLATE utf8mb4_bin, 0x1F), (x'4D', b'01'), ('a' 'b', 1.5e-3);
INSERT INTO notes SET body = '-- no comment', n = 5--1;
--	A tab also starts a comment: '
SELECT /* plain ' */ /*+ MAX_EXECUTION_TIME(10) */ n /*! , body */ FROM notes /*!80000 WHERE n > 1 */;
SET SESSION sql_mode = 'ANSI_QUOTES,NO_BACKSLASH_ESCAPES';
CREATE TABLE "odd name" ("a;b" INT, c VARCHAR(9) DEFAULT '\');
INSERT INTO "odd name" ("a;b") SELECT n FROM notes;
SET SESSION sql_mode = DEFAULT;
CREATE TABLE `semi;colon` (`tick``ed` INT, `date` DATE);
CREATE VIEW last_one AS SELECT "text" AS 'label', `date` FROM `semi;colon`;
