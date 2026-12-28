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

/// For "Compare branches": `feature` (checked out, one change not committed) has 3 commits `main` does not have, `main`
/// has 5 that `feature` does not have; among them a renamed and a binary file. `same` is at the commit of `feature`, and
/// `vendor/main` has no common commit with them. Enough branches for the pickers' filter field.
pub fn compare() -> Fixture {
    let sandbox = Sandbox::new("shots-compare");
    let repo = sandbox.repository(
        "orchard",
        &[
            ("README.md", "# Orchard\n\nA small sample project.\n"),
            ("src/app/Routes.cs", "namespace Orchard;\n\npublic static class Routes\n{\n}\n"),
        ],
    );
    for name in ["docs/cleanup", "docs/install-guide", "fix/watering-limit", "release/2.4", "spike/old-idea"] {
        run(&repo, &["branch", name]);
    }
    run(&repo, &["switch", "--quiet", "-c", "feature/redirect-table"]);
    sandbox.write(&repo, "docs/redirects.md", "| From | To |\n| --- | --- |\n| /docs/* | /guide/ |\n");
    sandbox.commit(&repo, "Add redirect table for the old documentation URLs");
    std::fs::create_dir_all(repo.join("src/web")).expect("make src/web");
    run(&repo, &["mv", "src/app/Routes.cs", "src/web/Routes.cs"]);
    sandbox.commit(&repo, "Move the routes beside the pages");
    sandbox.write_bytes(&repo, "assets/logo.bin", &(0..=255u8).collect::<Vec<_>>());
    sandbox.commit(&repo, "Add the logo");
    run(&repo, &["branch", "same"]);
    run(&repo, &["switch", "--quiet", "main"]);
    for (number, subject) in [
        "Raise the moisture target on hot days",
        "Log the sensor that timed out",
        "Water the young trees first",
        "Note the pump's service interval",
        "Show the last watering in the header",
    ]
    .into_iter()
    .enumerate()
    {
        sandbox.write(&repo, &format!("notes/{number}.md"), &format!("{subject}.\n"));
        sandbox.commit(&repo, subject);
    }
    run(&repo, &["switch", "--quiet", "feature/redirect-table"]);
    sandbox.write(&repo, "README.md", "# Orchard\n\nA small sample project, not committed yet.\n");
    let vendor = sandbox.repository("vendor", &[("lib.txt", "shared code\n")]);
    run(&repo, &["remote", "add", "vendor", &vendor.to_string_lossy()]);
    run(&repo, &["fetch", "--quiet", "vendor"]);
    Fixture { _sandbox: sandbox, checkout: repo }
}

/// A mixed-index example for the README. A real repository, with no network remote.
pub fn orchard() -> Fixture {
    let sandbox = Sandbox::new("shots-orchard");
    let file = "src/Irrigation.cs";
    let original = r#"namespace Orchard;

public static class Irrigation
{
    const int Limit = 20;
    const int Target = 30;

    public static int Minutes(int level)
    {
        if (level >= Target)
            return 0;

        int deficit = Target - level;
        return deficit * 2;
    }
}
"#;
    let repo = sandbox.repository("orchard", &[(file, original), ("src/Weather.cs", "namespace Orchard;\n")]);
    run(&repo, &["config", "user.name", "Alex Morgan"]);
    run(&repo, &["config", "user.email", "alex@example.com"]);
    run(&repo, &["switch", "-q", "-c", "feature/irrigation"]);
    run(&repo, &["remote", "add", "origin", "."]);
    run(&repo, &["update-ref", "refs/remotes/origin/feature/irrigation", "HEAD"]);
    run(&repo, &["branch", "--set-upstream-to=origin/feature/irrigation"]);
    sandbox.write(&repo, "docs/weather.md", "# Weather station\n");
    sandbox.commit(&repo, "Read soil moisture from the weather station");
    let staged = original.replace("Limit = 20", "Limit = 25");
    sandbox.write(&repo, file, &staged);
    sandbox.write(&repo, "tests/IrrigationTests.cs", "namespace Orchard.Tests;\n");
    sandbox.write(&repo, "docs/weather.md", "# Weather station\n\nMoisture readings are percentages.\n");
    run(&repo, &["add", "-A"]);
    let edited = staged
        .replace("Target = 30", "Target = 36")
        .replace("if (level >= Target)", "if (level < 0 || level >= Target)")
        .replace("return deficit * 2;", "int minutes = deficit * 2;\n        return Math.Min(minutes, Limit);");
    sandbox.write(&repo, file, &edited);
    sandbox.write(&repo, "src/Weather.cs", "namespace Orchard;\n\nrecord Forecast(bool IsHot);\n");
    Fixture { _sandbox: sandbox, checkout: repo }
}
