//! Runs a C++ processor with one video input and one video output on the GPU.

use std::path::Path;

use ix_processor::{Memory, Processor, Registration, Stream, ffi};

use crate::{
    Error, Grain, Result, Tick,
    follow::Process,
    layout::{Mapping, map_grains},
    wait::ThreadCounter,
};

/// A second mapping of the grains of a flow, which is registered with CUDA.
struct RegisteredGrains(Vec<(Registration, Mapping)>);

impl RegisteredGrains {
    fn new(gpu: i32, directory: &Path, count: usize, payload_size: usize) -> Result<Self> {
        map_grains(directory, count, payload_size)?
            .into_iter()
            .map(|mapping| {
                let registration = unsafe { Registration::new(gpu, mapping.address().cast(), mapping.size()) }?;
                Ok((registration, mapping))
            })
            .collect::<Result<_>>()
            .map(Self)
    }

    fn payload(&self, grain: &Grain) -> *mut std::ffi::c_void {
        self.0[grain.slot].1.payload().cast()
    }
}

/// The directory of a flow and the number of its grains.
pub type FlowGrains<'a> = (&'a Path, usize);

pub struct GpuProcess<Params> {
    // Dropped first, because this waits for the work that uses the other members.
    stream: Stream,
    processor: Processor,
    input_memory: Memory,
    output_memory: Memory,
    inputs: RegisteredGrains,
    outputs: RegisteredGrains,
    gpu: i32,
    layout: ffi::ix_video_layout,
    params: Params,
}

impl<Params: Copy + Send> GpuProcess<Params> {
    pub fn new(
        gpu: i32,
        counter: &ThreadCounter,
        processor: Processor,
        layout: ffi::ix_video_layout,
        params: Params,
        input: FlowGrains,
        output: FlowGrains,
    ) -> Result<Self> {
        for slots in [processor.inputs(), processor.outputs()] {
            let supported = matches!(slots, [slot]
                if slot.media == ffi::IX_MEDIA_VIDEO && slot.location == ffi::IX_LOCATION_GPU);
            if !supported {
                return Err(Error::Unsupported("the processor needs one video slot on the GPU per side".into()));
            }
        }
        let size = layout.strides[0] as usize * layout.height as usize;
        Ok(Self {
            stream: Stream::new(gpu, counter.shared())?,
            processor,
            input_memory: Memory::new(gpu, ffi::IX_LOCATION_GPU, size)?,
            output_memory: Memory::new(gpu, ffi::IX_LOCATION_GPU, size)?,
            inputs: RegisteredGrains::new(gpu, input.0, input.1, size)?,
            outputs: RegisteredGrains::new(gpu, output.0, output.1, size)?,
            gpu,
            layout,
            params,
        })
    }

    /// Registers the grains of a new input. Must not be called while work is running.
    pub fn connect(&mut self, input: FlowGrains) -> Result<()> {
        self.inputs = RegisteredGrains::new(self.gpu, input.0, input.1, self.size())?;
        Ok(())
    }

    fn size(&self) -> usize {
        self.layout.strides[0] as usize * self.layout.height as usize
    }
}

impl<Params: Copy + Send> Process for GpuProcess<Params> {
    fn start(&mut self, tick: Tick, input: &Grain, output: &Grain) -> Result<()> {
        let size = self.size();
        if input.size != size || output.size != size {
            return Err(Error::Unsupported("the grain size does not match the layout".into()));
        }

        let frame = ffi::ix_video_frame {
            layout: self.layout,
            planes: [self.input_memory.address(), std::ptr::null_mut()].map(|p| p.cast_const()),
        };
        let mut inputs = [ffi::ix_input::default()];
        inputs[0].media = ffi::IX_MEDIA_VIDEO;
        inputs[0].state = ffi::IX_INPUT_LIVE;
        inputs[0].__bindgen_anon_1.video = ffi::ix_video_input { frames: &frame, before: 0, after: 0, phase: 0.0 };
        let mut outputs = [ffi::ix_output::default()];
        outputs[0].media = ffi::IX_MEDIA_VIDEO;
        outputs[0].__bindgen_anon_1.video =
            ffi::ix_video_output { layout: self.layout, planes: [self.output_memory.address(), std::ptr::null_mut()] };
        let info = ffi::ix_process_info {
            tick: ffi::ix_tick { index: tick.index, time: tick.time },
            params: (&raw const self.params).cast(),
            values: std::ptr::null(),
            inputs: inputs.as_ptr(),
            outputs: outputs.as_mut_ptr(),
            stream: self.stream.as_ptr(),
        };

        unsafe {
            self.stream.copy(self.input_memory.address(), self.inputs.payload(input), size)?;
            self.processor.process(&info)?;
            self.stream.copy(self.outputs.payload(output), self.output_memory.address(), size)?;
        }
        self.stream.signal()?;
        Ok(())
    }

    fn finished(&mut self) -> Result<bool> {
        Ok(self.stream.finished()?)
    }
}
