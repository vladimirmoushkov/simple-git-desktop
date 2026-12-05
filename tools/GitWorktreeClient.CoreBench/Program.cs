extern alias baseline;
using System.Globalization;
using System.Runtime.InteropServices;
using System.Text.Json.Nodes;
using GitWorktreeClient.CoreBench;

return await Cli.RunAsync(args);

namespace GitWorktreeClient.CoreBench
{
    internal static class Cli
    {
        private const string Usage = """
            gwc-corebench — in-process timing of GitWorktreeClient.Core operations (R32 baseline vs current)

              core --repo <name>=<path> [--repo ...] [--n 20] [--ops a,b,...] [--out <file.json>] [--md <file.md>]
                   [--git <git executable>] [--set <name>.<key>=<value>]...

            Operations: open, reopen, status, history, files, patch-small, patch-large, worktree-patch,
                        side, inventory, stamp.  Default: all.
            Every iteration runs all strategies of one operation back to back in rotated order; the first
            iteration is a warm-up reported as "First ms". p95 is nearest-rank. Read-only on every repository.
            """;

        public static async Task<int> RunAsync(string[] args)
        {
            if (args is ["synth", var directory, var count, ..])
            {
                Synth.Create(args.Length > 3 ? args[3] : GitWorktreeClient.Core.GitRepository.FindGit()!, directory,
                    int.Parse(count, CultureInfo.InvariantCulture));
                return 0;
            }
            if (args is ["patch-probe", var patchRepo, var patchCommits, ..])
                return PatchProbe.Run(GitWorktreeClient.Core.GitRepository.FindGit()!, patchRepo,
                    int.Parse(patchCommits, CultureInfo.InvariantCulture), args.Length > 3 ? long.Parse(args[3], CultureInfo.InvariantCulture) : 8 << 20);
            if (args is ["probe-patch", var patchPath, var patchCommit, var patchFile])
            {
                var probe = new GitWorktreeClient.Core.GitRepository(GitWorktreeClient.Core.GitRepository.FindGit()!);
                await probe.ConfirmLocationsAsync();
                var location = await probe.OpenAsync(patchPath);
                using var lg = new LibGit2Sharp.Repository(patchPath);
                var commit = (LibGit2Sharp.Commit)lg.Lookup(patchCommit);
                var request = new GitWorktreeClient.Core.DiffRequest(location.WorktreePath!, patchFile, null,
                    GitWorktreeClient.Core.DiffKind.Commit, commit.Sha, commit.Parents.First().Sha);
                for (var round = 0; round < 5; round++)
                {
                    var watch = System.Diagnostics.Stopwatch.StartNew();
                    using (var raw = lg.Diff.Compare<LibGit2Sharp.Patch>(commit.Parents.First().Tree, commit.Tree, [patchFile]))
                        _ = raw.Content.Length;
                    var libgit2 = watch.Elapsed.TotalMilliseconds;
                    var text = probe.TryReadSmallCommitPatch(location, request, CancellationToken.None);
                    var native = watch.Elapsed.TotalMilliseconds - libgit2;
                    var lines = 0;
                    await foreach (var _ in probe.ReadPreviewDiffLinesAsync(location, request))
                        lines++;
                    var whole = watch.Elapsed.TotalMilliseconds - libgit2 - native;
                    var cliLines = 0;
                    var cliWatch = System.Diagnostics.Stopwatch.StartNew();
                    await foreach (var _ in probe.ReadDiffLinesAsync(request))
                        cliLines++;
                    Console.WriteLine($"libgit2 patch {libgit2:F0} ms; native read {native:F0} ms ({text?.Length} chars); preview lines {whole:F0} ms ({lines}); git {cliWatch.Elapsed.TotalMilliseconds:F0} ms ({cliLines})");
                }
                return 0;
            }
            if (args is ["probe-status", var probePath])
            {
                var probe = new GitWorktreeClient.Core.GitRepository(GitWorktreeClient.Core.GitRepository.FindGit()!);
                var location = await probe.OpenAsync(probePath);
                for (var round = 0; round < 5; round++)
                {
                    var watch = System.Diagnostics.Stopwatch.StartNew();
                    var native = probe.TryReadWorkspaceStatus(location, CancellationToken.None);
                    Console.WriteLine($"native {(native == null ? "declined" : $"{native.Changes.Count} changes")} in {watch.Elapsed.TotalMilliseconds:F1} ms");
                }
                for (var round = 0; round < 3; round++)
                {
                    var watch = System.Diagnostics.Stopwatch.StartNew();
                    using var repo = new LibGit2Sharp.Repository(probePath);
                    var opened = watch.Elapsed.TotalMilliseconds;
                    var config = repo.Config.Get<bool>("core.ignorecase")?.Value;
                    var configured = watch.Elapsed.TotalMilliseconds;
                    var index = GitWorktreeClient.Core.GitIndexFile.Read(Path.Combine(location.GitDirectory, "index"));
                    var parsed = watch.Elapsed.TotalMilliseconds;
                    var status = repo.RetrieveStatus(new LibGit2Sharp.StatusOptions { IncludeUntracked = true, RecurseUntrackedDirs = true, DetectRenamesInIndex = true });
                    var statusMs = watch.Elapsed.TotalMilliseconds;
                    var status2 = repo.RetrieveStatus(new LibGit2Sharp.StatusOptions { IncludeUntracked = false, DetectRenamesInIndex = false });
                    var noUntracked = watch.Elapsed.TotalMilliseconds;
                    Console.WriteLine($"open {opened:F1} config {configured - opened:F1} index {parsed - configured:F1} ({index?.Count}) status {statusMs - parsed:F1} tracked-only {noUntracked - statusMs:F1}");
                }
                return 0;
            }
            if (args.Length == 0 || args[0] != "core")
            {
                Console.WriteLine(Usage);
                return args.Length == 0 ? 2 : 0;
            }

            var repositories = new List<(string Name, string Path)>();
            var n = 20;
            string? only = null, outJson = null, outMd = null, git = null;
            var settings = new Dictionary<string, string>(StringComparer.Ordinal);
            for (var index = 1; index < args.Length; index++)
            {
                string Next() => index + 1 < args.Length ? args[++index] : throw new ArgumentException($"{args[index]} needs a value");
                switch (args[index])
                {
                    case "--repo":
                        var value = Next();
                        var equals = value.IndexOf('=');
                        repositories.Add(equals > 0 ? (value[..equals], value[(equals + 1)..]) : (Path.GetFileName(value), value));
                        break;
                    case "--n": n = int.Parse(Next(), CultureInfo.InvariantCulture); break;
                    case "--ops": only = Next(); break;
                    case "--out": outJson = Next(); break;
                    case "--md": outMd = Next(); break;
                    case "--git": git = Next(); break;
                    case "--set":
                        var setting = Next();
                        var split = setting.IndexOf('=');
                        settings[setting[..split]] = setting[(split + 1)..];
                        break;
                    default: throw new ArgumentException($"Unknown option {args[index]}");
                }
            }

            git ??= GitWorktreeClient.Core.GitRepository.FindGit() ?? throw new InvalidOperationException("Git not found.");
            var selected = only?.Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries).ToHashSet();
            var machine = new JsonObject
            {
                ["os"] = RuntimeInformation.OSDescription,
                ["runtime"] = RuntimeInformation.FrameworkDescription,
                ["logicalProcessors"] = Environment.ProcessorCount,
                ["git"] = git,
                ["startedUtc"] = DateTime.UtcNow.ToString("O"),
                ["loadAtStart"] = Math.Round(Cpu.Snapshot(), 1),
                ["n"] = n
            };
            Console.WriteLine($"Machine load at start: {machine["loadAtStart"]} %");

            var operations = new List<Operation>();
            var contexts = new List<Operations>();
            foreach (var (name, path) in repositories)
            {
                Console.WriteLine($"Preparing {name} ({path})");
                var context = await Operations.CreateAsync(name, Path.GetFullPath(path), git, settings);
                contexts.Add(context);
                operations.AddRange(context.Build().Where(operation => selected == null || selected.Contains(operation.Name)));
            }

            Console.WriteLine($"Running {operations.Count} operations, {operations.Sum(o => o.Strategies.Count)} series, n = {n}");
            var series = await Harness.RunAsync(operations, n, Console.Out, CancellationToken.None);
            machine["loadAtEnd"] = Math.Round(Cpu.Snapshot(), 1);
            machine["endedUtc"] = DateTime.UtcNow.ToString("O");
            foreach (var context in contexts)
                context.Dispose();

            var markdown = $"Machine: {machine["os"]}, {machine["logicalProcessors"]} logical processors, load at start {machine["loadAtStart"]} %, at end {machine["loadAtEnd"]} %, n = {n} (+1 warm-up).\n\n" +
                           Harness.Markdown(series);
            Console.WriteLine(markdown);
            if (outMd != null)
                await File.WriteAllTextAsync(outMd, markdown);
            if (outJson != null)
                await File.WriteAllTextAsync(outJson, Harness.WriteJson(Harness.Json(series, machine)));
            return series.Any(item => item.Error != null) ? 1 : 0;
        }
    }
}
