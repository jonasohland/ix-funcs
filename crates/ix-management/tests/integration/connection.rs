use std::time::Duration;

use ix_control::v1::{function_message::Message, input_status::State, result::Outcome};
use ix_management::{Error, serve};
use ix_testing::{Domain, Invert, read, write};
use mock_control_plane::ControlPlane;
use tokio::time::timeout;

use crate::{
    common::{INPUT, OUTPUT, accept, apply, expect_applied, expect_input, instance, receive, settings, start},
    functions::Failing,
};

#[tokio::test(flavor = "multi_thread")]
async fn continues_without_the_control_plane() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let (control_plane, function, mut session) = start::<Invert>(&domain).await;
    let address = control_plane.address();
    let process_id = session.registration.process_id.clone();
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Connected).await;
    write(&mut input, 1000, 1);
    let mut output = domain.open_flow(OUTPUT);
    assert_eq!(read(&mut output, 1000), Some(!1));

    drop(session);
    drop(control_plane);
    tokio::time::sleep(Duration::from_millis(300)).await;
    write(&mut input, 1001, 2);
    assert_eq!(read(&mut output, 1001), Some(!2));

    let control_plane = ControlPlane::start(address).await.unwrap();
    let mut session = accept(&control_plane).await;
    assert_eq!(session.registration.process_id, process_id);
    // The function reports its inputs without a new state.
    expect_input(&mut session, INPUT, State::Connected).await;
    // The same state does not interrupt the instance, so the output flow stays valid.
    expect_applied(&mut session, 1, instance()).await;
    write(&mut input, 1002, 3);
    assert_eq!(read(&mut output, 1002), Some(!3));
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reports_a_failed_loop_before_it_ends() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let (_control_plane, function, mut session) = start::<Failing>(&domain).await;
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Connected).await;
    expect_applied(&mut session, 2, instance()).await;
    let mut invalid = instance();
    invalid.schedule.clear();
    assert_eq!(apply(&mut session, 3, invalid).await.outcome(), Outcome::Rejected);
    write(&mut input, 1000, 1);

    let Message::Failure(failure) = receive(&mut session).await else { panic!("the message is not a failure") };
    assert!(failure.error.contains("test"), "{}", failure.error);
    assert_eq!(failure.revision, 2);
    assert!(timeout(Duration::from_secs(5), session.receive()).await.unwrap().is_none());
    // The function also ends if the control plane does not end the connection.
    let result = timeout(Duration::from_secs(5), function.task).await.unwrap().unwrap();
    assert!(matches!(result, Err(Error::Loop(_))), "{result:?}");
}

#[tokio::test]
async fn rejects_an_invalid_address() {
    let domain = Domain::new();
    for address in ["control-plane:50051", "https://control-plane:50051", "ftp://control-plane", "http://", "a b"] {
        let settings = settings(&domain, address.into());
        let result = timeout(Duration::from_secs(5), serve::<Invert>(settings, std::future::pending())).await;
        assert!(matches!(result, Ok(Err(Error::Settings(_)))), "{address}: {result:?}");
    }
}
