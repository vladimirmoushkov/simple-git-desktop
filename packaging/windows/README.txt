Git Worktree Client {{VERSION}} for Windows (x64)
Build {{COMMIT}}

REQUIREMENTS
- Windows 10 or Windows 11, 64-bit (x64).
- Git for Windows 2.36 or later (https://git-scm.com/download/win). The
  client runs Git for its work. It finds git.exe on PATH, in
  "Program Files\Git", in %LOCALAPPDATA%\Programs\Git or in a Scoop install.
- Nothing else: the .NET runtime is included in this folder.

HOW TO RUN
1. Extract the whole zip to a folder you can write to, for example
   %LOCALAPPDATA%\Programs\GitWorktreeClient-{{VERSION}}
   (Tip: before extracting, right-click the downloaded zip > Properties >
   Unblock, so Windows does not mark every file as downloaded.)
2. Start GitWorktreeClient.exe. Nothing is installed and no administrator
   rights are needed.
   To open a checkout directly: GitWorktreeClient.exe "C:\path\to\checkout"
3. The files are not code-signed. If SmartScreen warns on the first start,
   choose "More info" > "Run anyway".

WHERE SETTINGS LIVE
- %LOCALAPPDATA%\GitWorktreeClient\desktop-settings.json
- On the first start this version imports the settings of the previous
  release (R32, %LOCALAPPDATA%\GitWorktreeClient\settings.json) once. It reads
  that file and never writes it.
- To use another settings file, set GIT_WORKTREE_CLIENT_SETTINGS_PATH to its
  full path before starting the client.

RUNNING NEXT TO R32
R32 can stay where it is and can run at the same time as this version. Keep
the two in different folders (both executables are called
GitWorktreeClient.exe). They use different settings files, so changes made in
one do not affect the other after the one-time import.

UNINSTALL
Installed with the .msi: Settings > Apps > Installed apps >
Git Worktree Client > Uninstall. From the .zip: delete the folder.
To remove the settings too, delete
%LOCALAPPDATA%\GitWorktreeClient\desktop-settings.json (and settings.json only
if you no longer use R32).

Licence (Apache-2.0) and third-party licences: licenses\ in this folder.
