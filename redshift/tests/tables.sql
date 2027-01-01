-- Values that are awkward in every way known. For a Redshift, and for the PostgreSQL that
-- stands in for one once as-redshift.sql has been run there, with JSONB in place of SUPER.
DROP SCHEMA IF EXISTS plugin_test CASCADE;
CREATE SCHEMA plugin_test;
CREATE TABLE plugin_test.odd (
    i INTEGER, big BIGINT, small SMALLINT, n NUMERIC(12,3), fine NUMERIC(30,20), r REAL,
    f DOUBLE PRECISION, b BOOLEAN, t VARCHAR(100), c CHAR(5), d DATE, ts TIMESTAMP,
    tz TIMESTAMPTZ, tm TIME, j SUPER);
INSERT INTO plugin_test.odd VALUES
(1, 9007199254740993, 1, 1234.500, 0.1, 0.1, 0.1, TRUE, 'a', 'ab', '2024-02-29',
 '2024-02-29 23:30:00.25', '2024-06-30 23:30:00+00', '10:00:00', NULL),
(2, 9007199254740992, -3, -0.001, 0.10000000000000000001, 1.5, 1e300, FALSE, 'A', 'ab ', '2024-12-30',
 '2024-12-30 00:00:00', '2024-07-01 03:59:59+00', '10:00:01', NULL),
(3, -9223372036854775808, 0, 2, 2, -2.5, -1e300, TRUE, 'a ', '', '2024-12-29',
 '2024-12-29 12:00:00', '2024-07-01 04:00:00+00', NULL, NULL),
(4, 0, 7, 3, 3, 'NaN', 'NaN', NULL, '', NULL, '2025-01-05', '2025-01-05 00:00:59', NULL, NULL, NULL),
(5, 5, 7, NULL, NULL, 'Infinity', '-Infinity', NULL, 'it''s', 'x', '2027-01-03',
 '2027-01-03 23:59:59.999999', '2024-03-10 07:00:00+00', NULL, NULL),
(NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL),
(7, 7, 7, 7.125, 7, 0, 0, FALSE, 'back' || CHR(92) || 'slash', 'É', '0001-01-01',
 '0001-01-01 00:00:00', '2024-11-03 06:30:00+00', '00:00:00', NULL),
(8, 7, 7, 7.125, 7, 2.5, 2.5, FALSE, 'É%_', 'é', '9999-12-31', '9999-12-31 23:59:59',
 '2024-11-03 05:30:00+00', NULL, NULL),
(8, 7, 7, 7.125, 7, 2.5, 2.5, TRUE, 'a', 'b', '0044-03-15 BC', '0044-03-15 10:00:00 BC', NULL, NULL, NULL);
CREATE TABLE plugin_test.people (t VARCHAR(20), region VARCHAR(20), i INTEGER);
INSERT INTO plugin_test.people VALUES ('a', 'North', 30), ('a', 'south', 40), ('a ', 'South', 50),
    ('É%_', NULL, 20), ('nobody', 'North', 60), (NULL, 'south', 70);
CREATE TABLE plugin_test.regions (region CHAR(10), i INTEGER);
INSERT INTO plugin_test.regions VALUES ('North', 1), ('south', 2), (NULL, 3);
CREATE VIEW plugin_test.seen AS SELECT i, t FROM plugin_test.odd;
CREATE TABLE plugin_test.none (i INTEGER);
