//! A first Liquid Glass renderer.
//!
//! The pass is the material core from the GPUI design: one blur pyramid for every
//! shape, a superellipse outline, and Snell refraction through a squircle bevel.
//! It draws into textures the caller already has. It does not sit inside GPUI's
//! command buffer yet — GPUI still has no primitive that can read pixels painted
//! earlier in the same frame.

mod renderer;

pub use renderer::{Renderer, render_rgba};

/// Maps a Figma smoothing value to a superellipse.
///
/// Returns the corner's extent along each edge, and its exponent.
/// Smoothing `0.6` is the iOS corner: exponent about `2.786`.
/// `budget` is half the shorter side, and smoothing shrinks so the corner fits.
pub fn smooth_corner(radius: f32, smoothing: f32, budget: f32) -> (f32, f32) {
    let radius = radius.min(budget).max(0.0);
    if radius <= 0.0 {
        return (0.0, 2.0);
    }
    let room = (budget / radius - 1.0).max(0.0);
    let smoothing = smoothing.clamp(0.0, 1.0).min(room);
    let extent = radius * (1.0 + 0.42 * smoothing + 0.18 * smoothing * smoothing);
    let exponent = 2.0 + 0.95 * smoothing + 0.6 * smoothing * smoothing;
    (extent, exponent)
}

/// Which backdrop tone the shape uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finish {
    /// Almost the raw backdrop, with a bright lip. Lock Screen / Control Center glass.
    Clear,
    /// Lifted, still tinted by the backdrop. Bars and panels that sit over content.
    Regular,
}

/// One glass outline, in points. The origin of the scene is the top-left.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub center: [f32; 2],
    pub size: [f32; 2],
    pub radius: f32,
    /// `0` is a circular corner. `0.6` is the iOS continuous corner.
    pub smoothing: f32,
    /// How far the Snell bevel reaches inward, in points.
    pub depth: f32,
    /// Bevel strength, `0..=1`.
    pub refraction: f32,
    /// Blur radius of the backdrop, in points.
    pub frost: f32,
    /// Chromatic split inside the bevel, `0..=1`.
    pub dispersion: f32,
    /// Specular line strength, `0..=1`.
    pub specular: f32,
    /// How far the rim pulls the backdrop, in points. This is the visible bend.
    pub bend: f32,
    /// How far the specular wraps from the lit edge toward the sides, `0..=1`.
    pub splay: f32,
    /// Inner rim lift, `0..=1`.
    pub rim: f32,
    /// Soft shade under the lit rim, `0..=1`.
    pub rim_shade: f32,
    /// Darkened hairline just outside the shape, `0..=1`.
    pub edge: f32,
    /// Drop-shadow opacity, `0..=1`.
    pub shadow: f32,
    pub finish: Finish,
}

impl Shape {
    pub fn circle(center: [f32; 2], diameter: f32) -> Self {
        Self {
            center,
            size: [diameter, diameter],
            radius: diameter * 0.5,
            smoothing: 0.0,
            depth: 18.0,
            refraction: 0.85,
            frost: 2.5,
            dispersion: 0.45,
            specular: 0.42,
            bend: diameter * 0.40,
            splay: 0.22,
            rim: 0.16,
            rim_shade: 0.09,
            edge: 0.16,
            shadow: 0.045,
            finish: Finish::Clear,
        }
    }

    pub fn rounded(center: [f32; 2], size: [f32; 2], radius: f32) -> Self {
        Self {
            center,
            size,
            radius,
            smoothing: 0.6,
            depth: 26.0,
            refraction: 0.7,
            frost: 10.0,
            dispersion: 0.2,
            specular: 0.32,
            bend: radius.min(24.0),
            splay: 0.2,
            rim: 0.16,
            rim_shade: 0.05,
            edge: 0.2,
            shadow: 0.05,
            finish: Finish::Regular,
        }
    }

    /// A clearer lens, meant to sit on top of other glass.
    pub fn lens(center: [f32; 2], diameter: f32) -> Self {
        Self {
            center,
            size: [diameter, diameter],
            radius: diameter * 0.5,
            smoothing: 0.0,
            depth: 22.0,
            refraction: 1.0,
            frost: 0.6,
            dispersion: 0.6,
            specular: 0.5,
            bend: diameter * 0.42,
            splay: 0.16,
            rim: 0.16,
            rim_shade: 0.04,
            edge: 0.1,
            shadow: 0.0,
            finish: Finish::Clear,
        }
    }
}

/// Shapes that share one signed-distance field.
///
/// `spacing` is the distance, in points, at which neighbours start to bend
/// toward each other. `0` keeps every outline separate.
#[derive(Clone, Debug)]
pub struct Group {
    pub spacing: f32,
    pub shapes: Vec<Shape>,
}

/// Toolbar, a panel, and a lens resting on the panel.
///
/// Later groups are drawn above earlier ones. The lens overlaps the panel, so
/// it refracts the panel instead of the bare chart.
pub fn sample_scene(size: (u32, u32), scale: f32) -> Vec<Group> {
    let width = size.0 as f32 / scale.max(0.5);
    let height = size.1 as f32 / scale.max(0.5);
    let diameter = 46.0;
    let step = 54.0;
    let mid_x = width * 0.5;
    let circle = |x| Shape::circle([x, 36.0], diameter);
    let panel_w = (width - 48.0).clamp(140.0, 520.0);
    let panel_h = 78.0;
    let panel_y = height * 0.58;
    let panel = Shape::rounded([mid_x, panel_y], [panel_w, panel_h], 28.0);
    let lens = Shape::lens([mid_x + panel_w * 0.22, panel_y], 72.0);
    vec![
        Group {
            spacing: 16.0,
            shapes: vec![circle(mid_x - step), circle(mid_x), circle(mid_x + step)],
        },
        Group {
            spacing: 0.0,
            shapes: vec![panel],
        },
        Group {
            spacing: 0.0,
            shapes: vec![lens],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::smooth_corner;

    #[test]
    fn ios_corner_is_a_superellipse() {
        let (extent, exponent) = smooth_corner(16.0, 0.6, 30.0);
        assert!((extent - 21.0688).abs() < 1e-3, "{extent}");
        assert!((exponent - 2.786).abs() < 1e-3, "{exponent}");
    }

    #[test]
    fn a_full_corner_falls_back_to_a_circle() {
        let (extent, exponent) = smooth_corner(30.0, 0.6, 30.0);
        assert_eq!(extent, 30.0);
        assert_eq!(exponent, 2.0);
    }
}
