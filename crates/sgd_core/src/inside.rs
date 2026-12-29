//! What stands at a path of a checkout, found out part by part. A link is read as text and followed only where its goal is
//! relative; a goal that is a full path (absolute, rooted, or with a drive) is not looked at. The one place that
//! answers this: for the links that a checkout makes, for what a listing calls a folder, and for the app. The checkout is the
//! person's, and its own path may go through a link: a `..` that leaves it goes on from its real place, as the system does.

use crate::links::is_link;
use crate::native_write::leading_link::is_symbolic_link;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// What a path leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stands {
    #[default]
    Nothing,
    File,
    Folder,
    /// A link on the way, or at the end, names a full path. Nobody looked there.
    Elsewhere,
    /// A pipe or a device, links that go in a circle, or something that cannot be asked.
    Other,
}

/// [`stands_at`], whether the name itself is there and is a link, and whether a folder above it is one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AtPath {
    pub stands: Stands,
    pub is_link: bool,
    pub is_behind_a_link: bool,
}

/// One name, looked at by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Nothing,
    File,
    Folder,
    Link(PathBuf),
    /// A folder under another name, which is walked through. Only Windows has them.
    Junction,
    Other,
}

/// As many links as a path may go through.
const MOST_LINKS: usize = 40;

/// What `path` leads to. The path of the checkout itself is given: only what comes below it is asked part by part. A path that is
/// not below it is judged from its own start.
pub fn stands_at(checkout: &Path, path: &Path) -> Stands {
    look_inside(checkout, path).stands
}

pub fn look_inside(checkout: &Path, path: &Path) -> AtPath {
    walk(checkout, path, cfg!(windows), &look, &crate::native_write::real_folder)
}

fn look(path: &Path) -> Part {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(error) if crate::not_there::is_absent(&error) => return Part::Nothing,
        Err(_) => return Part::Other,
    };
    if is_link(&meta) {
        if !is_symbolic_link(path) {
            return Part::Junction;
        }
        return std::fs::read_link(path).map_or(Part::Other, Part::Link);
    }
    match (meta.is_dir(), meta.is_file()) {
        (true, _) => Part::Folder,
        (_, true) => Part::File,
        _ => Part::Other,
    }
}

/// Whether the goal of a link is a full path. (On Windows also `\x`, which is on the drive of whoever asks, and `C:x`.)
fn is_full_path(goal: &Path, windows: bool) -> bool {
    if goal.has_root() || goal.is_absolute() {
        return true;
    }
    if !windows {
        return false;
    }
    let text = goal.to_string_lossy();
    text.starts_with(['\\', '/']) || text.contains(':')
}

/// `windows`, `look` and `real` (the real place of the checkout) are handed in, so that a test can ask for both systems and note
/// which names were looked at.
fn walk(
    checkout: &Path,
    path: &Path,
    windows: bool,
    look: &dyn Fn(&Path) -> Part,
    real: &dyn Fn(&Path) -> Option<PathBuf>,
) -> AtPath {
    let mut resolved = PathBuf::new();
    // How deep the checkout is, while `resolved` begins with its path as it was given.
    let mut top = None;
    let mut rest: Vec<OsString> = Vec::new();
    match path.strip_prefix(checkout) {
        Ok(relative) => {
            resolved.push(checkout);
            top = Some(resolved.components().count());
            rest.extend(relative.components().rev().map(|part| part.as_os_str().to_os_string()));
            if rest.is_empty() {
                // (the checkout itself is the person's: a link there is followed)
                let stands = if checkout.is_dir() { Stands::Folder } else { Stands::Nothing };
                return AtPath { stands, ..AtPath::default() };
            }
        }
        Err(_) => {
            let is_start = |part: &Component<'_>| matches!(part, Component::Prefix(_) | Component::RootDir);
            let start = path.components().take_while(is_start).count();
            resolved.extend(path.components().take(start));
            rest.extend(path.components().skip(start).map(|part| part.as_os_str().to_os_string()));
            rest.reverse();
        }
    }
    let mut found = AtPath { stands: Stands::Folder, ..AtPath::default() };
    let end = |found: AtPath, stands: Stands| AtPath { stands, ..found };
    let mut links = 0;
    // The parts of the path itself that are left. What a link leads to lies above them.
    let mut own = rest.len();
    // A `..` behind a junction is a folder of the place that it leads to, which its name does not tell.
    let mut behind = None;
    while let Some(name) = rest.pop() {
        let is_own = rest.len() < own;
        own = own.min(rest.len());
        let is_last = is_own && own == 0;
        if name == "." {
            continue;
        }
        if name == ".." {
            if behind.is_some_and(|depth| resolved.components().count() <= depth) {
                return end(found, Stands::Other);
            }
            if top.take_if(|depth| *depth == resolved.components().count()).is_some() {
                let Some(place) = real(&resolved) else { return end(found, Stands::Other) };
                resolved = place;
            }
            if !resolved.pop() {
                return end(found, Stands::Nothing);
            }
            found.stands = Stands::Folder;
            continue;
        }
        if found.stands != Stands::Folder {
            return end(found, Stands::Nothing); // (a file in the place of a folder)
        }
        let next = resolved.join(&name);
        let part = look(&next);
        if is_own && matches!(part, Part::Link(_) | Part::Junction) {
            found.is_link |= is_last;
            found.is_behind_a_link |= !is_last;
        }
        match part {
            Part::Nothing => return end(found, Stands::Nothing),
            Part::Other => return end(found, Stands::Other),
            Part::Link(goal) => {
                links += 1;
                if links > MOST_LINKS {
                    return end(found, Stands::Other);
                }
                if is_full_path(&goal, windows) {
                    return end(found, Stands::Elsewhere);
                }
                rest.extend(goal.components().rev().map(|part| part.as_os_str().to_os_string()));
                continue;
            }
            Part::File => found.stands = Stands::File,
            Part::Folder => found.stands = Stands::Folder,
            Part::Junction => {
                found.stands = Stands::Folder;
                behind = Some(next.components().count());
            }
        }
        resolved = next;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    /// A disk of the test's own: what stands under each name, and which names were looked at.
    struct Disk {
        parts: BTreeMap<PathBuf, Part>,
        asked: RefCell<Vec<String>>,
    }

    const TOP: &str = "/top/co";
    /// Where the checkout really is, when a link leads to it.
    const PLACE: &str = "/place/in/co";

    impl Disk {
        fn new(parts: &[(&str, Part)]) -> Disk {
            let parts = parts.iter().map(|(name, part)| (Path::new(TOP).join(name), part.clone())).collect();
            Disk { parts, asked: RefCell::default() }
        }

        /// What `path` leads to, and the names that were looked at for it, below the checkout.
        fn ask(&self, path: &str, windows: bool) -> (AtPath, String) {
            self.ask_from(path, windows, Some(TOP))
        }

        /// The same in a checkout whose real place is `place`. Among the names stands where that was asked for.
        fn ask_from(&self, path: &str, windows: bool, place: Option<&str>) -> (AtPath, String) {
            let look = |path: &Path| {
                let shown = path.strip_prefix(TOP).unwrap_or(path);
                self.asked.borrow_mut().push(shown.to_string_lossy().replace('\\', "/"));
                self.parts.get(path).cloned().unwrap_or(Part::Nothing)
            };
            let real = |checkout: &Path| {
                assert_eq!(checkout, Path::new(TOP));
                self.asked.borrow_mut().push("(real place)".to_string());
                place.map(PathBuf::from)
            };
            let found = walk(Path::new(TOP), &Path::new(TOP).join(path), windows, &look, &real);
            (found, self.asked.take().join(" "))
        }
    }

    fn link(goal: &str) -> Part {
        Part::Link(PathBuf::from(goal))
    }

    /// A goal with a full path is never among the names that are looked at, whichever way leads to it.
    #[test]
    fn a_goal_with_a_full_path_is_not_looked_at() {
        let goals = [
            "\\\\host\\share\\x",
            "//host/share/x",
            "\\\\?\\UNC\\host\\x",
            "//?/UNC/host/x",
            "/x",
            "\\x",
            "Z:/x",
            "Z:x",
        ];
        for goal in goals {
            let disk = Disk::new(&[
                ("d", Part::Folder),
                ("d/f", Part::File),
                ("l", link(goal)),
                ("second", link("l")),
                ("below", link("l/y")),
                ("d/up", link("../l/y/z")),
            ]);
            let elsewhere = |is_link| AtPath { stands: Stands::Elsewhere, is_link, is_behind_a_link: !is_link };
            assert_eq!(disk.ask("l", true), (elsewhere(true), "l".into()), "{goal}");
            assert_eq!(disk.ask("l/y", true), (elsewhere(false), "l".into()), "{goal}");
            assert_eq!(disk.ask("second", true), (elsewhere(true), "second l".into()), "{goal}");
            assert_eq!(disk.ask("below", true), (elsewhere(true), "below l".into()), "{goal}");
            assert_eq!(disk.ask("d/up", true), (elsewhere(true), "d d/up l".into()), "{goal}");
            assert_eq!(disk.ask("d/f", true), (AtPath { stands: Stands::File, ..AtPath::default() }, "d d/f".into()));
        }
    }

    /// Elsewhere than on Windows `\x` and `C:x` are names like any other.
    #[test]
    fn a_name_with_a_colon_is_a_full_path_on_windows_only() {
        for (goal, only_there) in [("a:b", true), ("\\b", true), ("/b", false)] {
            let disk = Disk::new(&[("l", link(goal))]);
            assert_eq!(disk.ask("l", true).0.stands, Stands::Elsewhere, "{goal}");
            #[cfg(not(windows))]
            {
                let other = if only_there { Stands::Nothing } else { Stands::Elsewhere };
                assert_eq!(disk.ask("l", false).0.stands, other, "{goal}");
            }
            #[cfg(windows)]
            let _ = only_there; // (there the text of a goal is read by the system's own rules)
        }
    }

    #[test]
    fn relative_goals_are_followed_to_their_end() {
        let disk = Disk::new(&[
            ("d", Part::Folder),
            ("d/f", Part::File),
            ("d/e", Part::Folder),
            ("a", link("d")),
            ("b", link("a/f")),
            ("c", link("d/e/../f")),
            ("d/up", link("../a/e/.")),
            ("gone", link("none/x")),
            ("deep", link("d/f/x")),
            ("one", link("two")),
            ("two", link("one")),
            ("pipe", Part::Other),
            ("top", link("../..")),
            ("out", link("../beside")),
            ("/top/beside", Part::File),
        ]);
        let of = |path: &str| disk.ask(path, false).0;
        // (only of the parts of the path itself: what the goal of a link goes through is not told)
        let is = |stands, is_link| AtPath { stands, is_link, is_behind_a_link: false };
        let behind = |stands, is_link| AtPath { stands, is_link, is_behind_a_link: true };
        for (path, expected) in [
            ("d", is(Stands::Folder, false)),
            ("d/f", is(Stands::File, false)),
            ("a", is(Stands::Folder, true)),
            ("a/f", behind(Stands::File, false)),
            ("a/up", behind(Stands::Folder, true)),
            ("a/new", behind(Stands::Nothing, false)),
            ("a/new/x", behind(Stands::Nothing, false)),
            ("gone/x", behind(Stands::Nothing, false)),
            ("b", is(Stands::File, true)),
            ("c", is(Stands::File, true)),
            ("gone", is(Stands::Nothing, true)),
            ("deep", is(Stands::Nothing, true)),
            ("one", is(Stands::Other, true)),
            ("pipe", is(Stands::Other, false)),
            ("top", is(Stands::Folder, true)),
            ("out", is(Stands::File, true)),
            ("none", is(Stands::Nothing, false)),
            ("d/f/x", is(Stands::Nothing, false)),
        ] {
            assert_eq!(of(path), expected, "{path}");
        }
    }

    #[test]
    fn a_junction_is_walked_through_and_a_way_back_out_of_it_is_not_guessed() {
        let disk = Disk::new(&[
            ("j", Part::Junction),
            ("j/f", Part::File),
            ("j/e", Part::Folder),
            ("j/e/in", link("../f")),
            ("j/out", link("../f")),
            ("f", Part::File),
            ("l", link("j/f")),
        ]);
        assert_eq!(disk.ask("j", true).0, AtPath { stands: Stands::Folder, is_link: true, is_behind_a_link: false });
        assert_eq!(disk.ask("j/f", true).0, AtPath { stands: Stands::File, is_link: false, is_behind_a_link: true });
        assert_eq!(disk.ask("l", true).0.stands, Stands::File);
        assert_eq!(disk.ask("j/e/in", true).0.stands, Stands::File);
        assert_eq!(disk.ask("j/out", true).0.stands, Stands::Other);
    }

    /// The checkout is named by a link: a goal that leads out of it is what stands beside its real place, not what stands beside
    /// the link. The real place is asked for once, and only for such a goal.
    #[test]
    fn a_way_out_of_the_checkout_goes_on_from_its_real_place() {
        let disk = Disk::new(&[
            ("d", Part::Folder),
            ("f", Part::File),
            ("d/up", link("../f")),
            ("beside_the_link", link("../beside_the_link")),
            ("/top/beside_the_link", Part::File),
            ("both", link("../both")),
            ("/top/both", Part::Folder),
            ("/place/in/both", Part::File),
            ("beside_the_place", link("../beside_the_place")),
            ("/place/in/beside_the_place", Part::File),
            ("on", link("../on/x")),
            ("/top/on", Part::Folder),
            ("/top/on/x", Part::File),
            ("/place/in/on", link("/y")),
            ("back", link("../../in/co/d/../../both")),
            ("/place/in", Part::Folder),
            ("/place/in/co", Part::Folder),
            ("/place/in/co/d", Part::Folder),
        ]);
        for (path, stands, asked) in [
            ("f", Stands::File, "f"),
            ("d/up", Stands::File, "d d/up f"),
            ("d/../f", Stands::File, "d f"),
            ("beside_the_link", Stands::Nothing, "beside_the_link (real place) /place/in/beside_the_link"),
            ("both", Stands::File, "both (real place) /place/in/both"),
            ("beside_the_place", Stands::File, "beside_the_place (real place) /place/in/beside_the_place"),
            ("on", Stands::Elsewhere, "on (real place) /place/in/on"),
            ("back", Stands::File, "back (real place) /place/in /place/in/co /place/in/co/d /place/in/both"),
        ] {
            for windows in [true, false] {
                let (found, names) = disk.ask_from(path, windows, Some(PLACE));
                assert_eq!((found.stands, names.as_str()), (stands, asked), "{path}");
            }
        }
        for (path, stands) in [("d/up", Stands::File), ("both", Stands::Other), ("beside_the_link", Stands::Other)] {
            assert_eq!(disk.ask_from(path, true, None).0.stands, stands, "{path}, whose real place can't be found out");
        }
    }

    /// The same on the disk of this computer.
    #[test]
    fn a_checkout_of_this_computer_is_read_as_it_is() {
        let top = std::env::temp_dir().join(format!("sgd-inside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(top.join("co/d")).unwrap();
        std::fs::write(top.join("co/d/f"), "f").unwrap();
        let checkout = top.join("co");
        let of = |path: &str| stands_at(&checkout, &checkout.join(path));
        assert_eq!((of("d"), of("d/f"), of("none")), (Stands::Folder, Stands::File, Stands::Nothing));
        assert_eq!((of("d/../d/f"), of("d/f/x")), (Stands::File, Stands::Nothing));
        assert_eq!(of(""), Stands::Folder);
        assert_eq!(stands_at(&top.join("none"), &top.join("none")), Stands::Nothing);
        assert_eq!(stands_at(Path::new("/definitely/elsewhere"), &checkout.join("d")), Stands::Folder);
        #[cfg(unix)]
        let made = {
            let make = |goal: &Path, name: &str| std::os::unix::fs::symlink(goal, checkout.join(name)).unwrap();
            make(Path::new("d"), "a");
            make(Path::new("a/f"), "b");
            make(&checkout.join("d"), "full");
            make(Path::new("../co/d/f"), "around");
            std::os::unix::fs::symlink(&checkout, top.join("way")).is_ok()
        };
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir("d", checkout.join("a")).is_ok_and(|()| {
            std::os::windows::fs::symlink_file("a\\f", checkout.join("b")).unwrap();
            std::os::windows::fs::symlink_dir(checkout.join("d"), checkout.join("full")).unwrap();
            std::os::windows::fs::symlink_file("..\\co\\d\\f", checkout.join("around")).unwrap();
            std::os::windows::fs::symlink_dir(&checkout, top.join("way")).unwrap();
            true
        });
        if made {
            assert_eq!((of("a"), of("a/f"), of("b")), (Stands::Folder, Stands::File, Stands::File));
            assert_eq!((of("full"), of("full/f"), of("around")), (Stands::Elsewhere, Stands::Elsewhere, Stands::File));
            // the way to the checkout is given, a link on it too
            assert_eq!(stands_at(&top.join("way"), &top.join("way/a/f")), Stands::File);
        }
        std::fs::remove_dir_all(&top).unwrap();
    }

    /// Links that lead out of a checkout which is reached through a link (Windows: also through a junction), beside what the
    /// system finds behind them.
    #[test]
    fn a_way_out_of_a_linked_checkout_of_this_computer_ends_where_the_system_ends() {
        let top = std::env::temp_dir().join(format!("sgd-inside-out-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let real = top.join("place/co");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir(top.join("both")).unwrap();
        for file in ["beside_the_link", "place/both", "place/beside_the_place"] {
            std::fs::write(top.join(file), "x").unwrap();
        }
        #[cfg(unix)]
        let make = |goal: &Path, at: &Path| std::os::unix::fs::symlink(goal, at).is_ok();
        #[cfg(windows)]
        let make = |goal: &Path, at: &Path| match goal.is_dir() {
            true => std::os::windows::fs::symlink_dir(goal, at).is_ok(),
            false => std::os::windows::fs::symlink_file(goal, at).is_ok(),
        };
        let names = ["beside_the_link", "both", "beside_the_place"];
        let made = names.iter().all(|name| make(&Path::new("..").join(name), &real.join(name)));
        let mut ways = vec![real.clone()];
        if made && make(&real, &top.join("way")) {
            ways.push(top.join("way"));
        }
        #[cfg(windows)]
        {
            let mut junction = std::process::Command::new("cmd");
            junction.args(["/C", "mklink", "/J"]).arg(top.join("junction")).arg(&real);
            assert!(junction.stdout(std::process::Stdio::null()).status().unwrap().success());
            ways.push(top.join("junction"));
        }
        // (an account that must not make links asks nothing)
        for (way, name) in ways.iter().flat_map(|way| names.map(|name| (way, name))).filter(|_| made) {
            let system = match way.join(name).metadata() {
                Ok(meta) if meta.is_dir() => Stands::Folder,
                Ok(_) => Stands::File,
                Err(_) => Stands::Nothing,
            };
            let way_name = way.file_name().unwrap().to_string_lossy();
            assert_eq!(stands_at(way, &way.join(name)), system, "{way_name}/{name}");
        }
        #[cfg(windows)]
        std::fs::remove_dir(top.join("junction")).unwrap();
        std::fs::remove_dir_all(&top).unwrap();
    }
}
