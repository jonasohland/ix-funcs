//! Runs the function with a control plane and compares its output with a calculated picture.

use std::time::Duration;

use ix_control::v1::{
    Asset, AssetStatus, Bundle, Connection, DesiredState, File, Instance, OutputFlow, Result as Applied, Row,
    ScheduledParams, TableStatus, TableUpdate, asset_status, function_message::Message, input_status, result::Outcome,
    table_status,
};
use ix_core::{
    Availability,
    source::{FlowSource, Source as _},
};
use ix_management::{Settings, serve};
use ix_proto::v1::Color;
use ix_testing::{
    Domain,
    font::{Rect, font},
    format, wait_for, write,
};
use mock_control_plane::{ControlPlane, Fetch, Session, Watch};
use prost::{Message as _, Name};
use prost_types::Any;
use sha2::{Digest, Sha256};
use tokio::time::timeout;

use crate::{
    VideoText,
    proto::{Align, Config, Cue, CueSheet, CueStyle, Field, Params, Source},
};

const INPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1b01";
const OUTPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1b03";
/// The size of the test flows.
const WIDTH: usize = 96;
const HEIGHT: usize = 48;
/// All bytes of the input. Each word has the samples 0x101, 0x40 and 0x10.
const BACKGROUND: u8 = 0x01;
const FIRST: u64 = 1000;
const PERIOD: u64 = 20_000_000;

const WHITE: [u32; 3] = [940, 512, 512];
const RED: [u32; 3] = [250, 409, 960];

/// The glyphs of the test font in units of one pixel at the size 16.
const A: Rect = Rect { advance: 8, left: 1, bottom: 0, width: 6, height: 10 };
const B: Rect = Rect { advance: 5, left: 0, bottom: -3, width: 5, height: 6 };
const DIGIT: Rect = Rect { advance: 3, left: 0, bottom: 0, width: 2, height: 4 };

fn bundle(fonts: &[Vec<u8>]) -> Vec<u8> {
    let file = |(index, data): (usize, &Vec<u8>)| File { path: format!("{index}.ttf"), data: data.clone() };
    Bundle { files: fonts.iter().enumerate().map(file).collect() }.encode_to_vec()
}

fn test_font() -> Vec<u8> {
    let mut glyphs: Vec<(char, Rect)> = ('0'..='9').zip(1..).map(|(c, height)| (c, Rect { height, ..DIGIT })).collect();
    glyphs.extend([(':', DIGIT), ('a', A), ('b', B)]);
    bundle(&[font(&glyphs)])
}

/// The code values of a frame. Cb and Cr have half the width.
#[derive(Clone, PartialEq)]
struct Picture([Vec<u32>; 3]);

impl Picture {
    fn from_words(words: &[u32]) -> Self {
        let samples: Vec<u32> = words.iter().flat_map(|word| [0, 10, 20].map(|shift| word >> shift & 0x3ff)).collect();
        // The samples are Cb, Y, Cr, Y, and so on.
        let select = |offset: usize, step| samples.iter().skip(offset).step_by(step).copied().collect();
        Self([select(1, 2), select(0, 4), select(2, 4)])
    }

    fn background() -> Self {
        Self::from_words(&vec![u32::from_ne_bytes([BACKGROUND; 4]); WIDTH / 48 * 32 * HEIGHT])
    }

    /// Draws rectangles, which are the left edge, the upper edge, the width and the height.
    fn with(mut self, rects: &[(i32, i32, i32, i32)], color: [u32; 3], opacity: f64) -> Self {
        let covered = |x: i32, y: i32| {
            let inside = |&(left, top, width, height): &(i32, i32, i32, i32)| {
                (left..left + width).contains(&x) && (top..top + height).contains(&y)
            };
            f64::from(u8::from((0..WIDTH as i32).contains(&x) && rects.iter().any(inside)))
        };
        let blend = |old: &mut u32, new: u32, amount: f64| {
            *old = (f64::from(*old) * (1.0 - amount) + f64::from(new) * amount).round() as u32;
        };
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let at = |offset| covered(x as i32 + offset, y as i32) * opacity;
                blend(&mut self.0[0][y * WIDTH + x], color[0], at(0));
                if x % 2 == 0 {
                    let amount = at(-1) / 4.0 + at(0) / 2.0 + at(1) / 4.0;
                    blend(&mut self.0[1][(y * WIDTH + x) / 2], color[1], amount);
                    blend(&mut self.0[2][(y * WIDTH + x) / 2], color[2], amount);
                }
            }
        }
        self
    }
}

fn expect_picture(output: &mut FlowSource, index: u64, expected: &Picture) {
    assert_eq!(wait_for(output, index), Availability::Ready);
    let grain = output.grain(index).unwrap().unwrap();
    let words = unsafe { std::slice::from_raw_parts(grain.data.cast::<u32>(), grain.size / size_of::<u32>()) };
    let actual = Picture::from_words(words);
    for (name, actual, expected, width) in [
        ("Y", &actual.0[0], &expected.0[0], WIDTH),
        ("Cb", &actual.0[1], &expected.0[1], WIDTH / 2),
        ("Cr", &actual.0[2], &expected.0[2], WIDTH / 2),
    ] {
        let wrong = actual.iter().zip(expected).position(|(actual, expected)| actual != expected);
        if let Some(position) = wrong {
            let (x, y, a, e) = (position % width, position / width, actual[position], expected[position]);
            panic!("grain {index}: {name} at {x}, {y} is {a} instead of {e}");
        }
    }
}

fn any<M: Name>(message: &M) -> Any {
    Any::from_msg(message).unwrap()
}

fn params(time: u64, params: &Params) -> ScheduledParams {
    ScheduledParams { time, params: Some(any(params)) }
}

fn asset(slot: &str, data: &[u8]) -> Asset {
    Asset { slot: slot.into(), sha256: Sha256::digest(data).to_vec(), size: data.len() as u64, info: None }
}

fn instance(schedule: Vec<ScheduledParams>, assets: Vec<Asset>) -> Instance {
    let config = Config { format: Some(format()), field_count: Some(4), font_sizes: vec![16, 32] };
    Instance {
        name: "text".into(),
        outputs: vec![OutputFlow { output: "output".into(), flow_id: OUTPUT.into() }],
        config: Some(any(&config)),
        connections: vec![Connection { input: "input".into(), flow_id: INPUT.into() }],
        schedule,
        assets,
    }
}

struct Test {
    control_plane: ControlPlane,
    session: Session,
    /// Requests for assets that were not answered yet.
    fetches: Vec<Fetch>,
    function: tokio::task::JoinHandle<Result<(), ix_management::Error>>,
}

impl Drop for Test {
    fn drop(&mut self) {
        self.function.abort();
    }
}

async fn within<T>(future: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(10), future).await.expect("the function answers in time")
}

impl Test {
    async fn start(domain: &Domain) -> Self {
        let control_plane = ControlPlane::start("127.0.0.1:0".parse().unwrap()).await.unwrap();
        let settings = Settings {
            control_plane: format!("http://{}", control_plane.address()),
            identity: "text-0".into(),
            domain: domain.path().into(),
            gpu: None,
        };
        let function = tokio::spawn(serve::<VideoText>(settings, std::future::pending()));
        let session = within(control_plane.accept()).await;
        Self { control_plane, session, fetches: Vec::new(), function }
    }

    /// Returns the first message for which `select` returns a value.
    async fn receive<T>(&mut self, select: impl Fn(Message) -> Option<T>) -> T {
        within(async {
            loop {
                if let Some(value) = select(self.session.receive().await.expect("the function is connected")) {
                    return value;
                }
            }
        })
        .await
    }

    async fn apply(&mut self, revision: u64, instance: Instance) -> Applied {
        self.session.send(DesiredState { revision, instance: Some(instance) }).await.unwrap();
        self.receive(|message| match message {
            Message::Result(result) if result.revision == revision => Some(result),
            _ => None,
        })
        .await
    }

    async fn expect_applied(&mut self, revision: u64, instance: Instance) {
        let result = self.apply(revision, instance).await;
        assert_eq!(result.outcome(), Outcome::Applied, "{result:?}");
    }

    async fn connected(&mut self) {
        self.receive(|message| match message {
            Message::Input(status) => (status.state() == input_status::State::Connected).then_some(()),
            _ => None,
        })
        .await;
    }

    /// Waits until the function requests the data. It can request several assets in any order.
    async fn accept_fetch(&mut self, sha256: &[u8]) -> Fetch {
        loop {
            if let Some(index) = self.fetches.iter().position(|fetch| fetch.request.sha256 == sha256) {
                return self.fetches.remove(index);
            }
            self.fetches.push(within(self.control_plane.accept_fetch()).await);
        }
    }

    /// Sends the data when the function requests it, and returns the last state of the asset.
    async fn load(&mut self, slot: &str, data: &[u8]) -> AssetStatus {
        let sha256 = Sha256::digest(data).to_vec();
        self.accept_fetch(&sha256).await.send_all(data).await.unwrap();
        self.receive(|message| match message {
            Message::Asset(status)
                if status.slot == slot && status.sha256 == sha256 && status.state() != asset_status::State::Loading =>
            {
                Some(status)
            }
            _ => None,
        })
        .await
    }

    async fn expect_loaded(&mut self, slot: &str, data: &[u8]) {
        let status = self.load(slot, data).await;
        assert_eq!(status.state(), asset_status::State::Active, "{status:?}");
    }

    async fn update(&mut self, watch: &Watch, version: u64, fields: &[(u32, Field)]) -> TableStatus {
        let row =
            |(index, field): &(u32, Field)| Row { table: "fields".into(), index: *index, value: field.encode_to_vec() };
        let rows = fields.iter().map(row).collect();
        watch.send(TableUpdate { version, time: 0, snapshot: version == 1, more: false, rows }).await.unwrap();
        self.receive(|message| match message {
            Message::Tables(status) if status.version == version => Some(status),
            _ => None,
        })
        .await
    }

    async fn expect_update(&mut self, watch: &Watch, version: u64, fields: &[(u32, Field)]) {
        let status = self.update(watch, version, fields).await;
        assert_eq!(status.state(), table_status::State::Applied, "{status:?}");
    }
}

fn field(text: &str, x: i32, y: i32) -> Field {
    Field { text: Some(text.into()), x: Some(x), y: Some(y), ..Field::default() }
}

fn red(opacity: f32) -> Option<Color> {
    Some(Color { red: Some(1.0), green: Some(0.0), blue: Some(0.0), opacity: Some(opacity) })
}

#[test]
fn rejects_wrong_fonts() {
    let error = |data: &[u8]| crate::load_fonts(data, &[16]).err().unwrap().path;
    assert_eq!(error(&[0xff]), "data");
    assert_eq!(error(&bundle(&[])), "files");
    assert_eq!(error(&bundle(&[font(&[('a', A)]), b"text".to_vec()])), "files[1].data");
}

#[tokio::test(flavor = "multi_thread")]
async fn draws_fields() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let mut test = Test::start(&domain).await;
    let font = test_font();
    test.expect_applied(1, instance(vec![params(0, &Params::default())], vec![asset("font", &font)])).await;
    test.connected().await;
    let watch = within(test.control_plane.accept_watch()).await;
    write(&mut input, FIRST, BACKGROUND);
    let mut output = domain.open_flow(OUTPUT);

    // There is no output before the snapshot and the font.
    test.expect_update(&watch, 1, &[(0, field("ab?a", 10, 20))]).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(output.newest().unwrap(), None);
    test.expect_loaded("font", &font).await;
    let first = [(11, 10, 6, 10), (18, 17, 5, 6), (24, 10, 6, 10)];
    expect_picture(&mut output, FIRST, &Picture::background().with(&first, WHITE, 1.0));

    // One update changes several fields. The pixels outside of the picture are cut off.
    let right = Field { align: Some(Align::Right.into()), color: red(1.0), ..field("a\nab", 90, 20) };
    let center = Field { align: Some(Align::Center.into()), size_index: Some(1), color: red(0.5), ..field("a", 0, 46) };
    test.expect_update(&watch, 2, &[(0, Field::default()), (1, right.clone()), (2, center), (3, field("aa", 81, 5))])
        .await;
    write(&mut input, FIRST + 1, BACKGROUND);
    let expected = Picture::background()
        .with(&[(83, 10, 6, 10), (78, 26, 6, 10), (85, 33, 5, 6)], RED, 1.0)
        .with(&[(-6, 26, 12, 20)], RED, 0.5)
        .with(&[(82, -5, 6, 10), (90, -5, 6, 10)], WHITE, 1.0);
    expect_picture(&mut output, FIRST + 1, &expected);

    // The config has two sizes. No row of the update is used.
    let status = test.update(&watch, 3, &[(1, field("a", 0, 0)), (2, Field { size_index: Some(2), ..right })]).await;
    assert_eq!(status.state(), table_status::State::Rejected);
    assert_eq!(status.error, "fields[2].size_index: the config has 2 font sizes");
    write(&mut input, FIRST + 2, BACKGROUND);
    expect_picture(&mut output, FIRST + 2, &expected);

    // Another font replaces the first one.
    let other = bundle(&[ix_testing::font::font(&[('a', B)])]);
    test.expect_applied(2, instance(vec![params(0, &Params::default())], vec![asset("font", &other)])).await;
    test.expect_loaded("font", &other).await;
    let rows = [(0, field("ab", 10, 20)), (1, Field::default()), (2, Field::default()), (3, Field::default())];
    test.expect_update(&watch, 4, &rows).await;
    write(&mut input, FIRST + 3, BACKGROUND);
    expect_picture(&mut output, FIRST + 3, &Picture::background().with(&[(10, 17, 5, 6)], WHITE, 1.0));
}

#[tokio::test(flavor = "multi_thread")]
async fn shows_cues_and_the_clock_at_their_times() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let mut test = Test::start(&domain).await;
    let font = test_font();
    let cue = |start, end, text: &str| Cue { start_ms: Some(start), end_ms: Some(end), text: Some(text.into()) };
    let cues = CueSheet { cues: vec![cue(20, 60, "a\r\nb"), cue(60, 80, "bb")] }.encode_to_vec();
    let style = CueStyle { start: Some(FIRST * PERIOD), bottom: Some(8), ..CueStyle::default() };
    // The first grain has the time 20 s, so the clock shows 01:00:20.
    let shown = Params { cues: Some(style), clock_offset_s: Some(3600), ..Params::default() };
    let hidden = Params { visible: Some(false), ..shown };
    let schedule = vec![params(0, &shown), params((FIRST + 5) * PERIOD, &hidden)];
    let assets = vec![asset("font", &font), asset("cues", &cues)];
    test.expect_applied(1, instance(schedule, assets)).await;
    test.connected().await;
    let watch = within(test.control_plane.accept_watch()).await;
    test.expect_update(&watch, 1, &[(3, Field { source: Some(Source::Clock.into()), ..field("a", 0, 12) })]).await;
    test.expect_loaded("font", &font).await;
    test.expect_loaded("cues", &cues).await;

    // The height of a digit is its value plus 1, and that of a colon is 4.
    let clock: Vec<_> =
        [1, 2, 4, 1, 1, 4, 3, 1].into_iter().zip(0..).map(|(height, i)| (3 * i, 12 - height, 2, height)).collect();
    let clock = Picture::background().with(&clock, WHITE, 1.0);
    let first = clock.clone().with(&[(45, 14, 6, 10)], WHITE, 1.0).with(&[(46, 37, 5, 6)], WHITE, 1.0);
    let second = clock.clone().with(&[(43, 37, 10, 6)], WHITE, 1.0);
    let mut output = domain.open_flow(OUTPUT);
    for (index, expected) in
        (FIRST..).zip([&clock, &first, &first, &second, &clock, &Picture::background(), &Picture::background()])
    {
        write(&mut input, index, BACKGROUND);
        expect_picture(&mut output, index, expected);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn accepts_the_largest_cue_sheet() {
    let domain = Domain::new();
    let _input = domain.create_flow(INPUT);
    let mut test = Test::start(&domain).await;
    let cue = |index| Cue { start_ms: Some(index), end_ms: Some(index + 1), text: Some("a".repeat(255)) };
    let cues = CueSheet { cues: (0..1000).map(cue).collect() }.encode_to_vec();
    test.expect_applied(1, instance(vec![params(0, &Params::default())], vec![asset("cues", &cues)])).await;
    test.expect_loaded("cues", &cues).await;

    let wrong = CueSheet { cues: vec![cue(5), cue(5)] }.encode_to_vec();
    test.expect_applied(2, instance(vec![params(0, &Params::default())], vec![asset("cues", &wrong)])).await;
    let status = test.load("cues", &wrong).await;
    assert_eq!(status.state(), asset_status::State::Rejected);
    assert_eq!(status.error, "cues[1].start_ms: is before the end of the previous cue");
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_wrong_sizes() {
    let domain = Domain::new();
    let mut test = Test::start(&domain).await;
    let style = CueStyle { size_index: Some(2), ..CueStyle::default() };
    let wrong = Params { cues: Some(style), ..Params::default() };
    let result = test.apply(1, instance(vec![params(0, &wrong)], vec![])).await;
    assert_eq!(result.outcome(), Outcome::Rejected);
    assert_eq!(result.error, "schedule[0].params.cues.size_index: the config has 2 font sizes");

    let config = Config { format: Some(format()), ..Config::default() };
    let result = test.apply(2, Instance { config: Some(any(&config)), ..instance(vec![], vec![]) }).await;
    assert_eq!((result.outcome(), &*result.error), (Outcome::Rejected, "config.font_sizes: is empty"));
}
