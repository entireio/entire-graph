-- The quoted name is one schema whose name holds a dot.
CREATE FUNCTION hr.dot() RETURNS integer RETURN 1;
CREATE FUNCTION "hr.eu".dot() RETURNS integer RETURN 2;
CREATE FUNCTION hr.lone() RETURNS integer RETURN 3;
CREATE FUNCTION hr.run_dot() RETURNS integer RETURN "hr.eu".dot();
CREATE FUNCTION hr.run_lone() RETURNS integer RETURN "hr.eu".lone();
