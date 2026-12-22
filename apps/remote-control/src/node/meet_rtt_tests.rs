use super::{MeetRtt, PathKind};
use iroh::endpoint::PathId;

#[test]
fn smooths_only_samples_from_the_same_selected_route() {
    let mut f = MeetRtt::default();
    let a = PathId::from(1u32);
    let b = PathId::from(2u32);
    assert_eq!(f.sample(Some((a, PathKind::Relay, 300.0))).1, 300.0);
    assert_eq!(f.sample(Some((b, PathKind::Direct, 3.0))).1, 3.0);
    // Ignore a single spike on the same direct path.
    assert_eq!(f.sample(Some((b, PathKind::Direct, 180.0))).1, 3.0);
    // Different direct path: do not smooth it against the previous one.
    assert_eq!(f.sample(Some((a, PathKind::Direct, 15.0))).1, 15.0);
    f.reset(); // A new meet connection can reuse the same path ID.
    assert_eq!(f.sample(Some((a, PathKind::Direct, 20.0))).1, 20.0);
}

#[test]
fn missing_or_invalid_sample_never_reuses_old_rtt() {
    let mut f = MeetRtt::default();
    let a = PathId::from(0u32);
    f.sample(Some((a, PathKind::Relay, 400.0)));
    assert_eq!(f.sample(None), (PathKind::None, 0.0));
    for invalid in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(f.sample(Some((a, PathKind::Direct, 12.0))).1, 12.0);
        assert_eq!(f.sample(Some((a, PathKind::Direct, invalid))), (PathKind::Direct, 0.0));
        assert_eq!(f.sample(Some((a, PathKind::Direct, 0.5))).1, 0.5);
        f.reset();
    }
}
