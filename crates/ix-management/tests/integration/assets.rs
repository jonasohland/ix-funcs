use std::time::{Duration, Instant};

use ix_control::v1::{
    Asset, AssetStatus, DesiredState, Instance,
    asset_status::{
        self,
        State::{Active, Failed, Loading, Rejected},
    },
    function_message::Message,
    input_status::State,
    result::Outcome,
};
use ix_core::source::Source;
use ix_function_testing::{asset, to_any};
use ix_testing::{Domain, proto, read, write};
use mock_control_plane::{ControlPlane, Fetch, Session};
use tokio::time::timeout;
use tonic::Status;

use crate::{
    common::{INPUT, OUTPUT, accept, apply, expect_applied, expect_input, instance, receive, start, text},
    functions::WithAssets,
};

/// An asset with one row.
fn pattern(data: &[u8]) -> Asset {
    let info = proto::Pattern { width: Some(data.len() as u32), height: Some(1) };
    Asset { info: Some(to_any(&info)), ..asset("pattern", data) }
}

fn with_assets(assets: &[&Asset]) -> Instance {
    Instance { assets: assets.iter().copied().cloned().collect(), ..instance() }
}

/// Sends a state and checks that it is applied. Returns the assets that the function reports before the result.
async fn apply_assets(session: &mut Session, revision: u64, instance: Instance) -> Vec<(Vec<u8>, asset_status::State)> {
    session.send(DesiredState { revision, instance: Some(instance) }).await.unwrap();
    let mut assets = Vec::new();
    loop {
        match receive(session).await {
            Message::Asset(status) => assets.push((status.sha256.clone(), status.state())),
            Message::Result(result) => {
                assert_eq!((result.revision, result.outcome()), (revision, Outcome::Applied), "{result:?}");
                return assets;
            }
            _ => {}
        }
    }
}

/// Waits for the next call and checks which asset it gets.
async fn accept_fetch(control_plane: &ControlPlane, asset: &Asset) -> Fetch {
    let fetch = timeout(Duration::from_secs(5), control_plane.accept_fetch()).await.expect("the function calls");
    assert_eq!((&*fetch.request.identity, &fetch.request.sha256), ("test-0", &asset.sha256));
    fetch
}

/// Waits for the next status of an asset.
async fn expect_asset(session: &mut Session, asset: &Asset, state: asset_status::State) -> AssetStatus {
    loop {
        if let Message::Asset(status) = receive(session).await {
            assert_eq!(
                (&status.slot, &status.sha256, status.state()),
                (&asset.slot, &asset.sha256, state),
                "{status:?}"
            );
            return status;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn loads_assets() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let (control_plane, function, mut session) = start::<WithAssets>(&domain).await;

    // Several chunks.
    let data: Vec<u8> = (0..3 << 20).map(|index| (index % 251) as u8 + 5).collect();
    let info = proto::Pattern { width: Some(2048), height: Some(1536) };
    let large = Asset { info: Some(to_any(&info)), ..asset("pattern", &data) };
    let assets = apply_assets(&mut session, 1, with_assets(&[&large])).await;
    assert_eq!(assets, [(large.sha256.clone(), Loading)]);
    expect_input(&mut session, INPUT, State::Connected).await;
    write(&mut input, 1000, 1);
    let mut output = domain.open_flow(OUTPUT);
    // There is no output without the required asset.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(output.newest().unwrap(), None);
    accept_fetch(&control_plane, &large).await.send_all(&data).await.unwrap();
    assert!(expect_asset(&mut session, &large, Active).await.required);
    assert_eq!(read(&mut output, 1000), Some(6));

    // Another state does not load the asset again, and the loop runs during a transfer.
    let assets = apply_assets(&mut session, 2, with_assets(&[&text("abc"), &large])).await;
    assert_eq!(assets, [(text("abc").sha256.clone(), Loading)]);
    let fetch = accept_fetch(&control_plane, &text("abc")).await;
    write(&mut input, 1001, 1);
    assert_eq!(read(&mut output, 1001), Some(6));
    fetch.send_all(b"abc").await.unwrap();
    assert!(!expect_asset(&mut session, &text("abc"), Active).await.required);
    write(&mut input, 1002, 1);
    assert_eq!(read(&mut output, 1002), Some(9));

    // The same data with another description is another asset.
    let info = proto::Pattern { width: Some(1536), height: Some(2048) };
    let turned = Asset { info: Some(to_any(&info)), ..large.clone() };
    let assets = apply_assets(&mut session, 3, with_assets(&[&turned])).await;
    assert_eq!(assets, [(turned.sha256.clone(), Loading)]);
    accept_fetch(&control_plane, &turned).await.send_all(&data).await.unwrap();
    expect_asset(&mut session, &turned, Active).await;
    // The slot of the text is empty now.
    write(&mut input, 1003, 1);
    assert_eq!(read(&mut output, 1003), Some(6));

    // A new connection gets the states, and the assets stay loaded.
    drop(session);
    let mut session = accept(&control_plane).await;
    expect_asset(&mut session, &turned, Active).await;
    expect_applied(&mut session, 4, with_assets(&[&turned])).await;

    // A new instance loads them again.
    let renamed = Instance { name: "renamed".into(), ..with_assets(&[&turned]) };
    drop(output);
    let assets = apply_assets(&mut session, 5, renamed).await;
    assert_eq!(assets, [(turned.sha256.clone(), Loading)]);
    accept_fetch(&control_plane, &turned).await.send_all(&data).await.unwrap();
    expect_asset(&mut session, &turned, Active).await;
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tries_again_after_a_failed_transfer() {
    let domain = Domain::new();
    let _input = domain.create_flow(INPUT);
    let (control_plane, function, mut session) = start::<WithAssets>(&domain).await;
    let first = text("abc");
    let assets = apply_assets(&mut session, 1, with_assets(&[&first])).await;
    assert_eq!(assets, [(first.sha256.clone(), Loading)]);

    accept_fetch(&control_plane, &first).await.fail(Status::not_found("test")).await.unwrap();
    let status = expect_asset(&mut session, &first, Failed).await;
    assert!(status.error.contains("test"), "{}", status.error);
    for (data, error) in [
        (&b"ab"[..], "the data has 2 bytes instead of 3"),
        (b"abcd", "the data has more than 3 bytes"),
        (b"xyz", "the data has another SHA-256"),
    ] {
        accept_fetch(&control_plane, &first).await.send_all(data).await.unwrap();
        assert_eq!(expect_asset(&mut session, &first, Failed).await.error, error);
    }

    // Another asset is loaded while the first one waits for its next attempt.
    let wrong = pattern(&[1]);
    let both = with_assets(&[&first, &wrong]);
    let assets = apply_assets(&mut session, 2, both).await;
    assert_eq!(assets, [(wrong.sha256.clone(), Loading)]);
    accept_fetch(&control_plane, &wrong).await.send_all(&[1]).await.unwrap();
    expect_asset(&mut session, &wrong, Active).await;
    let start = Instant::now();
    accept_fetch(&control_plane, &first).await.send_all(b"abc").await.unwrap();
    assert!(start.elapsed() > Duration::from_millis(500), "the delay increases");
    expect_asset(&mut session, &first, Active).await;

    // Data that the function cannot use is not loaded again, and the slot keeps its asset.
    let invalid = asset("text", &[0xff]);
    let assets = apply_assets(&mut session, 3, with_assets(&[&invalid, &wrong])).await;
    assert_eq!(assets, [(invalid.sha256.clone(), Loading)]);
    accept_fetch(&control_plane, &invalid).await.send_all(&[0xff]).await.unwrap();
    let status = expect_asset(&mut session, &invalid, Rejected).await;
    assert!(status.error.starts_with("text: "), "{}", status.error);
    assert!(timeout(Duration::from_millis(300), control_plane.accept_fetch()).await.is_err());
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn completes_a_transfer_if_the_asset_is_replaced() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let (control_plane, function, mut session) = start::<WithAssets>(&domain).await;
    let [one, two, three] = [pattern(&[1, 0]), pattern(&[2, 0]), pattern(&[3, 0])];
    let assets = apply_assets(&mut session, 1, with_assets(&[&one])).await;
    assert_eq!(assets, [(one.sha256.clone(), Loading)]);
    let fetch = accept_fetch(&control_plane, &one).await;
    fetch.send(&[1]).await.unwrap();
    let assets = apply_assets(&mut session, 2, with_assets(&[&two])).await;
    assert_eq!(assets, [(two.sha256.clone(), Loading)]);
    expect_applied(&mut session, 3, with_assets(&[&three])).await;
    write(&mut input, 1000, 0);
    fetch.send_all(&[0]).await.unwrap();
    // The first asset is used until the newest one is loaded, and the second one is not loaded.
    let mut output = domain.open_flow(OUTPUT);
    let fetch = accept_fetch(&control_plane, &three).await;
    assert_eq!(read(&mut output, 1000), Some(1));

    // The input can be connected later than this, so there is only one status for this asset.
    fetch.send_all(&[3, 0]).await.unwrap();
    expect_asset(&mut session, &three, Active).await;
    write(&mut input, 1001, 0);
    assert_eq!(read(&mut output, 1001), Some(3));

    // The slot has the asset of the new state already, so the transfer is cancelled.
    let assets = apply_assets(&mut session, 4, with_assets(&[&one])).await;
    assert_eq!(assets, [(one.sha256.clone(), Loading)]);
    let fetch = accept_fetch(&control_plane, &one).await;
    let assets = apply_assets(&mut session, 5, with_assets(&[&three])).await;
    assert_eq!(assets, [(three.sha256.clone(), Active)]);
    timeout(Duration::from_secs(5), fetch.closed()).await.unwrap();

    // A transfer is also cancelled if the slot is not in the state anymore, or the instance ends.
    for (revision, next) in [(6, Some(with_assets(&[]))), (8, None)] {
        let assets = apply_assets(&mut session, revision, with_assets(&[&two])).await;
        assert_eq!(assets, [(two.sha256.clone(), Loading)]);
        let fetch = accept_fetch(&control_plane, &two).await;
        expect_applied(&mut session, revision + 1, next).await;
        timeout(Duration::from_secs(5), fetch.closed()).await.unwrap();
    }

    // The process does not wait for a transfer.
    expect_applied(&mut session, 10, with_assets(&[&two])).await;
    let _fetch = accept_fetch(&control_plane, &two).await;
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_transfer_does_not_delay_others() {
    let domain = Domain::new();
    let _input = domain.create_flow(INPUT);
    let (control_plane, function, mut session) = start::<WithAssets>(&domain).await;
    let (stopped, other) = (text("abc"), pattern(&[1]));
    apply_assets(&mut session, 1, with_assets(&[&stopped])).await;
    let fetch = accept_fetch(&control_plane, &stopped).await;
    let start = Instant::now();
    apply_assets(&mut session, 2, with_assets(&[&stopped, &other])).await;
    accept_fetch(&control_plane, &other).await.send_all(&[1]).await.unwrap();
    expect_asset(&mut session, &other, Active).await;
    assert!(start.elapsed() < Duration::from_secs(5));

    fetch.send_all(b"abc").await.unwrap();
    expect_asset(&mut session, &stopped, Active).await;
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn checks_assets_before_the_transfer() {
    let domain = Domain::new();
    let (_control_plane, function, mut session) = start::<WithAssets>(&domain).await;
    let cases = [
        (Asset { slot: "x".into(), ..text("a") }, "assets[0].slot: the function has no asset slot x"),
        (text(&"a".repeat(101)), "assets[0].size: 101 is above the maximum 100 of the slot"),
        (asset("pattern", &[1]), "assets[0].info: is missing"),
        (Asset { size: 3, ..pattern(&[1]) }, "assets[0].size: 3 bytes do not match the description, which needs 1"),
        (pattern(&[0; 2049]), "assets[0].info.width: 2049 is above the maximum 2048"),
    ];
    // The slots are only known when there is an instance.
    let result = apply(&mut session, 1, with_assets(&[&cases[0].0])).await;
    assert_eq!((result.outcome(), &*result.instance, &*result.error), (Outcome::Failed, "", cases[0].1));
    expect_applied(&mut session, 2, instance()).await;
    for (revision, (asset, error)) in (3..).zip(cases) {
        let result = apply(&mut session, revision, with_assets(&[&asset])).await;
        assert_eq!((result.outcome(), &*result.instance, &*result.error), (Outcome::Rejected, "invert", error));
    }
    function.stop().await;
}
