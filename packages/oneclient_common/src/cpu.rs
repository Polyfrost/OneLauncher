/// Logical CPUs, the same count a JVM reports as available processors
#[must_use]
pub fn total_cpu_cores() -> u32 {
    static CORES: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

    *CORES
        .get_or_init(|| std::thread::available_parallelism().map_or(1, |cores| cores.get() as u32))
}
