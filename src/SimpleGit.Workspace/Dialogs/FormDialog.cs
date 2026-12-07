using System.Collections.ObjectModel;
using System.ComponentModel;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Threading;

namespace SimpleGit.Workspace.Dialogs;

/// <summary>
/// Base of a form dialog: a list of fields rendered by the generic form template (label above, hint or error below),
/// with per-field validation and an asynchronous accept. A feature adds its dialog by subclassing this and adding
/// fields in the constructor; override <see cref="DialogViewModel"/>'s OnAcceptingAsync for checks that need Git.
/// </summary>
public abstract class FormDialog : DialogViewModel
{
    protected FormDialog(string title) : base(title)
    {
        Fields.CollectionChanged += (_, e) =>
        {
            foreach (FormField field in e.NewItems ?? Array.Empty<FormField>())
            {
                field.Owner = this;
                field.PropertyChanged += OnFieldChanged;
            }
            RaiseCanAccept();
        };
    }

    public ObservableCollection<FormField> Fields { get; } = [];

    /// <summary>The picker service, set by <see cref="DialogService"/> when the dialog is shown.</summary>
    public IFilePicker? Files { get; internal set; }

    public override bool CanAccept => base.CanAccept && Fields.All(item => item.IsValid) && Validate() == null;

    /// <summary>Cross-field validation: return a message to show in the footer and disable the primary button.</summary>
    protected virtual string? Validate() => null;

    protected T Add<T>(T field) where T : FormField
    {
        Fields.Add(field);
        return field;
    }

    private void OnFieldChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (e.PropertyName is nameof(FormField.IsValid) or nameof(TextField.Text) or nameof(ChoiceField.Selected)
            or nameof(CheckField.IsChecked))
        {
            Error = null;
            RaiseCanAccept();
        }
    }
}

/// <summary>A field in a <see cref="FormDialog"/>.</summary>
public abstract class FormField : ObservableObject
{
    private string? _hint;
    private bool _isEnabled = true;
    private bool _isVisible = true;
    private bool _touched;

    protected FormField(string label)
    {
        Label = label;
    }

    public FormDialog? Owner { get; internal set; }

    public string Label { get; }

    /// <summary>Muted line under the field ("The folder is created. It must not exist yet.").</summary>
    public string? Hint { get => _hint; set { if (Set(ref _hint, value)) Raise(nameof(HintOrError)); } }

    public bool IsEnabled { get => _isEnabled; set => Set(ref _isEnabled, value); }
    public bool IsVisible { get => _isVisible; set => Set(ref _isVisible, value); }

    /// <summary>The validation message, or null when valid.</summary>
    public abstract string? ValidationError { get; }

    public bool IsValid => !_isVisible || !_isEnabled || ValidationError == null;

    /// <summary>The error is shown only once the user has edited the field (no red text on open).</summary>
    public string? ShownError => _touched ? ValidationError : null;

    public bool HasShownError => ShownError != null;

    public string? HintOrError => ShownError ?? _hint;

    protected void Changed()
    {
        _touched = true;
        Revalidate();
    }

    /// <summary>
    /// What the validation reads changed (data that arrived behind the open dialog): the field is checked again without
    /// counting as edited, so an untouched field still shows no error.
    /// </summary>
    public void Revalidate()
    {
        Raise(nameof(ValidationError));
        Raise(nameof(IsValid));
        Raise(nameof(ShownError));
        Raise(nameof(HasShownError));
        Raise(nameof(HintOrError));
    }
}

public sealed class TextField : FormField
{
    private string _text;

    public TextField(string label, string text = "", string? placeholder = null, bool required = false,
        Func<string, string?>? validate = null) : base(label)
    {
        _text = text;
        Placeholder = placeholder;
        Required = required;
        ValidateText = validate;
    }

    public string Text { get => _text; set { if (Set(ref _text, value ?? "")) Changed(); } }
    public string? Placeholder { get; }
    public bool Required { get; }
    public bool IsMultiline { get; init; }
    public bool IsMonospace { get; init; }
    public Func<string, string?>? ValidateText { get; }

    public override string? ValidationError =>
        Required && string.IsNullOrWhiteSpace(_text) ? $"Enter {Label.ToLowerInvariant()}." : ValidateText?.Invoke(_text);
}

public enum PathPickMode { Folder, OpenFile, SaveFile }

/// <summary>A path text box with a browse button that opens the native picker.</summary>
public sealed class PathField : FormField
{
    private string _text;

    public PathField(string label, PathPickMode mode, string text = "", bool required = false,
        Func<string, string?>? validate = null, IReadOnlyList<FileFilter>? filters = null) : base(label)
    {
        _text = text;
        Mode = mode;
        Required = required;
        ValidateText = validate;
        Filters = filters;
    }

    public string Text { get => _text; set { if (Set(ref _text, value ?? "")) Changed(); } }
    public PathPickMode Mode { get; }
    public bool Required { get; }
    public Func<string, string?>? ValidateText { get; }
    public IReadOnlyList<FileFilter>? Filters { get; }
    public string BrowseTooltip => Mode == PathPickMode.Folder ? "Choose a folder" : "Choose a file";

    public override string? ValidationError =>
        Required && string.IsNullOrWhiteSpace(_text) ? $"Choose {Label.ToLowerInvariant()}." : ValidateText?.Invoke(_text);

    /// <summary>Opens the picker (for command bindings).</summary>
    public void Browse() => _ = BrowseAsync();

    public async Task BrowseAsync()
    {
        if (Owner?.Files is not { } files)
            return;
        var start = string.IsNullOrWhiteSpace(_text) ? null
            : Directory.Exists(_text) ? _text : Path.GetDirectoryName(_text);
        var picked = Mode switch
        {
            PathPickMode.Folder => await files.PickFolderAsync(Label, start).ConfigureAwait(true),
            PathPickMode.OpenFile => await files.PickFileAsync(Label, start, Filters).ConfigureAwait(true),
            _ => await files.PickSaveFileAsync(Label, Path.GetFileName(_text), start, Filters).ConfigureAwait(true)
        };
        if (picked != null)
            Text = picked;
    }
}

/// <summary>A choice from a list (optionally editable: the text must then be one of the items unless free text is allowed).</summary>
public sealed class ChoiceField : FormField
{
    private readonly ObservableCollection<object> _items;
    private object? _selected;

    public ChoiceField(string label, IReadOnlyList<object> items, object? selected = null, bool required = true) : base(label)
    {
        _items = new ObservableCollection<object>(items);
        _selected = selected ?? (items.Count > 0 ? items[0] : null);
        Required = required;
    }

    public IReadOnlyList<object> Items => _items;

    /// <summary>
    /// Replaces the choices in place (they arrived behind the open dialog), so an open list keeps its selection: the
    /// chosen item stays while it is still listed, otherwise the first item is chosen.
    /// </summary>
    public void SetItems(IReadOnlyList<object> items)
    {
        for (var index = _items.Count - 1; index >= 0; index--)
            if (!items.Contains(_items[index]))
                _items.RemoveAt(index);
        for (var index = 0; index < items.Count; index++)
        {
            var at = -1;
            for (var probe = index; probe < _items.Count && at < 0; probe++)
                if (Equals(_items[probe], items[index]))
                    at = probe;
            if (at == index)
                continue;
            if (at > index)
                _items.Move(at, index);
            else
                _items.Insert(index, items[index]);
        }
        while (_items.Count > items.Count)
            _items.RemoveAt(_items.Count - 1);
        if (_selected == null || !_items.Contains(_selected))
            Selected = _items.Count > 0 ? _items[0] : null;
    }
    public bool Required { get; }
    public object? Selected { get => _selected; set { if (Set(ref _selected, value)) Changed(); } }

    public override string? ValidationError => Required && _selected == null ? $"Choose {Label.ToLowerInvariant()}." : null;
}

public sealed class CheckField : FormField
{
    private bool _isChecked;

    public CheckField(string label, bool isChecked = false) : base(label)
    {
        _isChecked = isChecked;
    }

    public bool IsChecked { get => _isChecked; set { if (Set(ref _isChecked, value)) Changed(); } }
    public override string? ValidationError => null;
}

/// <summary>A paragraph of text inside the form (no input).</summary>
public sealed class NoteField : FormField
{
    public NoteField(string text) : base("")
    {
        Text = text;
    }

    public string Text { get; }
    public override string? ValidationError => null;
}

