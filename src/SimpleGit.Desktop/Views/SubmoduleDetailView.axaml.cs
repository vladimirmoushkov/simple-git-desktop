using Avalonia.Controls;
using Avalonia.Markup.Xaml;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Desktop.Views;

/// <summary>A submodule in the comparison area: binds <see cref="SubmoduleDetail"/>. Owner: changes feature.</summary>
public sealed partial class SubmoduleDetailView : UserControl
{
    public SubmoduleDetailView()
    {
        InitializeComponent();
    }

    public void Attach(SubmoduleDetail detail) => DataContext = detail;

    /// <summary>Focus target for F6: the first action shown (the primary one first), else the body.</summary>
    public Control FocusTarget =>
        Actions.Children.OfType<Button>().FirstOrDefault(button => button.IsVisible && button.Classes.Contains("primary"))
        ?? Actions.Children.OfType<Button>().FirstOrDefault(button => button.IsVisible) ?? (Control)Body;
}
