using Avalonia;
using Avalonia.Styling;
using Avalonia.Threading;
using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Desktop.Platform;

/// <summary>
/// Applies the theme choice to the application. With <see cref="ThemePreference.System"/> the requested variant is
/// <see cref="ThemeVariant.Default"/>, so Avalonia follows the OS live (Windows registry/UISettings, macOS appearance,
/// the freedesktop portal on Linux). <see cref="Changed"/> is raised on the UI thread, once per effective change.
/// Create on the UI thread after the application is initialised.
/// </summary>
public sealed class ThemeService : IThemeService
{
    private readonly Application _application;
    private ThemePreference _preference;
    private bool _isDark;

    public ThemeService(ThemePreference preference = ThemePreference.System)
    {
        _application = Application.Current ?? throw new InvalidOperationException("The application is not initialised.");
        _preference = preference;
        Apply();
        _isDark = ReadIsDark();
        _application.ActualThemeVariantChanged += (_, _) => Update(force: false);
        if (_application.PlatformSettings is { } platform)
            platform.ColorValuesChanged += (_, _) => Dispatcher.UIThread.Post(() => Update(force: false));
    }

    public ThemePreference Preference
    {
        get => _preference;
        set
        {
            if (_preference == value)
                return;
            _preference = value;
            Apply();
            Update(force: true);
        }
    }

    public bool IsDark => _isDark;

    public event Action? Changed;

    private void Apply() => _application.RequestedThemeVariant = _preference switch
    {
        ThemePreference.Light => ThemeVariant.Light,
        ThemePreference.Dark => ThemeVariant.Dark,
        _ => ThemeVariant.Default
    };

    private bool ReadIsDark()
    {
        var actual = _application.ActualThemeVariant;
        if (actual == ThemeVariant.Dark)
            return true;
        if (actual == ThemeVariant.Light)
            return false;
        return _application.PlatformSettings?.GetColorValues().ThemeVariant == Avalonia.Platform.PlatformThemeVariant.Dark;
    }

    private void Update(bool force)
    {
        var dark = ReadIsDark();
        if (dark == _isDark && !force)
            return;
        _isDark = dark;
        Changed?.Invoke();
    }
}
