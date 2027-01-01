-- The caller and the callee differ only in their schema.
CREATE MACRO other.sync() AS 2;
CREATE MACRO hr.sync() AS other.sync();
