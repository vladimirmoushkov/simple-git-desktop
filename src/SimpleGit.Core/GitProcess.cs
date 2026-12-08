using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.CompilerServices;
using System.Text;
using System.Text.RegularExpressions;

namespace SimpleGit.Core;

internal sealed record GitResult(int ExitCode, string Output, string Error)
{
    public void EnsureSuccess(params int[] alsoAccepted)
    {
        if (ExitCode == 0 || alsoAccepted.Contains(ExitCode))
            return;

        var message = Error.Trim();
        if (message.Length == 0)
            message = Output.Trim();

        throw new GitException(message.Length > 0 ? GitProcess.SafeError(message) : $"Git exited with code {ExitCode}.",
            ExitCode);
    }
}

/// <summary>
/// Optional observer for every Git child process. Off by default (null); a frontend's tracing
/// sets it to record the arguments, wall time from start to exit, and exit code.
/// </summary>
public static class GitProcessObserver
{
    public static Action<IReadOnlyList<string>, double, int>? Completed { get; set; }

    /// <summary>Optional: called with the arguments when a Git child process has started (the refresh benchmark counts them).</summary>
    public static Action<IReadOnlyList<string>>? Started { get; set; }

    internal static void Report(IReadOnlyList<string> args, long started, Process process)
    {
        if (Completed is not { } observer)
            return;
        int exit;
        try { exit = process.HasExited ? process.ExitCode : -1; }
        catch (InvalidOperationException) { exit = -1; }
        observer(args, Stopwatch.GetElapsedTime(started).TotalMilliseconds, exit);
    }
}

internal sealed partial class GitProcess
{
    private static readonly UTF8Encoding GitEncoding = new(false);
    private readonly string executable;
    private readonly IReadOnlyDictionary<string, string>? environment;
    private readonly Lazy<(string Executable, string UnixBin)?> _localReadClient;
    private readonly GitLocationResolver _locations;

    public GitProcess(string executable, IReadOnlyDictionary<string, string>? environment)
    {
        this.executable = executable;
        this.environment = environment;
        _localReadClient = new(() => FindLocalReadClient(executable));
        _locations = new GitLocationResolver(executable, environment, async (directory, args, token) =>
        {
            var result = await RunAsync(directory, args, token).ConfigureAwait(false);
            return result.ExitCode == 0 ? result.Output : null;
        });
    }

    public string Executable => executable;

    private int _started;

    /// <summary>Git processes this instance started (tests).</summary>
    internal int Started => Volatile.Read(ref _started);

    /// <summary>A variable as Git will see it: this instance's environment first, then the process environment.</summary>
    internal string? Variable(string key) => environment?.GetValueOrDefault(key) ?? Environment.GetEnvironmentVariable(key);

    /// <summary>The real Git binary behind Git for Windows' <c>cmd\git.exe</c> wrapper, and its Unix tools directory.</summary>
    internal (string Executable, string UnixBin)? LocalClient => _localReadClient.Value;

    internal GitLocationResolver Locations => _locations;

    private static (string Executable, string UnixBin)? FindLocalReadClient(string path)
    {
        var commands = Path.GetDirectoryName(path);
        if (!OperatingSystem.IsWindows() || !string.Equals(Path.GetFileName(path), "git.exe", StringComparison.OrdinalIgnoreCase) ||
            !string.Equals(Path.GetFileName(commands), "cmd", StringComparison.OrdinalIgnoreCase) ||
            Path.GetDirectoryName(commands) is not { } root || !File.Exists(Path.Combine(root, "git-bash.exe")))
            return null;

        var unix = Path.Combine(root, "usr", "bin");
        foreach (var target in GitInstallation.MingwDirectories)
        {
            var native = Path.Combine(root, target, "bin", "git.exe");
            if (File.Exists(native))
                return (native, unix);
        }
        return null;
    }

    /// <summary>
    /// The system and global attribute files Git reads, when the native fast paths may run: the selected
    /// Git's file locations are known (<see cref="GitLocations"/>), libgit2 reads the same configuration
    /// files, and no environment variable changes what Git reads. Null means "use Git's command line".
    /// </summary>
    public IReadOnlyList<string>? StandardAttributeFiles()
    {
        string? Variable(string key) => environment?.GetValueOrDefault(key) ?? Environment.GetEnvironmentVariable(key);
        if (new[] { "GIT_CONFIG", "GIT_CONFIG_GLOBAL", "GIT_CONFIG_SYSTEM", "GIT_CONFIG_PARAMETERS", "GIT_CONFIG_NOSYSTEM",
            "GIT_ATTR_SYSTEM", "GIT_ATTR_GLOBAL", "GIT_ATTR_SOURCE", "GIT_ATTR_NOSYSTEM", "GIT_REPLACE_REF_BASE",
            "GIT_NO_REPLACE_OBJECTS", "GIT_SHALLOW_FILE", "GIT_GRAFT_FILE" }
            .Any(key => !string.IsNullOrEmpty(Variable(key))))
            return null;
        if (int.TryParse(Variable("GIT_CONFIG_COUNT"), out var count))
        {
            if (count is < 0 or > 64)
                return null;
            for (var index = 0; index < count; index++)
            {
                var key = Variable($"GIT_CONFIG_KEY_{index}")?.ToLowerInvariant();
                if (key == null || !(key is "core.fsmonitor" or "core.hookspath" or "core.untrackedcache" ||
                    new[] { "protocol.", "maintenance.", "gc.", "credential." }.Any(prefix => key.StartsWith(prefix, StringComparison.Ordinal))))
                    return null;
            }
        }

        if (OperatingSystem.IsWindows() && Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData) is { Length: > 0 } programData &&
            File.Exists(Path.Combine(programData, "Git", "config")))
            return null; // Read by one implementation and not necessarily the other.
        if (_locations.Current is not { AttributesSystem: { } system } locations || !LibGit2Search.TryAlign(locations))
            return null;

        var files = new List<string> { system };
        if (locations.AttributesGlobal is { } global)
            files.Add(global);
        // Git for Windows before 2.24 kept system files under <mingw>\etc; checking it too only adds caution.
        if (_localReadClient.Value is { } backend)
            files.Add(Path.GetFullPath(Path.Combine(Path.GetDirectoryName(backend.Executable)!, "..", "etc", "gitattributes")));
        return files;
    }

    public static IEnumerable<string> ExistingExecutables()
    {
        var path = Environment.GetEnvironmentVariable("PATH") ?? "";
        var homes = new[] { Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
            Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86) };

        if (!OperatingSystem.IsWindows())
            return UnixExecutables(path);

        var candidates = path.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries)
            .Select(directory => directory.Trim().Trim('"'))
            .Where(Path.IsPathFullyQualified)
            .Select(directory => Path.Combine(directory, "git.exe"))
            .Concat(homes.Where(home => home.Length > 0).Select(home => Path.Combine(home, "Git", "cmd", "git.exe")))
            .Append(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "Programs", "Git", "cmd", "git.exe"))
            .Append(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
                "scoop", "apps", "git", "current", "cmd", "git.exe"));
        return candidates.Distinct(StringComparer.OrdinalIgnoreCase).Where(File.Exists);
    }

    /// <summary>
    /// Git outside Windows: PATH first, then distribution packages (/usr/bin), Homebrew (/opt/homebrew on Apple
    /// silicon, /usr/local on Intel, /home/linuxbrew), MacPorts (/opt/local) and Xcode or its command line tools.
    /// On macOS /usr/bin/git is a stub that starts the Xcode tools' git (or asks to install them with a dialog), so
    /// it is replaced by the tools' own binary when present and skipped when not.
    /// </summary>
    private static IEnumerable<string> UnixExecutables(string path)
    {
        var xcode = new[] { "/Library/Developer/CommandLineTools/usr/bin/git", "/Applications/Xcode.app/Contents/Developer/usr/bin/git" };
        var candidates = path.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries)
            .Select(directory => directory.Trim().Trim('"'))
            .Where(Path.IsPathFullyQualified)
            .Concat(["/usr/bin", "/usr/local/bin", "/opt/homebrew/bin", "/home/linuxbrew/.linuxbrew/bin", "/opt/local/bin"])
            .Select(directory => Path.Combine(directory, "git"));
        if (OperatingSystem.IsMacOS())
            candidates = candidates.SelectMany(candidate => candidate == "/usr/bin/git" ? xcode : [candidate]).Concat(xcode);
        return candidates.Distinct(StringComparer.Ordinal).Where(File.Exists);
    }

    public async Task<GitResult> RunAsync(string directory, IReadOnlyList<string> args,
        CancellationToken token, bool readOnly = true, bool literalPaths = false, bool interactive = false,
        int outputLimit = 32 * 1024 * 1024, string? standardInput = null,
        IReadOnlyDictionary<string, string>? commandEnvironment = null, string? indexFile = null)
    {
        var started = Stopwatch.GetTimestamp();
        using var process = await Task.Run(
            () => Start(directory, args, readOnly, literalPaths, interactive, standardInput != null, commandEnvironment, indexFile), token)
            .ConfigureAwait(false);
        using var observed = Observe(args, started, process);
        using var registration = token.Register(static state => TryStop((Process)state!), process);
        using var outputReader = process.StandardOutput;
        using var errorReader = process.StandardError;
        var reads = Task.WhenAll(ReadLimitedAsync(outputReader, outputLimit), ReadLimitedAsync(errorReader, 16 * 1024));
        var input = standardInput == null ? Task.CompletedTask : WriteInputAsync(process, standardInput, token);
        await process.WaitForExitAsync(CancellationToken.None).ConfigureAwait(false);
        // A helper can still hold an inherited pipe after Git has exited.
        var streams = await reads.WaitAsync(token).ConfigureAwait(false);
        var stdout = streams[0];
        var stderr = streams[1];
        token.ThrowIfCancellationRequested();
        try { await input.ConfigureAwait(false); }
        catch (IOException) when (process.ExitCode != 0) { }
        if (stdout.IsTruncated)
            throw new GitException("Git returned more data than this view can display.", process.ExitCode);
        return new GitResult(process.ExitCode, stdout.Text, stderr.Text);
    }

    public async IAsyncEnumerable<string> StreamAsync(string directory, IReadOnlyList<string> args,
        char delimiter, int segmentLimit, bool literalPaths = false, bool allowCodeOne = false,
        [EnumeratorCancellation] CancellationToken token = default, bool flushRecords = false, bool keepCarriageReturn = false)
    {
        var overrides = flushRecords ? new Dictionary<string, string> { ["GIT_FLUSH"] = "1" } : null;
        var started = Stopwatch.GetTimestamp();
        using var process = await Task.Run(() => Start(directory, args, readOnly: true, literalPaths, interactive: false,
                commandEnvironment: overrides), token)
            .ConfigureAwait(false);
        using var observed = Observe(args, started, process);
        using var registration = token.Register(static state => TryStop((Process)state!), process);
        var error = ReadLimitedAsync(process.StandardError, 16 * 1024);
        try
        {
            await foreach (var record in SplitOutputAsync(process.StandardOutput, delimiter, segmentLimit, keepCarriageReturn, token)
                               .ConfigureAwait(false))
                yield return record;

            await process.WaitForExitAsync(token).ConfigureAwait(false);
            var stderr = await error.ConfigureAwait(false);
            var result = new GitResult(process.ExitCode, "", stderr.Text);
            if (allowCodeOne)
                result.EnsureSuccess(1);
            else
                result.EnsureSuccess();
        }
        finally
        {
            TryStop(process);
            await process.WaitForExitAsync(CancellationToken.None).ConfigureAwait(false);
            await error.ConfigureAwait(false);
        }
    }

    public async Task CopyOutputAsync(string directory, IReadOnlyList<string> args, Stream destination,
        bool allowCodeOne, CancellationToken token)
    {
        var started = Stopwatch.GetTimestamp();
        using var process = await Task.Run(() => Start(directory, args, readOnly: true, literalPaths: true, interactive: false), token)
            .ConfigureAwait(false);
        using var observed = Observe(args, started, process);
        using var registration = token.Register(static state => TryStop((Process)state!), process);
        var error = ReadLimitedAsync(process.StandardError, 16 * 1024);
        try
        {
            await process.StandardOutput.BaseStream.CopyToAsync(destination, token).ConfigureAwait(false);
            await process.WaitForExitAsync(token).ConfigureAwait(false);
            var stderr = await error.ConfigureAwait(false);
            var result = new GitResult(process.ExitCode, "", stderr.Text);
            if (allowCodeOne)
                result.EnsureSuccess(1);
            else
                result.EnsureSuccess();
        }
        finally
        {
            TryStop(process);
            await process.WaitForExitAsync(CancellationToken.None).ConfigureAwait(false);
            await error.ConfigureAwait(false);
        }
    }

    /// <summary>
    /// Runs a long write or transfer with Git's progress on standard error. Progress lines are reported through
    /// <paramref name="tracker"/> and left out of the error text. Cancellation stops Git (gracefully, see
    /// <see cref="ProcessTree"/>) only while the tracker says the current phase is cancellable; later requests
    /// are ignored and the operation completes. Returns null after a cancellation that stopped Git.
    /// </summary>
    public async Task<GitResult?> RunTrackedAsync(string directory, IReadOnlyList<string> args, ProgressTracker tracker,
        CancellationToken token, bool interactive, IReadOnlyDictionary<string, string>? commandEnvironment = null)
    {
        var started = Stopwatch.GetTimestamp();
        token.ThrowIfCancellationRequested();
        using var process = Start(directory, args, readOnly: false, literalPaths: false, interactive: interactive,
            commandEnvironment: commandEnvironment);
        using var observed = Observe(args, started, process);
        tracker.Start();
        var output = ReadLimitedAsync(process.StandardOutput, 1024 * 1024);
        var messages = new StringBuilder();
        var errors = Task.Run(async () =>
        {
            var buffer = new char[4096];
            var line = new StringBuilder();
            int read;
            while ((read = await process.StandardError.ReadAsync(buffer.AsMemory()).ConfigureAwait(false)) > 0)
            {
                for (var index = 0; index < read; index++)
                {
                    var c = buffer[index];
                    if (c is not ('\r' or '\n'))
                    {
                        line.Append(c);
                        continue;
                    }
                    if (line.Length == 0)
                        continue;
                    var text = line.ToString();
                    line.Clear();
                    if (!tracker.Observe(text) && messages.Length < 16 * 1024)
                        messages.Append(text).Append('\n');
                }
            }
            if (line.Length > 0 && !tracker.Observe(line.ToString()) && messages.Length < 16 * 1024)
                messages.Append(line).Append('\n');
        });

        var stopped = false;
        Task? stopping = null;
        using (token.Register(() =>
               {
                   lock (tracker.Gate)
                   {
                       if (!tracker.CanCancel)
                       {
                           tracker.ReportFinishing();
                           return;
                       }
                       stopped = true;
                       stopping = ProcessTree.StopAsync(process, Task.WhenAll(output, errors));
                   }
               }))
        {
            await process.WaitForExitAsync(CancellationToken.None).ConfigureAwait(false);
            // A helper can keep an inherited pipe open after Git exits; never wait for it beyond the grace period.
            await Task.WhenAny(Task.WhenAll(output, errors), Task.Delay(stopped ? ProcessTree.Grace : TimeSpan.FromSeconds(30)))
                .ConfigureAwait(false);
        }
        if (stopping != null)
            await stopping.ConfigureAwait(false);
        if (stopped)
            return null;
        var stdout = output.IsCompletedSuccessfully ? output.Result.Text : "";
        return new GitResult(process.ExitCode, stdout, messages.ToString());
    }

    internal static bool UsesLocalClient(IReadOnlyList<string> args, bool interactive)
    {
        if (interactive || args.Count == 0)
            return false;
        var command = args.SkipWhile((argument, index) => argument == "-c" || index > 0 && args[index - 1] == "-c").FirstOrDefault();
        return command is not (null or "--version" or "credential-manager" or "fetch" or "pull" or "push" or "clone" or "ls-remote" or "remote-https" or "submodule");
    }

    /// <summary>
    /// What Git for Windows' git-wrapper sets before starting the real binary (compared variable by variable
    /// through a hook in SimpleGit.Core.Tests): MSYSTEM for the binary's toolchain, MSYS=disable_pcon,
    /// and PATH starting with &lt;mingw&gt;\bin, usr\bin and %HOME%\bin.
    /// </summary>
    private static void ApplyWrapperEnvironment(ProcessStartInfo info, (string Executable, string UnixBin) backend)
    {
        var bin = Path.GetDirectoryName(backend.Executable)!;
        var system = Path.GetFileName(Path.GetDirectoryName(bin))?.ToUpperInvariant();
        if (!info.Environment.ContainsKey("MSYSTEM") && system != null)
            info.Environment["MSYSTEM"] = system;
        if (!info.Environment.ContainsKey("MSYS"))
            info.Environment["MSYS"] = "disable_pcon";
        info.Environment.TryGetValue("HOME", out var home);
        if (string.IsNullOrEmpty(home))
        {
            info.Environment.TryGetValue("HOMEDRIVE", out var drive);
            info.Environment.TryGetValue("HOMEPATH", out var homePath);
            home = !string.IsNullOrEmpty(drive) && !string.IsNullOrEmpty(homePath) && Directory.Exists(drive + homePath)
                ? drive + homePath
                : Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        }
        info.Environment.TryGetValue("PATH", out var path);
        info.Environment["PATH"] = string.Join(Path.PathSeparator, bin, backend.UnixBin, Path.Combine(home, "bin"), path);
    }

    /// <summary>Starts a long-lived read-only helper (binary standard streams; never takes optional locks).</summary>
    public Process StartHelper(string directory, IReadOnlyList<string> args) =>
        Start(directory, args, readOnly: true, literalPaths: false, interactive: false, redirectInput: true);

    private Process Start(string directory, IReadOnlyList<string> args, bool readOnly, bool literalPaths, bool interactive,
        bool redirectInput = false, IReadOnlyDictionary<string, string>? commandEnvironment = null, string? indexFile = null)
    {
        // Git for Windows' cmd\git.exe only prepares the environment and starts <mingw>\bin\git.exe. Local commands
        // (reads and writes, including hooks) start the real binary with the wrapper's environment, saving one
        // process each. Network operations, credential helpers and the version check keep the selected executable.
        var native = UsesLocalClient(args, interactive) ? _localReadClient.Value : null;
        var info = new ProcessStartInfo
        {
            FileName = native?.Executable ?? executable,
            WorkingDirectory = directory,
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            RedirectStandardInput = redirectInput,
            StandardInputEncoding = redirectInput ? GitEncoding : null,
            StandardOutputEncoding = GitEncoding,
            StandardErrorEncoding = GitEncoding
        };
        info.ArgumentList.Add("--no-pager");
        info.ArgumentList.Add("-c");
        info.ArgumentList.Add("color.ui=false");
        info.ArgumentList.Add("-c");
        info.ArgumentList.Add("core.quotepath=false");
        if (literalPaths)
            info.ArgumentList.Add("--literal-pathspecs");

        foreach (var argument in args)
            info.ArgumentList.Add(argument);

        if (environment is not null)
        {
            foreach (var pair in environment)
                info.Environment[pair.Key] = pair.Value;
        }
        if (commandEnvironment != null)
        {
            foreach (var pair in commandEnvironment)
                info.Environment[pair.Key] = pair.Value;
        }
        if (native is { } backend)
            ApplyWrapperEnvironment(info, backend);

        foreach (var variable in new[] { "GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE",
                     "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_NAMESPACE", "GIT_PREFIX" })
            info.Environment.Remove(variable);
        if (indexFile != null)
            info.Environment["GIT_INDEX_FILE"] = indexFile;

        info.Environment["LC_ALL"] = "C";
        info.Environment["GIT_TERMINAL_PROMPT"] = "0";
        if (readOnly)
            info.Environment["GIT_OPTIONAL_LOCKS"] = "0";
        if (!interactive)
            info.Environment["GCM_INTERACTIVE"] = "0";

        foreach (var key in info.Environment.Keys
                     .Where(key => key.StartsWith("GIT_TRACE", StringComparison.OrdinalIgnoreCase)
                                   || key.StartsWith("GCM_TRACE", StringComparison.OrdinalIgnoreCase)
                                   || key.Equals("GIT_CURL_VERBOSE", StringComparison.OrdinalIgnoreCase))
                     .ToArray())
            info.Environment.Remove(key);

        try
        {
            var process = Process.Start(info) ?? throw new GitException("Git failed to start.", -1);
            Interlocked.Increment(ref _started);
            GitProcessObserver.Started?.Invoke(args);
            return process;
        }
        catch (Win32Exception ex)
        {
            throw new GitException($"Unable to start Git in {directory}. {ex.Message}", -1);
        }
    }

    private static ProcessObservation? Observe(IReadOnlyList<string> args, long started, Process process) =>
        GitProcessObserver.Completed == null ? null : new ProcessObservation(args, started, process);

    private sealed class ProcessObservation(IReadOnlyList<string> args, long started, Process process) : IDisposable
    {
        public void Dispose() => GitProcessObserver.Report(args, started, process);
    }

    private static async Task WriteInputAsync(Process process, string input, CancellationToken token)
    {
        await using var writer = process.StandardInput;
        await writer.WriteAsync(input.AsMemory(), token).ConfigureAwait(false);
    }

    private static async Task<(string Text, bool IsTruncated)> ReadLimitedAsync(StreamReader reader, int limit)
    {
        var buffer = new char[4096];
        var text = new StringBuilder(Math.Min(limit, 4096));
        var truncated = false;
        int read;
        while ((read = await reader.ReadAsync(buffer.AsMemory()).ConfigureAwait(false)) > 0)
        {
            var take = Math.Min(read, limit - text.Length);
            text.Append(buffer, 0, take);
            truncated |= take != read;
        }
        return (text.ToString(), truncated);
    }

    /// <summary>Appended to a line longer than the caller's limit.</summary>
    internal const string ShortenedLineMarker = "  [line shortened]";

    private static async IAsyncEnumerable<string> SplitOutputAsync(StreamReader reader, char delimiter, int limit,
        bool keepCarriageReturn, [EnumeratorCancellation] CancellationToken token)
    {
        var buffer = new char[8192];
        var text = new StringBuilder(160);
        var truncated = false;
        int read;
        while ((read = await reader.ReadAsync(buffer.AsMemory(), token).ConfigureAwait(false)) > 0)
        {
            var offset = 0;
            while (offset < read)
            {
                var boundary = Array.IndexOf(buffer, delimiter, offset, read - offset);
                var count = boundary < 0 ? read - offset : boundary - offset;
                var take = Math.Min(count, Math.Max(0, limit - text.Length));
                text.Append(buffer, offset, take);
                truncated |= count > take;

                if (boundary < 0)
                    break;
                yield return FinishSegment(text, delimiter, truncated, keepCarriageReturn);
                text.Clear();
                truncated = false;
                offset = boundary + 1;
            }
        }

        if (text.Length > 0 || truncated)
            yield return FinishSegment(text, delimiter, truncated, keepCarriageReturn);
    }

    private static string FinishSegment(StringBuilder text, char delimiter, bool truncated, bool keepCarriageReturn)
    {
        if (!keepCarriageReturn && delimiter == '\n' && text.Length > 0 && text[^1] == '\r')
            text.Length--;
        return truncated ? text + ShortenedLineMarker : text.ToString();
    }

    private static void TryStop(Process process)
    {
        try
        {
            if (!process.HasExited)
                process.Kill(entireProcessTree: true);
        }
        catch (InvalidOperationException) { }
        catch (Win32Exception) { }
    }

    internal static string SafeError(string message) => UrlUserInfo().Replace(message, "$1");

    [GeneratedRegex(@"(?i)(https?://)[^\s/@]+@")]
    private static partial Regex UrlUserInfo();
}
