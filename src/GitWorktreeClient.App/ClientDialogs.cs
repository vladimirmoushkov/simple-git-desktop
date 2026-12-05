using System.IO;
using System.Windows;
using System.Windows.Controls;
using Microsoft.Win32;

namespace GitWorktreeClient.App;

internal enum BrowseFor { None, Folder, Executable }

internal sealed record FormField(string Label, string Text = "", BrowseFor Browse = BrowseFor.None,
    IReadOnlyList<string>? Choices = null, bool FixedChoices = false,
    Func<Window, string, (IReadOnlyList<string> Choices, string Selected)>? EditChoices = null);

internal static class ClientDialogs
{
    public static string? SelectFolder(Window owner, string title, string? initial = null)
    {
        var picker = new OpenFolderDialog { Title = title, Multiselect = false };
        if (initial != null && Directory.Exists(initial))
            picker.InitialDirectory = initial;
        return picker.ShowDialog(owner) == true ? picker.FolderName : null;
    }

    public static IReadOnlyList<string>? Prompt(Window owner, string title, string description, string action,
        params FormField[] fields) => PromptWithContent(owner, title, description, action, null, fields);

    public static IReadOnlyList<string>? PromptWithContent(Window owner, string title, string description,
        string action, FrameworkElement? extraContent, params FormField[] fields)
    {
        var dialog = new Window
        {
            Title = title,
            Width = 510,
            SizeToContent = SizeToContent.Height,
            ResizeMode = ResizeMode.NoResize,
            WindowStartupLocation = WindowStartupLocation.CenterOwner,
            Owner = owner,
            ShowInTaskbar = false,
            FontFamily = owner.FontFamily,
            FontSize = owner.FontSize
        };
        dialog.SetResourceReference(Control.BackgroundProperty, "AppPanel");
        dialog.SetResourceReference(Control.ForegroundProperty, "AppText");

        var panel = new StackPanel { Margin = new Thickness(18) };
        dialog.Content = panel;
        if (description.Length > 0)
            panel.Children.Add(new TextBlock
            {
                Text = description, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 0, 0, 12)
            });

        var inputs = new List<Func<string>>();
        foreach (var field in fields)
        {
            var row = new DockPanel { Margin = new Thickness(0, 0, 0, 12) };
            Control input;
            Func<string> read;
            Action<string> write;
            if (field.Choices is { } choices)
            {
                var combo = new ComboBox
                {
                    ItemsSource = choices,
                    IsEditable = !field.FixedChoices,
                    Text = field.Text,
                    MinHeight = 32
                };
                input = combo;
                if (field.FixedChoices)
                    combo.SelectedItem = field.Text;
                read = () => field.FixedChoices ? combo.SelectedItem as string ?? "" : combo.Text.Trim();
                write = path =>
                {
                    if (field.FixedChoices) combo.SelectedItem = path;
                    else combo.Text = path;
                };
                if (field.EditChoices is { } editChoices)
                {
                    var edit = new Button { Content = "Edit identities…", MinHeight = 32, Margin = new Thickness(6, 0, 0, 0) };
                    DockPanel.SetDock(edit, Dock.Right);
                    row.Children.Add(edit);
                    edit.Click += (_, _) =>
                    {
                        var updated = editChoices(dialog, read());
                        combo.ItemsSource = updated.Choices;
                        write(updated.Selected);
                    };
                }
            }
            else
            {
                var textBox = new TextBox { Text = field.Text, MinHeight = 32 };
                input = textBox;
                read = () => textBox.Text.Trim();
                write = path => textBox.Text = path;
            }
            inputs.Add(read);

            if (field.Browse != BrowseFor.None)
            {
                var browse = new Button { Content = "Browse…", MinHeight = 32, Margin = new Thickness(6, 0, 0, 0) };
                DockPanel.SetDock(browse, Dock.Right);
                row.Children.Add(browse);
                browse.Click += (_, _) =>
                {
                    if (field.Browse == BrowseFor.Folder)
                    {
                        if (SelectFolder(dialog, field.Label.Replace("_", ""), read()) is { } chosen)
                            write(chosen);
                        return;
                    }
                    var picker = new OpenFileDialog
                    {
                        Title = field.Label.Replace("_", ""),
                        Filter = "Windows executables (*.exe)|*.exe|All files (*.*)|*.*"
                    };
                    if (picker.ShowDialog(dialog) == true)
                        write(picker.FileName);
                };
            }

            panel.Children.Add(FieldLabel(field.Label, input, new Thickness(0, 0, 0, 4)));
            row.Children.Add(input);
            panel.Children.Add(row);
        }

        if (extraContent != null)
            panel.Children.Add(extraContent);

        var actions = new StackPanel
        {
            Orientation = Orientation.Horizontal, HorizontalAlignment = HorizontalAlignment.Right,
            Margin = new Thickness(0, 4, 0, 0)
        };
        var ok = new Button { Content = action, IsDefault = true, MinWidth = 82, MinHeight = 32 };
        ok.Click += (_, _) => dialog.DialogResult = true;
        actions.Children.Add(ok);
        actions.Children.Add(new Button
        {
            Content = "Cancel", IsCancel = true, MinWidth = 82, MinHeight = 32, Margin = new Thickness(8, 0, 0, 0)
        });
        panel.Children.Add(actions);
        return dialog.ShowDialog() == true ? inputs.Select(read => read()).ToArray() : null;
    }

    internal static Label FieldLabel(string text, Control target, Thickness padding)
    {
        target.SetResourceReference(Control.ForegroundProperty, "AppText");
        target.SetResourceReference(Control.BackgroundProperty, "InputSurface");
        target.SetResourceReference(Control.BorderBrushProperty, "PickerBorder");
        if (target is TextBox textBox)
            textBox.SetResourceReference(TextBox.CaretBrushProperty, "AppText");
        var label = new Label { Content = text, Target = target, Padding = padding };
        label.SetResourceReference(Control.ForegroundProperty, "AppText");
        return label;
    }
}
