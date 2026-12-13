# Rust edition: checks on a real Mac and a real Linux desktop

CI checks real window geometry on a hosted Mac, simulates frame changes and exercises Linux on
virtual X11 and Wayland displays. These checks complement the following hands-on desktop checks. Use the
packages from the `Rust packages` workflow's artifacts (or a release), a throwaway repository, and a temporary settings
file (`SIMPLE_GIT_DESKTOP_SETTINGS_PATH`, see AGENTS.md "Keep the user's data out of it").

## Both systems

1. **Start.** The app opens a repository given on the command line and shows Changes within about a second; the
   window can be moved, resized, maximized and closed; closing it ends the process.
2. **Look.** Light and dark follow the system; text is sharp at 100 % and at the display's scaling; the minimum window
   (1040 × 608) has no clipped text.
3. **Watcher.** Edit a file outside the app and switch back: the Changes list updates. An idle window starts no
   refresh loop (watch the CPU for a minute).
4. **Launchers.** Open folder, reveal a file, open a terminal and open in the editor all work.
5. **Cancel.** Start a fetch from a slow remote and cancel it: no Git process or lock file is left.
6. **Keyboard.** Tab moves through the window; F5 refreshes; F6 moves between panes; menus open with their first item
   highlighted; dialogs take Enter and Esc. Text fields: Cmd (macOS) or Ctrl (Linux) + A, C, V, X.
7. **Screen reader.** VoiceOver (macOS) or Orca (Linux) reads the lists' rows ("1 of 12"), button names, dialog
   titles, and announces errors in the status row.

## macOS

1. The menu bar shows "Simple Git Desktop" and "Window"; Cmd+Q, Cmd+H, Alt+Cmd+H, Cmd+M and Cmd+W work.
2. Verify a single title area with native traffic lights and no app icon. Click the repository selector once,
   then drag it and release. A click opens the selector. Dragging moves the window and leaves the menu closed.
   Double-click a free area and check the macOS titlebar preference. Check native fullscreen and Window menu tiling.
3. Git discovery: `/usr/bin/git` is offered only when the Xcode Command Line Tools exist, and no install prompt
   appears; Homebrew's Git is found.
4. The DMG opens and the app can be dragged to Applications; Gatekeeper asks once (the app is not notarized).

## Linux

1. Install the deb, rpm or Arch package with the distribution's tool; the menu entry starts the app and the taskbar
   groups the window under the app's icon (`StartupWMClass=simple-git-desktop`).
2. Check both X11 and native Wayland (`SIMPLE_GIT_DESKTOP_WAYLAND=1`). Try the default and
   `SIMPLE_GIT_DESKTOP_LINUX_SYSTEM_FRAME=1`. Expect one set of window controls. Check all resize
   edges, tiled and maximized corners, drag from a chip and the status row, double-click and restore.
   Click Settings, Sync and the folder button without moving the window.
3. The portable tar.gz starts after installing the libraries its README lists.
4. A large repository does not hit the inotify watch limit silently: a lost event leads to a refresh, not a stale list.
