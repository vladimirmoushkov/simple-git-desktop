using System.Globalization;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Threading;
using GitWorktreeClient.Workspace.Formatting;

namespace GitWorktreeClient.Desktop.Controls;

/// <summary>
/// A relative date ("3 months ago") whose tooltip is the absolute local date. Styled as a <see cref="TextBlock"/>
/// (classes such as <c>caption</c> apply). One shared 30-second timer, running only while an instance is in a
/// visual tree, refreshes the text so "just now" ages.
/// </summary>
public sealed class RelativeTime : TextBlock
{
    public static readonly StyledProperty<DateTimeOffset?> TimestampProperty =
        AvaloniaProperty.Register<RelativeTime, DateTimeOffset?>(nameof(Timestamp));

    private static readonly HashSet<RelativeTime> Attached = [];
    private static DispatcherTimer? _timer;

    public DateTimeOffset? Timestamp { get => GetValue(TimestampProperty); set => SetValue(TimestampProperty, value); }

    protected override Type StyleKeyOverride => typeof(TextBlock);

    protected override void OnPropertyChanged(AvaloniaPropertyChangedEventArgs change)
    {
        base.OnPropertyChanged(change);
        if (change.Property == TimestampProperty)
        {
            ToolTip.SetTip(this, Timestamp is { } value ? RelativeTimeFormatter.Absolute(value, CultureInfo.CurrentCulture) : null);
            UpdateText(DateTimeOffset.Now);
        }
    }

    private void UpdateText(DateTimeOffset now)
    {
        var text = Timestamp is { } value ? RelativeTimeFormatter.Relative(value, now) : null;
        if (Text != text)
            Text = text;
    }

    protected override void OnAttachedToVisualTree(VisualTreeAttachmentEventArgs e)
    {
        base.OnAttachedToVisualTree(e);
        UpdateText(DateTimeOffset.Now);
        Attached.Add(this);
        if (_timer == null)
        {
            _timer = new DispatcherTimer(DispatcherPriority.Background) { Interval = TimeSpan.FromSeconds(30) };
            _timer.Tick += (_, _) =>
            {
                var now = DateTimeOffset.Now;
                foreach (var label in Attached)
                    label.UpdateText(now);
            };
        }
        if (!_timer.IsEnabled)
            _timer.Start();
    }

    protected override void OnDetachedFromVisualTree(VisualTreeAttachmentEventArgs e)
    {
        Attached.Remove(this);
        if (Attached.Count == 0)
            _timer?.Stop();
        base.OnDetachedFromVisualTree(e);
    }
}
