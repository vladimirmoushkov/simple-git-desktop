using System.Windows;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Threading;
using Microsoft.Win32;

namespace GitWorktreeClient.App;

public partial class App : Application
{
    internal static bool IsDark { get; private set; }
    internal static event Action? PaletteChanged;
    private bool _workspaceThemeLoaded;
    private HwndSourceHook? _paletteMessageHook;
    private DispatcherOperation? _paletteRefresh;

    protected override async void OnStartup(StartupEventArgs e)
    {
        base.OnStartup(e);
        var renderPreference = RenderOptions.ProcessRenderMode;
        var useSoftwareForShow = renderPreference != RenderMode.SoftwareOnly;
        MainWindow window;
        try
        {
            // Avoid waiting for hardware rendering during the first native show.
            if (useSoftwareForShow)
                RenderOptions.ProcessRenderMode = RenderMode.SoftwareOnly;
            window = new MainWindow(e.Args.FirstOrDefault());
            MainWindow = window;
            window.SourceInitialized += OnMainWindowSourceInitialized;
            window.Show();
        }
        finally
        {
            if (useSoftwareForShow)
                RenderOptions.ProcessRenderMode = renderPreference;
        }

        // WPF can raise Loaded inside the native show and resize sequence.
        await window.LoadWorkspaceAsync();
    }

    internal void InitializeWorkspaceTheme()
    {
        if (_workspaceThemeLoaded)
            return;
        _workspaceThemeLoaded = true;
        Resources.MergedDictionaries.Add(new ResourceDictionary { Source = new Uri("/GitWorktreeClient;component/HeaderPickers.xaml", UriKind.Relative) });
        Resources.MergedDictionaries.Add(new ResourceDictionary { Source = new Uri("/GitWorktreeClient;component/WorkspaceControls.xaml", UriKind.Relative) });
        SetPalette();
    }

    private void OnMainWindowSourceInitialized(object? sender, EventArgs e)
    {
        var window = (Window)sender!;
        if (HwndSource.FromHwnd(new WindowInteropHelper(window).Handle) is { } source)
        {
            // Reuse the main window's message loop. HwndSource keeps its hooks weakly.
            _paletteMessageHook = OnPaletteMessage;
            source.AddHook(_paletteMessageHook);
        }
    }

    private nint OnPaletteMessage(nint hwnd, int message, nint wParam, nint lParam, ref bool handled)
    {
        const int WmSystemColorChange = 0x0015;
        const int WmSettingChange = 0x001A;
        const int WmThemeChanged = 0x031A;

        if (message is WmSystemColorChange or WmSettingChange or WmThemeChanged &&
            !Dispatcher.HasShutdownStarted && _paletteRefresh?.Status != DispatcherOperationStatus.Pending)
        {
            _paletteRefresh = Dispatcher.InvokeAsync(SetPalette, DispatcherPriority.Background);
        }

        return 0;
    }

    private void ReadThemePreference()
    {
        var preference = Registry.GetValue(@"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "AppsUseLightTheme", 1);
        IsDark = preference is 0;
    }

    private void SetPalette()
    {
        ReadThemePreference();
        ApplyPalette(IsDark);
    }

    internal void ApplyPalette(bool dark)
    {
        IsDark = dark;
        SetBrush("TitleSurface", "#161B2B", "#101421", SystemColors.ControlBrush);
        SetBrush("TitleText", "#F5F5FC", "#F5F5FC", SystemColors.ControlTextBrush);
        SetBrush("TitleMuted", "#C9CCDD", "#C2C7DB", SystemColors.ControlTextBrush);
        SetBrush("TitleHover", "#303A55", "#28324C", SystemColors.ControlBrush);
        SetBrush("TitleError", "#FFD2D9", "#FFC8D2", SystemColors.ControlTextBrush);
        SetBrush("TitleProgress", "#ABB8FF", "#ABB8FF", SystemColors.HighlightBrush);
        SetBrush("HeaderPickerSurface", "#35394F", "#2D2840", SystemColors.ControlBrush);
        SetBrush("HeaderPickerHover", "#444A67", "#3B3553", SystemColors.ControlBrush);
        SetBrush("HeaderPickerOpen", "#474D73", "#443B64", SystemColors.HighlightBrush);
        SetBrush("HeaderPickerEdge", "#8188AB", "#777194", SystemColors.ControlTextBrush);
        SetBrush("SyncSurface", "#F3F4FC", "#ECEEFA", SystemColors.HighlightBrush);
        SetBrush("SyncForeground", "#1B2238", "#1B2238", SystemColors.HighlightTextBrush);
        SetBrush("AppBackground", "#E8EDF6", "#292F3D", SystemColors.ControlBrush);
        SetBrush("AppPanel", "#F2F5FA", "#343D4E", SystemColors.WindowBrush);
        SetBrush("AppRaised", "#E9EDF7", "#414B5E", SystemColors.ControlBrush);
        SetBrush("AppLine", "#C4CCDE", "#556278", SystemColors.WindowTextBrush);
        SetBrush("WorkspaceSeam", "#8190AD", "#7787A9", SystemColors.WindowTextBrush);
        SetBrush("AppText", "#202638", "#F2F4FB", SystemColors.WindowTextBrush);
        SetBrush("AppMuted", "#4D576E", "#CDD3E4", SystemColors.WindowTextBrush);
        SetBrush("AppAccent", "#3D4B94", "#4957A4", SystemColors.HighlightBrush);
        SetBrush("CommitHover", "#495CB3", "#5368B5", SystemColors.HighlightBrush);
        SetBrush("AppActionText", "#F9FAFF", "#F9FAFF", SystemColors.HighlightTextBrush);
        SetBrush("AppActiveCaption", "#E0E6FF", "#E6EAFF", SystemColors.HighlightTextBrush);
        SetBrush("AppActiveEdge", "#4356A3", "#AAB7FF", SystemColors.HighlightBrush);
        SetBrush("AppFocus", "#3C4F9D", "#BDCAFF", SystemColors.WindowTextBrush);
        SetBrush("AppFocusOnActive", "#DBE2FF", "#E1E7FF", SystemColors.HighlightTextBrush);
        SetBrush("InputBand", "#E2E9F6", "#2B354C", SystemColors.ControlBrush);
        SetBrush("InputSurface", "#F9FAFC", "#404957", SystemColors.WindowBrush);
        SetBrush("InputHint", "#606B82", "#B0BBD2", SystemColors.WindowTextBrush);
        SetBrush("PickerBorder", "#727F9B", "#8392B3", SystemColors.WindowTextBrush);
        SetBrush("AppMenuSurface", "#F3F6FB", "#30394B", SystemColors.WindowBrush);
        SetBrush("AppSelection", "#405092", "#49578F", SystemColors.HighlightBrush);
        SetBrush("AppRowHover", "#EDF0FA", "#414B62", SystemColors.ControlBrush);
        SetBrush("AppStatus", "#E8EDF8", "#2C3546", SystemColors.ControlBrush);
        SetBrush("HistoryIcon", "#405CA8", "#B6C7FF", SystemColors.WindowTextBrush);
        SetBrush("HistoryActiveIcon", "#D1DFFF", "#D1DFFF", SystemColors.HighlightTextBrush);
        SetBrush("DiffScrollTrack", "#E4EAF4", "#293346", SystemColors.ControlBrush);
        SetBrush("DiffScrollThumb", "#6578A3", "#A0AED0", SystemColors.ControlTextBrush);
        SetBrush("DiffScrollThumbActive", "#475E8B", "#C5D0EF", SystemColors.HighlightBrush);
        SetBrush("AppError", "#913648", "#FFBDC8", SystemColors.WindowTextBrush);
        SetBrush("AppProgress", "#4B61B4", "#AABBFF", SystemColors.HighlightBrush);
        SetBrush("PatchAdded", "#DAF0EC", "#28474A", SystemColors.WindowBrush);
        SetBrush("PatchRemoved", "#FCE9ED", "#503743", SystemColors.WindowBrush);
        SetBrush("PatchHunk", "#EDEBFA", "#403D58", SystemColors.WindowBrush);
        SetBrush("PatchInlineAdded", "#A8D9D0", "#386561", SystemColors.HighlightBrush);
        SetBrush("PatchInlineRemoved", "#F7C8D2", "#785160", SystemColors.HighlightBrush);
        SetBrush("CodeComment", "#515A70", "#BAC4DC", SystemColors.WindowTextBrush);
        SetBrush("CodeConstant", "#78410E", "#F2C294", SystemColors.WindowTextBrush);
        SetBrush("CodeKeyword", "#63449B", "#DDC7FF", SystemColors.WindowTextBrush);
        SetBrush("CodeString", "#913649", "#FFC0CD", SystemColors.WindowTextBrush);
        SetBrush("CodeType", "#284D8B", "#BCD9FF", SystemColors.WindowTextBrush);
        PaletteChanged?.Invoke();
    }

    private void SetBrush(string key, string light, string dark, Brush highContrast)
    {
        if (SystemParameters.HighContrast)
        {
            Resources[key] = highContrast;
            return;
        }

        var brush = new SolidColorBrush((Color)ColorConverter.ConvertFromString(IsDark ? dark : light));
        brush.Freeze();
        Resources[key] = brush;
    }
}
