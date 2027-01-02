CREATE TABLE orders (id INT PRIMARY KEY, total DECIMAL(10,2), state ENUM('new','paid'));
CREATE TABLE audit_log (order_id INT, note TEXT);
CREATE TABLE queue (order_id INT);

DELIMITER $$
CREATE DEFINER=`root`@`localhost` FUNCTION `tax`(amount DECIMAL(10,2)) RETURNS decimal(10,2) UNSIGNED
    READS SQL DATA
    DETERMINISTIC
    SQL SECURITY INVOKER
    COMMENT 'BEGIN is only text here'
BEGIN
  RETURN amount * 0.2;
END$$

CREATE FUNCTION label_of(a INT) RETURNS VARCHAR(20) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NO SQL
RETURN CONCAT('n', a)$$

CREATE DEFINER = CURRENT_USER() PROCEDURE IF NOT EXISTS shop.note(IN a INT, OUT b INT, INOUT c VARCHAR(10))
  LANGUAGE SQL NOT DETERMINISTIC MODIFIES SQL DATA
BEGIN
  INSERT INTO audit_log (order_id, note) VALUES (a, label_of(a)) ON DUPLICATE KEY UPDATE note = VALUES(note);
  SET b = (SELECT COUNT(*) FROM queue), @seen := 1;
END$$

CREATE DEFINER='admin'@'%' PROCEDURE run(IN a INT)
outer_block: BEGIN
  DECLARE done, more INT DEFAULT FALSE;
  DECLARE current_total DECIMAL(10,2) DEFAULT tax(1);
  DECLARE missing CONDITION FOR SQLSTATE '42S02';
  DECLARE totals CURSOR FOR SELECT total FROM orders WHERE state = 'new' FOR UPDATE;
  DECLARE CONTINUE HANDLER FOR NOT FOUND SET done = TRUE;
  DECLARE EXIT HANDLER FOR SQLEXCEPTION, SQLSTATE VALUE '23000', missing, 1062
  BEGIN
    GET DIAGNOSTICS CONDITION 1 @msg = MESSAGE_TEXT;
    ROLLBACK;
    RESIGNAL;
  END;

  START TRANSACTION;
  OPEN totals;
  read_loop: LOOP
    FETCH totals INTO current_total;
    IF done THEN
      LEAVE read_loop;
    ELSEIF EXISTS (SELECT 1 FROM queue WHERE order_id = a) THEN
      ITERATE read_loop;
    ELSE
      CALL `shop`.`note`(a, @b, @c);
    END IF;
  END LOOP read_loop;
  CLOSE totals;

  WHILE a < 10 DO SET a = a + 1; END WHILE;
  REPEAT
    DELETE FROM queue WHERE order_id = a ORDER BY order_id LIMIT 1;
  UNTIL a > (SELECT MAX(id) FROM orders) END REPEAT;

  CASE WHEN a = 1 THEN SELECT tax(total) INTO current_total FROM orders WHERE id = a LIMIT 1;
       ELSE SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'no; such'; END CASE;
  PREPARE stmt FROM 'SELECT 1'; EXECUTE stmt USING @a; DEALLOCATE PREPARE stmt;
  CREATE TEMPORARY TABLE scratch ENGINE=MEMORY SELECT order_id FROM audit_log;
  DROP TEMPORARY TABLE IF EXISTS scratch;
  COMMIT;
END outer_block$$

CREATE PROCEDURE only_call() CALL RUN(1)$$
CREATE FUNCTION metaphon RETURNS STRING SONAME 'udf_example.so'$$
DELIMITER ;
CALL run(3);
