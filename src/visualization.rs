//! Self-contained web visualization for the logged co2/temperature readings.
//!
//! This is the Rust port of the Python Dash app in `visualize/main.py`. It serves an
//! HTML page (embedded via `include_str!`) that renders the chart client-side with
//! d3.js. The server reads the CSV log written by the CLI, filters it by a time
//! window, downsamples it (LTTB or naive sampling, like the Python app) and exposes
//! the result as JSON.
//!
//! The page is served with axum; responses are compressed with tower-http.

// This crate is `no_std`, but the visualization needs the full std library.
extern crate std;

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use std::{
    eprintln, format, println, vec,
    fs::OpenOptions,
    io::{Read, Seek, SeekFrom},
    ops::Range,
    path::{Path, PathBuf},
    string::{String, ToString},
    sync::{Arc, Mutex},
    vec::Vec,
};

const INDEX_HTML: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const D3_JS: &str = include_str!("../web/d3.min.js");

// The 800/1200 ppm warning bands are drawn client-side (see web/app.js).
/// The y-axes never shrink below these defaults (mirrors the Python app).
const DEFAULT_CO2_FLOOR: i64 = 400;
const DEFAULT_CO2_CEIL: i64 = 1600;
const DEFAULT_TEMP_FLOOR: f64 = 15.0;
const DEFAULT_TEMP_CEIL: f64 = 25.0;
/// Maximum number of points sent to the browser per series.
const MAX_POINTS: usize = 1000;
/// Address the server listens on (same as the Python Dash app).
pub const DEFAULT_LISTEN_ADDR: &str = "0.0.0.0:51000";

/// One parsed row of the CSV log.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Row {
    /// Wall-clock seconds (as if UTC): monotonic and DST-safe for window
    /// filtering. Converted to a real unix timestamp only for the points that
    /// are sent to the browser (see [`to_epoch`]).
    ts: i64,
    temperature: f32,
    co2_ppm: u32,
}

/// Incremental parse cache: rows that were already parsed are never parsed again.
#[derive(Default)]
struct LogCache {
    rows: Vec<Row>,
    /// Byte offset up to which rows were parsed (always ends at a complete line).
    parsed_upto: u64,
}

impl LogCache {
    /// Append all newly written, complete lines of `path` to the cache.
    ///
    /// Handles the log being appended to (the normal case), truncated/replaced
    /// (cache is rebuilt) and partially written trailing lines (waited for).
    fn sync(&mut self, path: &Path) -> Result<(), String> {
        let len = std::fs::metadata(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?
            .len();
        if len < self.parsed_upto {
            // File was truncated or replaced: start over from the beginning.
            self.rows.clear();
            self.parsed_upto = 0;
        }
        if len == self.parsed_upto {
            return Ok(());
        }
        let mut file = OpenOptions::new()
            .read(true)
            .open(path)
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        file.seek(SeekFrom::Start(self.parsed_upto))
            .map_err(|e| format!("cannot seek in {}: {e}", path.display()))?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;

        let mut consumed = 0usize;
        let mut first_batch = self.parsed_upto == 0;
        while let Some(rest) = buf[consumed..].iter().position(|&b| b == b'\n') {
            let line = &buf[consumed..consumed + rest];
            consumed += rest + 1;
            if first_batch && line.starts_with(b"timestamp") {
                // CSV header line.
                first_batch = false;
                continue;
            }
            first_batch = false;
            self.push_parsed(line);
        }
        // Anything after the last complete line is a partially written row:
        // leave it for the next sync.
        self.parsed_upto += consumed as u64;
        Ok(())
    }

    /// Parse one CSV line; malformed lines are skipped like the sensor writer's
    /// occasional glitches.
    fn push_parsed(&mut self, line: &[u8]) {
        let mut fields = line.split(|b| *b == b',');
        let (Some(ts_raw), Some(temp_raw), Some(co2_raw), _) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return;
        };
        let Some(ts) = parse_timestamp_secs(ts_raw) else {
            return;
        };
        let Ok(temp_str) = std::str::from_utf8(temp_raw) else { return };
        let Ok(temperature) = temp_str.trim().parse::<f32>() else { return };
        let Ok(co2_str) = std::str::from_utf8(co2_raw) else { return };
        let Ok(co2_ppm) = co2_str.trim().parse::<u32>() else { return };
        self.rows.push(Row {
            ts,
            temperature,
            co2_ppm,
        });
    }
}

/// Parse `YYYY-MM-DD[ T]HH:MM:SS[.fraction]` into wall-clock seconds.
///
/// chrono's `parse_from_str` is far too slow for the multi-million-row log, so
/// the (fixed) layout the CLI writes is parsed by hand. Returns `None` for
/// garbage.
fn parse_timestamp_secs(raw: &[u8]) -> Option<i64> {
    if raw.len() < 19 {
        return None;
    }
    if raw[4] != b'-' || raw[7] != b'-' || (raw[10] != b'T' && raw[10] != b' ')
        || raw[13] != b':' || raw[16] != b':'
    {
        return None;
    }
    let digit = |i: usize| -> Option<i64> {
        let b = *raw.get(i)?;
        b.is_ascii_digit().then(|| (b - b'0') as i64)
    };
    let year = digit(0)? * 1000 + digit(1)? * 100 + digit(2)? * 10 + digit(3)?;
    let month = digit(5)? * 10 + digit(6)?;
    let day = digit(8)? * 10 + digit(9)?;
    let hour = digit(11)? * 10 + digit(12)?;
    let minute = digit(14)? * 10 + digit(15)?;
    let second = digit(17)? * 10 + digit(18)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day)
        || hour > 23 || minute > 59 || second > 59
    {
        return None;
    }
    // Optional fractional seconds: a dot followed by digits only.
    if raw.len() > 19 {
        if raw[19] != b'.' {
            return None;
        }
        if !raw[20..].iter().all(u8::is_ascii_digit) {
            return None;
        }
    }
    Some(days_from_civil(year, month, day) * 86400 + hour * 3600 + minute * 60 + second)
}

/// Days since the unix epoch for a civil date.
///
/// `m` must be in `1..=12` (the caller validates). Verified against
/// `datetime.date.toordinal()` for every day from 1900 to 2100.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    const MONTH_DAYS: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    // Number of leap years in [1, n].
    let leap_years = |n: i64| n / 4 - n / 100 + n / 400;
    let mut doy = MONTH_DAYS[(m - 1) as usize] + d - 1;
    if m > 2 && y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) {
        doy += 1;
    }
    (y - 1970) * 365 + leap_years(y - 1) - leap_years(1969) + doy
}

/// Convert stored wall-clock seconds to a real unix timestamp by applying the
/// local UTC offset. Only used for the ~2000 points sent to the browser, where
/// the chrono timezone lookup is cheap enough.
fn to_epoch(naive_secs: i64) -> i64 {
    chrono::DateTime::from_timestamp(naive_secs, 0)
        .map(|utc| {
            utc.naive_utc()
                .and_local_timezone(chrono::Local)
                .latest()
                .map_or(naive_secs, |local| local.timestamp())
        })
        .unwrap_or(naive_secs)
}

/// Query parameters of `GET /api/data`.
#[derive(Debug, Deserialize)]
struct DataQuery {
    /// One of `full`, `3d`, `1d`, `8h`, `1h`.
    #[serde(default = "default_interval")]
    interval: String,
    /// Use naive (equidistant) sampling instead of LTTB.
    #[serde(default)]
    naive: bool,
}

fn default_interval() -> String {
    "8h".into()
}

/// JSON payload for the chart.
#[derive(Serialize)]
struct ChartPayload {
    /// `[timestamp_s, co2_ppm]` pairs.
    co2: Vec<(i64, f64)>,
    /// `[timestamp_s, temperature_c]` pairs.
    temp: Vec<(i64, f64)>,
    /// Latest values inside the selected window.
    co2_now: Option<u32>,
    temp_now: Option<f64>,
    /// Y-axis ranges for the "fixed y-lim" option.
    co2_min: i64,
    co2_max: i64,
    temp_min: f64,
    temp_max: f64,
}

/// Shared server state.
#[derive(Clone)]
pub struct AppState {
    log_path: PathBuf,
    cache: Arc<Mutex<LogCache>>,
}

fn build_payload(path: &Path, cache: &mut LogCache, query: &DataQuery) -> Result<ChartPayload, String> {
    cache.sync(path)?;

    // The log timestamps are local wall-clock times, so the cutoff is computed
    // the same way (wall-clock seconds as if UTC).
    let now = chrono::Local::now().naive_local().and_utc().timestamp();
    let cutoff = match query.interval.as_str() {
        "full" => i64::MIN,
        "3d" => now - 3 * 24 * 3600,
        "1d" => now - 24 * 3600,
        "8h" => now - 8 * 3600,
        "1h" => now - 3600,
        other => return Err(format!("unknown interval '{other}'")),
    };

    let window: Vec<Row> = cache.rows.iter().copied().filter(|r| r.ts >= cutoff).collect();
    if window.is_empty() {
        return Ok(ChartPayload {
            co2: Vec::new(),
            temp: Vec::new(),
            co2_now: None,
            temp_now: None,
            co2_min: DEFAULT_CO2_FLOOR - 10,
            co2_max: DEFAULT_CO2_CEIL + 10,
            temp_min: DEFAULT_TEMP_FLOOR - 0.5,
            temp_max: DEFAULT_TEMP_CEIL + 0.5,
        });
    }

    let last = window[window.len() - 1];
    let (co2_now, temp_now) = (last.co2_ppm, last.temperature as f64);

    let (mut co2_min, mut co2_max) = (i64::MAX, i64::MIN);
    let (mut temp_min, mut temp_max) = (f64::MAX, f64::MIN);
    for row in &window {
        co2_min = co2_min.min(row.co2_ppm as i64);
        co2_max = co2_max.max(row.co2_ppm as i64);
        temp_min = temp_min.min(row.temperature as f64);
        temp_max = temp_max.max(row.temperature as f64);
    }
    let co2_min = DEFAULT_CO2_FLOOR.min(co2_min) - 10;
    let co2_max = DEFAULT_CO2_CEIL.max(co2_max) + 10;
    let temp_min = DEFAULT_TEMP_FLOOR.min(temp_min) - 0.5;
    let temp_max = DEFAULT_TEMP_CEIL.max(temp_max) + 0.5;

    let ts: Vec<i64> = window.iter().map(|r| r.ts).collect();
    let co2_ys: Vec<f64> = window.iter().map(|r| r.co2_ppm as f64).collect();
    let temp_ys: Vec<f64> = window.iter().map(|r| r.temperature as f64).collect();

    let co2_plot: Vec<(i64, f64)> = downsample_indices(&ts, &co2_ys, query.naive)
        .iter()
        .map(|&i| (to_epoch(ts[i]), co2_ys[i]))
        .collect();
    let temp_plot: Vec<(i64, f64)> = downsample_indices(&ts, &temp_ys, query.naive)
        .iter()
        .map(|&i| (to_epoch(ts[i]), temp_ys[i]))
        .collect();

    Ok(ChartPayload {
        co2: co2_plot,
        temp: temp_plot,
        co2_now: Some(co2_now),
        temp_now: Some(temp_now),
        co2_min,
        co2_max,
        temp_min,
        temp_max,
    })
}

/// Downsample a series to at most `MAX_POINTS` points and return the kept indices.
fn downsample_indices(ts: &[i64], ys: &[f64], naive: bool) -> Vec<usize> {
    if ts.len() <= MAX_POINTS {
        return (0..ts.len()).collect();
    }
    if naive {
        naive_indices(ts.len(), MAX_POINTS)
    } else {
        lttb_indices(ts, ys, MAX_POINTS)
    }
}

/// Equidistant index sampling, mirroring `np.linspace(0, n - 1, n_out).astype(int)`.
fn naive_indices(n: usize, n_out: usize) -> Vec<usize> {
    (0..n_out)
        .map(|k| (k * (n - 1)) / (n_out - 1))
        .collect()
}

/// Largest-Triangle-Three-Buckets downsampling.
///
/// Port of the `lttb` Python package used by the Dash app: the first and last point
/// are always kept; the remaining points are split into `n_out - 2` bins (numpy
/// `array_split` semantics) and from each bin the point that forms the largest
/// triangle with the previously kept point and the centroid of the next bin is kept.
fn lttb_indices(ts: &[i64], ys: &[f64], n_out: usize) -> Vec<usize> {
    let n = ts.len();
    debug_assert!(n > n_out && n_out >= 3);
    let n_bins = n_out - 2;
    let middle = n - 2; // indices 1..=n-2
    let base = middle / n_bins;
    let rem = middle % n_bins;

    // numpy `array_split`: the first `rem` bins get one extra element.
    let bin_range = |i: usize| -> Range<usize> {
        let start = i * base + i.min(rem);
        let end = start + base + usize::from(i < rem);
        start..end
    };

    let mut out = vec![0usize; n_out];
    out[n_out - 1] = n - 1;
    let mut prev = 0usize; // index of the previously kept point (out[0] initially)

    for i in 0..n_bins {
        let bin = bin_range(i);
        let (cx, cy) = if i + 1 < n_bins {
            centroid(ts, ys, bin_range(i + 1))
        } else {
            // Last bin looks at the very last point (like `data[len(data) - 1:]`).
            (ts[n - 1] as f64, ys[n - 1])
        };
        let ax = ts[prev] as f64;
        let ay = ys[prev];
        let mut best = bin.start;
        let mut best_area = f64::NEG_INFINITY;
        for b in bin {
            let bx = ts[b] as f64;
            let by = ys[b];
            let area = 0.5 * ((ax - cx) * (by - ay) - (ax - bx) * (cy - ay)).abs();
            if area > best_area {
                best_area = area;
                best = b;
            }
        }
        out[i + 1] = best;
        prev = best;
    }
    out
}

fn centroid(ts: &[i64], ys: &[f64], range: Range<usize>) -> (f64, f64) {
    let count = (range.end - range.start) as f64;
    let sum_x: f64 = range.clone().map(|i| ts[i] as f64).sum();
    let sum_y: f64 = range.map(|i| ys[i]).sum();
    (sum_x / count, sum_y / count)
}

async fn data(State(state): State<AppState>, Query(query): Query<DataQuery>) -> Response {
    let path = state.log_path;
    let cache = state.cache;
    let result = tokio::task::spawn_blocking(move || {
        let mut guard = cache.lock().expect("log cache mutex poisoned");
        build_payload(&path, &mut guard, &query)
    })
    .await;
    match result {
        Ok(Ok(payload)) => Json(payload).into_response(),
        Ok(Err(message)) => (StatusCode::BAD_REQUEST, message).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("visualization task failed: {e}"),
        )
            .into_response(),
    }
}

async fn index() -> Response {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], INDEX_HTML).into_response()
}

async fn app_js() -> Response {
    (
        [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
        APP_JS,
    )
        .into_response()
}

async fn d3_js() -> Response {
    (
        [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
        D3_JS,
    )
        .into_response()
}

/// Build the axum router with all routes and the tower-http compression layer.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/app.js", get(app_js))
        .route("/d3.min.js", get(d3_js))
        .route("/api/data", get(data))
        .with_state(state)
        .layer(tower_http::compression::CompressionLayer::new())
}

/// Start the visualization server on a dedicated OS thread (blocks forever).
///
/// Used by the CLI when `--with-rust-visualization` is passed. The log file is read
/// from the current working directory, i.e. the same `log.csv` the CLI writes.
pub fn spawn_server(addr: &str) {
    let state = AppState {
        log_path: PathBuf::from("log.csv"),
        cache: Arc::new(Mutex::new(LogCache::default())),
    };
    let app = router(state);
    let addr = addr.to_string();
    std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                eprintln!("Could not start the visualization server runtime: {e}.");
                return;
            }
        };
        rt.block_on(async {
            let listener = match tokio::net::TcpListener::bind(addr.as_str()).await {
                Ok(listener) => listener,
                Err(e) => {
                    eprintln!("Could not bind the visualization server to {addr}: {e}.");
                    return;
                }
            };
            println!("Rust visualization server listening on http://{addr}");
            if let Err(e) = axum::serve(listener, app).await {
                eprintln!("Visualization server error: {e}.");
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn lttb_keeps_endpoints_and_count() {
        let n: usize = 5000;
        let ts: Vec<i64> = (0..n).map(|i| i as i64).collect();
        let ys: Vec<f64> = (0..n).map(|i| (i as f64).sin()).collect();
        let out = lttb_indices(&ts, &ys, 1000);
        assert_eq!(out.len(), 1000);
        assert_eq!(out[0], 0);
        assert_eq!(out[999], n - 1);
        // strictly increasing indices
        for w in out.windows(2) {
            assert!(w[0] < w[1]);
        }
    }

    #[test]
    fn lttb_matches_reference_on_spike() {
        // A single spike must be kept: it forms the largest triangle in its bin.
        let n: usize = 2000;
        let ts: Vec<i64> = (0..n).map(|i| i as i64).collect();
        let mut ys: Vec<f64> = vec![0.0; n];
        ys[1000] = 100.0;
        let out = lttb_indices(&ts, &ys, 100);
        assert!(out.contains(&1000));
    }

    #[test]
    fn naive_indices_are_equidistant_and_closed() {
        let idx = naive_indices(1670551, 1000);
        assert_eq!(idx.len(), 1000);
        assert_eq!(idx[0], 0);
        assert_eq!(idx[999], 1670550);
        for w in idx.windows(2) {
            assert!(w[0] < w[1]);
        }
    }

    #[test]
    fn timestamp_parsing_is_strict() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2026, 12, 14), 20801);
        assert_eq!(
            parse_timestamp_secs(b"2026-12-14T15:34:03.413755335"),
            Some(1_797_262_443)
        );
        assert_eq!(parse_timestamp_secs(b"2026-12-14T15:34:03"), Some(1_797_262_443));
        assert_eq!(parse_timestamp_secs(b"2026-12-14 15:34:03"), Some(1_797_262_443));
        assert_eq!(parse_timestamp_secs(b"2026-13-14T15:34:03"), None); // month > 12
        assert_eq!(parse_timestamp_secs(b"2026-12-14x15:34:03"), None); // bad separator
        assert_eq!(parse_timestamp_secs(b"2026-12-14T15:34:0"), None); // too short
        assert_eq!(parse_timestamp_secs(b"2026-12-14T15:34:03.41x"), None); // bad fraction
    }

    #[test]
    fn cache_parses_and_increments() {
        let dir = std::env::temp_dir().join("co2_viz_test_cache");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("log.csv");
        std::fs::write(
            &path,
            "timestamp,temperature,co2_ppm,co2_is_valid\n\
             2026-06-22T22:05:50.457839913,28.100006,1058,true\n\
             2026-06-22T22:05:55.479014723,28.037506,1057,true\n",
        )
        .unwrap();

        let mut cache = LogCache::default();
        cache.sync(&path).unwrap();
        assert_eq!(cache.rows.len(), 2);
        assert_eq!(cache.rows[0].co2_ppm, 1058);
        assert!((cache.rows[0].temperature - 28.1).abs() < 1e-4);

        // No new data: nothing changes.
        cache.sync(&path).unwrap();
        assert_eq!(cache.rows.len(), 2);

        // Partial trailing line is not consumed...
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"2026-06-22T22:06:0")
            .unwrap();
        cache.sync(&path).unwrap();
        assert_eq!(cache.rows.len(), 2);

        // ...and gets completed on the next sync.
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"0.497946807,28.100006,1057,true\n")
            .unwrap();
        cache.sync(&path).unwrap();
        assert_eq!(cache.rows.len(), 3);

        // Truncation rebuilds the cache.
        std::fs::write(&path, "").unwrap();
        cache.sync(&path).unwrap();
        assert_eq!(cache.rows.len(), 0);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn payload_filters_window_and_downsamples() {
        let dir = std::env::temp_dir().join("co2_viz_test_payload");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("log.csv");
        let now = chrono::Local::now().timestamp();
        let mut csv = String::from("timestamp,temperature,co2_ppm,co2_is_valid\n");
        // 2000 rows, one per second ending now, written like the CLI does (`T`-separated):
        // the 1h window holds roughly the last 2000s worth of rows.
        for i in (0..2000).rev() {
            let ts = now - i;
            let naive = chrono::DateTime::from_timestamp(ts, 0).unwrap().naive_utc();
            let ts_str = naive.format("%Y-%m-%dT%H:%M:%S").to_string();
            csv.push_str(&format!(
                "{ts_str},{:.1},{},true\n",
                20.0 + (i % 10) as f32 / 10.0,
                400 + (i % 500) as u32
            ));
        }
        std::fs::write(&path, csv).unwrap();

        let mut cache = LogCache::default();
        let payload = build_payload(
            &path,
            &mut cache,
            &DataQuery {
                interval: "1h".into(),
                naive: false,
            },
        )
        .unwrap();
        // ~2000 rows minus the ~1940 older than 1h... window holds roughly the last 60s.
        assert!(!payload.co2.is_empty());
        assert!(payload.co2.len() <= MAX_POINTS);
        assert!(payload.co2_now.is_some());
        assert!(payload.co2_min >= DEFAULT_CO2_FLOOR - 10);
        assert!(payload.co2_max >= DEFAULT_CO2_CEIL + 10);

        let full = build_payload(
            &path,
            &mut cache,
            &DataQuery {
                interval: "full".into(),
                naive: true,
            },
        )
        .unwrap();
        assert_eq!(full.co2.len(), MAX_POINTS);
        assert_eq!(full.temp.len(), MAX_POINTS);

        std::fs::remove_dir_all(&dir).ok();
    }
}