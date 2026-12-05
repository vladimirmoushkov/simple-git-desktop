using System.Windows;
using System.Windows.Controls;
using System.Windows.Documents;
using System.Windows.Media;

namespace GitWorktreeClient.App;

public partial class CommitEditor : UserControl
{
    private bool _settingDocument;
    private bool _changed;
    private string _source = "";
    private int _generation;

    public event Action<string>? Applied;
    public event Action? Cancelled;
    public event Action<Button>? ChooseAuthor;

    public CommitEditor() => InitializeComponent();

    internal void Open(string text, string title = "Commit message", string action = "Apply message")
    {
        EditorTitle.Text = title;
        ApplyButton.Content = action;
        _ = ShowVisualAsync(text);
    }

    internal void SetAuthorDisplay(string caption, string initials, string? tooltip)
    {
        EditorAuthorCaption.Text = caption;
        EditorAvatar.Text = initials;
        EditorAuthorButton.ToolTip = tooltip;
    }

    private void OnChooseAuthor(object sender, RoutedEventArgs e) => ChooseAuthor?.Invoke(EditorAuthorButton);

    internal void Dismiss() => _generation++;

    private async Task ShowVisualAsync(string text)
    {
        var generation = ++_generation;
        ModeButton.Content = "Markdown source";
        SourceEditor.Visibility = Visibility.Collapsed;
        VisualEditor.Visibility = Visibility.Visible;
        VisualEditor.IsReadOnly = true;
        EditorProgress.Visibility = Visibility.Visible;
        Formatting.Visibility = Visibility.Visible;
        Formatting.IsEnabled = false;
        ModeButton.IsEnabled = false;
        ApplyButton.IsEnabled = false;

        var parsed = await Task.Run(() => CommitMarkdown.Parse(text));
        if (generation != _generation)
            return;

        _source = text;
        _settingDocument = true;
        VisualEditor.Document = CommitMarkdown.CreateDocument(parsed, text);
        _settingDocument = false;
        _changed = false;
        VisualEditor.IsReadOnly = false;
        EditorProgress.Visibility = Visibility.Collapsed;
        Formatting.IsEnabled = true;
        ModeButton.IsEnabled = true;
        ApplyButton.IsEnabled = true;
        var start = VisualEditor.Document.ContentStart.GetInsertionPosition(LogicalDirection.Forward);
        VisualEditor.CaretPosition = start;
        VisualEditor.Focus();
    }

    private string CurrentText() => SourceEditor.Visibility == Visibility.Visible ? SourceEditor.Text
        : _changed ? CommitMarkdown.Write(VisualEditor.Document) : _source;

    private async void OnSwitchMode(object sender, RoutedEventArgs e)
    {
        if (SourceEditor.Visibility == Visibility.Visible)
        {
            await ShowVisualAsync(SourceEditor.Text);
            return;
        }

        SourceEditor.Text = CurrentText();
        VisualEditor.Visibility = Visibility.Collapsed;
        Formatting.Visibility = Visibility.Collapsed;
        SourceEditor.Visibility = Visibility.Visible;
        ModeButton.Content = "Visual editor";
        SourceEditor.Focus();
    }

    private void OnVisualChanged(object sender, TextChangedEventArgs e)
    {
        if (!_settingDocument && VisualEditor?.IsReadOnly == false)
            _changed = true;
    }

    private void OnHeading(object sender, RoutedEventArgs e)
    {
        if (VisualEditor.Selection.Start.Paragraph is not { } paragraph)
            return;
        var wasHeading = paragraph.Tag is int;
        paragraph.Tag = wasHeading ? null : 2;
        paragraph.FontSize = wasHeading ? VisualEditor.FontSize : 21;
        paragraph.FontWeight = wasHeading ? FontWeights.Normal : FontWeights.SemiBold;
        _changed = true;
        VisualEditor.Focus();
    }

    private void OnCode(object sender, RoutedEventArgs e)
    {
        var selection = VisualEditor.Selection;
        var family = selection.GetPropertyValue(TextElement.FontFamilyProperty) as FontFamily;
        selection.ApplyPropertyValue(TextElement.FontFamilyProperty,
            family?.Source == CommitMarkdown.CodeFont.Source ? VisualEditor.FontFamily : CommitMarkdown.CodeFont);
        _changed = true;
        VisualEditor.Focus();
    }

    private void OnApply(object sender, RoutedEventArgs e) => Applied?.Invoke(CurrentText());
    private void OnCancel(object sender, RoutedEventArgs e) => Cancelled?.Invoke();
}
