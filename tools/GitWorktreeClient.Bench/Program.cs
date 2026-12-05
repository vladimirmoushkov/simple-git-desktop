using GitWorktreeClient.Bench;
using GitWorktreeClient.Bench.Fixtures;
using GitWorktreeClient.Bench.Runner;

return Cli.Run(args);

namespace GitWorktreeClient.Bench
{
    internal static class Cli
    {
        private const string Usage = """
            gwc-bench — Git Worktree Client performance harness

              fixture --tier <medium|large> --out <dir> [--force] [--no-worktrees] [--git <git.exe>]
              fixture --tier <medium|large> --hash-only          (stream SHA-256 only; no Git needed)
              fixture --disposable --out <dir>
              run --target <exe> --scenario <name> --repo <path> --runs <n> --out <dir>
                  [--hook <probe.dll>] [--set key=value]... [--recent <checkout>]...
                  [--fresh-disposable <dir>] [--timeout <seconds>] [--label <text>] [--no-private-desktop]
                  [--target-b <exe> [--hook-b <dll|none>] [--label-b <text>] [--abba]]   (interleaved A, B, A, B ...)
                  [--hook none] [--env KEY=VALUE]... [--max-load <percent> --max-wait <seconds>] [--cooldown <seconds>]
              analyze <run-dir>                                  (recompute results.json/.md from the traces)
              report <results.json>                              (rewrite results.md)
              compare <resultsA.json> <resultsB.json> [--out <file.md>]
              summary <dir> [--include <regex>] [--out <file.md>]   (targets, stalls and memory over all results.json)

            Scenarios: cold-launch, history, tabs, refresh, select-file, select-commit, search, large-diff,
                       worktree-switch, repo-switch, writes. See tools/README.md.
            """;

        public static int Run(string[] args)
        {
            if (args.Length == 0 || args[0] is "-h" or "--help" or "help")
            {
                Console.WriteLine(Usage);
                return args.Length == 0 ? 2 : 0;
            }
            try
            {
                var options = Options.Parse(args.Skip(1));
                if (options.Get("git") is { } git)
                    GitCli.Executable = git;
                return args[0] switch
                {
                    "fixture" => Fixture(options),
                    "run" => RunCommand.Execute(options),
                    "report" => Report.Rewrite(options.Positional(0)),
                    "summary" => Summary.Execute(options.Positional(0), options.Get("include"), options.Get("out")),
                    "analyze" => RunCommand.Reanalyze(options.Positional(0)),
                    "compare" => Compare.Execute(options.Positional(0), options.Positional(1), options.Get("out")),
                    _ => throw new ArgumentException($"Unknown command '{args[0]}'.\n{Usage}")
                };
            }
            catch (Exception ex) when (ex is ArgumentException or InvalidOperationException or IOException)
            {
                Console.Error.WriteLine("error: " + ex.Message);
                return 1;
            }
        }

        private static int Fixture(Options options)
        {
            if (options.Has("disposable"))
            {
                DisposableFixture.Create(options.Require("out"));
                return 0;
            }
            var tier = options.Require("tier");
            if (options.Has("hash-only"))
                return ScaleFixture.Run(tier, "", hashOnly: true, force: false, skipWorktrees: false);
            return ScaleFixture.Run(tier, options.Require("out"), hashOnly: false, force: options.Has("force"),
                skipWorktrees: options.Has("no-worktrees"));
        }
    }

    internal sealed class Options
    {
        private readonly List<string> _positional = [];
        private readonly Dictionary<string, List<string>> _values = new(StringComparer.Ordinal);

        public static Options Parse(IEnumerable<string> args)
        {
            var result = new Options();
            var list = args.ToList();
            for (var i = 0; i < list.Count; i++)
            {
                var arg = list[i];
                if (!arg.StartsWith("--", StringComparison.Ordinal))
                {
                    result._positional.Add(arg);
                    continue;
                }
                var name = arg[2..];
                string value = "true";
                var equals = name.IndexOf('=');
                if (equals > 0)
                {
                    value = name[(equals + 1)..];
                    name = name[..equals];
                }
                else if (i + 1 < list.Count && !list[i + 1].StartsWith("--", StringComparison.Ordinal) && !IsFlag(name))
                {
                    value = list[++i];
                }
                if (!result._values.TryGetValue(name, out var values))
                    result._values[name] = values = [];
                values.Add(value);
            }
            return result;
        }

        private static bool IsFlag(string name) => name is "abba" or "force" or "no-worktrees" or "disposable" or "hash-only" or "no-private-desktop";

        public bool Has(string name) => _values.ContainsKey(name);
        public string? Get(string name) => _values.TryGetValue(name, out var values) ? values[^1] : null;
        public IReadOnlyList<string> All(string name) => _values.TryGetValue(name, out var values) ? values : [];
        public string Require(string name) => Get(name) ?? throw new ArgumentException($"--{name} is required.");
        public string Positional(int index) => index < _positional.Count ? _positional[index]
            : throw new ArgumentException("Missing positional argument.");
    }
}
