-- DELIMITER is a client command, so a body may contain semicolons.
CREATE TABLE `orders` (
  `id` int NOT NULL AUTO_INCREMENT,
  `total` decimal(10, 2) NOT NULL,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB;

DELIMITER //
CREATE PROCEDURE helper(IN a INT)
BEGIN
  UPDATE orders SET total = 0 WHERE id = a;
END //

CREATE PROCEDURE run(IN a INT)
BEGIN
  SELECT total FROM orders WHERE id = a;
  CALL helper(a);
END //
DELIMITER ;
