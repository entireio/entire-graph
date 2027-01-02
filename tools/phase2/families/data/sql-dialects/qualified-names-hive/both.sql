-- Both databases define fn.
CREATE FUNCTION hr.fn AS 'com.example.Fn';
CREATE FUNCTION other.fn AS 'com.example.Fn';
CREATE VIEW hr.run_hr AS SELECT hr.fn(1) AS x;
CREATE VIEW hr.run_other AS SELECT other.fn(1) AS x;
