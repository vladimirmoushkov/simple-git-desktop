using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Dialogs;
using GitWorktreeClient.Workspace.Header;

namespace GitWorktreeClient.Workspace.Settings;

/// <summary>
/// The clone dialog's authentication slot (<see cref="Shell.TitleBarViewModel.AuthenticationChoice"/>) filled with the
/// settings area's <see cref="AuthenticationFormField"/> (rendered by <c>AuthenticationFieldsView</c>; access keys
/// Alt+T, Alt+S, Alt+P, none of which the clone dialog's own fields use). After the clone the header saves the choice
/// for origin with <see cref="RemoteAuthenticationStore.Save"/>.
/// </summary>
public sealed class SettingsAuthenticationChoice(AuthenticationFormField field) : IAuthenticationChoice
{
    public AuthenticationFormField Field { get; } = field;

    public IReadOnlyList<FormField> Fields => [Field];

    public GitAuthentication? Authentication => Field.Authentication;

    /// <summary>
    /// The settings area's rules for this OS (<see cref="AuthenticationRules.Problem"/>), paths checked again on a
    /// worker. Not Core's <c>Validate</c>, which refuses SSH clients without <c>.exe</c> on macOS and Linux; the clone
    /// itself goes through <see cref="SettingsFeature.Route"/> there.
    /// </summary>
    public Task<string?> CheckAsync(string url, CancellationToken token)
    {
        Field.Fields.Url = url;
        return Field.Fields.CheckAsync(token);
    }
}
