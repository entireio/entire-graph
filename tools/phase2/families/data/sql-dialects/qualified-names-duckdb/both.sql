-- Both schemas define fn. The order must not matter.
CREATE MACRO hr.fn() AS 1;
CREATE MACRO other.fn() AS 2;
CREATE MACRO hr.run_hr() AS hr.fn();
CREATE MACRO hr.run_other() AS other.fn();
