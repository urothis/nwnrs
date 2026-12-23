# EXO compression markers

`EXO_RES_FILE_COMPRESSED_BUF_MAGIC` identifies a compressed buffer.
`ExoResFileCompressionType` describes how an E1 archive stores an entry.

Use `compressedbuf` to unpack the bytes, or `erf` and `key` to read whole
archives.
