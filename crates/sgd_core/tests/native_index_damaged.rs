//! An index that is damaged: the status and the writes refuse it, change nothing and say what helps, and that does help.

mod common;

use common::{Sandbox, run};
use std::path::Path;

/// The exit code of Git and all it said.
fn git(repo: &Path, arguments: &[&str]) -> (Option<i32>, String) {
    let done = common::command().current_dir(repo).args(arguments).output().unwrap();
    let said = [done.stdout, done.stderr].concat();
    (done.status.code(), String::from_utf8_lossy(&said).into_owned())
}

#[test]
fn a_damaged_index_is_refused_with_what_helps() {
    let sandbox = Sandbox::new("index_damaged");
    for (format, sum) in [("sha1", 20), ("sha256", 32)] {
        type Damage = Box<dyn Fn(&mut Vec<u8>)>;
        let at = |place: usize| -> Damage { Box::new(move |bytes| bytes[place] ^= 1) };
        let cut = |keep: usize| -> Damage { Box::new(move |bytes| bytes.truncate(keep)) };
        // (what is damaged, how, whether what is staged can be kept, whether it is right afterwards)
        let damages: [(&str, Damage, bool, bool); 8] = [
            ("checksum", Box::new(|bytes| *bytes.last_mut().unwrap() ^= 1), true, true),
            ("time of an entry", at(12 + 3), true, true),
            ("id of an entry", at(12 + 40 + 3), true, false),
            ("number of entries", at(8 + 3), false, false),
            ("signature", at(0), false, false),
            ("empty", cut(0), false, false),
            ("cut in the header", cut(10), false, false),
            ("cut in an entry", cut(12 + 40 + sum), false, false),
        ];
        for (what, damage, kept, whole) in damages {
            let what = format!("{format}, {what}");
            let repo = sandbox.path(&[&what.replace([',', ' '], "-")]);
            std::fs::create_dir_all(&repo).unwrap();
            run(&repo, &["init", "-q", "-b", "main", &format!("--object-format={format}")]);
            for name in ["a", "b", "c"] {
                sandbox.write(&repo, name, name);
            }
            run(&repo, &["add", "-A"]);
            run(&repo, &["commit", "-qm", "first"]);
            sandbox.write(&repo, "b", "staged");
            run(&repo, &["add", "b"]);
            let engine = common::native([]);
            let location = engine.open(&repo).unwrap();
            sandbox.write(&repo, "c", "to stage");
            let staged = run(&repo, &["ls-files", "--stage"]);
            let changes: Vec<_> =
                engine.status(&location).unwrap().changes.into_iter().filter(|change| change.path == "c").collect();
            assert_eq!(changes.len(), 1, "the fixture");
            let index = repo.join(".git/index");
            let mut bytes = std::fs::read(&index).unwrap();
            damage(&mut bytes);
            std::fs::write(&index, &bytes).unwrap();

            // (another program object: this one has read the index before)
            let status = common::native([]).status(&location).expect_err(&what).to_string();
            let stage = engine.stage(&location, &changes).expect_err(&what).to_string();
            assert!(stage.contains("nothing was changed"), "{what}: {stage}");
            assert_eq!(std::fs::read(&index).unwrap(), bytes, "{what}: the index is as it was");
            assert!(!repo.join(".git/index.lock").exists(), "{what}");

            let (code, said) = git(&repo, &["--no-optional-locks", "status", "--porcelain"]);
            // (cut in an entry, Git takes the rest of the file for entries: it lists `a` as renamed to `./`)
            let nonsense = said.contains("a -> ./");
            assert_eq!(code == Some(0) && !nonsense, kept, "{what}, Git: {code:?} {said}");
            for refusal in [&status, &stage] {
                assert_eq!(refusal.contains("`git update-index --force-write-index`"), kept, "{what}: {refusal}");
                assert_eq!(refusal.contains("`git diff --cached`"), kept, "{what}: {refusal}");
                assert_eq!(refusal.contains("run `git reset`"), !kept, "{what}: {refusal}");
            }
            // what the refusal says is done
            if kept {
                run(&repo, &["update-index", "--force-write-index"]);
                assert_eq!(run(&repo, &["ls-files", "--stage"]) == staged, whole, "{what}");
            } else {
                std::fs::remove_file(&index).unwrap();
                git(&repo, &["reset"]);
            }
            for (name, text) in [("a", "a"), ("b", "staged"), ("c", "to stage")] {
                assert_eq!(std::fs::read_to_string(repo.join(name)).unwrap(), text, "{what}");
            }
            engine.stage(&location, &changes).unwrap_or_else(|error| panic!("{what}: {error}"));
            run(&repo, &["diff", "--exit-code", "--", "c"]);
        }
    }
}
