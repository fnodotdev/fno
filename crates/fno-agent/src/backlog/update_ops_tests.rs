use super::*;

#[test]
fn parse_splits_on_the_first_equals() {
    let op = parse_op_token("details+=a=b").expect("operator");
    assert_eq!(op.field, "details");
    assert_eq!(op.op, Op::Add);
    assert_eq!(op.value, "a=b");
    assert_eq!(op.token, "details+=a=b");
}

#[test]
fn kinds_refuse_the_operators_they_do_not_take() {
    let scalar = parse_op_token("title+=x").expect("operator");
    assert_eq!(check(&scalar).unwrap_err(), "Error: title takes = only.");
    let records = parse_op_token("additional_prs=1").expect("operator");
    assert_eq!(
        check(&records).unwrap_err(),
        "Error: additional_prs takes += and -= only."
    );
    let retired = parse_op_token("status=ready").expect("operator");
    assert_eq!(
        check(&retired).unwrap_err(),
        "Error: 'status' is retired. Use --status <word>."
    );
}
