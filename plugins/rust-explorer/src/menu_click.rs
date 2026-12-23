//! Which clicks are no pick in Windows' own long menu (pure, tested). It comes up a moment after "Show more options" was
//! clicked. Somebody who clicks once more meanwhile hits whatever row happens to come up under the pointer: a second click
//! started a virus scan that way.

/// Nobody reads a menu, goes to a row and clicks it sooner than this after the menu came up.
const SEEN_MS: i32 = 150;

/// The two points are the same spot, as far as a hand that clicks twice is concerned.
pub fn same_spot(a: (i32, i32), b: (i32, i32), reach: i32) -> bool {
    (a.0 - b.0).abs() <= reach && (a.1 - b.1).abs() <= reach
}

/// Stands between the mouse and the open menu.
pub struct Gate {
    asked: (i32, i32), // where the pointer was when the menu was asked for
    reach: i32,
    double: i32, // the double-click time
    shown: Option<u32>,
    down: bool, // a press the menu heard of
}

impl Gate {
    pub fn new(asked: (i32, i32), reach: i32, double: u32) -> Self {
        Self { asked, reach, double: double as i32, shown: None, down: false }
    }

    /// The menu is drawn and waits for a pick. Only the first call counts. Times are those of the messages (GetTickCount).
    pub fn shown(&mut self, now: u32) { self.shown.get_or_insert(now); }

    /// A button went down: true = the menu must not hear of it.
    pub fn press(&mut self, time: u32, at: (i32, i32)) -> bool {
        let wait = if same_spot(self.asked, at, self.reach) { self.double.max(SEEN_MS) } else { SEEN_MS };
        self.down = self.shown.is_some_and(|s| time.wrapping_sub(s) as i32 >= wait);
        !self.down
    }

    /// A button came up, which is what picks a row: true = its press was not one for the menu.
    pub fn release(&mut self) -> bool { !std::mem::replace(&mut self.down, false) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate(shown: u32) -> Gate { let mut g = Gate::new((100, 100), 12, 500); g.shown(shown); g }
    fn click(g: &mut Gate, time: u32, at: (i32, i32)) -> bool { let down = g.press(time, at); let up = g.release(); assert_eq!(down, up); !down }

    #[test]
    fn a_second_click_on_show_more_options_picks_nothing() {
        let mut g = gate(1000);
        assert!(!click(&mut g, 1010, (100, 100)));
        assert!(!click(&mut g, 1400, (104, 95)), "a hand that clicks again moves a little");
        assert!(click(&mut g, 1500, (100, 100)), "later it is meant");
    }

    #[test]
    fn a_click_on_another_row_counts_as_soon_as_the_menu_can_have_been_read() {
        let mut g = gate(1000);
        assert!(!click(&mut g, 1100, (100, 300)));
        assert!(click(&mut g, 1150, (100, 300)));
        assert!(click(&mut g, 1160, (113, 100)));
    }

    #[test]
    fn a_click_from_before_the_menu_is_none() {
        assert!(!click(&mut gate(1000), 990, (300, 300)));
        let mut g = Gate::new((0, 0), 12, 500);
        assert!(!click(&mut g, 5000, (300, 300)), "not drawn yet");
        g.shown(5010);
        g.shown(9000);
        assert!(click(&mut g, 5200, (300, 300)), "only the first time it is shown counts");
    }

    #[test]
    fn a_button_that_comes_up_without_its_press_picks_nothing() {
        let mut g = gate(1000);
        assert!(g.release(), "pressed before the menu was there");
        assert!(!g.press(3000, (300, 300)));
        assert!(!g.release());
        assert!(g.release());
    }

    #[test]
    fn the_clock_may_start_over() {
        assert!(click(&mut gate(u32::MAX - 100), 200, (300, 300)));
        assert!(!click(&mut gate(u32::MAX - 100), 20, (300, 300)));
    }
}
