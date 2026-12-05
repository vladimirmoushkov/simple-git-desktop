using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Markup.Xaml;
using Avalonia.Threading;
using GitWorktreeClient.Desktop.Input;
using GitWorktreeClient.Workspace.Shell;

namespace GitWorktreeClient.Desktop.Views;

/// <summary>
/// The composer over <see cref="ComposerViewModel"/>: the message (Ctrl+Enter commits through the command), the
/// identity chip that opens the identity picker, Commit, and the unpushed-commit strip. Owner: changes feature.
/// </summary>
public sealed partial class ComposerView : UserControl
{
    private ComposerViewModel? _model;

    static ComposerView()
    {
        Dialogs.DialogViews.Register<Workspace.Workflow.CommitEditorDialog>(() => new Dialogs.CommitEditorView());
    }

    public ComposerView()
    {
        InitializeComponent();
        // Ctrl+Enter (Cmd+Enter on macOS) commits from the composer. The window's shortcut router looks the chord up by
        // Key.ToString(), which yields "Return" for Enter, so it does not match "Primary+Enter"; handle it here.
        AddHandler(KeyDownEvent, (_, e) =>
        {
            var primary = OperatingSystem.IsMacOS() ? KeyModifiers.Meta : KeyModifiers.Control;
            if (e.Handled || e.Key != Key.Enter || e.KeyModifiers != primary || CommandBinder.Resolve(this) is not { } commands)
                return;
            e.Handled = true;
            var commit = commands[Workspace.Commands.ChangesCommands.Commit];
            if (commit.CanExecute(null))
                _ = commit.ExecuteAsync();
        }, Avalonia.Interactivity.RoutingStrategies.Tunnel);
    }

    /// <summary>The open identity picker (shots and checks).</summary>
    public MenuFlyout? IdentityPicker { get; private set; }

    protected override void OnDataContextChanged(EventArgs e)
    {
        base.OnDataContextChanged(e);
        if (_model != null)
        {
            _model.IdentityPickerRequested -= ShowIdentityPicker;
            _model.FocusMessageRequested -= FocusMessage;
        }
        _model = DataContext as ComposerViewModel;
        if (_model != null)
        {
            _model.IdentityPickerRequested += ShowIdentityPicker;
            _model.FocusMessageRequested += FocusMessage;
        }
    }

    private void FocusMessage() => Dispatcher.UIThread.Post(() =>
    {
        if (MessageBox.IsEffectivelyVisible)
            MessageBox.Focus(NavigationMethod.Tab);
    }, DispatcherPriority.Loaded);

    /// <summary>
    /// Automatic (with what Git resolves to), App default, the saved profiles, then Edit identities… (the settings
    /// feature's command). The current choice is checked.
    /// </summary>
    public void ShowIdentityPicker()
    {
        if (_model == null)
            return;
        var flyout = new MenuFlyout { Placement = PlacementMode.TopEdgeAlignedLeft };
        foreach (var option in _model.IdentityOptions)
        {
            if (option.IsSeparator)
            {
                flyout.Items.Add(new Separator());
                continue;
            }
            var item = new MenuItem
            {
                Header = new StackPanel
                {
                    Spacing = 1,
                    Children =
                    {
                        new TextBlock { Text = option.Label },
                    }
                },
                ToggleType = option.IsCommand ? MenuItemToggleType.None : MenuItemToggleType.Radio,
                IsChecked = option.IsChecked,
                GroupName = option.IsCommand ? null : "identity"
            };
            if (option.Detail is { Length: > 0 } detail)
                ((StackPanel)item.Header).Children.Add(new TextBlock { Text = detail, Classes = { "caption" }, MaxWidth = 360, TextTrimming = Avalonia.Media.TextTrimming.CharacterEllipsis });
            Avalonia.Automation.AutomationProperties.SetName(item, option.Detail is { Length: > 0 } ? $"{option.Label}, {option.Detail}" : option.Label);
            if (option.CommandId is { } id)
                CommandBinder.SetCommand(item, id);
            else if (option.Choice is { } choice)
                item.Click += (_, _) => _model.Choose(choice);
            flyout.Items.Add(item);
        }
        IdentityPicker = flyout;
        flyout.Closed += (_, _) =>
        {
            if (ReferenceEquals(IdentityPicker, flyout))
                IdentityPicker = null;
        };
        flyout.ShowAt(IdentityChip);
    }
}
