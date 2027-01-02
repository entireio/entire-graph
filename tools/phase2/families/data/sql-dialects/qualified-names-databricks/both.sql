-- Both schemas define fn. The order must not matter.
CREATE FUNCTION hr.fn() RETURNS INT RETURN 1;
CREATE FUNCTION other.fn() RETURNS INT RETURN 2;
CREATE FUNCTION hr.run_hr() RETURNS INT RETURN hr.fn();
CREATE FUNCTION hr.run_other() RETURNS INT RETURN other.fn();
