CREATE FUNCTION run() RETURNS integer LANGUAGE sql AS $$ SELECT hr.fn(); $$;
