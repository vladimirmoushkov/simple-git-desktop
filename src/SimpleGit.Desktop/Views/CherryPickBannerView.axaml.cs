using Avalonia.Controls;
using Avalonia.Markup.Xaml;

namespace SimpleGit.Desktop.Views;

/// <summary>The stopped cherry-pick's banner under the status row (bound to <c>CherryPickBanner</c>). Owner: cherry-pick feature.</summary>
public sealed partial class CherryPickBannerView : UserControl
{
    public CherryPickBannerView() => InitializeComponent();
}
