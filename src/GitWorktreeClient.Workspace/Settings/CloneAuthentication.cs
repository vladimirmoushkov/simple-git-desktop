using System.ComponentModel;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Dialogs;
using GitWorktreeClient.Workspace.Header;

namespace GitWorktreeClient.Workspace.Settings;

/// <summary>
/// The clone dialog's authentication slot (<see cref="Shell.TitleBarViewModel.AuthenticationChoice"/>) filled with the
/// settings area's authentication fields: one <see cref="ContentField"/> rendered by <c>AuthenticationFieldsView</c>
/// (access keys Alt+T, Alt+S, Alt+P; the clone dialog's own fields have none). After the clone the header saves the
/// choice for origin with <see cref="RemoteAuthenticationStore.Save"/>.
/// </summary>
public sealed class CloneAuthentication : IAuthenticationChoice
{
    private readonly ContentField _field;

    public CloneAuthentication(AuthenticationFieldsViewModel fields)
    {
        Model = fields;
        _field = new ContentField(fields, () => fields.ValidationError);
        fields.Changed += _field.Revalidate;
        fields.PropertyChanged += OnFieldsChanged;
        Fields = [_field];
    }

    public AuthenticationFieldsViewModel Model { get; }

    public IReadOnlyList<FormField> Fields { get; }

    public GitAuthentication? Authentication => Model.Value;

    public void SetUrl(string url) => Model.Url = url;

    public async Task<string?> CheckAsync(CancellationToken token)
    {
        var problem = await Model.CheckAsync(token).ConfigureAwait(true);
        _field.Revalidate();
        return problem;
    }

    private void OnFieldsChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (e.PropertyName == nameof(AuthenticationFieldsViewModel.ValidationError))
            _field.Revalidate();
    }
}
