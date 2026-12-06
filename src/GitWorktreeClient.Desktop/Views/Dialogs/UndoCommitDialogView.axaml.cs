using Avalonia.Controls;
using Avalonia.Markup.Xaml;

namespace GitWorktreeClient.Desktop.Views.Dialogs;

/// <summary>Body of the undo confirmation (registered with <see cref="DialogViews"/>). Owner: history feature.</summary>
public sealed partial class UndoCommitDialogView : UserControl
{
    public UndoCommitDialogView() => InitializeComponent();
}
