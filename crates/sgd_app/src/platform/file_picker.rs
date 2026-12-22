//! Port of `Desktop/Platform/AvaloniaFilePicker.cs`: the native folder, open and save pickers through GPUI
//! (`cx.prompt_for_paths`, `cx.prompt_for_new_path`); `None` on cancel.
//!
//! What GPUI's pickers cannot do, and so this one does not (the C# passes them to Avalonia's storage provider):
//! - **file type filters** are ignored: `PathPromptOptions` has none (the dialogs show every file);
//! - **the start folder** of the open pickers is ignored: only the save dialog takes one;
//! - the dialog's **title** is `PathPromptOptions::prompt`.
//!
//! A dialog the system cannot show (`prompt_*` fails, or its answer channel is dropped) is an error, as the C#
//! "File dialogs are not available." was.

use std::path::{Path, PathBuf};

use anyhow::anyhow;
use futures::channel::oneshot;
use gpui::{App, PathPromptOptions, Task};
use sgd_workspace::platform::{FileFilter, FilePicker};

/// C#: `AvaloniaFilePicker`. GPUI needs no window for its dialogs, so the C# `Func<TopLevel?>` is gone.
pub struct GpuiFilePicker;

impl GpuiFilePicker {
    /// The options of an open dialog for one folder or one file.
    pub fn open_options(title: &str, folder: bool) -> PathPromptOptions {
        PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: Some(title.to_string().into()),
        }
    }

    /// Where the save dialog starts: the given folder when it exists, else the home folder, else the current one.
    pub fn save_directory(start_directory: Option<&str>, home: Option<PathBuf>) -> PathBuf {
        match start_directory {
            Some(start) if !start.trim().is_empty() && Path::new(start).is_dir() => PathBuf::from(start),
            _ => home.or_else(|| std::env::current_dir().ok()).unwrap_or_else(|| PathBuf::from(".")),
        }
    }

    fn pick(
        receiver: oneshot::Receiver<anyhow::Result<Option<Vec<PathBuf>>>>,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<String>>> {
        cx.spawn(async move |_| {
            let answer = receiver.await.map_err(|_| unavailable())?.map_err(|error| error.context(UNAVAILABLE))?;
            Ok(answer.and_then(|paths| paths.into_iter().next()).map(|path| path.to_string_lossy().into_owned()))
        })
    }
}

/// What is said when the system cannot show a dialog (on Linux: no desktop portal). Its own words go to the log.
const UNAVAILABLE: &str = "File dialogs are not available.";

fn unavailable() -> anyhow::Error {
    anyhow!(UNAVAILABLE)
}

impl FilePicker for GpuiFilePicker {
    fn pick_folder(
        &self,
        title: &str,
        _start_directory: Option<&str>,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<String>>> {
        Self::pick(cx.prompt_for_paths(Self::open_options(title, true)), cx)
    }

    fn pick_file(
        &self,
        title: &str,
        _start_directory: Option<&str>,
        _filters: &[FileFilter],
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<String>>> {
        Self::pick(cx.prompt_for_paths(Self::open_options(title, false)), cx)
    }

    fn pick_save_file(
        &self,
        _title: &str,
        suggested_name: Option<&str>,
        start_directory: Option<&str>,
        _filters: &[FileFilter],
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<String>>> {
        let directory = Self::save_directory(start_directory, std::env::home_dir());
        let receiver = cx.prompt_for_new_path(&directory, suggested_name);
        cx.spawn(async move |_| {
            let answer = receiver.await.map_err(|_| unavailable())?.map_err(|error| error.context(UNAVAILABLE))?;
            Ok(answer.map(|path| path.to_string_lossy().into_owned()))
        })
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    #[test]
    fn open_options_ask_for_one_folder_or_one_file_and_carry_the_title() {
        let folder = GpuiFilePicker::open_options("Choose a folder", true);
        assert_eq!((folder.files, folder.directories, folder.multiple), (false, true, false));
        assert_eq!(folder.prompt.as_ref().map(|prompt| prompt.to_string()).as_deref(), Some("Choose a folder"));
        let file = GpuiFilePicker::open_options("Choose an editor", false);
        assert_eq!((file.files, file.directories, file.multiple), (true, false, false));
    }

    #[test]
    fn the_save_dialog_starts_in_an_existing_folder_else_at_home() {
        let existing = tempfile::tempdir().unwrap();
        let start = existing.path().to_string_lossy().into_owned();
        let home = PathBuf::from("home-for-test");
        assert_eq!(GpuiFilePicker::save_directory(Some(&start), Some(home.clone())), existing.path());
        let missing = existing.path().join("missing").to_string_lossy().into_owned();
        assert_eq!(GpuiFilePicker::save_directory(Some(&missing), Some(home.clone())), home);
        assert_eq!(GpuiFilePicker::save_directory(Some("  "), Some(home.clone())), home);
        assert_eq!(GpuiFilePicker::save_directory(None, Some(home.clone())), home);
        assert!(!GpuiFilePicker::save_directory(None, None).as_os_str().is_empty());
    }

    #[gpui::test]
    async fn the_pickers_answer_with_the_chosen_path_or_none_when_cancelled(cx: &mut TestAppContext) {
        let picker = GpuiFilePicker;

        let folder = cx.update(|cx| picker.pick_folder("Choose a folder", Some("ignored"), cx));
        cx.simulate_path_prompt_response(|options| {
            assert!(options.directories && !options.files);
            Some(vec![PathBuf::from("/chosen/folder")])
        });
        let chosen = folder.await.unwrap().unwrap();
        assert_eq!(Path::new(&chosen), Path::new("/chosen/folder"));

        let file =
            cx.update(|cx| picker.pick_file("Choose an editor", None, &[FileFilter::new("Programs", &["*.exe"])], cx));
        cx.simulate_path_prompt_response(|options| {
            assert!(options.files && !options.directories);
            None
        });
        assert_eq!(file.await.unwrap(), None);

        let save = cx.update(|cx| picker.pick_save_file("Save the patch", Some("a.patch"), None, &[], cx));
        cx.simulate_new_path_selection(|_directory| Some(PathBuf::from("/saved/a.patch")));
        let saved = save.await.unwrap().unwrap();
        assert_eq!(Path::new(&saved), Path::new("/saved/a.patch"));

        let cancelled = cx.update(|cx| picker.pick_save_file("Save the patch", None, None, &[], cx));
        cx.simulate_new_path_selection(|_| None);
        assert_eq!(cancelled.await.unwrap(), None);
    }

    #[gpui::test]
    async fn a_dialog_that_could_not_be_shown_is_an_error(cx: &mut TestAppContext) {
        let (sender, receiver) = oneshot::channel();
        drop(sender);
        let task = cx.update(|cx| GpuiFilePicker::pick(receiver, cx));
        assert_eq!(task.await.unwrap_err().to_string(), "File dialogs are not available.");

        let (sender, receiver) = oneshot::channel();
        sender.send(Err(anyhow!("No portal"))).ok();
        let task = cx.update(|cx| GpuiFilePicker::pick(receiver, cx));
        let error = task.await.unwrap_err();
        assert_eq!(error.to_string(), "File dialogs are not available.");
        assert_eq!(format!("{error:#}"), "File dialogs are not available.: No portal");
    }
}
