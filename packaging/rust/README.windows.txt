Simple Git Desktop {{VERSION}} for Windows (x64)
Build {{COMMIT}}

REQUIREMENTS
- Windows 10 or Windows 11, 64-bit (x64), with a graphics driver that supports
  Direct3D 11 (every current PC does).
- Git for Windows 2.36 or later (https://git-scm.com/download/win). The
  client runs Git for its work. It finds git.exe on PATH, in
  "Program Files\Git", in %LOCALAPPDATA%\Programs\Git or in a Scoop install.
- Nothing else: the app is one program, SimpleGitDesktop.exe.

HOW TO RUN
1. Extract the whole zip to a folder you can write to, for example
   %LOCALAPPDATA%\Programs\SimpleGitDesktop-{{VERSION}}
   (Tip: before extracting, right-click the downloaded zip > Properties >
   Unblock, so Windows does not mark every file as downloaded.)
2. Start SimpleGitDesktop.exe. Nothing is installed and no administrator
   rights are needed.
   To open a checkout directly: SimpleGitDesktop.exe "C:\path\to\checkout"
   SimpleGitDesktop.exe --version prints the version.
3. The files are not code-signed. If SmartScreen warns on the first start,
   choose "More info" > "Run anyway".

WHERE SETTINGS LIVE
- %LOCALAPPDATA%\SimpleGitDesktop\settings.json, the same file earlier
  versions of Simple Git Desktop use: your settings carry over.
- To use another settings file, set SIMPLE_GIT_DESKTOP_SETTINGS_PATH to its
  full path before starting the client.

UNINSTALL
Installed with the .msi: Settings > Apps > Installed apps >
Simple Git Desktop > Uninstall. From the .zip: delete the folder.
To remove the settings too, delete the %LOCALAPPDATA%\SimpleGitDesktop folder.

Licence (GPL-3.0-or-later) and third-party licences: licenses\ in this folder.
