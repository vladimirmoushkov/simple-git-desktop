using System.Text.Json.Nodes;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Workspace.Tests;

public sealed class SettingsStoreTests : IDisposable
{
    private readonly string _root = Directory.CreateDirectory(
        Path.Combine(Path.GetTempPath(), "gwc-settings-tests", Guid.NewGuid().ToString("N"))).FullName;

    public void Dispose()
    {
        try { Directory.Delete(_root, recursive: true); }
        catch (IOException) { }
    }

    private string FilePath(string name) => Path.Combine(_root, name);

    private static Func<string, string?> Env(params (string Key, string Value)[] values) =>
        key => values.FirstOrDefault(pair => pair.Key == key).Value;

    // ------------------------------------------------------------------ location

    [Fact]
    public void Resolves_the_default_location_per_os()
    {
        var windows = SettingsLocation.Resolve(Env(), OsFamily.Windows, @"C:\Users\a", @"C:\Users\a\AppData\Local");
        Assert.Equal(Path.Combine(@"C:\Users\a\AppData\Local", "GitWorktreeClient", "desktop-settings.json"), windows.File);
        Assert.Equal(Path.Combine(@"C:\Users\a\AppData\Local", "GitWorktreeClient", "settings.json"), windows.ImportFrom);

        var mac = SettingsLocation.Resolve(Env(), OsFamily.MacOS, "/Users/a", "");
        Assert.Equal(Path.Combine("/Users/a", "Library", "Application Support", "GitWorktreeClient", "settings.json"), mac.File);
        Assert.Null(mac.ImportFrom);

        var linux = SettingsLocation.Resolve(Env(), OsFamily.Linux, "/home/a", "");
        Assert.Equal(Path.Combine("/home/a", ".config", "GitWorktreeClient", "settings.json"), linux.File);
        Assert.Null(linux.ImportFrom);

        var xdg = SettingsLocation.Resolve(Env(("XDG_CONFIG_HOME", "/xdg")), OsFamily.Linux, "/home/a", "");
        Assert.Equal(Path.Combine("/xdg", "GitWorktreeClient", "settings.json"), xdg.File);
    }

    [Fact]
    public void Override_variable_wins_without_import_and_must_be_fully_qualified()
    {
        var target = FilePath("override.json");
        foreach (var os in Enum.GetValues<OsFamily>())
        {
            var location = SettingsLocation.Resolve(Env((SettingsLocation.OverrideVariable, target)), os, "/home/a", @"C:\local");
            Assert.Equal(target, location.File);
            Assert.Null(location.ImportFrom);
        }
        var relative = SettingsLocation.Resolve(Env((SettingsLocation.OverrideVariable, "relative.json")), OsFamily.Windows, "", @"C:\local");
        Assert.EndsWith("desktop-settings.json", relative.File);
    }

    // ------------------------------------------------------------------ import

    [Fact]
    public async Task First_run_imports_r32_settings_without_touching_the_r32_file()
    {
        var r32 = FilePath("settings.json");
        var desktop = FilePath("desktop-settings.json");
        File.WriteAllText(r32, R32Json);
        var written = new DateTime(2024, 1, 2, 3, 4, 5, DateTimeKind.Utc);
        File.SetLastWriteTimeUtc(r32, written);
        var before = File.ReadAllBytes(r32);

        var store = new SettingsStore(new SettingsLocation(desktop, r32));
        var settings = store.Load();
        await store.FlushAsync();

        Assert.True(store.ImportedFromR32);
        Assert.Null(store.Problem);
        Assert.Equal(@"C:\Program Files\Git\cmd\git.exe", settings.GitPath);
        Assert.Equal(2, settings.Recent.Count);
        Assert.True(File.Exists(desktop));
        Assert.Equal(before, File.ReadAllBytes(r32));
        Assert.Equal(written, File.GetLastWriteTimeUtc(r32));

        // The second run reads the desktop file and does not import again.
        var again = new SettingsStore(new SettingsLocation(desktop, r32));
        Assert.Equal(2, again.Load().Recent.Count);
        Assert.False(again.ImportedFromR32);
    }

    [Fact]
    public void Missing_files_give_defaults_without_a_problem()
    {
        var store = new SettingsStore(new SettingsLocation(FilePath("none.json"), FilePath("also-none.json")));
        var settings = store.Load();
        Assert.Null(store.Problem);
        Assert.False(store.ImportedFromR32);
        Assert.False(store.IsReadOnly);
        Assert.Empty(settings.Recent);
        Assert.Equal(ThemePreference.System, settings.Theme);
    }

    // ------------------------------------------------------------------ round trip

    [Fact]
    public async Task R32_shaped_settings_round_trip_with_unknown_properties_and_normalised_keys()
    {
        var file = FilePath("settings.json");
        File.WriteAllText(file, R32Json);
        var store = new SettingsStore(new SettingsLocation(file));
        var settings = store.Load();

        Assert.Equal(GitAuthenticationKind.OpenSshKey, settings.RemoteAuthentications[0].Authentication.Kind);
        Assert.Equal(@"C:\keys\id", settings.RemoteAuthentications[0].Authentication.KeyPath);
        var key = Path.TrimEndingDirectorySeparator("C:/dev/orchard/.git/".Replace('/', Path.DirectorySeparatorChar));
        Assert.True(settings.AuthorByRepository.ContainsKey(key));
        if (OsInfo.Current != OsFamily.Linux)
            Assert.True(settings.AuthorByRepository.ContainsKey(key.ToUpperInvariant()));
        Assert.Equal(ThemePreference.System, settings.Theme);

        store.Update(s =>
        {
            s.Theme = ThemePreference.Dark;
            s.SidebarWidth = 400;
            s.Window = new WindowPlacement(10, 20, 1270, 810, true);
        });
        await store.FlushAsync();

        var json = JsonNode.Parse(File.ReadAllText(file))!.AsObject();
        Assert.Equal(2, (int)json["RemoteAuthentications"]![0]!["Authentication"]!["Kind"]!);     // number, as R32 writes it
        Assert.Equal("Dark", (string?)json["Theme"]);
        Assert.Equal("kept", (string?)json["FutureSetting"]!["Value"]);
        Assert.Equal("orchard", (string?)json["Recent"]![0]!["Alias"]);

        var reread = new SettingsStore(new SettingsLocation(file)).Load();
        Assert.Equal(ThemePreference.Dark, reread.Theme);
        Assert.Equal(new WindowPlacement(10, 20, 1270, 810, true), reread.Window);
        Assert.Equal(400, reread.SidebarWidth);
        Assert.True(reread.Extra!.ContainsKey("FutureSetting"));
        Assert.Equal("Alex Morgan", reread.DefaultAuthorName);
        Assert.Single(reread.AuthorProfiles);
    }

    [Theory]
    [InlineData("\"Purple\"")]
    [InlineData("3")]
    [InlineData("null")]
    public void Unknown_theme_values_read_as_system(string value)
    {
        var file = FilePath("settings.json");
        File.WriteAllText(file, $$"""{"Theme":{{value}},"Recent":[]}""");
        var store = new SettingsStore(new SettingsLocation(file));
        Assert.Equal(ThemePreference.System, store.Load().Theme);
        Assert.Null(store.Problem);
    }

    [Fact]
    public void Clone_is_deep()
    {
        var settings = new AppSettings { GitPath = "git" };
        settings.Recent.Add(new RecentRepository("c", "m", "k"));
        var copy = settings.Clone();
        copy.Recent.Clear();
        copy.GitPath = "other";
        Assert.Single(settings.Recent);
        Assert.Equal("git", settings.GitPath);
    }

    // ------------------------------------------------------------------ atomic writes

    [Fact]
    public async Task Concurrent_updates_leave_only_the_latest_snapshot_and_no_temp_files()
    {
        var file = FilePath("settings.json");
        var store = new SettingsStore(new SettingsLocation(file));
        store.Load();
        var stop = false;
        var reads = 0;
        var reader = Task.Run(() =>
        {
            // Readers never see a partial file.
            while (!Volatile.Read(ref stop))
            {
                try
                {
                    using var stream = new FileStream(file, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
                    using var text = new StreamReader(stream);
                    Assert.NotNull(JsonNode.Parse(text.ReadToEnd()));
                    reads++;
                }
                catch (FileNotFoundException) { }
                catch (UnauthorizedAccessException) { }   // Windows: the file is being replaced at this instant
                catch (IOException) { }
            }
        }, TestContext.Current.CancellationToken);

        for (var index = 0; index < 200; index++)
        {
            var value = index;
            store.Update(s => s.GitPath = $"git-{value}");
            if (index % 20 == 0)
                await Task.Yield();
        }
        await store.FlushAsync();
        Volatile.Write(ref stop, true);
        await reader;

        Assert.Equal("git-199", new SettingsStore(new SettingsLocation(file)).Load().GitPath);
        Assert.Empty(Directory.GetFiles(_root, "*.tmp"));
        Assert.Null(store.Problem);
    }

    // ------------------------------------------------------------------ damaged and unreadable files

    [Fact]
    public async Task Corrupt_file_is_preserved_and_reported_then_a_fresh_file_is_saved()
    {
        var file = FilePath("desktop-settings.json");
        var r32 = FilePath("settings.json");
        File.WriteAllText(r32, R32Json);
        const string damaged = "{\"Recent\": [ {\"CommonDirectory\": ";
        File.WriteAllText(file, damaged);
        var time = new FixedTime(new DateTimeOffset(2026, 12, 5, 13, 14, 15, TimeSpan.Zero));

        var store = new SettingsStore(new SettingsLocation(file, r32), time);
        var settings = store.Load();

        var preserved = FilePath("desktop-settings.json.corrupt-20261205T131415Z");
        Assert.NotNull(store.Problem);
        Assert.Equal(preserved, store.Problem!.PreservedPath);
        Assert.Contains(preserved, store.Problem.Message);
        Assert.Equal(damaged, File.ReadAllText(preserved));
        Assert.False(store.ImportedFromR32);                  // the user already had desktop settings
        Assert.Empty(settings.Recent);
        Assert.False(store.IsReadOnly);

        store.Update(s => s.GitPath = "fresh");
        await store.FlushAsync();
        Assert.Equal("fresh", new SettingsStore(new SettingsLocation(file)).Load().GitPath);
        Assert.Equal(damaged, File.ReadAllText(preserved));

        // A second damaged file at the same second gets a counter suffix instead of replacing the first.
        File.WriteAllText(file, "[1, 2]");
        var second = new SettingsStore(new SettingsLocation(file), time);
        second.Load();
        Assert.Equal(preserved + "-2", second.Problem!.PreservedPath);
        Assert.Equal("[1, 2]", File.ReadAllText(preserved + "-2"));
    }

    [Fact]
    public void Null_root_counts_as_corrupt()
    {
        var file = FilePath("settings.json");
        File.WriteAllText(file, "null");
        var store = new SettingsStore(new SettingsLocation(file));
        store.Load();
        Assert.NotNull(store.Problem?.PreservedPath);
        Assert.False(File.Exists(file));
    }

    [Fact]
    public async Task Unreadable_file_makes_the_store_read_only()
    {
        if (!OperatingSystem.IsWindows())
            return;   // FileShare.None is advisory outside Windows
        var file = FilePath("settings.json");
        File.WriteAllText(file, "{\"GitPath\":\"original\"}");
        SettingsStore store;
        using (new FileStream(file, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
        {
            store = new SettingsStore(new SettingsLocation(file));
            store.Load();
        }
        Assert.True(store.IsReadOnly);
        Assert.NotNull(store.Problem);
        Assert.Null(store.Problem!.PreservedPath);

        var changed = 0;
        store.Changed += () => changed++;
        store.Update(s => s.GitPath = "changed");
        await store.FlushAsync();
        Assert.Equal(1, changed);
        Assert.Equal("changed", store.Current.GitPath);
        Assert.Equal("{\"GitPath\":\"original\"}", File.ReadAllText(file));
    }

    // ------------------------------------------------------------------ registry

    [Fact]
    public async Task RememberRecent_follows_r32_rules()
    {
        var file = FilePath("settings.json");
        var store = new SettingsStore(new SettingsLocation(file));
        store.Load();

        for (var index = 0; index < 25; index++)
            Assert.True(store.RememberRecent(Location($"repo{index}"), Main($"repo{index}")));
        Assert.Equal(SettingsStore.RecentLimit, store.Current.Recent.Count);
        Assert.Equal(Common("repo24"), store.Current.Recent[0].CommonDirectory);
        Assert.DoesNotContain(store.Current.Recent, entry => entry.CommonDirectory == Common("repo4"));

        // Alias is kept and the entry moves to the front (one entry per common directory).
        store.Update(s => s.Recent[5] = s.Recent[5] with { Alias = "favourite" });
        var target = store.Current.Recent[5].CommonDirectory;
        var name = Path.GetFileName(Path.GetDirectoryName(target))!;
        Assert.True(store.RememberRecent(Location(name, checkout: Path.Combine(_root, "wt-" + name)), Main(name)));
        Assert.Equal("favourite", store.Current.Recent[0].Alias);
        Assert.Equal(Path.Combine(_root, "wt-" + name), store.Current.Recent[0].CheckoutPath);
        Assert.Single(store.Current.Recent, entry => entry.CommonDirectory == target);
        Assert.Equal(SettingsStore.RecentLimit, store.Current.Recent.Count);

        // Identical front entry: no change, nothing saved.
        var changed = 0;
        store.Changed += () => changed++;
        Assert.False(store.RememberRecent(Location(name, checkout: Path.Combine(_root, "wt-" + name)), Main(name)));
        Assert.Equal(0, changed);

        // An empty main path keeps the saved one.
        Assert.True(store.RememberRecent(Location(name), ""));
        Assert.Equal(Main(name), store.Current.Recent[0].MainPath);

        Assert.True(store.RemoveRecent(target.ToUpperInvariant() is var upper && OsInfo.Current != OsFamily.Linux ? upper : target));
        Assert.DoesNotContain(store.Current.Recent, entry => entry.CommonDirectory == target);
        Assert.False(store.RemoveRecent(target));

        await store.FlushAsync();
        Assert.Equal(19, new SettingsStore(new SettingsLocation(file)).Load().Recent.Count);
    }

    private string Main(string name) => Path.Combine(_root, name);
    private string Common(string name) => Path.Combine(_root, name, ".git");

    private RepositoryLocation Location(string name, string? checkout = null) =>
        new(Common(name), Common(name), checkout ?? Main(name), false);

    private sealed class FixedTime(DateTimeOffset now) : TimeProvider
    {
        public override DateTimeOffset GetUtcNow() => now;
    }

    private const string R32Json = """
        {
          "GitPath": "C:\\Program Files\\Git\\cmd\\git.exe",
          "EditorPath": null,
          "DefaultAuthorName": "Alex Morgan",
          "DefaultAuthorEmail": "alex@example.invalid",
          "AuthorProfiles": [ { "Name": "Alex Morgan", "Email": "alex@example.invalid", "IsComplete": true } ],
          "AuthorByRepository": { "C:/dev/orchard/.git/": { "Name": "Alex", "Email": "a@example.invalid", "IsComplete": true } },
          "RemoteAuthentications": [
            { "CommonDirectory": "C:\\dev\\orchard\\.git", "Remote": "origin",
              "Authentication": { "Kind": 2, "ClientPath": "C:\\Windows\\System32\\OpenSSH\\ssh.exe", "KeyPath": "C:\\keys\\id" } },
            { "CommonDirectory": "C:\\dev\\orchard\\.git", "Remote": "mirror",
              "Authentication": { "Kind": 1, "ClientPath": null, "KeyPath": null } }
          ],
          "Recent": [
            { "CommonDirectory": "C:\\dev\\orchard\\.git", "MainPath": "C:\\dev\\orchard", "CheckoutPath": "C:\\dev\\orchard", "Alias": "orchard", "Caption": "orchard" },
            { "CommonDirectory": "C:\\dev\\other\\.git", "MainPath": "C:\\dev\\other", "CheckoutPath": "C:\\dev\\other", "Alias": null, "Caption": "other" }
          ],
          "FutureSetting": { "Value": "kept" }
        }
        """;
}
