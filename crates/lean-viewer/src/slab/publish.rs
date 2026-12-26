//! Which finished result may reach the screen. Results come from two paths (the 09E.3 service and
//! the sampling thread) and can arrive out of order.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Becomes the image.
    Show,
    /// The newest request failed: nothing may stand for it.
    Fail,
    Ignore,
}

#[derive(Debug, Default)]
pub struct Order {
    /// Nothing at or below this number may change the screen any more.
    floor: u64,
}

impl Order {
    /// `newest` is the sequence number of the current request.
    pub fn judge(&mut self, seq: u64, failed: bool, newest: Option<u64>) -> Verdict {
        // An older failure says nothing about the current request and does not move the floor.
        if seq <= self.floor || failed && newest != Some(seq) {
            return Verdict::Ignore;
        }
        self.floor = seq;
        if failed { Verdict::Fail } else { Verdict::Show }
    }

    /// The request `seq` could not even be submitted.
    pub fn refused(&mut self, seq: u64) {
        self.floor = self.floor.max(seq);
    }
}

#[cfg(test)]
mod tests {
    use super::{Order, Verdict::*};

    #[test]
    fn a_late_success_never_covers_a_newer_final_error() {
        let mut o = Order::default();
        assert_eq!(o.judge(2, true, Some(2)), Fail);
        assert_eq!(o.judge(1, false, Some(2)), Ignore);
    }

    #[test]
    fn a_late_error_never_erases_a_newer_success() {
        let mut o = Order::default();
        assert_eq!(o.judge(2, false, Some(2)), Show);
        assert_eq!(o.judge(1, true, Some(2)), Ignore);
        assert_eq!(o.judge(2, false, Some(2)), Ignore);
    }

    #[test]
    fn previews_flow_and_the_final_request_wins_after_going_back() {
        // A (1), B (2), back to A (3): the old A and B are previews, only 3 is final.
        let mut o = Order::default();
        assert_eq!(o.judge(1, false, Some(3)), Show);
        assert_eq!(o.judge(2, true, Some(3)), Ignore);
        assert_eq!(o.judge(3, false, Some(3)), Show);
        assert_eq!(o.judge(2, false, Some(3)), Ignore);
    }

    #[test]
    fn nothing_older_than_a_refused_request_appears() {
        let mut o = Order::default();
        o.refused(5);
        assert_eq!(o.judge(4, false, None), Ignore);
        assert_eq!(o.judge(6, false, Some(6)), Show);
    }
}
