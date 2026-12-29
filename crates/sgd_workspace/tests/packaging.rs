//! Port of `PackagedAppTests.The_store_manifest_keeps_the_partner_center_identity_and_only_full_trust` and
//! `PackagingReadmeTests` (tests/SimpleGit.Workspace.Tests): files of the repository that packaging depends on. They
//! are read from the checkout (the workspace root is two folders above this crate). The XML is read with plain text
//! searches, which is enough for these fixed values and adds no dependency.

use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// The opening tag of the first element called `name` (`<Identity ... />`), without the angle brackets.
fn element<'a>(xml: &'a str, name: &str) -> &'a str {
    let start = xml.find(&format!("<{name}")).unwrap_or_else(|| panic!("no <{name}> element"));
    let rest = &xml[start + 1..];
    &rest[..rest.find('>').expect("the tag ends")]
}

fn attribute(tag: &str, name: &str) -> String {
    let marker = format!("{name}=\"");
    let start = tag.find(&marker).unwrap_or_else(|| panic!("no {name} attribute in <{tag}>")) + marker.len();
    tag[start..start + tag[start..].find('"').expect("the value ends")].to_string()
}

/// The text of the first `<name>...</name>` element.
fn text_of(xml: &str, name: &str) -> String {
    let open = format!("<{name}>");
    let start = xml.find(&open).unwrap_or_else(|| panic!("no <{name}> element")) + open.len();
    xml[start..start + xml[start..].find(&format!("</{name}>")).expect("the element ends")].to_string()
}

#[test]
fn the_store_manifest_keeps_the_partner_center_identity_and_only_full_trust() {
    let manifest =
        std::fs::read_to_string(root().join("packaging").join("windows").join("msix").join("AppxManifest.xml"))
            .expect("the MSIX manifest");
    // The comment at the top says what the manifest is for; its markup is not part of the checks.
    let xml = &manifest[manifest.find("<Package").expect("the package element")..];

    // Partner Center's values for the product; the Store rejects a package whose identity differs.
    let identity = element(xml, "Identity");
    assert_eq!(attribute(identity, "Name"), "VladimirMoushkov.SimpleGitDesktop");
    assert_eq!(attribute(identity, "Publisher"), "CN=BFF2600A-C6FB-4F41-AD04-E5641B8CC5D9");
    assert_eq!(attribute(identity, "Version"), "{{VERSION}}");
    assert_eq!(attribute(identity, "ProcessorArchitecture"), "x64");
    assert_eq!(text_of(xml, "PublisherDisplayName"), "Vladimir Moushkov");

    assert_eq!(xml.matches("<Application ").count(), 1, "a single application");
    let application = element(xml, "Application ");
    assert_eq!(attribute(application, "Id"), "SimpleGitDesktop"); // part of every pinned tile: never change it
    assert_eq!(attribute(application, "Executable"), "SimpleGitDesktop.exe");
    assert_eq!(attribute(application, "EntryPoint"), "Windows.FullTrustApplication");

    let capabilities = &xml[xml.find("<Capabilities>").expect("capabilities")..xml.find("</Capabilities>").unwrap()];
    assert_eq!(capabilities.matches("Capability ").count(), 1, "only one capability");
    assert!(capabilities.contains("<rescap:Capability Name=\"runFullTrust\""), "{capabilities}");
    // The `rescap` prefix is the restricted-capabilities namespace.
    assert!(xml.contains(
        "xmlns:rescap=\"http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities\""
    ));
}

#[test]
fn the_linux_readme_names_cjk_and_emoji_fonts_for_each_tested_family() {
    let readme = std::fs::read_to_string(root().join("packaging").join("rust").join("README.linux.txt"))
        .expect("the Linux package README");
    for package in
        ["fonts-noto-cjk", "fonts-noto-color-emoji", "google-noto-sans-cjk-fonts", "google-noto-color-emoji-fonts"]
    {
        assert!(readme.contains(package), "the README does not name {package}");
    }
}

/// The files whose text a person gets with the packages of this app.
const SHIPPED_TEXTS: [&str; 11] = [
    "linux/simple-git-desktop.1",
    "linux/simple-git-desktop.desktop",
    "linux/simple-git-desktop",
    "linux/install.sh",
    "linux/uninstall.sh",
    "rust/README.linux.txt",
    "rust/README.windows.txt",
    "rust/README.macos.txt",
    "rust/nfpm.yaml",
    "windows/msix/AppxManifest.xml",
    "macos/Info.plist",
];

/// What the text says that is not true of this app: the .NET edition's runtime and toolkit, or a Git that has to be
/// there. A sentence that says none is needed is fine. Comment lines of the YAML are no part of a package.
fn untrue_of_this_app(name: &str, text: &str) -> Vec<String> {
    let mut words = String::new();
    for line in text.lines().map(str::trim) {
        if name.ends_with(".yaml") {
            if line.starts_with('#') {
                continue;
            }
            // A dependency on a Git package.
            let item = line.strip_prefix("- ").map(|item| item.trim_start_matches('"'));
            if item.is_some_and(|item| {
                item == "git"
                    || item.starts_with("git ")
                    || item.starts_with("git\"")
                    || item.starts_with("git>")
                    || item.starts_with("git-")
            }) {
                words.push_str("needs git. ");
            }
        }
        // A manual page's font macros stand before the words they set.
        let line =
            [".BR ", ".IR ", ".RI ", ".B ", ".I "].iter().find_map(|macro_| line.strip_prefix(macro_)).unwrap_or(line);
        words.push_str(line);
        words.push(' ');
    }
    let words = words.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    let edition = [".net ", ".net.", ".net,", ".net)", "dotnet", "avalonia"];
    let need = [
        "installed git",
        "git installed",
        "git installation",
        "install git",
        "requires git",
        "needs git",
        "git 2.",
        "git is required",
        "git (1)",
        "git(1)",
        "git.exe",
        "command line tools",
    ];
    let none = ["no git installation", "needs no git", "no git program"];
    words
        .split(". ")
        .filter(|sentence| {
            let sentence = format!("{sentence} ");
            edition.iter().any(|word| sentence.contains(word))
                || (need.iter().any(|word| sentence.contains(word)) && !none.iter().any(|word| sentence.contains(word)))
        })
        .map(str::to_string)
        .collect()
}

#[test]
fn what_ships_speaks_of_no_dotnet_and_of_no_git_that_has_to_be_there() {
    // The rule itself, on the sentences it is there for and on the ones it lets through.
    let page = ".PP\nIt uses the installed\n.BR git (1).\n.PP\nIncluding the .NET runtime it runs on.\n";
    assert_eq!(untrue_of_this_app("page.1", page).len(), 2);
    assert_eq!(untrue_of_this_app("nfpm.yaml", "depends:\n  - git\n  - \"git >= 2.36\"\n").len(), 2);
    assert!(untrue_of_this_app("nfpm.yaml", "# The C# edition needs .NET.\n  - libgcc-s1\n").is_empty());
    assert!(untrue_of_this_app("README", "No Git installation: it starts no Git program.\n").is_empty());

    for name in SHIPPED_TEXTS {
        let path = name.split('/').fold(root().join("packaging"), |path, part| path.join(part));
        let text = std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(untrue_of_this_app(name, &text), Vec::<String>::new(), "{name}");
    }
}
