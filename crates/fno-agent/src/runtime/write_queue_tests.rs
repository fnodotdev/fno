use super::*;

#[test]
fn fifo_order_preserved() {
    let mut q = WriteQueue::new(4);
    q.enqueue(WriteMsg::Bytes(b"a".to_vec())).unwrap();
    q.enqueue(WriteMsg::Resize { rows: 24, cols: 80 }).unwrap();
    q.enqueue(WriteMsg::Bytes(b"b".to_vec())).unwrap();
    assert_eq!(q.dequeue(), Some(WriteMsg::Bytes(b"a".to_vec())));
    assert_eq!(q.dequeue(), Some(WriteMsg::Resize { rows: 24, cols: 80 }));
    assert_eq!(q.dequeue(), Some(WriteMsg::Bytes(b"b".to_vec())));
    assert_eq!(q.dequeue(), None);
}

#[test]
fn full_returns_backpressure_and_does_not_drop_message() {
    let mut q = WriteQueue::new(2);
    q.enqueue(WriteMsg::Bytes(b"1".to_vec())).unwrap();
    q.enqueue(WriteMsg::Bytes(b"2".to_vec())).unwrap();
    let rejected = WriteMsg::Bytes(b"3".to_vec());
    let err = q.enqueue(rejected.clone()).unwrap_err();
    assert_eq!(
        err.0, rejected,
        "rejected message must be returned for retry"
    );
    assert_eq!(err.1, WriteQueueError::Full { capacity: 2 });
    assert_eq!(q.len(), 2, "full queue must not have grown past capacity");

    // Draining one frees a slot so the retry succeeds.
    assert!(q.dequeue().is_some());
    assert!(q.enqueue(rejected).is_ok());
}
