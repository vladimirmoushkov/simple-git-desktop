using Avalonia.Controls;
using Avalonia.Markup.Xaml;

namespace SimpleGit.Desktop.Views.Dialogs;

/// <summary>Body of the cherry-pick dialog (registered with <see cref="DialogViews"/>). Owner: cherry-pick feature.</summary>
public sealed partial class CherryPickDialogView : UserControl
{
    public CherryPickDialogView() => InitializeComponent();
}
