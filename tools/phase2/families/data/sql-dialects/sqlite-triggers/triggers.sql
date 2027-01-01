-- Trigger headers and bodies. A body ends at END after a semicolon.
CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT, qty INT);
CREATE TABLE log (item INT, what TEXT);
CREATE TABLE stock (item INT UNIQUE, qty INT);
CREATE VIEW item_names AS SELECT id, name FROM items;

CREATE TRIGGER items_added AFTER INSERT ON items WHEN new.qty > 0
BEGIN
  INSERT INTO log VALUES (new.id, CASE WHEN new.qty > 9 THEN 'many; END;' ELSE 'few' END);
  INSERT INTO stock (item, qty) VALUES (new.id, new.qty) ON CONFLICT (item) DO UPDATE SET qty = qty + excluded.qty;
END;
CREATE TEMP TRIGGER IF NOT EXISTS items_changed UPDATE OF qty, name ON main.items FOR EACH ROW
BEGIN
  UPDATE OR IGNORE stock SET qty = new.qty FROM log WHERE stock.item = new.id;
  REPLACE INTO log SELECT id, 'again' FROM items;
END;
CREATE TRIGGER "names insert" INSTEAD OF INSERT ON item_names
BEGIN
  INSERT INTO items (name) VALUES (new.name);
  SELECT RAISE(ABORT, 'no; name') WHERE new.name IS NULL;
END;
CREATE TRIGGER main.items_gone BEFORE DELETE ON "items" BEGIN DELETE FROM stock WHERE item = old.id; END;
CREATE TABLE after_all (id);
