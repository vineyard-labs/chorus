/// How many threads a test may use for its own work: [most], or what `scripts/machine.py` left for this run (D-563).
pub fn workers(most: usize) -> usize {
    let given = std::env::var("CHORUS_TEST_WORKERS").ok().and_then(|n| n.parse().ok());
    given.or_else(|| std::thread::available_parallelism().ok().map(usize::from)).unwrap_or(4).clamp(1, most)
}
