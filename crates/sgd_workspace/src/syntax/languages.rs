//! The grammars: which file gets which (by name, then by extension), the tree-sitter language and the highlight
//! query text. C#: the extension lists of the TextMate grammars (`TextMateSharp.Grammars` 2.0.5, looked up by
//! `Path.GetExtension`), plus file names (`Dockerfile`, `Makefile`, `.bashrc` …) that the C# lookup misses.

use tree_sitter::Language;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lang {
    CSharp,
    Rust,
    JavaScript,
    TypeScript,
    Tsx,
    Json,
    Python,
    Markdown,
    Xml,
    Html,
    Css,
    Go,
    Java,
    C,
    Cpp,
    Bash,
    Yaml,
    Toml,
    Ruby,
    Php,
    Kotlin,
    Swift,
    PowerShell,
    Sql,
    Make,
    Dockerfile,
    Ini,
}

impl Lang {
    pub(super) const ALL: &'static [Lang] = &[
        Lang::CSharp,
        Lang::Rust,
        Lang::JavaScript,
        Lang::TypeScript,
        Lang::Tsx,
        Lang::Json,
        Lang::Python,
        Lang::Markdown,
        Lang::Xml,
        Lang::Html,
        Lang::Css,
        Lang::Go,
        Lang::Java,
        Lang::C,
        Lang::Cpp,
        Lang::Bash,
        Lang::Yaml,
        Lang::Toml,
        Lang::Ruby,
        Lang::Php,
        Lang::Kotlin,
        Lang::Swift,
        Lang::PowerShell,
        Lang::Sql,
        Lang::Make,
        Lang::Dockerfile,
        Lang::Ini,
    ];

    pub(super) fn language(self) -> Language {
        match self {
            Lang::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
            Lang::Rust => tree_sitter_rust::LANGUAGE.into(),
            Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Lang::Json => tree_sitter_json::LANGUAGE.into(),
            Lang::Python => tree_sitter_python::LANGUAGE.into(),
            Lang::Markdown => tree_sitter_md::LANGUAGE.into(),
            Lang::Xml => tree_sitter_xml::LANGUAGE_XML.into(),
            Lang::Html => tree_sitter_html::LANGUAGE.into(),
            Lang::Css => tree_sitter_css::LANGUAGE.into(),
            Lang::Go => tree_sitter_go::LANGUAGE.into(),
            Lang::Java => tree_sitter_java::LANGUAGE.into(),
            Lang::C => tree_sitter_c::LANGUAGE.into(),
            Lang::Cpp => tree_sitter_cpp::LANGUAGE.into(),
            Lang::Bash => tree_sitter_bash::LANGUAGE.into(),
            Lang::Yaml => tree_sitter_yaml::LANGUAGE.into(),
            Lang::Toml => tree_sitter_toml_ng::LANGUAGE.into(),
            Lang::Ruby => tree_sitter_ruby::LANGUAGE.into(),
            Lang::Php => tree_sitter_php::LANGUAGE_PHP.into(),
            Lang::Kotlin => tree_sitter_kotlin_ng::LANGUAGE.into(),
            Lang::Swift => tree_sitter_swift::LANGUAGE.into(),
            Lang::PowerShell => tree_sitter_powershell::LANGUAGE.into(),
            Lang::Sql => tree_sitter_sequel::LANGUAGE.into(),
            Lang::Make => tree_sitter_make::LANGUAGE.into(),
            Lang::Dockerfile => tree_sitter_dockerfile::LANGUAGE.into(),
            Lang::Ini => tree_sitter_ini::LANGUAGE.into(),
        }
    }

    /// The highlight query's text (None: the kind rules colour this language).
    pub(super) fn query_source(self) -> Option<String> {
        let join = |parts: &[&str]| parts.join("\n");
        Some(match self {
            Lang::CSharp => join(&[tree_sitter_c_sharp::HIGHLIGHTS_QUERY, include_str!("queries/csharp.scm")]),
            Lang::Rust => tree_sitter_rust::HIGHLIGHTS_QUERY.to_string(),
            // The JavaScript grammar's query serves JSX too; TypeScript and TSX add theirs on top of it.
            Lang::JavaScript => {
                join(&[tree_sitter_javascript::HIGHLIGHT_QUERY, tree_sitter_javascript::JSX_HIGHLIGHT_QUERY])
            }
            Lang::TypeScript => {
                join(&[tree_sitter_javascript::HIGHLIGHT_QUERY, tree_sitter_typescript::HIGHLIGHTS_QUERY])
            }
            Lang::Tsx => join(&[
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
                tree_sitter_typescript::HIGHLIGHTS_QUERY,
            ]),
            Lang::Json => tree_sitter_json::HIGHLIGHTS_QUERY.to_string(),
            Lang::Python => tree_sitter_python::HIGHLIGHTS_QUERY.to_string(),
            Lang::Css => tree_sitter_css::HIGHLIGHTS_QUERY.to_string(),
            Lang::Go => tree_sitter_go::HIGHLIGHTS_QUERY.to_string(),
            Lang::Java => tree_sitter_java::HIGHLIGHTS_QUERY.to_string(),
            Lang::C => tree_sitter_c::HIGHLIGHT_QUERY.to_string(),
            Lang::Cpp => join(&[tree_sitter_c::HIGHLIGHT_QUERY, tree_sitter_cpp::HIGHLIGHT_QUERY]),
            Lang::Markdown | Lang::Xml | Lang::Html => return None,
            Lang::Bash => tree_sitter_bash::HIGHLIGHT_QUERY.to_string(),
            Lang::Yaml => tree_sitter_yaml::HIGHLIGHTS_QUERY.to_string(),
            Lang::Toml => tree_sitter_toml_ng::HIGHLIGHTS_QUERY.to_string(),
            Lang::Ruby => tree_sitter_ruby::HIGHLIGHTS_QUERY.to_string(),
            Lang::Php => tree_sitter_php::HIGHLIGHTS_QUERY.to_string(),
            Lang::Kotlin => tree_sitter_kotlin_ng::HIGHLIGHTS_QUERY.to_string(),
            Lang::Swift => tree_sitter_swift::HIGHLIGHTS_QUERY.to_string(),
            Lang::PowerShell => return None,
            Lang::Sql => tree_sitter_sequel::HIGHLIGHTS_QUERY.to_string(),
            Lang::Make => tree_sitter_make::HIGHLIGHTS_QUERY.to_string(),
            Lang::Dockerfile => return None,
            Lang::Ini => return None,
        })
    }
}

pub(super) const LANG_COUNT: usize = Lang::ALL.len();

/// The grammar for a file by its whole name (lower case), for the files that have no telling extension.
fn language_for_name(name: &str) -> Option<Lang> {
    Some(match name {
        "dockerfile" | "containerfile" => Lang::Dockerfile,
        _ if name.starts_with("dockerfile.") || name.starts_with("containerfile.") => Lang::Dockerfile,
        "makefile" | "gnumakefile" | "bsdmakefile" => Lang::Make,
        ".bashrc" | ".bash_profile" | ".bash_login" | ".bash_logout" | ".bash_aliases" | ".profile" | ".zshrc"
        | ".zprofile" | ".zshenv" | ".zlogin" | ".zlogout" | ".envrc" | "pkgbuild" | "apkbuild" => Lang::Bash,
        "gemfile" | "rakefile" | "podfile" | "vagrantfile" | "brewfile" | "guardfile" | "capfile" | "berksfile"
        | "fastfile" | "appfile" | "dangerfile" | "thorfile" | "puppetfile" => Lang::Ruby,
        "snakefile" | "sconstruct" | "sconscript" => Lang::Python,
        "cargo.lock" | "poetry.lock" | "pipfile" => Lang::Toml,
        ".gitconfig" | ".gitmodules" | ".gitattributes" | ".editorconfig" => Lang::Ini,
        "tsconfig.json" | "jsconfig.json" | ".babelrc" | ".eslintrc" | ".swcrc" => Lang::Json,
        "jakefile" => Lang::JavaScript,
        _ => return None,
    })
}

/// The grammar for a path, by file name and then by extension (None: no colouring).
pub(super) fn language_for(path: &str) -> Option<Lang> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_ascii_lowercase();
    if let Some(lang) = language_for_name(&name) {
        return Some(lang);
    }
    let extension = name.rsplit_once('.')?.1;
    Some(match extension {
        "cs" | "csx" | "cake" => Lang::CSharp,
        "rs" => Lang::Rust,
        "js" | "jsx" | "mjs" | "cjs" | "es6" => Lang::JavaScript,
        "ts" | "mts" | "cts" => Lang::TypeScript,
        "tsx" => Lang::Tsx,
        "json" | "jsonc" | "webmanifest" | "har" | "jsonld" | "geojson" | "ipynb" | "bowerrc" | "jscsrc" | "jslintrc"
        | "jshintrc" | "jsfmtrc" | "eslintrc" | "swcrc" | "hintrc" | "babelrc" => Lang::Json,
        "py" | "pyw" | "pyi" | "pyt" | "ipy" | "cpy" | "gyp" | "gypi" | "rpy" => Lang::Python,
        "md" | "markdown" | "mkd" | "mdwn" | "mdown" | "markdn" | "mdtxt" | "mdtext" | "workbook" => Lang::Markdown,
        "xml" | "csproj" | "fsproj" | "vbproj" | "vcxproj" | "props" | "targets" | "xaml" | "axaml" | "svg" | "config"
        | "xsd" | "resx" | "nuspec" | "plist" | "ascx" | "atom" | "axml" | "bpmn" | "dtd" | "fxml" | "iml" | "launch"
        | "menu" | "mxml" | "opml" | "owl" | "proj" | "pubxml" | "rdf" | "rss" | "shproj" | "storyboard" | "tld"
        | "tmx" | "wsdl" | "wxi" | "wxl" | "wxs" | "xib" | "xlf" | "xliff" | "xul" | "xsl" | "xslt" => Lang::Xml,
        "html" | "htm" | "xhtml" | "shtml" | "xht" => Lang::Html,
        "css" => Lang::Css,
        "go" => Lang::Go,
        "java" | "jav" => Lang::Java,
        "c" | "i" => Lang::C,
        // The TextMate grammar gives `.h` to C++ (it reads C too).
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" | "c++" | "h++" | "h" | "ino" | "inl" | "ipp" | "ixx" | "tpp"
        | "txx" | "ii" | "cu" | "cuh" => Lang::Cpp,
        "sh" | "bash" | "zsh" | "ksh" | "csh" | "ebuild" => Lang::Bash,
        "yml" | "yaml" | "eyaml" | "eyml" => Lang::Yaml,
        "toml" => Lang::Toml,
        "rb" | "rake" | "gemspec" | "ru" | "rbi" | "podspec" | "rbx" | "rjs" => Lang::Ruby,
        "php" | "php4" | "php5" | "phtml" | "ctp" => Lang::Php,
        "kt" | "kts" => Lang::Kotlin,
        "swift" => Lang::Swift,
        "ps1" | "psm1" | "psd1" | "pssc" | "psrc" => Lang::PowerShell,
        "sql" | "dsql" => Lang::Sql,
        "mk" | "mak" => Lang::Make,
        "dockerfile" | "containerfile" => Lang::Dockerfile,
        "ini" | "properties" | "cfg" | "conf" | "directory" => Lang::Ini,
        _ => return None,
    })
}
