Simple Git Desktop {{VERSION}} for macOS (Apple silicon)
Build {{COMMIT}}

REQUIREMENTS
- A Mac with Apple silicon (M1 or later), macOS {{MIN_MACOS_TEXT}} or later.
  Intel Macs are not supported by this package.
- Git: install the Xcode Command Line Tools (run "xcode-select --install" in
  Terminal) or Git from Homebrew (/opt/homebrew/bin/git). The client finds
  either. It needs Git 2.36 or later; both are newer.

FIRST START (the download is ad-hoc signed and not notarized)
macOS blocks apps from the internet that are not notarized. Do ONE of these:

  A) In Terminal, after unzipping:
       xattr -dr com.apple.quarantine "/path/to/Simple Git Desktop.app"
     then open the app normally.

  B) In Finder, right-click (or Control-click) "Simple Git Desktop.app" >
     Open, then click Open in the dialog. On macOS 15 and later, if there is
     no Open button: try to open the app once, then go to System Settings >
     Privacy & Security, click "Open Anyway" next to the message about
     Simple Git Desktop, and confirm.

Move the app to /Applications (or ~/Applications) before the first start if
you want to keep it there; moving it later is fine too.
"Simple Git Desktop.app/Contents/MacOS/SimpleGitDesktop --version" prints the
version.

WHERE SETTINGS LIVE
~/Library/Application Support/SimpleGitDesktop/settings.json, the same file
earlier versions of Simple Git Desktop use. To use another file, set
SIMPLE_GIT_DESKTOP_SETTINGS_PATH to its full path.

UNINSTALL
Move "Simple Git Desktop.app" to the Trash. Delete the settings folder above
to remove the settings too.
