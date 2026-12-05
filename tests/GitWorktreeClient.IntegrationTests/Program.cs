using System.Diagnostics;
using System.Runtime.CompilerServices;
using GitWorktreeClient.Core;

if (Environment.GetEnvironmentVariable("WORKTREE_SSH_FIXTURE_LOG") is { Length: > 0 } sshFixtureLog && args.Length > 0)
{
    await File.WriteAllLinesAsync(sshFixtureLog, args);
    return;
}

var executable = Environment.GetEnvironmentVariable("GWC_TEST_GIT") is { Length: > 0 } chosenGit ? chosenGit
    : GitRepository.FindGit() ?? throw new InvalidOperationException("Git is required.");
var temporaryRoot = Path.GetFullPath(Path.GetTempPath());
var workspace = Path.GetFullPath(Path.Combine(temporaryRoot, $"GitWorktreeClientTest-{Guid.NewGuid():N}"));
if (!string.Equals(Path.GetDirectoryName(workspace)?.TrimEnd(Path.DirectorySeparatorChar),
        temporaryRoot.TrimEnd(Path.DirectorySeparatorChar), StringComparison.OrdinalIgnoreCase))
    throw new InvalidOperationException("The test directory is outside the temporary workspace.");

Directory.CreateDirectory(workspace);
var configPath = Path.Combine(workspace, "isolated-git-config");
await File.WriteAllTextAsync(configPath, "");
var environment = new Dictionary<string, string>
{
    ["GIT_CONFIG_NOSYSTEM"] = "1",
    ["GIT_CONFIG_GLOBAL"] = configPath
};
var git = new GitRepository(executable, environment);
var passed = false;

try
{
    Check(GitRepository.IsSmallRemoteRewrite(5, 5) && !GitRepository.IsSmallRemoteRewrite(1, 6) &&
        !GitRepository.IsSmallRemoteRewrite(6, 1), "Remote rewrite limits large divergence on either side");
    await git.ValidateExecutableAsync(CancellationToken.None);
    var invalidExecutable = Path.Combine(workspace, OperatingSystem.IsWindows() ? "invalid-git.exe" : "invalid-git");
    await File.WriteAllTextAsync(invalidExecutable, "fixture file, not an executable");
    await ExpectedGitFailure(() => new GitRepository(invalidExecutable).ValidateExecutableAsync(CancellationToken.None),
        "Git executable validation rejects an existing invalid executable");

    var releaseTail = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
    var visibleRows = new TaskCompletionSource<int>(TaskCreationOptions.RunContinuationsAsynchronously);
    await using (var pendingPage = new PagedStream<int>(token => DelayedPage(releaseTail.Task, token), pageSize: 200))
    {
        var read = pendingPage.ReadPageAsync(0, rows => visibleRows.TrySetResult(rows.Count));
        var first = await Task.WhenAny(visibleRows.Task, Task.Delay(TimeSpan.FromSeconds(2)));
        var deliveredEarly = first == visibleRows.Task && visibleRows.Task.Result == 1 && !read.IsCompleted;
        releaseTail.TrySetResult();
        var page = await read;
        Check(deliveredEarly && page.Items.SequenceEqual([1, 2]), "Page readers publish the first result before the producer finishes");
    }

    var project = Path.Combine(workspace, "main checkout");
    var main = await git.InitializeAsync(project);
    await Execute(main, "config", "--global", "user.email", "global@example.invalid");
    await ConfigureIdentity(main);
    var mainAuthor = await git.GetConfiguredAuthorAsync(main);
    Check(mainAuthor.Identity.IsComplete && mainAuthor.Identity.Email == "integration@example.invalid" &&
        mainAuthor.EmailScope == "local", "A repository's Git author email takes priority over the global email");
    var file = "nested folder/zażółć test.cs";
    Directory.CreateDirectory(Path.Combine(project, "nested folder"));
    await File.WriteAllTextAsync(Path.Combine(project, file), """
        // Worktree integration fixture.
        public class Example {}
        """);

    var change = await StatusFile(main, file);
    Check(change.IsUntracked && change.Path == file, "Untracked nested Unicode file was reported individually");
    await using (var diff = git.OpenDiff(new DiffRequest(project, file, null, DiffKind.Untracked)))
    {
        var preview = await diff.ReadPageAsync(0);
        Check(preview.Items.Any(line => line.Kind == PatchLineKind.Added && line.NewLine == 2),
            "Untracked file diff includes valid source line numbers");
    }
    var secondFile = "nested folder/file with spaces.txt";
    await File.WriteAllTextAsync(Path.Combine(project, secondFile), "selection");
    await git.StageAsync(main, [change, await StatusFile(main, secondFile)]);
    var stagedSelection = (await git.GetStatusAsync(main)).Changes;
    Check(stagedSelection.Count == 2 && stagedSelection.All(entry => entry.IsStaged), "Both selected paths are staged in one action");
    await git.UnstageAsync(main, stagedSelection);
    Check((await git.GetStatusAsync(main)).Changes.All(entry => entry.IsUntracked) && File.Exists(Path.Combine(project, file)),
        "Unstaging both selections in an unborn repository preserves working files");
    File.Delete(Path.Combine(project, secondFile));
    const string rootMessage = "Initial commit\n\nRoot message body";
    await AddAndCommit(main, file, rootMessage);
    var initial = (await git.GetStatusAsync(main)).Head!;
    await Execute(main, "branch", "delete-merged-fixture");
    await git.DeleteBranchAsync(main, "delete-merged-fixture");
    Check(!(await git.ListBranchesAsync(main)).Any(branch => branch.Name == "delete-merged-fixture"),
        "Deleting a merged branch leaves the active checkout in place");
    await ExpectedGitFailure(() => git.DeleteBranchAsync(main, "main"), "A checked-out branch is protected from deletion");
    Check((await git.ReadMessagesAsync(main, [initial], CancellationToken.None)).Single() == rootMessage,
        "Reading a commit message includes its body");
    var undoneRoot = await git.UndoCommitWithPlacementAsync(main, "main", initial);
    Check(undoneRoot.Message == rootMessage && !undoneRoot.Staged && await git.ResolveTipAsync(main) == null &&
        (await StatusFile(main, file)).IsUntracked, "Undo of the first commit returns its files to Unstaged");
    await git.StageAsync(main, await StatusFile(main, file));
    await git.CommitAsync(main, undoneRoot.Message);
    initial = (await git.GetStatusAsync(main)).Head!;

    var originalContent = await File.ReadAllTextAsync(Path.Combine(project, file));
    await File.WriteAllTextAsync(Path.Combine(project, file), originalContent + "\n// undo fixture");
    await AddAndCommit(main, file, "Undo placement fixture");
    var undoTip = (await git.ResolveTipAsync(main))!;
    var undoneClean = await git.UndoCommitWithPlacementAsync(main, "main", undoTip);
    var undoneChange = await StatusFile(main, file);
    Check(!undoneClean.Staged && undoneChange.IsUnstaged && !undoneChange.IsStaged &&
        await git.ResolveTipAsync(main) == initial, "Undo with a clean index leaves a tracked file unstaged");
    await File.WriteAllTextAsync(Path.Combine(project, file), originalContent);

    var sshProbe = Path.Combine(AppContext.BaseDirectory, OperatingSystem.IsWindows() ? "GitWorktreeClient.IntegrationTests.exe" : "GitWorktreeClient.IntegrationTests");
    var sshLog = Path.Combine(workspace, "ssh arguments.txt");
    var keyFile = Path.Combine(workspace, "fixture's key path");
    await File.WriteAllTextAsync(keyFile, "The fixture SSH executable records arguments only.");
    var testEnvironment = new Dictionary<string, string>(environment) { ["WORKTREE_SSH_FIXTURE_LOG"] = sshLog };
    var authenticated = new GitRepository(executable, testEnvironment);
    const string fixtureSshUrl = "git@auth-fixture.invalid:repository";
    await Execute(main, "remote", "add", "auth-fixture", fixtureSshUrl);
    var keyProfile = new GitAuthentication(GitAuthenticationKind.OpenSshKey, sshProbe, keyFile);
    keyProfile.Validate(fixtureSshUrl);
    new GitAuthentication(GitAuthenticationKind.HttpsGcm).Validate("https://auth-fixture.invalid/repository");
    await ExpectedGitFailure(() => authenticated.CheckRemoteAsync(main, "auth-fixture", CancellationToken.None, keyProfile),
        "SSH remote checks go through the selected client fixture");
    var sshArgs = await File.ReadAllLinesAsync(sshLog);
    var argument = Array.IndexOf(sshArgs, "-i") + 1;
    Check(sshArgs.Contains("IdentitiesOnly=yes") && argument > 0 && argument < sshArgs.Length &&
        SamePath(Path.GetFullPath(sshArgs[argument]), keyFile), "OpenSSH receives the exact private key path as one argument");

    await Execute(main, "config", "branch.main.remote", "auth-fixture");
    await Execute(main, "config", "branch.main.merge", "refs/heads/main");
    var pageant = new GitAuthentication(GitAuthenticationKind.Pageant, sshProbe);
    await ExpectedGitFailure(() => authenticated.FetchAsync(main, CancellationToken.None,
        new Dictionary<string, GitAuthentication> { ["auth-fixture"] = pageant }),
        "Fetch applies the profile for its Git-selected remote");
    var plinkArgs = await File.ReadAllLinesAsync(sshLog);
    Check(plinkArgs.Contains("-agent") && plinkArgs.Contains("-batch"), "Pageant routing uses Plink's noninteractive agent mode");
    var sshAgent = new GitAuthentication(GitAuthenticationKind.OpenSshAgent, sshProbe);
    await ExpectedGitFailure(() => authenticated.PullAsync(main,
        new Dictionary<string, GitAuthentication> { ["auth-fixture"] = sshAgent }), "Pull applies the configured SSH agent route");
    var agentArgs = await File.ReadAllLinesAsync(sshLog);
    Check(!agentArgs.Contains("-i") && !agentArgs.Contains("-batch"), "OpenSSH agent routing preserves client identity configuration");
    await Execute(main, "config", "--unset", "branch.main.remote");
    await Execute(main, "config", "--unset", "branch.main.merge");
    await Execute(main, "remote", "remove", "auth-fixture");

    var beforeSpacing = await File.ReadAllTextAsync(Path.Combine(project, file));
    await File.WriteAllTextAsync(Path.Combine(project, file), beforeSpacing.Replace("class Example {}", "class  Example { }"));
    await using (var ordinary = git.OpenDiff(new DiffRequest(project, file, null, DiffKind.Worktree)))
    await using (var ignored = git.OpenDiff(new DiffRequest(project, file, null, DiffKind.Worktree, IgnoreWhitespace: true)))
        Check((await ordinary.ReadPageAsync(0)).Items.Any(line => line.Kind == PatchLineKind.Added) &&
              (await ignored.ReadPageAsync(0)).Items.Count == 0, "Whitespace filtering suppresses a whitespace-only diff");
    await File.WriteAllTextAsync(Path.Combine(project, file), beforeSpacing);
    await using (var history = git.OpenHistory(main, initial, search: initial[..8]))
        Check((await history.ReadPageAsync(0)).Items.Single().Id == initial, "History locates a commit by abbreviated object ID");
    await using (var history = git.OpenHistory(main, initial, search: "COMMIT intial"))
        Check((await history.ReadPageAsync(0)).Items.Single().Id == initial, "Message search accepts word order and a one-edit typo");
    await using (var history = git.OpenHistory(main, initial, pageSize: 1))
    {
        var page = await history.ReadPageAsync(0);
        var root = page.Items.Single();
        Check(root.Parents.Count == 0 && root.Id == initial && !page.HasNext, "Root commit history and parents");
        var entries = await git.ListCommitFilesAsync(main, root, parent: null);
        Check(entries.Single().Path == file && entries[0].Code == 'A', "Root commit changed file metadata");
        await using var patch = git.OpenDiff(new DiffRequest(project, file, null, DiffKind.Commit, root.Id));
        Check((await patch.ReadPageAsync(0)).Items.Any(line => line.Kind == PatchLineKind.Added), "Root commit patch");
    }

    var linkedPath = Path.Combine(workspace, "feature checkout");
    await git.AddWorktreeAsync(main, linkedPath, "feature", "main");
    var linked = await git.OpenAsync(linkedPath);
    var all = await git.ListWorktreesAsync(linked);
    Check(all.Count == 2 && all[0].IsMain && all[1].Branch == "feature" &&
          SamePath(main.CommonDirectory, linked.CommonDirectory) && !SamePath(main.GitDirectory, linked.GitDirectory),
        "Linked checkout discovery uses the same common repository and a different Git directory");
    await Execute(main, "config", "--local", "extensions.worktreeConfig", "true");
    await Execute(linked, "config", "--worktree", "user.email", "linked@example.invalid");
    var linkedAuthor = await git.GetConfiguredAuthorAsync(linked);
    Check(linkedAuthor.EmailScope == "worktree" && linkedAuthor.Identity.Email == "linked@example.invalid" &&
        (await git.GetConfiguredAuthorAsync(main)).Identity.Email == mainAuthor.Identity.Email,
        "A worktree Git email takes priority and stays scoped to that checkout");

    var old = await git.ListBranchesAsync(linked);
    Check(old.Single(branch => branch.Name == "main").WorktreePath is { } primary && SamePath(primary, project),
        "Branch occupancy reports the correct checkout");
    await ExpectedGitFailure(() => git.SwitchAsync(linked, "main"), "Git prevents duplicate branch checkout");

    var mainChange = Path.Combine(project, "main-only.txt");
    var linkedChange = Path.Combine(linkedPath, "linked-only.txt");
    await File.WriteAllTextAsync(mainChange, "main change\n");
    await File.WriteAllTextAsync(linkedChange, "linked change\n");
    await git.StageAsync(main, await StatusFile(main, "main-only.txt"));
    Check((await StatusFile(linked, "linked-only.txt")).IsUntracked, "Staging in the main checkout leaves linked index alone");
    await git.StageAsync(linked, await StatusFile(linked, "linked-only.txt"));
    await git.UnstageAsync(main, await StatusFile(main, "main-only.txt"));
    Check((await StatusFile(linked, "linked-only.txt")).IsStaged &&
          (await StatusFile(main, "main-only.txt")).IsUntracked, "Unstaging in main leaves changes staged in linked checkout");

    await git.CommitAsync(linked, "Linked checkout commit");
    await AddAndCommit(main, "main-only.txt", "Main checkout commit");
    await git.MergeBranchAsync(main, "main", (await git.ResolveTipAsync(main))!, "feature");
    var mergeTip = (await git.GetStatusAsync(main)).Head!;
    await using (var history = git.OpenHistory(main, mergeTip, pageSize: 2))
    {
        var firstPage = await history.ReadPageAsync(0);
        var nextPage = await history.ReadPageAsync(1);
        Check(firstPage.HasNext && !nextPage.HasNext && firstPage.Items.Count == 2 && nextPage.Items.Count == 2 &&
              firstPage.Items[0].Parents.Count == 2 && await git.CountCommitsAsync(main, mergeTip) == 4,
            "History streams two stable pages and counts all reachable commits");
        var merge = firstPage.Items[0];
        var firstParent = await git.ListCommitFilesAsync(main, merge, merge.Parents[0]);
        var secondParent = await git.ListCommitFilesAsync(main, merge, merge.Parents[1]);
        Check(firstParent.Single().Path == "linked-only.txt" && secondParent.Single().Path == "main-only.txt",
            "A merge commit compares against either selected parent");
    }

    var tree = (await git.ListWorktreesAsync(main)).Single(item => item.Branch == "feature");
    await git.LockWorktreeAsync(main, tree, "A test lock");
    var locked = (await git.ListWorktreesAsync(main)).Single(item => item.Branch == "feature");
    Check(locked.IsLocked && locked.LockReason == "A test lock", "Lock information is read back from Git");
    await ExpectedGitFailure(() => git.RemoveWorktreeAsync(main, locked), "Locked checkout is protected from removal");
    await git.UnlockWorktreeAsync(main, locked);

    var movedPath = Path.Combine(workspace, "feature moved");
    await git.MoveWorktreeAsync(linked, locked with { IsLocked = false }, movedPath);
    var moved = await git.OpenAsync(movedPath);
    Check(SamePath(moved.CommonDirectory, main.CommonDirectory) && !Directory.Exists(linkedPath),
        "Moving the active worktree succeeds and retains common repository");
    var movedTree = (await git.ListWorktreesAsync(main)).Single(item => item.Branch == "feature");
    await File.WriteAllTextAsync(Path.Combine(movedPath, "dirty.txt"), "preserve this work");
    await ExpectedGitFailure(() => git.RemoveWorktreeAsync(main, movedTree), "Dirty checkout is protected from removal");
    File.Delete(Path.Combine(movedPath, "dirty.txt"));
    await git.RemoveWorktreeAsync(moved, movedTree);
    Check((await git.ListWorktreesAsync(main)).Count == 1, "Removing a clean active linked worktree uses another checkout");

    var renamed = "nested folder/new name.cs";
    await Execute(main, "mv", "--", file, renamed);
    await File.WriteAllBytesAsync(Path.Combine(project, "binary.dat"), [0, 10, 0, 255, 0]);
    await AddAndCommit(main, "binary.dat", "Rename and binary diff");
    var renameTip = (await git.GetStatusAsync(main)).Head!;
    await using (var history = git.OpenHistory(main, renameTip, pageSize: 1))
    {
        var commit = (await history.ReadPageAsync(0)).Items.Single();
        var files = await git.ListCommitFilesAsync(main, commit, commit.Parents[0]);
        Check(files.Any(item => item.Path == renamed && item.OldPath == file && item.Code == 'R'),
            "Rename metadata preserves both literal paths");
        await using var patch = git.OpenDiff(new DiffRequest(project, "binary.dat", null, DiffKind.Commit, commit.Id, commit.Parents[0]));
        Check((await patch.ReadPageAsync(0)).Items.Any(line => line.Text.Contains("Binary files", StringComparison.Ordinal)),
            "Binary diffs show metadata without decoding a binary payload");
    }

    var bigFile = "large.cs";
    await File.WriteAllTextAsync(Path.Combine(project, bigFile),
        string.Join('\n', Enumerable.Range(1, 2000).Select(index => $"int previous{index} = {index};")) + "\n");
    await AddAndCommit(main, bigFile, "Baseline long diff");
    await File.WriteAllTextAsync(Path.Combine(project, bigFile),
        string.Join('\n', Enumerable.Range(1, 2000).Select(index => $"string updated{index} = \"{index}\";")) + "\n");
    var bigRequest = new DiffRequest(project, bigFile, null, DiffKind.Worktree);
    await using (var patch = git.OpenDiff(bigRequest, pageSize: 75))
    {
        var page0 = await patch.ReadPageAsync(0);
        var page1 = await patch.ReadPageAsync(1);
        Check(page0.HasNext && page1.HasNext && page0.Items[10].Text != page1.Items[10].Text &&
              (await patch.ReadPageAsync(0)).Items[10] == page0.Items[10],
            "Long patch pages stream forward and redisplay a cached page");
        Check((await git.ReadDiffSideAsync(bigRequest, old: true))?.Contains("previous2000") == true &&
              (await git.ReadDiffSideAsync(bigRequest, old: false))?.Contains("updated2000") == true,
            "Highlighting reads independent old and new source snapshots");
        using var buffer = new MemoryStream();
        await git.ExportDiffAsync(bigRequest, buffer);
        Check(buffer.Length > 90_000, "External patch export includes the entire diff");
    }
    await AddAndCommit(main, bigFile, "Updated long file");

    await Execute(main, "remote", "add", "web-preview", "git@github.com:example/worktree-client.git");
    Check((await git.GetRemotePageAsync(main, branch: null))?.AbsoluteUri ==
          "https://github.com/example/worktree-client", "Repository shortcut maps an SSH remote to its web page");
    await Execute(main, "remote", "remove", "web-preview");
    await git.SaveRemoteAsync(main, new GitRemote("remote-settings", "https://github.com/example/worktree-client.git", "example+review@domain.invalid"), add: true);
    var remote = await git.GetRemoteAsync(main, "remote-settings", CancellationToken.None);
    Check(remote.Url == "https://github.com/example/worktree-client.git" && remote.Account == "example+review@domain.invalid",
        "Remote account and URL are read separately without rewriting the account name");
    await git.SaveRemoteAsync(main, remote with { Url = "https://github.com/example/worktree-review.git", Account = "" }, add: false);
    var edited = await git.GetRemoteAsync(main, "remote-settings", CancellationToken.None);
    Check(edited.Url.EndsWith("/worktree-review.git", StringComparison.Ordinal) && edited.Account.Length == 0,
        "Remote edit persists the URL and restores default account selection");
    await Execute(main, "remote", "remove", "remote-settings");

    var barePath = Path.Combine(workspace, "bare origin.git");
    await Execute(main, "init", "--bare", "--initial-branch=main", "--", barePath);
    await Execute(main, "remote", "add", "origin", barePath);
    await git.PushAsync(main, "main", "origin");
    Check((await git.GetStatusAsync(main)).Upstream == "origin/main", "First push establishes the upstream");

    var replica = await git.CloneAsync(barePath, Path.Combine(workspace, "replica"));
    await ConfigureIdentity(replica);
    await File.WriteAllTextAsync(Path.Combine(replica.WorktreePath!, "remote-update.txt"), "new remote commit");
    await AddAndCommit(replica, "remote-update.txt", "Remote update");
    await git.PushAsync(replica, "main", null);
    var uploadPack = Path.Combine(workspace, "slow-upload-pack.sh");
    var fetchStarted = Path.Combine(workspace, "fetch-started");
    // The short-lived shell leaves another process holding Git's diagnostic pipe.
    await File.WriteAllTextAsync(uploadPack,
        $"#!/bin/sh\nsh -c 'sleep 20 >&2 </dev/null &'\nprintf started > {ShellPath(fetchStarted)}\nsleep 20\nexec git-upload-pack \"$@\"\n");
    await Execute(main, "config", "remote.origin.uploadpack", $"sh {ShellPath(uploadPack)}");
    using (var cancelFetch = new CancellationTokenSource())
    {
        var fetch = git.FetchAsync(main, cancelFetch.Token);
        var waiting = Stopwatch.StartNew();
        while (!File.Exists(fetchStarted) && !fetch.IsCompleted && waiting.Elapsed < TimeSpan.FromSeconds(45))
            await Task.Delay(25);
        var enteredTransport = File.Exists(fetchStarted) && !fetch.IsCompleted;
        waiting.Restart();
        await cancelFetch.CancelAsync();
        var cancelled = false;
        try { await fetch; }
        catch (OperationCanceledException) { cancelled = true; }
        var cancellationTime = waiting.Elapsed;
        var behind = (await git.GetStatusAsync(main)).Behind;
        Check(enteredTransport && cancelled && cancellationTime < TimeSpan.FromSeconds(8) && behind == 0,
            $"Cancelling Fetch releases Git with its tracked ref unchanged ({cancellationTime.TotalMilliseconds:F0} ms, " +
            $"started {enteredTransport}, cancelled {cancelled}, behind {behind})");
    }
    await Execute(main, "config", "--unset", "remote.origin.uploadpack");
    await git.FetchAsync(main);
    Check((await git.GetStatusAsync(main)).Behind == 1, "Fetch updates the upstream behind count");
    await git.PullAsync(main);
    Check(File.Exists(Path.Combine(project, "remote-update.txt")), "Fast-forward pull updates the working tree");

    await File.WriteAllTextAsync(Path.Combine(project, "local-divergence.txt"), "local-only");
    await AddAndCommit(main, "local-divergence.txt", "Local divergence");
    var divergentTip = await git.ResolveTipAsync(main);
    await File.WriteAllTextAsync(Path.Combine(replica.WorktreePath!, "remote-divergence.txt"), "remote-only");
    await AddAndCommit(replica, "remote-divergence.txt", "Remote divergence");
    await git.PushAsync(replica, "main", null);
    await ExpectedGitFailure(() => git.PullAsync(main), "Fast-forward pull refuses diverged branches");
    Check(await git.ResolveTipAsync(main) == divergentTip, "Rejected pull retains the local HEAD");

    var bare = await git.OpenAsync(barePath);
    var bareCheckoutPath = Path.Combine(workspace, "bare repo checkout");
    await git.AddWorktreeAsync(bare, bareCheckoutPath, "review", "main");
    Check(bare.IsBare && (await git.ListWorktreesAsync(bare)).Count == 2 &&
          SamePath((await git.OpenAsync(bareCheckoutPath)).CommonDirectory, bare.CommonDirectory),
        "Bare repository discovers and creates normal linked checkouts");

    var staleLease = await git.PrepareRemoteRewriteAsync(main, "main", divergentTip!);
    await File.WriteAllTextAsync(Path.Combine(replica.WorktreePath!, "lease-advance.txt"), "remote advanced");
    await AddAndCommit(replica, "lease-advance.txt", "Advance remote during review");
    await git.PushAsync(replica, "main", null);
    var advancedRemote = await git.ResolveTipAsync(bare);
    await ExpectedGitFailure(() => git.RewriteRemoteAsync(main, staleLease), "A stale lease refuses to overwrite an advanced remote");
    Check(await git.ResolveTipAsync(bare) == advancedRemote, "The rejected rewrite preserves the newly pushed remote tip");
    await git.FetchAsync(main);
    var freshLease = await git.PrepareRemoteRewriteAsync(main, "main", divergentTip!);
    var configuredRemote = await git.GetRemoteAsync(main, "origin", CancellationToken.None);
    await git.SaveRemoteAsync(main, configuredRemote with { Url = Path.Combine(workspace, "different remote.git") }, add: false);
    await ExpectedGitFailure(() => git.RewriteRemoteAsync(main, freshLease), "Changing the push URL invalidates a prepared rewrite");
    await git.SaveRemoteAsync(main, configuredRemote, add: false);
    await git.RewriteRemoteAsync(main, freshLease);
    Check(await git.ResolveTipAsync(bare) == divergentTip, "An explicitly leased rewrite updates the sandbox remote");

    var editingPath = Path.Combine(workspace, "rewrite checkout");
    await git.AddWorktreeAsync(main, editingPath, "git-history-edit", "main");
    var editing = await git.OpenAsync(editingPath);
    var baseTip = (await git.ResolveTipAsync(editing))!;
    await File.WriteAllTextAsync(Path.Combine(editingPath, "one.txt"), "one");
    await AddAndCommit(editing, "one.txt", "First to combine");
    var oneTip = (await git.ResolveTipAsync(editing))!;
    await File.WriteAllTextAsync(Path.Combine(editingPath, "two.txt"), "two");
    await AddAndCommit(editing, "two.txt", "Second to combine");
    var twoTip = (await git.ResolveTipAsync(editing))!;
    await File.WriteAllTextAsync(Path.Combine(editingPath, "three.txt"), "three");
    await AddAndCommit(editing, "three.txt", "Third to combine");
    var threeTip = (await git.ResolveTipAsync(editing))!;
    await File.WriteAllTextAsync(Path.Combine(editingPath, "later.txt"), "keep this later commit");
    await AddAndCommit(editing, "later.txt", "Later commit");
    var laterTip = (await git.ResolveTipAsync(editing))!;
    await ExpectedGitFailure(() => git.SquashCommitsAsync(editing, "git-history-edit", laterTip, [baseTip, twoTip], "Invalid"),
        "Squash rejects a selection that skips a commit");
    Check(await git.ResolveTipAsync(editing) == laterTip, "Rejected squash leaves the branch untouched");
    var messages = await git.ReadMessagesAsync(editing, [threeTip, twoTip, oneTip], CancellationToken.None);
    Check(messages.SequenceEqual(["Third to combine", "Second to combine", "First to combine"]),
        "The squash composer can load every selected commit message in order");
    await File.WriteAllTextAsync(Path.Combine(editingPath, "preserve.txt"), "already staged");
    await git.StageAsync(editing, await StatusFile(editing, "preserve.txt"));
    await git.SquashCommitsAsync(editing, "git-history-edit", laterTip, [oneTip, threeTip, twoTip], "Combine three",
        new GitIdentity("Selected Author", "review-author@example.invalid"));
    var rewritten = (await git.ResolveTipAsync(editing))!;
    string combined;
    await using (var history = git.OpenHistory(editing, rewritten, pageSize: 2))
    {
        var rows = (await history.ReadPageAsync(0)).Items;
        combined = rows[1].Id;
        Check(rewritten != laterTip && rows[0].Subject == "Later commit" && rows[0].Parents.Single() == combined &&
              rows[1].Subject == "Combine three" && rows[1].Parents.Single() == baseTip && rows[1].Author == "Selected Author" &&
              (await git.GetStatusAsync(editing)).Changes.Single().Path == "preserve.txt",
            "Squashing three older commits preserves the later commit, staged draft, and selected author");
    }
    Check(await git.UndoCommitAsync(editing, "git-history-edit", rewritten) == "Later commit" &&
          (await StatusFile(editing, "later.txt")).IsStaged, "Undo restores the message and staged change for the latest commit");
    Check(await git.UndoCommitAsync(editing, "git-history-edit", combined) == "Combine three", "Undo returns the combined message to the composer");
    var undo = await git.GetStatusAsync(editing);
    Check(undo.Head == baseTip && undo.Changes.Count == 5 && undo.Changes.All(change => change.IsStaged) &&
          File.Exists(Path.Combine(editingPath, "two.txt")), "Undo keeps the files and index while moving the branch back");

    try
    {
        Console.WriteLine("Git Credential Manager executable is reachable on this installation: " + await git.CredentialManagerVersionAsync());
    }
    catch (GitException) when (!OperatingSystem.IsWindows())
    {
        Console.WriteLine("Git Credential Manager is not installed here (optional outside Git for Windows).");
    }
    passed = true;
}
finally
{
    if (passed)
    {
        var files = new EnumerationOptions
        {
            RecurseSubdirectories = true,
            AttributesToSkip = FileAttributes.ReparsePoint
        };
        foreach (var path in Directory.EnumerateFiles(workspace, "*", files))
        {
            var attributes = File.GetAttributes(path);
            if (attributes.HasFlag(FileAttributes.ReadOnly))
                File.SetAttributes(path, attributes & ~FileAttributes.ReadOnly);
        }
        Directory.Delete(workspace, recursive: true);
    }
    else
        Console.Error.WriteLine($"Failed test fixture kept at {workspace}");
}
Console.WriteLine("All real-Git integration checks passed.");

static bool SamePath(string a, string b) =>
    a.TrimEnd('\\', '/').Equals(b.TrimEnd('\\', '/'), StringComparison.OrdinalIgnoreCase);

static void Check(bool success, string label)
{
    if (!success)
        throw new InvalidOperationException(label);
    Console.WriteLine($"PASS  {label}");
}

static string ShellPath(string path) => "'" + path.Replace('\\', '/').Replace("'", "'\"'\"'") + "'";

static async IAsyncEnumerable<int> DelayedPage(Task release, [EnumeratorCancellation] CancellationToken token)
{
    yield return 1;
    await release.WaitAsync(token);
    yield return 2;
}

async Task<Change> StatusFile(RepositoryLocation target, string path) =>
    (await git.GetStatusAsync(target)).Changes.Single(change => change.Path == path);

async Task AddAndCommit(RepositoryLocation target, string name, string message)
{
    await git.StageAsync(target, await StatusFile(target, name));
    await git.CommitAsync(target, message);
}

async Task ConfigureIdentity(RepositoryLocation target)
{
    await Execute(target, "config", "--local", "user.name", "Integration Fixture");
    await Execute(target, "config", "--local", "user.email", "integration@example.invalid");
    await Execute(target, "config", "--local", "core.autocrlf", "false");
}

static async Task ExpectedGitFailure(Func<Task> action, string label)
{
    try { await action(); }
    catch (GitException)
    {
        Check(true, label);
        return;
    }
    throw new InvalidOperationException(label);
}

async Task Execute(RepositoryLocation target, params string[] arguments)
{
    var info = new ProcessStartInfo
    {
        FileName = executable, WorkingDirectory = target.CommandDirectory, UseShellExecute = false,
        CreateNoWindow = true, RedirectStandardOutput = true, RedirectStandardError = true
    };
    foreach (var item in environment)
        info.Environment[item.Key] = item.Value;
    foreach (var argument in arguments)
        info.ArgumentList.Add(argument);
    using var process = Process.Start(info) ?? throw new InvalidOperationException("Failed to start Git.");
    var output = process.StandardOutput.ReadToEndAsync();
    var error = process.StandardError.ReadToEndAsync();
    await process.WaitForExitAsync();
    if (process.ExitCode != 0)
        throw new InvalidOperationException($"Git {arguments[0]} failed: {await error}{await output}");
}
