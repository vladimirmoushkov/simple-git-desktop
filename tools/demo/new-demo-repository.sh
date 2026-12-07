#!/bin/sh
# Creates the demo repository the README screenshots are rendered from: a small "orchard" service with a remote,
# a history by three fictional authors, two linked worktrees, one unpushed commit, a stash, and staged and unstaged edits.
# Code lines stay within 49 characters so that both side-by-side panes show them whole at 1270 px.
#
#   tools/demo/new-demo-repository.sh <parent-folder> [<remote-folder>]
#
# Then render it headlessly (no window is shown):
#   dotnet run --project src/SimpleGit.Desktop -c Release -- --shots <out> --repo <parent-folder>/orchard-heatwave
#
# Everything it writes is below the two folders it is given; it refuses to run if any target exists.
set -eu

parent=${1:?usage: new-demo-repository.sh <parent-folder> [<remote-folder>]}
remote_parent=${2:-$parent}
main="$parent/orchard"
heat="$parent/orchard-heatwave"
hotfix="$parent/orchard-hotfix"
origin="$remote_parent/orchard-origin.git"
for path in "$main" "$heat" "$hotfix" "$origin"; do
    [ ! -e "$path" ] || { echo "already exists: $path" >&2; exit 1; }
done

now=$(date +%s)
at() { # at <days ago> <hours ago>: an ISO date relative to now, so the app shows natural ages
    secs=$(( now - $1 * 86400 - $2 * 3600 ))
    date -u -d "@$secs" +%Y-%m-%dT%H:%M:%SZ 2>/dev/null || date -u -r "$secs" +%Y-%m-%dT%H:%M:%SZ
}
repo=$main
commit() { # commit <author name> <email> <date> <message>, in $repo
    git -C "$repo" add -A
    GIT_AUTHOR_NAME=$1 GIT_AUTHOR_EMAIL=$2 GIT_AUTHOR_DATE=$3 \
    GIT_COMMITTER_NAME=$1 GIT_COMMITTER_EMAIL=$2 GIT_COMMITTER_DATE=$3 \
        git -C "$repo" commit -q -m "$4"
}
put() { mkdir -p "$(dirname "$1")"; cat >"$1"; }
edit() { perl -0pi -e "$2" "$1"; } # edit <file> <perl substitution>
alex="Alex Morgan"; alex_mail=alex@example.com
mira="Mira Okafor"; mira_mail=mira@example.com
sam="Sam Lee"; sam_mail=sam@example.com

mkdir -p "$main" "$(dirname "$origin")"
git init -q -b main "$main"
git -C "$main" config user.name "$alex"
git -C "$main" config user.email "$alex_mail"
git -C "$main" config core.autocrlf false

put "$main/README.md" <<'EOF'
# Orchard

Orchard waters fruit trees zone by zone. It reads soil moisture, checks the forecast,
and opens each valve for as long as the zone needs.
EOF
printf 'bin/\nobj/\n' >"$main/.gitignore"
commit "$alex" "$alex_mail" "$(at 24 5)" "Initial commit"

put "$main/src/Orchard/Orchard.csproj" <<'EOF'
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <TargetFramework>net10.0</TargetFramework>
    <Version>1.3.0</Version>
  </PropertyGroup>
</Project>
EOF
put "$main/src/Orchard/IrrigationScheduler.cs" <<'EOF'
namespace Orchard;

/// <summary>One valve run per zone.</summary>
public sealed class IrrigationScheduler(
    ISoilSensor soil)
{
    const double Target = 0.32;
    static readonly TimeSpan Max = Minutes(25);

    public ValveRun? Plan(Zone zone)
    {
        var moisture = soil.Read(zone);
        if (moisture >= Target)
            return null;

        var deficit = Target - moisture;
        var minutes = Math.Min(
            deficit * zone.MinutesPerPoint,
            Max.TotalMinutes);
        return new(zone.Id, Minutes(minutes));
    }

    static TimeSpan Minutes(double value) =>
        TimeSpan.FromMinutes(value);
}
EOF
put "$main/src/Orchard/Zone.cs" <<'EOF'
namespace Orchard;

public sealed record Zone(
    string Id,
    string SensorId,
    double MinutesPerPoint,
    int TreeAgeYears);

public sealed record ValveRun(
    string ZoneId,
    TimeSpan Duration);
EOF
commit "$mira" "$mira_mail" "$(at 21 2)" "Add the irrigation scheduler"

put "$main/src/Orchard/Sensors/SoilSensor.cs" <<'EOF'
namespace Orchard.Sensors;

/// <summary>Soil moisture (0–1) from the bus.</summary>
public sealed class SoilSensor(ISensorBus bus)
    : ISoilSensor
{
    public double Read(Zone zone)
    {
        var raw = bus.Read(zone.SensorId, 0x04);
        return Math.Clamp(raw / 1000.0, 0, 1);
    }
}
EOF
commit "$mira" "$mira_mail" "$(at 19 6)" "Read soil moisture from the sensor bus"

put "$main/src/Orchard/Sensors/WeatherClient.cs" <<'EOF'
namespace Orchard.Sensors;

/// <summary>The 24-hour forecast, kept 30 minutes.</summary>
public sealed class WeatherClient(HttpClient http)
    : IWeatherClient
{
    static readonly TimeSpan CacheFor =
        TimeSpan.FromMinutes(30);
    (DateTimeOffset At, Forecast Value)? _cached;

    public async Task<Forecast> ReadAsync(
        CancellationToken token)
    {
        var now = DateTimeOffset.UtcNow;
        if (_cached is { } c && now - c.At < CacheFor)
            return c.Value;

        var forecast = await http
            .GetFromJsonAsync<Forecast>("24h", token);
        _cached = (now, forecast!);
        return forecast!;
    }
}

public sealed record Forecast(
    double RainMm,
    double MaxCelsius);
EOF
commit "$sam" "$sam_mail" "$(at 16 3)" "Add the weather client with a forecast cache"

edit "$main/src/Orchard/IrrigationScheduler.cs" 's/    public ValveRun\? Plan\(Zone zone\)\n    \{\n/    public ValveRun? Plan(\n        Zone zone, Forecast forecast)\n    {\n        if (forecast.RainMm >= 4)\n            return null; \/\/ the rain does it\n\n/'
commit "$alex" "$alex_mail" "$(at 13 4)" "Skip watering when rain is forecast"

put "$main/tests/Orchard.Tests/IrrigationSchedulerTests.cs" <<'EOF'
namespace Orchard.Tests;

public class IrrigationSchedulerTests
{
    [Fact]
    public void A_wet_zone_is_not_watered() =>
        Assert.Null(Plan(moisture: 0.40, rain: 0));

    [Fact]
    public void A_dry_zone_runs_longer() =>
        Assert.Equal(12, Plan(0.22, 0)!.Minutes);

    [Fact]
    public void Rain_skips_the_zone() =>
        Assert.Null(Plan(moisture: 0.10, rain: 6));
}
EOF
commit "$sam" "$sam_mail" "$(at 11 7)" "Add scheduler tests"

put "$main/docs/zones.md" <<'EOF'
# Zones

| Zone | Trees | Sensor | Minutes per point |
| --- | --- | --- | ---: |
| apples-north | 18 Braeburn | soil-01 | 120 |
| apples-south | 22 Gala | soil-02 | 120 |
| pears | 12 Conference | soil-03 | 95 |
| young-cherries | 9 Lapins, planted this spring | soil-04 | 140 |
EOF
commit "$mira" "$mira_mail" "$(at 9 2)" "Document the zone layout"

put "$main/src/Orchard/RetryPolicy.cs" <<'EOF'
namespace Orchard;

/// <summary>Retries a read that timed out:
/// 200, 400 and 800 ms, then gives up.</summary>
public static class RetryPolicy
{
    public static async Task<T> RunAsync<T>(
        Func<CancellationToken, Task<T>> read,
        CancellationToken token)
    {
        var delay = TimeSpan.FromMilliseconds(200);
        for (var attempt = 1; ; attempt++)
        {
            try
            {
                return await read(token);
            }
            catch (TimeoutException) when (attempt < 4)
            {
                await Task.Delay(delay, token);
                delay *= 2;
            }
        }
    }
}
EOF
commit "$alex" "$alex_mail" "$(at 6 5)" "Retry sensor reads with backoff"

edit "$main/src/Orchard/IrrigationScheduler.cs" 's/    ISoilSensor soil\)/    ISoilSensor soil,\n    ILogger log)/; s/(            Max.TotalMinutes\);\n)/$1        log.Info(\$"{zone.Id}: {minutes:0} min");\n/'
commit "$sam" "$sam_mail" "$(at 4 3)" "Log each zone's run time"

edit "$main/src/Orchard/Orchard.csproj" 's/1\.3\.0/1.4.0/'
commit "$alex" "$alex_mail" "$(at 3 6)" "Release 1.4.0"

# The remote, with main and a hotfix branch pushed.
git init -q --bare -b main "$origin"
git -C "$main" remote add origin "$origin"
git -C "$main" push -q -u origin main
git -C "$main" branch hotfix/sensor-timeout
git -C "$main" push -q -u origin hotfix/sensor-timeout

# feature/heat-wave in its own worktree: one pushed commit and one that is not pushed yet.
git -C "$main" worktree add -q -b feature/heat-wave "$heat" main
repo=$heat
edit "$heat/src/Orchard/Sensors/WeatherClient.cs" 's/    double MaxCelsius\);/    double MaxCelsius)\n{\n    public bool IsHot => MaxCelsius >= 30;\n}/'
edit "$heat/src/Orchard/Zone.cs" 's/    int TreeAgeYears\);/    int TreeAgeYears)\n{\n    public bool IsYoung => TreeAgeYears <= 3;\n}/'
commit "$mira" "$mira_mail" "$(at 2 4)" "Add the heat-wave rule"
git -C "$heat" push -q -u origin feature/heat-wave
edit "$heat/src/Orchard/IrrigationScheduler.cs" 's/    ISoilSensor soil,\n    ILogger log\)/    ISoilSensor soil,\n    IEveningQueue evening,\n    ILogger log)/; s/(    static readonly TimeSpan Max = Minutes\(25\);\n)/$1    static readonly TimeSpan Late = Minutes(8);\n/; s/(        log.Info\(\$"\{zone.Id\}: \{minutes:0\} min"\);\n)/$1        if (forecast.IsHot && zone.IsYoung)\n            evening.Add(zone.Id, Late);\n/'
commit "$alex" "$alex_mail" "$(at 0 3)" "Water young trees twice on hot days"

# An idea set aside on feature/heat-wave, so the stash row reads "1 from this branch".
edit "$heat/src/Orchard/Zone.cs" 's/TreeAgeYears <= 3;/TreeAgeYears <= 4;/'
GIT_COMMITTER_DATE="$(at 0 2)" GIT_AUTHOR_DATE="$(at 0 2)" \
    git -C "$heat" stash push -q -m "Count four-year-old trees as young"

# Uncommitted work in the heat-wave worktree: staged and unstaged.
edit "$heat/src/Orchard/IrrigationScheduler.cs" 's/        if \(moisture >= Target\)\n            return null;\n\n        var deficit = Target - moisture;/        var target = TargetFor(forecast);\n        if (moisture >= target)\n            return null;\n\n        var deficit = target - moisture;/; s/(    static TimeSpan Minutes)/    static double TargetFor(Forecast forecast) =>\n        forecast.IsHot ? 0.36 : Target;\n\n$1/'
edit "$heat/src/Orchard/RetryPolicy.cs" 's/200, 400 and 800 ms, then gives up/200, 400, 800 and 1,600 ms, then gives up/; s/when \(attempt < 4\)/when (attempt < 5)/'
put "$heat/tests/Orchard.Tests/HeatWaveTests.cs" <<'EOF'
namespace Orchard.Tests;

public class HeatWaveTests
{
    [Theory]
    [InlineData(29.9, false)]
    [InlineData(30.0, true)]
    public void Hot_from_thirty_degrees(
        double max, bool hot) =>
        Assert.Equal(hot, new Forecast(0, max).IsHot);
}
EOF
edit "$heat/src/Orchard/Sensors/WeatherClient.cs" 's/kept 30 minutes/kept 15 minutes/; s/TimeSpan.FromMinutes\(30\)/TimeSpan.FromMinutes(15)/'
edit "$heat/docs/zones.md" 's/\| 9 Lapins, planted this spring \|/| 9 Lapins, planted this spring; evening run on hot days |/'
edit "$heat/README.md" 's/as long as the zone needs\./as long as the zone needs. On hot days young trees\nget a second run in the evening./'
git -C "$heat" add README.md docs/zones.md tests/Orchard.Tests/HeatWaveTests.cs src/Orchard/Sensors/WeatherClient.cs
put "$heat/docs/heat-wave.md" <<'EOF'
# Heat waves

From 30 °C the target moisture rises from 32 % to 36 %, and trees up to three years old
get a second, eight-minute run in the evening.
EOF

# A locked hotfix worktree.
git -C "$main" worktree add -q "$hotfix" hotfix/sensor-timeout
git -C "$main" worktree lock --reason "Waiting for the field test" "$hotfix"

echo "demo repository ready: $heat"
