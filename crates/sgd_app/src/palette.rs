//! Colours from `design/palette.json` (generated once for the proof of concept; same tokens as the `Sg…` theme
//! resources). `Palette::light()` / `Palette::dark()`; read with `cx.global::<Palette>()` or `Palette::get(cx)`.

use gpui::{App, Global, Hsla, rgba};

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub is_dark: bool,
    pub chrome_bg: Hsla,
    pub chrome_text: Hsla,
    pub chrome_muted: Hsla,
    pub chrome_hover: Hsla,
    pub chrome_line: Hsla,
    pub chrome_accent: Hsla,
    pub chrome_danger: Hsla,
    pub chrome_warning: Hsla,
    pub selector_bg: Hsla,
    pub selector_hover: Hsla,
    pub selector_open: Hsla,
    pub selector_line: Hsla,
    pub selector_text: Hsla,
    pub selector_muted: Hsla,
    pub sync_bg: Hsla,
    pub sync_hover: Hsla,
    pub sync_text: Hsla,
    pub panel_bg: Hsla,
    pub panel_alt_bg: Hsla,
    pub surface_bg: Hsla,
    pub raised_bg: Hsla,
    pub field_bg: Hsla,
    pub line: Hsla,
    pub line_strong: Hsla,
    pub text: Hsla,
    pub text_muted: Hsla,
    pub text_subtle: Hsla,
    pub text_disabled: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_pressed: Hsla,
    pub accent_text: Hsla,
    pub accent_soft: Hsla,
    pub accent_soft_hover: Hsla,
    pub focus_ring: Hsla,
    pub row_hover: Hsla,
    pub row_selected: Hsla,
    pub row_selected_inactive: Hsla,
    pub danger: Hsla,
    pub danger_soft: Hsla,
    pub warning: Hsla,
    pub warning_soft: Hsla,
    pub warning_line: Hsla,
    pub success: Hsla,
    pub status_added: Hsla,
    pub status_modified: Hsla,
    pub status_deleted: Hsla,
    pub status_renamed: Hsla,
    pub status_conflict: Hsla,
    pub diff_added_bg: Hsla,
    pub diff_added_inline: Hsla,
    pub diff_added_gutter: Hsla,
    pub diff_added_mark: Hsla,
    pub diff_removed_bg: Hsla,
    pub diff_removed_inline: Hsla,
    pub diff_removed_gutter: Hsla,
    pub diff_removed_mark: Hsla,
    pub diff_filler_bg: Hsla,
    pub diff_filler_hatch: Hsla,
    pub diff_hunk_bg: Hsla,
    pub diff_hunk_text: Hsla,
    pub diff_gutter_bg: Hsla,
    pub diff_line_number: Hsla,
    pub code_text: Hsla,
    pub code_comment: Hsla,
    pub code_keyword: Hsla,
    pub code_string: Hsla,
    pub code_number: Hsla,
    pub code_type: Hsla,
    pub code_function: Hsla,
    pub code_tag: Hsla,
    pub scroll_thumb: Hsla,
    pub scroll_thumb_hover: Hsla,
    pub selection_bg: Hsla,
    pub tooltip_bg: Hsla,
    pub tooltip_text: Hsla,
    pub popup_line: Hsla,
    pub scrim: Hsla,
    pub caption_close_hover: Hsla,
    pub caption_close_text: Hsla,
}

impl Global for Palette {}

impl Palette {
    pub fn get(cx: &App) -> &Palette {
        cx.global::<Palette>()
    }

    pub fn light() -> Palette {
        Palette {
            is_dark: false,
            chrome_bg: rgba(0x171b29ff).into(),             // #171B29
            chrome_text: rgba(0xf3f4faff).into(),           // #F3F4FA
            chrome_muted: rgba(0xa9b0c6ff).into(),          // #A9B0C6
            chrome_hover: rgba(0x262c40ff).into(),          // #262C40
            chrome_line: rgba(0x2b3147ff).into(),           // #2B3147
            chrome_accent: rgba(0x9fadffff).into(),         // #9FADFF
            chrome_danger: rgba(0xff9daaff).into(),         // #FF9DAA
            chrome_warning: rgba(0xf2c46bff).into(),        // #F2C46B
            selector_bg: rgba(0x30374fff).into(),           // #30374F
            selector_hover: rgba(0x3b4362ff).into(),        // #3B4362
            selector_open: rgba(0x454e72ff).into(),         // #454E72
            selector_line: rgba(0x4c5577ff).into(),         // #4C5577
            selector_text: rgba(0xf5f6fbff).into(),         // #F5F6FB
            selector_muted: rgba(0xb9c0d6ff).into(),        // #B9C0D6
            sync_bg: rgba(0xf3f4faff).into(),               // #F3F4FA
            sync_hover: rgba(0xffffffff).into(),            // #FFFFFF
            sync_text: rgba(0x171b29ff).into(),             // #171B29
            panel_bg: rgba(0xf3f5f9ff).into(),              // #F3F5F9
            panel_alt_bg: rgba(0xe9edf4ff).into(),          // #E9EDF4
            surface_bg: rgba(0xffffffff).into(),            // #FFFFFF
            raised_bg: rgba(0xffffffff).into(),             // #FFFFFF
            field_bg: rgba(0xffffffff).into(),              // #FFFFFF
            line: rgba(0xd5dbe7ff).into(),                  // #D5DBE7
            line_strong: rgba(0x77829aff).into(),           // #77829A
            text: rgba(0x1c2233ff).into(),                  // #1C2233
            text_muted: rgba(0x586178ff).into(),            // #586178
            text_subtle: rgba(0x667086ff).into(),           // #667086
            text_disabled: rgba(0x9aa2b4ff).into(),         // #9AA2B4
            accent: rgba(0x3f51c7ff).into(),                // #3F51C7
            accent_hover: rgba(0x3445b4ff).into(),          // #3445B4
            accent_pressed: rgba(0x2b3a9eff).into(),        // #2B3A9E
            accent_text: rgba(0xffffffff).into(),           // #FFFFFF
            accent_soft: rgba(0xe3e7fbff).into(),           // #E3E7FB
            accent_soft_hover: rgba(0xd6dcf8ff).into(),     // #D6DCF8
            focus_ring: rgba(0x3f51c7ff).into(),            // #3F51C7
            row_hover: rgba(0xe7ebf3ff).into(),             // #E7EBF3
            row_selected: rgba(0xdde3faff).into(),          // #DDE3FA
            row_selected_inactive: rgba(0xe2e6eeff).into(), // #E2E6EE
            danger: rgba(0xb3261eff).into(),                // #B3261E
            danger_soft: rgba(0xfbe9e7ff).into(),           // #FBE9E7
            warning: rgba(0x8a5a00ff).into(),               // #8A5A00
            warning_soft: rgba(0xfbf1dcff).into(),          // #FBF1DC
            warning_line: rgba(0xd9b25fff).into(),          // #D9B25F
            success: rgba(0x136629ff).into(),               // #136629
            status_added: rgba(0x136629ff).into(),          // #136629
            status_modified: rgba(0x8a5a00ff).into(),       // #8A5A00
            status_deleted: rgba(0xb3261eff).into(),        // #B3261E
            status_renamed: rgba(0x2f5fbfff).into(),        // #2F5FBF
            status_conflict: rgba(0xa23a07ff).into(),       // #A23A07
            diff_added_bg: rgba(0xe3f5e8ff).into(),         // #E3F5E8
            diff_added_inline: rgba(0xabe3b9ff).into(),     // #ABE3B9
            diff_added_gutter: rgba(0xcdebd5ff).into(),     // #CDEBD5
            diff_added_mark: rgba(0x136629ff).into(),       // #136629
            diff_removed_bg: rgba(0xfdebecff).into(),       // #FDEBEC
            diff_removed_inline: rgba(0xf8bfc3ff).into(),   // #F8BFC3
            diff_removed_gutter: rgba(0xf9d5d8ff).into(),   // #F9D5D8
            diff_removed_mark: rgba(0xb3261eff).into(),     // #B3261E
            diff_filler_bg: rgba(0xf1f3f7ff).into(),        // #F1F3F7
            diff_filler_hatch: rgba(0xdde2ebff).into(),     // #DDE2EB
            diff_hunk_bg: rgba(0xeef1f8ff).into(),          // #EEF1F8
            diff_hunk_text: rgba(0x586178ff).into(),        // #586178
            diff_gutter_bg: rgba(0xf7f8fbff).into(),        // #F7F8FB
            diff_line_number: rgba(0x565f75ff).into(),      // #565F75
            code_text: rgba(0x1c2233ff).into(),             // #1C2233
            code_comment: rgba(0x5f6b7aff).into(),          // #5F6B7A
            code_keyword: rgba(0x7a3eb8ff).into(),          // #7A3EB8
            code_string: rgba(0xa1381fff).into(),           // #A1381F
            code_number: rgba(0x8a5200ff).into(),           // #8A5200
            code_type: rgba(0x1f5fa8ff).into(),             // #1F5FA8
            code_function: rgba(0x6b4e00ff).into(),         // #6B4E00
            code_tag: rgba(0x16695cff).into(),              // #16695C
            scroll_thumb: rgba(0xa9b1c3ff).into(),          // #A9B1C3
            scroll_thumb_hover: rgba(0x7c869cff).into(),    // #7C869C
            selection_bg: rgba(0xc9d1f8ff).into(),          // #C9D1F8
            tooltip_bg: rgba(0x1c2233ff).into(),            // #1C2233
            tooltip_text: rgba(0xf3f4faff).into(),          // #F3F4FA
            popup_line: rgba(0xc1c8d8ff).into(),            // #C1C8D8
            scrim: rgba(0x10142266).into(),                 // #66101422
            caption_close_hover: rgba(0xc42b1cff).into(),   // #C42B1C
            caption_close_text: rgba(0xffffffff).into(),    // #FFFFFF
        }
    }

    pub fn dark() -> Palette {
        Palette {
            is_dark: true,
            chrome_bg: rgba(0x0b0d13ff).into(),             // #0B0D13
            chrome_text: rgba(0xf0f2f8ff).into(),           // #F0F2F8
            chrome_muted: rgba(0x9ca4baff).into(),          // #9CA4BA
            chrome_hover: rgba(0x1a1f2dff).into(),          // #1A1F2D
            chrome_line: rgba(0x1f2434ff).into(),           // #1F2434
            chrome_accent: rgba(0x9fadffff).into(),         // #9FADFF
            chrome_danger: rgba(0xff9daaff).into(),         // #FF9DAA
            chrome_warning: rgba(0xf2c46bff).into(),        // #F2C46B
            selector_bg: rgba(0x232a40ff).into(),           // #232A40
            selector_hover: rgba(0x2d3552ff).into(),        // #2D3552
            selector_open: rgba(0x374063ff).into(),         // #374063
            selector_line: rgba(0x3d4668ff).into(),         // #3D4668
            selector_text: rgba(0xf2f4faff).into(),         // #F2F4FA
            selector_muted: rgba(0xaeb6ccff).into(),        // #AEB6CC
            sync_bg: rgba(0xe9ecf6ff).into(),               // #E9ECF6
            sync_hover: rgba(0xffffffff).into(),            // #FFFFFF
            sync_text: rgba(0x11141dff).into(),             // #11141D
            panel_bg: rgba(0x1b1f2aff).into(),              // #1B1F2A
            panel_alt_bg: rgba(0x222734ff).into(),          // #222734
            surface_bg: rgba(0x161922ff).into(),            // #161922
            raised_bg: rgba(0x252a38ff).into(),             // #252A38
            field_bg: rgba(0x12151dff).into(),              // #12151D
            line: rgba(0x2e3443ff).into(),                  // #2E3443
            line_strong: rgba(0x6a748bff).into(),           // #6A748B
            text: rgba(0xe6e9f2ff).into(),                  // #E6E9F2
            text_muted: rgba(0xa7afc2ff).into(),            // #A7AFC2
            text_subtle: rgba(0x8992a7ff).into(),           // #8992A7
            text_disabled: rgba(0x5f6779ff).into(),         // #5F6779
            accent: rgba(0x8fa0ffff).into(),                // #8FA0FF
            accent_hover: rgba(0xa3b1ffff).into(),          // #A3B1FF
            accent_pressed: rgba(0x7c8ef5ff).into(),        // #7C8EF5
            accent_text: rgba(0x0e1120ff).into(),           // #0E1120
            accent_soft: rgba(0x272f52ff).into(),           // #272F52
            accent_soft_hover: rgba(0x30396aff).into(),     // #30396A
            focus_ring: rgba(0xa3b1ffff).into(),            // #A3B1FF
            row_hover: rgba(0x262b39ff).into(),             // #262B39
            row_selected: rgba(0x2b3358ff).into(),          // #2B3358
            row_selected_inactive: rgba(0x2a2f3dff).into(), // #2A2F3D
            danger: rgba(0xff8a80ff).into(),                // #FF8A80
            danger_soft: rgba(0x3a1e22ff).into(),           // #3A1E22
            warning: rgba(0xe5b454ff).into(),               // #E5B454
            warning_soft: rgba(0x3a2f17ff).into(),          // #3A2F17
            warning_line: rgba(0x7a6128ff).into(),          // #7A6128
            success: rgba(0x6fcf8aff).into(),               // #6FCF8A
            status_added: rgba(0x6fcf8aff).into(),          // #6FCF8A
            status_modified: rgba(0xe5b454ff).into(),       // #E5B454
            status_deleted: rgba(0xff8a80ff).into(),        // #FF8A80
            status_renamed: rgba(0x7fb0ffff).into(),        // #7FB0FF
            status_conflict: rgba(0xff9e64ff).into(),       // #FF9E64
            diff_added_bg: rgba(0x16301fff).into(),         // #16301F
            diff_added_inline: rgba(0x1e4e2fff).into(),     // #1E4E2F
            diff_added_gutter: rgba(0x1b3c27ff).into(),     // #1B3C27
            diff_added_mark: rgba(0x6fcf8aff).into(),       // #6FCF8A
            diff_removed_bg: rgba(0x3a1b20ff).into(),       // #3A1B20
            diff_removed_inline: rgba(0x6e2a33ff).into(),   // #6E2A33
            diff_removed_gutter: rgba(0x462127ff).into(),   // #462127
            diff_removed_mark: rgba(0xff8a80ff).into(),     // #FF8A80
            diff_filler_bg: rgba(0x1a1d27ff).into(),        // #1A1D27
            diff_filler_hatch: rgba(0x272c3aff).into(),     // #272C3A
            diff_hunk_bg: rgba(0x1e2330ff).into(),          // #1E2330
            diff_hunk_text: rgba(0xa7afc2ff).into(),        // #A7AFC2
            diff_gutter_bg: rgba(0x191c26ff).into(),        // #191C26
            diff_line_number: rgba(0x929bafff).into(),      // #929BAF
            code_text: rgba(0xe6e9f2ff).into(),             // #E6E9F2
            code_comment: rgba(0x9ca6b9ff).into(),          // #9CA6B9
            code_keyword: rgba(0xc9a5ffff).into(),          // #C9A5FF
            code_string: rgba(0xffab91ff).into(),           // #FFAB91
            code_number: rgba(0xf0c27aff).into(),           // #F0C27A
            code_type: rgba(0x8cc4ffff).into(),             // #8CC4FF
            code_function: rgba(0xe8d48aff).into(),         // #E8D48A
            code_tag: rgba(0x7fd8c6ff).into(),              // #7FD8C6
            scroll_thumb: rgba(0x4a5266ff).into(),          // #4A5266
            scroll_thumb_hover: rgba(0x6a748bff).into(),    // #6A748B
            selection_bg: rgba(0x3a4578ff).into(),          // #3A4578
            tooltip_bg: rgba(0x2e3443ff).into(),            // #2E3443
            tooltip_text: rgba(0xf0f2f8ff).into(),          // #F0F2F8
            popup_line: rgba(0x3d4457ff).into(),            // #3D4457
            scrim: rgba(0x06081099).into(),                 // #99060810
            caption_close_hover: rgba(0xc42b1cff).into(),   // #C42B1C
            caption_close_text: rgba(0xffffffff).into(),    // #FFFFFF
        }
    }
}
