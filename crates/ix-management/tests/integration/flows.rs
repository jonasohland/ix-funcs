use std::{
    fs::{self, File},
    io::Write,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

use ix_control::v1::{
    Connection, Instance, function_message::Message, input_status::State, table_status::State::Applied,
};
use ix_testing::{Domain, Invert, read, write};
use tokio::time::timeout;

use crate::{
    common::{INPUT, OTHER, OUTPUT, expect_applied, expect_input, instance, params, start},
    functions::Offsets,
    tables::{accept_watch, expect_tables, update},
};

/// Blocks the opening of a flow with a pipe in the place of its definition.
struct BlockedFlow {
    definition: PathBuf,
    saved: PathBuf,
}

impl BlockedFlow {
    fn new(domain: &Domain, id: &str) -> Self {
        let directory = domain.path().join(format!("{id}.mxl-flow"));
        let (definition, saved) = (directory.join("flow_def.json"), directory.join("saved.json"));
        fs::rename(&definition, &saved).unwrap();
        assert!(Command::new("mkfifo").arg(&definition).status().unwrap().success());
        Self { definition, saved }
    }

    /// Waits until the function reads the definition. Dropping the result lets it continue.
    async fn reached(&self) -> File {
        let path = self.definition.clone();
        let open = tokio::task::spawn_blocking(move || File::options().write(true).open(path));
        timeout(Duration::from_secs(5), open).await.expect("the function opens the flow").unwrap().unwrap()
    }

    fn release(self, mut pipe: File) {
        let definition = fs::read(&self.saved).unwrap();
        // The next reader gets the file.
        fs::rename(&self.saved, &self.definition).unwrap();
        pipe.write_all(&definition).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn releases_the_flow_of_a_removed_connection() {
    // Only used here, because the other tests run in the same process.
    const FLOW: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1b04";
    let is_mapped = || fs::read_to_string("/proc/self/maps").unwrap().contains(FLOW);
    let domain = Domain::new();
    let input = domain.create_flow(FLOW);
    let (_control_plane, function, mut session) = start::<Invert>(&domain).await;
    let mut desired = instance();
    desired.connections[0].flow_id = FLOW.into();
    expect_applied(&mut session, 1, desired.clone()).await;
    expect_input(&mut session, FLOW, State::Connected).await;

    desired.connections.clear();
    expect_applied(&mut session, 2, desired).await;
    drop(input);
    timeout(Duration::from_secs(5), async {
        while is_mapped() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the function releases the flow");
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn opens_a_flow_when_it_exists() {
    let domain = Domain::new();
    let (_control_plane, function, mut session) = start::<Invert>(&domain).await;
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Opening).await;

    let wrong = domain.create_flow_with_rate(INPUT, 25);
    let status = expect_input(&mut session, INPUT, State::NotAccepted).await;
    assert!(status.error.contains("is not accepted"), "{}", status.error);
    drop(wrong);

    let mut input = domain.create_flow(INPUT);
    expect_input(&mut session, INPUT, State::Connected).await;
    write(&mut input, 1000, 1);
    let mut output = domain.open_flow(OUTPUT);
    assert_eq!(read(&mut output, 1000), Some(!1));

    drop(input);
    expect_input(&mut session, INPUT, State::Opening).await;
    let mut input = domain.create_flow(INPUT);
    expect_input(&mut session, INPUT, State::Connected).await;
    write(&mut input, 1005, 2);
    assert_eq!(read(&mut output, 1005), Some(!2));
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn opens_a_flow_during_frequent_table_updates() {
    let domain = Domain::new();
    let (control_plane, function, mut session) = start::<Offsets>(&domain).await;
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Opening).await;

    let watch = accept_watch(&control_plane, 1).await;
    let updates = tokio::spawn(async move {
        for version in 1.. {
            if watch.send(update(version, version == 1, &[(0, version as u32 % 256)])).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _input = domain.create_flow(INPUT);

    let start = Instant::now();
    let mut reports = 0;
    loop {
        match timeout(Duration::from_secs(2), session.receive()).await.unwrap().unwrap() {
            Message::Input(status) if status.state() == State::Connected => break,
            Message::Tables(_) => reports += 1,
            _ => {}
        }
        assert!(start.elapsed() < Duration::from_secs(2), "the flow was not opened");
    }
    // 100 ms between two reports, for the time before and after the flow was created.
    assert!(reports <= 25, "{reports}");
    function.stop().await;
    timeout(Duration::from_secs(5), updates).await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn opening_a_flow_does_not_delay_anything_else() {
    const LIMIT: Duration = Duration::from_secs(1);
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let mut other = domain.create_flow(OTHER);
    let blocked = BlockedFlow::new(&domain, OTHER);
    let (control_plane, function, mut session) = start::<Offsets>(&domain).await;
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Connected).await;
    let watch = accept_watch(&control_plane, 1).await;
    watch.send(update(1, true, &[])).await.unwrap();
    expect_tables(&mut session, 1, Applied).await;

    let to_other = |time| Instance {
        connections: vec![Connection { input: "input".into(), flow_id: OTHER.into() }],
        schedule: vec![params(time, 0)],
        ..instance()
    };
    timeout(LIMIT, expect_applied(&mut session, 2, to_other(0))).await.unwrap();
    let pipe = blocked.reached().await;

    // The flow is being opened now.
    timeout(LIMIT, expect_applied(&mut session, 3, to_other(1))).await.unwrap();
    watch.send(update(2, false, &[(0, 5)])).await.unwrap();
    timeout(LIMIT, expect_tables(&mut session, 2, Applied)).await.unwrap();
    write(&mut input, 1000, 1);
    let mut output = domain.open_flow(OUTPUT);
    assert_eq!(read(&mut output, 1000), Some(6));

    // The input goes back to its first flow before the other one is open.
    timeout(LIMIT, expect_applied(&mut session, 4, instance())).await.unwrap();
    blocked.release(pipe);
    expect_input(&mut session, INPUT, State::Connected).await;
    write(&mut other, 1001, 50);
    write(&mut input, 1001, 2);
    assert_eq!(read(&mut output, 1001), Some(7));

    // Now it can be opened.
    expect_applied(&mut session, 5, to_other(0)).await;
    expect_input(&mut session, OTHER, State::Connected).await;
    write(&mut other, 1002, 50);
    assert_eq!(read(&mut output, 1002), Some(55));
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_flow_does_not_keep_an_old_instance_or_the_process() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let _other = domain.create_flow(OTHER);
    let blocked = BlockedFlow::new(&domain, OTHER);
    let (_control_plane, function, mut session) = start::<Invert>(&domain).await;
    let mut desired = instance();
    desired.connections[0].flow_id = OTHER.into();
    expect_applied(&mut session, 1, desired.clone()).await;
    let pipe = blocked.reached().await;

    // The result for the old instance is not used for the new one.
    expect_applied(&mut session, 2, Instance { name: "new".into(), ..instance() }).await;
    blocked.release(pipe);
    expect_input(&mut session, INPUT, State::Connected).await;
    write(&mut input, 1000, 1);
    assert_eq!(read(&mut domain.open_flow(OUTPUT), 1000), Some(!1));

    let blocked = BlockedFlow::new(&domain, OTHER);
    expect_applied(&mut session, 3, desired).await;
    let pipe = blocked.reached().await;
    function.stop().await;
    blocked.release(pipe);
}
