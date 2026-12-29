//! Symbolic links in a comparison, beside Git: the text of a link is where it leads to, a line that does not end. It is
//! read (`readlink`) and never followed. A path that was a file and is a link, or the reverse, is compared in two
//! parts, as something deleted and something new. With `core.symlinks=false` a link is a plain file that holds its
//! goal.

mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use common::oracle;
use sgd_core::*;
use std::path::Path;
use support::*;

fn request(at: &Path, kind: DiffKind, path: &str) -> DiffRequest {
    DiffRequest {
        directory: native().open(at).unwrap().command_directory().clone(),
        path: path.into(),
        old_path: None,
        kind,
        commit: None,
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    }
}

/// The comparisons of one test: all are made, and what is wrong is told at the end.
#[derive(Default)]
struct Compared {
    count: usize,
    /// Those where Git has something to show.
    shown: usize,
    wrong: Vec<String>,
}

impl Compared {
    /// The comparison and the saved patch, also without white space and with all lines. `by_git` gives Git's bytes for
    /// a request, for display or to save.
    fn with(&mut self, what: &str, asked: &DiffRequest, by_git: &dyn Fn(&DiffRequest, bool) -> Vec<u8>) {
        let ours = native();
        let place = ours.open(&asked.directory).unwrap();
        for (ignore_whitespace, full_context) in [(false, false), (true, false), (false, true)] {
            let asked = DiffRequest { ignore_whitespace, full_context, ..asked.clone() };
            let what = format!("{what}, {:?} {} ({ignore_whitespace}, {full_context})", asked.kind, asked.path);
            self.count += 1;
            let theirs = by_git(&asked, true);
            self.shown += usize::from(!theirs.is_empty());
            match ours.patch(&place, &asked) {
                Err(error) => self.wrong.push(format!("{what}: {error:#}")),
                Ok(lines) if lines != oracle::patch_lines(&theirs) => {
                    let lines: Vec<_> = lines.into_iter().map(|line| line.text).collect();
                    let theirs = String::from_utf8_lossy(&theirs);
                    self.wrong.push(format!("{what}: shown\n{}\nby Git\n{theirs}", lines.join("\n")));
                }
                Ok(_) => {}
            }
            let mut saved = Vec::new();
            match ours.export_patch(&place, &asked, &mut saved, None) {
                Err(error) => self.wrong.push(format!("{what}, saved: {error:#}")),
                Ok(()) if saved != by_git(&asked, false) => self.wrong.push(format!("{what}: other bytes are saved")),
                Ok(()) => {}
            }
        }
        assert!(ours.cli_attempts().is_empty(), "{:?}", ours.cli_attempts());
    }

    fn beside_git(&mut self, what: &str, asked: &DiffRequest) {
        self.with(what, asked, &|asked, shown| oracle::diff(asked, shown).unwrap());
    }

    fn end(self, at_least: usize) {
        println!("EVIDENCE|{} comparisons, {} with a difference", self.count, self.shown);
        let wrong = self.wrong.len();
        assert!(wrong == 0, "{wrong} are wrong:\n{}", self.wrong.join("\n"));
        assert!(self.shown >= at_least, "only {} of {} show something", self.shown, self.count);
    }
}

/// Puts `content` into the index at `path`, with the mode given ("0": out of it). Nothing is made in the working
/// folder, so that a link needs no right to make one.
fn put(at: &Path, mode: &str, path: &str, content: &str) {
    if mode == "0" {
        git_ok(at, &["update-index", "--force-remove", path]);
        return;
    }
    let id = match mode {
        "160000" => content.to_string(),
        _ => {
            let file = git_dir(at).join("content");
            std::fs::write(&file, content).unwrap();
            git_ok(at, &["hash-object", "-w", "--no-filters", &file.to_string_lossy()]).trim().to_string()
        }
    };
    git_ok(at, &["update-index", "--add", "--cacheinfo", &format!("{mode},{id},{path}")]);
}

fn repository(at: &Path, format: &str) {
    std::fs::create_dir_all(at).unwrap();
    git_ok(at, &["init", "-q", "--initial-branch=main", &format!("--object-format={format}")]);
    for (key, value) in [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.autocrlf", "false")] {
        git_ok(at, &["config", key, value]);
    }
}

fn commit(at: &Path, time: i64) -> String {
    git_dated_ok(at, T0 + time, &["commit", "-q", "--allow-empty", "-m", "a commit"]);
    head_id(at)
}

#[cfg(unix)]
mod with_links {
    use super::*;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;

    /// What is at a path of the working folder.
    #[derive(Clone, Copy, PartialEq)]
    enum Thing {
        Nothing,
        File(&'static [u8]),
        Program(&'static [u8]),
        Link(&'static [u8]),
    }
    use Thing::*;

    fn set(at: &Path, path: &str, thing: Thing) {
        let file = at.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        if file.symlink_metadata().is_ok() {
            std::fs::remove_file(&file).unwrap();
        }
        match thing {
            Nothing => {}
            File(content) => std::fs::write(&file, content).unwrap(),
            Program(content) => {
                std::fs::write(&file, content).unwrap();
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            Link(goal) => std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(goal), &file).unwrap(),
        }
    }

    const TWO: &[u8] = b"one\ntwo\n";

    /// The path, what is there first, and what is there then.
    const ROWS: &[(&str, Thing, Thing)] = &[
        ("new", Nothing, Link(b"TWO")),
        ("new nowhere", Nothing, Link(b"not/there")),
        ("new to a folder", Nothing, Link(b"folder")),
        ("new to a full path", Nothing, Link(b"/not/there")),
        ("new, not ASCII", Nothing, Link("gr\u{fc}\u{df}e/\u{732b}".as_bytes())),
        ("new, no text", Nothing, Link(b"a\xff\xfeb")),
        ("new, two lines", Nothing, Link(b"a\nb")),
        ("new, with an end", Nothing, Link(b"a\n")),
        ("folder/below/new", Nothing, Link(b"../file")),
        ("na\u{ef}ve \"name\"", Nothing, Link(b"TWO")),
        ("other goal", Link(b"goal"), Link(b"other")),
        ("other white space", Link(b"a b"), Link(b"a  b")),
        ("other end", Link(b"goal"), Link(b"goal\n")),
        ("other, no text", Link(b"a\xffb"), Link(b"a\xfeb")),
        ("folder/below/other goal", Link(b"../goal"), Link(b"../other")),
        ("gone", Link(b"goal"), Nothing),
        ("same", Link(b"goal"), Link(b"goal")),
        ("file to link", File(TWO), Link(b"goal")),
        ("link to file", Link(b"goal"), File(TWO)),
        ("same text to link", File(b"goal"), Link(b"goal")),
        ("link to same text", Link(b"goal"), File(b"goal")),
        ("empty to link", File(b""), Link(b"goal")),
        ("link to empty", Link(b"goal"), File(b"")),
        ("program to link", Program(TWO), Link(b"goal")),
        ("link to program", Link(b"goal"), Program(TWO)),
        ("binary to link", File(b"a\0b"), Link(b"goal")),
        ("link to binary", Link(b"goal"), File(b"a\0b")),
        ("CR to link", File(b"a\r\nb\r\n"), Link(b"goal")),
        ("link to CR", Link(b"goal"), File(b"a\r\nb\r\n")),
        ("white to link", File(b" \n\t\n"), Link(b"goal")),
        ("ruled.nodiff", File(TWO), Link(b"goal")),
        ("ruled to file.nodiff", Link(b"goal"), File(TWO)),
        ("ruled goal.nodiff", Link(b"goal"), Link(b"other")),
    ];

    /// Each row in the working folder, staged and committed, where Git's rules for line ends would change a file of
    /// such a text.
    #[test]
    fn a_link_is_compared_as_git_does() {
        let mut compared = Compared::default();
        let sb = Sandbox::new("links_compared");
        for (format, rules) in
            [("sha1", ""), ("sha1", "* text eol=crlf\n*.nodiff -diff\n"), ("sha256", "* text=auto\n")]
        {
            let what = format!("{format}, {rules:?}");
            let at = sb.path(&format!("{format}{}", rules.len()));
            repository(&at, format);
            write(&at, "TWO", "one\n");
            write(&at, "folder/file", "one\n");
            write(&at, ".gitattributes", rules);
            ROWS.iter().for_each(|(path, before, _)| set(&at, path, *before));
            git_ok(&at, &["add", "-A"]);
            let first = commit(&at, 0);
            for (path, ..) in ROWS.iter().filter(|(_, before, _)| matches!(before, Link(_))) {
                let asked = DiffRequest { commit: Some(first.clone()), ..request(&at, DiffKind::Commit, path) };
                compared.beside_git(&what, &asked);
            }
            ROWS.iter().for_each(|(path, _, after)| set(&at, path, *after));
            for (path, ..) in ROWS.iter().filter(|(_, before, _)| *before != Nothing) {
                compared.beside_git(&what, &request(&at, DiffKind::Worktree, path));
            }
            for (path, ..) in ROWS.iter().filter(|(_, before, _)| *before == Nothing) {
                // What Git shows once it is staged. (`git diff --no-index` with a link to a folder looks for a file in
                // that folder.)
                let staged = |asked: &DiffRequest, shown| {
                    git_ok(&at, &["add", "--", path]);
                    let staged = oracle::diff(&DiffRequest { kind: DiffKind::Index, ..asked.clone() }, shown).unwrap();
                    git_ok(&at, &["rm", "-q", "--cached", "--", path]);
                    if *path != "new to a folder" {
                        assert_eq!(oracle::diff(asked, shown).unwrap(), staged, "{path}");
                    }
                    staged
                };
                compared.with(&what, &request(&at, DiffKind::Untracked, path), &staged);
            }
            git_ok(&at, &["add", "-A"]);
            for (path, ..) in ROWS {
                compared.beside_git(&what, &request(&at, DiffKind::Index, path));
            }
            let second = commit(&at, 10);
            for (path, ..) in ROWS {
                for (commit, parent) in [(&second, None), (&second, Some(&first)), (&first, Some(&second))] {
                    let (commit, parent) = (Some(commit.clone()), parent.cloned());
                    compared.beside_git(&what, &DiffRequest { commit, parent, ..request(&at, DiffKind::Commit, path) });
                }
            }
        }
        compared.end(1_000);
    }

    /// A folder where a link or a file was is not looked into: what was there is deleted. One with a repository of its
    /// own is a third kind of thing, which is not shown yet.
    #[test]
    fn a_folder_in_the_place_of_a_link_is_compared_as_git_does() {
        let mut compared = Compared::default();
        let sb = Sandbox::new("links_folders");
        let at = sb.path("repo");
        repository(&at, "sha1");
        let paths = ["link", "below/link", "file", "empty"];
        for path in paths {
            set(&at, path, if path.ends_with("link") { Link(b"goal") } else { File(TWO) });
        }
        set(&at, "inner", Link(b"goal"));
        git_ok(&at, &["add", "-A"]);
        commit(&at, 0);
        for path in paths {
            std::fs::remove_file(at.join(path)).unwrap();
            std::fs::create_dir(at.join(path)).unwrap();
            if path != "empty" {
                write(&at, &format!("{path}/file"), "one\n");
            }
            compared.beside_git("a folder", &request(&at, DiffKind::Worktree, path));
        }
        std::fs::remove_file(at.join("inner")).unwrap();
        repository(&at.join("inner"), "sha1");
        commit(&at.join("inner"), 0);
        let git = native();
        let said = git.patch(&location(&at), &request(&at, DiffKind::Worktree, "inner")).unwrap_err();
        assert!(format!("{said:#}").contains("changed between a file, a link and a submodule"), "{said:#}");
        compared.end(12);
    }

    /// The names of the things (each with what it is) that somebody opened, read or listed while `work` ran.
    #[cfg(target_os = "linux")]
    fn opened(things: &[(&str, std::path::PathBuf)], work: impl FnOnce()) -> Vec<String> {
        use std::io::Read;
        use std::os::fd::FromRawFd;
        // SAFETY: plain calls; the number is a new one, which the file owns from here on.
        let mut events =
            unsafe { std::fs::File::from_raw_fd(libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC)) };
        let mut names = std::collections::HashMap::new();
        for (name, path) in things {
            let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
            let asked = libc::IN_OPEN | libc::IN_ACCESS;
            // SAFETY: the number is that of the open file, the path ends with a NUL.
            let watch =
                unsafe { libc::inotify_add_watch(std::os::fd::AsRawFd::as_raw_fd(&events), path.as_ptr(), asked) };
            assert!(watch > 0, "{name}: {}", std::io::Error::last_os_error());
            names.insert(watch, name.to_string());
        }
        work();
        let (mut found, mut buffer) = (Vec::new(), [0u8; 4096]);
        while let Ok(length @ 1..) = events.read(&mut buffer) {
            let mut at = 0;
            while at < length {
                let number = |from: usize| <[u8; 4]>::try_from(&buffer[at + from..at + from + 4]).unwrap();
                found.push(names[&i32::from_ne_bytes(number(0))].clone());
                at += 16 + u32::from_ne_bytes(number(12)) as usize;
            }
        }
        found
    }

    /// The clean-up after a test makes read-only files writable, and only those of the test: not what a link leads to.
    #[test]
    fn the_clean_up_leaves_what_a_link_leads_to_alone() {
        let (kept, gone) = (Sandbox::new("links-kept"), Sandbox::new("links-gone"));
        let file = kept.path("read only");
        std::fs::write(&file, "text").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
        std::os::unix::fs::symlink(&file, gone.path("link")).unwrap();
        let root = gone.root.clone();
        drop(gone);
        assert!(root.symlink_metadata().is_err(), "the folder is gone");
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o444);
    }

    /// What a link leads to, nobody looks at: a pipe would be waited for, a large file read, a folder of a server
    /// listed. (Git itself waits for the pipe when it is asked for a new link with `--no-index`.)
    #[cfg(target_os = "linux")]
    #[test]
    fn what_a_link_leads_to_is_never_opened() {
        let mut compared = Compared::default();
        let sb = Sandbox::new("links_goals");
        let at = sb.path("repo");
        repository(&at, "sha1");
        let goals = sb.path("goals");
        std::fs::create_dir_all(goals.join("folder")).unwrap();
        let name = std::ffi::CString::new(goals.join("pipe").as_os_str().as_bytes()).unwrap();
        // SAFETY: a path that ends with a NUL.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        std::fs::File::create(goals.join("large")).unwrap().set_len(20 << 30).unwrap();
        std::fs::write(goals.join("text"), "one\n").unwrap();
        let things: Vec<_> = ["pipe", "large", "folder", "text"].map(|name| (name, goals.join(name))).into();
        for (name, _) in &things {
            for path in ["goal", "file"] {
                set(&at, &format!("{path} {name}"), if path == "goal" { Link(b"goal") } else { File(TWO) });
            }
        }
        git_ok(&at, &["add", "-A"]);
        commit(&at, 0);
        for (name, goal) in &things {
            for path in ["goal", "file", "new"] {
                let file = at.join(format!("{path} {name}"));
                let _ = std::fs::remove_file(&file);
                std::os::unix::fs::symlink(goal, &file).unwrap();
            }
        }
        // (a second folder with the same links, staged: Git's answer for the new ones)
        let staged = sb.path("staged");
        git_ok(&sb.root, &["clone", "-q", "--no-checkout", &at.to_string_lossy(), &staged.to_string_lossy()]);
        for (name, goal) in &things {
            std::os::unix::fs::symlink(goal, staged.join(format!("new {name}"))).unwrap();
            git_ok(&staged, &["add", "--", &format!("new {name}")]);
        }
        let git = native();
        let place = location(&at);
        let mut ask = || {
            for (name, _) in &things {
                for (kind, path) in
                    [(DiffKind::Worktree, "goal"), (DiffKind::Worktree, "file"), (DiffKind::Untracked, "new")]
                {
                    let asked = request(&at, kind, &format!("{path} {name}"));
                    compared.with("a goal", &asked, &|asked, shown| match kind {
                        DiffKind::Untracked => {
                            let directory = staged.clone();
                            oracle::diff(&DiffRequest { directory, kind: DiffKind::Index, ..asked.clone() }, shown)
                                .unwrap()
                        }
                        _ => oracle::diff(asked, shown).unwrap(),
                    });
                    // (the colours: a link has no text for them)
                    assert_eq!(git.side_text(&place, &asked, true).unwrap(), None, "{path} {name}");
                }
            }
        };
        assert_eq!(opened(&things, &mut ask), [] as [&str; 0]);
        // the count sees who does open one
        let seen = opened(&things, || {
            assert!(std::fs::read(at.join("new text")).is_ok() && std::fs::read_dir(at.join("new folder")).is_ok());
        });
        assert!(seen.contains(&"text".to_string()) && seen.contains(&"folder".to_string()), "{seen:?}");
        compared.end(36);
    }

    /// Both sides of a merge changed the link; the working file is compared with the commit before the merge.
    #[test]
    fn a_link_in_conflict_is_compared_as_git_does() {
        let mut compared = Compared::default();
        let sb = Sandbox::new("links_conflict");
        let at = sb.path("repo");
        repository(&at, "sha1");
        set(&at, "link", Link(b"base"));
        git_ok(&at, &["add", "-A"]);
        commit(&at, 0);
        git_ok(&at, &["switch", "-q", "-c", "side"]);
        set(&at, "link", Link(b"theirs"));
        git_ok(&at, &["add", "-A"]);
        commit(&at, 10);
        git_ok(&at, &["switch", "-q", "main"]);
        set(&at, "link", Link(b"ours"));
        git_ok(&at, &["add", "-A"]);
        commit(&at, 20);
        assert!(!git_dated_try(&at, T0 + 30, &["merge", "side"]).ok(), "the merge stops");
        let asked = request(&at, DiffKind::Conflict, "link");
        compared.beside_git("as the merge left it", &asked);
        for (what, thing) in [
            ("our goal", Link(b"ours")),
            ("their goal", Link(b"theirs")),
            ("a third goal", Link(b"third")),
            ("a file", File(TWO)),
            ("nothing", Nothing),
        ] {
            set(&at, "link", thing);
            compared.beside_git(what, &asked);
        }
        std::fs::create_dir(at.join("link")).unwrap();
        compared.beside_git("a folder", &asked);
        compared.end(15);
    }

    /// Lines of a link are not staged one by one: its text is one thing. (`git add -p` offers it as one part that
    /// cannot be split, and a file that became a link as two.) The words are those of the app, and the index stays.
    #[test]
    fn the_lines_of_a_link_are_not_staged_one_by_one() {
        let sb = Sandbox::new("links_lines");
        let at = sb.path("repo");
        repository(&at, "sha1");
        for (path, thing) in
            [("goal", Link(b"goal")), ("link", Link(b"goal")), ("file", File(TWO)), ("nolinks", Link(b"goal"))]
        {
            set(&at, path, thing);
        }
        git_ok(&at, &["add", "-A"]);
        commit(&at, 0);
        for (path, thing) in
            [("goal", Link(b"other")), ("link", File(TWO)), ("file", Link(b"other")), ("new", Link(b"other"))]
        {
            set(&at, path, thing);
        }
        let git = native();
        let place = location(&at);
        let refused = |kind: DiffKind, path: &str, pick: LinePick| {
            let before = index_bytes(&at);
            let said = format!("{:#}", git.apply_lines(&place, &request(&at, kind, path), &pick).unwrap_err());
            assert!(said.contains("is a symbolic link: it is staged whole"), "{kind:?} {path}: {said}");
            assert_eq!(index_bytes(&at), before, "{kind:?} {path}");
        };
        let line = |text: &str| vec![PickedLine { number: 1, text: text.into() }];
        let rows = [("goal", "goal", "other"), ("link", "goal", "one"), ("file", "one", "other")];
        for (path, removed, added) in rows {
            refused(DiffKind::Worktree, path, LinePick { removed: line(removed), added: line(added) });
            refused(DiffKind::Worktree, path, LinePick { removed: line(removed), added: Vec::new() });
        }
        refused(DiffKind::Untracked, "new", LinePick { removed: Vec::new(), added: line("other") });
        git_ok(&at, &["config", "core.symlinks", "false"]);
        set(&at, "nolinks", File(b"other\n"));
        refused(DiffKind::Worktree, "nolinks", LinePick { removed: line("goal"), added: line("other") });
        git_ok(&at, &["config", "core.symlinks", "true"]);
        git_ok(&at, &["add", "-A"]);
        for (path, removed, added) in rows {
            refused(DiffKind::Index, path, LinePick { removed: line(removed), added: line(added) });
        }
    }

    /// A link that is there although `core.symlinks` says that there are none: Git takes it for one.
    #[test]
    fn a_link_that_is_there_is_one_whatever_the_setting_says() {
        let mut compared = Compared::default();
        let sb = Sandbox::new("links_unexpected");
        let at = sb.path("repo");
        repository(&at, "sha1");
        let rows = [
            ("goal", Link(b"goal"), Link(b"other")),
            ("file", File(TWO), Link(b"other")),
            ("program", Link(b"goal"), Program(b"other\n")),
        ];
        rows.iter().for_each(|(path, before, _)| set(&at, path, *before));
        git_ok(&at, &["add", "-A"]);
        commit(&at, 0);
        git_ok(&at, &["config", "core.symlinks", "false"]);
        rows.iter().for_each(|(path, _, after)| set(&at, path, *after));
        for mode in ["true", "false"] {
            git_ok(&at, &["config", "core.filemode", mode]);
            for (path, ..) in &rows {
                compared.beside_git(mode, &request(&at, DiffKind::Worktree, path));
            }
        }
        compared.end(18);
    }
}

/// `core.symlinks=false`, as on most Windows computers: a link is a plain file there, and another text in it is another
/// goal. No link is made here, so this runs everywhere.
#[test]
fn a_link_that_is_a_plain_file_is_compared_as_git_does() {
    const GOALS: [(&str, &str); 9] = [
        ("same", "goal"),
        ("other", "other"),
        ("with an end", "other\n"),
        ("only an end more", "goal\n"),
        ("two lines", "other\r\nlines\r\n"),
        ("emptied", ""),
        ("folder/below", "other"),
        ("binary", "a\0b"),
        ("ruled.nodiff", "other"),
    ];
    let mut compared = Compared::default();
    let sb = Sandbox::new("links_off");
    for (rules, autocrlf) in [("", "false"), ("", "true"), ("* text eol=crlf\n*.nodiff -diff\n", "false")] {
        let what = format!("{rules:?}, autocrlf {autocrlf}");
        let at = sb.path(&format!("{}{autocrlf}", rules.len()));
        repository(&at, "sha1");
        for (key, value) in [("core.symlinks", "false"), ("core.autocrlf", autocrlf), ("core.safecrlf", "false")] {
            git_ok(&at, &["config", key, value]);
        }
        write(&at, ".gitattributes", rules);
        git_ok(&at, &["add", "-A"]);
        for path in GOALS.map(|(path, _)| path).into_iter().chain(["gone"]) {
            put(&at, "120000", path, "goal");
        }
        put(&at, "100644", "file", "one\ntwo\n");
        commit(&at, 0);
        for (path, text) in GOALS {
            write(&at, path, text);
        }
        write(&at, "file", "one\nother\n");
        write(&at, "new", "goal");
        for path in GOALS.map(|(path, _)| path).into_iter().chain(["gone", "file"]) {
            compared.beside_git(&what, &request(&at, DiffKind::Worktree, path));
        }
        compared.beside_git(&what, &request(&at, DiffKind::Untracked, "new"));
        // (without the setting it is a file in the place of a link)
        git_ok(&at, &["config", "core.symlinks", "true"]);
        for (path, _) in GOALS {
            compared.beside_git(&format!("{what}, links"), &request(&at, DiffKind::Worktree, path));
        }
        // the mode of a file in conflict comes from the index, too: from the first of its entries
        git_ok(&at, &["config", "core.symlinks", "false"]);
        let id = |spec: &str| git_ok(&at, &["rev-parse", spec]).trim().to_string();
        let (link, file) = (id("HEAD:same"), id("HEAD:file"));
        for (modes, path) in [(["120000"; 3], "same"), (["100644"; 3], "file")] {
            let blob = if path == "same" { &link } else { &file };
            let lines = [1, 2, 3].map(|stage| format!("{} {blob} {stage}\t{path}\n", modes[stage - 1])).concat();
            git_ok(&at, &["update-index", "--force-remove", path]);
            common::run_input(&at, &lines, &["update-index", "--index-info"]);
            for text in ["goal", "other", "one\ntwo\n"] {
                write(&at, path, text);
                compared.beside_git(&what, &request(&at, DiffKind::Conflict, path));
            }
        }
    }
    compared.end(150);
}

/// The kinds of a path in the index and in commits, each in the place of each other: a file, a program, a link and a
/// submodule. And a link that has the text of a file that is gone: Git does not take one for the other's new name.
#[test]
fn a_path_that_becomes_something_else_is_compared_as_git_does() {
    let mut compared = Compared::default();
    let sb = Sandbox::new("links_kinds");
    let at = sb.path("repo");
    repository(&at, "sha1");
    let submodule = "1".repeat(40);
    let kinds = [("100644", "one\ntwo\n"), ("100755", "one\n"), ("120000", "goal"), ("160000", submodule.as_str())];
    let pairs: Vec<_> =
        (0..4).flat_map(|from| (0..4).map(move |to| (from, to))).filter(|(from, to)| from != to).collect();
    let make = |after: bool| {
        for (from, to) in &pairs {
            let (mode, content) = kinds[if after { *to } else { *from }];
            put(&at, mode, &format!("{from} to {to}"), content);
        }
    };
    make(false);
    put(&at, "100644", "a file", "the text\n");
    put(&at, "120000", "b link", "another text\n");
    let first = commit(&at, 0);
    make(true);
    put(&at, "0", "a file", "");
    put(&at, "0", "b link", "");
    put(&at, "120000", "a new link", "the text\n");
    put(&at, "100644", "b new file", "another text\n");
    let mut paths: Vec<(String, Option<&str>)> =
        pairs.iter().map(|(from, to)| (format!("{from} to {to}"), None)).collect();
    paths.push(("a new link".into(), Some("a file")));
    paths.push(("b new file".into(), Some("b link")));
    let asked = |kind, (path, old): &(String, Option<&str>)| DiffRequest {
        old_path: old.map(str::to_string),
        ..request(&at, kind, path)
    };
    paths.iter().for_each(|path| compared.beside_git("staged", &asked(DiffKind::Index, path)));
    let second = commit(&at, 10);
    for path in &paths {
        for parent in [None, Some(first.clone())] {
            // (without a parent `git diff-tree` finds the same)
            let commit = Some(second.clone());
            compared.beside_git("committed", &DiffRequest { commit, parent, ..asked(DiffKind::Commit, path) });
        }
    }
    // The patches that are saved, applied one after the other to the first commit, give the second.
    git_ok(&at, &["read-tree", &first]);
    for path in &paths {
        let (commit, parent) = (Some(second.clone()), Some(first.clone()));
        let (file, mut saved) = (sb.path("saved.patch"), Vec::new());
        let asked = DiffRequest { commit, parent, ..asked(DiffKind::Commit, path) };
        native().export_patch(&location(&at), &asked, &mut saved, None).unwrap();
        std::fs::write(&file, saved).unwrap();
        git_ok(&at, &["apply", "--cached", &file.to_string_lossy()]);
    }
    assert_eq!(git_ok(&at, &["diff", "--cached", "--raw", &second]), "");
    compared.end(120);
}

/// Windows writes a goal with `\` where Git has `/`. Needs the right to make links.
#[cfg(windows)]
#[test]
fn the_goal_of_a_link_on_windows_is_compared_as_git_does() {
    use std::os::windows::fs::{symlink_dir, symlink_file};
    let mut compared = Compared::default();
    let sb = Sandbox::new("links_windows");
    let at = sb.path("repo");
    repository(&at, "sha1");
    git_ok(&at, &["config", "core.symlinks", "true"]);
    write(&at, "folder/file", "one\n");
    let full = at.join("folder").join("file");
    if symlink_file("folder\\file", at.join("made here")).is_err() {
        common::not_run("this account may not make links");
        return;
    }
    symlink_file("folder/file", at.join("with a slash")).unwrap();
    symlink_file(&full, at.join("full")).unwrap();
    symlink_file("not\\there", at.join("nowhere")).unwrap();
    symlink_dir("folder", at.join("to a folder")).unwrap();
    for path in ["made here", "with a slash", "full", "nowhere"] {
        let staged = |asked: &DiffRequest, shown| {
            git_ok(&at, &["add", "--", path]);
            let staged = oracle::diff(&DiffRequest { kind: DiffKind::Index, ..asked.clone() }, shown).unwrap();
            git_ok(&at, &["rm", "-q", "--cached", "--", path]);
            println!("EVIDENCE|{path}: {:?}", String::from_utf8_lossy(&staged).lines().last());
            staged
        };
        compared.with("new", &request(&at, DiffKind::Untracked, path), &staged);
    }
    git_ok(&at, &["add", "-A"]);
    commit(&at, 0);
    // as Git makes them, and made anew by hand
    for path in ["made here", "with a slash", "full", "nowhere", "to a folder"] {
        std::fs::remove_file(at.join(path)).or_else(|_| std::fs::remove_dir(at.join(path))).unwrap();
    }
    git_ok(&at, &["checkout", "-q", "--", "."]);
    for path in ["made here", "full", "to a folder"] {
        compared.beside_git("as Git makes it", &request(&at, DiffKind::Worktree, path));
    }
    std::fs::remove_file(at.join("made here")).unwrap();
    symlink_file("folder\\other", at.join("made here")).unwrap();
    std::fs::remove_file(at.join("with a slash")).unwrap();
    write(&at, "with a slash", "one\n");
    for path in ["made here", "with a slash"] {
        compared.beside_git("changed", &request(&at, DiffKind::Worktree, path));
    }
    compared.end(18);
}
