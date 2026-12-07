Git Worktree Client {{VERSION}} for Linux (x64)
Build {{COMMIT}}

WHAT IS IN HERE
  git-worktree-client      launcher: run it from this folder, no install needed
  app/                     the application (self-contained: the .NET runtime is included)
  install.sh, uninstall.sh per-user install into ~/.local (no root)
  share/                   menu entry (.desktop) and icons (hicolor 16-256 px)

REQUIREMENTS
- x86-64 Linux with glibc {{GLIBC}} or later and an X11 session, or a Wayland
  session with Xwayland (the app is an X11 client; it has no native Wayland
  backend).
- Git 2.36 or later (Ubuntu 22.04's Git 2.34 is too old).
- These packages (names as on the tested distributions):
{{RUNTIME_PACKAGES}}
  OpenGL (libgl1 / mesa) is optional: without it the app renders in software.
  Fonts for CJK and emoji text (otherwise shown as boxes): fonts-noto-cjk
  fonts-noto-color-emoji (Ubuntu, Debian), google-noto-sans-cjk-fonts
  google-noto-color-emoji-fonts (Fedora).

RUN WITHOUT INSTALLING
  tar -xzf GitWorktreeClient-{{VERSION}}-linux-x64.tar.gz
  ./GitWorktreeClient-{{VERSION}}-linux-x64/git-worktree-client [path/to/checkout]

INSTALL FOR YOUR USER
  ./install.sh
puts the app in ~/.local/share/git-worktree-client, a menu entry in
~/.local/share/applications, icons in ~/.local/share/icons/hicolor and the
command ~/.local/bin/git-worktree-client. Running install.sh from a newer
package upgrades in place. Options: --data-dir DIR, --bin-dir DIR.

UNINSTALL
  ~/.local/share/git-worktree-client/uninstall.sh
removes exactly what install.sh recorded. Settings are kept.

WHERE SETTINGS LIVE
  ${XDG_CONFIG_HOME:-~/.config}/GitWorktreeClient/settings.json
To use another file, set GIT_WORKTREE_CLIENT_SETTINGS_PATH to its full path.

Licence (Apache-2.0) and third-party licences: app/licenses/.
