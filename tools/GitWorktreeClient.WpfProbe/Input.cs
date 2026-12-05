using System;
using System.Linq;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Automation.Peers;
using System.Windows.Automation.Provider;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;

namespace GitWorktreeClient.WpfProbe;

/// <summary>
/// Drives controls the way UI Automation clients do (automation peers), or raises real routed input events.
/// No private app method is called. Each method returns the route it used for the trace.
/// </summary>
internal static class Input
{
    /// <summary>Tab selection through TabItemAutomationPeer (ISelectionItemProvider.Select).</summary>
    public static string SelectTab(TabControl tabs, TabItem tab)
    {
        if (UIElementAutomationPeer.CreatePeerForElement(tabs) is TabControlAutomationPeer peer &&
            peer.GetChildren()?.OfType<ItemAutomationPeer>().FirstOrDefault(p => ReferenceEquals(p.Item, tab)) is { } item &&
            item.GetPattern(PatternInterface.SelectionItem) is ISelectionItemProvider selection)
        {
            selection.Select();
            return "automation:SelectionItem.Select";
        }
        tab.IsSelected = true;
        return "property:TabItem.IsSelected";
    }

    /// <summary>
    /// List or combo item selection through ListBoxItemAutomationPeer.Select, which calls
    /// Selector.SelectionChange.SelectJustThisItem: the same path a single click uses.
    /// </summary>
    public static string SelectItem(Selector selector, object item)
    {
        if (UIElementAutomationPeer.CreatePeerForElement(selector) is SelectorAutomationPeer parent)
        {
            ISelectionItemProvider provider = new ListBoxItemAutomationPeer(item, parent);
            provider.Select();
            return "automation:SelectionItem.Select";
        }
        selector.SelectedItem = item;
        return "property:Selector.SelectedItem";
    }

    /// <summary>Opens a ComboBox drop-down through ExpandCollapsePattern so its item containers exist.</summary>
    public static void Expand(ComboBox combo)
    {
        if (UIElementAutomationPeer.CreatePeerForElement(combo)?.GetPattern(PatternInterface.ExpandCollapse) is IExpandCollapseProvider provider)
            provider.Expand();
        else
            combo.IsDropDownOpen = true;
    }

    /// <summary>
    /// Picks an item in an open ComboBox like a click on it: SelectionItem.Select on the item peer, then the
    /// drop-down closes, mirroring ComboBox.NotifyComboBoxItemMouseUp (select, then Close()). The selection
    /// handler may disable the picker synchronously, so the close sets IsDropDownOpen as Close() does.
    /// </summary>
    public static string PickFromOpenComboBox(ComboBox combo, object item)
    {
        var route = SelectItem(combo, item);
        combo.IsDropDownOpen = false;
        return route + "+close";
    }

    /// <summary>ButtonAutomationPeer.Invoke: queues the click at Input priority like a real click.</summary>
    public static string Invoke(Button button)
    {
        IInvokeProvider provider = new ButtonAutomationPeer(button);
        provider.Invoke();
        return "automation:Invoke";
    }

    /// <summary>Raises MenuItem.ClickEvent (the routed event a menu click raises) without opening the menu popup.</summary>
    public static string Click(MenuItem item)
    {
        item.RaiseEvent(new RoutedEventArgs(MenuItem.ClickEvent, item));
        return "routed:MenuItem.Click";
    }

    /// <summary>TextBoxAutomationPeer IValueProvider.SetValue (raises TextChanged like typing does).</summary>
    public static string SetText(TextBox box, string text)
    {
        IValueProvider provider = new TextBoxAutomationPeer(box);
        provider.SetValue(text);
        return "automation:Value.SetValue";
    }

    /// <summary>
    /// Raises PreviewKeyDown/KeyDown/PreviewKeyUp/KeyUp routed events on target. KeyDown reaches the window's
    /// KeyBindings through CommandManager's class handler, as a physical key press does.
    /// </summary>
    public static string Key(UIElement target, Key key)
    {
        // A control on a hidden tab has no PresentationSource; key events still route on the element itself.
        var source = PresentationSource.FromVisual(target) ?? PresentationSource.FromVisual(Application.Current.MainWindow)
            ?? throw new InvalidOperationException("No presentation source");
        Raise(Keyboard.PreviewKeyDownEvent, Keyboard.KeyDownEvent);
        Raise(Keyboard.PreviewKeyUpEvent, Keyboard.KeyUpEvent);
        return "routed:Keyboard." + key;

        void Raise(RoutedEvent preview, RoutedEvent bubble)
        {
            var first = new KeyEventArgs(Keyboard.PrimaryDevice, source, Environment.TickCount, key) { RoutedEvent = preview };
            target.RaiseEvent(first);
            if (first.Handled)
                return;
            target.RaiseEvent(new KeyEventArgs(Keyboard.PrimaryDevice, source, Environment.TickCount, key) { RoutedEvent = bubble });
        }
    }
}
