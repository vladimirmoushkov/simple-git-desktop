//! Tests of the syntax colouring: the extension map, every highlight query compiling against its grammar, a short
//! sample per language with asserted classes for a few key tokens, and the limits. C# has no tests of
//! `SyntaxService` to port (it tokenizes through TextMateSharp, which is not under test).

use super::Class::{self, Comment, Function, Keyword, Number, String as Str, Tag, Type};
use super::highlight;
use super::languages::{Lang, language_for};
use super::syntax_service::colour_text_for_tests;

/// Every coloured token of `text` as (its text, class), in order.
fn tokens(path: &str, text: &str) -> Vec<(String, Class)> {
    colour_text_for_tests(path, text).unwrap_or_else(|| panic!("{path}: no colours"))
}

/// Asserts each (token text, class) pair is among the tokens of `text`.
fn expect(path: &str, text: &str, wanted: &[(&str, Class)]) {
    let found = tokens(path, text);
    for (token, class) in wanted {
        assert!(
            found.iter().any(|(t, c)| t == token && c == class),
            "{path}: expected {token:?} as {class:?}; got {found:?}"
        );
    }
}

/// Asserts `token` is not coloured as `class` anywhere in `text`.
fn expect_not(path: &str, text: &str, token: &str, class: Class) {
    let found = tokens(path, text);
    assert!(
        !found.iter().any(|(t, c)| t == token && *c == class),
        "{path}: {token:?} must not be {class:?}: {found:?}"
    );
}

#[test]
fn every_language_has_a_grammar_that_loads() {
    for lang in Lang::ALL {
        let Some(language) = lang.grammar() else { continue };
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&language).unwrap_or_else(|error| panic!("{lang:?}: {error}"));
    }
}

#[test]
fn highlight_queries_compile() {
    let mut failures = Vec::new();
    for lang in Lang::ALL {
        let Some(source) = lang.query_source() else { continue };
        if let Err(error) = tree_sitter::Query::new(&lang.language(), &source) {
            failures.push(format!("{lang:?}: {error:?}"));
        } else {
            assert!(highlight::has_query(*lang), "{lang:?}");
        }
    }
    assert!(failures.is_empty(), "queries that do not compile:\n{}", failures.join("\n"));
}

#[test]
fn extensions_and_file_names_pick_the_grammar() {
    let cases = [
        ("src/Program.cs", Lang::CSharp),
        ("a/b/lib.rs", Lang::Rust),
        ("x.JS", Lang::JavaScript),
        ("x.tsx", Lang::Tsx),
        ("x.ts", Lang::TypeScript),
        ("package.json", Lang::Json),
        ("tsconfig.json", Lang::Json),
        ("x.py", Lang::Python),
        ("README.md", Lang::Markdown),
        ("App.csproj", Lang::Xml),
        ("MainWindow.axaml", Lang::Xml),
        ("Strings.resx", Lang::Xml),
        ("index.html", Lang::Html),
        ("site.css", Lang::Css),
        ("main.go", Lang::Go),
        ("Main.java", Lang::Java),
        ("a.c", Lang::C),
        ("a.h", Lang::Cpp),
        ("a.hpp", Lang::Cpp),
        ("run.sh", Lang::Bash),
        (".bashrc", Lang::Bash),
        ("ci.yml", Lang::Yaml),
        ("Cargo.toml", Lang::Toml),
        ("Cargo.lock", Lang::Toml),
        ("a.rb", Lang::Ruby),
        ("Gemfile", Lang::Ruby),
        ("index.php", Lang::Php),
        ("App.swift", Lang::Swift),
        ("build.ps1", Lang::PowerShell),
        ("Makefile", Lang::Make),
        ("rules.mk", Lang::Make),
        ("app.ini", Lang::Ini),
        (".editorconfig", Lang::Ini),
        ("Dockerfile", Lang::Dockerfile),
        ("Dockerfile.dev", Lang::Dockerfile),
        ("Main.kt", Lang::Kotlin),
        ("schema.sql", Lang::Sql),
        ("CMakeLists.txt", Lang::CMake),
        ("a.cmake", Lang::CMake),
        ("main.tf", Lang::Hcl),
        (".gitignore", Lang::Gitignore),
        (".gitattributes", Lang::Gitattributes),
        ("COMMIT_EDITMSG", Lang::GitCommit),
        ("git-rebase-todo", Lang::GitRebase),
        ("a.patch", Lang::Diff),
        ("a.cu", Lang::Cuda),
        ("Jenkinsfile", Lang::Groovy),
        (".env", Lang::Properties),
    ];
    for (path, lang) in cases {
        assert_eq!(language_for(path), Some(lang), "{path}");
    }
    for path in ["notes.txt", "LICENSE", "image.png", "a.lock", "Makefile.bak"] {
        assert_eq!(language_for(path), None, "{path}");
    }
}

#[test]
fn csharp() {
    let source = "using System;\n// note\nnamespace Demo\n{\n    public class Greeter\n    {\n        private readonly string _name = \"hi\";\n        public int Count(int a) { return Helper(a) + 42; }\n        void Run() { var g = new Greeter(); g.Count(1); Console.WriteLine(true); }\n    }\n}\n";
    expect(
        "A.cs",
        source,
        &[
            ("using", Keyword),
            ("// note", Comment),
            ("public", Keyword),
            ("class", Keyword),
            ("Greeter", Type),
            ("\"hi\"", Str),
            ("42", Number),
            ("Count", Function),
            ("Helper", Function),
            ("WriteLine", Function),
            ("true", Keyword),
        ],
    );
    expect_not("A.cs", source, "_name", Keyword);
}

#[test]
fn rust() {
    let source = "use std::fmt;\n/// Docs\nfn main() {\n    let x: u32 = 5;\n    println!(\"hi {}\", x);\n    foo(x);\n}\nstruct Point { x: i32 }\n";
    expect(
        "a.rs",
        source,
        &[
            ("use", Keyword),
            ("/// Docs", Comment),
            ("fn", Keyword),
            ("main", Function),
            ("u32", Type),
            ("5", Number),
            ("\"hi {}\"", Str),
            ("foo", Function),
            ("Point", Type),
        ],
    );
}

#[test]
fn javascript() {
    let source = "const a = 1;\nfunction f(x) { return x + \"s\"; } // c\nclass Box {}\nf(a);\nconst t = true;\n";
    expect(
        "a.js",
        source,
        &[
            ("const", Keyword),
            ("1", Number),
            ("function", Keyword),
            ("f", Function),
            ("\"s\"", Str),
            ("// c", Comment),
            ("class", Keyword),
            ("Box", Type),
            ("true", Keyword),
        ],
    );
}

#[test]
fn typescript() {
    let source = "interface Foo { a: number }\nlet x: string = \"s\";\nfunction g<T>(v: T): void {}\ng(1);\n";
    expect(
        "a.ts",
        source,
        &[
            ("interface", Keyword),
            ("Foo", Type),
            ("number", Type),
            ("string", Type),
            ("\"s\"", Str),
            ("function", Keyword),
            ("g", Function),
            ("1", Number),
        ],
    );
}

#[test]
fn tsx() {
    let source = "const el = <div className=\"a\">{x}</div>;\nfunction C(p: Props): JSX.Element { return el; }\n";
    expect(
        "a.tsx",
        source,
        &[("const", Keyword), ("div", Tag), ("\"a\"", Str), ("function", Keyword), ("Props", Type)],
    );
}

#[test]
fn json() {
    let source = "{\"a\": [1, true, null, \"s\"], \"b\": {\"c\": 2.5}}\n";
    expect(
        "a.json",
        source,
        &[("\"a\"", Type), ("1", Number), ("true", Keyword), ("null", Keyword), ("\"s\"", Str), ("2.5", Number)],
    );
    expect_not("a.json", source, "\"a\"", Str);
}

#[test]
fn python() {
    let source = "def f(x):\n    return \"s\" + 1  # c\n\nclass Box:\n    pass\nf(True)\n";
    expect(
        "a.py",
        source,
        &[
            ("def", Keyword),
            ("f", Function),
            ("\"s\"", Str),
            ("1", Number),
            ("# c", Comment),
            ("class", Keyword),
            ("Box", Type),
            ("True", Keyword),
        ],
    );
}

#[test]
fn markdown() {
    let source = "# Title\n\ntext `code` here\n\n```\nblock\n```\n";
    expect("a.md", source, &[("# Title", Keyword)]);
}

#[test]
fn xml() {
    let source = "<?xml version=\"1.0\"?>\n<Project Sdk=\"x\">\n  <!-- c -->\n  <Item Include=\"a\" />\n</Project>\n";
    expect(
        "a.csproj",
        source,
        &[("Project", Tag), ("Sdk", Type), ("\"x\"", Str), ("<!-- c -->", Comment), ("Item", Tag)],
    );
}

#[test]
fn html() {
    let source = "<!DOCTYPE html>\n<div class=\"a\">hi</div>\n<!-- c -->\n";
    expect("a.html", source, &[("div", Tag), ("class", Type), ("\"a\"", Str), ("<!-- c -->", Comment)]);
}

#[test]
fn css() {
    let source = "a.b { color: red; margin: 0 4px; }\n/* c */\n@media (min-width: 3px) {}\n";
    expect("a.css", source, &[("/* c */", Comment), ("4", Number), ("@media", Keyword)]);
}

#[test]
fn go() {
    let source = "package main\nfunc main() {\n\tx := \"s\"\n\tfmt.Println(1)\n} // c\ntype T struct{}\n";
    expect(
        "a.go",
        source,
        &[
            ("package", Keyword),
            ("func", Keyword),
            ("main", Function),
            ("\"s\"", Str),
            ("Println", Function),
            ("1", Number),
            ("// c", Comment),
            ("T", Type),
        ],
    );
}

#[test]
fn java() {
    let source = "class A {\n    int f(String s) { return 1; } // c\n    void g() { f(\"x\"); }\n}\n";
    expect(
        "A.java",
        source,
        &[
            ("class", Keyword),
            ("A", Type),
            ("int", Type),
            ("String", Type),
            ("f", Function),
            ("return", Keyword),
            ("1", Number),
            ("// c", Comment),
            ("\"x\"", Str),
        ],
    );
}

#[test]
fn c() {
    let source = "#include <x.h>\nint main(void) { return foo(0); } // c\nstruct S { int a; };\n";
    expect("a.c", source, &[("int", Type), ("return", Keyword), ("foo", Function), ("0", Number), ("// c", Comment)]);
}

#[test]
fn cpp() {
    let source = "class A { public: int f(); };\nstd::string s = \"x\"; // c\nauto n = nullptr;\n";
    expect("a.cpp", source, &[("class", Keyword), ("\"x\"", Str), ("// c", Comment), ("A", Type)]);
}

#[test]
fn bash() {
    let source = "if [ -f x ]; then\n  echo \"hi\" # c\nfi\nFOO=1\n";
    expect("a.sh", source, &[("if", Keyword), ("echo", Function), ("\"hi\"", Str), ("# c", Comment), ("fi", Keyword)]);
}

#[test]
fn yaml() {
    let source = "key: value\nlist:\n  - \"s\"\n# c\nn: 5\nb: true\n";
    expect("a.yml", source, &[("key", Tag), ("\"s\"", Str), ("# c", Comment), ("5", Number), ("true", Keyword)]);
}

#[test]
fn toml() {
    let source = "[package]\nname = \"x\"\nn = 1\nb = true # c\n";
    expect("Cargo.toml", source, &[("name", Type), ("\"x\"", Str), ("1", Number), ("true", Keyword), ("# c", Comment)]);
}

#[test]
fn ruby() {
    let source = "class Box\n  def f(x)\n    puts \"s\" + 1\n  end\nend # c\n";
    expect(
        "a.rb",
        source,
        &[
            ("class", Keyword),
            ("Box", Type),
            ("def", Keyword),
            ("f", Function),
            ("\"s\"", Str),
            ("1", Number),
            ("# c", Comment),
        ],
    );
}

#[test]
fn php() {
    let source = "<?php\nfunction f($a) { return \"s\" . 1; } // c\nclass Box {}\n";
    expect(
        "a.php",
        source,
        &[("function", Keyword), ("f", Function), ("\"s\"", Str), ("1", Number), ("// c", Comment), ("Box", Type)],
    );
}

#[test]
fn swift() {
    let source = "func f(a: Int) -> String { return \"s\" } // c\nclass Box {}\n";
    expect(
        "a.swift",
        source,
        &[("func", Keyword), ("f", Function), ("Int", Type), ("\"s\"", Str), ("// c", Comment), ("class", Keyword)],
    );
}

#[test]
fn powershell() {
    let source = "function Get-X {\n    param($a)\n    Write-Host \"s\"\n    $n = 1\n} # c\n";
    expect("a.ps1", source, &[("function", Keyword), ("\"s\"", Str), ("# c", Comment)]);
}

#[test]
fn make() {
    let source = "# c\nall: dep\n\tgcc -o x\nCC = gcc\n";
    expect("Makefile", source, &[("# c", Comment)]);
}

#[test]
fn ini() {
    let source = "[sec]\nkey = value\n; c\n";
    expect("a.ini", source, &[("; c", Comment)]);
}

#[test]
fn tabs_and_long_lines_are_handled() {
    // A line over the limit is left plain; the rows around it keep their colours.
    let long = format!("// {}", "x".repeat(9000));
    let source = format!("int a = 1;\n{long}\nint b = 2;\n");
    let found = tokens("a.c", &source);
    assert!(found.iter().any(|(t, c)| t == "1" && *c == Number));
    assert!(found.iter().any(|(t, c)| t == "2" && *c == Number));
    assert!(!found.iter().any(|(_, c)| *c == Comment));
}

/// One short sample per further language: a few tokens with their classes (the kind rules colour the languages
/// that have no query: Kotlin, HCL, Verilog, Crystal, Common Lisp, Nim, Julia, Svelte and others).
#[test]
fn the_other_languages_colour_their_samples() {
    type Sample<'a> = (&'a str, &'a str, &'a [(&'a str, Class)]);
    let samples: &[Sample<'_>] = &[
        (
            "a.sql",
            "SELECT a, 1 FROM t WHERE b = 'x'; -- c",
            &[("SELECT", Keyword), ("1", Number), ("'x'", Str), ("-- c", Comment)],
        ),
        (
            "a.kt",
            "fun main() { val s = \"x\"; println(1) } // c\nclass Box",
            &[("fun", Keyword), ("\"x\"", Str), ("// c", Comment), ("Box", Type)],
        ),
        (
            "a.lua",
            "local function f(a)\n  return \"s\" .. 1 -- c\nend",
            &[("local", Keyword), ("f", Function), ("\"s\"", Str), ("-- c", Comment)],
        ),
        (
            "a.scala",
            "object Main {\n  def f(a: Int): String = \"s\" // c\n}",
            &[("object", Keyword), ("Main", Type), ("\"s\"", Str), ("// c", Comment)],
        ),
        (
            "a.hs",
            "module Main where\n-- c\nf :: Int -> String\nf x = \"s\"",
            &[("module", Keyword), ("-- c", Comment), ("\"s\"", Str)],
        ),
        ("a.ex", "defmodule A do\n  # c\n  def f(x), do: \"s\"\nend", &[("defmodule", Keyword), ("# c", Comment)]),
        ("a.erl", "-module(a).\n% c\nf(X) -> \"s\".", &[("% c", Comment), ("\"s\"", Str)]),
        (
            "a.dart",
            "// c\nclass A {\n  int f(String s) { return 1; }\n}",
            &[("class", Keyword), ("// c", Comment), ("A", Type)],
        ),
        (
            "a.zig",
            "const std = @import(\"std\");\n// c\npub fn main() void {}",
            &[("const", Keyword), ("\"std\"", Str), ("// c", Comment), ("main", Function)],
        ),
        ("a.nix", "# c\n{ a = \"s\"; b = 1; }", &[("# c", Comment), ("\"s\"", Str), ("1", Number)]),
        (
            "a.tf",
            "# c\nresource \"a\" \"b\" {\n  x = \"s\"\n  n = 1\n}",
            &[("# c", Comment), ("\"s\"", Str), ("1", Number)],
        ),
        (
            "a.proto",
            "syntax = \"proto3\";\n// c\nmessage A { string s = 1; }",
            &[("message", Keyword), ("\"proto3\"", Str), ("// c", Comment)],
        ),
        ("a.graphql", "# c\nquery Q { a(b: \"s\") { c } }", &[("query", Keyword), ("# c", Comment), ("\"s\"", Str)]),
        ("a.vue", "<template><div class=\"a\">{{ x }}</div></template>", &[("div", Tag), ("\"a\"", Str)]),
        ("CMakeLists.txt", "cmake_minimum_required(VERSION 3.0)\nset(X \"s\")", &[("set", Function), ("\"s\"", Str)]),
        (
            "a.groovy",
            "// c\ndef f(a) { return \"s\" }\nclass A {}",
            &[("def", Keyword), ("// c", Comment), ("\"s\"", Str)],
        ),
        ("a.fs", "// c\nlet f x = \"s\"\ntype A = { B: int }", &[("let", Keyword), ("// c", Comment), ("\"s\"", Str)]),
        ("a.m", "@interface A : NSObject\n- (int)f;\n@end", &[("@interface", Keyword), ("A", Type)]),
        ("a.ml", "(* c *)\nlet f x = \"s\"\ntype t = A | B", &[("let", Keyword), ("(* c *)", Comment), ("\"s\"", Str)]),
        ("a.mli", "(* c *)\nval f : int -> string", &[("val", Keyword), ("(* c *)", Comment)]),
        (
            "a.jl",
            "# c\nfunction f(x)\n    return \"s\" * 1\nend",
            &[("function", Keyword), ("# c", Comment), ("\"s\"", Str)],
        ),
        ("a.clj", "; c\n(defn f [x] \"s\")", &[("; c", Comment), ("\"s\"", Str)]),
        (
            "a.elm",
            "module A exposing (..)\n-- c\nf x = \"s\"",
            &[("module", Keyword), ("-- c", Comment), ("\"s\"", Str)],
        ),
        (
            "a.sol",
            "// c\ncontract A { function f() public { uint x = 1; string s = \"s\"; } }",
            &[("contract", Keyword), ("// c", Comment), ("\"s\"", Str)],
        ),
        ("a.v", "// c\nmodule a(input b);\nassign c = 1;\nendmodule", &[("module", Keyword), ("// c", Comment)]),
        ("a.vhd", "-- c\nentity a is end a;", &[("entity", Keyword), ("-- c", Comment)]),
        ("a.asm", "; c\nmov eax, 1\nmain:", &[("mov", Function), ("; c", Comment), ("1", Number)]),
        ("a.diff", "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new", &[("-old", Keyword), ("+new", Str)]),
        ("a.r", "# c\nf <- function(x) { \"s\" }\nx <- 1", &[("function", Keyword), ("# c", Comment), ("\"s\"", Str)]),
        ("Dockerfile", "FROM alpine:3 AS b\nRUN echo \"x\" # c", &[("FROM", Keyword), ("# c", Comment)]),
        (
            "a.hlsl",
            "// c\nfloat4 main(float2 uv : TEXCOORD) { return 1.0; }",
            &[("// c", Comment), ("float4", Type), ("1.0", Number)],
        ),
        ("a.glsl", "// c\nvoid main() { float x = 1.0; }", &[("// c", Comment), ("1.0", Number)]),
        ("a.vb", "' c\nPublic Class A\n  Dim s = \"x\"\nEnd Class", &[("' c", Comment), ("\"x\"", Str)]),
        ("a.pas", "program A;\n// c\nbegin\nend.", &[("// c", Comment)]),
        ("a.typ", "// c\n= Title\n#let x = \"s\"", &[("// c", Comment), ("\"s\"", Str)]),
        ("a.bat", "@echo off\nREM c\necho \"s\"", &[("REM c", Comment), ("echo", Function), ("\"s\"", Str)]),
        ("a.cu", "// c\n__global__ void f(int a) { int x = 1; }", &[("__global__", Keyword)]),
        ("a.d", "// c\nvoid main() { int x = 1; string s = \"x\"; }", &[("// c", Comment), ("\"x\"", Str)]),
        ("a.cr", "# c\ndef f(x)\n  \"s\"\nend", &[("def", Keyword), ("# c", Comment), ("\"s\"", Str)]),
        ("a.jq", "# c\n.a | map(.b) | \"s\"", &[("# c", Comment), ("\"s\"", Str)]),
        ("a.kdl", "// c\nnode \"s\" 1 key=true", &[("// c", Comment), ("\"s\"", Str), ("true", Keyword)]),
        ("a.lisp", "; c\n(defun f (x) \"s\")", &[("; c", Comment)]),
        ("a.rkt", "#lang racket\n; c\n(define (f x) \"s\")", &[("; c", Comment), ("\"s\"", Str)]),
        ("a.scm", "; c\n(define (f x) \"s\")", &[("; c", Comment), ("\"s\"", Str)]),
        ("a.adb", "-- c\nprocedure A is\nbegin\n  null;\nend A;", &[("procedure", Keyword), ("-- c", Comment)]),
        ("a.f90", "! c\nprogram a\n  integer :: x\n  x = 1\nend program a", &[("! c", Comment), ("1", Number)]),
        (
            "a.odin",
            "// c\npackage main\nmain :: proc() { x := 1 }",
            &[("package", Keyword), ("// c", Comment), ("1", Number)],
        ),
        ("a.properties", "# c\nkey=value", &[("# c", Comment), ("value", Str)]),
        ("a.jsonnet", "// c\n{ a: \"s\", b: 1 }", &[("// c", Comment), ("\"s\"", Str), ("1", Number)]),
        ("a.bzl", "# c\ndef f(x):\n    return \"s\"", &[("def", Keyword), ("# c", Comment), ("\"s\"", Str)]),
        ("a.gleam", "// c\nfn f(x) { \"s\" }", &[("fn", Keyword), ("// c", Comment), ("\"s\"", Str)]),
        ("a.nim", "# c\nproc f(x: int): string = \"s\"", &[("proc", Keyword), ("# c", Comment), ("\"s\"", Str)]),
        ("a.bats", "# c\n@test \"a\" {\n  run echo \"s\"\n}", &[("@test", Keyword), ("# c", Comment), ("\"s\"", Str)]),
        ("a.erb", "<% x = 1 %>\n<p><%= x %></p>", &[("<%=", Keyword)]),
        ("a.el", "; c\n(defun f (x) \"s\")", &[("defun", Keyword), ("; c", Comment), ("\"s\"", Str)]),
        ("COMMIT_EDITMSG", "feat: add x\n\n# c", &[("# c", Comment)]),
        (".gitignore", "# c\n!keep\n*.log", &[("# c", Comment), ("!", Keyword)]),
        (".gitattributes", "# c\n*.cs text eol=lf", &[("# c", Comment), ("text", Type), ("lf", Str)]),
        ("git-rebase-todo", "pick abc1234 subject\n# c", &[("pick", Keyword), ("abc1234", Number), ("# c", Comment)]),
    ];
    for (path, source, wanted) in samples {
        expect(path, &format!("{source}\n"), wanted);
    }
}

/// Languages with a grammar whose sample is coloured too thinly to assert much: they must at least parse.
#[test]
fn thinly_coloured_languages_still_parse() {
    for (path, source) in [
        ("a.svelte", "<script>let a = 1;</script>\n<p class=\"a\">{a}</p>\n"),
        ("a.cshtml", "@page\n<h1>@Model.Title</h1>\n"),
        ("a.hbs", "{{! c }}\n<div class=\"a\">{{name}}</div>\n"),
        ("a.rst", "Title\n=====\n\n.. note:: x\n"),
        ("a.regex", "^a+(b|c)*\\d{2}$\n"),
    ] {
        assert!(colour_text_for_tests(path, source).is_some(), "{path}");
    }
}

#[test]
fn lexical_extensions_and_names_are_recognized() {
    for name in [
        "lib/Example.pm",
        "script.PL",
        "a.scss",
        "a.less",
        "config.fish",
        "init.vim",
        ".vimrc",
        r"config\_vimrc",
        ".gvimrc",
        "data.CSV",
        "paper.tex",
        "paper.latex",
        "class.cls",
        "format.sty",
    ] {
        assert!(super::supports(name), "{name}");
    }
    for name in ["notes.txt", "a.tex.bak", "source.csv.gz", "vimrc.bak", "a.fishy"] {
        assert!(!super::supports(name), "{name}");
    }
}

#[test]
fn lexical_stylesheets_keep_quotes_comments_and_colour_values_distinct() {
    expect(
        "site.scss",
        "$brand: #fc3;\n/* $not-a-variable\n 123 */ @include badge($brand);\n.card { width: 1.5rem; } // note",
        &[
            ("$brand", Type),
            ("#fc3", Number),
            ("/* $not-a-variable", Comment),
            (" 123 */", Comment),
            ("@include", Keyword),
            ("badge", Function),
            ("card", Type),
            ("width", Type),
            ("1.5", Number),
            ("// note", Comment),
        ],
    );
    expect(
        "site.less",
        "@gap: 8px; .card { content: \"/* @gap */\"; margin: @gap; }",
        &[("@gap", Type), ("8", Number), ("\"/* @gap */\"", Str), ("margin", Type)],
    );
    expect_not("a.scss", "a { src: url(https://example.com/a); }", "//example.com/a); }", Comment);
    expect_not("a.less", "// @gap: 42px", "42", Number);
}

#[test]
fn lexical_scripts_observe_quoting_and_language_specific_comments() {
    expect(
        "a.pl",
        "use strict;\nsub count { my $n = 42; print \"# $n\"; } # note\n",
        &[
            ("use", Keyword),
            ("sub", Keyword),
            ("count", Function),
            ("my", Keyword),
            ("$n", Type),
            ("42", Number),
            ("\"# $n\"", Str),
            ("# note", Comment),
        ],
    );
    expect(
        "a.fish",
        "function greet\n  set title 'if # then'\n  echo $title # end\nend",
        &[
            ("function", Keyword),
            ("greet", Function),
            ("set", Keyword),
            ("'if # then'", Str),
            ("echo", Function),
            ("$title", Type),
            ("# end", Comment),
            ("end", Keyword),
        ],
    );
    expect(
        ".vimrc",
        "\" comment\nlet g:title = \"A \\\"quote\\\"\" \" trailing\nset tabstop=4\n",
        &[
            ("\" comment", Comment),
            ("let", Keyword),
            ("\"A \\\"quote\\\"\"", Str),
            ("\" trailing", Comment),
            ("set", Keyword),
            ("4", Number),
        ],
    );
    expect_not("a.pl", "my $msg = 'sub return'; # sub", "sub", Keyword);
    expect_not("a.fish", "echo word#value", "#value", Comment);
    expect_not("a.vim", "\" let x = 12", "let", Keyword);
}

#[test]
fn lexical_csv_keeps_embedded_commas_doubled_quotes_and_multiline_fields() {
    let source = "name,value\r\n\"дъб,\"\"green\"\"\",-3.5e2\r\n\"new\n42\",\"007\"\n";
    expect(
        "a.csv",
        source,
        &[
            ("name", Str),
            ("\"дъб,\"\"green\"\"\"", Str),
            ("-3.5e2", Number),
            ("\"new", Str),
            ("42\"", Str),
            ("\"007\"", Str),
        ],
    );
    expect_not("a.csv", source, "42", Number);
    expect_not("a.csv", "#123,45", "#123,45", Comment);
}

#[test]
fn lexical_latex_handles_commands_escapes_and_verbatim_text() {
    expect(
        "document.tex",
        r"\section{Résumé} 50\% \verb|% literal| % \ignored",
        &[(r"\section", Keyword), (r"\%", Str), ("|% literal|", Str), (r"% \ignored", Comment)],
    );
    expect_not("a.tex", r"\% still text", "% still text", Comment);
}

#[test]
fn lexical_rules_keep_utf8_byte_offsets_and_existing_size_limits() {
    use sgd_core::{PatchLine, PatchLineKind};
    let text = "🍎\tmy $fruit = 'ябълка'; # red";
    let doc = sgd_model::Document::build(
        &[
            PatchLine { text: "@@ -0,0 +1 @@".into(), kind: PatchLineKind::Hunk, old_line: None, new_line: None },
            PatchLine {
                text: format!("+{text}").into(),
                kind: PatchLineKind::Added,
                old_line: None,
                new_line: Some(1),
            },
        ],
        sgd_model::MAX_SOURCE_ROWS,
    );
    let tokens = super::colour(&doc, "a.pl", None, None, Some(text)).unwrap();
    let shown = doc.row(0);
    let spans: Vec<_> = tokens
        .spans(0)
        .iter()
        .map(|s| (&shown.text()[s.start as usize..(s.start + s.len) as usize], s.class))
        .collect();
    assert_eq!(spans, [("my", Keyword), ("$fruit", Type), ("'ябълка'", Str), ("# red", Comment)]);
    let source = format!("set count 1\n# {}\necho 2", "x".repeat(8000));
    let found = colour_text_for_tests("a.fish", &source).unwrap();
    assert!(!found.iter().any(|(_, class)| *class == Comment));
    assert!(found.iter().any(|(token, class)| token == "2" && *class == Number));
    assert!(colour_text_for_tests("a.csv", &"\n".repeat(200_000)).is_none());
}

#[test]
fn lexical_truncated_and_multiline_tokens_do_not_split_unicode_characters() {
    expect("file.scss", ".cell { margin: -1.5rem; } /* ä", &[("-1.5", Number), ("/* ä", Comment)]);
    expect("notes.tex", "\\verb🍁%🍁 % note", &[("🍁%🍁", Str), ("% note", Comment)]);
    expect("data.csv", "\u{feff}\"🍎,a\",3", &[("\"🍎,a\"", Str), ("3", Number)]);
    expect("a.vim", "echo 'it''s \" text'", &[("'it''s \" text'", Str)]);
    expect("a.fish", "echo 'line one\n# two' # three", &[("# two'", Str), ("# three", Comment)]);
    for path in ["a.pl", "a.fish", ".vimrc", "a.scss", "a.less", "a.tex", "a.csv"] {
        for incomplete in ["", "'", "\"", "\\", "🍎", "'\\🍎", "\\verb*", "/*", "@", ".", "3e+", "$", "\\%"] {
            let _ = tokens(path, incomplete);
        }
    }
}
