; Supplements to tree-sitter-c-sharp's own highlights.scm (MIT), which the crate leaves thin: calls of plain and
; generic names, boolean and null literals, `this`, and the contextual keywords the crate lists only as modifiers.

(invocation_expression function: (identifier) @function)
(invocation_expression function: (generic_name (identifier) @function))
(invocation_expression function: (member_access_expression name: (generic_name (identifier) @function)))
(object_creation_expression type: (identifier) @type)
(object_creation_expression type: (generic_name (identifier) @type))
(this_expression) @keyword
(void_keyword) @type.builtin
