-- Each part can be quoted.
CREATE FUNCTION hr.dot() RETURNS INT RETURN 1;
CREATE FUNCTION other.dot() RETURNS INT RETURN 2;
CREATE FUNCTION other.run_dot() RETURNS INT RETURN `hr`.`dot`();
