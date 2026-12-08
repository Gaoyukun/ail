use ail_desk::{ChangeKind, DeltaKind, PUSH_BACKLOG, Push, PushPort, Received};
use serde_json::json;

#[tokio::test]
async fn m1_1_push_port_fans_out_changes_and_deltas() {
    let port = PushPort::new(PUSH_BACKLOG);
    port.changed(ChangeKind::Clients, None);
    let mut first = port.subscribe();
    let mut second = port.subscribe();
    port.changed(ChangeKind::Session, Some("s1".to_string()));
    port.delta(
        "s1".to_string(),
        "t1".to_string(),
        DeltaKind::Text,
        "he".to_string(),
    );
    for subscription in [&mut first, &mut second] {
        assert_eq!(
            subscription.next().await,
            Some(Received::Push(Push::Changed {
                kind: ChangeKind::Session,
                id: Some("s1".to_string()),
            }))
        );
        assert_eq!(
            subscription.next().await,
            Some(Received::Push(Push::Delta {
                session_id: "s1".to_string(),
                turn_id: "t1".to_string(),
                kind: DeltaKind::Text,
                text: "he".to_string(),
            }))
        );
    }
    assert_eq!(json!(ChangeKind::DeskState), json!("desk_state"));
}

#[tokio::test]
async fn m1_1_push_port_tells_a_slow_subscriber_what_it_missed() {
    let port = PushPort::new(2);
    let mut slow = port.subscribe();
    for n in 0..5 {
        port.changed(ChangeKind::Clients, Some(n.to_string()));
    }
    assert_eq!(slow.next().await, Some(Received::Missed(3)));
    assert_eq!(
        slow.next().await,
        Some(Received::Push(Push::Changed {
            kind: ChangeKind::Clients,
            id: Some("3".to_string()),
        }))
    );
}

#[tokio::test]
async fn m1_1_push_port_subscription_ends_with_the_port() {
    let port = PushPort::new(4);
    let mut subscription = port.subscribe();
    drop(port);
    assert_eq!(subscription.next().await, None);
}
