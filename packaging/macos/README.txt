Git Worktree Client {{VERSION}} for macOS (Apple silicon)
Build {{COMMIT}}

STATUS OF THIS BUILD
This package was built and checked on Linux: every executable file is arm64,
the bundle carries an ad-hoc signature that was verified, and the zip keeps
file modes. It has NOT been started on a Mac (none was available), so how it
behaves on macOS is untested. Please report what you see.

REQUIREMENTS
- A Mac with Apple silicon (M1 or later), macOS {{MIN_MACOS_TEXT}} or later.
  Intel Macs are not supported by this package.
- Git: install the Xcode Command Line Tools (run "xcode-select --install" in
  Terminal) or Git from Homebrew (/opt/homebrew/bin/git). The client finds
  either. It needs Git 2.36 or later; both are newer.

FIRST START (the download is ad-hoc signed and not notarized)
macOS blocks apps from the internet that are not notarized. Do ONE of these:

  A) In Terminal, after unzipping:
       xattr -dr com.apple.quarantine "/path/to/Git Worktree Client.app"
     then open the app normally.

  B) In Finder, right-click (or Control-click) "Git Worktree Client.app" >
     Open, then click Open in the dialog. On macOS 15 and later, if there is
     no Open button: try to open the app once, then go to System Settings >
     Privacy & Security, click "Open Anyway" next to the message about
     Git Worktree Client, and confirm.

Move the app to /Applications (or ~/Applications) before the first start if
you want to keep it there; moving it later is fine too.

WHERE SETTINGS LIVE
~/Library/Application Support/GitWorktreeClient/settings.json
To use another file, set GIT_WORKTREE_CLIENT_SETTINGS_PATH to its full path.

UNINSTALL
Move "Git Worktree Client.app" to the Trash. Delete the settings folder above
to remove the settings too.
