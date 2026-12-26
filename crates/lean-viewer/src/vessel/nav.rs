//! Fast moving along the vessel: the wheel with Shift, and a drag with Shift that scans.

/// What the wheel is multiplied by while Shift is held.
pub const SPEEDS: [u32; 3] = [2, 5, 10];

/// Millimeters for a logical pixel near the place the drag began: one station for ten pixels.
const FINE: f64 = 0.05;

/// A scan by dragging. The place follows the distance of the pointer from where it was pressed:
/// slowly near that point, and across about one width of the view the whole vessel goes by.
/// Nothing adds up: the same pointer place gives the same section, a turn back takes effect with
/// the next pixel, and a pointer far beyond an end starts back from that end at once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scan {
    /// Arc length at the press, mm.
    start: f64,
    /// Pointer coordinate that stands for `start`, logical pixels.
    origin: f64,
    room: f64,
    length: f64,
}

impl Scan {
    pub fn new(start: f64, pointer: f64, room: f64, length: f64) -> Self {
        Self {
            start: start.clamp(0.0, length.max(0.0)),
            origin: pointer,
            room: room.max(40.0),
            length: length.max(0.0),
        }
    }

    pub fn start(&self) -> f64 {
        self.start
    }

    fn parts(&self) -> (f64, f64) {
        let fine = FINE.min(self.length / self.room);
        (fine, (self.length - fine * self.room).max(0.0))
    }

    /// Millimeters for a pointer distance.
    fn mm(&self, d: f64) -> f64 {
        let (fine, wide) = self.parts();
        let x = d.abs();
        d.signum() * (fine * x + wide * (x / self.room).powi(2))
    }

    /// Pointer distance for millimeters: the inverse of `mm`.
    fn pixels(&self, mm: f64) -> f64 {
        let (fine, wide) = self.parts();
        let y = mm.abs();
        let a = wide / (self.room * self.room);
        let x = if a < 1e-12 {
            if fine < 1e-12 { 0.0 } else { y / fine }
        } else {
            (-fine + (fine * fine + 4.0 * a * y).sqrt()) / (2.0 * a)
        };
        mm.signum() * x
    }

    /// The arc length for the pointer at this coordinate.
    pub fn at(&mut self, pointer: f64) -> f64 {
        let want = self.start + self.mm(pointer - self.origin);
        let to = want.clamp(0.0, self.length);
        if want != to {
            // Beyond an end: the pointer now stands for that end.
            self.origin = pointer - self.pixels(to - self.start);
        }
        to
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_does_not_move_and_short_drags_are_fine() {
        let mut s = Scan::new(40.0, 300.0, 600.0, 200.0);
        assert_eq!(s.at(300.0), 40.0);
        // Ten pixels: about one station of 0.5 mm.
        let near = s.at(310.0) - 40.0;
        assert!((0.45..0.7).contains(&near), "{near}");
        // A view width: the whole vessel.
        let mut far = Scan::new(0.0, 0.0, 600.0, 200.0);
        assert!((far.at(600.0) - 200.0).abs() < 1e-6);
        assert!(far.at(300.0) > 50.0);
    }

    #[test]
    fn the_same_place_of_the_pointer_is_the_same_section_and_a_turn_is_at_once() {
        let mut s = Scan::new(40.0, 300.0, 600.0, 200.0);
        let a = s.at(420.0);
        let b = s.at(419.0);
        assert!(b < a, "one pixel back moves back");
        s.at(180.0);
        assert_eq!(s.at(420.0), a);
        assert_eq!(s.at(300.0), 40.0);
    }

    #[test]
    fn nothing_piles_up_beyond_an_end() {
        let mut s = Scan::new(190.0, 300.0, 600.0, 200.0);
        // To the end and 200 pixels further.
        for x in 300..=700 {
            assert!(s.at(f64::from(x)) <= 200.0);
        }
        assert_eq!(s.at(700.0), 200.0);
        // The first pixel back leaves the end.
        assert!(s.at(699.0) < 200.0);
        assert!(s.at(690.0) < 199.0);
        // And the same at the start.
        let mut s = Scan::new(5.0, 300.0, 600.0, 200.0);
        assert_eq!(s.at(-200.0), 0.0);
        assert!(s.at(-199.0) > 0.0);
    }

    #[test]
    fn a_short_vessel_and_a_narrow_view_stay_sane() {
        let mut s = Scan::new(1.0, 0.0, 10.0, 3.0);
        assert!(s.at(1000.0) <= 3.0);
        let mut none = Scan::new(0.0, 0.0, 300.0, 0.0);
        assert_eq!(none.at(50.0), 0.0);
        assert_eq!(none.at(-50.0), 0.0);
    }
}
