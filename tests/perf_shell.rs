//! The shell's history: read once when `!` is typed, then searched on every
//! key. As in `perf_rank.rs`, timings count in a release build only, and
//! budgets are about three times what was measured.

use rn::rank::Ranker;
use rn::shell::{self, Shell};
use std::time::{Duration, Instant};

const TYPING: &[&str] = &[
    "g",
    "gi",
    "git",
    "git co",
    "git commit",
    "zzqx",
    "e",
    "run test",
];

/// However long the history, reading and searching it stay within bounds.
#[test]
#[cfg_attr(debug_assertions, ignore = "timings need a release build")]
fn a_long_history_is_searched_within_a_frame() {
    const WORDS: &[&str] = &[
        "git", "commit", "cargo", "test", "run", "docker", "kubectl", "get", "pods", "--all",
        "checkout", "main", "ls", "cd", "src", "make", "install", "grep", "-rn", "echo",
    ];
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let mut word = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        WORDS[(seed % WORDS.len() as u64) as usize]
    };
    let path = std::env::temp_dir().join(format!("rn-perf-history-{}", std::process::id()));
    for n in [10_000, 500_000] {
        let text: String = (0..n)
            .map(|i| {
                let command = format!("{} {} {} {} {i}", word(), word(), word(), word());
                format!("- cmd: {command}\n  when: 1700000000\n")
            })
            .collect();
        std::fs::write(&path, &text).unwrap();
        let start = Instant::now();
        let commands = Shell::Fish.read_from(&path);
        let read = start.elapsed();
        let mut ranker = Ranker::default();
        let mut slowest = [Duration::ZERO; 2];
        for query in TYPING.iter().cycle().take(5 * TYPING.len()) {
            let start = Instant::now();
            std::hint::black_box(shell::search(&mut ranker, &commands, query, 50));
            slowest[0] = slowest[0].max(start.elapsed());
            let start = Instant::now();
            std::hint::black_box(shell::suggest(&commands, query));
            slowest[1] = slowest[1].max(start.elapsed());
        }
        println!(
            "{n} commands, {} MB: read {read:.1?}, {} kept, slowest search {:.1?}, suggestion {:.1?}",
            text.len() >> 20,
            commands.len(),
            slowest[0],
            slowest[1]
        );
        assert!(read < Duration::from_millis(100), "read {read:?}");
        assert!(
            slowest[0] < Duration::from_millis(16),
            "search {:?}",
            slowest[0]
        );
        assert!(
            slowest[1] < Duration::from_millis(3),
            "suggest {:?}",
            slowest[1]
        );
    }
    std::fs::remove_file(&path).unwrap();
}
