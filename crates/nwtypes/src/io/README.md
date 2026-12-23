# Binary reads

`read_bytes_or_err` fails on a short read. Use `read_fixed_count_seq` when the
caller knows the number of records, or `streamext` when the stream supplies the
count.

Use `swap_endian` for byte order and `expect` to report a failed format check as
an `ExpectationError`.
