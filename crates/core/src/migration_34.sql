ALTER TABLE accounts ADD COLUMN signed_out INTEGER NOT NULL DEFAULT 0 CHECK (signed_out IN (0, 1));
CREATE TABLE account_namespace (namespace BLOB NOT NULL CHECK(length(namespace)=16));
INSERT INTO account_namespace VALUES(randomblob(16));
