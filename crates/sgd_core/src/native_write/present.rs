//! Which files outside a sparse checkout are there after all. Git's answers are in
//! artifacts/nogit/design/sparse-present-behaviour.md: something under the exact name is enough, a link or a folder too.
//!
//! Two answers are not Git's, on purpose. A link in the place of a folder is not followed, since Git then takes what is
//! behind it for deleted. And a folder that cannot be looked into ends a write, since what is in it would be passed over; a
//! read goes on, as Git does.

use super::leading_link;
use anyhow::Result;
use std::io::ErrorKind;
use std::path::Path;

/// Called with a name that cannot be looked at, and why. Ok: it counts as not there.
type Unknown<'a> = &'a dyn Fn(&[u8], std::io::Error) -> Result<()>;

/// Asked for one entry after another that the index leaves out. Those of one folder follow each other in an index, so all
/// that is below a missing folder is answered by the one look at that folder. (In another order the answers are the same,
/// with more looks.)
pub(super) struct Walk<'a> {
    top: &'a Path,
    unknown: Unknown<'a>,
    /// The folder last found missing, or with something else in its place; with its slash. Empty: none.
    missing: Vec<u8>,
    /// What is in the place of `missing` is a link.
    is_link: bool,
    /// The folder last found there, with its slash. Empty: `top`.
    known: Vec<u8>,
    /// The path last looked at, and its answer: an unmerged one has several entries.
    last: (Vec<u8>, bool),
    #[cfg(test)]
    looks: usize,
}

impl<'a> Walk<'a> {
    pub(super) fn new(top: &'a Path, unknown: Unknown<'a>) -> Walk<'a> {
        Walk {
            top,
            unknown,
            missing: Vec::new(),
            is_link: false,
            known: Vec::new(),
            last: Default::default(),
            #[cfg(test)]
            looks: 0,
        }
    }

    /// The link that stands in the place of a folder above the entry `path`.
    pub(super) fn link_above(&mut self, path: &[u8]) -> Result<Option<&[u8]>> {
        let is_below_a_link = !self.has_folders(path)? && self.is_link;
        Ok(is_below_a_link.then(|| &self.missing[..self.missing.len() - 1]))
    }

    /// Whether every folder above the entry `path` is there. If not, `missing` is the first one that is not.
    fn has_folders(&mut self, path: &[u8]) -> Result<bool> {
        if !self.missing.is_empty() && path.starts_with(&self.missing) {
            return Ok(false);
        }
        while !path.starts_with(&self.known) {
            let above = &self.known[..self.known.len() - 1];
            let end = above.iter().rposition(|byte| *byte == b'/').map_or(0, |slash| slash + 1);
            self.known.truncate(end);
        }
        while let Some(slash) = path[self.known.len()..].iter().position(|byte| *byte == b'/') {
            let end = self.known.len() + slash;
            // (a folder without a name is on no disk)
            let found = if slash > 0 { self.look(&path[..end])? } else { Found::Nothing };
            let is_folder = matches!(found, Found::Folder);
            let folder = if is_folder { &mut self.known } else { &mut self.missing };
            folder.clear();
            folder.extend_from_slice(&path[..=end]);
            if !is_folder {
                self.is_link = matches!(found, Found::Link);
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether something is there for the entry `path`.
    pub(super) fn is_there(&mut self, path: &[u8]) -> Result<bool> {
        if !self.has_folders(path)? {
            return Ok(false);
        }
        // (a name that ends in a slash is a whole folder of a sparse index, and no file)
        if path.len() == self.known.len() {
            return Ok(false);
        }
        if self.last.0 != path {
            let there = !matches!(self.look(path)?, Found::Nothing);
            self.last.0.clear();
            self.last.0.extend_from_slice(path);
            self.last.1 = there;
        }
        Ok(self.last.1)
    }

    fn look(&mut self, name: &[u8]) -> Result<Found> {
        #[cfg(test)]
        {
            self.looks += 1;
        }
        look(self.top, name, self.unknown)
    }
}

enum Found {
    Nothing,
    /// A junction of Windows too, which Git goes into, but no link.
    Folder,
    Link,
    Other,
}

/// What is on the disk under `name`.
fn look(top: &Path, name: &[u8], unknown: Unknown) -> Result<Found> {
    let Some(relative) = crate::paths::from_bytes(name) else { return Ok(Found::Nothing) };
    let full = top.join(relative);
    match std::fs::symlink_metadata(&full) {
        Ok(thing) if leading_link::is_folder(&full, &thing) => Ok(Found::Folder),
        Ok(thing) => Ok(if thing.file_type().is_symlink() { Found::Link } else { Found::Other }),
        // (and a name that this system cannot give to a file is not there either)
        Err(error) if crate::not_there::is_absent(&error) || error.kind() == ErrorKind::InvalidFilename => {
            Ok(Found::Nothing)
        }
        Err(error) => unknown(name, error).map(|()| Found::Nothing),
    }
}

#[cfg(test)]
mod tests {
    use super::super::sparse::{clear_present, present_in};
    use crate::index_tests::common;
    use std::path::{Path, PathBuf};

    const FAR: &str = "far/g.txt";
    const FILE: &str = "out/c.txt";
    const DEEP: &str = "out/deep/e.txt";
    const SUB: &str = "out/sub";

    fn git(folder: &Path, args: &[&str]) -> String {
        let output = common::command().current_dir(folder).args(args).output().expect("start git");
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).expect("text")
    }

    fn put(root: &Path, name: &str) {
        let file = root.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "there\n").unwrap();
    }

    /// A checkout as the sheet has it, outside of which nothing is there yet. `also` has the bit, too.
    fn checkout(sandbox: &common::Sandbox, name: &str, also: Option<&str>, unmerged: bool) -> PathBuf {
        let root = sandbox.path(&[name]);
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "--quiet"]);
        for file in ["top.txt", "in/a.txt"] {
            put(&root, file);
        }
        git(&root, &["add", "."]);
        let blob = git(&root, &["hash-object", "-w", "top.txt"]);
        let mut entries = vec![(FAR, 0o100644, 0), (DEEP, 0o100644, 0), (SUB, 0o160000, 0)];
        entries.extend(also.map(|path| (path, 0o100644, 0)));
        let stages: &[u16] = if unmerged { &[1, 2, 3] } else { &[0] };
        entries.extend(stages.iter().map(|stage| (FILE, 0o100644, *stage)));
        let mut index = git2::Index::open(&root.join(".git/index")).unwrap();
        for (path, mode, stage) in entries {
            let entry = git2::IndexEntry {
                ctime: git2::IndexTime::new(0, 0),
                mtime: git2::IndexTime::new(0, 0),
                dev: 0,
                ino: 0,
                mode,
                uid: 0,
                gid: 0,
                file_size: 0,
                id: git2::Oid::from_str(blob.trim()).unwrap(),
                flags: stage << 12,
                flags_extended: git2::IndexEntryExtendedFlag::SKIP_WORKTREE.bits(),
                path: path.into(),
            };
            index.add(&entry).unwrap();
        }
        index.write().unwrap();
        git(&root, &["config", "core.sparseCheckout", "true"]);
        root
    }

    /// The entries with the bit: the position of each, and its path and stage.
    fn with_bit(index: &git2::Index) -> Vec<(usize, String)> {
        let bit = git2::IndexEntryExtendedFlag::SKIP_WORKTREE.bits();
        let entries = index.iter().enumerate().filter(|(_, entry)| entry.flags_extended & bit != 0);
        entries
            .map(|(at, entry)| (at, format!("{} {}", String::from_utf8(entry.path).unwrap(), entry.flags >> 12 & 3)))
            .collect()
    }

    /// What loses the bit in a write. A read must give the same; where the write refuses, the read gives nothing here.
    fn lost(root: &Path) -> Result<Vec<String>, String> {
        let repo = git2::Repository::open(root).unwrap();
        let file = root.join(".git/index");
        let before = with_bit(&git2::Index::open(&file).unwrap());
        let index = crate::index::read_index(&file, crate::object_id::Format::Sha1).unwrap();
        let listed = present_in(&repo, &index, "test").unwrap();
        let bytes = std::fs::read(&file).unwrap();
        let ids = crate::object_id::Format::Sha1;
        let cleared = clear_present(&repo, ids, &bytes, "test").map_err(|error| format!("{error:#}"));
        assert_eq!(bytes, std::fs::read(&file).unwrap(), "neither writes the index");
        let named = |place: usize| format!("{} {}", index.entries[place].path, index.entries[place].stage);
        let by_position: Vec<String> = listed.into_iter().map(named).collect();
        let by_bytes = cleared.map(|cleared| {
            let Some(cleared) = cleared else { return Vec::new() };
            let copy = root.join(".git/cleared");
            std::fs::write(&copy, cleared).unwrap();
            let after = with_bit(&git2::Index::open(&copy).unwrap());
            before.iter().filter(|entry| !after.contains(entry)).map(|(_, name)| name.clone()).collect()
        });
        assert_eq!(&by_position, by_bytes.as_ref().unwrap_or(&Vec::new()), "{}", root.display());
        by_bytes
    }

    /// The cases of the sheet, by their numbers; links and closed folders are below.
    #[test]
    fn a_list_and_an_index_file_give_the_answer_of_each_case_of_the_sheet() {
        type Case = (&'static str, fn(&Path), &'static [&'static str]);
        let cases: &[Case] = &[
            ("1", |_| {}, &[]),
            ("2", |root| put(root, FILE), &["out/c.txt 0"]),
            ("10", |root| std::fs::create_dir_all(root.join(FILE)).unwrap(), &["out/c.txt 0"]),
            ("11", |root| put(root, "out/c.txt/own.txt"), &["out/c.txt 0"]),
            ("12", |root| put(root, "out"), &[]),
            ("13", |root| put(root, "out/deep"), &[]),
            ("14", |root| std::fs::create_dir_all(root.join(SUB)).unwrap(), &["out/sub 0"]),
            ("15", |root| put(root, "out/sub/own.txt"), &["out/sub 0"]),
            (
                "16",
                |root| {
                    std::fs::create_dir_all(root.join(SUB)).unwrap();
                    git(&root.join(SUB), &["init", "--quiet"]);
                },
                &["out/sub 0"],
            ),
            ("24", |root| std::fs::create_dir(root.join("far")).unwrap(), &[]),
            ("25", |root| put(root, "far/own.txt"), &[]),
            ("26", |root| put(root, FAR), &["far/g.txt 0"]),
            (
                "all",
                |root| [FAR, FILE, DEEP, "out/sub/own.txt"].iter().for_each(|name| put(root, name)),
                &["far/g.txt 0", "out/c.txt 0", "out/deep/e.txt 0", "out/sub 0"],
            ),
        ];
        const NONE: [&str; 0] = [];
        let sandbox = common::Sandbox::new("present_forms");
        for (name, change, wanted) in cases {
            let root = checkout(&sandbox, name, None, false);
            change(&root);
            assert_eq!(lost(&root).unwrap(), *wanted, "{name}");
            git(&root, &["config", "sparse.expectFilesOutsideOfPatterns", "true"]);
            assert_eq!(lost(&root).unwrap(), NONE, "{name}, files are expected");
            git(&root, &["config", "--unset", "sparse.expectFilesOutsideOfPatterns"]);
            git(&root, &["config", "core.sparseCheckout", "false"]);
            assert_eq!(lost(&root).unwrap(), NONE, "{name}, no sparse checkout");
        }
        assert_eq!(lost(&checkout(&sandbox, "27", Some("in/a.txt"), false)).unwrap(), ["in/a.txt 0"]);
        let root = checkout(&sandbox, "19 and 20", None, true);
        assert_eq!(lost(&root).unwrap(), NONE);
        put(&root, FILE);
        assert_eq!(lost(&root).unwrap(), ["out/c.txt 1", "out/c.txt 2", "out/c.txt 3"]);
        // another spelling counts where the disk takes it for the same name
        for (name, spelling) in [("17", "out/C.TXT"), ("18", "OUT/c.txt")] {
            let root = checkout(&sandbox, name, None, false);
            put(&root, spelling);
            let is_same = root.join(FILE).exists();
            assert_eq!(lost(&root).unwrap().len(), usize::from(is_same), "{spelling}");
        }
    }

    /// 6 and 9, and 22 and 23, are not as Git answers, on purpose.
    #[cfg(unix)]
    #[test]
    fn a_list_and_an_index_file_agree_about_links_and_closed_folders() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let sandbox = common::Sandbox::new("present_links");
        for (name, target, link, wanted) in [
            ("4", "top.txt", FILE, &["out/c.txt 0"][..]),
            ("5", "nowhere", FILE, &["out/c.txt 0"]),
            ("6", "held", "out", &[]),
            ("7", "in", "out", &[]),
            ("8", "nowhere", "out", &[]),
            ("9", "held", "out/deep", &[]),
        ] {
            let root = checkout(&sandbox, name, None, false);
            put(&root, "held/c.txt");
            put(&root, "held/e.txt");
            let link = root.join(link);
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            symlink(root.join(target), link).unwrap();
            assert_eq!(lost(&root).unwrap(), *wanted, "{name}");
        }
        for (name, mode) in [("21", 0o311), ("22", 0o644), ("23", 0o000)] {
            let root = checkout(&sandbox, name, None, false);
            put(&root, FILE);
            let folder = root.join("out");
            let set = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
            set(mode);
            let answer = lost(&root);
            // (an administrator may look into every folder)
            let may_look = std::fs::symlink_metadata(root.join(FILE)).is_ok();
            set(0o755);
            match answer {
                Ok(names) => assert!(may_look && names == ["out/c.txt 0"], "{name}: {names:?}"),
                Err(text) => assert!(!may_look && text.contains("out/c.txt"), "{name}: {text}"),
            }
        }
    }

    /// libgit2 sorts the index of a repository without regard to capitals when `core.ignoreCase` is on, and the engine's
    /// own index is sorted by bytes. The places are those of the engine's.
    #[test]
    fn the_places_for_a_read_are_those_of_the_index_that_is_read() {
        let sandbox = common::Sandbox::new("present_order");
        let root = checkout(&sandbox, "ignorecase", Some("Zed.txt"), false);
        git(&root, &["config", "core.ignoreCase", "true"]);
        put(&root, FILE);
        put(&root, "Zed.txt");
        assert_eq!(read_places(&root), ["Zed.txt", FILE]);
    }

    /// The names in an index file have three forms: with their length, too long for that, and shortened by the one before.
    #[test]
    fn a_name_of_any_length_is_found_in_each_version_of_the_index_file() {
        let sandbox = common::Sandbox::new("present_versions");
        // (twelve bits hold the length, and 4,095 stands for all from there on; it is the longest that libgit2 takes)
        let long = |length: usize| {
            let folders = format!("long/{}", format!("{}/", "n".repeat(200)).repeat(19));
            format!("{folders}{}", "z".repeat(length - folders.len()))
        };
        for (version, length) in [("2", 4094), ("2", 4095), ("4", 4094), ("4", 4095)] {
            let also = long(length);
            let root = checkout(&sandbox, &format!("{version} {length}"), Some(&also), true);
            git(&root, &["update-index", "--index-version", version]);
            assert_eq!(lost(&root).unwrap(), [""; 0], "{version}, {length}");
            put(&root, FILE);
            put(&root, "out/sub/own.txt");
            let wanted = ["out/c.txt 1", "out/c.txt 2", "out/c.txt 3", "out/sub 0"];
            assert_eq!(lost(&root).unwrap(), wanted, "{version}, {length}");
        }
    }

    /// The stated length of a name is used only when the name ends there, so a wrong one leads past nothing.
    #[test]
    fn a_wrong_length_of_a_name_leads_past_no_entry() {
        let sandbox = common::Sandbox::new("present_lengths");
        let root = checkout(&sandbox, "lengths", None, false);
        put(&root, FILE);
        let repo = git2::Repository::open(&root).unwrap();
        let ids = crate::object_id::Format::Sha1;
        let right = std::fs::read(root.join(".git/index")).unwrap();
        let place_of = |name: &str| {
            let name = format!("{name}\0");
            right.windows(name.len()).position(|part| part == name.as_bytes()).expect("in the index")
        };
        // (before the name: the length with its flags, and the extended flags with the bit)
        let (length, bit) = (place_of(FAR) - 4, place_of(FILE) - 2);
        for stated in [0, 1, 8, 10, 0xffe, 0xfff] {
            let mut bytes = right.clone();
            bytes[length] = bytes[length] & 0xf0 | (stated >> 8) as u8;
            bytes[length + 1] = stated as u8;
            let cleared = clear_present(&repo, ids, &bytes, "test").unwrap().expect("a file is there");
            assert_eq!((bytes[bit] & 0x40, cleared[bit] & 0x40), (0x40, 0), "{stated}");
        }
    }

    /// 100,000 entries outside take as many looks as there are folders on the way to the first missing ones.
    #[test]
    fn a_missing_folder_is_looked_at_once_for_all_that_is_below_it() {
        let sandbox = common::Sandbox::new("present_looks");
        let root = sandbox.path(&["looks"]);
        put(&root, "there/file");
        put(&root, "there/more/file");
        let paths: &[(&str, bool, usize)] = &[
            ("gone/a", false, 1),
            ("gone/b/c", false, 1),
            ("gone/b/d", false, 1),
            ("gone.txt", false, 2),
            ("there/file", true, 4),
            ("there/file", true, 4),
            ("there/file/below", false, 5),
            ("there/file/more", false, 5),
            ("there/more/file", true, 7),
            ("there/more/gone", false, 8),
            ("there/no/a", false, 9),
            ("there/no/b", false, 9),
            // a whole folder of a sparse index
            ("there/more/", false, 10),
            ("there/no/", false, 10),
            // out of order
            ("gone/a", false, 11),
            ("there/file", true, 13),
        ];
        let mut walk = super::Walk::new(&root, &|_, error| Err(error.into()));
        for (path, there, looks) in paths {
            assert_eq!(walk.is_there(path.as_bytes()).unwrap(), *there, "{path}");
            assert_eq!(walk.looks, *looks, "{path}");
        }
    }

    /// The same for the links in the place of folders: each is looked at once, and the way to it is not looked at again.
    #[cfg(unix)]
    #[test]
    fn a_link_is_looked_at_once_for_all_that_is_below_it() {
        use std::os::unix::fs::symlink;
        let sandbox = common::Sandbox::new("present_links");
        let root = sandbox.path(&["links"]);
        put(&root, "there/file");
        symlink("there", root.join("link")).unwrap();
        symlink("../there", root.join("there/deep")).unwrap();
        symlink("nowhere", root.join("dead")).unwrap();
        symlink("file", root.join("there/last")).unwrap();
        let paths: &[(&str, Option<&str>, usize)] = &[
            ("dead/a", Some("dead"), 1),
            ("gone/a", None, 2),
            ("gone/b/c", None, 2),
            ("link/a", Some("link"), 3),
            ("link/b/c", Some("link"), 3),
            ("linked/a", None, 4),
            ("there/deep/a", Some("there/deep"), 6),
            ("there/deep/b/c", Some("there/deep"), 6),
            ("there/file/below", None, 7),
            // (what has the name of the entry itself is not asked)
            ("there/last", None, 7),
            ("top", None, 7),
            // out of order
            ("link/c", Some("link"), 8),
        ];
        let mut walk = super::Walk::new(&root, &|_, error| Err(error.into()));
        for (path, link, looks) in paths {
            assert_eq!(walk.link_above(path.as_bytes()).unwrap(), link.map(str::as_bytes), "{path}");
            assert_eq!(walk.looks, *looks, "{path}");
        }
    }

    /// `git status` goes on when a folder cannot be searched: its entries keep the bit, and the others are answered.
    #[cfg(unix)]
    #[test]
    fn a_read_goes_on_past_a_folder_that_cannot_be_searched() {
        use std::os::unix::fs::PermissionsExt;
        let sandbox = common::Sandbox::new("present_closed");
        let root = checkout(&sandbox, "closed", None, false);
        put(&root, FILE);
        put(&root, FAR);
        let folder = root.join("out");
        let set = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        set(0o644);
        // (an administrator may look into every folder)
        let may_look = std::fs::symlink_metadata(root.join(FILE)).is_ok();
        let found = std::panic::catch_unwind(|| read_places(&root));
        set(0o755);
        let wanted = if may_look { vec![FAR, FILE] } else { vec![FAR] };
        assert_eq!(found.expect("a read does not stop"), wanted);
    }

    /// A read has nothing to change, so its error does not say that nothing was changed.
    #[test]
    fn the_error_of_a_read_does_not_speak_of_changes() {
        let sandbox = common::Sandbox::new("present_words");
        let root = checkout(&sandbox, "words", None, false);
        git(&root, &["config", "core.sparseCheckout", "perhaps"]);
        let text = read_error(&root);
        assert!(text.to_lowercase().contains("core.sparsecheckout"), "{text}");
        assert!(!text.contains("nothing was changed"), "{text}");
    }

    fn read_places(root: &Path) -> Vec<String> {
        let repo = git2::Repository::open(root).unwrap();
        let index = crate::index::read_index(&root.join(".git/index"), crate::object_id::Format::Sha1).unwrap();
        let places = present_in(&repo, &index, "read the status").unwrap();
        places.into_iter().map(|place| index.entries[place].path.clone()).collect()
    }

    fn read_error(root: &Path) -> String {
        let repo = git2::Repository::open(root).unwrap();
        let index = crate::index::read_index(&root.join(".git/index"), crate::object_id::Format::Sha1).unwrap();
        format!("{:#}", present_in(&repo, &index, "read the status").unwrap_err())
    }
}
