//! The disposable repositories the renders use (C#: `New-ChangesFixture.ps1`, `StashFixture`, `SubmodulesFixture`),
//! made by the binary itself with Git, so no PowerShell or Python is needed. Names and addresses are fictional.

use std::path::PathBuf;

use crate::views::test_support::Sandbox;
use crate::views::test_support::common::run;

/// A checkout with committed history and every kind of change, and a linked worktree.
pub struct Fixture {
    /// Deletes the folders when dropped.
    pub _sandbox: Sandbox,
    pub checkout: PathBuf,
}

/// C#: `New-ChangesFixture.ps1`: committed history with a local tip, staged and unstaged changes (modified, added,
/// deleted, renamed, untracked), Unicode and space paths, CRLF and LF files, a binary file and a linked worktree.
/// With `stash`, two stash entries; with `submodule`, a submodule at its recorded commit.
pub fn changes(name: &str, stash: bool, submodule: bool) -> Fixture {
    let sandbox = Sandbox::new(name);
    let repo = sandbox.init("orchard");
    let write = |path: &str, text: &str| {
        sandbox.write(&repo, path, text);
    };
    write("README.md", "# Orchard\n\nA small sample project.\n");
    write("docs/notes/publishing.md", "Publishing notes\n\nThe site is served from docs.\n");
    write(
        "src/app/Main.cs",
        "namespace Orchard;\n\npublic static class Program\n{\n    public static int Main() => 0;\n}\n",
    );
    write("src/app/Routes.cs", "namespace Orchard;\n\npublic static class Routes\n{\n}\n");
    write("src/legacy/OldHelper.cs", "// old helper\n");
    write("space dir/file with spaces.txt", "spaces\n");
    write("unicode/zażółć gęślą.txt", "unicode\n");
    write("eol/crlf.txt", "line one\r\nline two\r\n");
    write("eol/lf.txt", "line one\nline two\n");
    write("eol/crlf-to-nonl.txt", "keep\r\nlast\r\n");
    let large = |changed: bool| {
        (1..=400)
            .map(|n| {
                if changed && n % 4 == 0 {
                    format!("    var line{n} = {n} * 2;")
                } else {
                    format!("    var line{n} = {n};")
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    write("src/app/Large.cs", &large(false));
    sandbox.write_bytes(&repo, "assets/logo.bin", &(0..=255u8).collect::<Vec<_>>());
    sandbox.commit(&repo, "Initial import");
    write("docs/redirects.md", "| From | To |\n| --- | --- |\n| /docs/* | /guide/ |\n");
    sandbox.commit(&repo, "Add redirect table for the old documentation URLs");

    if submodule {
        let library = sandbox.repository("orchard-library", &[("lib.txt", "shared code\n")]);
        let library_path = library.to_string_lossy().into_owned();
        run(
            &repo,
            &["-c", "protocol.file.allow=always", "submodule", "add", "--quiet", &library_path, "vendor/library"],
        );
        sandbox.commit(&repo, "Add the shared library as a submodule");
    }

    let worktree = sandbox.path(&["orchard-redirect-cleanup"]);
    run(&repo, &["worktree", "add", "-q", "-b", "feature/redirect-cleanup", &worktree.to_string_lossy()]);

    if stash {
        write("README.md", "# Orchard\n\nA small sample project.\n\nStashed first.\n");
        run(&repo, &["stash", "push", "--quiet", "-m", "Try the new introduction"]);
        write(
            "src/app/Main.cs",
            "namespace Orchard;\n\npublic static class Program\n{\n    public static int Main() => 1;\n}\n",
        );
        write("space dir/stashed note.txt", "untracked and stashed\n");
        run(&repo, &["stash", "push", "--quiet", "--include-untracked", "-m", "WIP: exit code"]);
    }

    // Staged: a rename, an added file, a modification.
    run(&repo, &["mv", "src/legacy/OldHelper.cs", "src/app/Helper.cs"]);
    write("src/app/Settings.cs", "namespace Orchard;\n\npublic sealed record Settings(string Root);\n");
    run(&repo, &["add", "src/app/Settings.cs"]);
    write("docs/notes/publishing.md", "Publishing notes\n\nThe site is served from guide.\n");
    run(&repo, &["add", "docs/notes/publishing.md"]);
    // Unstaged: modifications (one also staged), a deletion, untracked files with spaces and Unicode.
    write("README.md", "# Orchard\n\nA small sample project.\n\nSee docs/redirects.md for moved pages.\n");
    write(
        "src/app/Main.cs",
        "namespace Orchard;\n\npublic static class Program\n{\n    public static int Main(string[] args) => args.Length;\n}\n",
    );
    write(
        "docs/notes/publishing.md",
        "Publishing notes\n\nThe site is served from guide.\nThe publish root is configured in the host.\n",
    );
    std::fs::remove_file(repo.join("src/app/Routes.cs")).expect("delete Routes.cs");
    write("space dir/new notes.txt", "untracked with spaces\n");
    write("unicode/новый файл.md", "untracked unicode\n");
    write("eol/crlf.txt", "line one\r\nline two changed\r\n");
    // The last line loses its line ending: "No newline at end of file" on the new side.
    write("eol/crlf-to-nonl.txt", "keep\r\nlast");
    write("src/app/Large.cs", &large(true));
    Fixture { _sandbox: sandbox, checkout: repo }
}
