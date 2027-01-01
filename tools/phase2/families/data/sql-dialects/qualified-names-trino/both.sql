-- Both schemas define fn. The order must not matter.
CREATE FUNCTION hr.fn() RETURNS integer RETURN 1;
CREATE FUNCTION other.fn() RETURNS integer RETURN 2;
CREATE FUNCTION hr.run_hr() RETURNS integer RETURN hr.fn();
CREATE FUNCTION hr.run_other() RETURNS integer RETURN other.fn();
