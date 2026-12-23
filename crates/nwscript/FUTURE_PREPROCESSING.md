# Proposal for typed flags

Add flag families to `nwscript::extension`. Check types after include,
define and macro expansion, then emit ordinary integer expressions for the
vanilla compiler. Declaration and conversion syntax are still open.

## Rules

- Members can use constant integer expressions, including `nwscript.nss`
  constants. Reuse existing constants without redeclaring them. Allow zero,
  duplicate values and composite masks. Skip enum exhaustiveness checks.
- Track families through variables, fields, aliases, parameters, returns
  and assignments. Require explicit conversions to and from raw integers.
- Keep the family through nested `|`, `&`, `^` and compound assignments.
  Support equality and explicit nonzero tests. Defer shifts and `~` until
  width and masking rules are settled.
- Report mixed families, invalid conversions, overflow and invalid members at
  the original source location.

## Implementation and tests

1. Extend `extended_frontend.rs` and its integer evaluator. Lower types and
   members in `extension_lowering.rs`. Add an example using a game constant.
   Check generated and handwritten declarations, plus unchanged vanilla scripts.
2. Test symbols, references, rename, hover, completion, highlighting and
   diagnostics in `nwpkg` and `nwlsp`, including incomplete declarations.
3. Update the Tree-sitter grammar, queries and corpus. Regenerate the parser,
   node types and grammar JSON. Check the packaged grammar and run the
   corpus, packaging and language server tests.
