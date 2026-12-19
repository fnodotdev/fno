use super::fmt_g;

#[test]
fn matches_python_g() {
    assert_eq!(fmt_g(0.0), "0");
    assert_eq!(fmt_g(60.0), "60");
    assert_eq!(fmt_g(0.25), "0.25");
    assert_eq!(fmt_g(1.5), "1.5");
    assert_eq!(fmt_g(1.0 / 60.0), "0.0166667");
    assert_eq!(fmt_g(61.0 / 60.0), "1.01667");
    assert_eq!(fmt_g(1e-4), "0.0001");
    assert_eq!(fmt_g(1.0 / 60000.0), "1.66667e-05");
    assert_eq!(fmt_g(999999.0), "999999");
    assert_eq!(fmt_g(999999.9), "1e+06");
    assert_eq!(fmt_g(1e6), "1e+06");
    assert_eq!(fmt_g(1234567.0), "1.23457e+06");
}
