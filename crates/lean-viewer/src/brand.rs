//! The application icon of every window. The pixels are part of the program: no file is read
//! when it runs. The icon of the executable itself is put in by `build.rs`.

use winit::window::{Icon, WindowAttributes};

/// The side of the picture, pixels.
const SIDE: u32 = 64;
/// Plain RGBA, 8 bits each, top row first, no header. Drawn from `assets/LeanDicom.svg`.
static PIXELS: &[u8; (SIDE * SIDE * 4) as usize] = include_bytes!("../assets/LeanDicom-64.rgba");

fn icon() -> Option<Icon> {
    Icon::from_rgba(PIXELS.to_vec(), SIDE, SIDE).ok()
}

/// The title bar, the task bar and the window switcher show the same icon, in the main window
/// and in every viewing window.
pub fn dress(attributes: WindowAttributes) -> WindowAttributes {
    let attributes = attributes.with_window_icon(icon());
    #[cfg(windows)]
    let attributes = {
        use winit::platform::windows::WindowAttributesExtWindows;
        attributes.with_taskbar_icon(icon())
    };
    attributes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_is_a_picture_with_see_through_corners() {
        assert!(icon().is_some());
        let alpha = |x: u32, y: u32| PIXELS[((y * SIDE + x) * 4 + 3) as usize];
        // Rounded corners outside, the drawing inside.
        assert_eq!(alpha(0, 0), 0);
        assert_eq!(alpha(SIDE - 1, SIDE - 1), 0);
        assert_eq!(alpha(SIDE / 2, SIDE / 2), 255);
    }
}
