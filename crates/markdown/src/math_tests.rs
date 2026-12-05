use super::*;

#[test]
fn inline_and_block_formulas_render_real_svg() {
    let inline = render_math_svg("E = mc^2", false).expect("inline render");
    assert!(inline.contains("<svg"), "inline output: {inline}");
    assert!(inline.contains("<path"), "inline should contain glyph paths");
    let block = render_math_svg("\\int_0^1 x^2 dx = \\frac{1}{3}", true).expect("block render");
    assert!(block.contains("<svg"), "block output: {block}");
}

#[test]
fn inline_and_block_formulas_render_on_a_transparent_background() {
    let renderer = gpui::SvgRenderer::new(std::sync::Arc::new(()));
    for display in [false, true] {
        let svg = render_math_svg_with_color("E = mc^2", display, "#cbd5e1").expect("formula SVG");
        let image = renderer
            .render_single_frame(svg.as_bytes(), 1.0)
            .expect("formula raster");
        let pixels = image.as_bytes(0).expect("formula pixels");
        assert!(pixels.chunks_exact(4).any(|pixel| pixel[3] == 0));
        assert!(
            pixels
                .chunks_exact(4)
                .any(|pixel| pixel == [0xe1, 0xd5, 0xcb, 0xff])
        );
    }
}

#[test]
fn cjk_text_in_math_renders_with_system_font() {
    assert!(
        !system_cjk_fonts().is_empty(),
        "this machine must provide a CJK font for the probe"
    );
    let svg = render_math_svg("\\text{中文笔记}", false).expect("cjk render");
    assert!(svg.contains("<svg"));
    assert!(svg.contains("<path"), "CJK glyphs must produce paths: {svg}");
}

#[test]
fn unknown_command_and_invalid_input_fall_back_to_error() {
    assert!(matches!(
        render_math_svg("\\definitelynotacommand{x}", false),
        Err(MathError::Convert(_) | MathError::Compile(_))
    ));
    assert!(matches!(
        render_math_svg("\\frac", false),
        Err(MathError::Compile(_))
    ));
}

#[test]
fn oversized_input_is_rejected_before_typesetting() {
    assert_eq!(
        render_math_svg(&"x".repeat(MAX_MATH_SOURCE_BYTES + 1), false),
        Err(MathError::BudgetExceeded)
    );
}

#[test]
fn expired_deadline_discards_late_result() {
    assert_eq!(
        render_with_deadline("x", false, Duration::ZERO),
        Err(MathError::Timeout)
    );
}

#[test]
fn ranges_skip_fences_and_escaped_dollars() {
    let source = "inline $a+b$ then \\$not$ math\n\n$$\n\\frac{1}{2}\n$$\n\n```\n$code$\n```\n\nunclosed $x\n";
    let ranges = math_ranges(source);
    assert_eq!(ranges.len(), 2, "ranges: {ranges:?}");
    assert_eq!(&source[ranges[0].source.clone()], "$a+b$");
    assert!(!ranges[0].display);
    assert!(ranges[1].display);
    assert!(source[ranges[1].source.clone()].starts_with("$$"));
}

#[test]
fn failed_render_leaves_source_range_available_for_fallback() {
    let source = "坏公式 $\\frac$ 保留\n";
    let ranges = math_ranges(source);
    assert_eq!(ranges.len(), 1);
    let latex = &source[ranges[0].source.clone()];
    assert!(render_math_svg(latex.trim_matches('$'), false).is_err());
    assert_eq!(source, "坏公式 $\\frac$ 保留\n");
}
#[test]
fn matrix_environment_renders_via_prelude() {
    let svg = render_math_svg(
        "\\begin{pmatrix} a & b \\\\ c & d \\end{pmatrix}",
        true,
    )
    .expect("matrix render");
    assert!(svg.contains("<svg"));
    assert!(svg.contains("<path"));
}

#[test]
fn full_queue_honors_total_deadline_without_blocking() {
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Mutex::new(release_rx);
    let pool = MathWorkerPool::spawn(2, move |_, _, _| {
        let _ = release_rx.lock().unwrap().recv_timeout(Duration::from_millis(250));
        Ok("<svg/>".into())
    })
    .expect("pool");

    // 1 active + 2 queued saturate the isolated queue.
    let mut holders = Vec::new();
    for _ in 0..3 {
        let p = Arc::clone(&pool);
        holders.push(std::thread::spawn(move || {
            let _ = p.submit_with_deadline("x", false, None, Duration::from_millis(300));
        }));
    }
    std::thread::sleep(Duration::from_millis(20));

    let started = Instant::now();
    let res = pool.submit_with_deadline("overflow", false, None, Duration::from_millis(10));
    let elapsed = started.elapsed();

    assert!(matches!(res, Err(SubmitFailure::Timeout)));
    assert!(
        elapsed < Duration::from_millis(50),
        "queue full submit blocked too long: {elapsed:?}"
    );

    drop(release_tx);
    pool.retire();
    for holder in holders {
        let _ = holder.join();
    }
}
