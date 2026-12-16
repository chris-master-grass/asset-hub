CREATE TABLE IF NOT EXISTS vfs_mounts (
    id TEXT PRIMARY KEY NOT NULL,
    virtual_path TEXT COLLATE BINARY NOT NULL UNIQUE,
    instance_id TEXT COLLATE BINARY NOT NULL,
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1))
) STRICT;
CREATE INDEX IF NOT EXISTS vfs_mounts_by_instance ON vfs_mounts(instance_id);
