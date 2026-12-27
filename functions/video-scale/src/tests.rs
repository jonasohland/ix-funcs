//! Runs the function with a control plane. `native/test/video` tests the scaler with other pictures.

use ix_control::v1::{Connection, Instance, OutputFlow, ScheduledParams, input_status, result::Outcome};
use ix_core::{
    Availability, Validity,
    sink::FlowSink,
    source::FlowSource,
    video::{VideoFormat as NativeFormat, to_definition},
};
use ix_function_testing::{FunctionTest, scheduled_params, to_any};
use ix_proto::{
    ToNative,
    v1::{Rational, VideoFormat},
};
use ix_testing::{Domain, format, wait_for};

use crate::{
    VideoScale,
    proto::{Config, Device, Params, Rect, Size},
};

const INPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1d01";
const OTHER: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1d02";
const LARGE: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1d03";
const SMALL: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1d04";
const FIRST: u64 = 1000;
const PERIOD: u64 = 20_000_000;

/// Y, Cb and Cr.
type Color = [u32; 3];
/// The colors of the upper left, upper right, lower left and lower right quarter.
const QUARTERS: [Color; 4] = [[100, 300, 800], [900, 512, 512], [400, 960, 64], [64, 700, 200]];

/// The words of each line of v210, with a multiple of 48 pixels.
fn words_per_line(width: u32) -> usize {
    width.div_ceil(48) as usize * 32
}

/// The position of a sample in its line of v210, which has the samples Cb, Y, Cr, Y, and so on.
fn sample_position(x: usize, component: usize) -> usize {
    match component {
        0 => x * 2 + 1,
        1 => x / 2 * 4,
        _ => x / 2 * 4 + 2,
    }
}

struct Flow {
    sink: FlowSink,
    width: u32,
    height: u32,
}

impl Flow {
    fn create(domain: &Domain, id: &str, format: VideoFormat) -> Self {
        let format: NativeFormat = format.to_native().unwrap();
        let definition = to_definition(&format, id, "test", id);
        let sink = FlowSink::create(domain.mxl.clone(), &definition).unwrap();
        Self { sink, width: format.width, height: format.height }
    }

    fn write_quarters(&mut self, index: u64) {
        let (width, height, stride) = (self.width as usize, self.height as usize, words_per_line(self.width));
        let mut words = vec![0u32; stride * height];
        for y in 0..height {
            for x in 0..width {
                let color = QUARTERS[usize::from(y >= height / 2) * 2 + usize::from(x >= width / 2)];
                let count = if x % 2 == 0 { 3 } else { 1 };
                for (component, value) in color.iter().enumerate().take(count) {
                    let position = sample_position(x, component);
                    words[y * stride + position / 3] |= value << (position % 3 * 10);
                }
            }
        }
        let grain = self.sink.open(index).unwrap().unwrap();
        assert_eq!(grain.size, words.len() * 4);
        unsafe { grain.data.cast::<u32>().copy_from_nonoverlapping(words.as_ptr(), words.len()) };
        self.sink.commit(Validity::Valid).unwrap();
    }
}

struct Picture {
    width: usize,
    height: usize,
    words: Vec<u32>,
}

impl Picture {
    fn read(source: &mut FlowSource, index: u64, size: Size) -> Self {
        assert_eq!(wait_for(source, index), Availability::Ready);
        let grain = source.grain(index).unwrap().unwrap();
        let (width, height) = (size.width.unwrap(), size.height.unwrap());
        assert_eq!(grain.size, words_per_line(width) * height as usize * 4);
        let words = unsafe { std::slice::from_raw_parts(grain.data.cast::<u32>(), grain.size / 4) }.to_vec();
        Self { width: width as usize, height: height as usize, words }
    }

    fn color(&self, x: usize, y: usize) -> Color {
        let line = &self.words[y * words_per_line(self.width as u32)..];
        [0, 1, 2].map(|component| {
            let position = sample_position(x, component);
            line[position / 3] >> (position % 3 * 10) & 0x3ff
        })
    }

    fn expect_color(&self, expected: Color) {
        for y in 0..self.height {
            for x in 0..self.width {
                assert_eq!(self.color(x, y), expected, "at {x}, {y} of {}x{}", self.width, self.height);
            }
        }
    }

    /// The filter changes the colors close to the center.
    fn expect_quarters(&self) {
        let (right, bottom) = (self.width - 1, self.height - 1);
        let corners = [(0, 0), (right, 0), (0, bottom), (right, bottom)];
        assert_eq!(corners.map(|(x, y)| self.color(x, y)), QUARTERS);
    }
}

const LARGE_SIZE: Size = Size { width: Some(64), height: Some(32) };
const SMALL_SIZE: Size = Size { width: Some(34), height: Some(16) };

fn crop(x: f32, y: f32, width: f32, height: f32) -> Params {
    Params { crop: Some(Rect { x: Some(x), y: Some(y), width: Some(width), height: Some(height) }) }
}

fn instance(input: &str, schedule: Vec<ScheduledParams>) -> Instance {
    let config = Config { input: Some(format()), large: Some(LARGE_SIZE), small: Some(SMALL_SIZE), device: None };
    let output = |name: &str, id: &str| OutputFlow { output: name.into(), flow_id: id.into() };
    Instance {
        name: "scale".into(),
        outputs: vec![output("large", LARGE), output("small", SMALL)],
        config: Some(to_any(&config)),
        connections: vec![Connection { input: "input".into(), flow_id: input.into() }],
        schedule,
        assets: vec![],
        deadline_offset: 0,
    }
}

fn read_both(outputs: &mut [FlowSource; 2], index: u64) -> [Picture; 2] {
    let [large, small] = outputs;
    [Picture::read(large, index, LARGE_SIZE), Picture::read(small, index, SMALL_SIZE)]
}

#[tokio::test(flavor = "multi_thread")]
async fn crops_at_the_time_in_the_schedule() {
    let domain = Domain::new();
    let mut input = Flow::create(&domain, INPUT, format());
    let mut test = FunctionTest::start::<VideoScale>(&domain).await;
    let at = |grain: u64, params: Params| scheduled_params((FIRST + grain) * PERIOD, &params);
    let schedule = vec![
        scheduled_params(0, &Params::default()),
        at(1, crop(0.0, 0.0, 0.5, 0.5)),
        at(2, crop(0.5, 0.0, 0.5, 0.5)),
        at(3, crop(0.25, 0.625, 0.125, 0.25)),
        at(4, crop(0.7, 0.7, 0.3, 0.3)),
        at(5, crop(0.7, 0.7, 0.01, 0.01)),
        at(6, Params::default()),
    ];
    test.expect_applied(1, instance(INPUT, schedule)).await;
    test.expect_connected_input().await;
    let mut outputs = [LARGE, SMALL].map(|id| domain.open_flow(id));

    for (index, quarter) in (FIRST..).zip([None, Some(0), Some(1), Some(2), Some(3), Some(3), None]) {
        input.write_quarters(index);
        for picture in read_both(&mut outputs, index) {
            match quarter {
                Some(quarter) => picture.expect_color(QUARTERS[quarter]),
                None => picture.expect_quarters(),
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn accepts_flows_with_other_sizes() {
    let domain = Domain::new();
    let mut input = Flow::create(&domain, INPUT, format());
    let mut test = FunctionTest::start::<VideoScale>(&domain).await;
    let schedule = || vec![scheduled_params(0, &Params::default())];
    test.expect_applied(1, instance(INPUT, schedule())).await;
    test.expect_connected_input().await;
    let mut outputs = [LARGE, SMALL].map(|id| domain.open_flow(id));
    input.write_quarters(FIRST);
    read_both(&mut outputs, FIRST).iter().for_each(Picture::expect_quarters);

    // Smaller than the large output.
    let mut other = Flow::create(&domain, OTHER, VideoFormat { width: Some(50), height: Some(24), ..format() });
    test.expect_applied(2, instance(OTHER, schedule())).await;
    test.expect_connected_input().await;
    other.write_quarters(FIRST + 1);
    read_both(&mut outputs, FIRST + 1).iter().for_each(Picture::expect_quarters);
}

#[tokio::test(flavor = "multi_thread")]
async fn does_not_accept_larger_sizes_or_other_rates() {
    let rate = Some(Rational { numerator: Some(25), denominator: Some(1) });
    for wrong in [VideoFormat { width: Some(98), ..format() }, VideoFormat { rate, ..format() }] {
        let domain = Domain::new();
        let _input = Flow::create(&domain, INPUT, wrong);
        let mut test = FunctionTest::start::<VideoScale>(&domain).await;
        test.expect_applied(1, instance(INPUT, vec![scheduled_params(0, &Params::default())])).await;
        test.expect_input(input_status::State::NotAccepted).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_wrong_values() {
    let domain = Domain::new();
    let mut test = FunctionTest::start::<VideoScale>(&domain).await;
    let size = |width, height| Some(Size { width: Some(width), height: Some(height) });
    let config = |large, small| Config { input: Some(format()), large, small, device: None };
    for (revision, config, error) in [
        (1, config(size(33, 32), size(32, 16)), "config.large.width: is not even"),
        (2, config(size(64, 32), size(32, 50)), "config.small.height: 50 is above the input with 48"),
    ] {
        let schedule = vec![scheduled_params(0, &Params::default())];
        let state = Instance { config: Some(to_any(&config)), ..instance(INPUT, schedule) };
        let result = test.apply(revision, state).await;
        assert_eq!((result.outcome(), &*result.error), (Outcome::Rejected, error));
    }

    let result = test.apply(3, instance(INPUT, vec![scheduled_params(0, &crop(0.0, 0.6, 1.0, 0.5))])).await;
    assert_eq!(result.outcome(), Outcome::Rejected);
    assert_eq!(result.error, "schedule[0].params.crop.height: the rectangle is not inside of the picture");
}

/// `test/run.sh` runs the function with a GPU.
#[tokio::test(flavor = "multi_thread")]
async fn needs_a_gpu_for_the_device_gpu() {
    let domain = Domain::new();
    let mut test = FunctionTest::start::<VideoScale>(&domain).await;
    let config = Config {
        input: Some(format()),
        large: Some(LARGE_SIZE),
        small: Some(SMALL_SIZE),
        device: Some(Device::Gpu.into()),
    };
    let state =
        Instance { config: Some(to_any(&config)), ..instance(INPUT, vec![scheduled_params(0, &Params::default())]) };
    let result = test.apply(1, state).await;
    assert_ne!(result.outcome(), Outcome::Applied);
    assert!(result.error.contains("the instance has no GPU"), "{result:?}");
}
