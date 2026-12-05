using System.Windows;
using System.Windows.Documents;
using System.Windows.Media;
using Markdig;
using Markdig.Syntax;
using Markdig.Syntax.Inlines;
using FlowBlock = System.Windows.Documents.Block;
using FlowInline = System.Windows.Documents.Inline;
using FlowList = System.Windows.Documents.List;
using FlowListItem = System.Windows.Documents.ListItem;

namespace GitWorktreeClient.App;

internal static class CommitMarkdown
{
    private sealed record CodeBlockStyle(string Language);
    private sealed record LinkStyle(string Url);
    private static readonly MarkdownPipeline Pipeline = new MarkdownPipelineBuilder().UseAdvancedExtensions().Build();
    internal static readonly FontFamily CodeFont = new("Consolas");

    public static MarkdownDocument Parse(string source) => Markdown.Parse(source, Pipeline);

    public static FlowDocument CreateDocument(MarkdownDocument parsed, string source)
    {
        var document = new FlowDocument { PagePadding = new Thickness(18) };
        foreach (var block in parsed)
            document.Blocks.Add(CreateBlock(block, source));
        if (document.Blocks.Count == 0)
            document.Blocks.Add(new Paragraph());
        return document;
    }

    private static FlowBlock CreateBlock(Markdig.Syntax.Block block, string source)
    {
        switch (block)
        {
            case HeadingBlock heading:
                var headingView = new Paragraph
                {
                    Tag = heading.Level, FontWeight = FontWeights.SemiBold,
                    FontSize = heading.Level switch { 1 => 26, 2 => 21, _ => 18 }
                };
                AddInlines(headingView.Inlines, heading.Inline, source);
                return headingView;
            case ParagraphBlock paragraph:
                var paragraphView = new Paragraph();
                AddInlines(paragraphView.Inlines, paragraph.Inline, source);
                return paragraphView;
            case ListBlock list:
                var listView = new FlowList { MarkerStyle = list.IsOrdered ? TextMarkerStyle.Decimal : TextMarkerStyle.Disc };
                if (list.IsOrdered && int.TryParse(list.OrderedStart, out var first) && first > 0)
                    listView.StartIndex = first;
                foreach (var item in list.OfType<ListItemBlock>())
                {
                    var itemView = new FlowListItem();
                    foreach (var child in item)
                        itemView.Blocks.Add(CreateBlock(child, source));
                    listView.ListItems.Add(itemView);
                }
                return listView;
            case CodeBlock code:
                var codeView = new Paragraph(new Run(code.Lines.ToString()))
                {
                    Tag = new CodeBlockStyle((code as FencedCodeBlock)?.Info ?? ""), FontFamily = CodeFont,
                    Padding = new Thickness(8, 4, 8, 4)
                };
                codeView.SetResourceReference(TextElement.BackgroundProperty, "AppRaised");
                return codeView;
            case QuoteBlock quote:
                var quoteView = new Section { Tag = "quote", Padding = new Thickness(9, 0, 0, 0), BorderThickness = new Thickness(2, 0, 0, 0) };
                quoteView.SetResourceReference(Section.BorderBrushProperty, "AppLine");
                foreach (var child in quote)
                    quoteView.Blocks.Add(CreateBlock(child, source));
                return quoteView;
            default:
                return new Paragraph(new Run(Original(block, source))) { Tag = "raw" };
        }
    }

    private static void AddInlines(InlineCollection target, ContainerInline? source, string text)
    {
        if (source == null)
            return;
        foreach (var child in source)
            target.Add(CreateInline(child, text));
    }

    private static FlowInline CreateInline(Markdig.Syntax.Inlines.Inline inline, string source)
    {
        switch (inline)
        {
            case LiteralInline literal: return new Run(literal.Content.ToString());
            case LineBreakInline line: return new LineBreak { Tag = line.IsHard };
            case CodeInline code: return new Run(code.Content) { FontFamily = CodeFont };
            case EmphasisInline emphasis:
                Span span = emphasis.DelimiterCount == 2 ? new Bold() : new Italic();
                AddInlines(span.Inlines, emphasis, source);
                return span;
            case LinkInline { IsImage: false, Url: { } url } link:
                var hyperlink = new Hyperlink { Tag = new LinkStyle(url), ToolTip = url };
                AddInlines(hyperlink.Inlines, link, source);
                return hyperlink;
            default: return new Run(Original(inline, source)) { Tag = "raw" };
        }
    }

    private static string Original(MarkdownObject part, string text)
    {
        var start = Math.Clamp(part.Span.Start, 0, text.Length);
        var end = Math.Clamp(part.Span.End + 1, start, text.Length);
        return text[start..end];
    }

    public static string Write(FlowDocument document) => WriteBlocks(document.Blocks).TrimEnd();

    private static string WriteBlocks(BlockCollection blocks) => string.Join("\n\n", blocks.Select(WriteBlock));

    private static string WriteBlock(FlowBlock block) => block switch
    {
        Paragraph { Tag: CodeBlockStyle code } paragraph => CodeBlockText(paragraph, code.Language),
        Paragraph { Tag: "raw" } paragraph => ReadText(paragraph),
        Paragraph { Tag: int level } paragraph => $"{new string('#', level)} {WriteInlines(paragraph.Inlines, paragraph.FontWeight, paragraph.FontStyle)}",
        Paragraph paragraph => WriteInlines(paragraph.Inlines, paragraph.FontWeight, paragraph.FontStyle),
        FlowList list => WriteList(list),
        Section { Tag: "quote" } quote => string.Join('\n', WriteBlocks(quote.Blocks).Split('\n').Select(line => "> " + line)),
        Section section => WriteBlocks(section.Blocks),
        _ => ReadText(block)
    };

    private static string WriteList(FlowList list)
    {
        var ordered = list.MarkerStyle == TextMarkerStyle.Decimal;
        return string.Join('\n', list.ListItems.Select((item, index) =>
        {
            var marker = ordered ? $"{list.StartIndex + index}. " : "- ";
            var content = WriteBlocks(item.Blocks).Split('\n');
            var indent = new string(' ', marker.Length);
            return marker + string.Join("\n" + indent, content);
        }));
    }

    private static string WriteInlines(InlineCollection inlines, FontWeight parentWeight, FontStyle parentStyle) =>
        string.Concat(inlines.Select(inline => WriteInline(inline, parentWeight, parentStyle)));

    private static string WriteInline(FlowInline inline, FontWeight parentWeight, FontStyle parentStyle)
    {
        if (inline is LineBreak line)
            return line.Tag is true ? "  \n" : "\n";
        var content = inline switch
        {
            Run { Tag: "raw" } raw => raw.Text,
            Run run when run.FontFamily.Source == CodeFont.Source => CodeInlineText(run.Text),
            Run run => run.Text,
            Hyperlink { Tag: LinkStyle link } hyperlink =>
                $"[{WriteInlines(hyperlink.Inlines, hyperlink.FontWeight, hyperlink.FontStyle)}]({link.Url})",
            Span span => WriteInlines(span.Inlines, span.FontWeight, span.FontStyle),
            _ => ReadText(inline)
        };
        if (content.Length == 0)
            return content;
        if (inline.FontWeight == FontWeights.Bold && parentWeight != FontWeights.Bold)
            content = $"**{content}**";
        if (inline.FontStyle == FontStyles.Italic && parentStyle != FontStyles.Italic)
            content = $"*{content}*";
        return content;
    }

    private static string ReadText(TextElement element) => new TextRange(element.ContentStart, element.ContentEnd).Text
        .Replace("\r\n", "\n").TrimEnd('\n');

    private static string CodeBlockText(Paragraph paragraph, string language)
    {
        var text = ReadText(paragraph);
        var fence = Fence(text, 3);
        return $"{fence}{language}\n{text}\n{fence}";
    }

    private static string CodeInlineText(string text)
    {
        var fence = Fence(text, 1);
        return text.StartsWith('`') || text.EndsWith('`') ? $"{fence} {text} {fence}" : $"{fence}{text}{fence}";
    }

    private static string Fence(string text, int minimum)
    {
        var count = minimum;
        var run = 0;
        foreach (var character in text)
        {
            run = character == '`' ? run + 1 : 0;
            count = Math.Max(count, run + 1);
        }
        return new string('`', count);
    }
}
