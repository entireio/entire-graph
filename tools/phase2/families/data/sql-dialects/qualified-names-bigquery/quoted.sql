-- Backticks around a whole path do not join its parts.
CREATE FUNCTION hr.dot() AS (1);
CREATE FUNCTION other.dot() AS (2);
CREATE FUNCTION other.run_dot() AS (`acme.hr.dot`());
