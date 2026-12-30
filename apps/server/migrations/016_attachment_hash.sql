-- SHA-256 of each encrypted file exactly as stored (src/routes/attachments.ts).
-- The apps send the same hash inside the end-to-end encrypted message and
-- check it on download, so whoever serves a file cannot swap it; here it lets
-- files be addressed and checked by their content later (volunteer nests,
-- object storage). NULL for files uploaded before this column existed.
ALTER TABLE attachments ADD COLUMN sha256 BYTEA;
