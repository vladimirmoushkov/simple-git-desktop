; Supplement to tree-sitter-rust's own highlights.scm (MIT): it captures numbers as `@constant.builtin` (the same as
; `true`), which would colour them as keywords.

[
  (integer_literal)
  (float_literal)
] @number
