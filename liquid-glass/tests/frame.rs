use liquid_glass::{render_rgba, sample_scene};

#[test]
fn glass_refracts_the_chart_and_leaves_the_corner() {
    let size = (640, 400);
    let scale = 2.0;
    let shift = 0.35;
    let Some(bare) = render_rgba(size, scale, shift, false, &[]) else {
        eprintln!("no GPU adapter; skipping the glass frame test");
        return;
    };
    let Some(glass) = render_rgba(size, scale, shift, false, &sample_scene(size, scale)) else {
        eprintln!("no GPU adapter; skipping the glass frame test");
        return;
    };
    let path = std::path::PathBuf::from("/tmp/liquid-glass-preview.png");
    image::save_buffer(
        &path,
        &glass,
        size.0,
        size.1,
        image::ExtendedColorType::Rgba8,
    )
    .expect("png");

    let pixel = |buf: &[u8], x: u32, y: u32| {
        let index = ((y * size.0 + x) * 4) as usize;
        [buf[index], buf[index + 1], buf[index + 2], buf[index + 3]]
    };
    let corner = pixel(&glass, 2, 2);
    let bare_corner = pixel(&bare, 2, 2);
    assert_eq!(corner[3], 255, "backdrop stays opaque");
    assert_eq!(corner, bare_corner, "glass must not paint the empty corner");

    // Panel center of sample_scene at this size: (160 pt, 116 pt) → (320, 232) px.
    let inside = pixel(&glass, 320, 232);
    let chart = pixel(&bare, 320, 232);
    assert_eq!(inside[3], 255);
    let delta = inside
        .iter()
        .zip(chart)
        .take(3)
        .map(|(a, b)| (*a as i32 - b as i32).abs())
        .sum::<i32>();
    assert!(
        delta > 24,
        "panel center should differ from the bare chart, got glass {inside:?} chart {chart:?}"
    );
    assert!(
        inside[0] as u16 + inside[1] as u16 + inside[2] as u16 > 40,
        "panel center went black: {inside:?}"
    );
    // Clear bead over the red band. A milky lift collapses this spread.
    let bead = pixel(&glass, 320, 72);
    let spread = bead
        .iter()
        .take(3)
        .copied()
        .max()
        .unwrap()
        .saturating_sub(bead.iter().take(3).copied().min().unwrap());
    assert!(spread > 40, "clear bead lost the backdrop color: {bead:?}");
    // Inside the panel, away from the rim. Regular frost should wipe the 9 px hairs.
    let column = |buf: &[u8]| {
        let mut lo = 255u8;
        let mut hi = 0u8;
        for y in 210..250 {
            let sample = pixel(buf, 200, y);
            lo = lo.min(sample[0]);
            hi = hi.max(sample[0]);
        }
        u32::from(hi - lo)
    };
    let chart_hairs = column(&bare);
    let glass_hairs = column(&glass);
    assert!(
        chart_hairs > 40 && glass_hairs * 4 < chart_hairs,
        "panel frost left the hairs, chart {chart_hairs} glass {glass_hairs}"
    );
    eprintln!("wrote {}", path.display());
}
