-- What a PostgreSQL lacks to stand in for a Redshift, and a time zone in which a day is not that
-- of UTC.
CREATE OR REPLACE VIEW public.svv_columns AS
    SELECT CAST(table_schema AS TEXT), CAST(table_name AS TEXT), CAST(column_name AS TEXT),
        ordinal_position, CASE data_type WHEN 'jsonb' THEN 'super' ELSE data_type END AS data_type
    FROM information_schema.columns;
CREATE OR REPLACE FUNCTION public.json_serialize(jsonb) RETURNS VARCHAR
    LANGUAGE sql AS 'SELECT CAST($1 AS VARCHAR)';
ALTER ROLE CURRENT_USER SET timezone TO 'America/New_York';
