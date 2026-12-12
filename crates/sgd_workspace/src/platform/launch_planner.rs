//! Port of `Platform/LaunchPlanner.cs`.
//!
//! Builds the command lines that open folders, reveal files, open terminals and editors on each OS. Pure: programs are
//! looked up through the `SystemProbe` and nothing is started here, so every OS's construction is unit tested on any
//! machine. The desktop launchers (`sgd_app::platform::shell`) run the plans.
//!
//! - Windows: Explorer (`/select,"file"` to reveal); Windows Terminal, then PowerShell 7, Windows PowerShell, cmd;
//!   Notepad when no editor is chosen.
//! - macOS: `open`, `open -R` to reveal, `open -a iTerm|Terminal`, `open -a App.app` for an editor bundle and
//!   `open -t` for the default text editor.
//! - Linux: `xdg-open`; reveal through DBus `org.freedesktop.FileManager1.ShowItems`, falling back to opening the
//!   folder; `$TERMINAL`, `x-terminal-emulator` and the common terminals.
//!
//! Deviation: `open_uri` takes a `url::Url` (C#: `Uri`), whose `as_str` is `Uri.AbsoluteUri`.

use std::fmt;
use std::sync::Arc;

use url::Url;

use super::{KnownFolder, MachineProbe, OsFamily, OsPaths, SystemProbe};

/// How a launch step runs. C#: `LaunchMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LaunchMode {
    /// Start the program with the arguments passed one by one, and do not wait.
    #[default]
    Start,
    /// Open through the OS shell (Windows ShellExecute): documents, links, console programs in their own window.
    ShellOpen,
    /// Start and wait briefly; the step counts as done only when the program exits with 0 (DBus calls).
    StartAndCheck,
}

/// One way to perform a launch. `raw_arguments` is used instead of `arguments` only for programs that parse their
/// own command line (Explorer's `/select,`). C#: `LaunchStep`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchStep {
    pub file_name: String,
    pub arguments: Vec<String>,
    pub working_directory: Option<String>,
    pub mode: LaunchMode,
    pub raw_arguments: Option<String>,
}

impl LaunchStep {
    /// A `Start` step with the arguments and no working directory.
    pub fn new(file_name: impl Into<String>, arguments: &[&str]) -> Self {
        Self {
            file_name: file_name.into(),
            arguments: arguments.iter().map(|argument| argument.to_string()).collect(),
            working_directory: None,
            mode: LaunchMode::Start,
            raw_arguments: None,
        }
    }

    pub fn owned(file_name: impl Into<String>, arguments: Vec<String>) -> Self {
        Self {
            file_name: file_name.into(),
            arguments,
            working_directory: None,
            mode: LaunchMode::Start,
            raw_arguments: None,
        }
    }

    pub fn in_directory(mut self, directory: impl Into<String>) -> Self {
        self.working_directory = Some(directory.into());
        self
    }

    pub fn with_mode(mut self, mode: LaunchMode) -> Self {
        self.mode = mode;
        self
    }

    pub fn with_raw_arguments(mut self, raw: impl Into<String>) -> Self {
        self.raw_arguments = Some(raw.into());
        self
    }
}

impl fmt::Display for LaunchStep {
    /// C#: `ToString`: the file and its arguments (or the raw ones) separated by spaces.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.raw_arguments {
            Some(raw) => write!(f, "{} {}", self.file_name, raw),
            None => {
                f.write_str(&self.file_name)?;
                for argument in &self.arguments {
                    write!(f, " {argument}")?;
                }
                Ok(())
            }
        }
    }
}

/// A launch: the steps to try in order (the first that starts wins), or the message to show when none applies.
/// C#: `LaunchPlan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    pub steps: Vec<LaunchStep>,
    pub failure_message: String,
}

impl LaunchPlan {
    pub fn single(step: LaunchStep, failure: impl Into<String>) -> Self {
        Self { steps: vec![step], failure_message: failure.into() }
    }
}

/// Linux terminals in order, with the arguments that set the working directory (none: inherit it).
type TerminalArguments = fn(&str) -> Vec<String>;

const LINUX_TERMINALS: [(&str, TerminalArguments); 12] = [
    ("x-terminal-emulator", |_| vec![]),
    ("gnome-terminal", |folder| vec![format!("--working-directory={folder}")]),
    ("kgx", |folder| vec![format!("--working-directory={folder}")]),
    ("konsole", |folder| vec!["--workdir".into(), folder.into()]),
    ("xfce4-terminal", |folder| vec![format!("--working-directory={folder}")]),
    ("mate-terminal", |folder| vec![format!("--working-directory={folder}")]),
    ("tilix", |folder| vec![format!("--working-directory={folder}")]),
    ("kitty", |folder| vec!["--directory".into(), folder.into()]),
    ("alacritty", |folder| vec!["--working-directory".into(), folder.into()]),
    ("wezterm", |folder| vec!["start".into(), "--cwd".into(), folder.into()]),
    ("foot", |folder| vec![format!("--working-directory={folder}")]),
    ("xterm", |_| vec![]),
];

const XDG_MISSING: &str = "xdg-open was not found. Install xdg-utils to open files and folders.";

/// C#: `LaunchPlanner`.
#[derive(Clone)]
pub struct LaunchPlanner {
    probe: Arc<dyn SystemProbe>,
}

impl LaunchPlanner {
    pub fn new(probe: Arc<dyn SystemProbe>) -> Self {
        Self { probe }
    }

    /// The planner for this machine (C#: `LaunchPlanner.Current`).
    pub fn current() -> Self {
        Self::new(Arc::new(MachineProbe))
    }

    fn os(&self) -> OsFamily {
        self.probe.os()
    }

    fn join(&self, parts: &[&str]) -> String {
        OsPaths::join(self.os(), parts)
    }

    fn find_on_path(&self, name: &str) -> Option<String> {
        OsPaths::find_on_path(&*self.probe, name)
    }

    pub fn open_folder(&self, folder: &str) -> LaunchPlan {
        match self.os() {
            OsFamily::Windows => LaunchPlan::single(
                LaunchStep::owned(self.explorer(), vec![with_root_separator(folder)]),
                "Explorer could not be started.",
            ),
            OsFamily::MacOs => {
                LaunchPlan::single(LaunchStep::new("/usr/bin/open", &[folder]), "Finder could not be started.")
            }
            OsFamily::Linux => self.xdg_open(folder),
        }
    }

    pub fn reveal_file(&self, item: &str) -> LaunchPlan {
        let os = self.os();
        match os {
            // Explorer parses "/select,<path>" itself; a Windows path cannot contain '"', so quoting cannot be broken.
            OsFamily::Windows => LaunchPlan::single(
                LaunchStep::new(self.explorer(), &[]).with_raw_arguments(format!("/select,\"{item}\"")),
                "Explorer could not be started.",
            ),
            OsFamily::MacOs => {
                LaunchPlan::single(LaunchStep::new("/usr/bin/open", &["-R", item]), "Finder could not be started.")
            }
            OsFamily::Linux => {
                let mut steps = Vec::new();
                // --print-reply waits for the answer, so the exit code says whether a file manager showed the item;
                // without it dbus-send exits 0 as soon as the call is sent, even when no file manager is running
                // (QA Linux D9), and the fallbacks and the failure message were never reached.
                if let Some(dbus) = self.find_on_path("dbus-send") {
                    let item_uri = format!("array:string:{}", Self::file_uri(item));
                    steps.push(
                        LaunchStep::new(
                            dbus,
                            &[
                                "--session",
                                "--print-reply",
                                "--reply-timeout=2000",
                                "--dest=org.freedesktop.FileManager1",
                                "--type=method_call",
                                "/org/freedesktop/FileManager1",
                                "org.freedesktop.FileManager1.ShowItems",
                                &item_uri,
                                "string:",
                            ],
                        )
                        .with_mode(LaunchMode::StartAndCheck),
                    );
                }
                let parent = OsPaths::parent(os, item).unwrap_or_else(|| item.to_string());
                steps.extend(self.xdg_open(&parent).steps);
                LaunchPlan { steps, failure_message: XDG_MISSING.to_string() }
            }
        }
    }

    pub fn open_terminal(&self, folder: &str) -> LaunchPlan {
        let os = self.os();
        let probe = &*self.probe;
        match os {
            OsFamily::Windows => {
                let directory = with_root_separator(folder);
                let mut steps = Vec::new();
                let local = probe.folder(KnownFolder::LocalAppData);
                let local_terminal = (!local.is_empty())
                    .then(|| self.join(&[&local, "Microsoft", "WindowsApps", "wt.exe"]))
                    .filter(|path| probe.file_exists(path));
                // Windows Terminal treats ';' as a command separator; "\;" is a literal semicolon.
                if let Some(terminal) = self.find_on_path("wt.exe").or(local_terminal) {
                    steps.push(
                        LaunchStep::owned(terminal, vec!["-d".into(), directory.replace(';', "\\;")])
                            .in_directory(directory.clone()),
                    );
                }
                let system = probe.folder(KnownFolder::System);
                let powershell =
                    (!system.is_empty()).then(|| self.join(&[&system, "WindowsPowerShell", "v1.0", "powershell.exe"]));
                let windows_powershell = match powershell {
                    Some(path) if probe.file_exists(&path) => Some(path),
                    _ => self.find_on_path("powershell.exe"),
                };
                let comspec = probe.environment("ComSpec").filter(|comspec| !comspec.is_empty());
                let command_prompt = match comspec {
                    Some(path) if probe.file_exists(&path) => Some(path),
                    _ => self.find_on_path("cmd.exe"),
                };
                for shell in [self.find_on_path("pwsh.exe"), windows_powershell, command_prompt].into_iter().flatten() {
                    // ShellExecute gives a console program its own window when started from a GUI process.
                    steps.push(
                        LaunchStep::new(shell, &[]).in_directory(directory.clone()).with_mode(LaunchMode::ShellOpen),
                    );
                }
                LaunchPlan {
                    steps,
                    failure_message: "No terminal was found. Install Windows Terminal or PowerShell.".into(),
                }
            }
            OsFamily::MacOs => {
                let app = if probe.directory_exists("/Applications/iTerm.app") { "iTerm" } else { "Terminal" };
                LaunchPlan::single(
                    LaunchStep::new("/usr/bin/open", &["-a", app, folder]).in_directory(folder),
                    format!("{app} could not be started."),
                )
            }
            OsFamily::Linux => {
                let mut steps: Vec<LaunchStep> = Vec::new();
                // $TERMINAL is the user's explicit choice; it gets only the working directory (its flags are unknown).
                if let Some(chosen) = probe.environment("TERMINAL").filter(|chosen| !chosen.is_empty())
                    && let Some(preferred) = self.find_on_path(chosen.trim())
                {
                    steps.push(LaunchStep::new(preferred, &[]).in_directory(folder));
                }
                for (name, arguments) in LINUX_TERMINALS {
                    if let Some(executable) = self.find_on_path(name)
                        && !steps.iter().any(|step| step.file_name == executable)
                    {
                        steps.push(LaunchStep::owned(executable, arguments(folder)).in_directory(folder));
                    }
                }
                LaunchPlan {
                    steps,
                    failure_message:
                        "No terminal was found. Set $TERMINAL or install a terminal such as GNOME Terminal, Konsole or xterm."
                            .into(),
                }
            }
        }
    }

    pub fn open_file(&self, file: &str) -> LaunchPlan {
        let os = self.os();
        match os {
            OsFamily::Windows => {
                let mut step = LaunchStep::new(file, &[]).with_mode(LaunchMode::ShellOpen);
                step.working_directory = OsPaths::parent(os, file);
                LaunchPlan::single(step, "No application is associated with this file.")
            }
            OsFamily::MacOs => {
                LaunchPlan::single(LaunchStep::new("/usr/bin/open", &[file]), "The file could not be opened.")
            }
            OsFamily::Linux => self.xdg_open(file),
        }
    }

    pub fn open_uri(&self, uri: &Url) -> LaunchPlan {
        let address = uri.as_str();
        match self.os() {
            OsFamily::Windows => LaunchPlan::single(
                LaunchStep::new(address, &[]).with_mode(LaunchMode::ShellOpen),
                "The browser could not be started.",
            ),
            OsFamily::MacOs => {
                LaunchPlan::single(LaunchStep::new("/usr/bin/open", &[address]), "The browser could not be started.")
            }
            OsFamily::Linux => self.xdg_open(address),
        }
    }

    /// Opens a file in the editor chosen in Settings (inconsistency 3: R32 stored the editor but always used
    /// Notepad). Without one: Notepad on Windows, the default text editor on macOS (`open -t`), `xdg-open` on Linux.
    /// A macOS `.app` bundle opens through `open -a`.
    pub fn open_in_editor(&self, editor: Option<&str>, file: &str) -> LaunchPlan {
        let os = self.os();
        if let Some(editor) = editor.filter(|editor| !editor.trim().is_empty()) {
            if os == OsFamily::MacOs && editor.trim_end_matches('/').to_lowercase().ends_with(".app") {
                return LaunchPlan::single(
                    LaunchStep::new("/usr/bin/open", &["-a", editor, file]),
                    format!("{editor} could not be started."),
                );
            }
            let mut step = LaunchStep::new(editor, &[file]);
            step.working_directory = OsPaths::parent(os, file);
            return LaunchPlan::single(
                step,
                format!("{} could not be started. Choose another editor in Settings.", OsPaths::file_name(os, editor)),
            );
        }
        match os {
            OsFamily::Windows => {
                let system = self.probe.folder(KnownFolder::System);
                let notepad =
                    if system.is_empty() { "notepad.exe".to_string() } else { self.join(&[&system, "notepad.exe"]) };
                LaunchPlan::single(LaunchStep::new(notepad, &[file]), "Notepad could not be started.")
            }
            OsFamily::MacOs => LaunchPlan::single(
                LaunchStep::new("/usr/bin/open", &["-t", file]),
                "The default text editor could not be started.",
            ),
            OsFamily::Linux => self.xdg_open(file),
        }
    }

    fn explorer(&self) -> String {
        let windows = self.probe.folder(KnownFolder::Windows);
        if windows.is_empty() { "explorer.exe".to_string() } else { self.join(&[&windows, "explorer.exe"]) }
    }

    fn xdg_open(&self, target: &str) -> LaunchPlan {
        match self.find_on_path("xdg-open") {
            Some(xdg) => LaunchPlan::single(LaunchStep::new(xdg, &[target]), XDG_MISSING),
            None => LaunchPlan { steps: Vec::new(), failure_message: XDG_MISSING.to_string() },
        }
    }

    /// A `file://` URI with every reserved character escaped (DBus file manager calls take URIs). C#: `FileUri`.
    pub fn file_uri(path: &str) -> String {
        let escaped: Vec<String> = path.split('/').map(escape_data_string).collect();
        format!("file://{}", escaped.join("/"))
    }
}

/// "C:" means "the current directory on C:"; keep the separator for drive roots.
fn with_root_separator(folder: &str) -> String {
    let mut chars = folder.chars();
    if folder.chars().count() == 2 && chars.nth(1) == Some(':') { format!("{folder}\\") } else { folder.to_string() }
}

/// `Uri.EscapeDataString`: everything but the RFC 3986 unreserved characters is escaped, as UTF-8 bytes.
fn escape_data_string(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            escaped.push(byte as char);
        } else {
            escaped.push_str(&format!("%{byte:02X}"));
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::fake_probe::FakeProbe;

    fn planner(probe: FakeProbe) -> LaunchPlanner {
        LaunchPlanner::new(Arc::new(probe))
    }

    fn only(plan: &LaunchPlan) -> &LaunchStep {
        assert_eq!(plan.steps.len(), 1, "{plan:?}");
        &plan.steps[0]
    }

    fn file_names(steps: &[LaunchStep]) -> Vec<&str> {
        steps.iter().map(|step| step.file_name.as_str()).collect()
    }

    // C#: Windows_launchers
    #[test]
    fn windows_launchers() {
        let probe = FakeProbe::new(OsFamily::Windows)
            .with_files([
                r"C:\Users\alex\AppData\Local\Microsoft\WindowsApps\wt.exe",
                r"C:\Program Files\PowerShell\7\pwsh.exe",
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                r"C:\Windows\System32\cmd.exe",
            ])
            .with_env("PATH", r"C:\Program Files\PowerShell\7")
            .with_env("ComSpec", r"C:\Windows\System32\cmd.exe");
        let planner = planner(probe);

        assert_eq!(only(&planner.open_folder("C:")).to_string(), r"C:\Windows\explorer.exe C:\");
        let reveal = planner.reveal_file(r"C:\dev\orchard\src\app.cs");
        assert_eq!(only(&reveal).raw_arguments.as_deref(), Some(r#"/select,"C:\dev\orchard\src\app.cs""#));

        // Windows Terminal, PowerShell 7, Windows PowerShell, cmd; ';' is escaped for wt.
        let terminal = planner.open_terminal(r"C:\dev\a;b").steps;
        assert_eq!(
            file_names(&terminal),
            [
                r"C:\Users\alex\AppData\Local\Microsoft\WindowsApps\wt.exe",
                r"C:\Program Files\PowerShell\7\pwsh.exe",
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                r"C:\Windows\System32\cmd.exe",
            ]
        );
        assert_eq!(terminal[0].arguments, ["-d", r"C:\dev\a\;b"]);
        assert!(terminal[1..].iter().all(|step| step.mode == LaunchMode::ShellOpen));
        assert!(terminal.iter().all(|step| step.working_directory.as_deref() == Some(r"C:\dev\a;b")));

        assert_eq!(only(&planner.open_file(r"C:\x\a.txt")).mode, LaunchMode::ShellOpen);
        let uri = Url::parse("https://example.com").unwrap();
        assert_eq!(only(&planner.open_uri(&uri)).file_name, "https://example.com/");

        let notepad = planner.open_in_editor(None, r"C:\x\a.patch");
        assert_eq!(only(&notepad).file_name, r"C:\Windows\System32\notepad.exe");
        assert_eq!(only(&notepad).arguments, [r"C:\x\a.patch"]);
        let code = planner.open_in_editor(Some(r"C:\Code\Code.exe"), r"C:\x\a.patch");
        assert_eq!(only(&code).file_name, r"C:\Code\Code.exe");
        assert_eq!(only(&code).arguments, [r"C:\x\a.patch"]);
    }

    // C#: Windows_terminal_falls_back_to_cmd_only
    #[test]
    fn windows_terminal_falls_back_to_cmd_only() {
        let probe = FakeProbe::new(OsFamily::Windows)
            .with_files([r"C:\Windows\System32\cmd.exe"])
            .with_env("ComSpec", r"C:\Windows\System32\cmd.exe");
        let plan = planner(probe).open_terminal(r"C:\dev");
        assert_eq!(only(&plan).file_name, r"C:\Windows\System32\cmd.exe");
        assert!(planner(FakeProbe::new(OsFamily::Windows)).open_terminal(r"C:\dev").steps.is_empty());
    }

    // C#: Mac_launchers
    #[test]
    fn mac_launchers() {
        let planner_without_iterm = planner(FakeProbe::new(OsFamily::MacOs));
        let p = &planner_without_iterm;
        assert_eq!(only(&p.open_folder("/Users/alex/dev")).to_string(), "/usr/bin/open /Users/alex/dev");
        assert_eq!(only(&p.reveal_file("/Users/alex/dev/a.cs")).to_string(), "/usr/bin/open -R /Users/alex/dev/a.cs");
        assert_eq!(only(&p.open_terminal("/Users/alex/dev")).to_string(), "/usr/bin/open -a Terminal /Users/alex/dev");
        assert_eq!(only(&p.open_in_editor(None, "/tmp/a.patch")).to_string(), "/usr/bin/open -t /tmp/a.patch");
        assert_eq!(
            only(&p.open_in_editor(Some("/Applications/Zed.app"), "/tmp/a.patch")).arguments,
            ["-a", "/Applications/Zed.app", "/tmp/a.patch"]
        );
        assert_eq!(
            only(&p.open_in_editor(Some("/usr/local/bin/code"), "/tmp/a.patch")).to_string(),
            "/usr/local/bin/code /tmp/a.patch"
        );

        let iterm = planner(FakeProbe::new(OsFamily::MacOs).with_directories(["/Applications/iTerm.app"]));
        assert_eq!(only(&iterm.open_terminal("/Users/alex/dev")).arguments, ["-a", "iTerm", "/Users/alex/dev"]);
    }

    // C#: Linux_launchers
    #[test]
    fn linux_launchers() {
        let probe = FakeProbe::new(OsFamily::Linux)
            .with_files([
                "/usr/bin/xdg-open",
                "/usr/bin/dbus-send",
                "/usr/bin/konsole",
                "/usr/bin/xterm",
                "/usr/bin/foot",
            ])
            .with_env("PATH", "/usr/bin")
            .with_env("TERMINAL", "foot");
        let planner_with_terminals = planner(probe);
        let p = &planner_with_terminals;
        assert_eq!(only(&p.open_folder("/home/alex/dev")).to_string(), "/usr/bin/xdg-open /home/alex/dev");

        let reveal = p.reveal_file("/home/alex/my dev/a#b.cs").steps;
        assert_eq!(reveal[0].mode, LaunchMode::StartAndCheck);
        assert_eq!(reveal[0].file_name, "/usr/bin/dbus-send");
        assert!(reveal[0].arguments.contains(&"array:string:file:///home/alex/my%20dev/a%23b.cs".to_string()));
        assert!(reveal[0].arguments.contains(&"org.freedesktop.FileManager1.ShowItems".to_string()));
        assert_eq!(reveal[1].to_string(), "/usr/bin/xdg-open /home/alex/my dev");
        // The DBus call waits for the reply, so a missing file manager fails the step instead of passing silently.
        assert!(reveal[0].arguments.contains(&"--print-reply".to_string()));

        // No file manager service and no xdg-open: reveal says what "Open the checkout folder" says (QA Linux D9).
        let no_xdg =
            planner(FakeProbe::new(OsFamily::Linux).with_files(["/usr/bin/dbus-send"]).with_env("PATH", "/usr/bin"));
        assert_eq!(
            no_xdg.open_folder("/home/alex/dev").failure_message,
            no_xdg.reveal_file("/home/alex/dev/a.cs").failure_message
        );
        assert_eq!(file_names(&no_xdg.reveal_file("/home/alex/dev/a.cs").steps), ["/usr/bin/dbus-send"]);

        // $TERMINAL first (working directory only), then the known terminals in order, no duplicates.
        let terminal = p.open_terminal("/home/alex/dev").steps;
        assert_eq!(file_names(&terminal), ["/usr/bin/foot", "/usr/bin/konsole", "/usr/bin/xterm"]);
        assert!(terminal[0].arguments.is_empty());
        assert_eq!(terminal[1].arguments, ["--workdir", "/home/alex/dev"]);
        assert!(terminal.iter().all(|step| step.working_directory.as_deref() == Some("/home/alex/dev")));

        assert_eq!(only(&p.open_in_editor(None, "/tmp/a.patch")).to_string(), "/usr/bin/xdg-open /tmp/a.patch");

        let bare = planner(
            FakeProbe::new(OsFamily::Linux).with_files(["/usr/bin/gnome-terminal"]).with_env("PATH", "/usr/bin"),
        );
        assert!(bare.open_folder("/x").steps.is_empty());
        assert!(bare.open_folder("/x").failure_message.contains("xdg-utils"));
        assert_eq!(only(&bare.open_terminal("/x")).arguments, ["--working-directory=/x"]);
        assert!(planner(FakeProbe::new(OsFamily::Linux)).open_terminal("/x").failure_message.contains("$TERMINAL"));
    }

    #[test]
    fn a_file_uri_escapes_every_reserved_character() {
        assert_eq!(LaunchPlanner::file_uri("/home/alex/my dev/a#b.cs"), "file:///home/alex/my%20dev/a%23b.cs");
        assert_eq!(LaunchPlanner::file_uri("/tmp/é~-_.x"), "file:///tmp/%C3%A9~-_.x");
        assert_eq!(LaunchPlanner::file_uri("/a'b(c)!*"), "file:///a%27b%28c%29%21%2A");
    }

    #[test]
    fn a_step_prints_its_raw_arguments_when_it_has_them() {
        let step = LaunchStep::new("explorer.exe", &[]).with_raw_arguments("/select,\"C:\\a b\"");
        assert_eq!(step.to_string(), "explorer.exe /select,\"C:\\a b\"");
        assert_eq!(LaunchStep::new("code", &["a", "b c"]).to_string(), "code a b c");
    }
}
