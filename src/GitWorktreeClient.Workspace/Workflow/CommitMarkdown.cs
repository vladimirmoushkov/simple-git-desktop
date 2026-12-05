using Markdig;
using Markdig.Extensions.Tables;
using Markdig.Extensions.TaskLists;
using Markdig.Syntax;
using Markdig.Syntax.Inlines;

namespace GitWorktreeClient.Workspace.Workflow;

public enum MarkdownBlockKind { Heading, Paragraph, ListItem, Code, Quote, Rule, Raw }

/// <summary>A styled run of text in the preview.</summary>
public sealed record MarkdownRun(string Text, bool Bold = false, bool Italic = false, bool Code = false, bool Strike = false,
    string? Link = null, bool LineBreak = false);

/// <summary>
/// One block of the preview. <see cref="Depth"/> is the list or quote nesting; <see cref="Marker"/> the bullet or
/// number of a list item; <see cref="Text"/> the verbatim text of code and raw blocks.
/// </summary>
public sealed record MarkdownBlock(MarkdownBlockKind Kind, IReadOnlyList<MarkdownRun> Runs, int Level = 0, int Depth = 0,
    int QuoteDepth = 0, string? Marker = null, string? Text = null);

/// <summary>
/// Read-only preview of a commit message written in Markdown (Markdig with the advanced extensions, as R32).
/// The preview is only ever rendered: nothing here writes Markdown back, so the user's text, including
/// <c>~~strike~~</c>, escapes and headings of any level, is never rewritten (inconsistency 6). Worker thread.
/// </summary>
public static class CommitMarkdown
{
    private static readonly MarkdownPipeline Pipeline = new MarkdownPipelineBuilder().UseAdvancedExtensions().Build();

    public static IReadOnlyList<MarkdownBlock> Parse(string text, CancellationToken token = default)
    {
        var document = Markdown.Parse(text ?? "", Pipeline);
        var blocks = new List<MarkdownBlock>();
        foreach (var block in document)
        {
            token.ThrowIfCancellationRequested();
            AddBlock(block, blocks, text ?? "", depth: 0, quote: 0);
        }
        return blocks;
    }

    private static void AddBlock(Block block, List<MarkdownBlock> blocks, string source, int depth, int quote)
    {
        switch (block)
        {
            case HeadingBlock heading:
                blocks.Add(new MarkdownBlock(MarkdownBlockKind.Heading, Runs(heading.Inline), heading.Level, depth, quote));
                break;
            case ParagraphBlock paragraph:
                blocks.Add(new MarkdownBlock(MarkdownBlockKind.Paragraph, Runs(paragraph.Inline), 0, depth, quote));
                break;
            case FencedCodeBlock or CodeBlock:
                var code = (LeafBlock)block;
                blocks.Add(new MarkdownBlock(MarkdownBlockKind.Code, [], 0, depth, quote, Text: code.Lines.ToString()));
                break;
            case ThematicBreakBlock:
                blocks.Add(new MarkdownBlock(MarkdownBlockKind.Rule, [], 0, depth, quote));
                break;
            case QuoteBlock quoted:
                foreach (var child in quoted)
                    AddBlock(child, blocks, source, depth, quote + 1);
                break;
            case ListBlock list:
                var number = int.TryParse(list.OrderedStart, out var start) ? start : 1;
                foreach (var item in list.OfType<ListItemBlock>())
                {
                    var marker = list.IsOrdered ? $"{number++}{list.OrderedDelimiter}" : depth % 2 == 0 ? "•" : "◦";
                    var first = true;
                    foreach (var child in item)
                    {
                        if (first && child is ParagraphBlock paragraph)
                        {
                            var runs = Runs(paragraph.Inline);
                            if (paragraph.Inline?.FirstChild is TaskList task)
                                marker = task.Checked ? "☑" : "☐";
                            blocks.Add(new MarkdownBlock(MarkdownBlockKind.ListItem, runs, 0, depth, quote, marker));
                        }
                        else
                        {
                            if (first)
                                blocks.Add(new MarkdownBlock(MarkdownBlockKind.ListItem, [], 0, depth, quote, marker));
                            AddBlock(child, blocks, source, depth + 1, quote);
                        }
                        first = false;
                    }
                    if (first)
                        blocks.Add(new MarkdownBlock(MarkdownBlockKind.ListItem, [], 0, depth, quote, marker));
                }
                break;
            case ContainerBlock container when container is not Table:
                foreach (var child in container)
                    AddBlock(child, blocks, source, depth, quote);
                break;
            default:
                // Tables, HTML and anything else: the user's own text, shown as written.
                var span = block.Span;
                var raw = span.Start >= 0 && span.End < source.Length && span.Length > 0 ? source.Substring(span.Start, span.Length) : "";
                if (raw.Length > 0)
                    blocks.Add(new MarkdownBlock(MarkdownBlockKind.Raw, [], 0, depth, quote, Text: raw));
                break;
        }
    }

    private static IReadOnlyList<MarkdownRun> Runs(ContainerInline? inline)
    {
        var runs = new List<MarkdownRun>();
        if (inline != null)
            AddInlines(inline, runs, new Style());
        return runs;
    }

    private readonly record struct Style(bool Bold = false, bool Italic = false, bool Strike = false, string? Link = null);

    private static void AddInlines(ContainerInline container, List<MarkdownRun> runs, Style style)
    {
        foreach (var inline in container)
        {
            switch (inline)
            {
                case TaskList:
                    break;
                case LiteralInline literal:
                    runs.Add(new MarkdownRun(literal.Content.ToString(), style.Bold, style.Italic, false, style.Strike, style.Link));
                    break;
                case CodeInline code:
                    runs.Add(new MarkdownRun(code.Content, style.Bold, style.Italic, true, style.Strike, style.Link));
                    break;
                case LineBreakInline lineBreak:
                    runs.Add(new MarkdownRun(lineBreak.IsHard ? "\n" : " ", LineBreak: lineBreak.IsHard));
                    break;
                case EmphasisInline emphasis:
                    var next = (emphasis.DelimiterChar, emphasis.DelimiterCount) switch
                    {
                        ('~', 2) => style with { Strike = true },
                        ('*' or '_', >= 2) => style with { Bold = true },
                        ('*' or '_', _) => style with { Italic = true },
                        // Other advanced-extension emphasis (sub/superscript, inserted, marked) keeps the text plain.
                        _ => style
                    };
                    AddInlines(emphasis, runs, next);
                    break;
                case LinkInline link when link.IsImage:
                    runs.Add(new MarkdownRun($"[{TextOf(link)}]", style.Bold, style.Italic, false, style.Strike, link.Url));
                    break;
                case LinkInline link:
                    AddInlines(link, runs, style with { Link = link.Url });
                    break;
                case AutolinkInline autolink:
                    runs.Add(new MarkdownRun(autolink.Url, style.Bold, style.Italic, false, style.Strike, autolink.Url));
                    break;
                case HtmlEntityInline entity:
                    runs.Add(new MarkdownRun(entity.Transcoded.ToString(), style.Bold, style.Italic, false, style.Strike, style.Link));
                    break;
                case HtmlInline html:
                    runs.Add(new MarkdownRun(html.Tag, style.Bold, style.Italic, true, style.Strike, style.Link));
                    break;
                case ContainerInline nested:
                    AddInlines(nested, runs, style);
                    break;
                default:
                    runs.Add(new MarkdownRun(inline.ToString() ?? "", style.Bold, style.Italic, false, style.Strike, style.Link));
                    break;
            }
        }
    }

    private static string TextOf(ContainerInline container) =>
        string.Concat(container.Descendants<LiteralInline>().Select(literal => literal.Content.ToString()));
}
