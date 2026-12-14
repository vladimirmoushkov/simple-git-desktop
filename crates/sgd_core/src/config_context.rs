//! The configuration context of the built-in Git engine: where it reads the system, XDG and global configuration, and
//! which environment it cannot honour. It replaces `git var -l` and `git-locations-v1.json` (`locations.rs`), which
//! ask an installed Git, in native mode.
//!
//! Built from the process environment (and the variables a `Git` instance carries): `HOME` (Windows: `HOME`, then
//! `HOMEDRIVE` + `HOMEPATH`, then `USERPROFILE`, as Git for Windows does), `XDG_CONFIG_HOME`, `GIT_CONFIG_GLOBAL`,
//! `GIT_CONFIG_SYSTEM`, `GIT_CONFIG_NOSYSTEM` and `GIT_CEILING_DIRECTORIES`. Scopes and precedence are Git's: system,
//! XDG, global (`~/.gitconfig`), local, worktree. The policy for the system scope: `GIT_CONFIG_SYSTEM` when set,
//! `GIT_CONFIG_NOSYSTEM` honoured, otherwise `/etc/gitconfig` on Unix and `%PROGRAMDATA%\Git\config` on Windows. No path
//! is derived from a Git installation.
//!
//! libgit2 finds its configuration through process-wide search paths, so they are set once, from the first context,
//! before the first handle is opened (`activate`). A second context with other paths in the same process is refused
//! (`Decline`), and the reads that depend on configuration then return `Unsupported`. libgit2 reads a fixed file name in
//! each search folder (`.gitconfig`, `gitconfig`), so a `GIT_CONFIG_GLOBAL` or `GIT_CONFIG_SYSTEM` file with another
//! name is reached through a small generated file that includes it (`[include] path = ...`): the file itself is read
//! live, whatever its name.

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
}

/// The value of a variable, or None when unset.
pub(crate) type Variables<'a> = &'a dyn Fn(&str) -> Option<String>;

fn truthy(value: Option<String>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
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

        // Global: GIT_CONFIG_GLOBAL replaces ~/.gitconfig and the XDG file; /dev/null and NUL mean none.
        match variable("GIT_CONFIG_GLOBAL") {
            Some(file) => {
                paths.xdg = Some(nothing.clone());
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
        // otherwise /etc/gitconfig on Unix and %PROGRAMDATA%\Git\config on Windows. Nothing from a Git installation.
        if truthy(variable("GIT_CONFIG_NOSYSTEM")) {
            paths.system = Some(nothing.clone());
            paths.programdata = Some(nothing.clone());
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
                        // libgit2 would look for a Git installation next to git.exe on PATH: not here.
                        paths.system = Some(nothing.clone());
                        if let Some(data) = non_empty(variable("PROGRAMDATA")) {
                            let folder = PathBuf::from(data).join("Git");
                            config_system = Some(folder.join("config"));
                            paths.programdata = Some(folder);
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
                blocked = Some(Decline::new(format!("{name} is set and the built-in Git engine does not read it")));
                break;
            }
        }
        if blocked.is_none()
            && let Some(count) = non_empty(variable("GIT_CONFIG_COUNT"))
        {
            blocked = match count.trim().parse::<i32>() {
                Ok(count) if (0..=64).contains(&count) => (0..count).find_map(|index| {
                    let Some(key) = variable(&format!("GIT_CONFIG_KEY_{index}")) else {
                        return Some(Decline::new("GIT_CONFIG_COUNT is set without all of its keys".to_string()));
                    };
                    let key = key.to_ascii_lowercase();
                    // Settings that cannot change what a read shows.
                    let harmless = matches!(key.as_str(), "core.fsmonitor" | "core.hookspath" | "core.untrackedcache")
                        || ["protocol.", "maintenance.", "gc.", "credential."]
                            .iter()
                            .any(|prefix| key.starts_with(prefix));
                    (!harmless).then(|| {
                        Decline::new(format!(
                            "GIT_CONFIG_COUNT sets {key}, which the built-in Git engine does not read"
                        ))
                    })
                }),
                _ => Some(Decline::new("GIT_CONFIG_COUNT is not a usable number".to_string())),
            };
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
        }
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
        if let Some(blocked) = &self.blocked {
            return Err(blocked.clone());
        }
        let wanted = self.search.clone()?;
        set_search_paths(wanted)
    }
}

static ACTIVE: Mutex<Option<SearchPaths>> = Mutex::new(None);

/// Sets the paths once for the process; true-ish (Ok) when they are in place (now or before), refused when another
/// set is already in use. The command route's alignment (`native::align_search_paths`) goes through here too.
pub(crate) fn set_search_paths(wanted: SearchPaths) -> Result<(), Decline> {
    let mut active = ACTIVE.lock().unwrap();
    if let Some(current) = active.as_ref() {
        return if *current == wanted {
            Ok(())
        } else {
            Err(Decline::new(
                "libgit2 was already set up for another configuration in this process (search paths are process-wide)"
                    .to_string(),
            ))
        };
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
            (ConfigLevel::ProgramData, &wanted.programdata),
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
    *active = Some(wanted);
    Ok(())
}

fn generated_root() -> PathBuf {
    std::env::temp_dir().join(GENERATED)
}

/// A folder holding `file_name` with `[include] path = <target>`, so libgit2 (which reads a fixed file name per search
/// folder) reads `target` under any name. The folder is named by a hash of the target's path and rewritten only when
/// its content differs.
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
    if std::fs::read_to_string(&file).ok().as_deref() != Some(content.as_str()) {
        std::fs::create_dir_all(&folder)?;
        std::fs::write(&file, content)?;
    }
    Ok(folder)
}

/// `HOME`; on Windows then `HOMEDRIVE` + `HOMEPATH` (when that folder exists), then `USERPROFILE`, as Git for Windows.
fn home_directory(variable: Variables<'_>) -> Option<PathBuf> {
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
    fn nosystem_switches_system_and_program_data_off() {
        let c = context(&[("HOME", "/h"), ("GIT_CONFIG_NOSYSTEM", "1")]);
        let paths = c.search.unwrap();
        assert!(paths.system.unwrap().ends_with("none"));
        assert!(paths.programdata.unwrap().ends_with("none"));
    }

    #[test]
    fn unsupported_variables_are_named() {
        let c = context(&[("HOME", "/h"), ("GIT_CONFIG_PARAMETERS", "'a.b=c'")]);
        assert!(c.blocked().unwrap().to_string().contains("GIT_CONFIG_PARAMETERS"));
        let c = context(&[("HOME", "/h"), ("GIT_CONFIG_COUNT", "1"), ("GIT_CONFIG_KEY_0", "core.autocrlf")]);
        assert!(c.blocked().unwrap().to_string().contains("core.autocrlf"));
        let c = context(&[("HOME", "/h"), ("GIT_CONFIG_COUNT", "1"), ("GIT_CONFIG_KEY_0", "core.fsmonitor")]);
        assert!(c.blocked().is_none());
    }
}
