using System.ComponentModel;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Templates;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Markup.Xaml;
using Avalonia.Threading;
using Avalonia.VisualTree;
using GitWorktreeClient.Workspace.Dialogs;

namespace GitWorktreeClient.Desktop.Views.Dialogs;

/// <summary>
/// Views for feature dialogs whose body is not the generic form. Register once, e.g. in the view's static
/// constructor or at startup: <c>DialogViews.Register&lt;CloneDialog&gt;(() =&gt; new CloneDialogView());</c>
/// The view's DataContext is the dialog view-model; the host provides title, footer, focus and keys.
/// </summary>
public static class DialogViews
{
    private static readonly Dictionary<Type, Func<Control>> Views = [];

    public static void Register<TDialog>(Func<Control> create) where TDialog : DialogViewModel => Views[typeof(TDialog)] = create;

    private static readonly Dictionary<Type, Func<FormField, Control>> Fields = [];

    /// <summary>A view for a feature's own <see cref="FormField"/> type inside any form dialog (built per field).</summary>
    public static void RegisterField<TField>(Func<TField, Control> create) where TField : FormField =>
        Fields[typeof(TField)] = field => create((TField)field);

    internal sealed class Locator : IDataTemplate
    {
        public bool Match(object? data) =>
            data != null && (Find(data.GetType()) != null || data is FormField field && Fields.ContainsKey(field.GetType()));

        public Control? Build(object? data) => data is FormField field && Fields.TryGetValue(field.GetType(), out var view)
            ? view(field)
            : data != null ? Find(data.GetType())?.Invoke() : null;

        private static Func<Control>? Find(Type type)
        {
            for (var current = type; current != null && current != typeof(object); current = current.BaseType)
                if (Views.TryGetValue(current, out var create))
                    return create;
            return null;
        }
    }
}

/// <summary>
/// Renders <see cref="DialogService.Current"/> over a scrim: focus moves in (to Cancel for a destructive
/// confirmation, else to the first field or the primary button) and is trapped (Tab cycles); Esc cancels; Enter runs
/// the default action unless focus is in a multi-line field or on a button; focus returns to the invoking control.
/// </summary>
public sealed partial class DialogHost : UserControl
{
    private DialogService? _service;
    private IInputElement? _returnFocus;
    private DialogViewModel? _shown;
    private readonly Dictionary<DialogViewModel, IInputElement?> _coveredFocus = [];

    public DialogHost()
    {
        InitializeComponent();
        Body.ScrollChanged += (_, _) => HeaderLine.Opacity = Body.Offset.Y > 0.5 ? 1 : 0;
        DataTemplates.Insert(0, new DialogViews.Locator());
        Surface.AddHandler(KeyDownEvent, OnKeyDown);
        // Clicks on the scrim do nothing (no light dismiss: a half-filled form must not vanish).
        Scrim.PointerPressed += (_, e) => e.Handled = true;
    }

    public void Attach(DialogService service)
    {
        _service = service;
        DataContext = service;
        service.PropertyChanged += OnServiceChanged;
    }

    private void OnServiceChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (e.PropertyName != nameof(DialogService.Current) || _service == null)
            return;
        var next = _service.Current;
        var focused = TopLevel.GetTopLevel(this)?.FocusManager?.GetFocusedElement();
        if (_shown == null && next != null)
            _returnFocus = focused;
        else if (_shown is { IsClosed: false } covered && next != null)
            _coveredFocus[covered] = focused;      // a dialog opened over this one (DialogService.ShowOverAsync)
        _shown = next;
        if (next != null && _coveredFocus.Remove(next, out var previous))
            Dispatcher.UIThread.Post(() =>
            {
                if (previous is InputElement { IsEffectivelyVisible: true, IsEffectivelyEnabled: true } element && element.IsAttachedToVisualTree())
                    element.Focus(NavigationMethod.Tab);
                else
                    FocusInitial(next);
            }, DispatcherPriority.Loaded);
        else if (next != null)
            Dispatcher.UIThread.Post(() => FocusInitial(next), DispatcherPriority.Loaded);
        else
        {
            var target = _returnFocus;
            _returnFocus = null;
            Dispatcher.UIThread.Post(() =>
            {
                if (target is InputElement { IsEffectivelyVisible: true, IsEffectivelyEnabled: true } element &&
                    element.IsAttachedToVisualTree())
                    element.Focus(NavigationMethod.Tab);
            }, DispatcherPriority.Loaded);
        }
    }

    private void FocusInitial(DialogViewModel dialog)
    {
        if (!ReferenceEquals(_service?.Current, dialog))
            return;
        if (dialog.Default == DialogDefault.Cancel)
        {
            CancelButton.Focus(NavigationMethod.Tab);
            return;
        }
        var field = Body.GetVisualDescendants().OfType<InputElement>()
            .FirstOrDefault(element => element is TextBox or ComboBox or CheckBox && element.IsEffectivelyEnabled && element.IsEffectivelyVisible);
        if (field != null)
            field.Focus(NavigationMethod.Tab);
        else if (PrimaryButton.IsEffectivelyEnabled)
            PrimaryButton.Focus(NavigationMethod.Tab);
        else
            CancelButton.Focus(NavigationMethod.Tab);
    }

    private void OnKeyDown(object? sender, KeyEventArgs e)
    {
        if (_service?.Current is not { } dialog || e.Handled)
            return;
        switch (e.Key)
        {
            case Key.Escape:
                e.Handled = true;
                dialog.Cancel();
                break;
            case Key.Enter when e.KeyModifiers == KeyModifiers.None:
                if (e.Source is TextBox { AcceptsReturn: true } || e.Source is Visual source &&
                    source.FindAncestorOfType<Button>(includeSelf: true) != null)
                    return;
                e.Handled = true;
                dialog.ActivateDefault();
                break;
        }
    }
}
