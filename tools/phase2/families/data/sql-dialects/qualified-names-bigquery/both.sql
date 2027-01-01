-- Both schemas define fn. The order must not matter.
CREATE FUNCTION hr.fn() AS (1);
CREATE FUNCTION other.fn() AS (2);
CREATE FUNCTION hr.run_hr() AS (hr.fn());
CREATE FUNCTION hr.run_other() AS (other.fn());
