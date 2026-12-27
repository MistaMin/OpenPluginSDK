use openplugin_dsp::LookupTable;

#[test]
fn ends_match_the_function_exactly() {
    let function = |x: f32| (x * 0.37).sin() * 2.3 + 0.1;
    let start = -3.25f32;
    let end = 7.5f32;
    let table = LookupTable::new(257, start..=end, function).unwrap();
    assert_eq!(table.value(start).to_bits(), function(start).to_bits());
    assert_eq!(table.value(end).to_bits(), function(end).to_bits());
    assert_eq!(table.value(start - 100.0).to_bits(), function(start).to_bits());
    assert_eq!(table.value(end + 100.0).to_bits(), function(end).to_bits());
}

#[test]
fn values_between_points_lie_between_them() {
    let function = |x: f32| x * x;
    let table = LookupTable::new(5, 0.0..=4.0, function).unwrap();
    // Grid points at x = 0, 1, 2, 3, 4 hold 0, 1, 4, 9, 16.
    assert!((table.value(0.5) - 0.5).abs() < 1e-6);
    assert!((table.value(1.25) - 1.75).abs() < 1e-6);
    assert!((table.value(2.5) - 6.5).abs() < 1e-6);
    assert!((table.value(3.9) - 15.3).abs() < 1e-5);

    for i in 0..=400 {
        let x = i as f32 * 0.01;
        let left = x.floor();
        let a = function(left);
        let b = function((left + 1.0).min(4.0));
        let y = table.value(x);
        assert!(y >= a.min(b) - 1e-4 && y <= a.max(b) + 1e-4, "x {x}: {y} not in [{a}, {b}]");
    }
}

#[test]
fn non_finite_x_returns_zero() {
    let table = LookupTable::new(9, -2.0..=2.0, |x| x * x).unwrap();
    for x in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let y = table.value(x);
        assert_eq!(y, 0.0);
        assert!(y.is_finite());
    }
}

#[test]
fn bad_arguments_return_none() {
    let function = |x: f32| x;
    assert!(LookupTable::new(0, 0.0..=1.0, function).is_none());
    assert!(LookupTable::new(1, 0.0..=1.0, function).is_none());
    assert!(LookupTable::new(4, 1.0..=0.0, function).is_none());
    assert!(LookupTable::new(4, 1.0..=1.0, function).is_none());
    assert!(LookupTable::new(4, f32::NAN..=1.0, function).is_none());
    assert!(LookupTable::new(4, 0.0..=f32::INFINITY, function).is_none());
    assert!(LookupTable::new(4, f32::NEG_INFINITY..=1.0, function).is_none());
    assert!(LookupTable::new(4, f32::MIN..=f32::MAX, function).is_none());
    assert!(LookupTable::new(2, -1.0..=1.0, function).is_some());
}

#[test]
fn non_finite_function_values_are_stored_as_zero() {
    let table = LookupTable::new(3, 0.0..=2.0, |x| {
        if x == 0.0 {
            f32::NAN
        } else if x == 2.0 {
            f32::INFINITY
        } else {
            1.0
        }
    })
    .unwrap();
    assert_eq!(table.value(0.0), 0.0);
    assert_eq!(table.value(1.0), 1.0);
    assert_eq!(table.value(2.0), 0.0);
}
