-- Views, triggers, rules and policies, and what each depends on.
CREATE TABLE accounts (id int PRIMARY KEY, owner name, parent int, data jsonb);
CREATE TABLE history (id int, at timestamptz DEFAULT now());
CREATE TABLE regions (id int, name text);

CREATE FUNCTION allowed(n int) RETURNS bool LANGUAGE sql AS $$ SELECT n > 0 $$;
CREATE FUNCTION track() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO history (id) VALUES (NEW.id);
  RETURN NEW;
END $$;
CREATE FUNCTION on_ddl() RETURNS event_trigger LANGUAGE plpgsql AS $$ BEGIN RAISE NOTICE 'ddl; %', tg_tag; END $$;

CREATE OR REPLACE VIEW open_accounts (id, owner) WITH (security_barrier) AS
  SELECT a.id, a.owner FROM accounts AS a WHERE allowed(a.id) AND a.data @> '{"open": true}'
  WITH LOCAL CHECK OPTION;
CREATE TEMP VIEW recent AS
  WITH history AS (SELECT id FROM history WHERE at > now() - interval '1 day')
  SELECT h.id, extract(epoch FROM now()) AS secs, count(*) FILTER (WHERE h.id IS DISTINCT FROM 0) OVER w
  FROM history h LEFT JOIN regions USING (id), LATERAL (SELECT 1) one
  WINDOW w AS (PARTITION BY h.id);
CREATE RECURSIVE VIEW tree (id) AS
  SELECT id FROM accounts WHERE parent IS NULL
  UNION ALL
  SELECT a.id FROM accounts a JOIN tree t ON a.parent = t.id;
CREATE MATERIALIZED VIEW IF NOT EXISTS totals AS
  SELECT r.id, data #>> '{a,b}' AS path FROM regions r CROSS JOIN accounts TABLESAMPLE SYSTEM (10)
  WITH NO DATA;
CREATE UNIQUE INDEX totals_id ON totals (id);

CREATE TRIGGER accounts_track AFTER INSERT OR UPDATE OF owner, data ON accounts
  FOR EACH ROW WHEN (NEW.id IS NOT NULL) EXECUTE FUNCTION track();
CREATE CONSTRAINT TRIGGER accounts_late AFTER DELETE ON public.accounts FROM regions
  DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE PROCEDURE track();
CREATE TRIGGER view_insert INSTEAD OF INSERT ON open_accounts FOR EACH ROW EXECUTE FUNCTION track();
CREATE EVENT TRIGGER ddl_watch ON ddl_command_end WHEN TAG IN ('CREATE TABLE') EXECUTE FUNCTION on_ddl();
CREATE RULE keep AS ON DELETE TO accounts DO ALSO (
  INSERT INTO history (id) VALUES (OLD.id);
  NOTIFY accounts_changed
);
ALTER TABLE accounts ENABLE ROW LEVEL SECURITY;
CREATE POLICY own_rows ON accounts AS RESTRICTIVE FOR SELECT TO PUBLIC USING (owner = current_user AND allowed(id));
CREATE TABLE last_table (id int);
