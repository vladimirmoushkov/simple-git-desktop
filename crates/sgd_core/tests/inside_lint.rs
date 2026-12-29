//! What stands at a path of the checkout, `src/inside.rs` says: it reads a link as text and goes on only where that stays in the
//! checkout. `metadata`, `is_file`, `is_dir`, `exists` and `canonicalize` follow every link instead. This test reads the sources
//! of the engine and of the app and counts these questions in every function. A new one fails until somebody has judged it and
//! entered it below; a question about a path of the checkout goes to `inside::stands_at` or `symlink_metadata`.
//!
//! No entry is needed for an open file, for the entry of a listing, for an answer of a look that is already made, and where the
//! line itself names the Git folder (`GIT_FOLDER`). The test does not see a file that is opened or listed by its path.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// File below `crates`, function (`*`: the whole file), number of questions in it, reason.
type Place = (&'static str, &'static str, usize, &'static str);

const GIT: &str = "in the Git folder, or the lists and packs of it";
const PERSON: &str = "a place that the person, their settings or the system names, not the checkout";
const OWN: &str = "a file or a folder of the app's own";
const TOP: &str = "the checkout or the repository itself, as the person opened it";
const OTHERS: &str = "a checkout or a submodule's repository, by the name that the Git folder has for it";
const LOOKED: &str = "a plain file or a plain folder by a look just before that follows nothing";
const JUNCTION: &str = "asked only for a junction, which is walked through";
const MODULES: &str = "`.gitmodules`: no writer makes it as a link";
const FOLLOWED: &str = "in what the `.git` of a folder leads to, which Git follows too";
const ADDRESS: &str = "the folder of an address whose transport was allowed";
const BOUNDARY: &str = "says whether a folder is the one it was, before something in it is removed";
const COMMAND: &str = "the route with a Git program only, which the built-in engine does not take";

const PLACES: &[Place] = &[
    ("sgd_core/src/blame/checkout.rs", "index", 1, GIT),
    ("sgd_core/src/blame/checkout.rs", "read", 1, LOOKED),
    ("sgd_core/src/blame/settings.rs", "path_of", 1, PERSON),
    ("sgd_core/src/config_context.rs", "*", 0, PERSON),
    ("sgd_core/src/conflicts.rs", "take_conflict_side_with_progress", 2, COMMAND),
    ("sgd_core/src/file_history.rs", "file_history_once", 1, GIT),
    ("sgd_core/src/index.rs", "read_index_unless", 2, GIT),
    ("sgd_core/src/inside.rs", "walk", 1, TOP),
    ("sgd_core/src/inventory.rs", "read_worktrees", 1, GIT),
    ("sgd_core/src/inventory.rs", "linked_worktree", 2, OTHERS),
    ("sgd_core/src/inventory.rs", "real_path", 1, OTHERS),
    ("sgd_core/src/kept_commits.rs", "*", 0, GIT),
    ("sgd_core/src/layout.rs", "locate", 1, TOP),
    ("sgd_core/src/locations.rs", "cache_key", 1, PERSON),
    ("sgd_core/src/native.rs", "standard_attribute_locations", 1, PERSON),
    ("sgd_core/src/native.rs", "command_attribute_files", 1, PERSON),
    ("sgd_core/src/native.rs", "object_folders", 1, GIT),
    ("sgd_core/src/native.rs", "same_path", 2, TOP),
    ("sgd_core/src/native.rs", "read_status_from", 3, GIT),
    ("sgd_core/src/native.rs", "hashes_by", 1, LOOKED),
    ("sgd_core/src/native.rs", "hash_of", 1, LOOKED),
    ("sgd_core/src/native.rs", "is_small_and_loose", 1, GIT),
    ("sgd_core/src/native.rs", "count_changes_inside", 1, GIT),
    ("sgd_core/src/native.rs", "unread_status", 1, MODULES),
    ("sgd_core/src/native_attributes.rs", "read_plain", 1, PERSON),
    ("sgd_core/src/native_ignore.rs", "end_of_a_folder_link", 1, JUNCTION),
    ("sgd_core/src/native_ignore.rs", "read_file", 1, PERSON),
    ("sgd_core/src/native_ignore.rs", "of", 1, GIT),
    ("sgd_core/src/native_ignore.rs", "stale", 1, "the entry of a listing, which is not followed"),
    ("sgd_core/src/native_lfs.rs", "compare", 1, LOOKED),
    ("sgd_core/src/native_lfs.rs", "digest", 2, LOOKED),
    ("sgd_core/src/native_open.rs", "*", 0, TOP),
    ("sgd_core/src/native_patch.rs", "prepare", 1, GIT),
    ("sgd_core/src/native_stash_push.rs", "folders_not_ignored", 1, LOOKED),
    ("sgd_core/src/native_worktree_remove.rs", "*", 0, OTHERS),
    ("sgd_core/src/native_worktrees.rs", "*", 0, OTHERS),
    ("sgd_core/src/network.rs", "*", 0, PERSON),
    ("sgd_core/src/network_clone_files.rs", "refresh_stat", 1, LOOKED),
    ("sgd_core/src/network_conn.rs", "*", 0, PERSON),
    ("sgd_core/src/network_current.rs", "asked", 2, GIT),
    ("sgd_core/src/network_native.rs", "is_anonymous_remote", 1, ADDRESS),
    ("sgd_core/src/network_native.rs", "native_clone_once", 1, PERSON),
    ("sgd_core/src/network_policy.rs", "repository_folder", 2, ADDRESS),
    ("sgd_core/src/network_policy.rs", "check_folder_is_there", 2, ADDRESS),
    ("sgd_core/src/network_policy/authorities.rs", "*", 0, PERSON),
    ("sgd_core/src/network_refs.rs", "*", 0, GIT),
    ("sgd_core/src/network_sign_in_scope.rs", "superprojects", 1, TOP),
    ("sgd_core/src/network_ssh.rs", "*", 0, PERSON),
    ("sgd_core/src/network_stage.rs", "*", 0, GIT),
    ("sgd_core/src/operations.rs", "lock_residue", 1, GIT),
    ("sgd_core/src/other_repository.rs", "format_of_source", 1, ADDRESS),
    ("sgd_core/src/other_repository.rs", "can_be_entered", 1, FOLLOWED),
    ("sgd_core/src/pack_commits.rs", "*", 0, GIT),
    ("sgd_core/src/patchformat.rs", "*", 0, GIT),
    ("sgd_core/src/plain_file.rs", "open_with_length", 1, "says what the file is that was opened by the same name"),
    ("sgd_core/src/plain_file.rs", "name_of_open", 1, "the system's own name of an open file"),
    ("sgd_core/src/process.rs", "*", 0, PERSON),
    ("sgd_core/src/program_lookup.rs", "*", 0, PERSON),
    ("sgd_core/src/repository.rs", "*", 0, OTHERS),
    ("sgd_core/src/revisions.rs", "undo_index_and_ref", 1, COMMAND),
    ("sgd_core/src/speed_up.rs", "*", 0, COMMAND),
    ("sgd_core/src/ssh_askpass/proof.rs", "*", 0, OWN),
    (
        "sgd_core/src/stamp.rs",
        "file_stamp_of",
        1,
        "a file of the Git folder, or one that `file_state` found inside the checkout",
    ),
    ("sgd_core/src/stamp.rs", "index_state", 1, GIT),
    ("sgd_core/src/stamp.rs", "read_stamp", 2, OTHERS),
    ("sgd_core/src/stamp.rs", "add_tree", 1, GIT),
    ("sgd_core/src/stamp.rs", "collect_files", 1, GIT),
    ("sgd_core/src/stamp.rs", "includes", 1, "a settings file, which is read behind a link as Git does"),
    ("sgd_core/src/stash.rs", "*", 0, GIT),
    ("sgd_core/src/state.rs", "*", 0, TOP),
    ("sgd_core/src/submodule_clone.rs", "*", 0, OTHERS),
    ("sgd_core/src/submodule_details.rs", "read_submodule_declarations", 1, MODULES),
    ("sgd_core/src/submodule_details.rs", "find_superproject", 5, TOP),
    ("sgd_core/src/submodule_details.rs", "read_head", 1, GIT),
    ("sgd_core/src/submodule_native.rs", "works_in", 1, OTHERS),
    ("sgd_core/src/submodule_remove.rs", "*", 0, OTHERS),
    ("sgd_core/src/submodules.rs", "declared_gitlinks", 1, MODULES),
    ("sgd_core/src/submodules.rs", "submodule_git_directory", 3, OTHERS),
    ("sgd_core/src/submodules.rs", "sets_submodule_ignore", 1, MODULES),
    ("sgd_core/src/sync_commits.rs", "*", 0, GIT),
    ("sgd_core/src/transport.rs", "*", 0, PERSON),
    ("sgd_core/src/worktree_place.rs", "*", 0, OTHERS),
    ("sgd_core/src/write_guard.rs", "*", 0, GIT),
    ("sgd_core/src/lfs/ahead.rs", "*", 0, GIT),
    ("sgd_core/src/lfs/entering.rs", "is_there", 1, GIT),
    ("sgd_core/src/lfs/folder.rs", "bring", 1, ADDRESS),
    ("sgd_core/src/lfs/hook.rs", "*", 0, GIT),
    ("sgd_core/src/lfs/only_here.rs", "*", 0, GIT),
    ("sgd_core/src/lfs/part.rs", "*", 0, GIT),
    ("sgd_core/src/lfs/rules_ahead.rs", "file_names_lfs", 1, PERSON),
    ("sgd_core/src/lfs/space.rs", "*", 0, GIT),
    ("sgd_core/src/lfs/store.rs", "*", 0, GIT),
    ("sgd_core/src/native_write/abort.rs", "put_back", 1, GIT),
    ("sgd_core/src/native_write/branches.rs", "*", 0, GIT),
    ("sgd_core/src/native_write/commit.rs", "*", 0, GIT),
    ("sgd_core/src/native_write/config.rs", "*", 0, PERSON),
    ("sgd_core/src/native_write/config_text.rs", "*", 0, "a settings file, which a write follows as Git does"),
    ("sgd_core/src/native_write/guards.rs", "*", 0, OTHERS),
    ("sgd_core/src/native_write/half_made.rs", "*", 0, OTHERS),
    (
        "sgd_core/src/native_write/hooks.rs",
        "*",
        0,
        "a program that a setting of the person names, which the system follows too",
    ),
    ("sgd_core/src/native_write/index_txn.rs", "*", 0, GIT),
    ("sgd_core/src/native_write/init.rs", "*", 0, PERSON),
    ("sgd_core/src/native_write/leading_link.rs", "is_folder", 1, JUNCTION),
    ("sgd_core/src/native_write/lfs_conflict.rs", "cleaned", 1, LOOKED),
    ("sgd_core/src/native_write/lfs_conflict.rs", "taken_over", 1, LOOKED),
    ("sgd_core/src/native_write/lock_file.rs", "*", 0, GIT),
    ("sgd_core/src/native_write/lock_owner.rs", "*", 0, GIT),
    ("sgd_core/src/native_write/mod.rs", "real_folder", 1, TOP),
    ("sgd_core/src/native_write/path_removal.rs", "*", 0, BOUNDARY),
    ("sgd_core/src/native_write/sharing.rs", "*", 0, GIT),
    ("sgd_core/src/native_write/template.rs", "*", 0, PERSON),
    ("sgd_core/src/ref_store", "*", 0, GIT),
    ("sgd_workspace/src/dialogs/form.rs", "browse_start", 1, PERSON),
    ("sgd_workspace/src/header", "*", 0, PERSON),
    ("sgd_workspace/src/platform/system_probe.rs", "*", 0, PERSON),
    ("sgd_workspace/src/selectors/repository_selector_items.rs", "check", 2, TOP),
    ("sgd_workspace/src/settings", "*", 0, TOP),
    ("sgd_workspace/src/workflow/draft_store.rs", "*", 0, OWN),
    (
        "sgd_workspace/src/workflow/history_actions.rs",
        "folder_of_a_click",
        1,
        "a click on Open, which is the person's own request",
    ),
    ("sgd_workspace/src/workflow/history_actions.rs", "move_into_place", 1, PERSON),
    ("sgd_workspace/src/workflow/startup_read.rs", "first_remembered", 1, TOP),
    ("sgd_workspace/src/workflow/submodules_workflow.rs", "read_declarations", 1, MODULES),
    ("sgd_app/src/platform", "*", 0, PERSON),
    ("sgd_app/src/views/minigit.rs", "*", 0, "a small Git of the app's own, for commands that a person types"),
];

const CRATES: [&str; 3] = ["sgd_core", "sgd_workspace", "sgd_app"];

/// A call that follows links, and whether it is one of a value (`path.exists()`), whose name may say that nothing is asked.
const QUESTIONS: &[(&str, bool)] = &[
    ("fs::metadata(", false),
    ("fs::canonicalize(", false),
    ("fs::exists(", false),
    ("Path::exists)", false),
    ("Path::is_dir)", false),
    ("Path::is_file)", false),
    (".is_file()", true),
    (".is_dir()", true),
    (".exists()", true),
    (".try_exists()", true),
    (".canonicalize()", true),
    (".metadata()", true),
];

/// What an answer is called that `is_file` and `is_dir` are asked of.
const ANSWERS: &[&str] =
    &["meta", "metadata", "kind", "file_type()", "file_type()?", "found", "there", "what", "m", "now"];

/// What an open file or the entry of a listing is called: `metadata` is asked of it and not of a path.
const OPEN: &[&str] = &["file", "handle", "entry", "held", "self", "r", "ManuallyDrop::new(file)"];

/// Words for the Git folder and what is in it.
const GIT_FOLDER: &[&str] =
    &["git_dir", "gitdir", "git_directory", "common", "repo.path()", "repository.path()", "admin", "objects"];

fn ends_with_a_name(code: &str, names: &[&str]) -> bool {
    let code = code.trim_end();
    names.iter().any(|name| {
        code.strip_suffix(name).is_some_and(|before| {
            !name.starts_with(|first: char| first.is_alphanumeric())
                || !before.ends_with(|last: char| last.is_alphanumeric() || last == '_')
        })
    })
}

/// How many questions `line` asks. `before` is the line above it, for a call that stands on a line of its own.
fn questions(line: &str, before: &str) -> usize {
    let code = line.split("//").next().unwrap_or("");
    if GIT_FOLDER.iter().any(|word| code.contains(word)) {
        return 0;
    }
    let asks = |at: usize, question: &str, of_a_value: bool| {
        if !of_a_value {
            return !code[..at].ends_with("symlink_");
        }
        let value = if code[..at].trim().is_empty() { before.split("//").next().unwrap_or("") } else { &code[..at] };
        match question {
            ".is_file()" | ".is_dir()" => !ends_with_a_name(value, ANSWERS),
            ".metadata()" => !ends_with_a_name(value, OPEN),
            _ => true,
        }
    };
    let count = |&(question, of_a_value): &(&str, bool)| {
        code.match_indices(question).filter(|(at, _)| asks(*at, question, of_a_value)).count()
    };
    QUESTIONS.iter().map(count).sum()
}

/// The name of the function whose first line this is.
fn function(line: &str) -> Option<&str> {
    let code = line.split("//").next()?;
    let (before, name) = code.split_once("fn ")?;
    let is_name = |sign: char| sign.is_alphanumeric() || sign == '_';
    let end = name.find(|sign| !is_name(sign)).unwrap_or(name.len());
    (end > 0 && !before.ends_with(is_name) && !before.contains('"')).then(|| &name[..end])
}

/// The questions of a source, by function. Its tests, which end it, are left out.
fn questions_of(text: &str) -> BTreeMap<String, Vec<usize>> {
    let mut found: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let (mut name, mut before) = ("-", "");
    let lines: Vec<&str> = text.lines().collect();
    for (at, line) in lines.iter().enumerate() {
        let is_for_tests = line.starts_with("#[cfg(test)]") || line.starts_with("#[cfg(all(test");
        if is_for_tests
            && lines[at + 1..]
                .iter()
                .find(|next| !next.starts_with("#["))
                .is_some_and(|next| next.contains("mod ") && next.ends_with('{'))
        {
            break;
        }
        name = function(line).unwrap_or(name);
        for _ in 0..questions(line, before) {
            found.entry(name.to_string()).or_default().push(at + 1);
        }
        before = line;
    }
    found
}

fn rust_files(folder: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let is_a_test = path.file_name().is_some_and(|name| name.to_string_lossy().contains("test"));
        if path.is_dir() {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") && !is_a_test {
            files.push(path);
        }
    }
}

#[test]
fn a_path_of_the_checkout_is_asked_in_one_place() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    CRATES.iter().for_each(|name| rust_files(&crates.join(name).join("src"), &mut files));
    files.sort();
    assert!(files.len() > 300, "the sources were not found in {}", crates.display());
    let mut wrong = Vec::new();
    let mut met = vec![false; PLACES.len()];
    for file in &files {
        let name = file.strip_prefix(crates).unwrap().to_string_lossy().replace('\\', "/");
        for (function, lines) in questions_of(&std::fs::read_to_string(file).unwrap()) {
            let is_whole =
                |place: &str| name == place || name.strip_prefix(place).is_some_and(|rest| rest.starts_with('/'));
            let entry = PLACES.iter().position(|&(place, of, count, _)| match of {
                "*" => is_whole(place),
                _ => place == name && of == function && count == lines.len(),
            });
            match entry {
                Some(entry) => met[entry] = true,
                None => wrong.push(format!("{name}, {function}: lines {lines:?}")),
            }
        }
    }
    let left = PLACES.iter().zip(&met).filter(|(_, met)| !**met);
    let left: Vec<String> = left.map(|((file, of, count, _), _)| format!("{file}, {of}: {count}")).collect();
    assert!(
        wrong.is_empty() && left.is_empty(),
        "These follow a link; ask `inside::stands_at`, or judge them and enter them in PLACES:\n{}\n\nEntered, and not \
         there (or not so often):\n{}",
        wrong.join("\n"),
        left.join("\n")
    );
}

#[test]
fn what_follows_a_link_is_told_from_what_does_not() {
    for (line, count) in [
        ("if workdir.join(path).is_dir() {", 1),
        ("let size = std::fs::metadata(file)?.len();", 1),
        ("if path.exists() && !path.is_file() {", 2),
        ("let there = file.canonicalize();", 1),
        ("folder.parent().is_some_and(Path::is_dir)", 1),
        ("let meta = path.metadata()?;", 1),
        ("let meta = std::fs::symlink_metadata(path)?;", 0),
        ("if meta.is_dir() || entry.file_type()?.is_file() {", 0),
        ("let length = file.metadata()?.len();", 0),
        ("if my_file.metadata().is_ok() {", 1),
        ("if git_dir.join(name).exists() {", 0),
        ("// path.exists()", 0),
    ] {
        assert_eq!(questions(line, ""), count, "{line}");
    }
    assert_eq!(questions("    .is_dir()", "    let there = path"), 1);
    assert_eq!(questions("    .is_dir()", "    let there = entry.file_type()?"), 0);
    let text = "fn one() {\n    a.exists();\n}\n\n#[cfg(test)]\nmod tests {\n    fn two() { b.exists(); }\n}\n";
    assert_eq!(questions_of(text), BTreeMap::from([("one".to_string(), vec![2])]));
}
