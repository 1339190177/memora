use liquid_glass::{desktop_components, desktop_scene, render_rgba, sample_scene};

#[test]
fn glass_refracts_the_chart_and_leaves_the_corner() {
    let size = (640, 400);
    let scale = 2.0;
    let shift = 0.35;
    let Some(bare) = render_rgba(size, scale, shift, false, 0, &[]) else {
        eprintln!("no GPU adapter; skipping the glass frame test");
        return;
    };
    let Some(glass) = render_rgba(size, scale, shift, false, 0, &sample_scene(size, scale)) else {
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

#[test]
fn desktop_components_keep_their_materials() {
    let size = (1280, 800);
    let scale = 2.0;
    let Some(bare) = render_rgba(size, scale, 0.2, false, 0, &[]) else {
        eprintln!("no GPU adapter; skipping the component sheet");
        return;
    };
    let Some(glass) = render_rgba(size, scale, 0.2, false, 0, &desktop_components(size, scale))
    else {
        eprintln!("no GPU adapter; skipping the component sheet");
        return;
    };
    let path = std::path::PathBuf::from("/tmp/liquid-glass-components.png");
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
    assert_eq!(
        pixel(&glass, 2, 2),
        pixel(&bare, 2, 2),
        "empty corner stays the chart"
    );

    // Dock center at this size: (507.2 pt, 228 pt) → (1014, 456) px.
    let dock = pixel(&glass, 1014, 456);
    let chart = pixel(&bare, 1014, 456);
    let delta = dock
        .iter()
        .zip(chart)
        .take(3)
        .map(|(a, b)| (*a as i32 - b as i32).abs())
        .sum::<i32>();
    assert!(
        delta > 24,
        "dock should read as glass, got {dock:?} over {chart:?}"
    );
    assert!(
        dock[0] as u16 + dock[1] as u16 + dock[2] as u16 > 80,
        "dock went dark: {dock:?}"
    );

    // Search pill center: (162.4 pt, 30 pt) → (325, 60) px. Clear keeps the band's color.
    let search = pixel(&glass, 325, 60);
    let spread = search.iter().take(3).copied().max().unwrap()
        - search.iter().take(3).copied().min().unwrap();
    assert!(spread > 24, "search pill went flat: {search:?}");
    eprintln!("wrote {}", path.display());
}

#[test]
fn desktop_scenes_keep_a_light_page_under_the_glass() {
    let size = (1280, 800);
    let scale = 2.0;
    let pixel = |buf: &[u8], x: u32, y: u32| {
        let index = ((y * size.0 + x) * 4) as usize;
        [buf[index], buf[index + 1], buf[index + 2], buf[index + 3]]
    };
    let save = |scene: u32, name: &str| -> Option<Vec<u8>> {
        let glass = render_rgba(
            size,
            scale,
            0.0,
            false,
            scene,
            &desktop_scene(scene, size, scale),
        )?;
        let path = std::path::PathBuf::from(format!("/tmp/liquid-glass-{name}.png"));
        image::save_buffer(
            &path,
            &glass,
            size.0,
            size.1,
            image::ExtendedColorType::Rgba8,
        )
        .expect("png");
        eprintln!("wrote {}", path.display());
        Some(glass)
    };
    let Some(library) = save(1, "library") else {
        eprintln!("no GPU adapter; skipping the desktop scenes");
        return;
    };
    let workspace = save(2, "workspace").expect("adapter already found");
    let menu = save(3, "menu").expect("adapter already found");

    let corner = pixel(&library, 8, 8);
    let spread = corner.iter().take(3).copied().max().unwrap()
        - corner.iter().take(3).copied().min().unwrap();
    assert!(
        spread < 80,
        "library corner is still a color band: {corner:?}"
    );
    assert!(
        corner[0] > 180 && corner[1] > 180 && corner[2] > 180,
        "library page went dark: {corner:?}"
    );

    // Feed pane center at 640×400 pt: x = 314 + (640-334)/2 = 467, y = 20 + 180 = 200.
    let pane = pixel(&library, 934, 400);
    assert!(
        pane[0] as u16 + pane[1] as u16 + pane[2] as u16 > 500,
        "library pane went dark: {pane:?}"
    );
    let page = pixel(&workspace, 80, 400);
    let dock = pixel(&workspace, 1040, 500);
    let page_spread =
        page.iter().take(3).copied().max().unwrap() - page.iter().take(3).copied().min().unwrap();
    assert!(page_spread < 40, "workspace page is still banded: {page:?}");
    assert_ne!(dock, page, "dock should not copy the page");

    // Menu card center: pane_w = min(307.2, 380) = 307.2, menu x = 319.2, center x = 417.2, y = 226.
    let card = pixel(&menu, 834, 452);
    let list = pixel(&menu, 300, 500);
    assert_ne!(card, list, "menu card should read apart from the list");
}
