//! Alt+Tab order for the switcher, and when the mouse picks in it.
//!
//! `EnumWindows` lists windows in z-order, and the topmost band comes before every normal window:
//! an always-on-top overlay (a game's FPS meter, a mini player, a docking tool) is therefore
//! listed right after the active window and takes the first pick of Alt+Tab. The switcher should
//! keep the normal tiering: the foreground window, then the normal windows, then the topmost ones.

/// Reorders `wins` (z-order, each with its `WS_EX_TOPMOST` flag) for the switcher.
/// `foreground` is the active window, if any. The order inside each tier is kept.
pub fn switcher_order<T: Copy + PartialEq>(wins: &[(T, bool)], foreground: Option<T>) -> Vec<T> {
    let (mut first, mut normal, mut top) = (Vec::new(), Vec::new(), Vec::new());
    for &(w, topmost) in wins {
        if Some(w) == foreground {
            first.push(w);
        } else if topmost {
            top.push(w);
        } else {
            normal.push(w);
        }
    }
    first.extend(normal);
    first.extend(top);
    first
}

/// A key press keeps the choice for this long, in ms, whatever the mouse does: a hand that still moves then was on its way
/// before the grid was there.
const SETTLE: u64 = 250;

/// The mouse in the Alt+Tab grid. The keyboard chooses, and the card that happens to be under the pointer does not count,
/// until the mouse is really moved and gets to another card. Each key press starts that over.
#[derive(Clone, Copy)]
pub struct Pointer {
    at: (i32, i32),
    since: u64,
    card: Option<usize>, // the one it rests on: it has to be left before it can be picked
    moved: bool,
}

/// What a mouse message means: nothing, the pointer shows on a card (its close box), or it picks the card as well.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mouse { Rests, Points, Picks }

impl Pointer {
    /// The grid came up or a key chose a window, `now`: the pointer is `at` a place on the screen, on `card`.
    pub const fn rest(at: (i32, i32), card: Option<usize>, now: u64) -> Self {
        Pointer { at, since: now, card, moved: false }
    }

    /// The pointer is at `to` now, on `card`. Within `slack` px it still rests.
    pub fn at(&mut self, to: (i32, i32), card: Option<usize>, now: u64, slack: i32) -> Mouse {
        if !self.moved {
            if now.saturating_sub(self.since) < SETTLE {
                (self.at, self.card) = (to, card);
                return Mouse::Rests;
            }
            // a hand on the mouse while typing Alt+Tab nudges it a few px (#389)
            if (self.at.0 - to.0).abs() <= slack && (self.at.1 - to.1).abs() <= slack {
                return Mouse::Rests;
            }
            self.moved = true;
        }
        if card.is_some() && card == self.card {
            return Mouse::Points;
        }
        self.card = None;
        if card.is_some() { Mouse::Picks } else { Mouse::Points }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_always_on_top_overlay_does_not_take_the_first_pick() {
        // z-order from EnumWindows: the overlay is topmost, so it comes before every normal window
        let wins = [(1, true), (2, false), (3, false)];
        assert_eq!(switcher_order(&wins, Some(2)), [2, 3, 1]);
    }

    #[test]
    fn the_foreground_window_stays_first_even_when_it_is_topmost() {
        let wins = [(1, true), (2, true), (3, false)];
        assert_eq!(switcher_order(&wins, Some(1)), [1, 3, 2]);
    }

    #[test]
    fn without_a_foreground_window_normal_windows_come_first() {
        let wins = [(1, true), (2, false), (3, true), (4, false)];
        assert_eq!(switcher_order(&wins, None), [2, 4, 1, 3]);
    }

    #[test]
    fn each_tier_keeps_its_z_order() {
        let wins = [(1, false), (2, true), (3, false), (4, true), (5, false)];
        assert_eq!(switcher_order(&wins, Some(3)), [3, 1, 5, 2, 4]);
    }

    const OPEN: Pointer = Pointer::rest((500, 300), Some(2), 1000); // the grid came up at 1000 ms with the pointer on card 2

    #[test]
    fn a_resting_mouse_does_not_pick_an_alt_tab_card() {
        let mut p = OPEN;
        assert_eq!(p.at((500, 300), Some(2), 1001, 10), Mouse::Rests); // the grid appeared under a still pointer
        assert_eq!(p.at((507, 296), Some(2), 1500, 10), Mouse::Rests); // the hand on the mouse while typing
        assert_eq!(p.at((540, 300), Some(2), 1600, 10), Mouse::Points); // more than that, but still the card it was on
        assert_eq!(p.at((541, 300), Some(2), 1700, 10), Mouse::Points);
    }

    #[test]
    fn a_mouse_moved_to_another_card_picks_it() {
        let mut p = OPEN;
        assert_eq!(p.at((800, 300), Some(3), 1400, 10), Mouse::Picks);
        assert_eq!(p.at((500, 300), Some(2), 1500, 10), Mouse::Picks); // and back: it left that one
        let mut p = OPEN;
        assert_eq!(p.at((500, 100), None, 1400, 10), Mouse::Points); // out into the gap ...
        assert_eq!(p.at((500, 300), Some(2), 1500, 10), Mouse::Picks); // ... and in again
    }

    #[test]
    fn a_hand_still_moving_when_the_grid_comes_up_does_not_pick() {
        let mut p = OPEN;
        for (x, card, now) in [(560, 2, 1010), (700, 3, 1060), (790, 3, 1120), (800, 3, 1249)] {
            assert_eq!(p.at((x, 300), Some(card), now, 10), Mouse::Rests);
        }
        assert_eq!(p.at((805, 300), Some(3), 1400, 10), Mouse::Rests); // it came to rest there
        assert_eq!(p.at((830, 300), Some(3), 1500, 10), Mouse::Points);
        assert_eq!(p.at((1000, 300), Some(4), 1600, 10), Mouse::Picks);
    }

    #[test]
    fn a_key_takes_the_choice_back_from_the_mouse() {
        let mut p = OPEN;
        assert_eq!(p.at((800, 300), Some(3), 1400, 10), Mouse::Picks);
        p = Pointer::rest((800, 300), Some(3), 2000); // Tab
        assert_eq!(p.at((801, 300), Some(3), 2010, 10), Mouse::Rests);
        assert_eq!(p.at((830, 300), Some(3), 2500, 10), Mouse::Points);
        assert_eq!(p.at((500, 300), Some(2), 2600, 10), Mouse::Picks);
    }
}
