// Tree-sitter grammar for NWScript and the source-level nwnrs extensions.
//
// This grammar deliberately describes syntax, not the compiler's semantic
// model.  Name resolution, project macros, enum checking, and lowering remain
// owned by nwscript/nwlsp.  Keeping this parser permissive is important
// for editor use: an incomplete buffer should still produce useful nodes.
module.exports = grammar({
  name: 'nwscript',

  extras: $ => [
    /\s/,
    $.line_comment,
    $.block_comment,
  ],

  word: $ => $.identifier,

  conflicts: $ => [
    [$.identifier, $.qualified_identifier],
    [$.type_specifier, $.expression],
    [$.type_specifier, $.primary_expression],
    [$.declaration, $.expression_statement],
    [$.default_statement],
    [$.case_statement],
    [$.enum_definition],
    [$.static_assert_statement],
    [$.do_while_statement],
    [$.if_statement],
    [$.assignment_expression],
  ],

  rules: {
    source_file: $ => repeat(choice(
      $.preprocessor_directive,
      $.attribute,
      $.include_directive,
      $.macro_definition,
      $.enum_definition,
      $.type_alias_definition,
      $.struct_definition,
      $.function_definition,
      $.statement,
      $.macro_invocation,
    )),

    // The compiler accepts C-style directives and a few nwnrs-only
    // declarations.  A whole-line token is intentional: it keeps malformed
    // directives recoverable without letting a payload consume the next item.
    preprocessor_directive: $ => seq(
      '#',
      field('directive', choice(
        'define', 'if', 'ifdef', 'ifndef', 'elif', 'else', 'endif',
        'undef', 'pragma', 'error', 'line',
      )),
      optional(field('payload', $.preprocessor_payload)),
    ),
    preprocessor_payload: _ => token(/[ \t]+[^\r\n]*/),
    // Keep includes structural: clients use the path field for navigation and
    // project discovery.  Macro and angle-bracket paths are accepted because
    // the compiler/frontend can resolve them after preprocessing.
    include_directive: $ => seq('#', 'include', field('path', $.include_path)),
    include_path: $ => choice(
      $.string,
      $.identifier,
      $.qualified_identifier,
      $.macro_variable,
      seq('<', repeat1(choice($.identifier, $.number, $.operator, $.punctuation)), '>'),
    ),

    attribute: $ => prec(2, seq(
      '#', '[',
      commaSep1($.attribute_entry),
      optional(','),
      ']',
    )),
    attribute_entry: $ => seq(
      field('namespace', $.identifier),
      repeat(seq('::', field('name', $.identifier))),
      optional($.argument_list),
    ),

    macro_definition: $ => choice(
      seq('macro_rules', '!', field('name', $.identifier), $.token_tree_group),
      seq('proc_macro', '!', field('name', $.qualified_identifier), $.token_tree_group),
    ),
    macro_invocation: $ => seq(
      field('name', choice($.identifier, $.qualified_identifier)),
      '!',
      $.token_tree_group,
    ),

    // Balanced token trees are used by both macro definitions and invocations.
    // They intentionally admit keywords and otherwise unknown leaves: macro
    // expansion owns the meaning of those tokens.
    token_tree_group: $ => choice(
      seq('(', repeat($.token_tree), ')'),
      seq('[', repeat($.token_tree), ']'),
      seq('{', repeat($.token_tree), '}'),
    ),
    token_tree: $ => choice(
      $.token_tree_group,
      $.macro_variable,
      $.string,
      $.number,
      $.identifier,
      $.operator,
      $.punctuation,
      $.hash,
    ),
    macro_variable: $ => seq('$', choice('$', $.identifier, $.token_tree_group)),

    // Source-level extension declarations.
    enum_definition: $ => seq(
      'enum',
      field('name', $.identifier),
      optional(seq(':', field('backing_type', $.builtin_type))),
      '{',
      repeat($.enum_variant),
      '}',
      optional(';'),
    ),
    enum_variant: $ => seq(
      repeat($.attribute),
      field('name', $.identifier),
      optional(seq('=', field('value', $.expression))),
      optional(','),
    ),
    type_alias_definition: $ => seq(
      'type',
      field('name', $.identifier),
      '=',
      field('target', $.type_specifier),
      ';',
    ),
    static_assert_statement: $ => seq(
      'static_assert',
      '(',
      field('condition', $.expression),
      optional(seq(',', field('message', $.string))),
      ')',
      optional(';'),
    ),

    struct_definition: $ => seq(
      'struct',
      field('name', $.identifier),
      '{',
      repeat($.struct_field),
      '}',
      ';',
    ),
    struct_field: $ => seq(
      field('type', $.type_specifier),
      commaSep1($.declarator),
      ';',
    ),

    function_definition: $ => seq(
      field('return_type', $.type_specifier),
      field('name', $.identifier),
      $.parameter_list,
      choice($.block, ';'),
    ),
    parameter_list: $ => seq(
      '(',
      optional(commaSep1($.parameter)),
      ')',
    ),
    parameter: $ => seq(
      field('type', $.type_specifier),
      field('name', $.identifier),
      optional(seq('=', field('default', $.parameter_default))),
    ),
    parameter_default: $ => $.unary_expression,

    declaration: $ => seq(
      field('type', $.type_specifier),
      commaSep1($.declarator),
      ';',
    ),
    declarator: $ => seq(
      field('name', $.identifier),
      optional(seq('=', field('value', $.expression))),
    ),
    type_specifier: $ => seq(
      optional('const'),
      choice(
        $.builtin_type,
        seq('struct', $.identifier),
        $.identifier,
      ),
    ),
    builtin_type: _ => choice(
      'void', 'int', 'float', 'string', 'object', 'vector',
      'location', 'effect', 'event', 'talent', 'itemproperty', 'action',
      'json', 'sqlquery', 'cassowary', 'tokenstream', 'tokenstream_list',
      'token_cursor', 'quote_bindings',
    ),

    statement: $ => choice(
      $.block,
      $.if_statement,
      $.switch_statement,
      $.while_statement,
      $.do_while_statement,
      $.for_statement,
      $.return_statement,
      $.break_statement,
      $.continue_statement,
      $.declaration,
      $.static_assert_statement,
      $.expression_statement,
      $.empty_statement,
    ),
    block: $ => seq('{', repeat(choice($.statement, $.macro_invocation, $.attribute)), '}'),
    if_statement: $ => seq(
      'if', '(', field('condition', $.expression), ')',
      field('consequence', $.statement),
      optional(seq('else', field('alternative', $.statement))),
    ),
    while_statement: $ => seq('while', '(', $.expression, ')', $.statement),
    do_while_statement: $ => seq('do', $.statement, 'while', '(', $.expression, ')', optional(';')),
    for_statement: $ => seq(
      'for', '(',
      optional(choice($.for_declaration, $.expression)), ';',
      optional($.expression), ';',
      optional($.expression),
      ')',
      $.statement,
    ),
    for_declaration: $ => seq(field('type', $.type_specifier), commaSep1($.declarator)),
    switch_statement: $ => seq(
      'switch', '(', $.expression, ')',
      '{', repeat(choice($.case_statement, $.default_statement, $.statement)), '}',
    ),
    case_statement: $ => seq('case', $.expression, ':', repeat($.statement)),
    default_statement: $ => seq('default', ':', repeat($.statement)),
    return_statement: $ => seq('return', optional($.expression), ';'),
    break_statement: _ => seq('break', ';'),
    continue_statement: _ => seq('continue', ';'),
    empty_statement: _ => ';',
    expression_statement: $ => seq($.expression, ';'),

    // Match is an expression in the extension frontend, unlike switch.
    match_expression: $ => seq(
      'match',
      field('scrutinee', $.expression),
      '{',
      repeat1($.match_arm),
      '}',
    ),
    match_arm: $ => seq(
      commaSep1($.match_pattern),
      optional(seq('if', field('guard', $.expression))),
      '=>',
      field('value', choice($.expression, $.match_block_value)),
      optional(','),
    ),
    match_block_value: $ => seq(
      '{',
      repeat(choice($.statement, $.macro_invocation, $.attribute)),
      optional($.expression),
      '}',
    ),
    match_pattern: $ => prec.left(2, seq(
      choice('_', $.qualified_identifier, $.literal),
      repeat(seq('|', choice('_', $.qualified_identifier, $.literal))),
    )),

    expression: $ => $.assignment_expression,
    assignment_expression: $ => choice(
      prec.right(0, seq(
        field('left', $.conditional_expression),
        field('operator', $.assignment_operator),
        field('right', $.assignment_expression),
      )),
      $.conditional_expression,
    ),
    assignment_operator: _ => choice('=', '+=', '-=', '*=', '/=', '%=', '&=', '|=', '^=', '<<=', '>>=', '>>>=') ,
    conditional_expression: $ => choice(
      prec.right(2, seq($.logical_or_expression, '?', $.expression, ':', $.expression)),
      $.logical_or_expression,
    ),
    logical_or_expression: $ => prec.left(3, seq($.logical_and_expression, repeat(seq('||', $.logical_and_expression)))),
    logical_and_expression: $ => prec.left(4, seq($.bitwise_or_expression, repeat(seq('&&', $.bitwise_or_expression)))),
    bitwise_or_expression: $ => prec.left(5, seq($.bitwise_xor_expression, repeat(seq('|', $.bitwise_xor_expression)))),
    bitwise_xor_expression: $ => prec.left(6, seq($.bitwise_and_expression, repeat(seq('^', $.bitwise_and_expression)))),
    bitwise_and_expression: $ => prec.left(7, seq($.equality_expression, repeat(seq('&', $.equality_expression)))),
    equality_expression: $ => prec.left(8, seq($.relational_expression, repeat(seq(choice('==', '!='), $.relational_expression)))),
    relational_expression: $ => prec.left(9, seq($.shift_expression, repeat(seq(choice('<', '<=', '>', '>='), $.shift_expression)))),
    shift_expression: $ => prec.left(10, seq($.additive_expression, repeat(seq(choice('<<', '>>', '>>>'), $.additive_expression)))),
    additive_expression: $ => prec.left(11, seq($.multiplicative_expression, repeat(seq(choice('+', '-'), $.multiplicative_expression)))),
    multiplicative_expression: $ => prec.left(12, seq($.unary_expression, repeat(seq(choice('*', '/', '%'), $.unary_expression)))),
    unary_expression: $ => choice(
      prec(13, seq(choice('!', '~', '-', '+', '++', '--'), $.unary_expression)),
      $.postfix_expression,
    ),
    postfix_expression: $ => choice(
      $.primary_expression,
      prec.left(14, seq($.postfix_expression, $.argument_list)),
      prec.left(14, seq($.postfix_expression, '[', $.expression, ']')),
      prec.left(14, seq($.postfix_expression, '.', $.identifier)),
      prec.left(14, seq($.postfix_expression, '++')),
      prec.left(14, seq($.postfix_expression, '--')),
    ),
    argument_list: $ => seq('(', optional(commaSep1($.expression)), ')'),
    primary_expression: $ => choice(
      $.literal,
      $.identifier,
      $.qualified_identifier,
      $.parenthesized_expression,
      $.vector_literal,
      $.match_expression,
    ),
    vector_literal: $ => seq('[', optional(commaSep1($.expression)), ']'),
    parenthesized_expression: $ => seq('(', $.expression, ')'),
    qualified_identifier: $ => seq($.identifier, repeat1(seq('::', $.identifier))),
    literal: $ => choice(
      $.number,
      $.string,
      $.boolean,
      $.magic_constant,
    ),
    boolean: _ => choice('TRUE', 'FALSE', 'JSON_TRUE', 'JSON_FALSE'),
    magic_constant: _ => choice(
      'OBJECT_SELF', 'OBJECT_INVALID', 'LOCATION_INVALID', 'JSON_NULL',
      'JSON_OBJECT', 'JSON_ARRAY', 'JSON_STRING',
      'ENGINE_NUM_STRUCTURES', /ENGINE_STRUCTURE_[0-9]/,
      '__FUNCTION__', '__FILE__', '__LINE__', '__DATE__', '__TIME__',
    ),
    number: _ => token(choice(
      /(?:0[xX][0-9A-Fa-f]+|0[bB][01]+|0[oO][0-7]+)/,
      /(?:[0-9]+\.[0-9]*|\.[0-9]+)(?:[eE][+-]?[0-9]+)?[fF]?/,
      /[0-9]+(?:[eE][+-]?[0-9]+)[fF]?/,
      /[0-9]+/,
    )),
    string: _ => token(choice(
      /"(?:\\.|[^"\\\r\n])*"/,
      /[rR]"(?:""|[^"\r\n])*"/,
      /[hH]"(?:\\.|[^"\\\r\n])*"/,
    )),

    identifier: _ => /[A-Za-z_][A-Za-z0-9_]*/,
    operator: _ => /[-+*/%<>=!&|^~?:.,;]/,
    punctuation: _ => /[()\[\]{};,.:]/,
    hash: _ => '#',
    line_comment: _ => token(seq('//', /[^\r\n]*/)),
    block_comment: _ => token(seq('/*', repeat(choice(/[^*]/, /\*[^/]/)), optional('*/'))),
  },
});

function commaSep1(rule) {
  return seq(rule, repeat(seq(',', rule)));
}
