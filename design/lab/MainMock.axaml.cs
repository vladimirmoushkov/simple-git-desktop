using System.Text.RegularExpressions;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Documents;
using Avalonia.Controls.Shapes;
using Avalonia.Layout;
using Avalonia.Media;
using GitWorktreeClient.Desktop.Controls;

namespace Lab;

public partial class MainMock : Window
{
    private enum Kind { Context, Added, Removed, Filler, Fold }
    private sealed record Line(Kind Kind, int? Number, string Text, int InlineStart = -1, int InlineLength = 0);

    public MainMock(string view)
    {
        InitializeComponent();

        Unstaged.Items.Add(FileRow("README.md", "docs", "M", "modified", stage: true));
        Unstaged.Items.Add(FileRow("notes_on_published_site_and_legacy_urls.md", "docs/notes", "U", "added", stage: true));
        Unstaged.Items.Add(FileRow("_redirects", "docs", "U", "added", stage: true));
        Unstaged.Items.Add(FileRow("link-check.tsv", "", "U", "added", stage: true));
        Unstaged.SelectedIndex = 0;
        Staged.Items.Add(FileRow("WorkspaceSession.cs", "src/GitWorktreeClient.Workspace", "M", "modified", stage: false));

        Commits.Items.Add(CommitRow("Add redirect table for the old documentation URLs", "4c1e9a7d", "Vladimir Moushkov", "19 hours ago", unpushed: true));
        Commits.Items.Add(CommitRow("Add the contributor guide and its checks", "9a41c7e2", "Vladimir Moushkov", "3 months ago"));
        Commits.Items.Add(CommitRow("Import the documentation site from the prototype", "7d2e4b91", "Vladimir Moushkov", "3 months ago"));
        Commits.Items.Add(CommitRow("Add a secret scan to the build", "c4d2a917", "Vladimir Moushkov", "3 months ago"));
        Commits.Items.Add(CommitRow("Add static analysis to the build", "e8b3f065", "Vladimir Moushkov", "3 months ago"));
        Commits.Items.Add(CommitRow("Initial commit", "6f90b2c3", "Vladimir Moushkov", "3 months ago"));
        Commits.SelectedIndex = 0;

        CommitFiles.Items.Add(FileRow("small.md", "notes", "M", "modified", stage: null));
        CommitFiles.Items.Add(FileRow("NOTES.md", "docs/standards", "M", "modified", stage: null));
        CommitFiles.Items.Add(FileRow("CONTRIBUTING.md", "", "M", "modified", stage: null));
        CommitFiles.Items.Add(FileRow("site-map.js", "docs/assets", "A", "added", stage: null));
        CommitFiles.Items.Add(FileRow("old-index.html", "docs", "D", "deleted", stage: null));
        CommitFiles.Items.Add(FileRow("delivery-plan.md", "docs/guide/planning", "R", "renamed", stage: null));
        CommitFiles.Items.Add(FileRow("merge-notes.md", "docs", "!", "conflict", stage: null));
        CommitFiles.SelectedIndex = 0;

        FlyoutRows.Items.Add(WorktreeRow("reference-repo", "import-legacy-next-docs", @"C:\dev\reference-repo", "Main"));
        FlyoutRows.Items.Add(WorktreeRow("reference-repo-hotfix", "hotfix/redirects", @"C:\dev\worktrees\reference-repo-hotfix", "Locked"));
        FlyoutRows.Items.Add(WorktreeRow("reference-repo-review", "9a41c7e2 (detached)", @"C:\dev\worktrees\reference-repo-review", null));
        FlyoutRows.SelectedIndex = 0;

        if (view == "history")
        {
            Tabs.SelectedIndex = 1;
            ChangesLists.IsVisible = false;
            Composer.IsVisible = false;
            HistoryPane.IsVisible = true;
            FileName.Text = "WorkspaceSession.cs";
            FileDir.Text = "src/GitWorktreeClient.Workspace";
        }
        else
        {
            Tabs.SelectedIndex = 0;
        }
        switch (view)
        {
            case "flyout":
                Flyout.IsVisible = true;
                WorktreeChip.Classes.Add("open");
                break;
            case "busy":
                StatusIdle.IsVisible = false;
                StatusBusy.IsVisible = true;
                SyncMenu.IsVisible = true;
                break;
            case "error":
                StatusIdle.IsVisible = false;
                StatusError.IsVisible = true;
                break;
            case "welcome":
                Welcome.IsVisible = true;
                break;
            case "dialog":
                DialogLayer.IsVisible = true;
                break;
            case "editor":
                EditorLayer.IsVisible = true;
                break;
        }

        BuildDiff();
    }

    private Control FileRow(string name, string directory, string letter, string statusClass, bool? stage)
    {
        var grid = new Grid { ColumnDefinitions = new ColumnDefinitions("*,Auto,Auto") };
        var text = new TextBlock { TextTrimming = TextTrimming.CharacterEllipsis, VerticalAlignment = VerticalAlignment.Center };
        text.Inlines!.Add(new Run(name));
        if (directory.Length > 0)
            text.Inlines.Add(new Run("  " + directory) { FontSize = 12, Foreground = Brush("GwcTextMuted") });
        grid.Children.Add(text);
        if (stage is { } staging)
        {
            var action = new Button { Classes = { "icon", "small", "row-actions" }, Margin = new Thickness(4, 0, 2, 0) };
            action.Content = new Icon { Data = Geometry(staging ? "IconPlus" : "IconMinus"), Size = 14 };
            Grid.SetColumn(action, 1);
            grid.Children.Add(action);
        }
        var status = new TextBlock { Text = letter, Classes = { "status", statusClass }, Margin = new Thickness(6, 0, 2, 0) };
        Grid.SetColumn(status, 2);
        grid.Children.Add(status);
        return new ListBoxItem { Content = grid };
    }

    private Control CommitRow(string subject, string id, string author, string when, bool unpushed = false)
    {
        var panel = new StackPanel { Margin = new Thickness(0, 5, 0, 6), Spacing = 2 };
        var top = new Grid { ColumnDefinitions = new ColumnDefinitions("*,Auto") };
        top.Children.Add(new TextBlock { Text = subject, TextTrimming = TextTrimming.CharacterEllipsis });
        if (unpushed)
        {
            var mark = new Icon { Data = Geometry("IconArrowUp"), Size = 13, Foreground = Brush("GwcAccent"), Margin = new Thickness(6, 0, 2, 0) };
            Grid.SetColumn(mark, 1);
            top.Children.Add(mark);
        }
        panel.Children.Add(top);
        var byline = new TextBlock { Classes = { "caption" }, TextTrimming = TextTrimming.CharacterEllipsis };
        byline.Inlines!.Add(new Run(id) { FontFamily = (FontFamily)this.FindResource("GwcMonoFont")! });
        byline.Inlines.Add(new Run($"  ·  {author}  ·  {when}"));
        panel.Children.Add(byline);
        return panel;
    }

    private Control WorktreeRow(string name, string reference, string path, string? tag)
    {
        var panel = new StackPanel { Margin = new Thickness(0, 5, 0, 6), Spacing = 2 };
        var top = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        top.Children.Add(new TextBlock { Text = name, FontWeight = FontWeight.SemiBold });
        top.Children.Add(new TextBlock { Text = reference, Classes = { "muted" } });
        if (tag != null)
            top.Children.Add(new Border { Classes = { "tag" }, Child = new TextBlock { Text = tag } });
        panel.Children.Add(top);
        panel.Children.Add(new TextBlock { Text = path, Classes = { "caption" }, TextTrimming = TextTrimming.CharacterEllipsis });
        return panel;
    }

    private void BuildDiff()
    {
        Line[] before =
        [
            new(Kind.Context, 41, "    public async Task<RepositoryStatus> RefreshAsync(CancellationToken token)"),
            new(Kind.Context, 42, "    {"),
            new(Kind.Removed, 43, "        var status = await _git.GetStatusAsync(_checkout, token);", 34, 14),
            new(Kind.Removed, 44, "        Apply(status);"),
            new(Kind.Filler, null, ""),
            new(Kind.Filler, null, ""),
            new(Kind.Filler, null, ""),
            new(Kind.Context, 45, "        return status;"),
            new(Kind.Context, 46, "    }"),
            new(Kind.Fold, null, "18 unchanged lines"),
            new(Kind.Context, 65, "    // Results from an older request are dropped."),
            new(Kind.Context, 66, "    private bool IsCurrent(int generation) => generation == _generation;"),
            new(Kind.Context, 67, ""),
            new(Kind.Filler, null, ""),
            new(Kind.Filler, null, ""),
            new(Kind.Context, 68, "    private const int CacheLimit = 64;"),
            new(Kind.Context, 69, "    private static readonly string Empty = \"No changes\";"),
        ];
        Line[] after =
        [
            new(Kind.Context, 41, "    public async Task<RepositoryStatus> RefreshAsync(CancellationToken token)"),
            new(Kind.Context, 42, "    {"),
            new(Kind.Added, 43, "        var generation = Interlocked.Increment(ref _generation);"),
            new(Kind.Added, 44, "        var status = await _git.ReadWorkspaceStatusAsync(_checkout, token);", 34, 24),
            new(Kind.Added, 45, "        if (!IsCurrent(generation))"),
            new(Kind.Added, 46, "            return _status;"),
            new(Kind.Added, 47, "        Apply(status);"),
            new(Kind.Context, 48, "        return status;"),
            new(Kind.Context, 49, "    }"),
            new(Kind.Fold, null, "18 unchanged lines"),
            new(Kind.Context, 68, "    // Results from an older request are dropped."),
            new(Kind.Context, 69, "    private bool IsCurrent(int generation) => generation == _generation;"),
            new(Kind.Context, 70, ""),
            new(Kind.Added, 71, "    public void Invalidate() => Interlocked.Increment(ref _generation);"),
            new(Kind.Added, 72, ""),
            new(Kind.Context, 73, "    private const int CacheLimit = 64;"),
            new(Kind.Context, 74, "    private static readonly string Empty = \"No changes\";"),
        ];
        foreach (var line in before)
            Before.Children.Add(DiffRow(line));
        foreach (var line in after)
            After.Children.Add(DiffRow(line));
    }

    private Control DiffRow(Line line)
    {
        var mono = (FontFamily)this.FindResource("GwcMonoFont")!;
        if (line.Kind == Kind.Fold)
        {
            var fold = new Border { Height = 24, Background = Brush("GwcDiffHunkBg") };
            fold.Child = new TextBlock
            {
                Text = "⋯  " + line.Text, FontSize = 11.5, Foreground = Brush("GwcDiffHunkText"),
                HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center
            };
            return fold;
        }

        var grid = new Grid { Height = 20, ColumnDefinitions = new ColumnDefinitions("46,16,*") };
        if (line.Kind == Kind.Filler)
        {
            grid.Children.Add(new Border { Background = Hatch(), [Grid.ColumnSpanProperty] = 3 });
            return grid;
        }

        var (row, gutter, mark, symbol) = line.Kind switch
        {
            Kind.Added => (Brush("GwcDiffAddedBg"), Brush("GwcDiffAddedGutter"), Brush("GwcDiffAddedMark"), "+"),
            Kind.Removed => (Brush("GwcDiffRemovedBg"), Brush("GwcDiffRemovedGutter"), Brush("GwcDiffRemovedMark"), "−"),
            _ => (null, Brush("GwcDiffGutterBg"), null, "")
        };
        grid.Children.Add(new Border { Background = row, [Grid.ColumnSpanProperty] = 3 });
        grid.Children.Add(new Border { Background = gutter });
        grid.Children.Add(new TextBlock
        {
            Text = line.Number?.ToString(), FontFamily = mono, FontSize = 11.5, Foreground = Brush("GwcDiffLineNumber"),
            HorizontalAlignment = HorizontalAlignment.Right, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 8, 0)
        });
        if (mark != null)
        {
            var sign = new TextBlock
            {
                Text = symbol, FontFamily = mono, FontSize = 12.5, FontWeight = FontWeight.Bold, Foreground = mark,
                HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center
            };
            Grid.SetColumn(sign, 1);
            grid.Children.Add(sign);
        }

        var code = new TextBlock { FontFamily = mono, FontSize = 12.5, VerticalAlignment = VerticalAlignment.Center, Foreground = Brush("GwcCodeText") };
        var inline = line.Kind == Kind.Added ? Brush("GwcDiffAddedInline") : Brush("GwcDiffRemovedInline");
        foreach (var (text, brush, start) in Tokenize(line.Text))
        {
            // Split a token where the inline change range begins or ends.
            var position = start;
            var rest = text;
            while (rest.Length > 0)
            {
                var inside = line.InlineStart >= 0 && position >= line.InlineStart && position < line.InlineStart + line.InlineLength;
                var boundary = !inside && line.InlineStart > position ? line.InlineStart
                    : inside ? line.InlineStart + line.InlineLength : int.MaxValue;
                var take = Math.Min(rest.Length, Math.Max(1, boundary - position));
                var run = new Run(rest[..take]) { Foreground = brush };
                if (inside)
                    run.Background = inline;
                code.Inlines!.Add(run);
                rest = rest[take..];
                position += take;
            }
        }
        Grid.SetColumn(code, 2);
        grid.Children.Add(code);
        return grid;
    }

    private IEnumerable<(string Text, IBrush Brush, int Start)> Tokenize(string text)
    {
        var pattern = new Regex(@"(?<comment>//.*$)|(?<string>""[^""]*"")|(?<keyword>\b(public|private|async|await|var|return|if|new|ref|static|readonly|const|int|bool|string|void)\b)|(?<type>\b(Task|RepositoryStatus|CancellationToken|Interlocked)\b)|(?<number>\b\d+\b)|(?<call>\b[A-Z]\w+(?=\())");
        var index = 0;
        foreach (Match match in pattern.Matches(text))
        {
            if (match.Index > index)
                yield return (text[index..match.Index], Brush("GwcCodeText"), index);
            var key = match.Groups["comment"].Success ? "GwcCodeComment"
                : match.Groups["string"].Success ? "GwcCodeString"
                : match.Groups["keyword"].Success ? "GwcCodeKeyword"
                : match.Groups["type"].Success ? "GwcCodeType"
                : match.Groups["number"].Success ? "GwcCodeNumber" : "GwcCodeFunction";
            yield return (match.Value, Brush(key), match.Index);
            index = match.Index + match.Length;
        }
        if (index < text.Length)
            yield return (text[index..], Brush("GwcCodeText"), index);
    }

    private IBrush Hatch()
    {
        var line = new Pen(Brush("GwcDiffFillerHatch"), 1);
        var drawing = new GeometryDrawing { Pen = line, Geometry = Avalonia.Media.Geometry.Parse("M0,8 L8,0 M-2,2 L2,-2 M6,10 L10,6") };
        return new DrawingBrush(drawing)
        {
            TileMode = TileMode.Tile, Stretch = Stretch.None,
            SourceRect = new RelativeRect(0, 0, 8, 8, RelativeUnit.Absolute),
            DestinationRect = new RelativeRect(0, 0, 8, 8, RelativeUnit.Absolute)
        };
    }

    private IBrush Brush(string key) => (IBrush)this.FindResource(ActualThemeVariant, key)!;
    private Geometry Geometry(string key) => (Geometry)this.FindResource(key)!;
}
