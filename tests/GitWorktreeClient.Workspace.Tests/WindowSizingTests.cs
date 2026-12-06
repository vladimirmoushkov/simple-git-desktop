using GitWorktreeClient.Workspace.Shell;

namespace GitWorktreeClient.Workspace.Tests;

/// <summary>The window fits the working area of its screen (QA Linux D11).</summary>
public sealed class WindowSizingTests
{
    [Fact]
    public void A_screen_with_room_keeps_the_design_minimum_and_the_size()
    {
        var fit = WindowSizing.Fit(1270, 810, 100, 80, 0, 0, 1920, 1040);
        Assert.Equal(new WindowFit(1040, 608, 1270, 810, 100, 80), fit);
    }

    [Fact]
    public void Scale_two_on_a_1920_by_1080_screen_shrinks_the_minimum_and_the_size_to_the_working_area()
    {
        // 1920×1080 pixels at 2.0 with a 40 px panel: a 960×520 DIP working area.
        var fit = WindowSizing.Fit(1270, 810, 1, 20, 0, 0, 960, 520);
        Assert.Equal(960, fit.MinWidth);
        Assert.Equal(520, fit.MinHeight);
        Assert.Equal(960, fit.Width);
        Assert.Equal(520, fit.Height);
        Assert.Equal((0d, 0d), (fit.X, fit.Y));
    }

    [Fact]
    public void A_window_partly_off_its_screen_moves_inside_it_and_a_small_one_keeps_its_place()
    {
        var moved = WindowSizing.Fit(1100, 700, 1800, 900, 1920, 0, 1600, 860);
        Assert.Equal((1920d, 860d - 700), (moved.X, moved.Y));
        var right = WindowSizing.Fit(1100, 700, 3000, 50, 1920, 0, 1600, 860);
        Assert.Equal(1920d + 1600 - 1100, right.X);
        var kept = WindowSizing.Fit(1100, 700, 2000, 50, 1920, 0, 1600, 860);
        Assert.Equal((2000d, 50d), (kept.X, kept.Y));
        // A size below the design minimum grows to it where the screen has room.
        Assert.Equal((1040d, 608d), (WindowSizing.Fit(900, 500, 0, 0, 0, 0, 1920, 1040).Width, WindowSizing.Fit(900, 500, 0, 0, 0, 0, 1920, 1040).Height));
    }
}
