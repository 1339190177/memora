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

/// Desktop chrome at the sizes used in `desktop`: a search pill, toolbar buttons,
/// a menu card, and the chat dock.
///
/// Search is the 42 pt capsule from `search_box`. Toolbar buttons are 32 pt tall.
/// The card uses the 16 pt corner, and the dock uses the 28 pt pane corner.
pub fn desktop_components(size: (u32, u32), scale: f32) -> Vec<Group> {
    let width = size.0 as f32 / scale.max(0.5);
    let height = size.1 as f32 / scale.max(0.5);
    let search_w = (width * 0.42).clamp(220.0, 360.0);
    let mut search = Shape::rounded([28.0 + search_w * 0.5, 30.0], [search_w, 42.0], 21.0);
    search.finish = Finish::Clear;
    search.frost = 3.0;
    search.bend = 14.0;
    search.depth = 16.0;
    search.dispersion = 0.15;
    search.specular = 0.28;
    search.shadow = 0.04;
    search.edge = 0.14;

    let mut open = Shape::rounded([0.0, 30.0], [132.0, 32.0], 16.0);
    open.finish = Finish::Clear;
    open.frost = 2.5;
    open.bend = 10.0;
    open.depth = 14.0;
    open.dispersion = 0.18;
    open.specular = 0.34;
    open.shadow = 0.04;
    open.edge = 0.12;
    let icon = |center: [f32; 2]| {
        let mut shape = Shape::rounded(center, [36.0, 32.0], 16.0);
        shape.finish = Finish::Clear;
        shape.frost = 2.5;
        shape.bend = 10.0;
        shape.depth = 14.0;
        shape.dispersion = 0.18;
        shape.specular = 0.36;
        shape.shadow = 0.035;
        shape.edge = 0.12;
        shape
    };
    let icons_w = 132.0 + 8.0 + 4.0 * 36.0 + 4.0 * 8.0;
    let icons_left = width - 24.0 - icons_w;
    open.center[0] = icons_left + 66.0;
    let tools = vec![
        open,
        icon([icons_left + 132.0 + 8.0 + 18.0, 30.0]),
        icon([icons_left + 132.0 + 8.0 + 18.0 + 44.0, 30.0]),
        icon([icons_left + 132.0 + 8.0 + 18.0 + 88.0, 30.0]),
        icon([icons_left + 132.0 + 8.0 + 18.0 + 132.0, 30.0]),
    ];

    let mut card = Shape::rounded([136.0, 168.0], [200.0, 132.0], 16.0);
    card.frost = 8.0;
    card.bend = 12.0;
    card.depth = 18.0;

    let pane_w = (width * 0.34).clamp(200.0, 280.0);
    let pane_h = (height - 108.0).clamp(160.0, 420.0);
    let pane = Shape::rounded(
        [width - 24.0 - pane_w * 0.5, 84.0 + pane_h * 0.5],
        [pane_w, pane_h],
        28.0,
    );

    vec![
        Group {
            spacing: 0.0,
            shapes: tools,
        },
        Group {
            spacing: 0.0,
            shapes: vec![search],
        },
        Group {
            spacing: 0.0,
            shapes: vec![card],
        },
        Group {
            spacing: 0.0,
            shapes: vec![pane],
        },
    ]
}

/// Name of a preview scene. `0` is the survey chart. `1`–`3` are desktop screens.
pub fn scene_name(scene: u32) -> &'static str {
    match scene {
        1 => "资料库",
        2 => "项目与侧栏",
        3 => "筛选菜单",
        _ => "色带",
    }
}

/// Glass for one desktop screen. Scene `0` is the survey chart.
///
/// The rectangles match the backdrop shader, so a pane sits on the content it
/// is supposed to frost.
pub fn desktop_scene(scene: u32, size: (u32, u32), scale: f32) -> Vec<Group> {
    match scene {
        1 => library_scene(size, scale),
        2 => workspace_scene(size, scale),
        3 => menu_scene(size, scale),
        _ => sample_scene(size, scale),
    }
}

fn points(size: (u32, u32), scale: f32) -> (f32, f32) {
    let scale = scale.max(0.5);
    (size.0 as f32 / scale, size.1 as f32 / scale)
}

fn clear_control(center: [f32; 2], size: [f32; 2], radius: f32) -> Shape {
    let mut shape = Shape::rounded(center, size, radius);
    shape.finish = Finish::Clear;
    shape.frost = 2.0;
    shape.bend = 11.0;
    shape.depth = 14.0;
    shape.refraction = 0.75;
    shape.dispersion = 0.1;
    shape.specular = 0.22;
    shape.splay = 0.18;
    shape.rim = 0.1;
    shape.rim_shade = 0.03;
    shape.edge = 0.05;
    shape.shadow = 0.07;
    shape
}

fn content_pane(center: [f32; 2], size: [f32; 2], radius: f32) -> Shape {
    let mut shape = Shape::rounded(center, size, radius);
    shape.frost = 4.0;
    shape.bend = 14.0;
    shape.depth = 16.0;
    shape.refraction = 0.55;
    shape.dispersion = 0.05;
    shape.specular = 0.24;
    shape.splay = 0.16;
    shape.rim = 0.11;
    shape.rim_shade = 0.04;
    shape.edge = 0.06;
    shape.shadow = 0.11;
    shape
}

fn library_scene(size: (u32, u32), scale: f32) -> Vec<Group> {
    let (width, height) = points(size, scale);
    let search = clear_control([152.0, 100.0], [248.0, 42.0], 21.0);
    let pane_w = (width - 334.0).max(120.0);
    let pane_h = (height - 40.0).max(140.0);
    let pane = content_pane(
        [314.0 + pane_w * 0.5, 20.0 + pane_h * 0.5],
        [pane_w, pane_h],
        28.0,
    );
    vec![
        Group {
            spacing: 0.0,
            shapes: vec![search],
        },
        Group {
            spacing: 0.0,
            shapes: vec![pane],
        },
    ]
}

fn workspace_scene(size: (u32, u32), scale: f32) -> Vec<Group> {
    let (width, height) = points(size, scale);
    let mut tools = vec![clear_control([184.0, 30.0], [176.0, 32.0], 16.0)];
    let tools_w = 148.0 + 8.0 + 4.0 * 36.0 + 4.0 * 8.0;
    let tools_left = width - 24.0 - tools_w;
    if tools_left - 280.0 > 180.0 {
        let track_w = (tools_left - 280.0 - 24.0).min(240.0);
        let track_x = 280.0 + (tools_left - 280.0 - track_w) * 0.5;
        let mut track = clear_control([track_x + track_w * 0.5, 30.0], [track_w, 36.0], 18.0);
        track.frost = 1.2;
        track.bend = 8.0;
        track.specular = 0.14;
        track.shadow = 0.03;
        tools.push(track);
    }
    tools.push(clear_control(
        [tools_left + 74.0, 30.0],
        [148.0, 32.0],
        16.0,
    ));
    for index in 0..4 {
        let x = tools_left + 148.0 + 8.0 + 18.0 + index as f32 * 44.0;
        tools.push(clear_control([x, 30.0], [36.0, 32.0], 16.0));
    }
    let pane_w = (width * 0.36).clamp(240.0, 380.0);
    let pane_h = (height - 108.0).max(160.0).min(height - 104.0);
    let dock_x = width - 20.0 - pane_w;
    let dock = content_pane(
        [dock_x + pane_w * 0.5, 84.0 + pane_h * 0.5],
        [pane_w, pane_h],
        28.0,
    );
    let input = clear_control(
        [dock_x + pane_w * 0.5, 84.0 + pane_h - 37.0],
        [pane_w - 32.0, 42.0],
        21.0,
    );
    vec![
        Group {
            spacing: 0.0,
            shapes: tools,
        },
        Group {
            spacing: 0.0,
            shapes: vec![dock],
        },
        Group {
            spacing: 0.0,
            shapes: vec![input],
        },
    ]
}

fn menu_scene(size: (u32, u32), scale: f32) -> Vec<Group> {
    let (width, height) = points(size, scale);
    let pane_w = (width * 0.48).min(380.0);
    let pane_h = (height - 48.0).max(160.0);
    let pane = content_pane(
        [28.0 + pane_w * 0.5, 24.0 + pane_h * 0.5],
        [pane_w, pane_h],
        28.0,
    );
    let search = clear_control(
        [44.0 + (pane_w - 32.0) * 0.5, 101.0],
        [pane_w - 32.0, 42.0],
        21.0,
    );
    let menu_w = 196.0;
    let menu_h = 188.0;
    let menu_x = 28.0 + pane_w - 16.0;
    let mut menu = Shape::rounded(
        [menu_x + menu_w * 0.5, 132.0 + menu_h * 0.5],
        [menu_w, menu_h],
        16.0,
    );
    menu.frost = 2.4;
    menu.bend = 10.0;
    menu.depth = 14.0;
    menu.refraction = 0.6;
    menu.dispersion = 0.06;
    menu.specular = 0.2;
    menu.splay = 0.16;
    menu.rim = 0.09;
    menu.rim_shade = 0.03;
    menu.edge = 0.05;
    menu.shadow = 0.09;
    vec![
        Group {
            spacing: 0.0,
            shapes: vec![pane],
        },
        Group {
            spacing: 0.0,
            shapes: vec![search],
        },
        Group {
            spacing: 0.0,
            shapes: vec![menu],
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
