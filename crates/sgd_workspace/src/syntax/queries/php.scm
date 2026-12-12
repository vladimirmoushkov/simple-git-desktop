; Supplement to tree-sitter-php's own highlights.scm (MIT): the names of declared classes, interfaces, traits and
; enums, which the crate leaves plain.

(class_declaration name: (name) @type)
(interface_declaration name: (name) @type)
(trait_declaration name: (name) @type)
(enum_declaration name: (name) @type)
(object_creation_expression (name) @type)
(base_clause (name) @type)
(named_type (name) @type)
