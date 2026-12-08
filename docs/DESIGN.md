# Simple Git Desktop interface design

This is the design for the portable frontend. It keeps the R32 layout: a dark title and status area, medium-tone repository, worktree and branch selectors, and lighter working surfaces, with the file list on the left and the comparison on the right. The comparison is the reason the app exists, so every other element is quieter than the code.

## Flaws in R32 this design fixes

| R32 | Problem | Decision |
| --- | --- | --- |
| Selectors are two-line outlined boxes with a "Current worktree" caption | Tall header (60 px), names cut to `import-legacy-…`, the worktree box repeats the branch | One-line chips with a leading icon, 30 px high. The worktree chip shows the worktree, the branch chip shows the branch. Long names trim in the middle |
| Selector dropdown is a combo popup with an unlabeled icon row above the items | Narrower than its content, actions have no names, no search | One flyout component for all three selectors: filter field, two-line rows, row actions on hover and focus, labeled commands in a footer |
| Sync menu opens over the status row and toolbar, right edge misaligned | Looks detached | Menu aligns to the right edge of the whole sync button and opens below the title, with an icon and shortcut on each item |
| Commit subject and commit details render white on a pale band | Unreadable | Every text and surface pair is checked for contrast in `design/contrast-checks.json` |
| Selected rows are saturated indigo with white text | The loudest thing on screen is the selection, the status word loses contrast | Tinted selection with an accent bar and normal text. Focus is a separate ring |
| File status is a grey word (`Modified`, `Untracked`) | Low contrast, wide, pushes the path out | One colored letter (M A D R U !) with the full word in the tooltip and accessible name |
| Path is one string trimmed at the end | The file name disappears first | File name first in normal text, directory after it in muted text, the directory trims first |
| Explorer and terminal icons appear in the status row and again in the comparison toolbar | Same two icons twice within 60 px | Status row keeps them for the checkout. File-level reveal, terminal, copy path and open externally move to the comparison's overflow menu and the file context menu |
| Ten unlabeled toolbar icons above the comparison | Hard to parse | Layout becomes one three-segment control. Whitespace and full context are toggles. Previous and next change show a position. Everything else is in the overflow menu |
| Undo and squash sit under the commit list, away from the commits | Misplaced | They are row actions on eligible commits and a selection bar when several commits are selected, as well as context menu entries |
| Parent picker is always shown | Empty control for ordinary commits | Shown only for merge commits |
| Commit dates are raw ISO text | Hard to scan | Relative date in the row, absolute local date in the tooltip |
| Empty side of an aligned change is blank | Looks like an empty file region | Hatched filler |
| Scrollbars are thick and saturated | Compete with the code | Thin neutral scrollbars. The overview ruler keeps the change marks |
| Commit button looks the same enabled and disabled | No clear primary action | Filled accent when it can commit, flat and muted when it cannot |

## Tokens

Colors live in `design/palette.json` and are generated into `src/SimpleGit.Desktop/Theme/Palette.axaml` by `design/generate_palette.py`. `design/check_contrast.py` checks 112 pairs per theme: body text at 7:1, secondary text and status letters at 4.5:1, control borders and focus rings at 3:1. A palette change that fails the check does not ship.

| Level | Role | Light | Dark |
| --- | --- | --- | --- |
| 1 | Title and status (`ChromeBg`) | `#171B29` | `#0B0D13` |
| 2 | Selectors (`SelectorBg`) | `#30374F` | `#232A40` |
| 3 | Lists and bands (`PanelBg`, `PanelAltBg`) | `#F3F5F9`, `#E9EDF4` | `#1B1F2A`, `#222734` |
| 3 | Comparison (`SurfaceBg`) | `#FFFFFF` | `#161922` |

Indigo (`Accent`) is used only for the primary action, selection, focus and links, and for the one reminder that work waits on the current branch (stashes made on it). Green and red are reserved for additions and removals. Amber, blue and orange appear only as file status letters, except that a stopped operation's banner and the one warning a dialog gives against a risky option use amber (`WarningSoft` with a `WarningLine` edge).

- Type: Inter for the interface at 13 px, 12 px for secondary text, 11 px for captions. JetBrains Mono for code at 12.5 px with a 20 px line. Both fonts ship with the app so metrics match on every OS.
- Spacing steps: 4, 8, 12, 16 px. Rows: 26 px for files, 44 px for commits. Controls: 28 px in panels, 30 px in the title.
- Radius: 4 px rows, 6 px controls, 8 px flyouts and dialogs.
- Icons: one outline set at 16 px on a 1.5 px stroke, drawn as vector paths so they are sharp at every scale. Every icon button has a tooltip and an accessible name.

## States

| State | Rows | Buttons and fields |
| --- | --- | --- |
| Rest | Transparent | Flat, or filled for the primary action |
| Hover | `RowHover` | One step lighter or darker fill |
| Selected | `RowSelected` with a 2 px accent bar at the left edge | Checked toggles use `AccentSoft` with accent icon |
| Selected, pane inactive | `RowSelectedInactive`, bar in `LineStrong` | — |
| Keyboard focus | 1.5 px `FocusRing` inside the row, shown only for keyboard focus | 1.5 px `FocusRing` outside the control with a 1 px gap |
| Disabled | Text in `TextDisabled`, no hover | Text in `TextDisabled`, flat fill, no hover, arrow cursor |
| Pressed | — | One step past hover |

Hover never looks like selection and selection never looks like focus. Disabled never relies on opacity alone. At start-up focus is in the active view's list (Unstaged, or Staged when only it has rows; the commit list in History; the view tabs when there is nothing to list) or on the Welcome view's first action, without the focus ring until the keyboard is used. The focus ring is drawn whole on every control: it sits outside the control's bounds, so its adorner is not clipped to them. The comparison shows the same ring just inside its edge.

## Layout

Minimum window 1040 × 608, or the working area of the screen the window opens on when that is smaller (a high scale on a small screen): the window then fits the working area, the chips narrow, and the sync button, Settings, the window controls and Commit stay reachable. The sidebar is 382 px by default and resizes between 258 and 540 px.

### Title, 44 px, level 1

Left to right: repository chip (spans the sidebar width), worktree chip, branch chip, drag region, sync button, settings, window controls. Chips are 30 px high with 8 px between them and 8 px from the window edges and the sidebar seam. The sync button is the only light element in the title: icon, verb (Fetch, Pull, Push, Publish) and counts such as `↑1 ↓2`, with a separate chevron segment for the menu. The drag region between the branch chip and the sync button is never narrower than 32 px. When the title is too narrow for both names, the longer of the worktree and branch chips narrows first and its name trims in the middle. The sync button, settings and window controls keep their full width at every window size.

The primary segment has no tooltip. Instead, resting the pointer on it for 350 ms, or keyboard focus on it for 600 ms, opens the **commits card**: a popup under the sync group with the right edges aligned, 440 px wide (narrower only if the window has less room left of the sync group), so the subjects have room, on the selector flyouts' surface (`RaisedBg`, `PopupLine` border, 8 px radius, the same shadow). It stays open while the pointer is over the segment or the card, or keyboard focus is on the segment, and closes 150 ms after none of these holds. Escape, a click anywhere, the window losing activation and a click on the segment (which still runs its verb) close it at once; it then reopens only after the pointer or focus has left the segment and come back. It never takes focus, has no interactive rows, and is never open together with the menu. The segment's accessible help text is the card in one sentence: `2 commits to push, 3 to pull from origin/feature/x`.

- To push: the up arrow and `2 commits to push to origin/feature/x` (a long upstream wraps to a second line), then up to six 28 px rows, the subject at the left trimmed with an ellipsis and a muted caption at the right, `a1b2c3d · 3 h` with the 7-character ID in the mono font, then a 24 px caption row `and 4 more`. Without an upstream (the Publish verb): `3 commits not on any remote` (`Every commit is on a remote` when there are none).
- To pull: the down arrow and `3 commits on origin/feature/x`; the captions name the author, `Mira Okafor · a1b2c3d · 2 h`. Captions line up in columns.
- Diverged: To pull, then To push, and a muted footer `Merge or rebase in a terminal, then push.`: Pull only fast-forwards, so for a diverged branch it is disabled and the verb is Resolve, which opens a terminal.
- Up to date (the verb is then Fetch: Pull appears only when the upstream has commits this branch lacks): `Up to date with origin/main` and under it, muted, `Fetched 12 min ago` from the newest `FETCH_HEAD` of the repository (Git writes it in the Git directory of the worktree that fetched), or `Not fetched yet`. An upstream whose ref is gone reads `origin/main is gone`.
- Other states, one line in the tooltip's words: `Add a remote to publish this repository`, `Detached HEAD`, `Reading remotes…`, `Bare repository`, `Merge in progress. Continue in a terminal`, `This branch has no commits yet`.

The headers count exactly what the button counts. The commits are read when the card opens, off the UI thread (the latest read wins), and cached by HEAD and upstream, so reopening the card over an unchanged branch starts no Git process; a status refresh checks an open card again and a closed card reads nothing. While the commits are read the rows keep their height, blank; after 150 ms the first says `Reading commits…`. A failed read is one muted line, `The commits could not be read`.

- Windows: custom minimize, maximize and close at the right, 46 × 44 px, close turns red on hover. Snap layouts work on the maximize button.
- macOS: native traffic lights at the left. The repository chip starts after them. No custom window buttons.
- Linux: custom controls at the right when the window manager allows client decorations, otherwise the system frame with the same title row beneath it.

### Status, 24 px, level 1

Left: the checkout path while idle. During work it shows a spinner, the operation text and a determinate bar where Git reports progress, then Cancel. Errors show in `ChromeDanger` with Details. A notice may end with at most two quiet text buttons right after its text: 20 px high, 12 px text in `ChromeAccent`, no fill until hovered (`ChromeHover`), each with a tooltip and an accessible name; when the row is narrow the text trims and the buttons stay whole. A button clears the notice and then acts. They serve `Git speed-ups turned on for orchard` with Undo, the one-time `Speed up Git for 3 repositories in your list?` with Speed up and Not now, and `Cherry-picked 2 commits to feature/x` with Show. A write that has waited 300 ms behind a speed-up of its repository reads `Waiting for Git speed-ups on orchard…` until it can run. Right: open the checkout in the file manager and in a terminal. Progress appears only after 150 ms so short reads do not flash. When several things run, the row names a running write first, then the newest operation the user started, then an automatic read; Cancel always acts on the operation the row names, so a refresh that starts during a fetch never takes Cancel away from the fetch.

### Sidebar, level 3

- Tabs: Changes with a count, and History. Text tabs with an accent underline, 32 px. Refresh sits at the right of the tab row for both tabs.
- Changes: `Unstaged` and `Staged` section headers at 28 px with a count. The header shows Stage all or Unstage all, and a menu with Select all, Clear selection and Invert selection; the Unstaged menu (tooltip "More") adds Stash changes… after a separator. Each row shows a stage or unstage button on hover and focus. Multi-select, the context menu with exact counts, and keyboard staging stay. A submodule with modified or untracked files in its own checkout shows as Modified with a muted `changed inside` tag (the Conflict tag's shape, `TextMuted` on a `LineStrong` border); its tooltip and accessible name say the same. The status is read without looking inside submodules, so the tag arrives a moment after the lists (at most two submodules are read at a time, in the background); F5 reads every submodule again.
- Stashes belong to the repository, so every worktree shows the same list and each stash names the branch it was made on. The list is read when a checkout opens and on every refresh (F5, returning to the window, after each write), behind a file stamp of the stash reference and its log, so a stash made in another worktree or a terminal appears when you return to the window or refresh. While the repository has any, a quiet 32 px row sits between the lists and the composer, also over "No changes": the archive icon, "Stashes" with a count, "2 from this branch" in `Accent` before the chevron when stashes were made on the current branch (the reminder after switching back; nothing is applied by itself), and a chevron. It is in the tab order; Enter, Space or a click open the stash list in place of the lists and the composer, under the tabs.
- Stash list: a 36 px header with Back ("Back to Changes"), "Stashes" with its count and Stash changes… at the right. Rows use the commit row: the message ("Work in progress" for Git's automatic one), then the branch icon, the branch (in `Accent` for the current branch) and the relative date in a muted caption; newest first. The whole row's tooltip has three lines: the message, the absolute local date and time, and "On main · stash@{n}" (the date has its own line, as in a commit row's tooltip, so it stays whole); the relative date's own tooltip is the absolute date. A row's accessible name reads the message, the branch and the relative date, and its help text the absolute date. Arrows move, Enter or a click opens, Esc, Backspace or Alt+Left go back and focus returns to the row it came from. The comparison says "Open a stash to see its changes". When the last stash goes, the tab returns to Changes.
- A stash: a 48 px header with Back ("Back to stashes"), the message trimmed at the end, and "branch · relative date · stash@{n}" under it; a 40 px action bar with Apply (primary), Delete (quiet, trash icon) and a menu with Apply and delete; then its files as Changes rows without stage buttons (untracked files are Added), the first selected, and the selected file's read-only comparison. Apply returns to Changes, where the applied files show, with "Applied “message”" (or "Applied with conflicts in 2 files · the stash is kept", with "(staged state not restored)" when Git could not stage them again). Delete confirms ("Delete this stash?", Cancel is the default) and returns to the list. Stash, apply and delete are disabled during a merge, rebase, cherry-pick or revert and in a bare repository, with the reason in the tooltip.
- Composer, top to bottom with 8 px between rows: the message field with the expand button inside its top-right corner, 8 px text padding; the identity chip on its own row, left-aligned (avatar, name, chevron), whose name trims only when it is longer than the whole row; the Commit button across the whole row, 32 px high; the unpushed-commit strip, which uses normal text colors and has Undo at its right.
- Commit names where the commit goes: `Commit to feature/x` (an unborn branch is named too), `Commit (detached HEAD)`, and `Committing…` while it writes. Its tooltip counts the files with the shortcut, `Commit 4 staged files to feature/x (Ctrl+Enter)` (Cmd on macOS), and its accessible name is `Commit 4 files to feature/x`; Alt+M and Ctrl+Enter commit. A branch longer than the row trims in the middle. At the narrowest sidebar (258 px) and at the minimum window, `Alex Morgan` and `Commit to feature/heat-wave` are whole. The expanded editor keeps `Commit 4 files`.
- History: "History of" with a branch selector (the checked-out branch first, marked "checked out here", then local and remote-tracking branches), then the search field with a search icon and a clear button. Commit rows have the subject on the first line and the short ID, author and relative date on the second. The footer shows the range and the page buttons together. The changed-files pane below has the commit subject, a copy-ID button, the filter field, and the parent picker for merges. See "Cherry-pick" for another branch's history.

### Comparison, level 3

- Header, 40 px: file name, then directory in muted text, then `+10 −2` in green and red. For renames `old → new`. Right side: layout segments (Unified, Split, Stacked), whitespace toggle, full-context toggle, previous and next change with `2 / 5`, overflow menu.
- Body: line numbers, then a 16 px marker column with `+` or `−` beside the text, then code. Added and removed lines are tinted across the full width with a stronger tint on the changed words. Marks cover whole words (`attempt` to `attempts` marks both words), and changes separated only by blanks join into one mark. A long name that mostly stays marks only the part that differs. A line that shares less than 30% of its words and symbols with the line it replaces gets no marks: the row tint already shows that it was rewritten. Collapsed context is a slim band with the count of hidden lines. Both split orientations scroll together on both axes. Shift plus wheel scrolls sideways.
- Overview ruler: a 4 px lane at the right edge with one mark per changed stretch. In a file shorter than the view a mark sits beside its rows and is as tall as they are. In a longer file marks are proportional and at least 2 px tall.
- No selection, loading over 150 ms, binary files, too-large files and errors each have a centered message with one suggested action, in the same place as the code.

### Cherry-pick

Cherry-pick copies commits from another branch to the checked-out one, and records where each copy came from unless the user turns that off on purpose.

- **Entry.** "History of" shows another branch's history, with "not checked out here" (or "remote-tracking branch") beside the selector and, under the search, "● marks commits that feature/x does not have". The mark is a 7 px `Accent` dot before the subject. A commit the checked-out branch already has, also as an earlier copy with the same patch ID (`git rev-list --cherry-mark`), is muted; while the marks are read the rows have none. Undo and squash leave the menu there, the selection bar's button becomes "Cherry-pick 2 commits…", and the context menu starts with "Cherry-pick 2 commits to feature/x…" (Ctrl+Shift+C, ⇧⌘C on macOS; Ctrl+Shift+P is Push), then Copy commit IDs and Copy commit messages. On the checked-out branch's own history the menu has no cherry-pick and the shortcut's tooltip says to choose another branch.
- **Order and what is left out.** Commits are applied oldest first (History's order, bottom up), whatever the click order. Selected commits the branch already has are left out and named in the dialog ("1 selected commit is already on feature/x and is left out: “Subject”."); with nothing left the command is disabled with the reason.
- **Dialog**, 600 px: "Cherry-pick 2 commits to feature/heat-wave", subtitle "From main · applied oldest first, each as a new commit" ("applied as a new commit" for one). The commits as numbered rows on `PanelBg` (number, subject, short ID and author in the mono font), then one line: "Each new commit ends with “(cherry picked from commit 2b6e0c95…)”, so it can be traced back." A collapsed "Options" disclosure (the details toggle) holds:
  - "Record where each commit came from" (`-x`), on, with "Adds “(cherry picked from commit …)” to each message. Recommended." Turning it off shows the amber warning "Nothing will link the copies to the originals, so a later merge of main can bring the same change twice and History can't show where it came from. Turn this off only when the originals are never published.", the line under the list says "The new commits will not say where they came from.", and collapsed the disclosure reads "Options (source not recorded)". Every dialog opens with it on: the choice is never remembered.
  - "Stage the changes, don't commit" (`--no-commit`), "Leaves them in Staged so you can edit before committing."; the primary button then reads "Stage 2 commits".
  - With a merge commit selected, its parent (`-m`, "Parent 1 (mainline) · subject" by default, the parents' subjects read behind the open dialog); a parent other than the first is refused while ordinary commits are selected too, with the reason. Without one, a muted "Merge commits: none selected, so no parent to choose."
  - Under the options, the exact command in the mono font on `PanelBg`: `git cherry-pick -x 2b6e0c95 7f3a9b21`.
- **Uncommitted changes** (untracked files count): a line says so and the primary button becomes "Stash and cherry-pick 2 commits" (the default), with "Keep changes" beside it; staged changes have no "Keep changes" (Git refuses to commit a cherry-pick over them). The stash is named "Before cherry-picking 2 commits from main" and is not applied afterwards. When Git refuses because files would be overwritten, it offers the stash with the files listed.
- **The run** is a write in the status row. Cancel is offered only while it waits for another write: once Git starts, a cherry-pick runs to completion like every local write. On success the status row says "Cherry-picked 2 commits to feature/x" ("· changes stashed" when it stashed) with the quiet button Show ("Select the 2 new commits in History"), which opens this branch's History with the new commits selected; staging without a commit has no Show.
- **Stopped.** An amber band under the status row, across the window: a warning icon, "Cherry-picking 2 of 2 stopped: 1 file has conflicts" (or "…: feature/x already has this change", "…: conflicts resolved", "… before “Subject”" when Git could not start a commit), then "✓ Log the sensor that timed out · applied as e41c07b2   ✗ Retry sensor reads after a timeout (7f3a9b21)   1 more after it" (more than two applied: "✓ 5 commits applied"), and, for an empty commit, "Nothing is left to commit: feature/x already has this change, so the copy would be empty. Skip it to go on." At the right: Continue (primary; disabled until no conflicts remain, with "Resolve and stage SensorClient.cs first" as its tooltip), Skip this commit (primary for an empty commit or one Git could not start), and Abort… (red text), which confirms first ("Abort the cherry-pick?", "This returns feature/x to where it was before the cherry-pick: …", Cancel is the default). The banner reads Git's own state files, so it also appears after a restart and for a cherry-pick started in a terminal; the status row then shows the path, not "Continue in Terminal". A stop on conflicts opens Changes.
- **Conflicts.** The conflicted file stays in Unstaged with its Conflict tag. Selecting it shows the conflict tools under the lists, full-width 28 px buttons: "Use feature/x's version", "Use 7f3a9b21's version" (outside a cherry-pick: "Use this checkout's version" and "Use the other side's version"), "Open in editor" and "Mark resolved and stage" (primary). Under them, during a cherry-pick: "Commit message: the original's, ending with “(cherry picked from commit 7f3a9b21…)”. Continue commits it." The composer is hidden while Git is stopped on a picked commit (not with "Stage N commits", and not when a sequence paused before a commit): a commit from it would replace the original message and drop that line, so Continue is the one way to commit.

### Dialogs

In-window, centered over a scrim. A dialog opens at once with what the app already has, and the data it needs loads behind it: validation and checks update when it arrives, and only a load longer than 150 ms shows a muted line in the footer. The title and subtitle stay fixed while the body scrolls, and a hairline appears under them once the body has scrolled. The footer holds Cancel and one primary action at the right. A destructive action is red and never the default. A dialog may offer a second way to go on between Cancel and the primary action; it is never the default.

- Stash changes: "3 changed files on main", an optional message ("Describe the work in progress") and Include untracked files, ticked. Primary: Stash.
- Clone repository: URL, destination folder, authentication, then **Speed up Git for this repository**, ticked unless the last answer was no, with the hint "Turns on Git's file monitor and untracked-files cache. Other Git tools use them too." (on Linux: "Turns on Git's untracked-files cache. Other Git tools use it too."). A hint under a checkbox starts where the box's text starts (28 px in).
- Repository settings: after Commit identity, the checkbox **Speed up Git** with the same hint as Clone's, which names what it turns on. It is disabled until the repository's local configuration has been read behind the dialog; the hint then says why the file monitor cannot run here (network drive, older Git), or why nothing can be changed (a bare repository). A change applies after Save as an operation in the status row.
- Add existing and Initialize have no dialog: a repository new to the list gets the speed-ups when the last answer was yes, and the status row says `Git speed-ups turned on for orchard` with Undo. Undo turns them off and counts as a no.
- Switching to a branch with uncommitted changes (untracked files count): "Switch to feature/x with uncommitted changes?" names the files and the current branch. Stash and switch (primary, the default) stashes everything as "Before switching to feature/x" and switches; Bring changes switches with them; Cancel. When Git refuses to bring them (files would be overwritten) its files are listed with the offer to stash and switch. A new branch keeps the changes without asking.

### Welcome

Shown when nothing is open: the app's icon, "Open a repository", one line on what happens next, and Add existing (primary), Clone and Initialize. When no Git was found, a quiet panel above them (the `detection` panel with the warning icon) says "Git is required", names the Git to install and its minimum version (Git for Windows 2.36 or later on Windows), and offers Get Git… (the git-scm.com download page for the OS) and Check again, which looks for Git again so a Git installed meanwhile is used without a restart. Actions that need Git say the same in their error.

## Flyout for repository, worktree and branch

Opens under the chip, left edges aligned, at least 320 px and at most 480 px wide, up to 420 px high. Focus starts in the filter field and the highlight on the current repository, worktree or branch, scrolled into view. Typing filters and moves the highlight to the first match, arrows move, Enter selects, Escape closes and returns focus to the chip.

- Repository rows: alias or folder name, then the path. Row actions: settings, remove from list. Footer: Add existing, Clone, Initialize.
- Worktree rows: folder name and branch or detached commit, then the path, with Main, Locked and Missing badges. Row actions: lock or unlock, move, delete. Footer: New worktree.
- Branch rows: name, upstream and ahead or behind counts, and the worktree that has it checked out. Row actions: merge into current, delete. Footer: New branch.

Destructive actions are never the default and always confirm with the exact target named.

## Reference renders

`design/lab` renders a static mock of the main window with the real theme files, in light and dark, for Changes, History, an open selector flyout, the busy and error status rows with the sync menu, the welcome state, a dialog and the expanded commit editor. `MainMock.axaml` is the reference for spacing and for which style class each element uses. Run `dotnet run --project design/lab -c Release -- design/lab/shots`.

