//! The configuration context of the built-in Git engine: where it reads the system, XDG and global configuration, and
//! which environment it cannot honour. It replaces `git var -l` and `git-locations-v1.json` (`locations.rs`), which
//! ask an installed Git, in native mode.
//!
//! Built from the process environment (and the variables a `Git` instance carries): `HOME` (Windows: `HOME`, then
//! `HOMEDRIVE` + `HOMEPATH`, then `USERPROFILE`, as Git for Windows does), `XDG_CONFIG_HOME`, `GIT_CONFIG_GLOBAL`,
//! `GIT_CONFIG_SYSTEM`, `GIT_CONFIG_NOSYSTEM` and `GIT_CEILING_DIRECTORIES`. Scopes and precedence are Git's: system,
//! XDG, global (`~/.gitconfig`), local, worktree. The policy for the system scope: `GIT_CONFIG_SYSTEM` when set,
//! `GIT_CONFIG_NOSYSTEM` honoured, otherwise `/etc/gitconfig` on Unix; on Windows Git for Windows' `etc\gitconfig` at its
//! two standard install roots (`git_for_windows_roots`). `%PROGRAMDATA%\Git\config` is never read: libgit2 has a
//! program-data level, Git does not (checked against Git for Windows 2.46), so that level is always pointed at nothing.
//! No path is found by searching PATH or the registry, and none is derived from a Git program.
//!
//! libgit2 finds its configuration through process-wide search paths, so they are set once, from the first context,
//! before the first handle is opened (`activate`). A second context with other paths in the same process is refused
//! (`Decline`), and the reads that depend on configuration then return `Unsupported`. libgit2 reads a fixed file name in
//! each search folder (`.gitconfig`, `gitconfig`), so a `GIT_CONFIG_GLOBAL` or `GIT_CONFIG_SYSTEM` file with another
//! name is reached through a small generated file that includes it (`[include] path = ...`): the file itself is read
//! live, whatever its name.

use crate::config_value::{boolean, shown};
use crate::process::Decline;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The four folders libgit2 searches for configuration. `None` leaves libgit2's own default untouched.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct SearchPaths {
    pub system: Option<PathBuf>,
    pub global: Option<PathBuf>,
    pub xdg: Option<PathBuf>,
    pub programdata: Option<PathBuf>,
}

/// Environment that changes what Git reads and that libgit2 cannot honour. A read that depends on configuration
/// declines, naming the variable. (`GIT_DIR`, `GIT_WORK_TREE`, `GIT_COMMON_DIR`, `GIT_INDEX_FILE`,
/// `GIT_OBJECT_DIRECTORY` and the like are not here: the command route removed them from Git's environment, so the app
/// never honoured them, and libgit2 only reads them when asked to open from the environment, which it is not.)
const CHANGING: [&str; 10] = [
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_ATTR_SYSTEM",
    "GIT_ATTR_GLOBAL",
    "GIT_ATTR_SOURCE",
    "GIT_ATTR_NOSYSTEM",
    "GIT_REPLACE_REF_BASE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_SHALLOW_FILE",
    "GIT_GRAFT_FILE",
];

/// The variables that tell Git where the references of a repository are, and in which format, whatever its configuration
/// says. Git 2.56.1 follows the first, Git 2.98.0 both. They are for every repository of the process, so what they may say
/// depends on the one that is opened ([`ConfigContext::other_references`]).
const REFERENCE_STORES: [&str; 2] = ["GIT_REFERENCE_BACKEND", "GIT_REF_STORAGE_FORMAT"];

/// The folder name under the temporary folder for generated include files.
const GENERATED: &str = "SimpleGitDesktop-config";

#[derive(Debug, Clone)]
pub struct ConfigContext {
    search: Result<SearchPaths, Decline>,
    /// The attribute files outside a repository: `/etc/gitattributes` and `<xdg>/git/attributes`.
    attributes: Vec<PathBuf>,
    config_system: Option<PathBuf>,
    config_global: Vec<PathBuf>,
    attribute_system: Option<PathBuf>,
    attribute_global: Option<PathBuf>,
    ceilings: Vec<PathBuf>,
    /// A variable that keeps configuration-dependent reads from being answered in-process, with the reason.
    blocked: Option<Decline>,
    /// Those of [`REFERENCE_STORES`] that are set, with their values.
    reference_stores: Vec<(&'static str, String)>,
}

/// The Git for Windows install roots found at the two standard places (owner decision 2 and 4): `%ProgramFiles%\Git`
/// (a machine-wide install), then `%LOCALAPPDATA%\Programs\Git` (a per-user install). A folder is a root when it holds
/// `etc\gitconfig` (or the older `mingw64\etc\gitconfig`) or `bin\sh.exe`; nothing is searched (no PATH, no registry)
/// and nothing is started. The first root is the one whose system files are read; `bin\sh.exe` of a root is the shell
/// of Git's hooks. Empty on other systems. Reads the process environment.
pub fn git_for_windows_roots() -> Vec<PathBuf> {
    if !cfg!(windows) {
        return Vec::new();
    }
    git_for_windows_roots_in(&|name| std::env::var(name).ok())
}

/// [`git_for_windows_roots`] over given variables (tests point `ProgramFiles` and `LOCALAPPDATA` at a fake install).
#[doc(hidden)]
pub fn git_for_windows_roots_for(variables: &[(String, String)]) -> Vec<PathBuf> {
    git_for_windows_roots_in(&|name| {
        variables.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.clone())
    })
}

/// [`git_for_windows_roots`] over the variables `variable` gives (a test points them at a fake install).
pub(crate) fn git_for_windows_roots_in(variable: Variables<'_>) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let candidates = [
        non_empty(variable("ProgramFiles")).map(|base| PathBuf::from(base).join("Git")),
        non_empty(variable("LOCALAPPDATA")).map(|base| PathBuf::from(base).join("Programs").join("Git")),
    ];
    for root in candidates.into_iter().flatten() {
        let installed = root.join("etc").join("gitconfig").is_file()
            || root.join("mingw64").join("etc").join("gitconfig").is_file()
            || root.join("bin").join("sh.exe").is_file();
        if installed && !found.contains(&root) {
            found.push(root);
        }
    }
    found
}

/// The folders that Git for Windows puts before `PATH` when `cmd\git.exe` starts it, and `bin\sh.exe` for a shell
/// (gitforwindows.org/git-wrapper.html: "Git's own bin folders come first"): a hook finds the programs of these first.
pub(crate) fn folders_before_path(roots: &[PathBuf], home: Option<&Path>) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    for root in roots {
        for inside in ["ucrt64", "mingw64", "clangarm64", "mingw32", "usr"] {
            let folder = root.join(inside).join("bin");
            if folder.is_dir() {
                folders.push(folder);
            }
        }
    }
    folders.extend(home.map(|home| home.join("bin")));
    folders
}

/// The folder libgit2 searches for `gitconfig` and the file, for the install `root`: `etc\gitconfig`, or the older
/// layout's `mingw64\etc\gitconfig` when only that exists.
fn system_config_in(root: &Path) -> (PathBuf, PathBuf) {
    let folder = if !root.join("etc").join("gitconfig").is_file()
        && root.join("mingw64").join("etc").join("gitconfig").is_file()
    {
        root.join("mingw64").join("etc")
    } else {
        root.join("etc")
    };
    let file = folder.join("gitconfig");
    (folder, file)
}

/// The value of a variable, or None when unset.
pub(crate) type Variables<'a> = &'a dyn Fn(&str) -> Option<String>;

/// What stands in the way when settings come with the environment (`GIT_CONFIG_COUNT`), which the engine does not follow. None
/// where they change nothing that it does. A folder of hooks, a transport that is not allowed and a helper for sign-ins that is
/// switched off protect the person: they are never passed over. The value is not told, nor a password in the name (`url.<base>.insteadOf`).
pub(crate) fn settings_of_the_environment(variable: Variables<'_>) -> Option<Decline> {
    const HARMLESS: [&str; 4] = ["core.fsmonitor", "core.untrackedcache", "maintenance.", "gc."];
    let count = match non_empty(variable("GIT_CONFIG_COUNT"))?.trim().parse::<i32>() {
        Ok(count) if (0..=64).contains(&count) => count,
        _ => return Some(Decline::new("GIT_CONFIG_COUNT is not a usable number")),
    };
    (0..count).find_map(|index| {
        let Some(key) = variable(&format!("GIT_CONFIG_KEY_{index}")) else {
            return Some(Decline::new("GIT_CONFIG_COUNT is set without all of its keys"));
        };
        let name = key.to_ascii_lowercase();
        let is_harmless =
            HARMLESS.iter().any(|known| if known.ends_with('.') { name.starts_with(known) } else { name == *known });
        (!is_harmless).then(|| {
            Decline::new(format!(
                "it was started with the variable GIT_CONFIG_COUNT, which sets {}, and it does not follow that. Start it \
                 without that variable, or put the setting into a configuration file",
                shown(key.as_bytes())
            ))
        })
    })
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.is_empty())
}

fn is_null_device(value: &str) -> bool {
    value == "/dev/null" || value.eq_ignore_ascii_case("nul")
}

impl ConfigContext {
    /// Reads the environment through `variable` (an instance's own variables first, then the process's).
    pub(crate) fn from_variables(variable: Variables<'_>) -> ConfigContext {
        let home = home_directory(variable);
        let xdg = non_empty(variable("XDG_CONFIG_HOME"))
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|h| h.join(".config")));
        let nothing = generated_root().join("none");
        let mut attributes = Vec::new();
        let mut config_system = None;
        let mut config_global = Vec::new();
        let mut paths = SearchPaths::default();
        let mut blocked: Option<Decline> = None;
        let mut failed: Option<Decline> = None;
        let mut xdg_conflict: Option<Decline> = None;

        // Global: GIT_CONFIG_GLOBAL replaces ~/.gitconfig and the XDG file; /dev/null and NUL mean none.
        match variable("GIT_CONFIG_GLOBAL") {
            Some(file) => {
                // Only the global configuration file is redirected. Git still reads `$XDG/git/ignore` and
                // `$XDG/git/attributes`, and libgit2 finds those through the same folder as the XDG configuration, so
                // the folder stays. The one file that must not be read there, `$XDG/git/config` (Git ignores it while
                // GIT_CONFIG_GLOBAL is set), cannot be told apart by libgit2: when it exists the context says so
                // instead of reading a configuration Git does not.
                match xdg.as_ref().map(|x| x.join("git")) {
                    Some(folder) if folder.join("config").exists() => {
                        xdg_conflict = Some(Decline::new(format!(
                            "{} exists, Git ignores it while GIT_CONFIG_GLOBAL is set, and Simple Git Desktop cannot skip it",
                            folder.join("config").display()
                        )));
                        paths.xdg = Some(nothing.clone());
                    }
                    Some(folder) => paths.xdg = Some(folder),
                    None => paths.xdg = Some(nothing.clone()),
                }
                if file.is_empty() || is_null_device(&file) {
                    paths.global = Some(nothing.clone());
                } else {
                    match include_directory("global", Path::new(&file), ".gitconfig") {
                        Ok(folder) => {
                            paths.global = Some(folder);
                            config_global.push(PathBuf::from(&file));
                        }
                        Err(error) => {
                            failed = Some(Decline::new(format!(
                                "GIT_CONFIG_GLOBAL cannot be read through libgit2 ({error})"
                            )));
                        }
                    }
                }
            }
            None => {
                paths.global = Some(home.clone().unwrap_or_else(|| nothing.clone()));
                paths.xdg = Some(xdg.as_ref().map(|x| x.join("git")).unwrap_or_else(|| nothing.clone()));
                if let Some(xdg) = &xdg {
                    config_global.push(xdg.join("git").join("config"));
                }
                if let Some(home) = &home {
                    config_global.push(home.join(".gitconfig"));
                }
            }
        }
        let attribute_global = xdg.as_ref().map(|xdg| xdg.join("git").join("attributes"));
        attributes.extend(attribute_global.clone());
        let mut attribute_system = None;

        // System: GIT_CONFIG_NOSYSTEM switches system and program-data files off; GIT_CONFIG_SYSTEM names the file;
        // otherwise /etc/gitconfig on Unix and Git for Windows' own etc\gitconfig. Nothing from a Git installation.
        // libgit2's program-data level (`%PROGRAMDATA%\Git\config`) is Git's no more: Git ignores that file, so it is
        // pointed at nothing in every case (D11).
        paths.programdata = Some(nothing.clone());
        let no_system = variable("GIT_CONFIG_NOSYSTEM").map_or(Some(false), |value| boolean(&value));
        if no_system.is_none() {
            failed = Some(Decline::new("GIT_CONFIG_NOSYSTEM says neither yes nor no, and Git stops at it"));
        }
        if no_system == Some(true) {
            paths.system = Some(nothing.clone());
        } else {
            match variable("GIT_CONFIG_SYSTEM") {
                Some(file) if file.is_empty() || is_null_device(&file) => paths.system = Some(nothing.clone()),
                Some(file) => match include_directory("system", Path::new(&file), "gitconfig") {
                    Ok(folder) => {
                        paths.system = Some(folder);
                        config_system = Some(PathBuf::from(&file));
                    }
                    Err(error) => {
                        failed =
                            Some(Decline::new(format!("GIT_CONFIG_SYSTEM cannot be read through libgit2 ({error})")));
                    }
                },
                None => {
                    if cfg!(windows) {
                        // libgit2 would look for a Git installation next to git.exe on PATH: not here. Git for
                        // Windows' own system file is read from its two standard install roots (owner decision 2),
                        // found by a fixed-path check, never by PATH or the registry.
                        paths.system = Some(nothing.clone());
                        if let Some(root) = git_for_windows_roots_in(variable).first() {
                            let (folder, file) = system_config_in(root);
                            paths.system = Some(folder);
                            config_system = Some(file);
                            let attributes_file = root.join("etc").join("gitattributes");
                            if attributes_file.is_file() {
                                attribute_system = Some(attributes_file.clone());
                                attributes.push(attributes_file);
                            }
                        }
                    } else {
                        paths.system = Some(PathBuf::from("/etc"));
                        config_system = Some(PathBuf::from("/etc/gitconfig"));
                    }
                }
            }
        }

        // System attributes: GIT_ATTR_NOSYSTEM (not GIT_CONFIG_NOSYSTEM) switches them off, and it is a blocked variable.
        if !cfg!(windows) {
            attribute_system = Some(PathBuf::from("/etc/gitattributes"));
            attributes.push(PathBuf::from("/etc/gitattributes"));
        }

        for name in CHANGING {
            if non_empty(variable(name)).is_some() {
                blocked = Some(Decline::new(format!("{name} is set, which Simple Git Desktop does not read")));
                break;
            }
        }
        if blocked.is_none() {
            blocked = settings_of_the_environment(variable);
        }

        if blocked.is_none() {
            blocked = xdg_conflict;
        }

        let ceilings = non_empty(variable("GIT_CEILING_DIRECTORIES"))
            .map(|list| std::env::split_paths(&list).filter(|p| p.is_absolute()).collect::<Vec<_>>())
            .unwrap_or_default();

        ConfigContext {
            search: match failed {
                Some(decline) => Err(decline),
                None => Ok(paths),
            },
            attributes,
            config_system,
            config_global,
            attribute_system,
            attribute_global,
            ceilings,
            blocked,
            reference_stores: REFERENCE_STORES
                .into_iter()
                .filter_map(|name| variable(name).map(|value| (name, value)))
                .collect(),
        }
    }

    /// The same context, with which nothing is read, for `reason`.
    pub(crate) fn refusing(mut self, reason: String) -> ConfigContext {
        self.blocked = Some(Decline::new(reason));
        self
    }

    /// Why Git, started as this application was, would look for the references of a repository elsewhere than the engine
    /// does, which reads those that the configuration of the repository names. `in_tables`: that is a reftable. The name of
    /// that same format says nothing new, also as `files://`, without a place. An empty value stops Git, so it counts.
    pub(crate) fn other_references(&self, in_tables: bool) -> Option<String> {
        let (own, words) = if in_tables { ("reftable", "a reftable") } else { ("files", "files") };
        let is_other = |value: &str| value.strip_suffix("://").unwrap_or(value) != own;
        let (name, value) = self.reference_stores.iter().find(|(_, value)| is_other(value))?;
        Some(format!(
            "it was started with the variable {name} set to '{value}', which it does not follow: the references are in \
             {words} in the repository's own folder. Start it without that variable"
        ))
    }

    /// What `GitLocationResolver::fixed` answers in native mode: the files configuration and attributes come from.
    pub(crate) fn locations(&self) -> crate::locations::GitLocations {
        crate::locations::GitLocations {
            attributes_system: self.attribute_system.clone(),
            attributes_global: self.attribute_global.clone(),
            config_system: self.config_system.clone(),
            config_global: self.config_global.clone(),
            git_version: None,
        }
    }

    /// Why reads that depend on configuration must decline (an unsupported variable), or None.
    #[cfg(test)]
    pub(crate) fn blocked(&self) -> Option<&Decline> {
        self.blocked.as_ref()
    }

    /// The search paths this context would set (tests: so a test can claim them with one level replaced).
    #[cfg(test)]
    pub(crate) fn search_paths(&self) -> Option<SearchPaths> {
        self.search.clone().ok()
    }

    /// `/etc/gitattributes` (Unix) and `<xdg>/git/attributes`.
    pub(crate) fn attribute_files(&self) -> &[PathBuf] {
        &self.attributes
    }

    /// `GIT_CEILING_DIRECTORIES`, absolute entries only (as Git ignores the others).
    pub(crate) fn ceilings(&self) -> &[PathBuf] {
        &self.ceilings
    }

    /// Sets libgit2's process-wide search paths from this context, once. The same paths again are fine; other paths
    /// are refused. Call before the first libgit2 handle reads configuration.
    pub(crate) fn activate(&self) -> Result<(), Decline> {
        // Whichever unit test came first would decide for all of them: only the one configuration that they all share
        // ([`unit_test_git`]) may be claimed here.
        #[cfg(test)]
        assert!(
            std::env::var_os(crate::network_stage::IN_OWN_PROCESS).is_some()
                || SHARED_BY_UNIT_TESTS.get().is_some_and(|shared| self.search.as_ref() == Ok(shared)),
            "a unit test must not claim libgit2's search paths, which all tests of this program share: \
             use `config_context::unit_test_git`, `network_stage::in_own_process`, or a program of its own below `tests`"
        );
        if let Some(blocked) = &self.blocked {
            return Err(blocked.clone());
        }
        let wanted = self.search.clone()?;
        set_search_paths(wanted, Owner::Native)?;
        let system = self.attribute_system.iter().map(|file| (file.clone(), false));
        let own = self.attribute_global.iter().map(|file| (file.clone(), true));
        *ATTRIBUTES.lock().unwrap() = system.chain(own).collect();
        Ok(())
    }

    /// Whether libgit2 reads the configuration of this context, so that [`ConfigContext::locations`] names all its files.
    pub(crate) fn is_active(&self) -> bool {
        let active = ACTIVE.lock().unwrap();
        self.blocked.is_none()
            && self.search.as_ref().is_ok_and(|own| active.as_ref().is_some_and(|(paths, _)| paths == own))
    }
}

/// Who set libgit2's process-wide search paths. The built-in engine owns them: its context is built from the
/// environment, not from a Git installation. A command Git's alignment (tests and tooling only) sets them only
/// while no built-in engine has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    Native,
    Command,
}

static ACTIVE: Mutex<Option<(SearchPaths, Owner)>> = Mutex::new(None);

/// What to do with `wanted` from `owner` when `active` is in place.
#[derive(Debug, PartialEq, Eq)]
enum Plan {
    /// Already in place.
    Keep,
    /// Set them (first use, or the built-in engine taking them over).
    Set,
    Refuse(&'static str),
}

/// Every level `wanted` names is the same in `current` (a level it leaves out, `None`, is not compared).
fn covers(current: &SearchPaths, wanted: &SearchPaths) -> bool {
    let same = |have: &Option<PathBuf>, want: &Option<PathBuf>| want.is_none() || have == want;
    same(&current.system, &wanted.system)
        && same(&current.global, &wanted.global)
        && same(&current.xdg, &wanted.xdg)
        && same(&current.programdata, &wanted.programdata)
}

fn plan(active: Option<&(SearchPaths, Owner)>, wanted: &SearchPaths, owner: Owner) -> Plan {
    match active {
        None => Plan::Set,
        Some((current, _)) if current == wanted => Plan::Keep,
        // A command Git's alignment names three levels and leaves the program-data one alone (None); the built-in engine
        // points that one at nothing. The same three folders are the same configuration, whoever set them first.
        Some((current, _)) if owner == Owner::Command && covers(current, wanted) => Plan::Keep,
        // The built-in engine's configuration is the app's: it replaces what a command Git's alignment set, so it never
        // fails because a command Git ran first in the same process.
        Some((_, Owner::Command)) if owner == Owner::Native => Plan::Set,
        // And a command Git's alignment never replaces it: the command route asks Git itself instead.
        Some((_, Owner::Native)) if owner == Owner::Command => {
            Plan::Refuse("Simple Git Desktop owns libgit2's search paths in this process")
        }
        Some(_) => Plan::Refuse(
            "libgit2 was already set up for another configuration in this process (search paths are process-wide)",
        ),
    }
}

/// The attributes files outside the repositories, of the context last activated, each with whether it is the person's own
/// (which `core.attributesFile` replaces): for code that has a libgit2 handle and no [`Git`](crate::Git).
static ATTRIBUTES: Mutex<Vec<(PathBuf, bool)>> = Mutex::new(Vec::new());

pub(crate) fn active_attribute_files() -> Vec<(PathBuf, bool)> {
    ATTRIBUTES.lock().unwrap().clone()
}

/// The search paths of the one test configuration that unit tests of the library share; see [`unit_test_git`].
#[cfg(test)]
static SHARED_BY_UNIT_TESTS: std::sync::OnceLock<SearchPaths> = std::sync::OnceLock::new();

/// The built-in engine for a unit test: the private test environment (its HOME and XDG folders, no system file), the
/// same for every test of the program, so that it does not matter which of them claims libgit2's search paths first.
#[cfg(test)]
pub(crate) fn unit_test_git() -> crate::Git {
    let git = crate::index_tests::common::native(Vec::new());
    let paths = git.config_context().search.clone().expect("the test configuration is one the engine reads");
    assert_eq!(SHARED_BY_UNIT_TESTS.get_or_init(|| paths.clone()), &paths, "one configuration for all unit tests");
    git.config_context().activate().expect("claimed for the unit tests");
    git
}

/// Sets the paths for the process; Ok when they are in place (now or before), refused when they cannot be (see
/// [`plan`]). The command route's alignment (`native::align_search_paths`) goes through here too, as `Owner::Command`.
pub(crate) fn set_search_paths(wanted: SearchPaths, owner: Owner) -> Result<(), Decline> {
    let mut active = ACTIVE.lock().unwrap();
    match plan(active.as_ref(), &wanted, owner) {
        Plan::Keep => return Ok(()),
        Plan::Refuse(reason) => return Err(Decline::new(reason)),
        Plan::Set => {}
    }
    // SAFETY: libgit2's search paths are process-wide; this runs under the lock, once, before this process's first
    // handle reads configuration through them.
    let set = unsafe {
        use git2::{ConfigLevel, opts::set_search_path};
        let mut ok = true;
        for (level, path) in [
            (ConfigLevel::System, &wanted.system),
            (ConfigLevel::Global, &wanted.global),
            (ConfigLevel::XDG, &wanted.xdg),
            // libgit2 2.0 has no program-data level (%PROGRAMDATA%\Git\config), so there is nothing to turn off.
        ] {
            if let Some(path) = path {
                ok &= set_search_path(level, path).is_ok();
            }
        }
        ok
    };
    if !set {
        return Err(Decline::new("libgit2 refused the configuration search paths".to_string()));
    }
    *active = Some((wanted, owner));
    Ok(())
}

fn generated_root() -> PathBuf {
    std::env::temp_dir().join(GENERATED)
}

/// A folder holding `file_name` with `[include] path = <target>`, so libgit2 (which reads a fixed file name per search
/// folder) reads `target` under any name. The folder is named by a hash of the target's path and rewritten only when
/// its content differs. Other threads and other copies of the app use the same file: it is there as a whole or not at all.
fn include_directory(kind: &str, target: &Path, file_name: &str) -> std::io::Result<PathBuf> {
    let target = std::path::absolute(target).unwrap_or_else(|_| target.to_path_buf());
    let text = target.to_string_lossy().replace('\\', "/");
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    let folder = generated_root().join(format!("{kind}-{hash:016x}"));
    let quoted = text.replace('\\', "\\\\").replace('"', "\\\"");
    let content = format!("[include]\n\tpath = \"{quoted}\"\n");
    let file = folder.join(file_name);
    let is_there = || std::fs::read_to_string(&file).ok().as_deref() == Some(content.as_str());
    if !is_there() {
        std::fs::create_dir_all(&folder)?;
        let new = folder.join(format!("{file_name}-{}", crate::revisions::unique_name()));
        let placed = crate::written::write(&new, &content).and_then(|()| std::fs::rename(&new, &file));
        if let Err(error) = placed {
            let _ = std::fs::remove_file(&new);
            // (somebody else may have placed the same one meanwhile, which Windows can answer with a refusal)
            if !is_there() {
                return Err(error);
            }
        }
    }
    Ok(folder)
}

/// `HOME`; on Windows then `HOMEDRIVE` + `HOMEPATH` (when that folder exists), then `USERPROFILE`, as Git for Windows.
pub(crate) fn home_directory(variable: Variables<'_>) -> Option<PathBuf> {
    if let Some(home) = non_empty(variable("HOME")) {
        return Some(PathBuf::from(home));
    }
    if !cfg!(windows) {
        return None;
    }
    let (drive, path) = (non_empty(variable("HOMEDRIVE")), non_empty(variable("HOMEPATH")));
    if let (Some(drive), Some(path)) = (drive, path) {
        let combined = PathBuf::from(format!("{drive}{path}"));
        if combined.is_dir() {
            return Some(combined);
        }
    }
    non_empty(variable("USERPROFILE")).map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The file that leads to `GIT_CONFIG_GLOBAL` is never there in part: at a full disk there is none, and the next try makes it.
    #[test]
    fn the_file_that_names_the_configuration_is_there_as_a_whole_or_not_at_all() {
        let target = std::env::temp_dir().join(format!("sgd-named-{}", crate::revisions::unique_name()));
        let steps = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = steps.clone();
        let folder = generated_root();
        let there = move || -> Vec<PathBuf> {
            let text =
                std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|entry| entry.path().join("named"));
            text.filter(|file| file.exists()).collect()
        };
        let before = there();
        let look = there.clone();
        crate::native_write::set_failpoint(Some(Box::new(move |step| {
            seen.borrow_mut().push((step.to_string(), look()));
            Some(false)
        })));
        let failed = include_directory("test", &target, "named");
        crate::native_write::set_failpoint(None);
        assert!(failed.is_err());
        assert_eq!(steps.borrow().len(), 1);
        assert_eq!((&steps.borrow()[0].1, there()), (&before, before.clone()), "{:?}", steps.borrow()[0].0);
        let made = include_directory("test", &target, "named").unwrap();
        assert!(std::fs::read_to_string(made.join("named")).unwrap().starts_with("[include]"));
        assert_eq!(std::fs::read_dir(&made).unwrap().count(), 1, "a file was left behind");
        std::fs::remove_dir_all(made).unwrap();
    }

    #[test]
    fn the_folders_of_git_for_windows_come_in_its_order() {
        let root = std::env::temp_dir().join(format!("sgd-folders-{}", crate::revisions::unique_name()));
        for inside in ["usr", "ucrt64", "other"] {
            std::fs::create_dir_all(root.join(inside).join("bin")).unwrap();
        }
        let home = root.join("home");
        let found = folders_before_path(std::slice::from_ref(&root), Some(&home));
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(found, [root.join("ucrt64").join("bin"), root.join("usr").join("bin"), home.join("bin")]);
    }

    fn context(pairs: &[(&str, &str)]) -> ConfigContext {
        let map: std::collections::HashMap<String, String> =
            pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        ConfigContext::from_variables(&|key| map.get(key).cloned())
    }

    #[test]
    fn home_and_xdg_give_the_global_and_xdg_search_folders() {
        let c = context(&[("HOME", "/home/a"), ("XDG_CONFIG_HOME", "/cfg")]);
        let paths = c.search.unwrap();
        assert_eq!(paths.global, Some(PathBuf::from("/home/a")));
        assert_eq!(paths.xdg, Some(PathBuf::from("/cfg").join("git")));
        let c = context(&[("HOME", "/home/a")]);
        assert_eq!(c.search.unwrap().xdg, Some(PathBuf::from("/home/a").join(".config").join("git")));
    }

    #[test]
    fn the_program_data_level_is_always_off() {
        for variables in [
            vec![("HOME", "/h")],
            vec![("HOME", "/h"), ("PROGRAMDATA", "/pd")],
            vec![("HOME", "/h"), ("GIT_CONFIG_NOSYSTEM", "1")],
        ] {
            assert!(context(&variables).search.unwrap().programdata.unwrap().ends_with("none"), "{variables:?}");
        }
    }

    #[test]
    fn nosystem_switches_system_and_program_data_off() {
        let read = |value: &str| context(&[("HOME", "/h"), ("GIT_CONFIG_NOSYSTEM", value), ("GIT_CONFIG_SYSTEM", "")]);
        for value in ["1", "2", "-1", "yes", "ON"] {
            let paths = read(value).search.unwrap();
            assert!(paths.system.unwrap().ends_with("none"), "{value}");
            assert!(paths.programdata.unwrap().ends_with("none"), "{value}");
        }
    }

    #[test]
    fn nosystem_is_read_as_git_reads_a_yes_or_no() {
        let git = std::env::var_os("SIMPLE_GIT_DESKTOP_TEST_GIT");
        let folder = std::env::temp_dir().join(format!("simplegit-nosystem-unit-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("gitconfig");
        std::fs::write(&file, "[a]\n\tb = the system's\n").unwrap();
        let file = file.display().to_string();
        for value in ["1", "2", "-1", "0x1", "1k", "yes", "ON", "", "0", "no", "off", "False", "perhaps", "08", "1 "] {
            let c = context(&[("HOME", "/h"), ("GIT_CONFIG_NOSYSTEM", value), ("GIT_CONFIG_SYSTEM", &file)]);
            let paths = c.search.as_ref().ok().filter(|_| c.blocked().is_none());
            let ours = paths.map(|paths| !paths.system.as_ref().unwrap().ends_with("none"));
            let expected = boolean(value).map(|off| !off);
            assert_eq!(ours, expected, "{value:?}");
            let Some(git) = &git else { continue };
            let asked = std::process::Command::new(git)
                .args(["config", "--get", "a.b"])
                .current_dir(&folder)
                .env("GIT_CONFIG_NOSYSTEM", value)
                .env("GIT_CONFIG_SYSTEM", &file)
                .output()
                .unwrap();
            let gits = match asked.status.code() {
                Some(0) => Some(true),
                Some(1) => Some(false),
                _ => None,
            };
            assert_eq!(gits, expected, "{value:?}: {}", String::from_utf8_lossy(&asked.stderr));
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn git_config_global_keeps_the_xdg_folder_for_ignore_and_attributes() {
        let folder = std::env::temp_dir().join(format!("simplegit-xdg-unit-{}", std::process::id()));
        let git = folder.join("git");
        std::fs::create_dir_all(&git).unwrap();
        let xdg = folder.display().to_string();
        let global = folder.join("global.cfg").display().to_string();
        let pairs = [("HOME", "/h"), ("XDG_CONFIG_HOME", xdg.as_str()), ("GIT_CONFIG_GLOBAL", global.as_str())];
        // No XDG configuration file: the folder stays, so `$XDG/git/ignore` and `attributes` are still found.
        let c = context(&pairs);
        assert_eq!(c.search.clone().unwrap().xdg, Some(git.clone()));
        assert!(c.blocked().is_none());
        assert_eq!(c.attribute_global, Some(git.join("attributes")));
        // An XDG configuration file Git ignores under GIT_CONFIG_GLOBAL but libgit2 would read: said, not read.
        std::fs::write(git.join("config"), "[user]\n\tname = Ignored\n").unwrap();
        let c = context(&pairs);
        let reason = c.blocked().expect("a reason").to_string();
        assert!(reason.contains("GIT_CONFIG_GLOBAL") && reason.contains("exists"), "{reason}");
        let _ = std::fs::remove_dir_all(&folder);
    }

    fn paths(tag: &str) -> SearchPaths {
        SearchPaths { global: Some(PathBuf::from(tag)), ..Default::default() }
    }

    #[test]
    fn a_command_gits_alignment_agrees_with_the_built_in_engines_paths_that_name_the_same_folders() {
        // The built-in engine points the program-data level at nothing; a command Git's alignment names three levels
        // and leaves that one out. Before, those two were "other paths" and every parity read after a built-in engine's
        // first use in the same process declined with "configuration folders differ" (12 tests, in a parallel run).
        let engine = SearchPaths {
            system: Some(PathBuf::from("sys")),
            global: Some(PathBuf::from("home")),
            xdg: Some(PathBuf::from("xdg")),
            programdata: Some(PathBuf::from("nothing")),
        };
        let command = SearchPaths { programdata: None, ..engine.clone() };
        assert_eq!(plan(Some(&(engine.clone(), Owner::Native)), &command, Owner::Command), Plan::Keep);
        // A named level that differs is still refused.
        let other = SearchPaths { xdg: Some(PathBuf::from("elsewhere")), ..command };
        assert!(matches!(plan(Some(&(engine, Owner::Native)), &other, Owner::Command), Plan::Refuse(_)));
    }

    #[test]
    fn the_built_in_engine_owns_the_search_paths_and_a_command_gits_alignment_never_displaces_it() {
        let (first, second) = (paths("one"), paths("two"));
        // First use sets them; the same again is already in place.
        assert_eq!(plan(None, &first, Owner::Command), Plan::Set);
        assert_eq!(plan(Some(&(first.clone(), Owner::Command)), &first, Owner::Native), Plan::Keep);
        // The built-in engine replaces what a command Git's alignment set, whichever ran first.
        assert_eq!(plan(Some(&(first.clone(), Owner::Command)), &second, Owner::Native), Plan::Set);
        // The alignment never replaces the built-in engine's: the command route asks Git itself.
        assert!(matches!(plan(Some(&(first.clone(), Owner::Native)), &second, Owner::Command), Plan::Refuse(_)));
        // Two different contexts of one kind are refused, as before.
        assert!(matches!(plan(Some(&(first.clone(), Owner::Native)), &second, Owner::Native), Plan::Refuse(_)));
        assert!(matches!(plan(Some(&(first, Owner::Command)), &second, Owner::Command), Plan::Refuse(_)));
    }

    #[test]
    fn unsupported_variables_are_named() {
        let c = context(&[("HOME", "/h"), ("GIT_CONFIG_PARAMETERS", "'a.b=c'")]);
        assert!(c.blocked().unwrap().to_string().contains("GIT_CONFIG_PARAMETERS"));
        let c = context(&[("HOME", "/h"), ("GIT_CONFIG_COUNT", "1"), ("GIT_CONFIG_KEY_0", "core.autocrlf")]);
        assert!(c.blocked().unwrap().to_string().contains("core.autocrlf"));
        for (key, named) in [("core.hooksPath", "core.hooksPath"), ("Protocol.file.allow", "Protocol.file.allow")] {
            let c = context(&[("HOME", "/h"), ("GIT_CONFIG_COUNT", "1"), ("GIT_CONFIG_KEY_0", key)]);
            assert!(c.blocked().unwrap().to_string().contains(named), "{key}");
        }
        let c = context(&[("HOME", "/h"), ("GIT_CONFIG_COUNT", "1"), ("GIT_CONFIG_KEY_0", "core.fsmonitor")]);
        assert!(c.blocked().is_none());
    }
}

/// libgit2's search paths are one for the whole process. The built-in engine sets them once; a second engine with another
/// configuration is refused by name on every route that reads through libgit2, and the first engine goes on.
#[cfg(test)]
mod process_wide_tests {
    use crate::{Cancel, Git};
    use std::path::Path;

    #[test]
    fn a_second_engine_with_another_configuration_is_refused_by_name_on_every_route() {
        crate::network_stage::in_own_process(
            "config_context::process_wide_tests::a_second_engine_with_another_configuration_is_refused_by_name_on_every_route",
            body,
        );
    }

    fn engine(global: &Path) -> Git {
        Git::native([("GIT_CONFIG_GLOBAL".to_string(), global.to_string_lossy().into_owned())])
    }

    fn body() {
        let root = std::env::temp_dir().join(format!("simplegit-twoengines-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(&root).unwrap();
        let repo_path = root.join("repo");
        let repo = git2::Repository::init(&repo_path).unwrap();
        std::fs::write(repo_path.join("a.txt"), "a\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("a.txt")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let signature = git2::Signature::now("Ann", "ann@example.com").unwrap();
        repo.commit(Some("HEAD"), &signature, &signature, "one", &tree, &[]).unwrap();
        let (one, two) = (root.join("one.gitconfig"), root.join("two.gitconfig"));
        std::fs::write(&one, "[user]\n\tname = One\n").unwrap();
        std::fs::write(&two, "[user]\n\tname = Two\n").unwrap();
        let (first, second) = (engine(&one), engine(&two));

        // the first engine sets the search paths, and reads through them
        let location = first.open(&repo_path).expect("the first engine opens");
        first.read_branch_details(&location, &Cancel::new()).expect("the first engine reads");

        let refused = |route: &str, said: String| {
            assert!(said.contains("another configuration"), "{route}: {said}");
        };
        refused("open", format!("{:#}", second.open(&repo_path).unwrap_err()));
        refused("branch details", format!("{:#}", second.read_branch_details(&location, &Cancel::new()).unwrap_err()));
        refused("attributes", second.standard_attribute_locations().err().expect("refused").to_string());
        assert!(second.engine().open(&second, &repo_path, &location).is_none(), "the handle pool opened a handle");
        refused(
            "remote config",
            format!(
                "{:#}",
                crate::native_remote_config::save_remote(&second, &location, "origin", "x", true).unwrap_err()
            ),
        );
        let target = root.join("cloned");
        refused(
            "clone",
            format!(
                "{:#}",
                second.clone_repository(&repo_path.to_string_lossy(), &target, &Cancel::new(), None).unwrap_err()
            ),
        );
        assert!(!target.exists(), "the refused clone left a folder");
        let notice = crate::network_clone_files::after_checkout(&second, &repo);
        refused("attribute pass", notice.join(" "));

        // and the first engine is not disturbed by the refusals
        first.read_branch_details(&location, &Cancel::new()).expect("the first engine still reads");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
