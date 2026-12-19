use serde::Serialize;
use std::io::{Error, Result};

pub type Samples = Vec<Run>;

#[derive(Clone, Serialize)]
pub struct Run {
    pub cold_ns: u64,
    pub idle: Vec<Idle>,
    pub key_ns: Vec<u64>,
}

#[derive(Clone, Serialize)]
pub struct Idle {
    pub elapsed_ns: u64,
    pub hud: Usage,
    pub tmux: Usage,
}

#[derive(Clone, Default, Serialize)]
pub struct Usage {
    pub rss_bytes: u64,
    pub cpu_ns: u64,
}

#[derive(Default, Serialize)]
pub struct Summary {
    pub cold_p95_ns: u64,
    pub key_p95_ns: u64,
    pub hud: Resources,
    pub tmux: Resources,
}

#[derive(Default, Serialize)]
pub struct Resources {
    pub rss_median_bytes: f64,
    pub cpu_percent: f64,
}

#[derive(Serialize)]
pub struct Verdict {
    pub cold: bool,
    pub rss: bool,
    pub cpu: bool,
    pub latency: bool,
}

impl Summary {
    pub fn compare(&self, rust: &Self) -> Verdict {
        Verdict {
            cold: rust.cold_p95_ns <= self.cold_p95_ns,
            rss: rust.hud.rss_median_bytes * 5. <= self.hud.rss_median_bytes * 4.,
            cpu: rust.hud.cpu_percent <= self.hud.cpu_percent + 0.5,
            latency: rust.key_p95_ns <= self.key_p95_ns.saturating_add(5_000_000),
        }
    }
}

pub fn evaluate(node: &Samples, rust: &Samples) -> Result<bool> {
    let check = summarize(node)?.compare(&summarize(rust)?);
    Ok(check.cold && check.rss && check.cpu && check.latency)
}

fn p95(mut times: Vec<u64>) -> u64 {
    times.sort_unstable();
    times[(95 * times.len()).div_ceil(100) - 1]
}

pub fn summarize(samples: &Samples) -> Result<Summary> {
    if samples.len() < 30 {
        return Err(Error::other("need at least 30 runs"));
    }
    let mut cold = Vec::new();
    let mut keys = Vec::new();
    for run in samples {
        if run.cold_ns == 0 || run.key_ns.len() < 100 || run.key_ns.contains(&0) {
            return Err(Error::other("missing first frame or echo"));
        }
        // Snapshot zero starts the CPU interval. Require a distinct sample
        // within 250 ms after each deadline, even if the machine slept.
        if run.idle.len() != 61
            || run.idle[0].elapsed_ns != 0
            || run.idle.iter().enumerate().any(|(i, s)| {
                let due = i as u64 * 1_000_000_000;
                !(due..=due + 250_000_000).contains(&s.elapsed_ns)
            })
        {
            return Err(Error::other("incomplete idle interval"));
        }
        cold.push(run.cold_ns);
        keys.extend(&run.key_ns);
    }
    Ok(Summary {
        cold_p95_ns: p95(cold),
        key_p95_ns: p95(keys),
        hud: resources(samples, |s| &s.hud)?,
        tmux: resources(samples, |s| &s.tmux)?,
    })
}

fn resources(samples: &Samples, select: fn(&Idle) -> &Usage) -> Result<Resources> {
    let mut rss = Vec::new();
    let mut cpu = 0_u128;
    let mut wall = 0_u128;
    for run in samples {
        let mut prev = select(&run.idle[0]);
        for sample in &run.idle[1..] {
            let current = select(sample);
            if current.rss_bytes == 0 || current.cpu_ns < prev.cpu_ns {
                return Err(Error::other("missing RSS or decreasing CPU counter"));
            }
            rss.push(current.rss_bytes);
            cpu += u128::from(current.cpu_ns - prev.cpu_ns);
            prev = current;
        }
        wall += u128::from(run.idle[60].elapsed_ns);
    }
    rss.sort_unstable();
    let i = rss.len() / 2;
    Ok(Resources {
        rss_median_bytes: (rss[i - 1] as f64 + rss[i] as f64) / 2.,
        cpu_percent: (cpu * 100) as f64 / wall as f64,
    })
}
