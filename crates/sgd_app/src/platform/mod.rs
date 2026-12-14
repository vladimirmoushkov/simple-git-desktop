//! The desktop implementations of the OS service traits declared in `sgd_workspace::platform`. Port of
//! `src/SimpleGit.Desktop/Platform`.
//!
//! | C# | Rust |
//! | --- | --- |
//! | `Shell/ProcessLauncher.cs`, `TerminalCommand.cs`, `PlannedShellLauncher.cs`, `ShellLauncher.cs` | `shell/` |
//! | `SystemGitDiscovery.cs` | `system_git_discovery.rs` |
//! | `HttpFetcher.cs` | `http_fetcher.rs` |
//! | `ThemeService.cs` | `theme_service.rs` (the logic is `sgd_workspace::platform::ThemeService`) |
//! | `AvaloniaClipboardService.cs`, `AvaloniaFilePicker.cs` | `clipboard.rs`, `file_picker.rs` |
//! | `PlatformServicesFactory.cs` | `platform_services_factory.rs` |
//! | Avalonia's default macOS application menu | `app_menu.rs` |
//! | `FileSystemFileWatcher.cs` | `file_watcher.rs` (Windows) and `notify_watcher.rs` (Linux inotify, macOS FSEvents) |
//!
//! Not ported: `WindowChrome*.cs`, `X11Frame.cs` and `AvaloniaUiDispatcher.cs` (other branches, or no GPUI
//! counterpart); `PlatformBootstrap.cs`, whose only job is Avalonia's `AppBuilder` options
//! (`SIMPLE_GIT_DESKTOP_RENDER`, `SIMPLE_GIT_DESKTOP_COMPOSITION`: renderer and composition modes GPUI does not
//! expose), so there is nothing to hand to GPUI.

pub mod app_menu;
pub mod clipboard;
pub mod file_picker;
pub mod file_watcher;
pub mod http_fetcher;
pub(crate) mod instance;
mod notify_watcher;
pub mod platform_services_factory;
pub mod shell;
pub mod system_git_discovery;
pub mod theme_service;

pub use clipboard::GpuiClipboard;
pub use file_picker::GpuiFilePicker;
pub use file_watcher::PlatformFileWatcher;
pub use http_fetcher::UreqFetcher;
pub use platform_services_factory::create as create_platform_services;
pub use shell::PlannedShellLauncher;
pub use system_git_discovery::SystemGitDiscovery;
