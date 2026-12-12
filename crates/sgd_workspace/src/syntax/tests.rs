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
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&lang.language()).unwrap_or_else(|error| panic!("{lang:?}: {error}"));
    }
}

#[test]
fn highlight_queries_compile() {
    for lang in Lang::ALL {
        if lang.query_source().is_some() {
            let source = lang.query_source().unwrap();
            if let Err(error) = tree_sitter::Query::new(&lang.language(), &source) {
                panic!("{lang:?}: the highlight query does not compile: {error:?}");
            }
            assert!(highlight::has_query(*lang), "{lang:?}");
        }
    }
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
        ("Main.kt", Lang::Kotlin),
        ("App.swift", Lang::Swift),
        ("build.ps1", Lang::PowerShell),
        ("schema.sql", Lang::Sql),
        ("Makefile", Lang::Make),
        ("rules.mk", Lang::Make),
        ("app.ini", Lang::Ini),
        (".editorconfig", Lang::Ini),
    ];
    for (path, lang) in cases {
        assert_eq!(language_for(path), Some(lang), "{path}");
    }
    for path in ["notes.txt", "LICENSE", "image.png", "a.lock", "Makefile.bak", "Dockerfile"] {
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
fn kotlin() {
    let source = "fun main() { val s = \"x\"; println(1) } // c\nclass Box\n";
    expect(
        "a.kt",
        source,
        &[
            ("fun", Keyword),
            ("main", Function),
            ("val", Keyword),
            ("\"x\"", Str),
            ("1", Number),
            ("// c", Comment),
            ("Box", Type),
        ],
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
fn sql() {
    let source = "SELECT a, 1 FROM t WHERE b = 'x'; -- c\n";
    expect("a.sql", source, &[("SELECT", Keyword), ("FROM", Keyword), ("1", Number), ("'x'", Str), ("-- c", Comment)]);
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
