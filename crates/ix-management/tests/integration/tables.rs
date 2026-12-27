use std::time::Duration;

use ix_control::v1::{
    Instance, TableStatus, TableUpdate,
    function_message::Message,
    input_status::State,
    table_status::{
        self,
        State::{Applied, Rejected},
    },
};
use ix_core::{Availability, source::Source};
use ix_function_testing::row;
use ix_testing::{Domain, proto, read, wait_for, write};
use mock_control_plane::{ControlPlane, Session, Watch, steps_from_json};
use tokio::time::{Instant, timeout};

use crate::{
    common::{INPUT, OTHER, OUTPUT, accept, expect_applied, expect_input, instance, params, receive, start},
    functions::Offsets,
};

pub fn update(version: u64, snapshot: bool, rows: &[(u32, u32)]) -> TableUpdate {
    let rows =
        rows.iter().map(|&(index, value)| row("offsets", index, &proto::Offset { value: Some(value) })).collect();
    TableUpdate { version, time: 0, snapshot, more: false, rows }
}

pub async fn accept_watch(control_plane: &ControlPlane, revision: u64) -> Watch {
    let watch = timeout(Duration::from_secs(5), control_plane.accept_watch()).await.expect("the function calls");
    let request = &watch.request;
    assert_eq!((&*request.identity, &*request.instance, request.revision), ("test-0", "invert", revision));
    watch
}

/// Waits for the status of this version. Older versions are ignored.
pub async fn expect_tables(session: &mut Session, version: u64, state: table_status::State) -> TableStatus {
    loop {
        if let Message::Tables(status) = receive(session).await {
            assert!(status.version <= version, "{status:?}");
            if status.version == version {
                assert_eq!(status.state(), state, "{status:?}");
                return status;
            }
        }
    }
}

async fn expect_applied_tables(session: &mut Session) {
    loop {
        if let Message::Tables(status) = receive(session).await {
            assert_eq!(status.state(), Applied, "{status:?}");
            return;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn applies_table_updates() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let (control_plane, function, mut session) = start::<Offsets>(&domain).await;
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Connected).await;

    write(&mut input, 1000, 1);
    let mut output = domain.open_flow(OUTPUT);
    let watch = accept_watch(&control_plane, 1).await;
    // There is no output from default rows.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(output.newest().unwrap(), None);
    watch.send(TableUpdate { more: true, ..update(1, true, &[(0, 10)]) }).await.unwrap();
    watch.send(update(1, true, &[(1, 20)])).await.unwrap();
    expect_tables(&mut session, 1, Applied).await;
    assert_eq!(read(&mut output, 1000), Some(11));
    write(&mut input, 1001, 1);
    assert_eq!(read(&mut output, 1001), Some(11));

    watch.send(update(2, false, &[(0, 30)])).await.unwrap();
    expect_tables(&mut session, 2, Applied).await;
    write(&mut input, 1002, 1);
    assert_eq!(read(&mut output, 1002), Some(31));

    watch.send(update(3, false, &[(0, 40), (3, 256)])).await.unwrap();
    let status = expect_tables(&mut session, 3, Rejected).await;
    assert_eq!(status.error, "offsets[3].value: 256 is above the maximum 255");
    write(&mut input, 1003, 1);
    assert_eq!(read(&mut output, 1003), Some(31));

    watch.send(TableUpdate { time: 1, ..update(4, false, &[(0, 40)]) }).await.unwrap();
    assert_eq!(expect_tables(&mut session, 4, Rejected).await.error, "time: only 0 is implemented");

    // Another schedule does not interrupt the updates.
    expect_applied(&mut session, 2, Instance { schedule: vec![params(0, 1)], ..instance() }).await;
    watch.send(update(5, false, &[(0, 50)])).await.unwrap();
    expect_tables(&mut session, 5, Applied).await;

    // The function calls again, and the snapshot replaces all rows.
    drop(watch);
    let watch = accept_watch(&control_plane, 2).await;
    write(&mut input, 1004, 1);
    assert_eq!(read(&mut output, 1004), Some(51));
    watch.send(update(6, true, &[(1, 1)])).await.unwrap();
    expect_tables(&mut session, 6, Applied).await;
    write(&mut input, 1005, 1);
    assert_eq!(read(&mut output, 1005), Some(1));

    // A new connection has a new call.
    drop(session);
    let mut session = accept(&control_plane).await;
    timeout(Duration::from_secs(5), watch.closed()).await.unwrap();
    let old = accept_watch(&control_plane, 2).await;

    // A new instance does not have the rows of the old one.
    old.send(update(7, true, &[(0, 60)])).await.unwrap();
    expect_tables(&mut session, 7, Applied).await;
    let mut desired = instance();
    desired.outputs[0].flow_id = OTHER.into();
    expect_applied(&mut session, 7, desired).await;
    timeout(Duration::from_secs(5), old.closed()).await.unwrap();
    let watch = accept_watch(&control_plane, 7).await;
    expect_input(&mut session, INPUT, State::Connected).await;
    watch.send(update(8, true, &[])).await.unwrap();
    expect_tables(&mut session, 8, Applied).await;
    write(&mut input, 1006, 1);
    assert_eq!(read(&mut domain.open_flow(OTHER), 1006), Some(1));

    expect_applied(&mut session, 8, None).await;
    timeout(Duration::from_secs(5), watch.closed()).await.unwrap();
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ignores_updates_after_an_invalid_snapshot() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let (control_plane, function, mut session) = start::<Offsets>(&domain).await;
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Connected).await;
    let watch = accept_watch(&control_plane, 1).await;
    watch.send(update(1, true, &[(0, 10)])).await.unwrap();
    expect_tables(&mut session, 1, Applied).await;

    watch.send(update(2, true, &[(1, 256)])).await.unwrap();
    watch.send(update(3, false, &[(0, 30)])).await.unwrap();
    watch.send(update(4, true, &[(1, 256)])).await.unwrap();
    expect_tables(&mut session, 2, Rejected).await;
    // There is no status for the update 3.
    let Message::Tables(status) = receive(&mut session).await else { panic!("the message is not a table status") };
    assert_eq!((status.version, status.state()), (4, Rejected));
    write(&mut input, 1000, 1);
    let mut output = domain.open_flow(OUTPUT);
    assert_eq!(read(&mut output, 1000), Some(11));

    watch.send(update(5, true, &[])).await.unwrap();
    expect_tables(&mut session, 5, Applied).await;
    write(&mut input, 1001, 1);
    assert_eq!(read(&mut output, 1001), Some(1));
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn calls_again_after_wrong_update_messages() {
    let domain = Domain::new();
    let (control_plane, function, mut session) = start::<Offsets>(&domain).await;
    expect_applied(&mut session, 1, instance()).await;

    let part = |version, snapshot| TableUpdate { more: true, ..update(version, snapshot, &[(0, 1)]) };
    for messages in [
        vec![update(1, false, &[(0, 1)])],
        vec![part(2, true), update(3, true, &[])],
        vec![part(4, true), update(4, false, &[])],
        vec![part(5, true)],
    ] {
        let watch = accept_watch(&control_plane, 1).await;
        let ends = messages.len() == 1 && messages[0].more;
        for message in messages {
            watch.send(message).await.unwrap();
        }
        // The last case ends the stream in an update.
        if !ends {
            timeout(Duration::from_secs(5), watch.closed()).await.unwrap();
        }
    }
    let watch = accept_watch(&control_plane, 1).await;
    watch.send(update(6, true, &[])).await.unwrap();
    // No other version was applied.
    loop {
        if let Message::Tables(status) = receive(&mut session).await {
            assert_eq!((status.version, status.state()), (6, Applied));
            break;
        }
    }
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rows_can_be_written_as_json() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let (control_plane, function, mut session) = start::<Offsets>(&domain).await;
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Connected).await;
    let row = |index: u32, value: u32| {
        format!(
            r#"{{"table": "offsets", "index": {index}, "value": {{
                "@type": "type.googleapis.com/ix.testing.v1.Offset", "value": {value}
            }}}}"#
        )
    };
    let json = format!(
        r#"[{{"after": 0, "state": {{}}, "rows": [{}, {}]}}, {{"after": 0.5, "rows": [{}]}}]"#,
        row(0, 10),
        row(1, 20),
        row(0, 30)
    );
    let steps = steps_from_json(&json, 0).unwrap();
    let expect_bytes = |index, expected: [u8; 3]| {
        let mut output = domain.open_flow(OUTPUT);
        assert_eq!(wait_for(&mut output, index), Availability::Ready);
        let grain = output.grain(index).unwrap().unwrap();
        assert_eq!([0, 1, 2].map(|offset| unsafe { grain.data.add(offset).read() }), expected);
    };

    let begin = Instant::now();
    let watch = accept_watch(&control_plane, 1).await;
    let sender = tokio::spawn({
        let steps = steps.clone();
        async move { watch.send_rows(&steps, begin).await }
    });
    expect_applied_tables(&mut session).await;
    write(&mut input, 1000, 1);
    expect_bytes(1000, [11, 21, 1]);
    expect_applied_tables(&mut session).await;
    assert!(begin.elapsed() >= Duration::from_millis(500));
    write(&mut input, 1001, 1);
    expect_bytes(1001, [31, 21, 1]);

    // A new call gets the newest rows in its snapshot.
    drop(session);
    let mut session = accept(&control_plane).await;
    timeout(Duration::from_secs(5), sender).await.unwrap().unwrap().unwrap();
    let watch = accept_watch(&control_plane, 1).await;
    let sender = tokio::spawn(async move { watch.send_rows(&steps, begin).await });
    expect_applied_tables(&mut session).await;
    write(&mut input, 1002, 1);
    expect_bytes(1002, [31, 21, 1]);
    function.stop().await;
    timeout(Duration::from_secs(5), sender).await.unwrap().unwrap().unwrap();
}
