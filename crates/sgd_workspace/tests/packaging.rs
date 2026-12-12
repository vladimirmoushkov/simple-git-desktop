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
    let readme = std::fs::read_to_string(root().join("packaging").join("linux").join("README.txt"))
        .expect("the Linux package README");
    for package in
        ["fonts-noto-cjk", "fonts-noto-color-emoji", "google-noto-sans-cjk-fonts", "google-noto-color-emoji-fonts"]
    {
        assert!(readme.contains(package), "the README does not name {package}");
    }
}
