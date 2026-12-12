; Supplement to tree-sitter-powershell's own highlights.scm (MIT): the crate captures only the `string_literal`
; supertype, which never matches a node, so strings stayed plain.

[
  (expandable_string_literal)
  (expandable_here_string_literal)
  (verbatim_string_characters)
  (verbatim_here_string_characters)
] @string
