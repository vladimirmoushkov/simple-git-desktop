using System.Diagnostics;
using System.Text;

namespace GitWorktreeClient.Desktop.Shots;

/// <summary>
/// A disposable repository under %TEMP% with every History and comparison case: a root commit, a pure rename, a
/// mode-only change, a submodule link, a two-parent and a three-parent merge, CRLF and Unicode files, a path with
/// spaces, 12,000-character lines, a binary file, a 3,000-line rewrite, and three linear commits at the tip to squash.
/// Git runs with a throwaway global configuration and no system configuration. Owner: history feature.
/// </summary>
internal sealed class HistoryFixture : IDisposable
{
    private readonly string _git;
    private readonly string _globalConfig;
    private DateTimeOffset _clock;

    private HistoryFixture(string root, string git)
    {
        Root = root;
        _git = git;
        _globalConfig = Path.Combine(Path.GetDirectoryName(root)!, Path.GetFileName(root) + ".gitconfig");
        File.WriteAllText(_globalConfig, "");
        _clock = DateTimeOffset.Now.AddDays(-9);
    }

    public string Root { get; }
    public Dictionary<string, string> Commits { get; } = new(StringComparer.Ordinal);

    public static HistoryFixture Create(string git)
    {
        var root = Path.Combine(Path.GetTempPath(), $"gwc-history-fixture-{Environment.ProcessId}-{Guid.NewGuid():N}"[..48]);
        Directory.CreateDirectory(root);
        var fixture = new HistoryFixture(root, git);
        fixture.Build();
        return fixture;
    }

    private void Build()
    {
        Git("init", "--quiet", "--initial-branch=main");
        Git("config", "user.name", "Mira Okafor");
        Git("config", "user.email", "mira@example.invalid");
        Git("config", "core.autocrlf", "false");
        Git("config", "commit.gpgsign", "false");

        Write("src/Orchard/Service.cs", Service(version: 1));
        Write("README.md", "# Orchard\n\nA small service that keeps fruit trees watered.\n");
        Write("docs/old name.md", "# Notes\n\nThese notes moved.\n");
        WriteBytes("notes/crlf.txt", Encoding.UTF8.GetBytes("first line\r\nsecond line\r\nthird line\r\n"));
        Write("notes/ünïcödé 文件.txt", "Grüße aus Zürich\n東京の天気は晴れ\nКлюч = значение\n");
        Write("web/minified.js", LongLines(seed: 1));
        WriteBytes("assets/logo.png", Binary(seed: 1));
        Write("tools/build.sh", "#!/bin/sh\necho building\n");
        Write("data/big.csv", Rows(3000, "a"));
        Commit("Add the orchard service", "root");

        Git("mv", "docs/old name.md", "docs/new name.md");
        Commit("Rename the old notes page", "rename");

        // The mode-only commit on every OS: where Git reads modes from the file system (core.filemode=true, Linux and
        // macOS) the file itself becomes executable, or a later "add -A" would stage 0644 again; the commit takes the
        // index as it is (QA Linux D7: "add -A" emptied this commit there).
        if (!OperatingSystem.IsWindows())
        {
            var script = Path.Combine(Root, "tools", "build.sh");
            File.SetUnixFileMode(script, File.GetUnixFileMode(script) | UnixFileMode.UserExecute | UnixFileMode.GroupExecute |
                                         UnixFileMode.OtherExecute);
        }
        Git("update-index", "--chmod=+x", "tools/build.sh");
        Commit("Make the build script executable", "mode", all: false);

        // An empty folder is an uninitialized submodule: later "add -A" leaves the link alone.
        Directory.CreateDirectory(Path.Combine(Root, "vendor", "lib"));
        Git("update-index", "--add", "--cacheinfo", $"160000,{new string('a', 40)},vendor/lib");
        Commit("Pin the vendor library", "submodule", all: false);

        Git("checkout", "--quiet", "-b", "feature/retry");
        Write("src/Orchard/Retry.cs", "namespace Orchard;\n\ninternal static class Retry\n{\n    public const int Attempts = 3;\n}\n");
        Commit("Add a retry policy", "feature");
        Git("checkout", "--quiet", "main");
        Write("README.md", "# Orchard\n\nA small service that keeps fruit trees watered.\n\nRun `dotnet run` to start it.\n");
        Commit("Explain how to run the service", "readme");
        Git("merge", "--quiet", "--no-ff", "-m", "Merge branch 'feature/retry'", "feature/retry");
        Commits["merge"] = Head();

        Git("checkout", "--quiet", "-b", "octo/b");
        Write("docs/b.md", "Branch b\n");
        Commit("Document branch b", "octo-b");
        Git("checkout", "--quiet", "main");
        Git("checkout", "--quiet", "-b", "octo/c");
        Write("docs/c.md", "Branch c\n");
        Commit("Document branch c", "octo-c");
        Git("checkout", "--quiet", "main");
        Git("merge", "--quiet", "--no-ff", "-m", "Merge branches 'octo/b' and 'octo/c'", "octo/b", "octo/c");
        Commits["octopus"] = Head();

        Write("src/Orchard/Service.cs", Service(version: 2));
        WriteBytes("notes/crlf.txt", Encoding.UTF8.GetBytes("first line\r\nsecond line changed\r\nthird line\r\nfourth line\r\n"));
        Write("notes/ünïcödé 文件.txt", "Grüße aus Zürich und Genf\n東京の天気は雨\nКлюч = новое значение\n");
        Write("web/minified.js", LongLines(seed: 2));
        WriteBytes("assets/logo.png", Binary(seed: 2));
        Write("data/big.csv", Rows(3000, "b"));
        Commit("Rewrite the service loop", "rewrite");

        Write("src/Orchard/Service.cs", Service(version: 3));
        Commit("Tidy the logging", "tidy");
        Write("README.md", "# Orchard\n\nA small service that keeps fruit trees watered.\n\nRun `dotnet run` to start the service.\n");
        Commit("Fix the README wording", "wording");
        Write("src/Orchard/Version.cs", "namespace Orchard;\n\ninternal static class Version\n{\n    public const string Text = \"1.4.0\";\n}\n");
        Commit("Bump the version to 1.4.0", "tip");
    }

    private static string Service(int version)
    {
        var builder = new StringBuilder();
        builder.Append("using System;\nusing System.Threading;\n\nnamespace Orchard;\n\n/// <summary>Keeps the trees watered.</summary>\n");
        builder.Append("public sealed class Service\n{\n");
        builder.Append(version >= 2 ? "    private readonly TimeSpan _interval = TimeSpan.FromMinutes(15);\n" : "    private readonly TimeSpan _interval = TimeSpan.FromMinutes(10);\n");
        builder.Append("    private int _rounds;\n\n");
        for (var index = 0; index < 24; index++)
            builder.Append($"    public string Tree{index} {{ get; set; }} = \"tree-{index}\";\n");
        builder.Append("\n    public void Run(CancellationToken token)\n    {\n        while (!token.IsCancellationRequested)\n        {\n");
        builder.Append(version >= 2 ? "            // Water every tree, then wait for the next round.\n" : "            // Water every tree.\n");
        builder.Append("            Water();\n");
        builder.Append(version >= 3 ? "            Console.WriteLine($\"Round {++_rounds} done\");\n" : "            Console.WriteLine(\"Round done\");\n");
        builder.Append("            token.WaitHandle.WaitOne(_interval);\n        }\n    }\n\n");
        builder.Append("    private void Water()\n    {\n");
        builder.Append(version >= 2 ? "\t\tfor (var attempt = 0; attempt < 3; attempt++)\n\t\t\tif (TryWater()) return;\n" : "\t\tTryWater();\n");
        builder.Append("    }\n\n    private static bool TryWater() => true;\n}\n");
        return builder.ToString();
    }

    private static string LongLines(int seed)
    {
        var builder = new StringBuilder();
        for (var line = 0; line < 12; line++)
        {
            builder.Append("var data").Append(line).Append("=[");
            for (var item = 0; item < 1200; item++)
                builder.Append(seed == 2 && line == 3 && item == 900 ? "\"changed\"," : $"{(item * 7 + line) % 997},");
            builder.Append("];\n");
        }
        builder.Append("var cjk=\"").Append(string.Concat(Enumerable.Repeat("東京大阪名古屋札幌福岡", seed == 2 ? 1001 : 1000))).Append("\";\n");
        return builder.ToString();
    }

    private static string Rows(int count, string prefix)
    {
        var builder = new StringBuilder("id,name,value\n");
        for (var index = 1; index <= count; index++)
            builder.Append(index).Append(',').Append(prefix).Append(index).Append(',').Append(index * 3 % 101).Append('\n');
        return builder.ToString();
    }

    private static byte[] Binary(int seed)
    {
        var bytes = new byte[2048];
        new Random(seed).NextBytes(bytes);
        bytes[0] = 0x89;
        bytes[1] = (byte)'P';
        bytes[2] = (byte)'N';
        bytes[3] = (byte)'G';
        bytes[4] = 0;
        return bytes;
    }

    private void Write(string path, string text) => WriteBytes(path, new UTF8Encoding(false).GetBytes(text));

    private void WriteBytes(string path, byte[] bytes)
    {
        var full = Path.Combine(Root, path.Replace('/', Path.DirectorySeparatorChar));
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllBytes(full, bytes);
    }

    private void Commit(string message, string name, bool all = true)
    {
        if (all)
            Git("add", "-A");
        _clock = _clock.AddHours(7);
        Git("commit", "--quiet", "--allow-empty", "-m", message);
        Commits[name] = Head();
    }

    public string Head() => Git("rev-parse", "HEAD").Trim();

    public string Git(params string[] args)
    {
        var info = new ProcessStartInfo(_git)
        {
            WorkingDirectory = Root, UseShellExecute = false, RedirectStandardOutput = true, RedirectStandardError = true,
            CreateNoWindow = true
        };
        foreach (var arg in args)
            info.ArgumentList.Add(arg);
        info.Environment["GIT_CONFIG_GLOBAL"] = _globalConfig;
        info.Environment["GIT_CONFIG_NOSYSTEM"] = "1";
        var date = _clock.ToString("yyyy-MM-ddTHH:mm:sszzz");
        info.Environment["GIT_AUTHOR_DATE"] = date;
        info.Environment["GIT_COMMITTER_DATE"] = date;
        using var process = Process.Start(info)!;
        var output = process.StandardOutput.ReadToEndAsync();
        var error = process.StandardError.ReadToEnd();
        process.WaitForExit();
        if (process.ExitCode != 0)
            throw new InvalidOperationException($"git {string.Join(' ', args)} failed: {error}");
        return output.Result;
    }

    public void Dispose()
    {
        try
        {
            foreach (var file in Directory.EnumerateFiles(Root, "*", SearchOption.AllDirectories))
                File.SetAttributes(file, FileAttributes.Normal);
            Directory.Delete(Root, recursive: true);
            File.Delete(_globalConfig);
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
    }
}
