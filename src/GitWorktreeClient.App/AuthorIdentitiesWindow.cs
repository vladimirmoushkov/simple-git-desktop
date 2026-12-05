using System.Collections.ObjectModel;
using System.Windows;
using System.Windows.Controls;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.App;

internal sealed class AuthorIdentitiesWindow : Window
{
    private sealed record Entry(GitIdentity? Original, GitIdentity Identity)
    {
        public string Caption => MainWindow.IdentityCaption(Identity);
    }

    private readonly ObservableCollection<Entry> _entries;
    private readonly ListBox _list = new() { MinHeight = 170, MaxHeight = 330, DisplayMemberPath = nameof(Entry.Caption) };

    internal AuthorIdentitiesWindow(Window owner, IReadOnlyList<GitIdentity> identities)
    {
        Owner = owner;
        Title = "Commit identities";
        Width = 490;
        SizeToContent = SizeToContent.Height;
        WindowStartupLocation = WindowStartupLocation.CenterOwner;
        ShowInTaskbar = false;
        ResizeMode = ResizeMode.NoResize;
        SetResourceReference(BackgroundProperty, "AppPanel");
        SetResourceReference(ForegroundProperty, "AppText");

        _entries = new ObservableCollection<Entry>(identities.Select(identity => new Entry(identity, identity)));
        _list.ItemsSource = _entries;
        _list.SetResourceReference(StyleProperty, "VirtualList");
        _list.SetResourceReference(ListBox.ItemContainerStyleProperty, "CompactRow");
        System.Windows.Automation.AutomationProperties.SetName(_list, "Commit identity profiles");

        var panel = new StackPanel { Margin = new Thickness(18) };
        Content = panel;
        panel.Children.Add(_list);
        var actions = new DockPanel { Margin = new Thickness(0, 10, 0, 0) };
        panel.Children.Add(actions);
        var close = new StackPanel { Orientation = Orientation.Horizontal };
        DockPanel.SetDock(close, Dock.Right);
        actions.Children.Add(close);
        var save = Button("_Save", close, (_, _) => DialogResult = true);
        save.IsDefault = true;
        var cancel = Button("Cancel", close, (_, _) => DialogResult = false);
        cancel.IsCancel = true;
        var editActions = new StackPanel { Orientation = Orientation.Horizontal };
        actions.Children.Add(editActions);
        Button("_Add…", editActions, (_, _) => Edit(null));
        var edit = Button("_Edit…", editActions, (_, _) => Edit(_list.SelectedItem as Entry));
        var remove = Button("_Remove", editActions, (_, _) => RemoveSelected());
        _list.SelectionChanged += (_, _) => edit.IsEnabled = remove.IsEnabled = _list.SelectedItem is Entry;
        _list.MouseDoubleClick += (_, _) => { if (_list.SelectedItem is Entry entry) Edit(entry); };
        _list.SelectedIndex = _entries.Count == 0 ? -1 : 0;
        edit.IsEnabled = remove.IsEnabled = _list.SelectedItem is Entry;
    }

    internal IReadOnlyList<GitIdentity> Identities => _entries.Select(entry => entry.Identity).ToArray();

    internal GitIdentity? UpdatedIdentity(GitIdentity identity) =>
        _entries.FirstOrDefault(entry => entry.Original == identity)?.Identity;

    private static Button Button(string text, Panel parent, RoutedEventHandler action)
    {
        var button = new Button { Content = text };
        button.SetResourceReference(StyleProperty, "CommandButton");
        button.Click += action;
        parent.Children.Add(button);
        return button;
    }

    private void Edit(Entry? prior)
    {
        var result = ClientDialogs.Prompt(this, prior == null ? "Add identity" : "Edit identity", "", "Apply",
            new FormField("_Name", prior?.Identity.Name ?? ""), new FormField("_Email", prior?.Identity.Email ?? ""));
        if (result == null)
            return;

        var identity = new GitIdentity(result[0], result[1]);
        if (!identity.IsComplete || _entries.Any(entry => !ReferenceEquals(entry, prior) && entry.Identity == identity))
        {
            MessageBox.Show(this, identity.IsComplete ? "This identity already exists." : "Enter a name and email.",
                "Commit identities", MessageBoxButton.OK, MessageBoxImage.Information);
            return;
        }
        var entry = new Entry(prior?.Original, identity);
        if (prior == null)
            _entries.Add(entry);
        else
            _entries[_entries.IndexOf(prior)] = entry;
        _list.SelectedItem = entry;
    }

    private void RemoveSelected()
    {
        if (_list.SelectedItem is Entry entry &&
            MessageBox.Show(this, "Remove this identity profile? Any selection using it returns to automatic Git identity.",
                "Remove identity", MessageBoxButton.YesNo, MessageBoxImage.Question, MessageBoxResult.No) == MessageBoxResult.Yes)
            _entries.Remove(entry);
    }
}
