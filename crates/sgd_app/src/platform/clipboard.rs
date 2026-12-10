//! Port of `Desktop/Platform/AvaloniaClipboardService.cs`: copies text through GPUI's clipboard (Win32, NSPasteboard or
//! the X11/Wayland selection). The clipboard belongs to the UI thread on every platform, which `&mut App` ensures.

use gpui::{App, ClipboardItem};
use sgd_workspace::platform::ClipboardService;

/// C#: `AvaloniaClipboardService`. GPUI needs no window for it, so the C# `Func<TopLevel?>` is gone.
pub struct GpuiClipboard;

impl ClipboardService for GpuiClipboard {
    fn set_text(&self, text: &str, cx: &mut App) -> anyhow::Result<()> {
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    #[gpui::test]
    fn the_text_lands_on_the_clipboard_unchanged(cx: &mut TestAppContext) {
        let text = "git show abc123\nSecond line — ünïcode";
        cx.update(|cx| GpuiClipboard.set_text(text, cx)).unwrap();
        let read = cx.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(read.as_deref(), Some(text));
    }
}
