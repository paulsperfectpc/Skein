//! The Skein mark, drawn here so that no image files have to be shipped.

use tray_icon::Icon;

#[derive(Clone, Copy, PartialEq)]
pub enum Look {
    Connected,
    Off,
    Attention,
}

pub const SIZE: u32 = 44;

/// The two threads of the logo, in a square of 32.
const THREADS: [[[f32; 2]; 7]; 2] = [
    [[7., 21.], [10., 13.], [13., 11.], [16., 16.], [19., 21.], [22., 19.], [25., 11.]],
    [[7., 11.], [10., 19.], [13., 21.], [16., 16.], [19., 11.], [22., 13.], [25., 21.]],
];

fn bezier(p: &[[f32; 2]], t: f32) -> [f32; 2] {
    let u = 1. - t;
    let w = [u * u * u, 3. * u * u * t, 3. * u * t * t, t * t * t];
    std::array::from_fn(|axis| (0..4).map(|i| w[i] * p[i][axis]).sum())
}

/// How much of a pixel a round shape covers.
fn cover(distance: f32, radius: f32) -> f32 {
    (radius - distance + 0.5).clamp(0., 1.)
}

/// `mask`: only the shape counts and the system picks the color, as in the Mac menu bar. Otherwise
/// light threads on a dark tile, which can be seen on light and dark taskbars.
pub fn pixels(look: Look, mask: bool) -> Vec<u8> {
    // Without the tile, the mark may use the whole square.
    let zoom = if mask { SIZE as f32 / 22. } else { SIZE as f32 / 32. };
    let middle = SIZE as f32 / 2.;
    let points: Vec<[f32; 2]> = THREADS
        .iter()
        .flat_map(|t| [&t[0..4], &t[3..7]])
        .flat_map(|curve| (0..=40).map(move |i| bezier(curve, i as f32 / 40.)))
        .map(|p| p.map(|v| (v - 16.) * zoom + middle))
        .collect();
    let thick = 1.25 * zoom;
    let dot = [SIZE as f32 * 0.82, SIZE as f32 * 0.8];
    let mut out = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let at = [x as f32 + 0.5, y as f32 + 0.5];
            let to = |p: &[f32; 2]| (p[0] - at[0]).hypot(p[1] - at[1]);
            let mut line = cover(points.iter().map(to).fold(f32::MAX, f32::min), thick);
            let mut spot = 0.;
            if look == Look::Attention {
                line *= 1. - cover(to(&dot), 10.); // a gap, so the dot stands apart from the threads
                spot = cover(to(&dot), 7.);
            }
            if look == Look::Off {
                line *= 0.4;
            }
            if mask {
                out.extend([0, 0, 0, (line.max(spot) * 255.) as u8]);
                continue;
            }
            // A square with round corners.
            let half = middle - 11.;
            let edge = [0, 1].map(|i| ((at[i] - middle).abs() - half).max(0.));
            let tile = cover(edge[0].hypot(edge[1]), 11.);
            let mix = |back: f32, thread: f32, warn: f32| {
                let c = back + (thread - back) * line;
                (c + (warn - c) * spot) as u8
            };
            out.extend([mix(30., 242., 227.), mix(31., 244., 179.), mix(36., 247., 92.), (tile * 255.) as u8]);
        }
    }
    out
}

pub fn draw(look: Look) -> Icon {
    Icon::from_rgba(pixels(look, cfg!(target_os = "macos")), SIZE, SIZE).expect("the icon has the right size")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_state_looks_different_and_has_free_corners() {
        for mask in [true, false] {
            let all = [Look::Connected, Look::Off, Look::Attention].map(|l| pixels(l, mask));
            assert!(all[0] != all[1] && all[1] != all[2] && all[0] != all[2]);
            for p in all {
                assert_eq!(p.len(), (SIZE * SIZE * 4) as usize);
                assert_eq!(p[3], 0, "the corner is transparent");
                assert!(p.chunks(4).any(|px| px[3] > 90), "something can be seen");
            }
        }
    }
}
