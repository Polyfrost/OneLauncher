use super::*;

#[test]
fn being_within_the_slop_of_the_end_counts_as_the_bottom() {
    assert!(scrolled_to_bottom(1000., 300., -700.));
    assert!(scrolled_to_bottom(1000., 300., -699.));
    assert!(!scrolled_to_bottom(1000., 300., -600.));
    assert!(scrolled_to_bottom(200., 300., 0.));
}
