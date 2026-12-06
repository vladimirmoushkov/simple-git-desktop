namespace GitWorktreeClient.Core;

/// <summary>How a read is performed. <see cref="Auto"/> chooses by measurement (see docs/perf/CORE.md).</summary>
internal enum ReadRoute
{
    Auto,
    /// <summary>In-process LibGit2Sharp, with the usual guards (falls back to Git when a guard fails).</summary>
    Native,
    /// <summary>A long-lived Git helper process (falls back to a new process when the helper is unavailable).</summary>
    Helper,
    /// <summary>A new Git process per request (the R32 command-line route).</summary>
    Command
}

/// <summary>Strategy switches. Defaults are the measured choices; the benchmark and tests force single routes.</summary>
internal sealed class GitReadOptions
{
    /// <summary>
    /// Largest index (entry count) for which workspace status may be read in-process. Above it Git's own
    /// status was faster on every measured repository even with process creation, so the native
    /// attribute pre-checks are skipped entirely (docs/perf/CORE.md, "Status crossover").
    /// </summary>
    public const int DefaultNativeStatusEntryLimit = 12_000;

    /// <summary>
    /// A native status at or below this many milliseconds is kept without measuring Git's status:
    /// no process-based read was observed below it on the reference machine.
    /// </summary>
    public const double DefaultNativeFastEnoughMs = 50;

    public ReadRoute Status { get; set; } = ReadRoute.Auto;
    public ReadRoute CommitFiles { get; set; } = ReadRoute.Auto;
    public ReadRoute ObjectContent { get; set; } = ReadRoute.Auto;
    public ReadRoute Inventory { get; set; } = ReadRoute.Auto;
    public bool CacheUnpushed { get; set; } = true;

    /// <summary>
    /// Largest blob or working file (each side) whose patch is computed in-process. libgit2's hunks were
    /// byte-identical to Git's up to 4 MiB in every test, but above about 512 KiB a new <c>git diff</c>
    /// process is as fast as libgit2 plus the guards on the reference machine (docs/perf/CORE.md).
    /// </summary>
    public const int DefaultNativePatchByteLimit = 512 * 1024;
    public int NativePatchByteLimit { get; set; } = DefaultNativePatchByteLimit;
    public int NativeStatusEntryLimit { get; set; } = DefaultNativeStatusEntryLimit;
}
