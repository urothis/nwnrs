# Length-prefixed streams

Choose a `SizePrefix` that matches the width of the little-endian length field.
For bytes, pair `read_size_prefixed_bytes` with `write_size_prefixed_bytes`. For
game text, use `read_size_prefixed_nwn_text` and `write_size_prefixed_nwn_text`.

For a sequence, the prefix counts items. Pass a reader or writer for one item to
`read_size_prefixed_seq` or `write_size_prefixed_seq`.
