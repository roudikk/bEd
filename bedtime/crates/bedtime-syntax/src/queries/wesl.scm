(function_decl (function_header name: (identifier) @name)) @outline.function
(struct_decl name: (identifier) @name) @outline.type
(struct_member name: (identifier) @name) @outline.field
(type_alias_decl name: (identifier) @name) @outline.type
(global_value_decl name: (identifier) @name) @outline.constant
(global_variable_decl (variable_decl name: (identifier) @name)) @outline.variable
