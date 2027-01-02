-- The quoted name is one schema whose name holds a dot.
CREATE MACRO hr.dot() AS 1;
CREATE MACRO "hr.eu".dot() AS 2;
CREATE MACRO hr.lone() AS 3;
CREATE MACRO hr.run_dot() AS "hr.eu".dot();
CREATE MACRO hr.run_lone() AS "hr.eu".lone();
