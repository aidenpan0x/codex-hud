use codex_hud_rs::performance::{Idle, Run, Samples, Usage, evaluate, summarize};

fn samples(rss: u64, cpu_ns: u64, key_ms: u64) -> Samples {
    vec![
        Run {
            cold_ns: 200_000_000,
            idle: (0..=60)
                .map(|sec| Idle {
                    elapsed_ns: sec * 1_000_000_000,
                    hud: Usage {
                        rss_bytes: rss,
                        cpu_ns: sec * cpu_ns
                    },
                    tmux: Usage {
                        rss_bytes: 5000,
                        cpu_ns: sec * 90_000_000
                    },
                })
                .collect(),
            key_ns: vec![key_ms * 1_000_000; 100],
        };
        30
    ]
}

#[test]
fn refuse_incomplete_or_regressed_samples() {
    let node = samples(1000, 10_000_000, 4);
    let at_limits = samples(800, 15_000_000, 9);
    assert!(evaluate(&node, &at_limits).unwrap());
    for regress in [
        |run: &mut Run| run.cold_ns += 1,
        |run: &mut Run| run.idle.iter_mut().for_each(|s| s.hud.rss_bytes += 1),
        |run: &mut Run| run.idle[60].hud.cpu_ns += 1,
        |run: &mut Run| run.key_ns.fill(9_000_001),
    ] {
        let mut slower = at_limits.clone();
        slower.iter_mut().for_each(regress);
        assert!(!evaluate(&node, &slower).unwrap());
    }
    assert!(evaluate(&node, &at_limits[..29].to_vec()).is_err());
    for damage in [
        |r: &mut Run| r.cold_ns = 0,
        |r: &mut Run| r.idle[44].hud.rss_bytes = 0,
        |r: &mut Run| r.idle[44].elapsed_ns = 43_000_000_000,
        |r: &mut Run| r.idle[60].hud.cpu_ns = 0,
        |r: &mut Run| r.idle.truncate(60),
        |r: &mut Run| r.key_ns.truncate(99),
        |r: &mut Run| r.key_ns[99] = 0,
    ] {
        let mut missing = at_limits.clone();
        damage(&mut missing[9]);
        assert!(evaluate(&node, &missing).is_err());
        assert!(evaluate(&missing, &node).is_err());
    }
}

#[test]
fn fractional_cpu_boundary_is_exact_to_one_nanosecond() {
    let node = samples(1000, 1_800_000, 4);
    let mut rust = samples(800, 6_800_000, 4);
    assert!(evaluate(&node, &rust).unwrap());
    rust[0].idle[60].hud.cpu_ns += 1;
    assert!(!evaluate(&node, &rust).unwrap());
}

#[test]
fn pooled_nearest_rank_and_median_exclude_initial_snapshot_and_tmux() {
    let mut runs = samples(800, 10_000_000, 4);
    for (i, r) in runs.iter_mut().enumerate() {
        r.cold_ns = 30 - i as u64;
        for (j, v) in r.key_ns.iter_mut().enumerate() {
            *v = (3000 - i * 100 - j) as u64;
        }
        r.idle[0].hud.rss_bytes = 100;
        for s in &mut r.idle[31..] {
            s.hud.rss_bytes = 801;
        }
        for s in &mut r.idle {
            s.hud.cpu_ns += 1_000_000_000;
        }
    }
    let totals = summarize(&runs).unwrap();
    assert_eq!(totals.cold_p95_ns, 29);
    assert_eq!(totals.key_p95_ns, 2850);
    assert_eq!(totals.hud.rss_median_bytes, 800.5);
    assert_eq!(totals.hud.cpu_percent, 1.0);
    assert_eq!(totals.tmux.cpu_percent, 9.0);
    assert_eq!(totals.tmux.rss_median_bytes, 5000.0);
}

#[test]
#[ignore = "real Node and Rust entry points in disposable macOS PTYs"]
fn smoke_replays_both_without_acceptance() {
    use std::process::Command;
    let node = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../codex/codex-hud.mjs");
    let out = Command::new(env!("CARGO"))
        .args(["run", "--locked", "--example", "compare", "--"])
        .arg(node)
        .args([env!("CARGO_BIN_EXE_codex-hud-rs"), "--smoke"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let records: Vec<serde_json::Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 3);
    for (r, kind) in records.iter().zip(["node", "rust"]) {
        assert_eq!(r["kind"], kind);
        assert_eq!(r["smoke"], true);
        assert!(r["sample"]["cold_ns"].as_u64().unwrap() > 0);
        assert_eq!(r["sample"]["key_ns"].as_array().unwrap().len(), 100);
        assert_eq!(r["sample"]["idle"].as_array().unwrap().len(), 3);
        for group in ["hud", "tmux"] {
            assert!(r["sample"]["idle"][2][group]["rss_bytes"].as_u64().unwrap() > 0);
        }
    }
    assert_eq!(records[2]["accepted"], serde_json::Value::Null);
    assert_eq!(records[2]["smoke"], true);
}
