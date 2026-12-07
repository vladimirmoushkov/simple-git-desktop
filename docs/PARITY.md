# GitWorktreeClient.App: parity inventory for the portable frontend

Written before the project was renamed from Git Worktree Client to Simple Git Desktop; names are as they were then.

Paths are relative to `src/GitWorktreeClient.App/`. The `file:line` references point to the handler or method that implements each item. Some thresholds live in Core, and I checked those directly: remote rewrite allows at most 5 commits of divergence (`Core/GitRepository.Revisions.cs:7`), history pages hold 200 commits (`Core/GitRepository.cs:336`), and search semantics are at `Core/GitRepository.Settings.cs:105`.

---

## 1. Startup and repository registry

### Settings file
- The settings file is `%LOCALAPPDATA%\GitWorktreeClient\settings.json`. The env var `GIT_WORKTREE_CLIENT_SETTINGS_PATH` overrides it when it holds a fully qualified path. `Settings.cs:78-85`
- Read: missing file, IO error, permission error or bad JSON all give default settings silently. `AuthorByRepository` keys are normalised (`/`→`\`, trailing separator trimmed, case-insensitive). A null `RemoteAuthentications` is replaced with `[]`. `Settings.cs:32-51`
- Write: the settings are serialised to a snapshot on the calling thread. A semaphore serialises writes. Each write goes to `settings.<guid>.tmp` and then `File.Move(overwrite)` replaces the file atomically; the temp file is deleted in `finally`. `Settings.cs:53-76`
- Persisted fields: `GitPath`, `EditorPath`, `DefaultAuthorName/Email`, `AuthorProfiles`, `AuthorByRepository` (keyed by common dir), `RemoteAuthentications`, and `Recent` entries (`CommonDirectory`, `MainPath`, `CheckoutPath`, `Alias`). `Settings.cs:7-25`
- A repository's caption is its alias if set, else the folder name of `MainPath`, else the full `MainPath`. `Settings.cs:9-10`
- `SaveSettings` stores the pending task. Closing the window waits for it: the close is cancelled and retried after the save completes. `MainWindow.xaml.cs:867-884, 145-150`

### Startup sequence
- The startup path is the first command-line argument. `App.xaml.cs:28`
- The first `Show()` uses software rendering (`RenderMode.SoftwareOnly`), then the earlier render mode is restored. `App.xaml.cs:20-37`
- The constructor starts three things in parallel: the background settings read, Git detection (the saved `GitPath`, or `GitRepository.FindGit()` when none is saved), and startup discovery. `MainWindow.xaml.cs:45-64`
- Startup discovery picks the explicit path, else the first `Recent` entry whose `CheckoutPath` (or else `MainPath`) exists. A remembered entry is reopened through `ReopenWorkspaceAsync(path, commonDir)`; anything else goes through `OpenAsync`. The status read also starts early. `MainWindow.Startup.cs:15-48`
- `LoadWorkspaceAsync` runs once. It binds the recent list and adopts the startup Git. With no Git, the footer reads "Git for Windows is required. Choose git.exe in Settings." It then opens the startup path, the discovery hint, or the last existing recent checkout, and finally shows "Ready". `MainWindow.xaml.cs:80-125`
- A startup Git result is used only if `GitPath` has not changed in the meantime. `MainWindow.xaml.cs:172-180`
- A Git executable counts only if its path is fully qualified and the file exists. `MainWindow.xaml.cs:182-185`
- Closing during startup discovery cancels the close, hides the window, waits for discovery to cancel, then closes. `MainWindow.Startup.cs:69-96`

### Welcome screen
- The welcome screen offers "_Open local repository…", "_Clone repository…" and "_Initialize…". `MainWindow.xaml:118-128`
- It is shown when no repository is open and hidden by `OpenWorkspaceAsync`. `MainWindow.xaml.cs:339`

### Open, initialize, clone
- **Open:** a folder picker titled "Open a repository or worktree", starting in the current worktree. `MainWindow.xaml.cs:196-204`
- **Initialize:** a folder picker. If `.git` already exists there (folder or file), the folder is just opened. Otherwise the app runs `InitializeAsync` and then opens it. `MainWindow.xaml.cs:206-223`
- **Clone dialog:** "Repository _URL", "_Destination folder" (with folder browse), plus the authentication fields. Both fields are required, otherwise the footer reads "Enter the repository URL and destination folder.". `MainWindow.xaml.cs:225-240`
- **Clone run:** the clone can be cancelled. If the chosen authentication is not Git defaults, it is saved for `origin` (or the first remote). The destination is then opened. `MainWindow.xaml.cs:241-254`

### Opening a workspace (`OpenWorkspaceAsync`)
- It cancels the open, refresh and inventory reads and sets the activity text "Opening {name}…". `MainWindow.xaml.cs:272-287`
- It saves the previous repository's draft and resets the pending commit, status, branches and remotes. The worktree list is cleared only when the common dir changes. `MainWindow.xaml.cs:301-315`
- It binds the pickers, clears the change lists, resets the Changes diff, restores this repository's draft, and picks the tab. A reset forces Changes, or History for a bare repository; a bare repository also forces History when Changes was selected. `MainWindow.xaml.cs:316-331`
- The Changes tab is disabled for bare repositories. The workspace panels are shown and Welcome is hidden. `MainWindow.xaml.cs:333-341`
- Caption and title: the caption is the registry caption or folder name. The repository picker tooltip includes `MainPath`. The window title is "{main folder} · Git Worktree Client". `MainWindow.xaml.cs:342-346`
- The repository is registered if it is already known or is the main checkout (common dir equals git dir). Linked worktrees get registered later, after the inventory read (`:545`). `MainWindow.xaml.cs:348-349`
- It finishes by calling `RefreshWorkspaceAsync(refreshWorktrees, deferInventory, refreshAuthor)` and reuses the early startup status when available. `MainWindow.xaml.cs:353-354`

### Registry
- **`RememberRepository`:** upserts the entry at the front of `Recent`. `MainPath` is the first worktree, else the saved value, else the command dir. The alias is kept. The list is capped at 20 entries. The title is updated and settings are saved. It returns early if the front entry is identical. `MainWindow.xaml.cs:384-398`
- **`BindRecent`:** shows the list and the empty-state text "Add an existing checkout or clone a repository.", and sets the caption ("Open a repository" when nothing is open) and tooltip. `MainWindow.xaml.cs:400-408`
- **Flyout open and close:** the repository picker toggles the flyout and focuses "_Add". The flyout closes on a click outside, on window deactivation, on a click on the backdrop, and on Escape (focus returns to the picker). `MainWindow.Interactions.cs:72-116`
- **Flyout header:** "_Add" (= Open), "_Clone", and a "⋯" menu with "_Initialize repository…". `MainWindow.xaml:412-423`
- **Rows:** caption, `MainPath` byline and `MainPath` tooltip. The row actions (Edit settings `E70F`, Remove `E711`) are invisible (opacity 0) until hover or keyboard focus. `MainWindow.xaml:427-456`
- **Selecting a row:** opens `CheckoutPath` if it exists, else `MainPath`. It does nothing if that is already the current checkout. `MainWindow.Interactions.cs:118-129`
- **Alias editing:** done in Repository settings (§10), saved through `SaveRepositoryPreferences`; an empty alias becomes null. `MainWindow.Settings.cs:150-159`
- **Removing a registration:** deletes every entry with the same common dir. If it is the current repository, all reads are cancelled, the editor and history are closed, state is cleared, and the app returns to the Welcome screen with the title "Git Worktree Client". The footer reads "Removed {caption} from the list" and settings are saved. `MainWindow.Interactions.cs:131-169`

---

## 2. Worktree picker and worktree actions

- **Picker template:** header picker captioned "Current worktree". Items show `Caption` and have a path tooltip. Prunable items are disabled. Type-to-select uses `Caption`. `MainWindow.xaml:50-75`
- **Binding:** the item source is reset only when the list changed. The selected item is the worktree whose path equals the current command dir. The tooltip reads "Choose or manage a worktree\n{path}\n{reference} · {state} worktree". `MainWindow.xaml.cs:410-419`
- **Selecting a worktree:** opens it, unless it is already current or a bind is in progress (`_updating`). `MainWindow.xaml.cs:257-263`
- **Enabled state:** the picker is enabled whenever a repository is active and the window is not closed. It is **not** disabled during writes. `MainWindow.xaml.cs:616`
- **Action rules:** `UpdateWorktreeControls`. `MainWindow.Worktrees.cs:12-24`
  - New: enabled when ready (repo, Git, not writing, not opening).
  - Delete: enabled when ready and at least one worktree is deletable (not main, not bare, not locked, not prunable). `MainWindow.Worktrees.cs:26-27`
  - Move and Lock: visible only when the active worktree is linked (not main, not bare, not prunable) and unlocked.
  - Unlock: visible only when the active linked worktree is locked.
- **New worktree dialog:** "_Branch" (editable, local branches), "_Start point" (default: current branch or `HEAD`), "_Worktree folder" (browse). Branch and folder are required. `MainWindow.Worktrees.cs:31-43`
- **Routing to an existing checkout:** if the branch is already checked out in a worktree, that worktree opens instead, with the footer "{name} is already checked out in {path}.". `MainWindow.Worktrees.cs:45-53`
- **Creating it:** an existing branch gets a new worktree with no start point. A new branch is created from the start point (`HEAD` if blank). The new worktree is then opened. `MainWindow.Worktrees.cs:55-60`
- **Move:** acts on the active worktree only. The prompt is "Current checkout: … Choose a parent folder or type a new checkout path." If the target is an existing directory, the worktree goes to `target\{tree.Name}`. If that path exists, the error is "An item already exists at the destination path." The moved worktree is opened if it was active, otherwise the app refreshes. `MainWindow.Worktrees.cs:63-94`
- **Lock:** acts on the active worktree, with an optional "_Reason (optional)" prompt. `MainWindow.Worktrees.cs:96-105`
- **Unlock:** acts on the active worktree, with no prompt. `MainWindow.Worktrees.cs:107-112`
- **Delete:** a fixed-choice list of deletable worktrees, defaulting to the active one if it can be deleted. Deleting the active checkout needs a fallback (main and not prunable, else any other non-prunable worktree), otherwise the footer reads "Open a different checkout before removing this one.". The remove runs from the fallback location and the fallback is then opened. `MainWindow.Worktrees.cs:114-145`

---

## 3. Branch picker and branch actions

- **Picker template:** header picker "Current branch" showing `Name`, with type-to-select on `Name`. `MainWindow.xaml:76-89`
- **Visibility and enabled state:** visible only for a non-bare checkout. Enabled when ready, non-bare, and no merge/rebase/other operation is in progress. `MainWindow.xaml.cs:621-622`
- **Current branch name:** `_status.Branch`, else the active worktree's branch. `MainWindow.Revisions.cs:23-24`
- **Binding:** if the current branch is not in the list (for example an unborn branch), a synthetic entry is inserted first. The item source is reused when the sequence is unchanged. A detached HEAD gives no selection, and the placeholder "—" is shown. `MainWindow.Revisions.cs:26-42`, `HeaderPickers.xaml:151-154`
- **Switching:** choosing the current branch does nothing. A branch checked out in another worktree opens that worktree (routing). Otherwise the app runs `SwitchAsync`. `MainWindow.xaml.cs:740-756`
- **New branch:** prompt "Create branch" / "The new branch starts at the selected checkout's HEAD." / "_Branch name", then `CreateBranchAsync`; the footer reads "Switched to X". `MainWindow.xaml.cs:758-767`
- **Delete branch:** candidates are branches not checked out in any worktree and not current. The prompt says "Choose a merged local branch." with a fixed list. The button is enabled when ready and a candidate exists. `MainWindow.Worktrees.cs:147-159, 22, 29`
- **Merge:** enabled when `CanEditHistory()` (worktree, on a branch, HEAD present, no operation, not writing, not opening) and another local branch exists. The "_Source branch" choice is an editable combo, but the value must be one of the listed branches. It runs `MergeBranchAsync(target, branch, tip, source)`. `MainWindow.Revisions.cs:244-258, 20-21`, `MainWindow.Worktrees.cs:23`

---

## 4. Sync button

### How the primary verb is chosen
- `UpdateSyncControls` applies these rules in order. `MainWindow.Interactions.cs:171-183`
  1. **Resolve:** a working checkout with an operation in progress, or both ahead and behind.
  2. With no remotes: **None** if status is unknown, else **Configure**.
  3. **Push:** ahead > 0, behind = 0, upstream present, no operation.
  4. **Pull:** upstream present, no operation.
  5. **Publish:** a working checkout with a branch and a HEAD (no upstream).
  6. Otherwise **Fetch**.

### Labels and status text
- Labels: Fetch → "Fetch"; Pull → "Fetch & pull"; Push → "Push"; Publish → "Publish branch" ("Publish" in compact mode); Resolve → "Resolve in terminal" ("Resolve" in compact mode); Configure → "Add remote…". With no label the whole group is hidden. `MainWindow.Interactions.cs:201-212`
- Counts text: "Reading status…", "Operation in progress", "↑ N   ↓ M", "↑ N", "↓ M", "" (in sync), "No upstream" or "Local only", "Detached HEAD", "Bare repository". It is hidden in compact mode. The tooltip reads "{a} ahead · {b} behind {upstream} at last fetch". `MainWindow.Interactions.cs:185-199`
- Compact mode applies when the header is under 840 px wide. Picker widths are then 128/112 instead of 183/140. `MainWindow.Interactions.cs:250-259`

### Menu items
- "_Fetch only" is visible when remotes exist and the primary verb is not Fetch. `MainWindow.Interactions.cs:214`
- "Fetch and _pull" is visible when a pull is possible, no resolution is needed, and the primary verb is not Pull. `MainWindow.Interactions.cs:215-216`
- "Rewrite remote branch…" is visible when a pull is possible, no resolution is needed, the checkout has a HEAD and a branch, behind > 0, and `IsSmallRemoteRewrite(ahead, behind)` holds (each count between 0 and 5). `MainWindow.Interactions.cs:217-218`
- Separators: one appears before Rewrite when Fetch or Pull is also visible. The options chevron button (`E70D`) and its separator are visible only when there are options. `MainWindow.Interactions.cs:219-226`
- Tooltip: for Pull, "Fetch and fast-forward this branch. Hold for fetch only." With options, "{label}. Hold for more sync options." Otherwise the label. `MainWindow.Interactions.cs:227-229`
- The primary button and the options button are enabled only when nothing is being written or opened. `MainWindow.Interactions.cs:213, 226`

### Dispatch and hold-to-open
- Dispatch: Fetch → `OnFetch`; Pull → `OnPull`; Push and Publish → `OnPush`; Resolve → `OnTerminal`; Configure → `OnCurrentRemoteSettings`. A click that completes a hold is swallowed. `MainWindow.Interactions.cs:232-248`
- Hold-to-open: pressing the mouse starts a 440 ms timer if options are visible. If the button is still pressed when it fires, the app releases mouse capture and opens the menu under the primary button. Releasing the mouse or losing capture stops the timer. `MainWindow.Interactions.cs:16-17, 30-38, 271-285, 299-314`
- The Down arrow on the primary button opens the menu. `MainWindow.Interactions.cs:287-295`

### The verbs
- **Fetch** can be cancelled and passes per-remote transport profiles (saved authentication). `MainWindow.xaml.cs:694-702`
  - It runs one plain `git fetch` (Core: `fetch --atomic`, the remote named only when a saved profile applies), which contacts the remote Git uses for the current branch: the branch's remote, else the only remote, else `origin`. It does not fetch every remote. Portable frontend: the command's description and the sync tooltip name that remote ("Fetch from origin"); before the remotes are read, "Fetch from the branch's remote".
- **Pull** cannot be cancelled and passes the profiles. `MainWindow.xaml.cs:704-708`
- **Push and Publish:** with no upstream, the app lists remotes. With none, the footer reads "Add a Git remote in Terminal before publishing this branch.". Otherwise a "Publish branch" prompt offers "_Remote" (default `origin` or the first remote; the value must be in the list). It then runs `PushAsync(target, branch, remote, profiles)`. It cannot be cancelled. `MainWindow.xaml.cs:710-738`
- The transport profiles are the latest saved authentication per remote for the common dir. `MainWindow.Settings.cs:164-166`

### Rewrite remote branch
- The handler re-checks eligibility, including `_revisionRead == null` and `CanEditHistory`. `MainWindow.Revisions.cs:260-265`
- It runs `PrepareRemoteRewriteAsync` under `_revisionRead`, which can be cancelled (activity text "Preparing remote rewrite…"). `MainWindow.Revisions.cs:266-282`
- Confirmation prompt: "Replace {remote}/{branch} at {expected[..8]} with {local[..8]}. Type the branch name to confirm." The typed name must match exactly (ordinal), otherwise the footer reads "The remote branch name did not match.". `MainWindow.Revisions.cs:284-294`
- It then runs `RewriteRemoteAsync` with the saved authentication for that remote. `MainWindow.Revisions.cs:295-297`

---

## 5. Changes view

### Lists
- **Unstaged list:** extended selection; rows show `Path` (ellipsis, path tooltip) and `WorktreeStatus`. `MainWindow.xaml:230-244`
- **Staged list:** same layout but shows `IndexStatus`. The pane appears only when there are staged entries (star weight 1, min height 72). `MainWindow.xaml:247-264`, `MainWindow.Commit.cs:311-328`
- **`ApplyChanges`:**
  - Staged holds entries that are staged and not unmerged; unstaged holds `IsUnstaged` entries. Nothing happens if both lists are unchanged.
  - Headings read "Staged (N)" and "Unstaged (N)".
  - Selection is restored by path in whichever list owned it. If none of those paths remain there, the same paths are looked up in the other list (for example after a stage).
  - `MainWindow.History.cs:112-144`
- **`ChangesListBox.UpdateRows`:** applies small changes in place (at most 12 edits, same relative order, unique paths) so row containers and selection survive. Anything larger replaces the collection. `ChangesListBox.cs:9-49`
- **`ReplaceSelection`:** selects all, adds up to 12 rows incrementally, or sets the selection. `ChangesListBox.cs:51-66`

### Selection model
- Selecting in one list clears the other. The diff shows the most recently added item. `MainWindow.History.cs:61-73`
- The diff request uses Index when the staged list has the selection, Untracked when the file is untracked, else Worktree. The old path is included for renames. `MainWindow.History.cs:146-156`
  - Portable frontend, conflicted (unmerged) files: R32 asked for the Worktree diff, which Git prints as a combined diff that the patch reader does not parse, so it showed no textual changes. The comparison now shows this side (HEAD, "ours") on the left and the working file on the right, as `git diff HEAD -- <file>` does, so the conflict markers are added lines. The header tag, the row's tooltip and its accessible name name the unmerged state: "Conflict · both modified" (UU), "added by both" (AA), "deleted on the other side" (UD), "deleted here" (DU), "added here" (AU), "added on the other side" (UA), "deleted on both sides" (DD). When the two sides have no textual difference the empty state names the conflict and what to do (for example "Deleted on the other side. This checkout still has the file. Resolve the conflict, then stage the result.") instead of "No textual changes".
- Select all / Clear / Invert buttons exist for the **unstaged list only**. Select all is enabled when not everything is selected, Clear when anything is selected, Invert when the list is non-empty. `MainWindow.History.cs:75-86`, `ChangesListBox.cs:68-72`, `MainWindow.xaml:222-226`
- Right-clicking an unselected row selects only that row and focuses it. Right-clicking a selected row keeps the multi-selection. The same rule applies to commit rows. `MainWindow.History.cs:88-94`, `MainWindow.xaml:6-11`

### Staging and unstaging
- Stage sends the selected unstaged changes to `StageAsync`. `MainWindow.xaml.cs:663-668`
- Unstage sends the selected staged changes, excluding unmerged ones, to `UnstageAsync`. `MainWindow.xaml.cs:670-675`
- Context menu headers count the selection: "_Stage selected files" (0), "_Stage 1 file", "_Stage N files" (and the same with "_Unstage"). Enabled when the count is above 0 and nothing is being written or opened. `MainWindow.History.cs:96-110`

### Keyboard
- There are no app-specific list shortcuts; standard WPF ListBox keys (Ctrl+A, Shift/Ctrl+click, arrows) apply.
- F5 runs the Refresh command, also from the History tab. `MainWindow.xaml:13-18`
- The toolbar Refresh button is visible only when the Changes tab (index 0) is selected. Its tooltip reads "Refresh changes (F5)". `MainWindow.xaml:139-150`

### Refresh (F5) and focus refresh
- The command can run when the window is not closed, a repository is open, and nothing is being opened or written. `MainWindow.Interactions.cs:316-319`
- `OnRefresh` clears `_historyReadCanceled` and runs `RefreshWorkspaceAsync(refreshWorktrees, deferInventory, refreshAuthor)`. `MainWindow.xaml.cs:654-661`
- **`RefreshWorkspaceAsync`** (`MainWindow.xaml.cs:423-508`) does the following, in order:
  - Cancels the refresh and inventory reads and invalidates both PatchView caches.
  - Starts the status read. If a Changes diff is shown, starts a speculative diff refresh alongside it.
  - Rebinds the branch picker and change lists, preserving selection.
  - Resets history if HEAD moved.
  - Sets the footer to the checkout path, or "{Operation}. Continue in Terminal." during a merge/rebase etc.
  - Accepts the speculative diff (which keeps the viewport and page) only if the same diff is still selected and, for staged (index) diffs, HEAD did not change. Otherwise it reloads the diff.
  - On the History tab, calls `EnsureHistoryAsync`.
  - Refreshes the pending commit strip.
  - Finally runs the deferred inventory read (branches, worktrees, remotes, and author if requested).
- **Focus refresh:** each time the window is activated, a 500 ms debounce starts. It then refreshes if a repository is open and nothing is writing, opening or refreshing. `MainWindow.xaml.cs:55-61, 127-133`

### Automatic first-file selection
- **On open:** `_openingPreview = target` (`MainWindow.xaml.cs:307`). The first unstaged file is selected, else the first staged file. With no changes but a HEAD, the app clears the search, switches to History and loads it, which selects the first commit and its first file. `MainWindow.History.cs:571-608`
- `_openingPreview` is cleared by any user interaction: tab change, change or commit selection, search typing, filter, parent change, or Cancel. `MainWindow.History.cs:36, 65, 179, 429, 466, 520, 548`, `MainWindow.Interactions.cs:370`
- After an undo, the first row of the staged or unstaged list (according to where the changes landed) is selected. `MainWindow.Revisions.cs:191-193`
- After a Changes diff loads, the next file is pre-warmed, for single selections only. `MainWindow.History.cs:158-173`

---

## 6. Commit composer

### Message box and expanded editor
- **Message box:** multi-line, wraps, 52–110 px high, hint "Commit message". `MainWindow.xaml:173-175`
- **Draft revisions:** text changes (outside binds) bump the draft revision and update the controls. `MainWindow.xaml.cs:633-640`
- **Expand button:** opens an overlay editor at 90% of the overlay size over a dim backdrop. Apply writes the text back to the message box. If the checkout changed meanwhile, the text is stored as that checkout's draft instead. `MainWindow.Commit.cs:240-252, 254-297`, `MainWindow.xaml:460-463`
- **`CommitEditor`:**
  - Title and action text are configurable.
  - Opens in visual (RichTextBox) mode. Markdown is parsed off the UI thread; the editor stays read-only with a progress bar until the parse finishes, then puts the caret at the start.
  - "Markdown source" and "Visual editor" toggle between the two modes.
  - Formatting buttons: Heading, Bold, Italic, Bullets, Numbered list, Code. They are not focusable.
  - Apply returns the source text exactly as loaded when the visual document was not edited.
  - `CommitEditor.xaml.cs:21-119`, `CommitEditor.xaml:12-56`
- Heading toggles level 2 on or off. `CommitEditor.xaml.cs:96-106`
- Code toggles the Consolas font on the selection. `CommitEditor.xaml.cs:108-116`
- Escape closes the expanded editor without applying. Closing returns focus to the message box. `MainWindow.Interactions.cs:105-110`, `MainWindow.Commit.cs:299-309`
- The editor's author button opens the author menu only while editing the current repository. `MainWindow.Commit.cs:274-278`
- When text is required (the squash case), an empty apply shows "Enter a commit message before applying the squash.". `MainWindow.Commit.cs:263-267`

### Markdown handling (`CommitMarkdown`)
- Parsing uses Markdig with `UseAdvancedExtensions`. `CommitMarkdown.cs:18-21`
- Blocks → FlowDocument:
  - Headings: sizes 26/21/18, level kept in `Tag`.
  - Paragraphs.
  - Ordered and bulleted lists, with the start index kept.
  - Code blocks: Consolas, info string kept.
  - Quotes: left border.
  - Anything else: the original source text, tagged raw.
  - `CommitMarkdown.cs:23-78`
- Inlines: literal, line break (hard break kept), code (Consolas), emphasis (two delimiters = Bold, otherwise Italic), links (URL in tooltip), anything else raw. `CommitMarkdown.cs:88-105`
- Writer:
  - `#` headings; code fences sized by the longest run of backticks; `- ` and `N. ` lists with indentation; `> ` quotes; `**` and `*` emphasis based on weight and style relative to the parent; links as `[text](url)`; output is trimmed at the end.
  - `CommitMarkdown.cs:114-194`

### Draft preservation
- Drafts are kept per repository (git dir, case-insensitive) in memory only. They are captured when switching repository and restored on open. `MainWindow.xaml.cs:21-24, 302-303, 325-327`
- After a commit, the box is cleared and the stored draft removed only if the draft is unchanged since submission (text and revision). `MainWindow.xaml.cs:642-652`

### Identity picker and resolution
- **Author button:** avatar initials come from the first and last name parts (grapheme-safe), with "·" when there is no identity. It shows the name and an email line. The tooltip reads "Name <email>\n{source}". `MainWindow.Commit.cs:154-174`, `MainWindow.xaml:185-196`
- **Source strings:** "Saved for this repository"; "Inherited app default"; "Git worktree / repository / global / system configuration"; "Git configuration". `MainWindow.Commit.cs:161-183`
- **Menu:**
  - "Automatic" or "Automatic · Name <email>".
  - "App default · …" when a default exists.
  - Every available profile.
  - A separator, then "Edit identities…".
  - The current per-repository choice is checked.
  - `MainWindow.Commit.cs:185-222`
- Choosing an item stores `AuthorByRepository[commonDir]` (null removes it) and saves. `MainWindow.Commit.cs:224-238`
- **Available profiles:** saved profiles, plus per-repository identities, the app default, the global Git identity hint and any suggestion. Only complete identities are listed, without duplicates. `MainWindow.Commit.cs:29-32`
- **Displayed author:**
  1. The explicit per-repository identity.
  2. Otherwise each field is inherited separately. The Git value wins when its scope is `local`, `worktree` or `command` and it is not empty; otherwise the app default is used.
  3. With no complete default, the configured Git identity is used.
  - `MainWindow.Commit.cs:130-152`
- **Override at commit time:**
  1. The explicit per-repository identity.
  2. With no complete default, no override (Git decides).
  3. Otherwise the configured author is re-read and the inherited identity is computed. The override is null if it equals what Git would use.
  - `MainWindow.Commit.cs:118-128`
- **Reading the author:** the configured author is read with its own cancellation (`_authorRead`). A fully global, complete identity becomes the global hint. On error, the error text goes into the author button tooltip. `MainWindow.Commit.cs:76-116`
- **Global hint:** cached per Git instance, read with an 8 s timeout. `MainWindow.Commit.cs:34-56`

### Commit
- The Commit button is enabled when ready, non-bare, no operation, something is staged, and the message is not just whitespace. `MainWindow.xaml.cs:624-625`
- Commit flow: snapshot the draft, trim the message, resolve the author override, run `CommitAsync`, clear the submitted draft, then resolve the new tip and remember it as `_recentCommit`. `MainWindow.xaml.cs:677-692`

### Pending (unpushed) commit strip
- **Eligibility:** a worktree on a branch with a HEAD, and one of: no upstream, ahead > 0, or this session's own commit is HEAD. `LocalOnly` means no upstream and not this session's commit. `MainWindow.Revisions.cs:67-79`
  - Portable frontend: with an upstream the strip shows only while HEAD is in Core's exact unpushed set (`ListUnpushedCommitsAsync`, the set History marks with), so after a push and a refresh it leaves even for this session's own commit; R32 kept showing it as "Not pushed".
- **Loading:** waits for the diff preview, then for an idle dispatcher, then calls `ReadPendingTipAsync(tip, localOnly)` under `_pendingRead`. Identical requests are deduplicated through the `PendingTip` record. `MainWindow.Revisions.cs:80-110`
- **Display:** shown when the loaded commit is HEAD and belongs to the current checkout. It shows the subject, "Author · local date (g format)", and the tooltip "shortId · subject\n…". The undo button is enabled when `CanEditHistory`. `MainWindow.Revisions.cs:44-58`

### Undo latest commit
- Guards: `CanEditHistory`, a branch and a HEAD. `MainWindow.Revisions.cs:168-172`
- It asks "Undo {tip[..8]} on {branch}? The changes stay in this checkout. Git keeps them staged when the index already contains staged changes." with OK or Cancel (Cancel is the default). `MainWindow.Revisions.cs:174-176`
- It runs `UndoCommitWithPlacementAsync`, which returns the message and whether the changes are staged, and clears `_recentCommit`. If the checkout changed meanwhile, the undone message is stored as that checkout's draft, but only if no draft exists. `MainWindow.Revisions.cs:177-184`
- After the undo:
  - The message box is filled with the undone message if it is empty.
  - Portable frontend: the confirmation says which applies when it opens: with an empty box "The message goes back to the commit message box"; with a draft in the box "The draft in the commit message box stays; the undone commit's message is not restored." The rule itself is unchanged.
  - The app switches to Changes, refreshes without the worktree list, and selects the first row of the right list.
  - The footer reads "Commit undone · changes staged" or "… unstaged".
  - `MainWindow.Revisions.cs:185-196`

---

## 7. History view

### Loading and paging
- **`EnsureHistoryAsync`:** does nothing if the read was cancelled, no repository is open, or a read is running or done. The tip is `_status.Head` or `ResolveTipAsync`; with none, the summary reads "This checkout has no commits". It then opens a stream of 200 commits per page with the current search and reads page 0 (selecting the first commit only when not searching). `MainWindow.History.cs:211-249`
- **Previous and next page:** handlers at `MainWindow.History.cs:251-261`. They are enabled when not paging and a previous or next page exists. `MainWindow.History.cs:376-386`
- **`ReadHistoryPageAsync`:**
  - Ignored if a read is already in progress.
  - For the initial page or a search, results stream into a live `ObservableCollection`. The initial page publishes only its first batch. A search publishes progressively, with the summary "N matches on this page · searching…".
  - When the page completes, the final items replace the list, keeping the prior selection.
  - `MainWindow.History.cs:263-353`
- **Summary text:** "Commits a–b" / "No commits" / "Matches a–b" / "No matching commits", plus "Opening history…", "Reading commits…" and "Searching…". `MainWindow.History.cs:361-374, 218, 269`
- **`ResetHistory`:** cancels the reads, disposes the stream, clears the list and selection, and sets the summary to "Commits at the selected checkout" (or the cancelled text). `MainWindow.History.cs:388-405`
- History resets when HEAD changes during a refresh. `MainWindow.xaml.cs:459-460`
- Leaving the History tab while a page is loading resets history. `MainWindow.History.cs:52-53`

### Search
- The search box hint reads "Commit ID or message" (max 240 characters). Typing debounces for 270 ms. Enter applies immediately. Escape clears the text, which then triggers the debounce. `MainWindow.xaml:303-305`, `MainWindow.History.cs:15-16, 175-197`
- `ApplyHistorySearchAsync` trims the query. The same query is skipped unless the previous read was cancelled. `MainWindow.History.cs:199-209`
- Core semantics:
  - A hex query of 4–64 characters (7+ characters, or containing a letter) resolves through `rev-parse --verify …^{commit}` to exactly one commit.
  - Otherwise the query becomes up to 12 fuzzy, case-insensitive `--grep` terms combined with `--all-match`.
  - When no terms can be extracted, the whole query is used as one fixed-string grep.
  - `Core/GitRepository.Settings.cs:105-127`

### Cancel behaviour
- Cancelling the History activity stops the search timer, sets `_historyReadCanceled`, and resets history. The summary reads "Search cancelled · edit the query or refresh to retry". Loading stays blocked until the query is edited, Refresh runs, or a workspace opens. `MainWindow.Interactions.cs:378-382`, `MainWindow.History.cs:402`, `MainWindow.xaml.cs:306, 658`

### Commit selection
- The commit list allows extended selection. Rows show the subject (semibold), ShortId (Consolas), Author and Date; the tooltip is the full Id. `MainWindow.xaml:318-342`
- A single selection triggers `ShowCommitAsync`. Reselecting the same commit Id only updates the controls. An empty selection clears everything. `MainWindow.History.cs:425-442`
- With a multi-selection, `SelectedItem` is the first selected commit. The files pane follows that commit.
- **Details:** "ShortId · Subject" with the Id as tooltip. `MainWindow.History.cs:444-460`

### Changed files and parent picker
- **Parent picker:** "Parent N  abcdef12" entries; "Root commit" (Id null) when the commit has no parents. Visible and enabled only for merges (more than one parent). `MainWindow.History.cs:447-453, 382-383`
- Changing the parent reloads the files and opens the first one. `MainWindow.History.cs:462-469`
- **Files pane:** shown only when a commit is selected (star weight 2, min height 110). `MainWindow.Commit.cs:314-315`
- **`RefreshCommitFilesAsync`:**
  - Runs under `_filesRead`, with the label "Reading changed files…".
  - Calls `ListCommitFilesAsync(commit, parentId)`.
  - Opens the first file only if the tab, commit and filter are unchanged and nothing is selected yet.
  - On error the label reads "Unable to load changed files".
  - `MainWindow.History.cs:471-514`
- **Filter:**
  - Hint "Filter changed files"; 160 ms debounce; case-insensitive substring match on the path or old path.
  - The selection is kept if the file still matches; otherwise the diff is reset.
  - The label reads "N changed files" or "N of M changed files".
  - The filter is disabled when there are no files.
  - `MainWindow.History.cs:516-542, 384`, `MainWindow.History.cs:13-14`
- **File diff:** a Commit-kind request with the commit Id and parent Id. A completed single-page preview is not reloaded. The next file is pre-warmed. `MainWindow.History.cs:544-569`

### Undo and squash eligibility
- **Undo:** exactly one commit selected, it is HEAD, `CanEditHistory`, and no `_revisionRead`. The tooltip switches between "Undo the current tip and stage its changes" and "Undo is available for the latest commit on the current branch". `MainWindow.Revisions.cs:112-124, 162-166`
- **Squash:** `CanEditHistory`, no `_revisionRead`, and `SelectedLinearCommits()` returns at least 2. That means at least two commits, none of them merges, exactly one tip, and the commits form a single parent chain covering the whole selection. `MainWindow.Revisions.cs:115-116, 141-160`
- **Squash flow:**
  1. Read the messages under `_revisionRead` ("Reading commit messages…"). Abort if the repository or HEAD changed.
  2. Open the expanded editor with the messages oldest-first, joined by blank lines. Title "Squash N commits", action "Squash commits", text required.
  3. On apply, re-validate (otherwise the footer reads "The checkout changed. Select the commits again to squash them.").
  4. Run `SquashCommitsAsync(target, branch, tip, ids, message, authorOverride)`.
  - `MainWindow.Revisions.cs:199-242`

### Context menu
- The menu adapts to the selection count. `MainWindow.Revisions.cs:126-139`
  - "Copy commit _ID" or "_IDs": enabled when the count is above 0.
  - "Copy commit _message" or "_messages": enabled when the count is above 0 and no revision read is running.
  - "Show commit in _Terminal": enabled only for a single selection.
  - Edit separator: shown when the count is above 0.
  - "Undo last commit…": shown for a single selection.
  - "Squash selected commits…": shown for more than one.
- **Copy IDs:** joined with newlines. `MainWindow.History.cs:610-615`
- **Copy messages:** read under `_revisionRead`, joined with blank lines. If every message is empty, the footer reads "The selected commits have no message.". `MainWindow.History.cs:617-645`
- **Show in Terminal:** requires a 40- or 64-character hex Id. The directory is the worktree whose HEAD is that commit, else the current worktree or command dir. It runs `powershell.exe -NoProfile -NoExit -EncodedCommand <base64 of: & '<git>' --no-pager show --no-ext-diff --stat --format=fuller <id> -->`. `MainWindow.xaml.cs:794-814`

---

## 8. Comparison (PatchView)

- **Instances:** there are two independent PatchView instances, one per tab, each with its own layout and toggles; nothing is persisted. Each host is visible only when its tab is selected. `MainWindow.History.cs:665-681`, `MainWindow.xaml:371-398`
- **Toolbar:** Cancel (shown while busy), Ignore whitespace, Full context, Unified / Side-by-side (default) / Stacked, Explorer and CMD (non-commit diffs only), Previous and Next change, Export. `PatchView.xaml:12-42`
- **Header:** the file name shows "old → new" for renames. The status line is polite live text. `PatchView.xaml.cs:136-138`, `PatchView.xaml:44-46`

### Layouts
- `ApplyLayout`:
  - Unified uses one editor with dual line numbers.
  - Split puts the second editor in column 1; Stacked puts it in row 1 with a top border.
  - The "Before" and "After" labels are shown only for split and stacked views with rows.
  - Automation names: "Unified diff", "Before diff", "After diff".
  - `PatchView.xaml.cs:530-579`
- The second editor is created lazily. `PatchView.xaml.cs:643-659`
- Unified ordering: within a change run, all removed lines come first, then all added lines. Block starts are marked on the first line of each. `VisualDiffPage.cs:88-101`

### Toggles
- Whitespace and full-context toggles reload the comparison with `IgnoreWhitespace` and `FullContext`. They are disabled during an export. With whitespace ignored, the empty-state text reads "No changes with whitespace ignored". `PatchView.xaml.cs:324-328, 524-528, 866, 467`

### Change navigation
- Change rows are the indexes of block starts. Jumping scrolls both editors to the row. `PatchView.xaml.cs:568-569, 761-770`
- Previous and Next first move within the page. Past the page edge they read neighbouring pages, skipping pages without changes ("Finding change…"). Reaching the end sets `NoEarlierChange` or `NoLaterChange`. On arrival at a new page, the first or last change is selected. `PatchView.xaml.cs:775-790, 382-410, 470-471`
- Previous and Next enable rules. `PatchView.xaml.cs:861-864`

### Paging and large or binary files
- Pages hold 400 aligned rows. `PatchView.xaml.cs:30-32`
- The status line reads "+A  −R", with " · page N" when there is more than one page. `PatchView.xaml.cs:458-465`
- **Paging:** if a page shown with the preserved viewport is now empty, the view falls back to page 0. `PatchView.xaml.cs:411-412`
- **Header messages:** "Binary file changed" (both binary forms), "File renamed", "File permissions changed". They appear as the empty-state text when a page has no rows; otherwise "No textual changes". `DiffAlignment.cs:64-75`, `PatchView.xaml.cs:466-467`
- **Separators and notes:** "… unchanged lines …" between hunks (only after code has been seen), and "No newline at end of file". `DiffAlignment.cs:46-62`
  - Portable frontend: "No newline at end of file" is not a row of its own. When a changed last line has no line terminator on one side, that side's line carries the line-ending tag with this text (instead of "CRLF → LF" for a CRLF line that lost its terminator); when both sides lack one and the line changed, both carry it. An unchanged last line without a terminator shows nothing. Nor does a symbolic link (mode 120000), whose target never ends in one; no "…" band appears in any of these cases.
- **Large removal runs:** more than 512 removed lines spill to a temp file (`%TEMP%\GitWorktreeClient-<guid>.diff`, DeleteOnClose). `DiffAlignment.cs:98-162`
- **Read errors:** the status line shows the first line of the error (full text in the tooltip), and the empty-state text reads "Unable to load this comparison". `PatchView.xaml.cs:423-432`

### Export and launchers
- **Export:** a SaveFileDialog titled "Save patch and open in a text viewer", default `<file>.patch`. The full patch streams through `ExportDiffAsync` into `<name>.<guid>.tmp`, which is then moved over the target. The file opens in **notepad.exe**. Status: "Saving full patch…" / "Saved X" / "Export cancelled". Cancel aborts the export. `PatchView.xaml.cs:800-856`
- **Cancel when not exporting:** resets the view to "Diff cancelled. Select a file to try again." `PatchView.xaml.cs:792-798`
- **Explorer and CMD:** only for non-commit diffs. The path must stay inside the worktree (otherwise "Choose a file inside the current worktree."). The folder is the nearest existing parent. CMD starts `cmd.exe` in that folder. Explorer runs `explorer.exe /select,"file"` if the file exists, else shell-opens the folder. `PatchView.xaml.cs:870-874`, `MainWindow.xaml.cs:769-792`

### Synchronized scrolling and overview
- **Synchronized scrolling:** in split and stacked layouts, scrolling either editor moves the other proportionally, both horizontally and vertically. A forwarded offset that echoes back is suppressed. It is paused while painting or restoring the viewport. `PatchView.xaml.cs:706-759`
- **Shift+wheel:** scrolls horizontally, 48 px per notch. `PatchView.xaml.cs:697-704`
- **Overview marks (`DiffOverview`):** an 8 px strip with tooltip "Change map. Click to jump within this page.". It marks change rows (inline brushes, at least 2 px). A click jumps to the proportional row. It is hidden when there are no changes. `VisualDiffRendering.cs:175-208`, `PatchView.xaml:79-80`, `PatchView.xaml.cs:571-572`

### Line rendering
- **Line backgrounds:** added and removed lines are tinted, hunk notes use `AppStatus` with muted text. `VisualDiffRendering.cs:32-87`
- **Gutter:** two numbers in unified mode (94 px), one number otherwise (55 px), "+" and "−" markers, Consolas 11, DPI-aware text. `VisualDiffRendering.cs:89-173`
- **Inline highlighting:**
  - Applies to paired removed/added rows within a run.
  - Common prefix and suffix are trimmed. The middle uses a character LCS when n×m ≤ 16,384; otherwise the whole middle is marked as changed.
  - Changed spans get an inline background and `AppText` foreground.
  - `VisualDiffPage.cs:57-62, 104-160`, `VisualDiffRendering.cs:71-85`

### Syntax highlighting
- **Grammar choice:** by file extension through the TextMateSharp.Grammars `RegistryOptions(ThemeName.LightPlus).GetScopeByExtension`. No extension or an unknown one means no highlighting. The old side uses `OldPath`. `PatchSyntax.cs:14-22, 33-34`
- **Sources:** the full old and new blobs are read once per session, and only for sides that have a grammar. `PatchView.xaml.cs:37-47`
- **Context tokenisation:** each side is tokenised from line 1 up to the last needed line. It stops at a line over 8,000 characters or after a 750 ms budget. Per-line timeouts are 300 ms for the first line and 25 ms after. Only patch lines whose text equals the source line are colored. `PatchSyntax.cs:60-81`
- **Fallback:** uncovered lines are tokenised as snippets, resetting state across gaps in line numbers, with lines truncated at 8,000 characters and a 1,000 ms budget. The status gets " · syntax from visible context". `PatchSyntax.cs:83-107`, `PatchView.xaml.cs:92, 491-499`
- **Color categories:** comment, string, keyword or storage, constant, and entity.name or support.type, mapped to `CodeComment`, `CodeString`, `CodeKeyword`, `CodeConstant` and `CodeType`. `PatchSyntax.cs:124-142`
- **Tokenizer lock:** a single global tokenizer semaphore. `PatchSyntax.cs:16, 27`
- **Errors:** read failures mean no source. `NotSupported`, `DllNotFound`, `TypeInitialization` and workflow errors are swallowed. `PatchView.xaml.cs:483-484, 509-513`
- **Repaint:** when the system palette changes, the view redraws. `PatchView.xaml.cs:99-100, 522, 687-695`

### Viewport preservation on refresh
- **Speculative refresh:** `RefreshAlongsideStatusAsync` reads the same page with a fresh session while the status read runs. The result is adopted only if the selection is confirmed, the input stamps did not change during the read, and nothing else is reading or exporting. `PatchView.xaml.cs:259-307`
- **Same-request reloads:** these keep the page number and viewport. `PatchView.xaml.cs:125-133, 170`
- **Capturing and restoring:** the viewport is captured by row, before and after line numbers, X/Y offset and the offset within the row. Restore matches by the before line (else the after line), clamps, and syncs the second editor proportionally. It is applied after layout and held until the next idle tick. `PatchView.xaml.cs:581-641`
- **Layout reuse:** an unchanged page reuses its `VisualDiffPage`. `PatchView.xaml.cs:413-416`

---

## 9. Progress, cancellation, error reporting

### Activity and progress
- `CurrentActivity` reports the first match in this order. `MainWindow.Interactions.cs:321-337`
  1. Open: "Opening {name}…".
  2. On the History tab: "Loading commit history…" or "Searching commit messages…", then "Reading files in this commit…".
  3. Status refresh: "Refreshing changes…".
  4. Revision read: "Reading commit messages…" or "Preparing remote rewrite…".
  5. A write that is not detached: "{working}…".
- `UpdateProgress` shows the bar and text only after a 160 ms delay. While they show, the footer text is hidden. `MainWindow.Interactions.cs:18-19, 39-43, 339-366`
- The Cancel button reads "_Cancel", or "Run in _background" for a write without cancellation. `MainWindow.Interactions.cs:357-358`

### Cancel actions
- `OnCancelOperation`, by activity. The footer then reads "Cancelled". `MainWindow.Interactions.cs:368-400`
  - Open: cancel and rebind the worktree picker.
  - Status: cancel the refresh.
  - History: stop the timer, mark the read cancelled, reset history.
  - Commit files: clear the commit selection.
  - Revision: cancel the read.
  - Write: cancel it if it can be cancelled. Otherwise mark it detached, with the footer "Git is finishing the operation in the background".

### Writes
- **`RunWriteAsync`:**
  - A single write at a time.
  - Cancels the refresh and inventory reads and sets the footer to "{working}…".
  - Runs the `after` step only if the same repository is still open and no open is in progress. Otherwise it refreshes if the same common dir is still open.
  - The footer shows `finished` unless an error is pending.
  - A cancellation through its own token shows "Cancelled".
  - On a workflow error it refreshes first, then reports the error.
  - `MainWindow.xaml.cs:564-608`

### Footer and errors
- **Footer:** `SetFooter` clears the error, uses muted color, and hides Details. `MainWindow.xaml.cs:901-908`
- **Error reporting:** `ReportError` puts the first line in the footer (full text in the tooltip) in `TitleError` color and shows "Details…". `MainWindow.xaml.cs:892-899`
  - Portable frontend: the headline is the first `fatal:` line of Git's output, else the first `error:` line, else the first line (Git often prints an informational line such as "Preparing worktree (new branch …)" first), looking only at the first paragraph: where the app explains a failure itself, the explanation comes first and Git's output after a blank line. The same headline is used wherever an error is summarised (status row, Details headline, dialog errors, the comparison's error state); the full text stays under Details.
- **Details:** a MessageBox titled "Git operation details" with the full error text. `MainWindow.xaml.cs:886-890`
- **Workflow errors:** `GitException`, `IOException`, `UnauthorizedAccess`, `Argument` and `InvalidOperation`; external launches add `Win32Exception`. `MainWindow.xaml.cs:918-919, 857-865`
- **Closing during a write:** the close is refused with the footer "A Git operation is running. Close this window once it finishes." `MainWindow.xaml.cs:139-144`
- **Other footer messages:** "Ready", "Settings saved", "Choose Git for Windows in Settings.", the checkout path, "{Operation}. Continue in Terminal." `MainWindow.xaml.cs:124, 464-466`, `MainWindow.Settings.cs:35, 96`

### Stale-result guards (cancellation sources, generations, identity checks)
- MainWindow:
  - `_openRead` (open; startup discovery reuses its token). `MainWindow.xaml.cs:281-285, 350, 368`
  - `_refreshRead`, plus `ReferenceEquals(_repository/_git)` checks. `MainWindow.xaml.cs:429-451, 497-502`
  - `_inventoryRead` (linked to the caller's token). `MainWindow.xaml.cs:513-532`
  - `_authorRead`. `MainWindow.Commit.cs:80-115`
  - `_authorHintRead` / `_authorHintGit` identity. `MainWindow.Commit.cs:39-55`
  - `_pendingRead` plus the `PendingTip` record identity. `MainWindow.Revisions.cs:85-108`
  - `_revisionRead` (squash messages, rewrite prepare, copy messages). `MainWindow.Revisions.cs:210-228, 266-282`, `MainWindow.History.cs:623-644`
  - `_historyStart`, plus stream identity (`ReferenceEquals(stream, _history)`) and the `queuedInitialRow` interlock for publishing. `MainWindow.History.cs:216-248, 263-341`
  - `_filesRead`. `MainWindow.History.cs:476-513`
  - `_writeCancellation` (fetch, clone). `MainWindow.xaml.cs:573, 698, 241`
  - The startup discovery source. `MainWindow.Startup.cs:18-32`
  - Draft revisions `_draftRevision` / `_nextDraftRevision`. `MainWindow.xaml.cs:21-24, 646-652`
  - The selection confirmation passed to the patch refresh. `MainWindow.xaml.cs:438-441, 470-471`
- Timeouts: Settings validation (8 s) and the settings identity read (3 s, or 8 s for the hint). `MainWindow.Settings.cs:77, 107`
- PatchView:
  - Session cancellation plus `ReferenceEquals(_active, session)`. `PatchView.xaml.cs:33, 155, 168, 397, 417`
  - `_previewGeneration` / `_displayedPreviewGeneration`. `PatchView.xaml.cs:90-91, 157, 177, 212, 448`
  - `_layoutRevision`. `PatchView.xaml.cs:544, 584`
  - `_highlighting` plus a page identity check. `PatchView.xaml.cs:474-519`
  - `_export`. `PatchView.xaml.cs:815-850`
  - The `_warmPreview` slot. `PatchView.xaml.cs:184-237`
- Other windows: `CommitEditor._generation` (`CommitEditor.xaml.cs:37, 41, 53`); `RemoteSettingsWindow._operation` and `_accountRead` (`RemoteSettingsWindow.cs:313-340, 204-242`); `AccountsWindow._lifetime` (`AccountsWindow.cs:15, 56`).
- Debounce timers: history search 270 ms, file filter 160 ms, focus refresh 500 ms, sync hold 440 ms, progress delay 160 ms; the inventory waits up to 350 ms for the startup preview. `MainWindow.xaml.cs:521`

---

## 10. Settings, repository settings, remotes, accounts, identities

### Settings dialog
- It is a generic Prompt dialog, not a dedicated window. `MainWindow.Settings.cs:39-101`
- Before it opens, the app discovers tools once and reads the configured Git identity (3 s timeout).
- Fields:
  - "_Git executable": combo of detected Git installs, with browse.
  - "_Editor": combo of detected editors, with browse.
  - "Default commit _identity": fixed choices of "Automatic (Git)" plus profiles, with an "Edit identities…" button.
- A hint is added when several tools are detected.
- Validation: the paths must be fully qualified existing files, otherwise the footer reads "Choose existing Git and editor executables.". Git is checked with `git --version` within 8 s ("The selected executable did not respond to git --version.").
- On Save: the app stores the values, recreates the Git instance, re-reads the author, saves, and shows "Settings saved".
- **Tool discovery:**
  - Editors (Code, Insiders, VSCodium, Cursor, Rider, Sublime) are searched on PATH, under `%LOCALAPPDATA%\Programs`, Program Files and Program Files (x86), in JetBrains Toolbox, and in `Program Files\JetBrains\JetBrains Rider*`.
  - Git uses `FindGitExecutables`.
  - The result is cached for the session.
  - The Settings tooltip becomes "Settings and available tools" when several tools are found.
  - `ToolCatalog.cs:8-37`, `MainWindow.Settings.cs:17-23`
- **`CheckGitAsync`:** re-adopts the startup Git; the footer reads "Choose Git for Windows in Settings." if none is found. `MainWindow.Settings.cs:25-37`

### Repository settings window
- A modeless window titled "Repository settings · {caption}", 565 wide and at most 94% of the work area high, with a scrolling body. `RemoteSettingsWindow.cs:48-146`
- Entry points: the sync button's Configure action, and the registry row's Edit button. `MainWindow.Settings.cs:114-144`
- After a save, the main window refreshes if the same repository is open and idle. `MainWindow.Settings.cs:138-142`
- **Fields:** path text, "_Alias", "Commit _identity" (Automatic plus profiles, with "Edit identities…"), then a separator, progress and status, "_Remote", "Repository _URL", the authentication fields, and "HTTPS _account" (editable).
- **Buttons:** "_Save", "_GitHub accounts…", "_Test saved remote", website (`ExportGlyph`), and Cancel/Close.
- **Init:**
  - Reuses the open repository and remote list when the path matches, else opens the path.
  - Rejects a path from another repository: "This path belongs to a different repository. Add that checkout to the registry to edit its remote."
  - With no remotes, it offers "origin" for an add.
  - Loads the saved authentication, the URL and the account for the selected remote.
  - `RemoteSettingsWindow.cs:171-202`
- **Save:**
  - The URL is required ("Enter a repository URL.") when the remote or its authentication changed.
  - Authentication is validated against the URL.
  - `SaveRemoteAsync` adds or updates the remote.
  - The authentication is stored (Git defaults is stored as nothing).
  - `Saved` fires, alias and identity are saved, and the status reads "Repository settings saved".
  - `RemoteSettingsWindow.cs:261-290`
- **Save during a cancellable operation:** saves only alias and identity; the label becomes "_Save alias and identity". `RemoteSettingsWindow.cs:128-134, 352-353`
- **Test:** `CheckRemoteAsync` uses the *saved* authentication; status "Connection succeeded". `RemoteSettingsWindow.cs:292-298`
- **Website:** `GetRemotePageForAsync`, then a shell-open of the URL; "This remote has no website." when there is none. `RemoteSettingsWindow.cs:300-311`
- **Enable rules:** `RemoteSettingsWindow.cs:342-361`
  - The account field is visible only for HTTPS URLs with the Git defaults or GCM mode.
  - The GitHub accounts button is visible only for `github.com` HTTPS remotes.
  - Test and Website need an existing remote.
- **Accounts:** loaded lazily on drop-down for github.com only. Changing the URL or mode cancels the read. `RemoteSettingsWindow.cs:204-245`

### Authentication modes
- The five modes: "Git defaults", "HTTPS · Git Credential Manager", "OpenSSH · private key file", "OpenSSH · agent or security key", "Plink · Pageant or YubiKey". `RemoteAuthenticationFields.cs:13-20`
- Field visibility:
  - The client field shows for the key, agent and Pageant modes.
  - The key file field shows only for the key mode.
  - Switching to or from Pageant clears the client path.
  - An empty client field is auto-filled with a found client.
  - `RemoteAuthenticationFields.cs:65-88`
- **Client search order:** for Pageant, `ProgramFiles\PuTTY-CAC\plink.exe` then `ProgramFiles\PuTTY\plink.exe`. For OpenSSH, `System32\OpenSSH\ssh.exe` then `<git root>\usr\bin\ssh.exe`. PATH comes last in both cases. `RemoteAuthenticationFields.cs:111-122`
- **Browse filters:** SSH client `*.exe`; key file `*.*`. `RemoteAuthenticationFields.cs:90-109`
- **Value:** null for Git defaults; otherwise kind, client path and key path. `RemoteAuthenticationFields.cs:49-51`
- **Persistence:** saved authentications live in a list keyed by (common dir, remote). The last matching entry wins. Git defaults removes the entry. `MainWindow.Settings.cs:161-179`

### GitHub accounts window
- Modeless. On load it checks for Git Credential Manager (`CredentialManagerVersionAsync`) before enabling anything. `AccountsWindow.cs:19-65`
- It lists saved accounts ("N saved GitHub account(s)" or "No GitHub accounts saved").
- "Sign in in browser" shows "Waiting for the browser sign-in…" while it waits.
- "Forget selected…" asks Yes/No (No is the default).
- Close is the Cancel button. Closing cancels everything through `_lifetime`.
- The accounts list in Repository settings reloads after this window closes. `RemoteSettingsWindow.cs:247-259`

### Author identities window
- A modal dialog with a list of "Name <email>" and buttons "_Add…", "_Edit…" (or double-click), "_Remove" (with a Yes/No confirmation), "_Save" (default) and Cancel. `AuthorIdentitiesWindow.cs:18-101`
- Edit prompts for "_Name" and "_Email". Both are required ("Enter a name and email."), and duplicates are rejected ("This identity already exists.").
- `UpdatedIdentity` maps an original identity to its edited form; it returns null if the identity was removed.
- On Save the app replaces `AuthorProfiles`, remaps the default and every per-repository identity, saves, and returns the remapped selection. `MainWindow.Commit.cs:58-74`

---

## 11. Windows-specific dependencies

### Framework and window chrome
- **Target framework:** `net10.0-windows`, WPF, `.ico` application icon; there is no `app.manifest`, so DPI awareness is the WPF default. `GitWorktreeClient.App.csproj:4-10`
- **Libraries:** AvalonEdit (WPF-only) is the diff editor. Markdig is cross-platform. TextMateSharp.Grammars relies on native Oniguruma, hence the `DllNotFound` catch at `PatchView.xaml.cs:510`. `GitWorktreeClient.App.csproj:15-17`
- **Theme:** `ThemeMode="System"` (WPF Fluent). `App.xaml:4`
- **Custom chrome:**
  - `WindowStyle=None` and a `WindowChrome` with caption height 54, resize border 6, no glass, no Aero caption buttons. `MainWindow.xaml:1-4`
  - Elements that must stay clickable in the caption area are marked `IsHitTestVisibleInChrome`. `MainWindow.xaml:31, 49, 91, 110, 399`
  - Min, max and close use `SystemCommands`. `MainWindow.Interactions.cs:51-70`
- Window size: minimum 1040×608, default 1270×810. `MainWindow.xaml:1`

### Theme detection
- The registry value `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme` decides light or dark. `App.xaml.cs:79-84`
- An `HwndSource` hook re-applies the palette on WM_SYSCOLORCHANGE (0x15), WM_SETTINGCHANGE (0x1A) and WM_THEMECHANGED (0x31A), coalesced. `App.xaml.cs:53-77`
- In high-contrast mode the palette uses `SystemColors` brushes. `App.xaml.cs:149-160`
- The full light and dark palette is defined at `App.xaml.cs:92-147`.

### Fonts and icon glyphs
- Segoe UI (window, menus), Consolas (diff editors, gutter, commit IDs, Markdown source, code font). `MainWindow.xaml:1`, `PatchView.xaml:66`, `VisualDiffRendering.cs:91`, `CommitMarkdown.cs:19`, `CommitEditor.xaml:48`, `MainWindow.xaml:335`, `WorkspaceControls.xaml:163,191`
- Segoe Fluent Icons with Segoe MDL2 Assets as fallback:
  - `E70D` chevron down: repository picker (`MainWindow.xaml:33`), header pickers (`HeaderPickers.xaml:107`), sync options (`MainWindow.xaml:97`), author button (`MainWindow.xaml:190`), commit editor author (`CommitEditor.xaml:23`).
  - `E713` Settings: `MainWindow.xaml:111`.
  - `E921` Minimize: `MainWindow.xaml:112`.
  - `E922` Maximize / `E923` Restore: `MainWindow.xaml:113`, `MainWindow.Interactions.cs:67`.
  - `E8BB` Close: `MainWindow.xaml:114`.
  - `E70F` Edit repository settings: `MainWindow.xaml:442`.
  - `E711` Remove from list: `MainWindow.xaml:443`.
- All other icons are vector path geometries. `WorkspaceControls.xaml:3-27`

### Executables launched
- `explorer.exe <dir>`. `MainWindow.xaml.cs:822-826`
- `explorer.exe /select,"file"`. `MainWindow.xaml.cs:788`
- `cmd.exe` in a folder. `MainWindow.xaml.cs:786`
- `wt.exe -d <dir> [shell…]`, falling back to `cmd.exe` or the shell directly when `Win32Exception` is raised. `MainWindow.xaml.cs:828-844`
- `powershell.exe -EncodedCommand`. `MainWindow.xaml.cs:813`
- `notepad.exe <patch>`. `PatchView.xaml.cs:827-829`
- ShellExecute of a folder (`MainWindow.xaml.cs:854-855`) and of a URL (`RemoteSettingsWindow.cs:310`).
- External launches run on a background thread; errors go to the footer. `MainWindow.xaml.cs:857-865`

### Clipboard, dialogs, paths
- **Clipboard:** `Clipboard.SetText` on a dedicated STA thread; `ExternalException` is reported. `MainWindow.History.cs:647-663`
- **Dialogs:** `Microsoft.Win32.OpenFolderDialog` (`ClientDialogs.cs:16-22`); `OpenFileDialog` with a "Windows executables (*.exe)" filter (`ClientDialogs.cs:113-119`, `RemoteAuthenticationFields.cs:101-107`); `SaveFileDialog` for `.patch` (`PatchView.xaml.cs:805-812`); `MessageBox` for details, undo confirmation, forget account and identity errors.
- **DPI:** `VisualTreeHelper.GetDpi(...).PixelsPerDip` for gutter text (`VisualDiffRendering.cs:131`); `UseLayoutRounding=True` (`MainWindow.xaml:1`); `SystemParameters.WorkArea` (`RemoteSettingsWindow.cs:59`).
- **Path semantics:** comparisons are case-insensitive, normalise `/` to `\`, and trim trailing separators. `MainWindow.xaml.cs:921-925`
- **Well-known locations:** `%LOCALAPPDATA%`, `ProgramFiles(x86)`, `Environment.SystemDirectory\OpenSSH`, `%TEMP%`. `Settings.cs:83`, `ToolCatalog.cs:13-16`, `RemoteAuthenticationFields.cs:113-117`, `DiffAlignment.cs:119`
- **Credential store:** the accounts window text names Git Credential Manager and Windows Credential Manager. `AccountsWindow.cs:39`

---

## 12. Keyboard shortcuts, access keys, tooltips, focus

### Shortcuts
- **F5:** Refresh. `MainWindow.xaml:13-18`
- **Escape:** closes the expanded commit editor; otherwise closes the repository flyout. `MainWindow.Interactions.cs:103-116`
- **Enter / Escape in history search:** Enter searches now, Escape clears. `MainWindow.History.cs:184-197`
- **Down arrow on the primary sync button:** opens the sync menu. `MainWindow.Interactions.cs:287-295`
- **Shift+wheel in diff editors:** horizontal scroll. `PatchView.xaml.cs:697-704`
- **Prompt dialogs:** the action button is the default (Enter) and Cancel is the cancel button (Esc). `ClientDialogs.cs:136-142`
- **Identities dialog:** "_Save" is the default (Enter) and Cancel is the cancel button (Esc); a double-click edits. `AuthorIdentitiesWindow.cs:44-54`
- **Accounts window:** Close is the cancel button. `AccountsWindow.cs:48`
- **Repository settings:** "_Save" is the default (Enter). There is no cancel button, so Esc does not close the window. `RemoteSettingsWindow.cs:27, 31`
- **Commit editor:** Bold, Italic, Bullets and Numbering are bound to WPF `EditingCommands` (their default WPF gestures apply). There are no app shortcuts for Apply. `CommitEditor.xaml:32-39`

### Access keys
- Main window: tabs "_Changes" and "_History"; "_Commit"; footer "_Cancel" or "Run in _background". `MainWindow.xaml:162, 285, 197, 477`, `MainWindow.Interactions.cs:358`
- Welcome: "_Open local repository…", "_Clone repository…", "_Initialize…". `MainWindow.xaml:123-125`
- Flyout: "_Add", "_Clone", "_Initialize repository…". `MainWindow.xaml:414-419`
- Sync menu: "_Fetch only", "Fetch and _pull". `MainWindow.xaml:100-101`
- Change menus: "_Stage …" and "_Unstage …". `MainWindow.History.cs:101`
- Commit menu: "Copy commit _ID(s)", "Copy commit _message(s)", "Show commit in _Terminal". `MainWindow.Revisions.cs:129-131`, `MainWindow.xaml:324`
- Dialog labels:
  - "Repository _URL", "_Destination folder", "_Branch", "_Start point", "_Worktree folder".
  - "_New folder", "_Reason (optional)", "_Remote", "_Branch name", "_Source branch", "Remote _branch name".
  - "_Git executable", "_Editor", "Default commit _identity".
  - "_Authentication", "_SSH client", "_Private key file".
  - "_Alias", "Commit _identity", "HTTPS _account", "_Name", "_Email".
- Repository settings buttons: "_Save" / "_Save alias and identity", "_GitHub accounts…", "_Test saved remote".
- Identity buttons: "_Save", "_Add…", "_Edit…", "_Remove".

### Tooltip and automation conventions
- The `IconButton` and `IconToggle` styles default the tooltip to `AutomationProperties.Name`, with `ShowOnDisabled=True`. `StatusIconButton` also shows on disabled. `WorkspaceControls.xaml:100-113, 130-136`
- Every icon-only control sets `AutomationProperties.Name`.
- Polite live regions: `FooterText`, `OperationText`, `PatchStatus`, the Repository settings status. `MainWindow.xaml:468, 478`, `PatchView.xaml:46`, `RemoteSettingsWindow.cs:103`
- Dynamic tooltips: maximize/restore (`MainWindow.Interactions.cs:68-69`); sync tooltips (§4); worktree picker; repository picker (`MainWindow.xaml.cs:345, 406-407, 417-418`).

### Focus rules
- Opening the flyout focuses Add; Escape returns focus to the repository picker. `MainWindow.Interactions.cs:86, 114`
- The flyout cycles Tab inside itself. `MainWindow.xaml:410`
- Closing the expanded editor focuses the message box. `MainWindow.Commit.cs:307-308`
- The commit editor focuses the visual editor with the caret at the start; switching modes focuses the active editor. The formatting buttons are not focusable and return focus to the editor. `CommitEditor.xaml.cs:66-68, 87, 105, 115`, `CommitEditor.xaml:31-40`
- Right-clicking a row focuses it. `MainWindow.History.cs:92-93`
- The tab strip uses local Tab navigation (`MainWindow.xaml:133`). Menus cycle with arrow keys; picker lists keep arrow navigation inside the list. `WorkspaceControls.xaml:199`, `HeaderPickers.xaml:132`

---

## 13. Caches and performance

- **Drafts:** per git dir, in memory, unbounded, not persisted. `MainWindow.xaml.cs:22`
- **Small preview cache (PatchView):**
  - Up to 12 entries, keyed by `DiffRequest` including the whitespace and context options.
  - Only for single-page diffs with ≤120 rows and ≤100,000 characters.
  - Only commit diffs, or worktree/untracked diffs with a checkout. Index diffs are never cached.
  - Validated by the Git instance and by input stamps (size, mtime, ctime and attributes of `index`, the file and the old file).
  - Cleared, with the generation bumped, on every workspace refresh.
  - `PatchView.xaml.cs:88, 239-257, 309-322, 224-229`
- **Warm preview:** a single slot. The next file in the list is prefetched after 180 ms and stored only if its stamps did not change. `PatchView.xaml.cs:184-222`
- **Completed commit preview:** kept across tab switches; selecting the same commit file skips the reload. `PatchView.xaml.cs:110-120`, `MainWindow.History.cs:55, 560`
- **Per-session full sources** for syntax highlighting. `PatchView.xaml.cs:26, 37`
- `VisualDiffPage` is reused when the page is unchanged. `PatchView.xaml.cs:415-416`
- Syntax colors are reapplied only when they changed. `PatchView.xaml.cs:500-505`
- **Lists and pickers:** incremental change-list updates (≤12 edits) (`ChangesListBox.cs:15-49`); picker sources reused when the sequence is equal (`MainWindow.xaml.cs:412-413`, `MainWindow.Revisions.cs:36-41`); virtualised lists and pickers (`App.xaml:107-116`, `HeaderPickers.xaml:87-93`).
- **History:** 200 commits per page. A fast path reads the most recent history (Core). Pages are thrown away on reset; there is no cross-page cache. `Core/GitRepository.cs:336, 365-367`
- **Bounded:** recent repositories (20), syntax time budgets, LCS cell budget, and the 512-row in-memory limit before spilling to disk (§8).
- **Cached for the session:** tool catalog (`MainWindow.Settings.cs:19`); TextMate options and registry (lazy, `PatchSyntax.cs:14-15`); global identity hint per Git instance.
- **Deferred work:**
  - The inventory (branches, worktrees, remotes) is read after the status.
  - At startup it waits up to 350 ms for the first preview, then for an idle dispatcher. `MainWindow.xaml.cs:497-506, 518-524`
  - The pending commit strip waits for the preview and for `ContextIdle`. `MainWindow.Revisions.cs:90-92`

---

## Possible bugs and inconsistencies

1. **Rewrite remote item vs handler.** The menu item needs `!requiresResolution`, which excludes ahead > 0 && behind > 0, so it only appears when ahead == 0. The handler accepts ahead up to 5. `MainWindow.Interactions.cs:177, 217-218` vs `MainWindow.Revisions.cs:262-264`
2. **Errors cleared too quickly.**
   - Every successful status refresh calls `SetFooter(path)`, which clears the error and hides Details. `MainWindow.xaml.cs:466, 901-907`
   - Activating the window schedules such a refresh after 500 ms. `MainWindow.xaml.cs:127-133`
   - So an error can disappear after the user closes a modal dialog, including the Details MessageBox.
3. **`EditorPath` is unused.** It is persisted but never read anywhere. Export always opens `notepad.exe`. `MainWindow.Settings.cs:88`, `PatchView.xaml.cs:827`
4. **Previous change button.** It is disabled on page 0 before any jump (`row < (_lastJump ?? 0)`), although `NavigateChangeAsync` would jump to the last change from that state. `PatchView.xaml.cs:861` vs `779-781`
5. **Undo tooltip.** The History undo tooltip says "…and stage its changes", but the outcome can be unstaged, as the confirmation and footer acknowledge. `MainWindow.Revisions.cs:121`, `MainWindow.xaml:311` vs `MainWindow.Revisions.cs:174, 196`
6. **Markdown round-trip after a visual edit.**
   - Emphasis maps only by delimiter count, so `~~strike~~` (and other advanced-extension emphasis) becomes Bold or Italic and is written back as `**` or `*`. `CommitMarkdown.cs:96, 161-164`
   - Literal text is not re-escaped when written, so `\*` becomes `*`. `CommitMarkdown.cs:92, 153`
   - The Heading button only toggles level 2. `CommitEditor.xaml.cs:96-106`
7. **Corrupt settings are lost.** Unreadable or invalid JSON silently gives defaults, and the next save overwrites the file. `Settings.cs:47-50, 61-75`
8. **Alt+C collisions.** "_Changes", "_Commit", footer "_Cancel", and "_Clone" (flyout and welcome) all use Alt+C. `MainWindow.xaml:162, 197, 477, 415, 124`
9. **Worktree actions during a write.**
   - The worktree picker stays enabled during writes. `MainWindow.xaml.cs:616`
   - Move, Lock and Unlock visibility is not gated by `ready`. `MainWindow.Worktrees.cs:18-21`
   - Their handlers do not check `_writing`, so the dialog opens and the action is then dropped silently by `RunWriteAsync`. `MainWindow.Worktrees.cs:63-112`, `MainWindow.xaml.cs:567-568`
   - Removing a registration is also allowed while writing. `MainWindow.Interactions.cs:131`
10. **Removing a registration leaves data behind.** It does not remove the repository's `AuthorByRepository` / `RemoteAuthentications` entries or its in-memory draft. `MainWindow.Interactions.cs:131-169`
11. **"Add remote…" flicker.** On open, `_remotes` is reset to `[]` and the inventory is deferred, so after the first status arrives the sync button briefly shows "Add remote…" (Configure) until remotes load. `MainWindow.xaml.cs:315, 353`, `MainWindow.Interactions.cs:179`
12. **Preview cache eviction.** It removes `Dictionary.Keys.First()`, which is not guaranteed to be the oldest entry after removals. `PatchView.xaml.cs:254-255`
13. **Page size duplicated.** The History summary hard-codes 200 per page, duplicating Core's default `pageSize`. `MainWindow.History.cs:365`
14. **Stale summary tooltip.** The History summary tooltip is set only for non-search results, so it goes stale during a search. `MainWindow.History.cs:367-373`
15. **Identity edits survive Cancel.**
    - "Edit identities…" inside Settings or Repository settings saves immediately, even if the outer dialog is then cancelled. `MainWindow.Commit.cs:64-72`, `MainWindow.Settings.cs:62-67`, `RemoteSettingsWindow.cs:79`
    - Saving the identities window also copies auto-detected identities (global Git identity, per-repository identities, suggestion) into `AuthorProfiles`. `MainWindow.Commit.cs:29-32, 60, 64`
16. **"App default" pins the identity.** Choosing it stores an explicit per-repository identity equal to the current default; a later default change in Settings does not update it. `MainWindow.Commit.cs:200, 224-229`, `MainWindow.Settings.cs:89-91`
17. **Repository settings window.** It is modeless and has no Esc/cancel button; several instances can be open at once. `MainWindow.Settings.cs:137-143`, `RemoteSettingsWindow.cs:31`
18. **SSH client fallback.** With no Git path, the search falls back to `ProgramFiles\usr\bin\ssh.exe` (the variable named `local` holds ProgramFiles). `RemoteAuthenticationFields.cs:113-117`
19. **Pull and Push cannot be cancelled** (no cancellation source), unlike Fetch and Clone; Cancel becomes "Run in background". `MainWindow.xaml.cs:704-708, 734-735`
20. **Closing during a background write.** After "Run in background", closing is still refused while the write runs. `MainWindow.xaml.cs:139-144` vs `MainWindow.Interactions.cs:390`
21. **Publish message points to Terminal.** "Add a Git remote in Terminal before publishing this branch.", although the app has an "Add remote…" flow. `MainWindow.xaml.cs:724` vs `MainWindow.Interactions.cs:208, 246`
22. **Copy order.** Copy IDs and messages follow the order in which commits were selected, not list order. `MainWindow.History.cs:612, 619`
23. **Show in Terminal enable rule.** The menu item enable rule does not check `GitExecutablePath` or the Id format; the handler silently returns. `MainWindow.Revisions.cs:133` vs `MainWindow.xaml.cs:804-807`
24. **Squash eligibility.** The UI only checks that the selection is linear, not that the chain ends at HEAD; the actual check happens in Core `SquashCommitsAsync`. `MainWindow.Revisions.cs:115-116, 141-160`
25. **Dead code and resources.** `PatchView.LoadAsync` (no-checkout path) has no callers (`PatchView.xaml.cs:104`). The `PatchHunk` brush is defined but hunk rows use `AppStatus` (`App.xaml.cs:138`, `VisualDiffRendering.cs:20`).
26. **Settings opens slowly.** It waits for tool discovery and a Git identity read of up to 3 s before the dialog appears. `MainWindow.Settings.cs:46-47, 103-112`
