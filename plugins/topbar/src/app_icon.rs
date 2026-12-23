//! The app-icon size rule, kept free of Windows calls so it can be tested on any host.
//!
//! Two settings decide it: the bar size (small / normal / large / very small) and the app-icon size
//! (Auto, or 16 / 20 / 24 / 28 / 32 px). Auto follows Explorer: 16 / 24 / 32 px with the
//! bar size. The general "Icons" percentage scales status symbols and automatic button icons.
//! Applying it to app icons on top of Auto made the default 48 px
//! bar draw 14 px app icons (#490).

/// The app-icon sizes the settings offer, logical px; anything else in the file reads as the nearest one.
pub const APP_ICON_SIZES: [u32; 5] = [16, 20, 24, 28, 32];

/// What Auto draws: Explorer's icon for each bar size (small / normal / large / very small).
const AUTO: [i32; 4] = [16, 24, 32, 16];

/// The nearest offered size to `v` (a tie keeps the smaller one: 30 -> 28).
pub fn nearest(v: u32) -> i32 {
    APP_ICON_SIZES
        .iter()
        .copied()
        .min_by_key(|&s| s.abs_diff(v))
        .unwrap_or(24) as i32
}

/// The app icon's size in logical px, before the display scale: follows the bar size when
/// `setting` is 0 (Auto), else the chosen size rounded to the nearest one offered.
/// `icons_pct` is the general "Icons" percentage; see the module comment for why Auto ignores it.
pub fn logical(bar_size: u8, icons_pct: u8, setting: u32) -> i32 {
    let _ = icons_pct; // the general "Icons" percentage is for the bar's other symbols, not the app icon
    match setting {
        0 => AUTO[bar_size as usize % AUTO.len()],
        px => nearest(px),
    }
}

/// How big Start, Search, Task View, the gear and the bin are drawn, px. Auto (0, or anything not offered) goes with the app
/// icons `app` px big beside them, by the "Icons" percentage: 20 for their 24, as a symbol fills its box and most app icons
/// leave a margin in theirs. Keep a logical pixel free on either side when the bar compresses its buttons.
pub fn navigation_px(setting: u32, app: i32, icons_pct: u8, scale: f32, slot: i32) -> i32 {
    let margin = (scale as i32).max(1);
    let px = if APP_ICON_SIZES.contains(&setting) { setting as f32 * scale } else { app as f32 * 5.0 / 6.0 * icons_pct as f32 / 100.0 };
    (px.round() as i32).min(slot - 2 * margin).max(1)
}

/// How far above the middle of its button, `cell` px high, a picture `px` big stands: not at all, unless it would touch the
/// line under a running app, whose top is 4 logical px from the button's edge.
pub fn lift(px: i32, cell: i32, scale: f32) -> i32 {
    let s = |v: f32| (v * scale) as i32;
    let below = cell / 2 + (px - px / 2) + s(1.0) - (cell - s(4.0));
    below.min(cell / 2 - px / 2).max(0)
}

/// One of Start's four tiles: the width includes the gap between two of them.
pub fn start_tile(px: i32, gap: i32) -> i32 {
    (px / 2 - gap).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_icons_go_with_the_app_icons_unless_a_size_is_chosen() {
        for setting in [0, 1, 15, 21, 33, u32::MAX] {
            assert_eq!(navigation_px(setting, 24, 100, 1.0, 56), 20);
        }
        assert_eq!(navigation_px(0, 16, 100, 1.0, 32), 13);
        assert_eq!(navigation_px(0, 32, 100, 1.0, 48), 27);
        assert_eq!(navigation_px(0, 24, 60, 1.0, 56), 12); // the "Icons" percentage
        assert_eq!(navigation_px(0, 36, 100, 1.5, 84), 30); // the app icons' size is in px already
    }

    #[test]
    fn navigation_icons_scale_once_and_leave_room_in_crowded_buttons() {
        for size in APP_ICON_SIZES {
            assert_eq!(navigation_px(size, 24, 60, 1.0, 56), size as i32);
        }
        assert_eq!(navigation_px(24, 24, 60, 1.25, 70), 30);
        assert_eq!(navigation_px(24, 24, 60, 2.0, 112), 48);
        assert_eq!(navigation_px(32, 24, 60, 1.0, 16), 14);
        assert_eq!(navigation_px(32, 24, 60, 1.0, 0), 1);
        assert_eq!(start_tile(24, 1), 11);
        assert_eq!(start_tile(48, 2), 22);
        assert_eq!(start_tile(1, 1), 1);
    }

    #[test]
    fn pictures_stand_in_the_middle_unless_they_touch_the_line_below() {
        for px in [16, 20, 24, 28] {
            assert_eq!(lift(px, 40, 1.0), 0);
        }
        assert_eq!(lift(32, 40, 1.0), 1); // from 3 to 35, the line begins at 36
        assert_eq!(lift(36, 40, 1.0), 2); // the most a button takes: not out of its top
        assert_eq!(lift(32, 48, 1.0), 0); // the large bar
        assert_eq!(lift(16, 28, 1.0), 0); // the very small one
        assert_eq!(lift(36, 60, 1.5), 0);
        assert_eq!(lift(48, 60, 1.5), 1);
    }

    #[test]
    fn auto_follows_the_bar_size_not_the_icon_percentage() {
        // a normal bar draws Explorer's 24 px icon whatever the "Icons" percentage says
        assert_eq!(logical(1, 60, 0), 24);
        assert_eq!(logical(1, 100, 0), 24);
        assert_eq!(logical(0, 60, 0), 16);
        assert_eq!(logical(2, 60, 0), 32);
        assert_eq!(logical(3, 60, 0), 16); // very small: the small bar's icon
    }

    #[test]
    fn a_chosen_size_is_used_as_offered() {
        assert_eq!(logical(1, 60, 16), 16);
        assert_eq!(logical(1, 60, 24), 24);
        assert_eq!(logical(1, 60, 32), 32);
        assert_eq!(logical(1, 60, 21), 20); // nearest
        assert_eq!(logical(1, 60, 30), 28); // a tie keeps the first
        assert_eq!(logical(1, 60, 99), 32);
    }
}
