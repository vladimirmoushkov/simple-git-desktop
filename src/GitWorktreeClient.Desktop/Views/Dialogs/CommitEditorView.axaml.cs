using System.ComponentModel;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Documents;
using Avalonia.Controls.Shapes;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Layout;
using Avalonia.Markup.Xaml;
using Avalonia.Markup.Xaml.MarkupExtensions;
using Avalonia.Media;
using Avalonia.Threading;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Desktop.Views.Dialogs;

/// <summary>
/// The expanded commit editor's body. Write edits the draft; Preview renders <see cref="CommitEditorDialog.Preview"/>
/// (parsed off the UI thread) as read-only text: headings, paragraphs with bold, italic, strikethrough, code and links,
/// lists, quotes, code blocks and rules. Ctrl+Enter commits. Owner: changes feature.
/// </summary>
public sealed partial class CommitEditorView : UserControl
{
    private CommitEditorDialog? _dialog;

    public CommitEditorView()
    {
        InitializeComponent();
        AddHandler(KeyDownEvent, OnKeyDown, RoutingStrategies.Tunnel);
    }

    protected override void OnDataContextChanged(EventArgs e)
    {
        base.OnDataContextChanged(e);
        if (_dialog != null)
            _dialog.PropertyChanged -= OnDialogChanged;
        _dialog = DataContext as CommitEditorDialog;
        if (_dialog != null)
        {
            _dialog.PropertyChanged += OnDialogChanged;
            RenderPreview();
        }
    }

    private void OnKeyDown(object? sender, KeyEventArgs e)
    {
        if (_dialog == null || e.Key != Key.Enter)
            return;
        var primary = OperatingSystem.IsMacOS() ? KeyModifiers.Meta : KeyModifiers.Control;
        if (e.KeyModifiers != primary)
            return;
        e.Handled = true;
        if (_dialog.CanAccept)
            _dialog.Accept();
    }

    private void OnDialogChanged(object? sender, PropertyChangedEventArgs e)
    {
        switch (e.PropertyName)
        {
            case nameof(CommitEditorDialog.Preview):
                RenderPreview();
                break;
            case nameof(CommitEditorDialog.IsPreview):
                // Keep keyboard focus in the visible part.
                Dispatcher.UIThread.Post(() =>
                {
                    // The part that was focused may just have been hidden: focus moves to the visible one.
                    if (_dialog?.IsPreview == true)
                        PreviewScroll.Focus(NavigationMethod.Tab);
                    else if (_dialog != null)
                        Editor.Focus(NavigationMethod.Tab);
                }, DispatcherPriority.Loaded);
                break;
        }
    }

    private void RenderPreview()
    {
        PreviewBlocks.Children.Clear();
        if (_dialog == null)
            return;
        foreach (var block in _dialog.Preview)
            PreviewBlocks.Children.Add(Render(block));
    }

    private static Control Render(MarkdownBlock block)
    {
        Control content = block.Kind switch
        {
            MarkdownBlockKind.Heading => Text(block.Runs, block.Level switch { 1 => 20, 2 => 17, 3 => 15, _ => 13.5 }, FontWeight.SemiBold),
            MarkdownBlockKind.Paragraph => Text(block.Runs, 13, FontWeight.Normal),
            MarkdownBlockKind.ListItem => ListItem(block),
            MarkdownBlockKind.Code or MarkdownBlockKind.Raw => new Border
            {
                CornerRadius = new CornerRadius(4),
                Padding = new Thickness(10, 6),
                [!Border.BackgroundProperty] = new DynamicResourceExtension("GwcPanelAltBg"),
                Child = new SelectableTextBlock
                {
                    Text = (block.Text ?? "").TrimEnd('\r', '\n'),
                    FontSize = 12.5,
                    TextWrapping = TextWrapping.Wrap,
                    [!TextBlock.FontFamilyProperty] = new DynamicResourceExtension("GwcMonoFont")
                }
            },
            MarkdownBlockKind.Rule => new Rectangle { Height = 1, Margin = new Thickness(0, 4), [!Shape.FillProperty] = new DynamicResourceExtension("GwcLine") },
            _ => new TextBlock()
        };
        if (block.Kind != MarkdownBlockKind.ListItem && block.Depth > 0)
            content.Margin = new Thickness(block.Depth * 18, 0, 0, 0);
        for (var level = 0; level < block.QuoteDepth; level++)
            content = new Border
            {
                BorderThickness = new Thickness(3, 0, 0, 0),
                Padding = new Thickness(10, 0, 0, 0),
                [!Border.BorderBrushProperty] = new DynamicResourceExtension("GwcLineStrong"),
                [!TextElement.ForegroundProperty] = new DynamicResourceExtension("GwcTextMuted"),
                Child = content
            };
        return content;
    }

    private static Control ListItem(MarkdownBlock block)
    {
        var grid = new Grid { ColumnDefinitions = new ColumnDefinitions("Auto,*"), Margin = new Thickness(block.Depth * 18, 0, 0, 0) };
        var marker = new TextBlock { Text = block.Marker ?? "•", MinWidth = 18, Margin = new Thickness(0, 0, 4, 0), FontSize = 13 };
        marker.Classes.Add("muted");
        var text = Text(block.Runs, 13, FontWeight.Normal);
        Grid.SetColumn(text, 1);
        grid.Children.Add(marker);
        grid.Children.Add(text);
        return grid;
    }

    private static SelectableTextBlock Text(IReadOnlyList<MarkdownRun> runs, double size, FontWeight weight)
    {
        var block = new SelectableTextBlock { FontSize = size, FontWeight = weight, TextWrapping = TextWrapping.Wrap };
        var inlines = new InlineCollection();
        foreach (var run in runs)
        {
            if (run.LineBreak)
            {
                inlines.Add(new LineBreak());
                continue;
            }
            var element = new Run(run.Text);
            if (run.Bold)
                element.FontWeight = FontWeight.SemiBold;
            if (run.Italic)
                element.FontStyle = FontStyle.Italic;
            if (run.Strike)
                element.TextDecorations = TextDecorations.Strikethrough;
            if (run.Code)
            {
                element[!TextElement.FontFamilyProperty] = new DynamicResourceExtension("GwcMonoFont");
                element[!TextElement.BackgroundProperty] = new DynamicResourceExtension("GwcPanelAltBg");
                element.FontSize = size * 0.93;
            }
            if (run.Link != null)
            {
                element[!TextElement.ForegroundProperty] = new DynamicResourceExtension("GwcAccentText");
                element.TextDecorations = TextDecorations.Underline;
            }
            inlines.Add(element);
        }
        block.Inlines = inlines;
        return block;
    }
}
