using System.ComponentModel;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Dialogs;

namespace GitWorktreeClient.Workspace.Settings;

/// <summary>
/// The authentication fields as one <see cref="FormField"/>, for form dialogs such as the clone dialog: it follows a
/// URL field, validates with the mode, and renders with <c>AuthenticationFieldsView</c> (the desktop registers the
/// template). <see cref="Authentication"/> is null for Git defaults.
/// </summary>
public sealed class AuthenticationFormField : FormField
{
    public AuthenticationFormField(AuthenticationFieldsViewModel fields, TextField? url = null) : base("")
    {
        Fields = fields;
        Fields.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(AuthenticationFieldsViewModel.ValidationError))
                Changed();
        };
        if (url != null)
        {
            Fields.Url = url.Text;
            url.PropertyChanged += (_, e) =>
            {
                if (e.PropertyName == nameof(TextField.Text))
                    Fields.Url = url.Text;
            };
        }
    }

    public AuthenticationFieldsViewModel Fields { get; }

    public GitAuthentication? Authentication => Fields.Value;

    public override string? ValidationError => Fields.ValidationError;
}
