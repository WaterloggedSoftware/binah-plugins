-- What a PostgreSQL lacks to stand in for a Snowflake, and a time zone in which a day is not that
-- of UTC.
CREATE DOMAIN public.timestamp_ntz AS TIMESTAMP;
CREATE DOMAIN public.timestamp_ltz AS TIMESTAMPTZ;
CREATE DOMAIN public.timestamp_tz AS TIMESTAMPTZ;
CREATE DOMAIN public.variant AS JSONB;
CREATE FUNCTION public.to_varchar(jsonb) RETURNS TEXT LANGUAGE sql AS 'SELECT CAST($1 AS TEXT)';
CREATE FUNCTION public.to_varchar(timestamp, text) RETURNS TEXT LANGUAGE sql
    AS $$ SELECT to_char($1, replace($2, 'FF6', 'US')) $$;
CREATE FUNCTION public.to_varchar(time, text) RETURNS TEXT LANGUAGE sql
    AS 'SELECT to_char(CAST($1 AS INTERVAL), $2)';
CREATE FUNCTION public.dateadd(text, integer, date) RETURNS DATE LANGUAGE sql
    AS 'SELECT $3 + $2';
CREATE FUNCTION public.dayofweekiso(timestamp) RETURNS INTEGER LANGUAGE sql
    AS 'SELECT CAST(EXTRACT(isodow FROM $1) AS INTEGER)';
CREATE FUNCTION public.weekiso(timestamp) RETURNS INTEGER LANGUAGE sql
    AS 'SELECT CAST(EXTRACT(week FROM $1) AS INTEGER)';
CREATE FUNCTION public.contains(text, text) RETURNS BOOLEAN LANGUAGE sql
    AS 'SELECT strpos($1, $2) > 0';
CREATE VIEW public.as_snowflake AS
    SELECT CAST(table_schema AS TEXT), CAST(table_name AS TEXT), CAST(column_name AS TEXT),
        ordinal_position,
        CASE WHEN domain_name IS NOT NULL THEN upper(domain_name)
            WHEN data_type IN ('integer', 'bigint', 'smallint', 'numeric') THEN 'NUMBER'
            WHEN data_type IN ('real', 'double precision') THEN 'FLOAT'
            WHEN data_type LIKE 'char%' THEN 'TEXT'
            WHEN data_type LIKE 'time %' THEN 'TIME'
            ELSE upper(data_type) END AS data_type,
        CAST(CASE data_type WHEN 'numeric' THEN numeric_precision ELSE 38 END AS INTEGER) AS numeric_precision,
        CAST(CASE data_type WHEN 'numeric' THEN numeric_scale ELSE 0 END AS INTEGER) AS numeric_scale
    FROM information_schema.columns;
ALTER ROLE CURRENT_USER SET timezone TO 'America/New_York';
