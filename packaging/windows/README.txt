Simple Git Desktop {{VERSION}} for Windows (x64)
Build {{COMMIT}}

REQUIREMENTS
- Windows 10 or Windows 11, 64-bit (x64).
- Git for Windows 2.36 or later (https://git-scm.com/download/win). The
  client runs Git for its work. It finds git.exe on PATH, in
  "Program Files\Git", in %LOCALAPPDATA%\Programs\Git or in a Scoop install.
- Nothing else: the .NET runtime is included in this folder.

HOW TO RUN
1. Extract the whole zip to a folder you can write to, for example
   %LOCALAPPDATA%\Programs\SimpleGitDesktop-{{VERSION}}
   (Tip: before extracting, right-click the downloaded zip > Properties >
   Unblock, so Windows does not mark every file as downloaded.)
2. Start SimpleGitDesktop.exe. Nothing is installed and no administrator
   rights are needed.
   To open a checkout directly: SimpleGitDesktop.exe "C:\path\to\checkout"
3. The files are not code-signed. If SmartScreen warns on the first start,
   choose "More info" > "Run anyway".

WHERE SETTINGS LIVE
- %LOCALAPPDATA%\SimpleGitDesktop\settings.json
- On the first start without that file, this version imports older settings
  once: those of the pre-release builds
  (%LOCALAPPDATA%\GitWorktreeClient\desktop-settings.json) or, if there are
  none, those of the previous release, R32
  (%LOCALAPPDATA%\GitWorktreeClient\settings.json). It only reads that file:
  it never writes, moves or deletes it.
- To use another settings file, set SIMPLE_GIT_DESKTOP_SETTINGS_PATH to its
  full path before starting the client.

RUNNING NEXT TO R32
R32 can stay where it is and can run at the same time as this version. Keep
the two in different folders. They use different settings files, so changes
made in one do not affect the other after the one-time import.

UNINSTALL
Installed with the .msi: Settings > Apps > Installed apps >
Simple Git Desktop > Uninstall. From the .zip: delete the folder.
To remove the settings too, delete the %LOCALAPPDATA%\SimpleGitDesktop folder.

Licence (GPL-3.0-or-later) and third-party licences: licenses\ in this folder.
