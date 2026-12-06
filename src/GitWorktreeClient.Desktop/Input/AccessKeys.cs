using System.Runtime.CompilerServices;
using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Data;

namespace GitWorktreeClient.Desktop.Input;

/// <summary>
/// Access-key text ("_Add…", "Chec_k connection") is for the keyboard, not for screen readers: a button, label or menu
/// item whose text carries an access key gets the text without the marker as its automation name ("Add…") and the key
/// as its automation access key ("Alt+A"). Both are set below local values, so an explicit
/// <c>AutomationProperties.Name</c> still wins. Covers text set as the content or header, and an
/// <see cref="AccessText"/> inside a button or label (the selector footer commands, field labels).
/// </summary>
public static class AccessKeys
{
    private static readonly ConditionalWeakTable<Control, Applied> Values = new();
    private static bool _installed;

    /// <summary>Registers the class handlers once per process (App.Initialize).</summary>
    public static void Install()
    {
        if (_installed)
            return;
        _installed = true;
        ContentControl.ContentProperty.Changed.AddClassHandler<ContentControl>((control, _) =>
        {
            if (IsOwner(control) && control.Content is string text)
                Apply(control, text);
            else if (IsOwner(control) && control.Content is not AccessText)
                Apply(control, null);
        });
        HeaderedSelectingItemsControl.HeaderProperty.Changed.AddClassHandler<MenuItem>((item, _) =>
            Apply(item, item.Header as string));
        AccessText.TextProperty.Changed.AddClassHandler<AccessText>((text, _) => ApplyFrom(text));
        StyledElement.ParentProperty.Changed.AddClassHandler<AccessText>((text, _) => ApplyFrom(text));
    }

    /// <summary>The text without access-key markers: "_Add…" → "Add…", "a__b" → "a_b".</summary>
    public static string Strip(string text)
    {
        if (!text.Contains('_', StringComparison.Ordinal))
            return text;
        var builder = new System.Text.StringBuilder(text.Length);
        for (var index = 0; index < text.Length; index++)
        {
            if (text[index] == '_' && index + 1 < text.Length)
            {
                index++;
                builder.Append(text[index]);
                continue;
            }
            builder.Append(text[index]);
        }
        return builder.ToString();
    }

    /// <summary>The access key of the text ("Chec_k connection" → 'K'), or null when it has none.</summary>
    public static char? KeyOf(string? text)
    {
        if (text == null)
            return null;
        for (var index = 0; index < text.Length - 1; index++)
        {
            if (text[index] != '_')
                continue;
            if (text[index + 1] != '_')
                return char.ToUpperInvariant(text[index + 1]);
            index++;
        }
        return null;
    }

    private static void ApplyFrom(AccessText text)
    {
        if (OwnerOf(text) is { } owner)
            Apply(owner, text.Text);
    }

    private static bool IsOwner(Control control) => control is Button or Label or MenuItem;

    /// <summary>The button or label an access text belongs to (its nearest such ancestor within the same control).</summary>
    private static Control? OwnerOf(AccessText text)
    {
        for (var parent = text.Parent; parent != null; parent = parent.Parent)
        {
            if (parent is Control control && IsOwner(control))
                return control;
            if (parent is TemplatedControl or ItemsControl)
                return null;
        }
        return null;
    }

    private static void Apply(Control control, string? text)
    {
        if (Values.TryGetValue(control, out var previous))
        {
            previous.Name?.Dispose();
            previous.Key?.Dispose();
            Values.Remove(control);
        }
        if (KeyOf(text) is not { } key)
            return;
        Values.Add(control, new Applied(
            control.SetValue(AutomationProperties.NameProperty, Strip(text!), BindingPriority.Style),
            control.SetValue(AutomationProperties.AccessKeyProperty, $"Alt+{key}", BindingPriority.Style)));
    }

    private sealed record Applied(IDisposable? Name, IDisposable? Key);
}
