-- Only the other database defines solo. The call names hr.
CREATE FUNCTION other.solo AS 'com.example.Solo';
CREATE VIEW other.run_solo AS SELECT hr.solo(1) AS x;
