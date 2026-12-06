use fp_core::screen::*;
fn r(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect::new(x, y, w, h).unwrap()
}

#[test]
fn dpi_conversion_matches_source_and_rounds_half_away_from_zero() {
    for (dpi, expected) in [
        (0, 1.0),
        (47, 1.0),
        (48, 0.5),
        (96, 1.0),
        (120, 1.25),
        (144, 1.5),
        (192, 2.0),
        (960, 10.0),
        (961, 1.0),
    ] {
        assert_eq!(scale(dpi), expected);
    }
    assert_eq!(to_px(0.5, 1.0).unwrap(), 1);
    assert_eq!(to_px(-0.5, 1.0).unwrap(), -1);
    assert_eq!(to_dip(1920, 2.0).unwrap(), 960.0);
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert!(to_px(1.0, bad).is_err());
        assert!(to_dip(1, bad).is_err());
    }
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MAX] {
        assert!(to_px(bad, 1.0).is_err());
    }
}
#[test]
fn source_initial_normal_examples_fit_mixed_dpi_and_negative_origins() {
    let work = r(0, 0, 1920, 1032);
    assert_eq!(initial_normal(1280.0, 820.0, 1.5, work).unwrap(), work);
    assert_eq!(
        initial_normal(1280.0, 820.0, 2.0, r(0, 0, 3000, 1952)).unwrap(),
        r(220, 156, 2560, 1640)
    );
    let work = r(-2560, 0, 2560, 1400);
    let value = initial_normal(1280.0, 820.0, 1.25, work).unwrap();
    assert!(work.contains(value));
    assert_eq!((value.width(), value.height()), (1600, 1025));
    assert!(initial_normal(0.0, 1.0, 1.0, work).is_err());
    assert!(initial_normal(1.0, 1.0, 1.0, Rect::default()).is_err());
}
#[test]
fn normal_fit_and_minimums_preserve_source_physical_pixel_rules() {
    let work = r(0, 0, 1920, 1032);
    assert_eq!(fit_inside(r(0, -99, 1920, 1230), work).unwrap(), work);
    assert_eq!(
        fit_inside(r(1500, 100, 1000, 600), work).unwrap(),
        r(920, 100, 1000, 600)
    );
    assert_eq!(
        fit_inside(r(100, 100, 800, 600), work).unwrap(),
        r(100, 100, 800, 600)
    );
    assert_eq!(
        min_size_for(work, 2.0, 900.0, 600.0).unwrap(),
        (900.0, 516.0)
    );
    assert_eq!(
        min_size_for(r(0, 0, 3000, 1952), 2.0, 900.0, 600.0).unwrap(),
        (900.0, 600.0)
    );
    assert_eq!(fit_inside(Rect::default(), work).unwrap(), r(0, 0, 1, 1));
}
#[test]
fn every_source_monitor_union_and_stale_virtual_case_is_preserved() {
    let left = r(-1920, 0, 1920, 1080);
    let main = r(0, 0, 2880, 1800);
    let above = r(0, -1080, 1920, 1080);
    let both = r(-1920, 0, 4800, 1800);
    assert_eq!(bounding_box(&[left, main]).unwrap(), Some(both));
    assert_eq!(
        bounding_box(&[main, above]).unwrap(),
        Some(r(0, -1080, 2880, 2880))
    );
    assert_eq!(
        bounding_box(&[left, main, above]).unwrap(),
        Some(r(-1920, -1080, 4800, 2880))
    );
    assert_eq!(bounding_box(&[Rect::default(), main]).unwrap(), Some(main));
    assert_eq!(bounding_box(&[]).unwrap(), None);
    assert_eq!(
        cover_target(Some(main), &[left, main], Some(main)).unwrap(),
        both
    );
    assert_eq!(cover_target(Some(main), &[main], Some(main)).unwrap(), main);
    assert_eq!(cover_target(None, &[left, main], None).unwrap(), both);
    assert_eq!(cover_target(Some(both), &[], Some(main)).unwrap(), both);
    assert_eq!(cover_target(None, &[], Some(main)).unwrap(), main);
    assert_eq!(cover_target(None, &[], None), Err(GeometryError::Empty));
}
#[test]
fn source_cover_tolerances_refuse_two_pixel_gaps_and_three_pixel_overhang() {
    let target = r(-1920, 0, 4800, 1800);
    assert!(covers_with(target, target, 0, 0));
    for window in [
        r(-1920, 0, 4799, 1800),
        r(-1920, 0, 4800, 1799),
        r(-1919, 0, 4799, 1800),
        r(-1920, 1, 4800, 1799),
        r(-1919, 1, 4798, 1798),
        r(-1921, -1, 4802, 1802),
    ] {
        assert!(covers(window, target), "{window:?}");
    }
    for window in [
        r(0, 0, 2880, 1800),
        r(-1920, 0, 4798, 1800),
        r(-1920, 0, 4800, 1798),
        r(-1918, 0, 4798, 1800),
        r(-1920, 2, 4800, 1798),
        r(-1918, 2, 4796, 1796),
        r(-1923, 0, 4803, 1800),
        Rect::default(),
    ] {
        assert!(!covers(window, target), "{window:?}");
    }
    assert!(!covers(target, Rect::default()));
    assert!(!covers(r(0, 0, 2880, 1752), r(0, 0, 2880, 1800)));
    assert_eq!(gaps(r(-1918, 5, 4790, 1790), target), [2, 5, 8, 5]);
    assert_eq!(gaps(r(-1930, -2, 4900, 1900), target), [0; 4]);
}
#[test]
fn content_fill_rejects_status_rows_and_preserves_source_overhang_behavior() {
    let client = r(0, 0, 1920, 1080);
    assert!(fills(client, client));
    assert!(fills(client, r(0, 0, 1919, 1079)));
    assert!(fills(client, r(-20, -20, 1960, 1120)));
    assert!(!fills(client, r(0, 0, 1920, 1056)));
    assert!(!fills(client, r(0, 0, 1918, 1080)));
    assert!(!fills(r(0, 0, 2880, 1800), r(0, 0, 2880, 1764)));
    assert!(!fills(client, Rect::default()));
}
#[test]
fn overflow_and_nonfinite_input_cannot_wrap_into_false_coverage() {
    assert!(Rect::new(i32::MAX, 0, 1, 1).is_err());
    assert!(Rect::new(0, 0, -1, 1).is_err());
    assert!(Rect::from_ltrb(i32::MIN, 0, i32::MAX, 1).is_err());
    let left = r(i32::MIN, 0, 1, 1);
    let right = r(i32::MAX - 1, 0, 1, 1);
    assert!(left.union(right).is_err());
    assert!(cover_target(Some(left), &[right], None).is_err());
    assert!(!covers(left, right));
    assert!(!fills(left, right));
    assert_eq!(gaps(right, left)[0], u32::MAX as u64 - 1);
    assert!(initial_normal(f64::MAX, 820.0, 2.0, r(0, 0, 1920, 1080)).is_err());
    assert!(bounding_box(&vec![Rect::default(); 1025]).is_err());
    assert_eq!(r(-1, 2, 3, 4).short(), "-1,2 3x4");
}

#[test]
fn cover_tolerances_hold_on_a_negative_origin_with_mixed_sizes() {
    let vs = r(-1920, 0, 4800, 1800);
    let main = r(0, 0, 2880, 1800);
    let ok = |w: Rect| covers(w, vs);
    assert!(covers_with(vs, vs, 0, 1));
    assert!(!covers(main, vs));
    assert!(ok(r(-1920, 0, 4799, 1800)));
    assert!(!ok(r(-1920, 0, 4798, 1800)));
    assert!(ok(r(-1920, 0, 4800, 1799)));
    assert!(!ok(r(-1920, 0, 4800, 1798)));
    assert!(ok(r(-1919, 0, 4799, 1800)));
    assert!(!ok(r(-1918, 0, 4798, 1800)));
    assert!(ok(r(-1920, 1, 4800, 1799)));
    assert!(!ok(r(-1920, 2, 4800, 1798)));
    assert!(ok(r(-1919, 1, 4798, 1798)));
    assert!(!ok(r(-1918, 2, 4796, 1796)));
    assert!(ok(r(-1921, -1, 4802, 1802)));
    assert!(!ok(r(-1923, 0, 4803, 1800)));
    assert!(!covers(r(0, 0, 2880, 1752), main));
    assert!(!covers(Rect::default(), vs) && !covers(vs, Rect::default()));
    assert_eq!(gaps(r(-1918, 5, 4790, 1790), vs), [2, 5, 8, 5]);
    assert_eq!(gaps(r(-1930, -2, 4900, 1900), vs), [0, 0, 0, 0]);
}

#[test]
fn placement_line_keeps_key_fields_first_and_log_lines_are_cut_at_the_tail() {
    let huge = r(-12345, -12345, 123456, 123456);
    let line = placement_line(
        "preview start, after layout",
        false,
        huge,
        huge,
        huge,
        huge,
        Some(huge),
        Some(huge),
        192,
        2,
        Some("content(px)=123456x123456 min=900x600"),
    );
    assert!(line.chars().count() < MAX_LOG_LINE);
    let cut = clean_log_line(&format!("{line}{}", "x".repeat(500)));
    assert!(cut.starts_with(
        "placement covers=False why=preview start, after layout target=-12345,-12345 123456x123456 final="
    ));
    assert!(cut.contains(" dpi=192 ") && cut.contains("awareness=2"));
    assert!(line.contains("scale=2 "));
    assert!(!clean_log_line("a\r\nb").contains('\n'));
    assert_eq!(
        clean_log_line(&"y".repeat(900)).chars().count(),
        MAX_LOG_LINE + 1
    );
    assert_eq!(format_scale(1.25), "1.25");
    assert_eq!(format_scale(1.5), "1.5");
    assert_eq!(format_scale(1.0), "1");
}
