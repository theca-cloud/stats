-- What stats.theca.rs keeps (README: What it keeps). No table holds an IP address,
-- and none may: a test reads the schema for one. Days are UTC dates.
--
-- Every table has a numeric key; an installation's UUID is the only id that
-- leaves the database (it is the installation's own, sent by it).

-- The update checks, counted without any id: one row per combination and day.
-- new_day/new_week/new_month say it was the installation's first check of that
-- UTC day, ISO week, month, so the active installations are counted without
-- knowing who is who.
CREATE TABLE check_count (
    pk bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    day date NOT NULL,
    component text NOT NULL CHECK (component IN ('instance', 'computer')),
    version text NOT NULL,
    os text NOT NULL,
    arch text NOT NULL,
    package text NOT NULL,
    new_day boolean NOT NULL,
    new_week boolean NOT NULL,
    new_month boolean NOT NULL,
    count bigint NOT NULL CHECK (count > 0),
    UNIQUE (day, component, version, os, arch, package, new_day, new_week, new_month)
);

-- An installation that reports: an instance or a computer app, by its own random id.
CREATE TABLE installation (
    pk bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    uuid uuid NOT NULL UNIQUE,
    component text NOT NULL CHECK (component IN ('instance', 'computer')),
    first_seen date NOT NULL,
    last_seen date NOT NULL
);

-- One report a day at most: a second one the same day replaces the first.
-- Deleted after 13 months.
CREATE TABLE report (
    pk bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    installation bigint NOT NULL REFERENCES installation (pk) ON DELETE CASCADE,
    day date NOT NULL,
    version text NOT NULL,
    os text NOT NULL,
    arch text NOT NULL,
    package text NOT NULL,
    counts jsonb NOT NULL,
    UNIQUE (installation, day)
);

-- An installation erased on request, counted without its id: how long it had
-- reported, in buckets.
CREATE TABLE departure (
    pk bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    day date NOT NULL,
    component text NOT NULL CHECK (component IN ('instance', 'computer')),
    version text NOT NULL,
    reported_days text NOT NULL CHECK (reported_days IN ('<7', '<30', '<90', '<365', 'more')),
    count bigint NOT NULL CHECK (count > 0),
    UNIQUE (day, component, version, reported_days)
);
