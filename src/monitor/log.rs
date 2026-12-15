//! Read a MangoHud CSV log and reduce it to the numbers that matter.
//!
//! The log has two lines of system information, then a column header that
//! starts with `fps`, then one row per sample (per frame by default).
//! Columns are looked up by name, so a MangoHud version that adds or
//! reorders columns still parses.

use serde::Serialize;

use super::MonitorError;

/// GPU load at or above this counts as "the GPU is the limit".
const GPU_BUSY: f64 = 95.0;
/// The timeline has at most this many parts, each at least this long.
const MAX_BUCKETS: usize = 24;
const MIN_BUCKET_SECONDS: f64 = 15.0;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stats {
    pub samples: usize,
    pub duration_s: f64,
    pub fps_avg: f64,
    /// Frame rate of the slowest 1% of frames.
    pub fps_low_1: f64,
    /// Frame rate of the slowest 0.1% of frames.
    pub fps_low_01: f64,
    pub frametime_ms_avg: f64,
    pub frametime_ms_p99: f64,
    pub cpu_load_avg: Option<f64>,
    pub cpu_load_max: Option<f64>,
    pub gpu_load_avg: Option<f64>,
    pub gpu_load_max: Option<f64>,
    /// Percentage of samples with the GPU at 95% load or more.
    pub gpu_busy_share: Option<f64>,
    pub cpu_temp_max: Option<f64>,
    pub gpu_temp_max: Option<f64>,
    pub gpu_power_avg_w: Option<f64>,
    pub vram_used_max_gb: Option<f64>,
    pub ram_used_max_gb: Option<f64>,
    pub swap_used_max_gb: Option<f64>,
    pub timeline: Vec<Bucket>,
}

/// One equal slice of the session.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Bucket {
    /// Seconds from the start of the log.
    pub at_s: f64,
    pub fps_avg: f64,
    pub fps_min: f64,
    pub cpu_load: Option<f64>,
    pub gpu_load: Option<f64>,
}

/// One column of the log; `NaN` where a row had no usable value.
type Column = Vec<f64>;

/// The columns that are read; the rest are skipped to keep long logs small.
const WANTED: [&str; 11] = [
    "fps", "frametime", "cpu_load", "gpu_load", "cpu_temp", "gpu_temp", "gpu_power",
    "gpu_vram_used", "ram_used", "swap_used", "elapsed",
];

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn finite(column: &[f64]) -> impl Iterator<Item = f64> + '_ {
    column.iter().copied().filter(|v| v.is_finite())
}

fn mean(values: impl Iterator<Item = f64>) -> Option<f64> {
    let (sum, count) = values.fold((0.0, 0usize), |(s, c), v| (s + v, c + 1));
    (count > 0).then(|| sum / count as f64)
}

fn max(values: impl Iterator<Item = f64>) -> Option<f64> {
    values.reduce(f64::max)
}

fn median(values: impl Iterator<Item = f64>) -> Option<f64> {
    let mut sorted: Vec<f64> = values.collect();
    sorted.sort_by(f64::total_cmp);
    sorted.get(sorted.len() / 2).copied()
}

/// The value below which `percent` of the sorted values fall (nearest rank).
fn percentile(sorted: &[f64], percent: f64) -> f64 {
    let rank = (percent / 100.0 * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

/// Frame times in milliseconds. MangoHud has logged them in different units
/// over the years, so the unit is taken from whichever scale agrees with
/// the fps column.
fn frametimes_ms(fps: &[f64], frametime: Option<&Column>) -> Vec<f64> {
    let from_fps = |fps: f64| if fps > 0.0 { 1000.0 / fps } else { f64::NAN };
    let Some(raw) = frametime else {
        return fps.iter().map(|f| from_fps(*f)).collect();
    };
    let expected = median(finite(fps).filter(|f| *f > 0.0)).map(|f| 1000.0 / f);
    let typical = median(finite(raw).filter(|t| *t > 0.0));
    let scale = match (expected, typical) {
        (Some(expected), Some(typical)) => [1.0, 1e-3, 1e-6, 1e3]
            .into_iter()
            .min_by(|a, b| {
                let off = |s: f64| (typical * s / expected).ln().abs();
                off(*a).total_cmp(&off(*b))
            })
            .unwrap_or(1.0),
        _ => 1.0,
    };
    raw.iter()
        .zip(fps)
        .map(|(t, f)| if *t > 0.0 { *t * scale } else { from_fps(*f) })
        .collect()
}

#[cfg(test)]
pub fn parse(text: &str) -> Result<Stats, MonitorError> {
    parse_reader(text.as_bytes())
}

/// Summarise a log read line by line, so a session of several hours (a
/// file of hundreds of MB) never has to be held in memory as text.
pub fn parse_reader(mut reader: impl std::io::BufRead) -> Result<Stats, MonitorError> {
    let mut header: Vec<String> = Vec::new();
    let mut columns: Vec<Option<Column>> = Vec::new();
    let mut raw = Vec::new();
    loop {
        raw.clear();
        // A read error ends the log where it happened, like a torn file.
        if !matches!(reader.read_until(b'\n', &mut raw), Ok(n) if n > 0) {
            break;
        }
        // A game that crashed can leave bytes that are not text.
        let line = String::from_utf8_lossy(&raw);
        let line = line.trim_end_matches(['\n', '\r']);
        if header.is_empty() {
            let fields: Vec<&str> = line.split(',').map(str::trim).collect();
            if fields.first() == Some(&"fps") && fields.len() > 1 {
                columns = fields.iter().map(|name| WANTED.contains(name).then(Vec::new)).collect();
                header = fields.into_iter().map(str::to_owned).collect();
            }
            continue;
        }
        // A torn or foreign line (a crash mid-write) is skipped.
        if line.split(',').count() != header.len() {
            continue;
        }
        for (column, field) in columns.iter_mut().zip(line.split(',')) {
            if let Some(column) = column {
                column.push(field.trim().parse().unwrap_or(f64::NAN));
            }
        }
    }
    if header.is_empty() {
        return Err(MonitorError::NotALog);
    }
    let column = |name: &str| {
        let index = header.iter().position(|h| h == name)?;
        columns[index].as_ref()
    };
    let fps = column("fps").ok_or(MonitorError::NotALog)?;

    // Keep the rows that describe a frame.
    let all_ms = frametimes_ms(fps, column("frametime"));
    let keep: Vec<usize> = (0..all_ms.len())
        .filter(|i| all_ms[*i].is_finite() && all_ms[*i] > 0.0)
        .collect();
    if keep.is_empty() {
        return Err(MonitorError::Empty);
    }
    let ms: Vec<f64> = keep.iter().map(|i| all_ms[*i]).collect();
    let pick = |name: &str| -> Option<Column> {
        let source = column(name)?;
        let picked: Column = keep.iter().map(|i| source[*i]).collect();
        picked.iter().any(|v| v.is_finite()).then_some(picked)
    };

    // Seconds from the first sample. `elapsed` is in nanoseconds; without
    // it the frame times are added up.
    let total_ms: f64 = ms.iter().sum();
    let at: Vec<f64> = match pick("elapsed") {
        Some(elapsed) if elapsed.iter().all(|v| v.is_finite()) => {
            let start = elapsed[0];
            elapsed.iter().map(|e| (e - start) / 1e9).collect()
        }
        _ => ms
            .iter()
            .scan(0.0, |sum, t| {
                let at = *sum;
                *sum += t / 1000.0;
                Some(at)
            })
            .collect(),
    };
    let last = at.last().copied().unwrap_or(0.0) + ms.last().copied().unwrap_or(0.0) / 1000.0;
    let duration = if last.is_finite() && last > 0.0 { last } else { total_ms / 1000.0 };

    let mut sorted = ms.clone();
    sorted.sort_by(f64::total_cmp);
    let avg_ms = total_ms / ms.len() as f64;
    let p99 = percentile(&sorted, 99.0);
    let p999 = percentile(&sorted, 99.9);

    let cpu = pick("cpu_load");
    let gpu = pick("gpu_load");
    let stat = |name: &str, f: fn(&[f64]) -> Option<f64>| pick(name).and_then(|c| f(&c)).map(round1);
    let avg_of = |c: &[f64]| mean(finite(c));
    let max_of = |c: &[f64]| max(finite(c));

    let buckets = ((duration / MIN_BUCKET_SECONDS) as usize).clamp(1, MAX_BUCKETS);
    let slot = |seconds: f64| (((seconds / duration) * buckets as f64) as usize).min(buckets - 1);
    let timeline = (0..buckets)
        .filter_map(|bucket| {
            let rows: Vec<usize> = (0..ms.len()).filter(|i| slot(at[*i]) == bucket).collect();
            let times = || rows.iter().map(|i| ms[*i]);
            let load = |c: &Option<Column>| {
                c.as_ref()
                    .and_then(|c| mean(rows.iter().map(|i| c[*i]).filter(|v| v.is_finite())))
                    .map(round1)
            };
            Some(Bucket {
                at_s: round1(bucket as f64 * duration / buckets as f64),
                fps_avg: round1(1000.0 / mean(times())?),
                fps_min: round1(1000.0 / max(times())?),
                cpu_load: load(&cpu),
                gpu_load: load(&gpu),
            })
        })
        .collect();

    Ok(Stats {
        samples: ms.len(),
        duration_s: round1(duration),
        fps_avg: round1(1000.0 / avg_ms),
        fps_low_1: round1(1000.0 / p99),
        fps_low_01: round1(1000.0 / p999),
        frametime_ms_avg: round1(avg_ms),
        frametime_ms_p99: round1(p99),
        cpu_load_avg: cpu.as_deref().and_then(avg_of).map(round1),
        cpu_load_max: cpu.as_deref().and_then(max_of).map(round1),
        gpu_load_avg: gpu.as_deref().and_then(avg_of).map(round1),
        gpu_load_max: gpu.as_deref().and_then(max_of).map(round1),
        gpu_busy_share: gpu.as_deref().and_then(|g| {
            mean(finite(g).map(|load| if load >= GPU_BUSY { 100.0 } else { 0.0 }))
                .map(round1)
        }),
        cpu_temp_max: stat("cpu_temp", max_of),
        gpu_temp_max: stat("gpu_temp", max_of),
        gpu_power_avg_w: stat("gpu_power", avg_of),
        vram_used_max_gb: stat("gpu_vram_used", max_of),
        ram_used_max_gb: stat("ram_used", max_of),
        swap_used_max_gb: stat("swap_used", max_of),
        timeline,
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Recorded on this project's development PC with MangoHud 0.8.4.
    pub const SAMPLE: &str = "\
os,cpu,gpu,ram,kernel,driver,cpuscheduler
Ubuntu 26.10,Intel Core i7-14700F,AMD Radeon RX 9070 XT ,32675680,7.3.0-11-generic,,powersave
fps,frametime,cpu_load,cpu_power,gpu_load,cpu_temp,gpu_temp,gpu_core_clock,gpu_mem_clock,gpu_vram_used,gpu_power,ram_used,swap_used,process_rss,cpu_mhz,elapsed
1.00391,996.109,10.1314,0,74,46,51,1543,1258,8.42432,87,13.2761,0.00300598,0,5323,1991605046
1.00407,995.95,10.4883,0,76,49,51,1539,1258,8.417,86,13.2718,0.00300598,0,5300,2987555283
1.00446,995.555,11.2375,0,72,49,51,1543,1258,8.41699,86,13.2647,0.00300598,0,5300,3983111291
1.00339,996.625,10.4844,0,75,48,51,1522,1258,8.41699,87,13.2527,0.00300598,0,5301,4979736578
";

    /// `rows` frames of `ms` each, as a log with only the columns given.
    fn log(header: &str, rows: impl Iterator<Item = String>) -> String {
        std::iter::once(format!("os,cpu\nLinux,Some CPU\n{header}"))
            .chain(rows)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn parses_a_real_mangohud_log() {
        let stats = parse(SAMPLE).expect("parse");
        assert_eq!(stats.samples, 4);
        assert_eq!(stats.fps_avg, 1.0);
        assert_eq!(stats.frametime_ms_avg, 996.1);
        assert_eq!(stats.frametime_ms_p99, 996.6);
        // Three seconds between the first and last sample, plus one frame.
        assert_eq!(stats.duration_s, 4.0);
        assert_eq!(stats.cpu_load_max, Some(11.2));
        assert_eq!(stats.gpu_load_avg, Some(74.3));
        assert_eq!(stats.gpu_load_max, Some(76.0));
        assert_eq!(stats.gpu_busy_share, Some(0.0));
        assert_eq!(stats.cpu_temp_max, Some(49.0));
        assert_eq!(stats.gpu_temp_max, Some(51.0));
        assert_eq!(stats.gpu_power_avg_w, Some(86.5));
        assert_eq!(stats.vram_used_max_gb, Some(8.4));
        assert_eq!(stats.ram_used_max_gb, Some(13.3));
        assert_eq!(stats.timeline.len(), 1);
    }

    #[test]
    fn lows_come_from_the_slowest_frames() {
        // 980 frames at 10 ms and 20 frames at 50 ms.
        let rows = (0..1000).map(|i| {
            let ms = if i % 50 == 49 { 50.0 } else { 10.0 };
            format!("{},{ms},{}", 1000.0 / ms, if i < 500 { 99 } else { 60 })
        });
        let stats = parse(&log("fps,frametime,gpu_load", rows)).expect("parse");
        assert_eq!(stats.samples, 1000);
        assert_eq!(stats.frametime_ms_avg, 10.8);
        assert_eq!(stats.fps_avg, 92.6);
        // The average hides the 50 ms frames; the lows show them.
        assert_eq!(stats.fps_low_1, 20.0);
        assert_eq!(stats.fps_low_01, 20.0);
        assert_eq!(stats.duration_s, 10.8);
        assert_eq!(stats.gpu_busy_share, Some(50.0));
        // Columns that are not in the log are reported as unknown.
        assert_eq!(stats.cpu_load_avg, None);
        assert_eq!(stats.gpu_temp_max, None);
    }

    #[test]
    fn frame_time_unit_is_taken_from_the_fps_column() {
        // The same 60 fps session logged in ms, µs, ns and seconds.
        for frametime in ["16.667", "16667", "16667000", "0.016667"] {
            let rows = (0..10).map(|_| format!("60,{frametime}"));
            let stats = parse(&log("fps,frametime", rows)).expect("parse");
            assert_eq!(stats.fps_avg, 60.0, "{frametime}");
            assert_eq!(stats.frametime_ms_avg, 16.7, "{frametime}");
        }
        // No frametime column at all: derived from fps.
        let stats = parse(&log("fps,cpu_load", (0..10).map(|_| "120,50".to_owned()))).expect("parse");
        assert_eq!(stats.fps_avg, 120.0);
        assert_eq!(stats.cpu_load_avg, Some(50.0));
    }

    #[test]
    fn timeline_follows_the_session() {
        // 60 s at 100 fps, then 60 s at 50 fps, one sample per frame.
        let fast = (0..6000u64).map(|i| (100.0, 10.0, i * 10_000_000));
        let slow = (0..3000u64).map(|i| (50.0, 20.0, 60_000_000_000 + i * 20_000_000));
        let rows = fast.chain(slow).map(|(fps, ms, ns)| format!("{fps},{ms},{ns}"));
        let stats = parse(&log("fps,frametime,elapsed", rows)).expect("parse");
        assert_eq!(stats.duration_s, 120.0);
        assert_eq!(stats.timeline.len(), 8);
        assert_eq!(stats.timeline[0].at_s, 0.0);
        assert_eq!(stats.timeline[4].at_s, 60.0);
        let fps: Vec<f64> = stats.timeline.iter().map(|b| b.fps_avg).collect();
        assert_eq!(fps, [100.0, 100.0, 100.0, 100.0, 50.0, 50.0, 50.0, 50.0]);
    }

    #[test]
    fn rejects_what_is_not_a_log_and_survives_damage() {
        assert_eq!(parse(""), Err(MonitorError::NotALog));
        assert_eq!(parse("hello\nworld\n"), Err(MonitorError::NotALog));
        assert_eq!(parse("os,cpu\nLinux,x\nfps,frametime\n"), Err(MonitorError::Empty));
        assert_eq!(parse("fps,frametime\n0,0\nabc,def\n"), Err(MonitorError::Empty));
        // A torn last line and a junk line are skipped.
        let stats = parse("fps,frametime,cpu_load\n100,10,50\njunk\n100,10,50\n100,1").expect("parse");
        assert_eq!(stats.samples, 2);
        assert_eq!(stats.fps_avg, 100.0);
    }
}
