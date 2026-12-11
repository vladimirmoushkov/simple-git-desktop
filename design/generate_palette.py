"""Generates src/SimpleGit.Desktop/Theme/Palette.axaml from design/palette.json.

Run from the repository root:  python design/generate_palette.py
Run design/check_contrast.py design/palette.json design/contrast-checks.json first; it must report 0 failures.

Every token becomes a brush `Sg<Name>` and a color `Sg<Name>Color` in the Light and Dark theme
dictionaries. The stock Fluent control resources listed below are pointed at the same tokens, so
text fields, menus, tooltips and scrollbars cannot drift from the checked palette.
"""
import json, pathlib

root = pathlib.Path(__file__).resolve().parent.parent
themes = json.loads((root / "design" / "palette.json").read_text(encoding="utf-8"))

# Fluent brush resource -> palette token.
FLUENT_BRUSHES = {
    "TextControlBackground": "FieldBg",
    "TextControlBackgroundPointerOver": "FieldBg",
    "TextControlBackgroundFocused": "FieldBg",
    "TextControlBackgroundDisabled": "PanelAltBg",
    "TextControlBorderBrush": "LineStrong",
    "TextControlBorderBrushPointerOver": "TextSubtle",
    "TextControlBorderBrushFocused": "Accent",
    "TextControlBorderBrushDisabled": "Line",
    "TextControlForeground": "Text",
    "TextControlForegroundPointerOver": "Text",
    "TextControlForegroundFocused": "Text",
    "TextControlForegroundDisabled": "TextDisabled",
    "TextControlPlaceholderForeground": "TextSubtle",
    "TextControlSelectionHighlightColor": "SelectionBg",
    "TextControlButtonForeground": "TextMuted",
    "TextControlButtonForegroundPointerOver": "Text",
    "TextControlButtonForegroundPressed": "Text",
    "TextControlButtonBackgroundPointerOver": "RowHover",
    "TextControlButtonBackgroundPressed": "RowSelected",
    "ToolTipBackground": "TooltipBg",
    "ToolTipForeground": "TooltipText",
    "ToolTipBorderBrush": "TooltipBg",
    "MenuFlyoutPresenterBackground": "RaisedBg",
    "MenuFlyoutPresenterBorderBrush": "PopupLine",
    "MenuFlyoutItemBackgroundPointerOver": "RowHover",
    "MenuFlyoutItemBackgroundPressed": "RowSelected",
    "MenuFlyoutItemForeground": "Text",
    "MenuFlyoutItemForegroundPointerOver": "Text",
    "MenuFlyoutItemForegroundPressed": "Text",
    "MenuFlyoutItemForegroundDisabled": "TextDisabled",
    "MenuFlyoutItemKeyboardAcceleratorTextForeground": "TextSubtle",
    "MenuFlyoutItemKeyboardAcceleratorTextForegroundPointerOver": "TextSubtle",
    "MenuFlyoutItemKeyboardAcceleratorTextForegroundPressed": "TextSubtle",
    "MenuFlyoutItemKeyboardAcceleratorTextForegroundDisabled": "TextDisabled",
    "MenuFlyoutSubItemChevron": "TextMuted",
    "MenuFlyoutSubItemChevronPointerOver": "Text",
    "MenuFlyoutSubItemChevronPressed": "Text",
    "MenuFlyoutSubItemChevronSubMenuOpened": "Text",
    "MenuFlyoutSubItemChevronDisabled": "TextDisabled",
    "FlyoutPresenterBackground": "RaisedBg",
    "FlyoutBorderThemeBrush": "PopupLine",
    "ScrollBarPanningThumbBackground": "ScrollThumb",
    "ScrollBarThumbFillPointerOver": "ScrollThumbHover",
    "ScrollBarThumbFillPressed": "ScrollThumbHover",
    "ScrollBarButtonArrowForeground": "TextSubtle",
    "ScrollBarButtonArrowForegroundPointerOver": "Text",
    "ScrollBarButtonArrowForegroundPressed": "Text",
    "SystemControlForegroundBaseHighBrush": "Text",
    "SystemControlBackgroundAltHighBrush": "PanelBg",
    "SystemRegionBrush": "PanelBg",
    "SystemControlHighlightAccentBrush": "Accent",
    "SystemControlBackgroundBaseLowBrush": "PanelAltBg",
    "SystemControlErrorTextForegroundBrush": "Danger",
    "SystemControlDisabledBaseMediumLowBrush": "TextDisabled",
    "SystemControlForegroundBaseMediumLowBrush": "Line",
    # Combo box
    "ComboBoxBackground": "FieldBg",
    "ComboBoxBackgroundPointerOver": "FieldBg",
    "ComboBoxBackgroundPressed": "FieldBg",
    "ComboBoxBackgroundUnfocused": "FieldBg",
    "ComboBoxBackgroundDisabled": "PanelAltBg",
    "ComboBoxBorderBrush": "LineStrong",
    "ComboBoxBorderBrushPointerOver": "TextSubtle",
    "ComboBoxBorderBrushPressed": "Accent",
    "ComboBoxBorderBrushDisabled": "Line",
    "ComboBoxBackgroundBorderBrushFocused": "Accent",
    "ComboBoxBackgroundBorderBrushUnfocused": "LineStrong",
    "ComboBoxForeground": "Text",
    "ComboBoxForegroundFocused": "Text",
    "ComboBoxForegroundFocusedPressed": "Text",
    "ComboBoxForegroundDisabled": "TextDisabled",
    "ComboBoxPlaceHolderForeground": "TextSubtle",
    "ComboBoxPlaceHolderForegroundFocusedPressed": "TextSubtle",
    "ComboBoxDropDownGlyphForeground": "TextMuted",
    "ComboBoxDropDownGlyphForegroundFocused": "TextMuted",
    "ComboBoxDropDownGlyphForegroundFocusedPressed": "Text",
    "ComboBoxDropDownGlyphForegroundDisabled": "TextDisabled",
    "ComboBoxDropDownBackground": "RaisedBg",
    "ComboBoxDropDownBorderBrush": "PopupLine",
    "ComboBoxItemBackgroundPointerOver": "RowHover",
    "ComboBoxItemBackgroundPressed": "RowSelectedInactive",
    "ComboBoxItemBackgroundSelected": "RowSelected",
    "ComboBoxItemBackgroundSelectedPointerOver": "RowSelected",
    "ComboBoxItemBackgroundSelectedPressed": "RowSelected",
    "ComboBoxItemForeground": "Text",
    "ComboBoxItemForegroundPointerOver": "Text",
    "ComboBoxItemForegroundPressed": "Text",
    "ComboBoxItemForegroundSelected": "Text",
    "ComboBoxItemForegroundSelectedPointerOver": "Text",
    "ComboBoxItemForegroundSelectedPressed": "Text",
    "ComboBoxItemForegroundDisabled": "TextDisabled",
}

# Check box: the same token for every interaction state unless listed.
for _state in ("Unchecked", "Checked", "Indeterminate"):
    for _suffix in ("", "PointerOver", "Pressed"):
        FLUENT_BRUSHES[f"CheckBoxForeground{_state}{_suffix}"] = "Text"
    FLUENT_BRUSHES[f"CheckBoxForeground{_state}Disabled"] = "TextDisabled"
    for _suffix in ("", "PointerOver", "Pressed"):
        FLUENT_BRUSHES[f"CheckBoxCheckGlyphForeground{_state}{_suffix}"] = "AccentText"
    FLUENT_BRUSHES[f"CheckBoxCheckGlyphForeground{_state}Disabled"] = "PanelBg"
FLUENT_BRUSHES.update({
    "CheckBoxCheckBackgroundFillUnchecked": "FieldBg",
    "CheckBoxCheckBackgroundFillUncheckedPointerOver": "FieldBg",
    "CheckBoxCheckBackgroundFillUncheckedPressed": "RowHover",
    "CheckBoxCheckBackgroundFillUncheckedDisabled": "PanelAltBg",
    "CheckBoxCheckBackgroundStrokeUnchecked": "LineStrong",
    "CheckBoxCheckBackgroundStrokeUncheckedPointerOver": "TextSubtle",
    "CheckBoxCheckBackgroundStrokeUncheckedPressed": "TextSubtle",
    "CheckBoxCheckBackgroundStrokeUncheckedDisabled": "Line",
})
for _state in ("Checked", "Indeterminate"):
    FLUENT_BRUSHES[f"CheckBoxCheckBackgroundFill{_state}"] = "Accent"
    FLUENT_BRUSHES[f"CheckBoxCheckBackgroundFill{_state}PointerOver"] = "AccentHover"
    FLUENT_BRUSHES[f"CheckBoxCheckBackgroundFill{_state}Pressed"] = "AccentPressed"
    FLUENT_BRUSHES[f"CheckBoxCheckBackgroundFill{_state}Disabled"] = "TextDisabled"
    FLUENT_BRUSHES[f"CheckBoxCheckBackgroundStroke{_state}"] = "Accent"
    FLUENT_BRUSHES[f"CheckBoxCheckBackgroundStroke{_state}PointerOver"] = "AccentHover"
    FLUENT_BRUSHES[f"CheckBoxCheckBackgroundStroke{_state}Pressed"] = "AccentPressed"
    FLUENT_BRUSHES[f"CheckBoxCheckBackgroundStroke{_state}Disabled"] = "TextDisabled"

# Fluent color resource -> palette token.
FLUENT_COLORS = {
    "SystemAccentColor": "Accent",
    "SystemAccentColorDark1": "AccentHover",
    "SystemAccentColorDark2": "AccentPressed",
    "SystemAccentColorDark3": "AccentPressed",
    "SystemAccentColorLight1": "AccentHover",
    "SystemAccentColorLight2": "AccentHover",
    "SystemAccentColorLight3": "AccentHover",
    "ScrollBarThumbBackgroundColor": "ScrollThumb",
}

out = ['<!-- Generated by design/generate_palette.py from design/palette.json. Do not edit by hand. -->',
       '<ResourceDictionary xmlns="https://github.com/avaloniaui"',
       '                    xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml">',
       '  <ResourceDictionary.ThemeDictionaries>']
for variant in ("light", "dark"):
    tokens = themes[variant]
    out.append(f'    <ResourceDictionary x:Key="{variant.capitalize()}">')
    for key, value in tokens.items():
        out.append(f'      <Color x:Key="Sg{key}Color">{value}</Color>')
        out.append(f'      <SolidColorBrush x:Key="Sg{key}" Color="{value}" />')
    out.append('      <!-- Stock control resources -->')
    for key, token in FLUENT_BRUSHES.items():
        out.append(f'      <SolidColorBrush x:Key="{key}" Color="{tokens[token]}" />')
    for key, token in FLUENT_COLORS.items():
        out.append(f'      <Color x:Key="{key}">{tokens[token]}</Color>')
    out.append('    </ResourceDictionary>')
out += ['  </ResourceDictionary.ThemeDictionaries>', '</ResourceDictionary>', '']
target = root / "src" / "SimpleGit.Desktop" / "Theme" / "Palette.axaml"
target.write_text("\n".join(out), encoding="utf-8")
print(f"wrote {target} ({len(themes['light'])} tokens per theme, {len(FLUENT_BRUSHES) + len(FLUENT_COLORS)} stock overrides)")

# The Rust edition: crates/sgd_app/src/palette.rs, one field per token (snake_case), the same values.
import re


def snake(name):
    return re.sub(r"(?<!^)(?=[A-Z])", "_", name).lower()


def rgba_literal(value):
    """'#RRGGBB' or '#AARRGGBB' (Avalonia's order) as GPUI's 0xRRGGBBAA."""
    digits = value.lstrip("#").lower()
    if len(digits) == 6:
        return f"0x{digits}ff"
    if len(digits) == 8:
        return f"0x{digits[2:]}{digits[:2]}"
    raise ValueError(f"unexpected colour {value}")


if list(themes["light"]) != list(themes["dark"]):
    raise SystemExit("palette.json: the light and dark themes must list the same tokens in the same order")
names = [snake(key) for key in themes["light"]]
rust = [
    "//! Colours from `design/palette.json`, the same tokens as the `Sg…` theme resources of the C# app. Generated by",
    "//! `design/generate_palette.py`: do not edit by hand. `Palette::light()` / `Palette::dark()`; read with",
    "//! `cx.global::<Palette>()` or `Palette::get(cx)`.",
    "",
    "use gpui::{App, Global, Hsla, rgba};",
    "",
    "#[derive(Clone, Copy, Debug)]",
    "pub struct Palette {",
    "    pub is_dark: bool,",
]
rust += [f"    pub {name}: Hsla," for name in names]
rust += [
    "}",
    "",
    "impl Global for Palette {}",
    "",
    "impl Palette {",
    "    pub fn get(cx: &App) -> &Palette {",
    "        cx.global::<Palette>()",
    "    }",
]
width = max(len(f"            {name}: rgba(0x00000000).into(),") for name in names)
for variant in ("light", "dark"):
    rust += ["", f"    pub fn {variant}() -> Palette {{", "        Palette {", f"            is_dark: {'true' if variant == 'dark' else 'false'},"]
    for key, name in zip(themes[variant], names):
        value = themes[variant][key]
        line = f"            {name}: rgba({rgba_literal(value)}).into(),"
        rust.append(f"{line.ljust(width)} // {value}")
    rust += ["        }", "    }"]
rust += ["}", ""]
rust_target = root / "crates" / "sgd_app" / "src" / "palette.rs"
rust_target.write_text("\n".join(rust), encoding="utf-8", newline="\n")
print(f"wrote {rust_target}")
