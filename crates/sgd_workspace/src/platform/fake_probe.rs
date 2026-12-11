//! A machine of any OS made of a file list, folders, environment variables and named pipes: the tests'
//! `FakeProbe` (`PlatformDiscoveryTests.cs`). Public behind the `test-support` feature so `sgd_app`'s tests use it too.

use std::collections::{HashMap, HashSet};

use super::{KnownFolder, OsFamily, OsPaths, SystemProbe};

/// C#: `FakeProbe`. Build it with the `with_*` methods, then hand it over as an `Arc<dyn SystemProbe>`.
#[derive(Clone)]
pub struct FakeProbe {
    os: OsFamily,
    files: HashSet<String>,
    /// Folders by comparison key, holding the name as given.
    directories: HashMap<String, String>,
    /// Environment variables (`PATH`, `TERMINAL`, ...).
    pub variables: HashMap<String, String>,
    /// Well-known folders; the defaults are Alex's machine.
    pub folders: HashMap<KnownFolder, String>,
    pub pipes: Vec<String>,
    /// Folder links (`/bin` to `/usr/bin`): a path under a link resolves to the same path under its target.
    pub links: HashMap<String, String>,
}

impl FakeProbe {
    pub fn new(os: OsFamily) -> Self {
        let folders = match os {
            OsFamily::Windows => HashMap::from([
                (KnownFolder::Home, r"C:\Users\alex".to_string()),
                (KnownFolder::LocalAppData, r"C:\Users\alex\AppData\Local".to_string()),
                (KnownFolder::ProgramFiles, r"C:\Program Files".to_string()),
                (KnownFolder::ProgramFilesX86, r"C:\Program Files (x86)".to_string()),
                (KnownFolder::System, r"C:\Windows\System32".to_string()),
                (KnownFolder::Windows, r"C:\Windows".to_string()),
            ]),
            OsFamily::MacOs => HashMap::from([(KnownFolder::Home, "/Users/alex".to_string())]),
            OsFamily::Linux => HashMap::from([(KnownFolder::Home, "/home/alex".to_string())]),
        };
        Self {
            os,
            files: HashSet::new(),
            directories: HashMap::new(),
            variables: HashMap::new(),
            folders,
            pipes: Vec::new(),
            links: HashMap::new(),
        }
    }

    /// Adds files; every file's folders exist.
    pub fn with_files<S: AsRef<str>>(mut self, files: impl IntoIterator<Item = S>) -> Self {
        for file in files {
            self.add_file(file.as_ref());
        }
        self
    }

    pub fn with_directories<S: AsRef<str>>(mut self, directories: impl IntoIterator<Item = S>) -> Self {
        for directory in directories {
            self.directories.insert(OsPaths::key(self.os, directory.as_ref()), directory.as_ref().to_string());
        }
        self
    }

    pub fn with_env(mut self, name: &str, value: &str) -> Self {
        self.variables.insert(name.to_string(), value.to_string());
        self
    }

    pub fn with_pipes<S: AsRef<str>>(mut self, pipes: impl IntoIterator<Item = S>) -> Self {
        self.pipes.extend(pipes.into_iter().map(|pipe| pipe.as_ref().to_string()));
        self
    }

    pub fn with_link(mut self, link: &str, target: &str) -> Self {
        self.links.insert(link.to_string(), target.to_string());
        self
    }

    pub fn add_file(&mut self, path: &str) {
        self.files.insert(OsPaths::key(self.os, path));
        let mut parent = OsPaths::parent(self.os, path);
        while let Some(directory) = parent {
            self.directories.insert(OsPaths::key(self.os, &directory), directory.clone());
            parent = OsPaths::parent(self.os, &directory);
        }
    }
}

impl SystemProbe for FakeProbe {
    fn os(&self) -> OsFamily {
        self.os
    }

    fn file_exists(&self, path: &str) -> bool {
        self.files.contains(&OsPaths::key(self.os, path))
    }

    fn directory_exists(&self, path: &str) -> bool {
        self.directories.contains_key(&OsPaths::key(self.os, path))
    }

    fn directories(&self, path: &str, pattern: &str) -> Vec<String> {
        // A prefix pattern ("JetBrains Rider*"), as the C# fake reads it.
        let prefix = pattern.trim_end_matches('*').to_uppercase();
        let mut found: Vec<String> = self
            .directories
            .values()
            .filter(|directory| {
                OsPaths::parent(self.os, directory).is_some_and(|parent| OsPaths::equals(self.os, &parent, path))
                    && OsPaths::file_name(self.os, directory).to_uppercase().starts_with(&prefix)
            })
            .cloned()
            .collect();
        found.sort();
        found
    }

    fn environment(&self, name: &str) -> Option<String> {
        self.variables.get(name).cloned()
    }

    fn folder(&self, folder: KnownFolder) -> String {
        self.folders.get(&folder).cloned().unwrap_or_default()
    }

    fn named_pipes(&self) -> Vec<String> {
        self.pipes.clone()
    }

    fn real_path(&self, path: &str) -> String {
        for (link, target) in &self.links {
            if path.starts_with(&format!("{link}/")) {
                return format!("{target}{}", &path[link.len()..]);
            }
        }
        path.to_string()
    }
}
