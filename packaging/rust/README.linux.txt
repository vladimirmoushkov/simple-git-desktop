Simple Git Desktop {{VERSION}} for Linux (x64)
Build {{COMMIT}}

WHAT IS IN HERE
  simple-git-desktop      launcher: run it from this folder, no install needed
  app/                     the application (one executable, SimpleGitDesktop, and licenses/)
  install.sh, uninstall.sh per-user install into ~/.local (no root)
  share/                   menu entry (.desktop) and icons (hicolor 16-256 px)

REQUIREMENTS
- x86-64 Linux with glibc {{GLIBC}} or later and a Wayland or an X11 session.
- A graphics driver with Vulkan (or OpenGL ES): the interface is drawn on the
  GPU. Mesa's Vulkan drivers (mesa-vulkan-drivers, vulkan-radeon,
  vulkan-intel) or the proprietary NVIDIA driver; the Vulkan loader
  (libvulkan1) is a requirement of the packages.
- No Git installation: the app reads and writes repositories itself. HTTPS and SSH use the system's OpenSSL 3
  (libssl3, in the list below). Where the usual OpenSSL is version 4, install version 3 beside it: openssl-3 on
  Arch Linux, openssl3-libs on Fedora 45.
- These packages (names as on the tested distributions):
{{RUNTIME_PACKAGES}}
  Fonts for CJK and emoji text (otherwise shown as boxes): fonts-noto-cjk
  fonts-noto-color-emoji (Ubuntu, Debian), google-noto-sans-cjk-fonts
  google-noto-color-emoji-fonts (Fedora).

RUN WITHOUT INSTALLING
  tar -xzf SimpleGitDesktop-{{VERSION}}-linux-x64.tar.gz
  ./SimpleGitDesktop-{{VERSION}}-linux-x64/simple-git-desktop [path/to/checkout]
  simple-git-desktop --version prints the version.

INSTALL FOR YOUR USER
  ./install.sh
puts the app in ~/.local/share/simple-git-desktop, a menu entry in
~/.local/share/applications, icons in ~/.local/share/icons/hicolor and the
command ~/.local/bin/simple-git-desktop. Running install.sh from a newer
package upgrades in place. Options: --data-dir DIR, --bin-dir DIR.

UNINSTALL
  ~/.local/share/simple-git-desktop/uninstall.sh
removes exactly what install.sh recorded. Settings are kept.

WHERE SETTINGS LIVE
  ${XDG_CONFIG_HOME:-~/.config}/SimpleGitDesktop/settings.json
To use another file, set SIMPLE_GIT_DESKTOP_SETTINGS_PATH to its full path.

Licence (GPL-3.0-or-later) and third-party licences: app/licenses/.
