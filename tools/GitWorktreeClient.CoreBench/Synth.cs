using System.Diagnostics;
using System.Text;

namespace GitWorktreeClient.CoreBench;

/// <summary>
/// Synthetic checkouts with a chosen number of tracked files (for the status crossover), written with
/// <c>git fast-import</c> into a new directory that must not exist yet. One tracked file is modified
/// and one untracked file added so status has work to report.
/// </summary>
internal static class Synth
{
    public static void Create(string git, string directory, int files)
    {
        directory = Path.GetFullPath(directory);
        if (Directory.Exists(directory) && Directory.EnumerateFileSystemEntries(directory).Any())
            throw new InvalidOperationException($"{directory} is not empty.");
        Directory.CreateDirectory(directory);
        Run(git, directory, null, "init", "--quiet", "--initial-branch=main");
        Run(git, directory, null, "config", "core.autocrlf", "false");
        Run(git, directory, null, "config", "gc.auto", "0");

        var stream = new StringBuilder();
        stream.Append("commit refs/heads/main\ncommitter Bench <bench@example.invalid> 1600000000 +0000\ndata 6\nsynth\n");
        for (var index = 0; index < files; index++)
        {
            var content = $"file {index}\nline two\n";
            stream.Append($"M 100644 inline d{index / 1000:D3}/s{index / 100 % 10}/f{index}.txt\ndata {Encoding.UTF8.GetByteCount(content)}\n{content}\n");
        }
        stream.Append('\n');
        Run(git, directory, stream.ToString(), "fast-import", "--quiet");
        Run(git, directory, null, "reset", "--quiet", "--hard", "main");
        File.AppendAllText(Path.Combine(directory, "d000", "s0", "f0.txt"), "modified\n");
        File.WriteAllText(Path.Combine(directory, "untracked.txt"), "new\n");
        Run(git, directory, null, "status", "--porcelain");
        Console.WriteLine($"{directory}: {files} tracked files");
    }

    private static void Run(string git, string directory, string? input, params string[] args)
    {
        var info = new ProcessStartInfo(git)
        {
            WorkingDirectory = directory, RedirectStandardInput = input != null, RedirectStandardOutput = true,
            RedirectStandardError = true, UseShellExecute = false, CreateNoWindow = true
        };
        foreach (var arg in args)
            info.ArgumentList.Add(arg);
        using var process = Process.Start(info)!;
        var output = process.StandardOutput.ReadToEndAsync();
        var error = process.StandardError.ReadToEndAsync();
        if (input != null)
        {
            process.StandardInput.Write(input);
            process.StandardInput.Close();
        }
        process.WaitForExit();
        if (process.ExitCode != 0)
            throw new InvalidOperationException($"git {args[0]} failed: {error.Result}");
        _ = output.Result;
    }
}
