namespace GitWorktreeClient.Core.Tests;

/// <summary>The per-repository status route choice (RouteSelector).</summary>
public sealed class RouteSelectorTests
{
    [Fact]
    public void A_slow_first_native_read_is_a_warm_up_and_the_next_read_measures_native_again()
    {
        var routes = new RouteSelector(nativeFastEnoughMs: 50);
        Assert.True(routes.PreferNative("r"));
        routes.Record("r", native: true, 900); // cold: library load, index cache, JIT, startup contention
        Assert.True(routes.PreferNative("r")); // measured again instead of switching to a process start
        routes.Record("r", native: true, 40);
        Assert.Equal(40, routes.Snapshot("r").Native); // replaced, not blended with the warm-up
        for (var read = 0; read < 40; read++)
            Assert.True(routes.PreferNative("r")); // fast enough: Git's status is never started
    }

    [Fact]
    public void A_native_route_that_stays_slow_is_compared_with_git_after_the_warm_up()
    {
        var routes = new RouteSelector(nativeFastEnoughMs: 50);
        routes.Record("r", native: true, 900);
        Assert.True(routes.PreferNative("r"));
        routes.Record("r", native: true, 400);
        Assert.False(routes.PreferNative("r")); // no Git timing yet: measure it
        routes.Record("r", native: false, 100);
        Assert.False(routes.PreferNative("r")); // Git is cheaper
    }

    [Fact]
    public void A_declined_native_read_is_not_retried_as_a_warm_up()
    {
        var routes = new RouteSelector(nativeFastEnoughMs: 50);
        routes.Record("r", native: true, double.PositiveInfinity);
        Assert.False(routes.PreferNative("r"));
    }
}
