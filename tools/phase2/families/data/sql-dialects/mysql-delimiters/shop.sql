-- The delimiter changes several times and comes back.
USE shop
CREATE TABLE orders (id INT PRIMARY KEY, total INT);

DELIMITER //
CREATE PROCEDURE first_one(IN a INT)
BEGIN
  UPDATE orders SET total = 0 WHERE id = a;
END //
CREATE PROCEDURE second_one() BEGIN CALL first_one(1); END//
DELIMITER $$
CREATE PROCEDURE third_one()
BEGIN
  CALL second_one();
END$$
delimiter ;;
CREATE PROCEDURE fourth_one()
BEGIN
  SELECT 'a;;b // $$' FROM orders;
  CALL third_one;
END;;
DELIMITER |
CREATE PROCEDURE fifth_one() CALL fourth_one |
DELIMITER go_now
CREATE PROCEDURE sixth_one() CALL fifth_one()
go_now
DELIMITER ;
-- Drivers send a routine as one statement, without the client command.
CREATE PROCEDURE seventh_one(IN a INT)
BEGIN
  IF a > 0 THEN
    SELECT CASE WHEN total > 1 THEN 1 ELSE 2 END FROM orders;
    CASE a WHEN 1 THEN CALL sixth_one(); ELSE BEGIN END; END CASE;
  END IF;
END;
SELECT * FROM orders\G
CREATE TABLE tail (id INT);
