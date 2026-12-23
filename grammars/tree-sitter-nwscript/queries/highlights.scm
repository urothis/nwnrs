; Shared presentation query for editors which embed tree-sitter-nwscript.
; Semantic tokens and diagnostics continue to come from nwlsp.
(line_comment) @comment
(block_comment) @comment
(preprocessor_directive) @keyword.directive
(attribute) @attribute
(attribute_entry name: (identifier) @attribute)
(macro_definition "macro_rules" @keyword)
(macro_definition "proc_macro" @keyword)
(macro_definition name: (identifier) @function)
(macro_invocation name: (identifier) @function.macro)
(macro_variable) @variable.special
(enum_definition "enum" @keyword)
(enum_definition name: (identifier) @type)
(enum_variant name: (identifier) @constant)
(type_alias_definition "type" @keyword)
(type_alias_definition name: (identifier) @type)
(struct_definition "struct" @keyword)
(struct_definition name: (identifier) @type)
(function_definition return_type: (type_specifier) @type)
(function_definition name: (identifier) @function)
(parameter name: (identifier) @variable.parameter)
(declaration type: (type_specifier) @type)
(declarator name: (identifier) @variable)
(builtin_type) @type.builtin
(static_assert_statement "static_assert" @keyword)
(if_statement "if" @keyword)
(if_statement "else" @keyword)
(switch_statement "switch" @keyword)
(while_statement "while" @keyword)
(do_while_statement "do" @keyword)
(do_while_statement "while" @keyword)
(for_statement "for" @keyword)
(return_statement "return" @keyword)
(break_statement "break" @keyword)
(continue_statement "continue" @keyword)
(case_statement "case" @keyword)
(default_statement "default" @keyword)
(match_expression "match" @keyword)
(match_arm "if" @keyword)
(match_pattern "_" @constant.builtin)
(boolean) @constant.builtin
(magic_constant) @constant.builtin
(number) @number
(string) @string
(qualified_identifier) @type
(postfix_expression) @function.call
(identifier) @variable
