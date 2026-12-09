use std::time::{Duration, Instant};

pub const PENDING_DETAILS: &str = "— MB/s · Còn —";
const UPDATE_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Default)]
pub struct DownloadProgress {
    previous: Option<(Instant, u64)>,
    bytes_per_second: f64,
}

impl DownloadProgress {
    pub fn update(&mut self, now: Instant, downloaded: u64, total: u64) -> Option<(f32, String)> {
        let (previous_time, previous_bytes) = self.previous.unwrap_or((now, 0));
        if downloaded == 0 || downloaded < previous_bytes {
            self.previous = Some((now, downloaded));
            self.bytes_per_second = 0.0;
            return Some((0.0, PENDING_DETAILS.to_owned()));
        }

        let elapsed = now.duration_since(previous_time);
        if elapsed < UPDATE_INTERVAL {
            self.previous.get_or_insert((now, 0));
            return None;
        }

        let seconds = elapsed.as_secs_f64();
        let sample = (downloaded - previous_bytes) as f64 / seconds;
        if self.bytes_per_second == 0.0 {
            self.bytes_per_second = sample;
        } else {
            // Give recent samples more weight without making the estimate jump on every chunk.
            let weight = 1.0 - (-seconds).exp();
            self.bytes_per_second += weight * (sample - self.bytes_per_second);
        }
        self.previous = Some((now, downloaded));

        let speed = format!("{:.2}", self.bytes_per_second / 1_000_000.0).replace('.', ",");
        if total == 0 || self.bytes_per_second <= 0.0 {
            return Some((0.0, format!("{speed} MB/s · Còn —")));
        }

        let remaining = total.saturating_sub(downloaded);
        let seconds = (remaining as f64 / self.bytes_per_second).ceil() as u64;
        let hours = seconds / 3600;
        let minutes = seconds / 60 % 60;
        let seconds = seconds % 60;
        let eta = if hours > 0 {
            format!("{hours}:{minutes:02}:{seconds:02}")
        } else {
            format!("{minutes:02}:{seconds:02}")
        };
        let fraction = downloaded.min(total) as f64 / total as f64;
        Some((fraction as f32, format!("{speed} MB/s · Còn {eta}")))
    }
}
