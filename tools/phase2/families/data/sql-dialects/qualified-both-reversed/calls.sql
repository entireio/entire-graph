-- As qualified-both, with the two definitions in the other order.
CREATE FUNCTION other.fn() RETURNS integer LANGUAGE sql AS $$ SELECT 2; $$;
CREATE FUNCTION hr.fn() RETURNS integer LANGUAGE sql AS $$ SELECT 1; $$;
CREATE FUNCTION run() RETURNS integer LANGUAGE sql AS $$ SELECT hr.fn(); $$;
