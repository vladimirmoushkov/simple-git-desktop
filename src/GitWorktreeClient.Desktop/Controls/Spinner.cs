using Avalonia;
using Avalonia.Animation.Easings;
using Avalonia.Rendering.Composition;
using Avalonia.Rendering.Composition.Animations;

namespace GitWorktreeClient.Desktop.Controls;

/// <summary>
/// Turns a busy indicator (one turn every 0.9 s, linear) on the render thread: a composition animation of the
/// element's own visual instead of a style animation of a <c>RotateTransform</c>. A style animation ticks the UI thread
/// and commits a frame every frame while an operation runs; with Avalonia's one-batch-in-flight throttle, any input that
/// arrives then (Cancel, a tab) waits for the render thread before its frame can even be committed. The composition
/// animation keeps the UI thread idle, so acknowledgements are committed in the input's own turn.
/// </summary>
public static class Spinner
{
    public static readonly AttachedProperty<bool> IsSpinningProperty =
        AvaloniaProperty.RegisterAttached<Visual, bool>("IsSpinning", typeof(Spinner));

    private static readonly TimeSpan Turn = TimeSpan.FromSeconds(0.9);
    private const string Property = "RotationAngle";

    static Spinner()
    {
        IsSpinningProperty.Changed.AddClassHandler<Visual>((visual, _) => Update(visual));
    }

    public static bool GetIsSpinning(Visual visual) => visual.GetValue(IsSpinningProperty);

    public static void SetIsSpinning(Visual visual, bool value) => visual.SetValue(IsSpinningProperty, value);

    private static readonly System.Runtime.CompilerServices.ConditionalWeakTable<Visual, State> States = new();

    private sealed class State
    {
        public bool Running;
        public Size Size;
    }

    private static void Update(Visual visual)
    {
        var state = States.GetValue(visual, target =>
        {
            target.AttachedToVisualTree += (_, _) => Update(target);
            target.DetachedFromVisualTree += (_, _) => States.GetValue(target, _ => new State()).Running = false;
            // The rotation centre follows the element's size.
            target.PropertyChanged += (_, e) =>
            {
                if (e.Property == Visual.BoundsProperty && target.GetValue(IsSpinningProperty))
                    Update(target);
            };
            return new State();
        });
        if (ElementComposition.GetElementVisual(visual) is not { } composition)
            return;
        var spin = visual.GetValue(IsSpinningProperty);
        if (!spin)
        {
            if (state.Running)
            {
                composition.StopAnimation(Property);
                composition.RotationAngle = 0;
                state.Running = false;
            }
            return;
        }
        var size = visual.Bounds.Size;
        if (state.Running && size == state.Size)
            return;
        state.Size = size;
        composition.CenterPoint = new Vector3D(size.Width / 2, size.Height / 2, 0);
        if (state.Running)
            return;
        var animation = composition.Compositor.CreateScalarKeyFrameAnimation();
        animation.InsertKeyFrame(0f, 0f, new LinearEasing());
        animation.InsertKeyFrame(1f, MathF.Tau, new LinearEasing());
        animation.Duration = Turn;
        animation.IterationBehavior = AnimationIterationBehavior.Forever;
        composition.StartAnimation(Property, animation);
        state.Running = true;
    }
}
