use std::process::ExitCode;

fn main() -> ExitCode {
    ix_management::run::<jpeg_xs_cpu_encoder::JpegXsCpuEncoder>()
}
