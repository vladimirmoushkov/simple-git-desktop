//! The grammars: which file gets which (by name, then by extension), the tree-sitter language and the highlight
//! query text. C#: the extension lists of the TextMate grammars (`TextMateSharp.Grammars` 2.0.5, looked up by
//! `Path.GetExtension`), plus file names (`Dockerfile`, `Makefile`, `CMakeLists.txt`, `.bashrc` ...) that the C#
//! lookup misses and the grammars the C# app has no TextMate grammar for.
//!
//! One row per language in `languages!`. A grammar without a query is coloured by the kind rules of
//! `syntax_service.rs`. Where two languages list the same extension or name, the first row wins.

use std::collections::HashMap;
use std::sync::LazyLock;

use tree_sitter::Language;

/// A query that is the crate's constant.
fn one(query: &str) -> Option<String> {
    Some(query.to_string())
}

/// A query made of several parts; later patterns win over earlier ones.
fn parts(queries: &[&str]) -> Option<String> {
    Some(queries.join("\n"))
}

macro_rules! languages {
    (@grammar) => { None };
    (@grammar $language:expr) => { Some($language.into()) };
    (@query) => { None };
    (@query $query:expr) => { $query };
    ($($variant:ident => {
        $(language: $language:expr, query: $query:expr,)?
        extensions: [$($extension:literal),* $(,)?],
        names: [$($name:literal),* $(,)?] $(,)?
    }),* $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(super) enum Lang {
            $($variant),*
        }

        impl Lang {
            pub(super) const ALL: &'static [Lang] = &[$(Lang::$variant),*];

            /// Entries without a grammar use lexical rules.
            pub(super) fn grammar(self) -> Option<Language> {
                match self {
                    $(Lang::$variant => languages!(@grammar $($language)?)),*
                }
            }

            pub(super) fn query_source(self) -> Option<String> {
                match self {
                    $(Lang::$variant => languages!(@query $($query)?)),*
                }
            }

            fn extensions(self) -> &'static [&'static str] {
                match self {
                    $(Lang::$variant => &[$($extension),*]),*
                }
            }

            fn file_names(self) -> &'static [&'static str] {
                match self {
                    $(Lang::$variant => &[$($name),*]),*
                }
            }
        }
    };
}

languages! {
    Gitignore => {
        extensions: ["gitignore", "dockerignore", "npmignore", "gitkeep"],
        names: [
            ".gitignore", ".dockerignore", ".npmignore", ".ignore", ".prettierignore",
            ".eslintignore", ".gitignore_global", ".hgignore",
        ],
    },
    Gitattributes => { extensions: ["gitattributes"], names: [".gitattributes"] },
    GitRebase => { extensions: [], names: ["git-rebase-todo"] },
    // The grammars for these languages are incompatible with our tree-sitter pin or lack scanners.
    Perl => { extensions: ["pl", "pm", "plx", "psgi", "t"], names: ["makefile.pl", "cpanfile"] },
    Scss => { extensions: ["scss"], names: [] },
    Less => { extensions: ["less"], names: [] },
    Fish => { extensions: ["fish"], names: [] },
    Vim => {
        extensions: ["vim", "vimrc", "gvimrc"],
        names: [".vimrc", "_vimrc", "vimrc", ".gvimrc", "_gvimrc", "gvimrc", ".exrc"],
    },
    Csv => { extensions: ["csv"], names: [] },
    Latex => { extensions: ["tex", "latex", "ltx", "sty", "cls"], names: [] },
    CSharp => {
        language: tree_sitter_c_sharp::LANGUAGE,
        query: parts(&[tree_sitter_c_sharp::HIGHLIGHTS_QUERY, include_str!("queries/csharp.scm")]),
        extensions: ["cs", "csx", "cake"],
        names: [],
    },
    Rust => {
        language: tree_sitter_rust::LANGUAGE,
        query: parts(&[tree_sitter_rust::HIGHLIGHTS_QUERY, include_str!("queries/rust.scm")]),
        extensions: ["rs"],
        names: [],
    },
    // The JavaScript query serves JSX too; TypeScript and TSX add theirs on top of it (later patterns win).
    JavaScript => {
        language: tree_sitter_javascript::LANGUAGE,
        query: parts(&[tree_sitter_javascript::HIGHLIGHT_QUERY, tree_sitter_javascript::JSX_HIGHLIGHT_QUERY]),
        extensions: ["js", "jsx", "mjs", "cjs", "es6"],
        names: ["jakefile"],
    },
    TypeScript => {
        language: tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
        query: parts(&[tree_sitter_javascript::HIGHLIGHT_QUERY, tree_sitter_typescript::HIGHLIGHTS_QUERY]),
        extensions: ["ts", "mts", "cts"],
        names: [],
    },
    Tsx => {
        language: tree_sitter_typescript::LANGUAGE_TSX,
        query: parts(&[
            tree_sitter_javascript::HIGHLIGHT_QUERY,
            tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
            tree_sitter_typescript::HIGHLIGHTS_QUERY,
        ]),
        extensions: ["tsx"],
        names: [],
    },
    Json => {
        language: tree_sitter_json::LANGUAGE,
        query: one(tree_sitter_json::HIGHLIGHTS_QUERY),
        extensions: [
            "json", "jsonc", "webmanifest", "har", "jsonld", "geojson", "ipynb", "bowerrc", "jscsrc", "jslintrc",
            "jshintrc", "jsfmtrc", "eslintrc", "swcrc", "hintrc", "babelrc",
        ],
        names: ["tsconfig.json", "jsconfig.json"],
    },
    Python => {
        language: tree_sitter_python::LANGUAGE,
        query: one(tree_sitter_python::HIGHLIGHTS_QUERY),
        extensions: ["py", "pyw", "pyi", "pyt", "ipy", "cpy", "gyp", "gypi", "rpy"],
        names: ["snakefile", "sconstruct", "sconscript"],
    },
    Markdown => {
        language: tree_sitter_md::LANGUAGE,
        query: None,
        extensions: ["md", "markdown", "mkd", "mdwn", "mdown", "markdn", "mdtxt", "mdtext", "workbook"],
        names: [],
    },
    Xml => {
        language: tree_sitter_xml::LANGUAGE_XML,
        query: None,
        extensions: [
            "xml", "csproj", "fsproj", "vbproj", "vcxproj", "props", "targets", "xaml", "axaml", "svg", "config", "xsd",
            "resx", "nuspec", "plist", "ascx", "atom", "axml", "bpmn", "dtd", "fxml", "iml", "launch", "menu", "mxml",
            "opml", "owl", "proj", "pubxml", "rdf", "rss", "shproj", "storyboard", "tld", "tmx", "wsdl", "wxi", "wxl",
            "wxs", "xib", "xlf", "xliff", "xul", "xsl", "xslt",
        ],
        names: [],
    },
    Html => {
        language: tree_sitter_html::LANGUAGE,
        query: None,
        extensions: ["html", "htm", "xhtml", "shtml", "xht"],
        names: [],
    },
    Css => {
        language: tree_sitter_css::LANGUAGE,
        query: one(tree_sitter_css::HIGHLIGHTS_QUERY),
        extensions: ["css"],
        names: [],
    },
    Go => {
        language: tree_sitter_go::LANGUAGE,
        query: one(tree_sitter_go::HIGHLIGHTS_QUERY),
        extensions: ["go"],
        names: [],
    },
    Java => {
        language: tree_sitter_java::LANGUAGE,
        query: one(tree_sitter_java::HIGHLIGHTS_QUERY),
        extensions: ["java", "jav"],
        names: [],
    },
    C => {
        language: tree_sitter_c::LANGUAGE,
        query: one(tree_sitter_c::HIGHLIGHT_QUERY),
        extensions: ["c", "i"],
        names: [],
    },
    // The TextMate grammar gives `.h` to C++ (it reads C too).
    Cpp => {
        language: tree_sitter_cpp::LANGUAGE,
        query: parts(&[tree_sitter_c::HIGHLIGHT_QUERY, tree_sitter_cpp::HIGHLIGHT_QUERY]),
        extensions: ["cpp", "cc", "cxx", "hpp", "hh", "hxx", "c++", "h++", "h", "ino", "inl", "ipp", "ixx", "tpp", "txx", "ii"],
        names: [],
    },
    Bash => {
        language: tree_sitter_bash::LANGUAGE,
        query: one(tree_sitter_bash::HIGHLIGHT_QUERY),
        extensions: ["sh", "bash", "zsh", "ksh", "csh", "ebuild"],
        names: [
            ".bashrc", ".bash_profile", ".bash_login", ".bash_logout", ".bash_aliases", ".profile", ".zshrc",
            ".zprofile", ".zshenv", ".zlogin", ".zlogout", ".envrc", "pkgbuild", "apkbuild",
        ],
    },
    Yaml => {
        language: tree_sitter_yaml::LANGUAGE,
        query: one(tree_sitter_yaml::HIGHLIGHTS_QUERY),
        extensions: ["yml", "yaml", "eyaml", "eyml"],
        names: [],
    },
    Toml => {
        language: tree_sitter_toml_ng::LANGUAGE,
        query: one(tree_sitter_toml_ng::HIGHLIGHTS_QUERY),
        extensions: ["toml"],
        names: ["cargo.lock", "poetry.lock", "pipfile"],
    },
    Ruby => {
        language: tree_sitter_ruby::LANGUAGE,
        query: one(tree_sitter_ruby::HIGHLIGHTS_QUERY),
        extensions: ["rb", "rake", "gemspec", "ru", "rbi", "podspec", "rbx", "rjs"],
        names: [
            "gemfile", "rakefile", "podfile", "vagrantfile", "brewfile", "guardfile", "capfile", "berksfile",
            "fastfile", "appfile", "dangerfile", "thorfile", "puppetfile",
        ],
    },
    Php => {
        language: tree_sitter_php::LANGUAGE_PHP,
        query: parts(&[tree_sitter_php::HIGHLIGHTS_QUERY, include_str!("queries/php.scm")]),
        extensions: ["php", "php4", "php5", "phtml", "ctp"],
        names: [],
    },
    Swift => {
        language: tree_sitter_swift::LANGUAGE,
        query: one(tree_sitter_swift::HIGHLIGHTS_QUERY),
        extensions: ["swift"],
        names: [],
    },
    PowerShell => {
        language: tree_sitter_powershell::LANGUAGE,
        query: parts(&[tree_sitter_powershell::HIGHLIGHTS_QUERY, include_str!("queries/powershell.scm")]),
        extensions: ["ps1", "psm1", "psd1", "pssc", "psrc"],
        names: [],
    },
    Make => {
        language: tree_sitter_make::LANGUAGE,
        query: one(tree_sitter_make::HIGHLIGHTS_QUERY),
        extensions: ["mk", "mak"],
        names: ["makefile", "gnumakefile", "bsdmakefile"],
    },
    Ini => {
        language: tree_sitter_ini::LANGUAGE,
        query: one(tree_sitter_ini::HIGHLIGHTS_QUERY),
        extensions: ["ini", "cfg", "conf", "directory"],
        names: [".gitconfig", ".gitmodules", ".editorconfig"],
    },
    Sql => {
        language: tree_sitter_sequel::LANGUAGE,
        query: one(tree_sitter_sequel::HIGHLIGHTS_QUERY),
        extensions: ["sql", "dsql", "psql", "mysql", "pgsql"],
        names: [],
    },
    Kotlin => {
        language: tree_sitter_kotlin_ng::LANGUAGE,
        query: None,
        extensions: ["kt", "kts"],
        names: [],
    },
    Lua => {
        language: tree_sitter_lua::LANGUAGE,
        query: one(tree_sitter_lua::HIGHLIGHTS_QUERY),
        extensions: ["lua"],
        names: [],
    },
    Scala => {
        language: tree_sitter_scala::LANGUAGE,
        query: one(tree_sitter_scala::HIGHLIGHTS_QUERY),
        extensions: ["scala", "sc", "sbt"],
        names: [],
    },
    Haskell => {
        language: tree_sitter_haskell::LANGUAGE,
        query: one(tree_sitter_haskell::HIGHLIGHTS_QUERY),
        extensions: ["hs", "lhs", "hs-boot"],
        names: [],
    },
    Elixir => {
        language: tree_sitter_elixir::LANGUAGE,
        query: one(tree_sitter_elixir::HIGHLIGHTS_QUERY),
        extensions: ["ex", "exs"],
        names: [],
    },
    Erlang => {
        language: tree_sitter_erlang::LANGUAGE,
        query: one(tree_sitter_erlang::HIGHLIGHTS_QUERY),
        extensions: ["erl", "hrl", "escript"],
        names: [],
    },
    Dart => {
        language: tree_sitter_dart::LANGUAGE,
        query: one(tree_sitter_dart::HIGHLIGHTS_QUERY),
        extensions: ["dart"],
        names: [],
    },
    Zig => {
        language: tree_sitter_zig::LANGUAGE,
        query: one(tree_sitter_zig::HIGHLIGHTS_QUERY),
        extensions: ["zig", "zon"],
        names: [],
    },
    Nix => {
        language: tree_sitter_nix::LANGUAGE,
        query: one(tree_sitter_nix::HIGHLIGHTS_QUERY),
        extensions: ["nix"],
        names: [],
    },
    Hcl => {
        language: tree_sitter_hcl::LANGUAGE,
        query: None,
        extensions: ["hcl", "tf", "tfvars", "nomad"],
        names: [],
    },
    Proto => {
        language: tree_sitter_proto::LANGUAGE,
        query: one(tree_sitter_proto::HIGHLIGHTS_QUERY),
        extensions: ["proto"],
        names: [],
    },
    GraphQl => {
        language: tree_sitter_graphql::LANGUAGE,
        query: None,
        extensions: ["graphql", "gql", "graphqls"],
        names: [],
    },
    Vue => {
        language: tree_sitter_vue_next::LANGUAGE,
        query: None,
        extensions: ["vue"],
        names: [],
    },
    Svelte => {
        language: tree_sitter_svelte_ng::LANGUAGE,
        query: None,
        extensions: ["svelte"],
        names: [],
    },
    CMake => {
        language: tree_sitter_cmake::LANGUAGE,
        query: one(tree_sitter_cmake::HIGHLIGHTS_QUERY),
        extensions: ["cmake"],
        names: ["cmakelists.txt"],
    },
    Groovy => {
        language: tree_sitter_groovy::LANGUAGE,
        query: None,
        extensions: ["groovy", "gvy", "gradle", "jenkinsfile", "nf"],
        names: ["jenkinsfile"],
    },
    FSharp => {
        language: tree_sitter_fsharp::LANGUAGE_FSHARP,
        query: one(tree_sitter_fsharp::HIGHLIGHTS_QUERY),
        extensions: ["fs", "fsx", "fsscript"],
        names: [],
    },
    FSharpSignature => {
        language: tree_sitter_fsharp::LANGUAGE_SIGNATURE,
        query: None,
        extensions: ["fsi"],
        names: [],
    },
    ObjectiveC => {
        language: tree_sitter_objc::LANGUAGE,
        query: one(tree_sitter_objc::HIGHLIGHTS_QUERY),
        extensions: ["m", "mm"],
        names: [],
    },
    OCaml => {
        language: tree_sitter_ocaml::LANGUAGE_OCAML,
        query: one(tree_sitter_ocaml::HIGHLIGHTS_QUERY),
        extensions: ["ml", "mll", "mly"],
        names: [],
    },
    OCamlInterface => {
        language: tree_sitter_ocaml::LANGUAGE_OCAML_INTERFACE,
        query: one(tree_sitter_ocaml::HIGHLIGHTS_QUERY),
        extensions: ["mli"],
        names: [],
    },
    Julia => {
        language: tree_sitter_julia::LANGUAGE,
        query: None,
        extensions: ["jl"],
        names: [],
    },
    Clojure => {
        language: tree_sitter_clojure_orchard::LANGUAGE,
        query: one(tree_sitter_clojure_orchard::HIGHLIGHTS_QUERY),
        extensions: ["clj", "cljs", "cljc", "cljx", "clojure", "edn", "bb"],
        names: [],
    },
    Elm => {
        language: tree_sitter_elm::LANGUAGE,
        query: one(tree_sitter_elm::HIGHLIGHTS_QUERY),
        extensions: ["elm"],
        names: [],
    },
    Solidity => {
        language: tree_sitter_solidity::LANGUAGE,
        query: None,
        extensions: ["sol"],
        names: [],
    },
    Verilog => {
        language: tree_sitter_verilog::LANGUAGE,
        query: None,
        extensions: ["v", "sv", "svh", "vh"],
        names: [],
    },
    Vhdl => {
        language: tree_sitter_vhdl::LANGUAGE,
        query: one(tree_sitter_vhdl::HIGHLIGHTS_QUERY),
        extensions: ["vhd", "vhdl", "vho"],
        names: [],
    },
    Asm => {
        language: tree_sitter_asm::LANGUAGE,
        query: one(tree_sitter_asm::HIGHLIGHTS_QUERY),
        extensions: ["asm", "s", "nasm", "masm"],
        names: [],
    },
    Diff => {
        language: tree_sitter_diff::LANGUAGE,
        query: one(tree_sitter_diff::HIGHLIGHTS_QUERY),
        extensions: ["diff", "patch", "rej"],
        names: [],
    },
    Regex => {
        language: tree_sitter_regex::LANGUAGE,
        query: one(tree_sitter_regex::HIGHLIGHTS_QUERY),
        extensions: ["regex"],
        names: [],
    },
    R => {
        language: tree_sitter_r::LANGUAGE,
        query: one(tree_sitter_r::HIGHLIGHTS_QUERY),
        extensions: ["r", "rhistory", "rprofile", "rt"],
        names: [],
    },
    Dockerfile => {
        language: tree_sitter_containerfile::LANGUAGE,
        query: one(tree_sitter_containerfile::HIGHLIGHTS_QUERY),
        extensions: ["dockerfile", "containerfile"],
        names: ["dockerfile", "containerfile"],
    },
    Hlsl => {
        language: tree_sitter_hlsl::LANGUAGE_HLSL,
        query: None,
        extensions: ["hlsl", "hlsli", "fx", "fxh", "vsh", "psh", "cginc", "compute"],
        names: [],
    },
    Glsl => {
        language: tree_sitter_glsl::LANGUAGE_GLSL,
        query: one(tree_sitter_glsl::HIGHLIGHTS_QUERY),
        extensions: ["glsl", "vert", "frag", "geom", "tesc", "tese", "comp"],
        names: [],
    },
    Razor => {
        language: tree_sitter_razor_modern::LANGUAGE,
        query: one(tree_sitter_razor_modern::HIGHLIGHTS_QUERY),
        extensions: ["cshtml", "razor"],
        names: [],
    },
    VisualBasic => {
        language: tree_sitter_vb_dotnet::LANGUAGE,
        query: None,
        extensions: ["vb", "vbs", "bas"],
        names: [],
    },
    Pascal => {
        language: tree_sitter_pascal::LANGUAGE,
        query: None,
        extensions: ["pas", "pp", "lpr", "dpr"],
        names: [],
    },
    Typst => {
        language: tree_sitter_typst::LANGUAGE,
        query: one(tree_sitter_typst::HIGHLIGHTS_QUERY),
        extensions: ["typ", "typc"],
        names: [],
    },
    Handlebars => {
        language: tree_sitter_handlebars::LANGUAGE,
        query: one(tree_sitter_handlebars::HIGHLIGHTS_QUERY),
        extensions: ["hbs", "handlebars", "hjs"],
        names: [],
    },
    Batch => {
        language: tree_sitter_batch::LANGUAGE,
        query: one(tree_sitter_batch::HIGHLIGHTS_QUERY),
        extensions: ["bat", "cmd"],
        names: [],
    },
    Cuda => {
        language: tree_sitter_cuda::LANGUAGE,
        query: one(tree_sitter_cuda::HIGHLIGHTS_QUERY),
        extensions: ["cu", "cuh"],
        names: [],
    },
    D => {
        language: tree_sitter_d::LANGUAGE,
        query: None,
        extensions: ["d", "di"],
        names: [],
    },
    Crystal => {
        language: tree_sitter_crystal::LANGUAGE,
        query: None,
        extensions: ["cr"],
        names: [],
    },
    Jq => {
        language: tree_sitter_jq::LANGUAGE,
        query: None,
        extensions: ["jq"],
        names: [],
    },
    Kdl => {
        language: tree_sitter_kdl::LANGUAGE,
        query: one(tree_sitter_kdl::HIGHLIGHTS_QUERY),
        extensions: ["kdl"],
        names: [],
    },
    CommonLisp => {
        language: tree_sitter_commonlisp::LANGUAGE_COMMONLISP,
        query: None,
        extensions: ["lisp", "lsp", "cl", "asd"],
        names: [],
    },
    Racket => {
        language: tree_sitter_racket::LANGUAGE,
        query: one(tree_sitter_racket::HIGHLIGHTS_QUERY),
        extensions: ["rkt", "rktl", "rktd"],
        names: [],
    },
    Scheme => {
        language: tree_sitter_scheme::LANGUAGE,
        query: one(tree_sitter_scheme::HIGHLIGHTS_QUERY),
        extensions: ["scm", "ss", "sld"],
        names: [],
    },
    Ada => {
        language: tree_sitter_ada::LANGUAGE,
        query: one(tree_sitter_ada::HIGHLIGHTS_QUERY),
        extensions: ["ada", "adb", "ads"],
        names: [],
    },
    Fortran => {
        language: tree_sitter_fortran::LANGUAGE,
        query: one(tree_sitter_fortran::HIGHLIGHTS_QUERY),
        extensions: ["f90", "f95", "f03", "f08", "f", "for", "ftn", "f77"],
        names: [],
    },
    Rst => {
        language: tree_sitter_rst::LANGUAGE,
        query: None,
        extensions: ["rst"],
        names: [],
    },
    Odin => {
        language: tree_sitter_odin::LANGUAGE,
        query: one(tree_sitter_odin::HIGHLIGHTS_QUERY),
        extensions: ["odin"],
        names: [],
    },
    Properties => {
        language: tree_sitter_properties::LANGUAGE,
        query: one(tree_sitter_properties::HIGHLIGHTS_QUERY),
        extensions: ["properties"],
        names: [".env"],
    },
    Jsonnet => {
        language: tree_sitter_jsonnet::LANGUAGE,
        query: one(tree_sitter_jsonnet::HIGHLIGHTS_QUERY),
        extensions: ["jsonnet", "libsonnet"],
        names: [],
    },
    Starlark => {
        language: tree_sitter_starlark::LANGUAGE,
        query: one(tree_sitter_starlark::HIGHLIGHTS_QUERY),
        extensions: ["bzl", "star", "bazel"],
        names: ["tiltfile"],
    },
    Gleam => {
        language: tree_sitter_gleam::LANGUAGE,
        query: one(tree_sitter_gleam::HIGHLIGHT_QUERY),
        extensions: ["gleam"],
        names: [],
    },
    Nim => {
        language: tree_sitter_nim::LANGUAGE,
        query: None,
        extensions: ["nim", "nims", "nimble"],
        names: [],
    },
    Bats => {
        language: tree_sitter_bats::LANGUAGE,
        query: one(tree_sitter_bats::HIGHLIGHTS_QUERY),
        extensions: ["bats"],
        names: [],
    },
    Erb => {
        language: tree_sitter_embedded_template::LANGUAGE,
        query: one(tree_sitter_embedded_template::HIGHLIGHTS_QUERY),
        extensions: ["erb", "ejs", "rhtml"],
        names: [],
    },
    Elisp => {
        language: tree_sitter_elisp::LANGUAGE,
        query: one(tree_sitter_elisp::HIGHLIGHTS_QUERY),
        extensions: ["el"],
        names: [],
    },
    GitCommit => {
        language: tree_sitter_gitcommit::LANGUAGE,
        query: one(tree_sitter_gitcommit::HIGHLIGHTS_QUERY),
        extensions: [],
        names: ["commit_editmsg", "merge_msg", "tag_editmsg", "squash_msg", "notes_editmsg"],
    },
}

pub(super) const LANG_COUNT: usize = Lang::ALL.len();

impl Lang {
    /// The tree-sitter language of a language that has a grammar.
    pub(super) fn language(self) -> Language {
        self.grammar().expect("this language is coloured without a grammar")
    }
}

struct Tables {
    by_name: HashMap<&'static str, Lang>,
    by_extension: HashMap<&'static str, Lang>,
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    let mut tables = Tables { by_name: HashMap::new(), by_extension: HashMap::new() };
    for lang in Lang::ALL {
        for name in lang.file_names() {
            tables.by_name.entry(name).or_insert(*lang);
        }
        for extension in lang.extensions() {
            tables.by_extension.entry(extension).or_insert(*lang);
        }
    }
    tables
});

/// The grammar for a path, by file name and then by extension (None: no colouring).
pub(super) fn language_for(path: &str) -> Option<Lang> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_ascii_lowercase();
    // Well-known whole names; the dotted ones (`.bashrc`) have no extension.
    if let Some(lang) = TABLES.by_name.get(name.as_str()) {
        return Some(*lang);
    }
    if name.starts_with("dockerfile.") || name.starts_with("containerfile.") {
        return Some(Lang::Dockerfile);
    }
    let extension = name.rsplit_once('.')?.1;
    TABLES.by_extension.get(extension).copied()
}
