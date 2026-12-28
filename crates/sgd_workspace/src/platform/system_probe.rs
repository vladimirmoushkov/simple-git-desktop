//! Port of `Platform/SystemProbe.cs`: `ISystemProbe`, `KnownFolder`, `OsPaths` and the real `SystemProbe`.
//!
//! The read-only view of the machine that tool discovery and launch planning use: files, folders, environment
//! variables and well-known folders, with the path rules of one OS. The real probe (`MachineProbe`; C#:
//! `SystemProbe`, the class next to the `ISystemProbe` interface) reads this machine; tests use `FakeProbe` for any
//! OS, so discovery for macOS and Linux is checked on Windows too.
//!
//! Deviations: the C# interface `ISystemProbe` is the trait `SystemProbe` here and the class is `MachineProbe`;
//! `RealPath` uses `fs::canonicalize` (C# resolves link targets by hand) and strips Windows' `\\?\` prefix; the
//! well-known folders of Windows come from `SHGetKnownFolderPath` as `Environment.GetFolderPath` does.

use std::collections::HashSet;

use super::{OsFamily, OsInfo};

/// The read-only view of the machine. C#: `ISystemProbe`. Blocking file checks: call off the UI thread.
pub trait SystemProbe: Send + Sync {
    fn os(&self) -> OsFamily;
    fn file_exists(&self, path: &str) -> bool;
    fn directory_exists(&self, path: &str) -> bool;

    /// Sub-folders of `path` whose name matches `pattern` (`*` and `?` wildcards), as full paths.
    fn directories(&self, path: &str, pattern: &str) -> Vec<String>;

    fn environment(&self, name: &str) -> Option<String>;

    /// A well-known folder ("" when the OS has none).
    fn folder(&self, folder: KnownFolder) -> String;

    /// Windows named pipes (names only, without `\\.\pipe\`); empty elsewhere.
    fn named_pipes(&self) -> Vec<String>;

    /// The path with every symbolic link resolved (merged-/usr systems: `/bin/git` is `/usr/bin/git`), for
    /// recognizing one file under two names. The path itself when it cannot be resolved.
    fn real_path(&self, path: &str) -> String {
        path.to_string()
    }
}

/// C#: `KnownFolder`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KnownFolder {
    Home,
    LocalAppData,
    ProgramFiles,
    ProgramFilesX86,
    System,
    Windows,
}

/// Path rules of an OS, independent of the OS the code runs on (so tests can simulate any of them). C#: `OsPaths`.
pub struct OsPaths;

impl OsPaths {
    pub fn separator(os: OsFamily) -> char {
        if os == OsFamily::Windows { '\\' } else { '/' }
    }

    pub fn list_separator(os: OsFamily) -> char {
        if os == OsFamily::Windows { ';' } else { ':' }
    }

    /// The key two paths have in common when the OS compares them as equal: ordinal on Linux, ignoring case
    /// elsewhere (C#: `Comparer`; Rust has no comparer objects, so sets hold keys).
    pub fn key(os: OsFamily, path: &str) -> String {
        if os == OsFamily::Linux { path.to_string() } else { path.to_uppercase() }
    }

    pub fn equals(os: OsFamily, left: &str, right: &str) -> bool {
        Self::key(os, left) == Self::key(os, right)
    }

    pub fn join(os: OsFamily, parts: &[&str]) -> String {
        let separator = Self::separator(os);
        let mut result = String::new();
        for raw in parts {
            if raw.is_empty() {
                continue;
            }
            let part = if os == OsFamily::Windows { raw.replace('/', "\\") } else { raw.to_string() };
            if result.is_empty() {
                result = part;
            } else {
                result = format!(
                    "{}{}{}",
                    result.trim_end_matches(separator),
                    separator,
                    part.trim_start_matches(separator)
                );
            }
        }
        result
    }

    /// Windows: a drive path (`C:\…`) or a UNC path; elsewhere: starts with `/`.
    pub fn is_absolute(os: OsFamily, path: Option<&str>) -> bool {
        let Some(path) = path else { return false };
        if path.trim().is_empty() {
            return false;
        }
        if os != OsFamily::Windows {
            return path.starts_with('/');
        }
        let mut chars = path.chars();
        let (first, second, third) = (chars.next(), chars.next(), chars.next());
        matches!((first, second, third), (Some(letter), Some(':'), Some('\\' | '/')) if letter.is_ascii_alphabetic())
            || path.starts_with("\\\\")
    }

    fn separators(os: OsFamily) -> &'static [char] {
        if os == OsFamily::Windows { &['\\', '/'] } else { &['/'] }
    }

    pub fn parent(os: OsFamily, path: &str) -> Option<String> {
        let trimmed = path.trim_end_matches([Self::separator(os), '/']);
        let index = trimmed.rfind(Self::separators(os))?;
        if index == 0 {
            return if os == OsFamily::Windows { None } else { Some("/".to_string()) };
        }
        let parent = &trimmed[..index];
        let mut chars = parent.chars();
        if os == OsFamily::Windows && parent.chars().count() == 2 && chars.nth(1) == Some(':') {
            Some(format!("{parent}\\"))
        } else {
            Some(parent.to_string())
        }
    }

    pub fn file_name(os: OsFamily, path: &str) -> String {
        let trimmed = path.trim_end_matches([Self::separator(os), '/']);
        match trimmed.rfind(Self::separators(os)) {
            Some(index) => trimmed[index + 1..].to_string(),
            None => trimmed.to_string(),
        }
    }

    /// The fully qualified directories on PATH, in order, without duplicates.
    pub fn path_directories(probe: &dyn SystemProbe) -> Vec<String> {
        let os = probe.os();
        let mut seen = HashSet::new();
        probe
            .environment("PATH")
            .unwrap_or_default()
            .split(Self::list_separator(os))
            .map(|directory| directory.trim().trim_matches('"').to_string())
            .filter(|directory| !directory.is_empty() && Self::is_absolute(os, Some(directory)))
            .filter(|directory| seen.insert(Self::key(os, directory)))
            .collect()
    }

    /// Finds a program on PATH (Windows adds `.exe` when the name has no extension).
    pub fn find_on_path(probe: &dyn SystemProbe, name: &str) -> Option<String> {
        let os = probe.os();
        if Self::is_absolute(os, Some(name)) {
            return probe.file_exists(name).then(|| name.to_string());
        }
        let file = if os == OsFamily::Windows && !Self::has_extension(name) {
            format!("{name}.exe")
        } else {
            name.to_string()
        };
        Self::path_directories(probe)
            .into_iter()
            .map(|directory| Self::join(os, &[&directory, &file]))
            .find(|candidate| probe.file_exists(candidate))
    }

    /// .NET's `Path.HasExtension`: a `.` in the last path part that is not its last character.
    pub fn has_extension(name: &str) -> bool {
        let part = name.rsplit(['\\', '/']).next().unwrap_or("");
        part.rfind('.').is_some_and(|index| index + 1 < part.len())
    }
}

/// The probe for the machine this process runs on. C#: `SystemProbe`.
#[derive(Debug, Clone, Copy, Default)]
pub struct MachineProbe;

impl SystemProbe for MachineProbe {
    fn os(&self) -> OsFamily {
        OsInfo::current()
    }

    fn file_exists(&self, path: &str) -> bool {
        std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
    }

    fn directory_exists(&self, path: &str) -> bool {
        std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir())
    }

    fn directories(&self, path: &str, pattern: &str) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(path) else { return Vec::new() };
        let case_sensitive = self.os() == OsFamily::Linux;
        let mut found: Vec<String> = entries
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .filter(|entry| wildcard_matches(pattern, &entry.file_name().to_string_lossy(), case_sensitive))
            .map(|entry| entry.path().to_string_lossy().into_owned())
            .collect();
        found.sort();
        found
    }

    fn environment(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn real_path(&self, path: &str) -> String {
        match std::fs::canonicalize(path) {
            Ok(resolved) => strip_verbatim(&resolved.to_string_lossy()),
            Err(_) => path.to_string(),
        }
    }

    fn folder(&self, folder: KnownFolder) -> String {
        known_folder(folder)
    }

    fn named_pipes(&self) -> Vec<String> {
        if !cfg!(windows) {
            return Vec::new();
        }
        match std::fs::read_dir(r"\\.\pipe\") {
            Ok(entries) => entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect(),
            Err(_) => Vec::new(),
        }
    }
}

/// `fs::canonicalize` answers `\\?\C:\…` on Windows; the rest of the app writes `C:\…`.
fn strip_verbatim(path: &str) -> String {
    match path.strip_prefix(r"\\?\") {
        Some(rest) if rest.chars().nth(1) == Some(':') => rest.to_string(),
        _ => path.to_string(),
    }
}

/// `*` (any run) and `?` (one character), as `Directory.EnumerateDirectories` reads a pattern.
fn wildcard_matches(pattern: &str, name: &str, case_sensitive: bool) -> bool {
    let fold = |text: &str| -> Vec<char> {
        if case_sensitive { text.chars().collect() } else { text.to_uppercase().chars().collect() }
    };
    let (pattern, name) = (fold(pattern), fold(name));
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, n));
            p += 1;
        } else if let Some((star_p, star_n)) = star {
            p = star_p + 1;
            n = star_n + 1;
            star = Some((star_p, star_n + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

#[cfg(windows)]
fn known_folder(folder: KnownFolder) -> String {
    #[repr(C)]
    struct Guid(u32, u16, u16, [u8; 8]);

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(id: *const Guid, flags: u32, token: *mut core::ffi::c_void, path: *mut *mut u16)
        -> i32;
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(memory: *mut core::ffi::c_void);
    }

    let id = match folder {
        // FOLDERID_Profile, FOLDERID_LocalAppData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86,
        // FOLDERID_System, FOLDERID_Windows.
        KnownFolder::Home => Guid(0x5E6C858F, 0x0E22, 0x4760, [0x9A, 0xFE, 0xEA, 0x33, 0x17, 0xB6, 0x71, 0x73]),
        KnownFolder::LocalAppData => Guid(0xF1B32785, 0x6FBA, 0x4FCF, [0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15, 0x70, 0x91]),
        KnownFolder::ProgramFiles => Guid(0x905E63B6, 0xC1BF, 0x494E, [0xB2, 0x9C, 0x65, 0xB7, 0x32, 0xD3, 0xD2, 0x1A]),
        KnownFolder::ProgramFilesX86 => {
            Guid(0x7C5A40EF, 0xA0FB, 0x4BFC, [0x87, 0x4A, 0xC0, 0xF2, 0xE0, 0xB9, 0xFA, 0x8E])
        }
        KnownFolder::System => Guid(0x1AC14E77, 0x02E7, 0x4E5D, [0xB7, 0x44, 0x2E, 0xB1, 0xAE, 0x51, 0x98, 0xB7]),
        KnownFolder::Windows => Guid(0xF38BF404, 0x1D43, 0x42F2, [0x93, 0x05, 0x67, 0xDE, 0x0B, 0x28, 0xFC, 0x23]),
    };
    let mut raw: *mut u16 = std::ptr::null_mut();
    // SAFETY: `id` outlives the call, a null token means the current user, and on success `raw` is a
    // NUL-terminated UTF-16 string that `CoTaskMemFree` releases (also after a failure, as the documentation asks).
    unsafe {
        let code = SHGetKnownFolderPath(&id, 0, std::ptr::null_mut(), &mut raw);
        let mut text = String::new();
        if code >= 0 && !raw.is_null() {
            let mut length = 0;
            while *raw.add(length) != 0 {
                length += 1;
            }
            text = String::from_utf16_lossy(std::slice::from_raw_parts(raw, length));
        }
        if !raw.is_null() {
            CoTaskMemFree(raw.cast());
        }
        text
    }
}

#[cfg(not(windows))]
fn known_folder(folder: KnownFolder) -> String {
    let home = || std::env::home_dir().map(|path| path.to_string_lossy().into_owned()).unwrap_or_default();
    match folder {
        KnownFolder::Home => home(),
        // .NET's LocalApplicationData on Linux and macOS: $XDG_DATA_HOME, else ~/.local/share.
        KnownFolder::LocalAppData => match std::env::var("XDG_DATA_HOME") {
            Ok(data) if data.starts_with('/') => data,
            _ => {
                let home = home();
                if home.is_empty() { home } else { format!("{home}/.local/share") }
            }
        },
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::fake_probe::FakeProbe;

    #[test]
    fn paths_follow_the_rules_of_the_simulated_os() {
        assert_eq!(OsPaths::join(OsFamily::Windows, &["C:/Users/", "/alex", "", "x"]), r"C:\Users\alex\x");
        assert_eq!(OsPaths::join(OsFamily::Linux, &["/usr/", "/bin", "git"]), "/usr/bin/git");
        assert!(OsPaths::is_absolute(OsFamily::Windows, Some(r"C:\x")));
        assert!(OsPaths::is_absolute(OsFamily::Windows, Some("c:/x")));
        assert!(OsPaths::is_absolute(OsFamily::Windows, Some(r"\\server\share")));
        assert!(!OsPaths::is_absolute(OsFamily::Windows, Some(r"relative\bin")));
        assert!(!OsPaths::is_absolute(OsFamily::Windows, Some("C:")));
        assert!(!OsPaths::is_absolute(OsFamily::Linux, Some("relative")));
        assert!(!OsPaths::is_absolute(OsFamily::Linux, Some("  ")));
        assert!(!OsPaths::is_absolute(OsFamily::Linux, None));

        assert_eq!(OsPaths::parent(OsFamily::Windows, r"C:\dev\a.cs").as_deref(), Some(r"C:\dev"));
        assert_eq!(OsPaths::parent(OsFamily::Windows, r"C:\dev").as_deref(), Some(r"C:\"));
        assert_eq!(OsPaths::parent(OsFamily::Windows, "C:"), None);
        assert_eq!(OsPaths::parent(OsFamily::Linux, "/home").as_deref(), Some("/"));
        assert_eq!(OsPaths::parent(OsFamily::Linux, "/home/alex/").as_deref(), Some("/home"));
        assert_eq!(OsPaths::parent(OsFamily::Linux, "relative"), None);
        assert_eq!(OsPaths::file_name(OsFamily::Windows, r"C:\dev\a.cs"), "a.cs");
        assert_eq!(OsPaths::file_name(OsFamily::Linux, "/Applications/Zed.app/"), "Zed.app");
        assert_eq!(OsPaths::file_name(OsFamily::Linux, "plain"), "plain");
    }

    #[test]
    fn path_directories_are_absolute_trimmed_and_distinct_for_the_os() {
        let windows = FakeProbe::new(OsFamily::Windows)
            .with_env("PATH", r#"D:\tools; "C:\Program Files\Git\cmd" ;relative\bin;;d:\TOOLS"#);
        assert_eq!(OsPaths::path_directories(&windows), [r"D:\tools", r"C:\Program Files\Git\cmd"]);
        let linux = FakeProbe::new(OsFamily::Linux).with_env("PATH", "/usr/bin:/usr/BIN:bin:/usr/bin");
        assert_eq!(OsPaths::path_directories(&linux), ["/usr/bin", "/usr/BIN"]);
        assert!(OsPaths::path_directories(&FakeProbe::new(OsFamily::Linux)).is_empty());
    }

    #[test]
    fn find_on_path_adds_exe_on_windows_only() {
        let windows = FakeProbe::new(OsFamily::Windows)
            .with_files([r"D:\bin\wt.exe", r"D:\bin\tool.cmd"])
            .with_env("PATH", r"D:\bin");
        assert_eq!(OsPaths::find_on_path(&windows, "wt").as_deref(), Some(r"D:\bin\wt.exe"));
        assert_eq!(OsPaths::find_on_path(&windows, "tool.cmd").as_deref(), Some(r"D:\bin\tool.cmd"));
        assert_eq!(OsPaths::find_on_path(&windows, r"D:\bin\wt.exe").as_deref(), Some(r"D:\bin\wt.exe"));
        assert_eq!(OsPaths::find_on_path(&windows, r"D:\bin\gone.exe"), None);
        let linux = FakeProbe::new(OsFamily::Linux).with_files(["/usr/bin/wt.exe"]).with_env("PATH", "/usr/bin");
        assert_eq!(OsPaths::find_on_path(&linux, "wt"), None);
    }

    #[test]
    fn has_extension_reads_the_last_part_like_dotnet() {
        assert!(OsPaths::has_extension("code.exe"));
        assert!(OsPaths::has_extension(r"C:\dir.x\a.b"));
        assert!(!OsPaths::has_extension("wt"));
        assert!(!OsPaths::has_extension(r"C:\dir.x\wt"));
        assert!(!OsPaths::has_extension("name."));
    }

    #[test]
    fn wildcards_match_like_directory_enumeration() {
        assert!(wildcard_matches("JetBrains Rider*", "JetBrains Rider 2025.3", true));
        assert!(wildcard_matches("JetBrains Rider*", "jetbrains rider 2025.3", false));
        assert!(!wildcard_matches("JetBrains Rider*", "jetbrains rider 2025.3", true));
        assert!(wildcard_matches("a?c*z", "abcxyz", true));
        assert!(!wildcard_matches("a?c", "abcd", true));
        assert!(wildcard_matches("*", "", true));
    }

    #[test]
    fn the_machine_probe_reads_this_machines_files_and_folders() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().to_string_lossy().into_owned();
        std::fs::create_dir(folder.path().join("Alpha 1")).unwrap();
        std::fs::create_dir(folder.path().join("Alpha 2")).unwrap();
        std::fs::create_dir(folder.path().join("Beta")).unwrap();
        std::fs::write(folder.path().join("Alpha file"), "").unwrap();
        let file = folder.path().join("Beta").join("x.txt");
        std::fs::write(&file, "").unwrap();
        let file = file.to_string_lossy().into_owned();

        let probe = MachineProbe;
        assert!(probe.file_exists(&file) && !probe.directory_exists(&file));
        assert!(probe.directory_exists(&root) && !probe.file_exists(&root));
        assert!(!probe.file_exists("") && !probe.directory_exists("\0"));
        let found = probe.directories(&root, "Alpha*");
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|path| path.contains("Alpha ")));
        assert!(probe.directories(&format!("{root}/missing"), "*").is_empty());
        // A path that cannot be resolved comes back unchanged.
        assert_eq!(probe.real_path(&format!("{root}/missing")), format!("{root}/missing"));
        assert!(probe.file_exists(&probe.real_path(&file)));
        assert!(!probe.real_path(&file).starts_with(r"\\?\"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("Beta", folder.path().join("linked")).unwrap();
            assert_eq!(probe.real_path(&format!("{root}/linked/x.txt")), probe.real_path(&file));
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_windows_known_folders_exist() {
        let probe = MachineProbe;
        for folder in [
            KnownFolder::Home,
            KnownFolder::LocalAppData,
            KnownFolder::ProgramFiles,
            KnownFolder::ProgramFilesX86,
            KnownFolder::System,
            KnownFolder::Windows,
        ] {
            let path = probe.folder(folder);
            assert!(probe.directory_exists(&path), "{folder:?}: {path}");
        }
        assert!(probe.folder(KnownFolder::System).to_lowercase().ends_with(r"\system32"));
        assert!(probe.folder(KnownFolder::ProgramFilesX86).contains("(x86)"));
        // The pipe listing needs no pipe to exist; it must not fail.
        let _ = probe.named_pipes();
    }

    #[cfg(not(windows))]
    #[test]
    fn the_unix_known_folders_are_home_and_local_data_only() {
        let probe = MachineProbe;
        assert_eq!(probe.folder(KnownFolder::Windows), "");
        assert_eq!(probe.folder(KnownFolder::ProgramFiles), "");
        assert!(probe.named_pipes().is_empty());
    }
}
