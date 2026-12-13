PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;

CREATE TABLE IF NOT EXISTS binaries (
    id INTEGER PRIMARY KEY,
    path TEXT UNIQUE NOT NULL,
    package TEXT NOT NULL,
    relative TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS executions (
    time_us INTEGER NOT NULL,
    image INTEGER NOT NULL REFERENCES binaries,
    script INTEGER REFERENCES binaries,
    uid INTEGER NOT NULL,
    pid INTEGER NOT NULL,
    ppid INTEGER NOT NULL,
    parent TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS by_time ON executions(time_us);
CREATE VIEW IF NOT EXISTS uses AS
    SELECT time_us, uid, image AS binary FROM executions
    UNION ALL
    SELECT time_us, uid, script FROM executions WHERE script IS NOT NULL;

CREATE TABLE IF NOT EXISTS installed (
    package TEXT NOT NULL,
    source TEXT NOT NULL,
    target TEXT NOT NULL,
    PRIMARY KEY (package, source, target)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sessions (
    id INTEGER PRIMARY KEY,
    started INTEGER NOT NULL,
    heartbeat INTEGER NOT NULL,
    ring_full INTEGER NOT NULL DEFAULT 0,
    path_errors INTEGER NOT NULL DEFAULT 0,
    queue_full INTEGER NOT NULL DEFAULT 0
);
