-- A figure that could not be measured is NULL, never 0. The app '' is the
-- recorder itself: its `open` says for how long that hour was recorded.
CREATE TABLE usage (
  hour INTEGER, app TEXT,
  screen REAL,     -- seconds in front of the user
  open REAL,       -- seconds running
  cpu REAL,        -- seconds of one core
  memory REAL,     -- bytes times seconds
  peak REAL,       -- most bytes of memory at once
  read REAL, written REAL,   -- bytes from and to disks
  received REAL, sent REAL,  -- bytes from and to the network
  opened REAL,     -- times started
  PRIMARY KEY (hour, app)) WITHOUT ROWID;
CREATE TABLE access (id INTEGER PRIMARY KEY, app TEXT, kind TEXT, start REAL, end REAL);
CREATE INDEX access_app ON access (app, kind, end);
CREATE TABLE disk (day TEXT, app TEXT, program REAL, data REAL, PRIMARY KEY (day, app)) WITHOUT ROWID;
CREATE TABLE memo (name TEXT PRIMARY KEY, value TEXT) WITHOUT ROWID;
