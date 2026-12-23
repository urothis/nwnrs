# Resource checksums

Use `sha1_digest`, `sha256_digest`, or `md5_digest` to hash bytes. Each returns a
distinct digest type.

NWSync uses SHA-1 to identify payloads. Use `parse_sha1_digest` to read a hex
digest and `EMPTY_SHA1_DIGEST` for a required slot with no known hash.
