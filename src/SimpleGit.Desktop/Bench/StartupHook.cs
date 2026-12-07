// A no-op .NET startup hook. The simplegit-bench runner requires a --hook assembly (its WPF probe for R32);
// the prototype drives and traces itself, so its own assembly can be passed as a hook that does nothing.
internal static class StartupHook
{
    public static void Initialize() { }
}
