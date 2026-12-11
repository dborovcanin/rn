//! The process's own memory, as `rn mem` reports it.

/// PSS split into anonymous (can go to swap), file-backed (clean library and
/// cache pages the kernel can drop) and shared memory, then RSS and swap from
/// `/proc/self/smaps_rollup`, and the GTK renderer in use.
pub fn report() -> String {
    let text = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
    let kib = |name: &str| -> u64 {
        text.lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|rest| rest.trim().strip_suffix("kB"))
            .and_then(|n| n.trim().parse().ok())
            .unwrap_or(0)
    };
    let mib = |kib: u64| kib as f64 / 1024.0;
    format!(
        "pss {:.1} MB (anon {:.1}, file {:.1}, shmem {:.1}), rss {:.1} MB, swap {:.1} MB, renderer {}",
        mib(kib("Pss:")),
        mib(kib("Pss_Anon:")),
        mib(kib("Pss_File:")),
        mib(kib("Pss_Shmem:")),
        mib(kib("Rss:")),
        mib(kib("Swap:")),
        std::env::var("GSK_RENDERER").unwrap_or_else(|_| "default".into()),
    )
}
