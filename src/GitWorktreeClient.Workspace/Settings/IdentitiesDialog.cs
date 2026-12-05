using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Dialogs;

namespace GitWorktreeClient.Workspace.Settings;

/// <summary>
/// The commit identities manager (R32's <c>AuthorIdentitiesWindow</c>): profiles with Add…, Edit… (or double-click),
/// Remove (confirmed, naming the identity), and detected identities offered with an explicit Add.
/// <list type="bullet">
/// <item>Opened from the command ("Edit identities…"), it is its own unit: Save writes the profiles and remaps the
/// default and repository identities; Cancel discards everything.</item>
/// <item>Opened from Settings or Repository settings (<c>deferred</c>), its button reads "Done" and the edits stay with
/// that dialog, written only when it is saved (inconsistency 15).</item>
/// </list>
/// </summary>
public sealed class IdentitiesDialog : DialogViewModel
{
    private readonly SettingsFeature _feature;
    private readonly bool _deferred;

    public IdentitiesDialog(SettingsFeature feature, IdentityEditor editor, bool deferred) : base("Commit identities")
    {
        _feature = feature;
        _deferred = deferred;
        Editor = editor;
        Width = 520;
        PrimaryText = deferred ? "Done" : "Save";
        Subtitle = deferred
            ? "Profiles you can choose as the default or for a repository. Changes are saved with the settings."
            : "Profiles you can choose as the default or for a repository.";
    }

    public IdentityEditor Editor { get; }

    public bool IsDeferred => _deferred;

    public async Task AddAsync()
    {
        var form = new IdentityFormDialog(Editor, null);
        if (await _feature.Dialogs.ShowOverAsync(form).ConfigureAwait(true))
            Editor.Add(form.Result);
    }

    public async Task EditAsync(IdentityEntry? entry)
    {
        entry ??= Editor.Selected;
        if (entry == null)
            return;
        var form = new IdentityFormDialog(Editor, entry);
        if (await _feature.Dialogs.ShowOverAsync(form).ConfigureAwait(true))
            Editor.Replace(entry, form.Result);
    }

    public async Task RemoveAsync(IdentityEntry? entry)
    {
        entry ??= Editor.Selected;
        if (entry == null)
            return;
        if (await _feature.Dialogs.ConfirmOverAsync("Remove identity?",
                "Any selection using this profile returns to the automatic Git identity.", entry.Caption, "Remove",
                destructive: true).ConfigureAwait(true))
            Editor.Remove(entry);
    }

    public void AddSuggestion(DetectedIdentity? suggestion)
    {
        if (suggestion != null)
            Editor.AddSuggestion(suggestion);
    }

    protected override Task<bool> OnAcceptingAsync(CancellationToken token)
    {
        if (!_deferred && Editor.IsDirty)
        {
            _feature.Settings.Update(Editor.ApplyTo);
            _feature.Operations.ShowNotice("Commit identities saved");
        }
        return Task.FromResult(true);
    }
}

/// <summary>"Add identity" / "Edit identity": Name and Email, both required, duplicates rejected.</summary>
public sealed class IdentityFormDialog : FormDialog
{
    private readonly IdentityEditor _editor;
    private readonly IdentityEntry? _editing;

    public IdentityFormDialog(IdentityEditor editor, IdentityEntry? editing) : base(editing == null ? "Add identity" : "Edit identity")
    {
        _editor = editor;
        _editing = editing;
        PrimaryText = editing == null ? "Add" : "Apply";
        Width = 420;
        NameField = Add(new TextField("Name", editing?.Name ?? "", "Alex Morgan", required: true));
        EmailField = Add(new TextField("Email", editing?.Email ?? "", "alex@example.com", required: true));
    }

    public TextField NameField { get; }
    public TextField EmailField { get; }

    public GitIdentity Result => new(NameField.Text.Trim(), EmailField.Text.Trim());

    protected override Task<bool> OnAcceptingAsync(CancellationToken token)
    {
        Error = _editor.Check(Result, _editing);
        return Task.FromResult(Error == null);
    }
}
