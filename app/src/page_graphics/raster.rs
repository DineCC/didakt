use std::{
    collections::HashMap,
    io,
    io::Write,
    path,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use image::{DynamicImage, ImageReader, Limits};

use super::{recolor::ImageRegion, worker::PageSource};

// The whole page is uploaded as one bitmap and the terminal scales it to
// the cell grid, so this cap is also the sharpness ceiling at high zoom:
// a portrait page needs roughly 4,500 px of height at 200% on a Retina
// terminal. 6,144 keeps zoom sharp to about 270% there. The pixel budget
// bounds memory for square pages, whose edges would otherwise both reach
// the cap (28 Mpx is about 80 MiB of RGB).
pub(super) const MAX_READER_EDGE_PIXELS: u32 = 6144;
pub(super) const MAX_READER_PIXELS: u64 = 28_000_000;
pub(super) const RASTER_ROUNDING_PIXELS: u32 = 1;
const RASTER_TIMEOUT: Duration = Duration::from_secs(12);
const PROCESS_POLL_INTERVAL: Duration = Duration::from_millis(20);

pub(super) fn render(
    source: &PageSource,
    cancelled: &AtomicBool,
    (width, height): (u32, u32),
) -> io::Result<DynamicImage> {
    check_cancelled(cancelled)?;

    let pdf = path::absolute(&source.pdf_path)?;
    let temporary = tempfile::tempdir()?;
    let page = source.page.to_string();

    // MuPDF clamps out-of-range requests to the last page. Only accept the
    // requested page's filename, and keep directory names out of the pattern.
    let mut command = Command::new("mutool");
    command
        .current_dir(temporary.path())
        .args(["draw", "-q", "-F", "pnm", "-c", "rgb", "-b", "CropBox"])
        .args(["-w", &width.to_string(), "-h", &height.to_string()])
        .args(["-o", "page-%d.ppm"])
        .arg(pdf)
        .arg(&page)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let child = command.spawn().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("Could not start mutool draw. Check the MuPDF tools installation: {error}"),
        )
    })?;

    let mut process = RasterProcess(child);
    process.wait(cancelled)?;
    check_cancelled(cancelled)?;

    // Allow one pixel for rounding when scaling the page.
    let mut limits = Limits::default();
    limits.max_image_width = Some(width + RASTER_ROUNDING_PIXELS);
    limits.max_image_height = Some(height + RASTER_ROUNDING_PIXELS);

    let output = temporary.path().join(format!("page-{page}.ppm"));
    let mut reader = ImageReader::open(output).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("mutool draw did not produce page {page}: {error}"),
        )
    })?;
    reader.limits(limits);
    reader
        .decode()
        .map_err(|error| io::Error::other(format!("Could not decode PDF page {page}: {error}")))
}

/// Embedded image rectangles on a page, in normalized page coordinates.
/// Dark-mode recoloring leaves these pixels untouched. Any failure (old
/// MuPDF, damaged page) yields no regions and recoloring falls back to
/// per-pixel rules instead of failing the page.
pub(super) fn image_regions(source: &PageSource, cancelled: &AtomicBool) -> Arc<Vec<ImageRegion>> {
    type Cache = Mutex<HashMap<(path::PathBuf, usize), Arc<Vec<ImageRegion>>>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (source.pdf_path.clone(), source.page.get());
    if let Some(regions) = cache.lock().unwrap().get(&key) {
        return Arc::clone(regions);
    }

    let regions = Arc::new(fetch_image_regions(source, cancelled).unwrap_or_default());
    cache.lock().unwrap().insert(key, Arc::clone(&regions));
    regions
}

fn fetch_image_regions(
    source: &PageSource,
    cancelled: &AtomicBool,
) -> io::Result<Vec<ImageRegion>> {
    check_cancelled(cancelled)?;
    let pdf = path::absolute(&source.pdf_path)?;
    let temporary = tempfile::tempdir()?;

    // mutool run needs a seekable script; keep it embedded like the other
    // MuPDF scripts and pass the PDF path separately.
    let script_path = temporary.path().join("image_regions.js");
    std::fs::File::create(&script_path)?.write_all(include_bytes!("image_regions.js"))?;
    let output_path = temporary.path().join("regions.json");
    let output_file = std::fs::File::create(&output_path)?;

    let mut command = Command::new("mutool");
    command
        .arg("run")
        .arg(&script_path)
        .arg(&pdf)
        .arg((source.page.get() - 1).to_string())
        .stdin(Stdio::null())
        .stdout(output_file)
        .stderr(Stdio::null());
    let child = command.spawn()?;
    let mut process = RasterProcess(child);
    process.wait(cancelled)?;

    let output = std::fs::read(&output_path)?;
    parse_image_regions(&output)
}

fn parse_image_regions(output: &[u8]) -> io::Result<Vec<ImageRegion>> {
    let value: serde_json::Value = serde_json::from_slice(output)
        .map_err(|error| io::Error::other(format!("Unexpected MuPDF image regions: {error}")))?;
    let rect = |value: &serde_json::Value| -> Option<[f64; 4]> {
        let items = value.as_array()?;
        if items.len() != 4 {
            return None;
        }
        let mut rect = [0.0; 4];
        for (slot, item) in rect.iter_mut().zip(items) {
            *slot = item.as_f64().filter(|number| number.is_finite())?;
        }
        Some(rect)
    };

    let bounds = rect(&value["bounds"])
        .ok_or_else(|| io::Error::other("MuPDF image regions missing page bounds"))?;
    let (width, height) = (bounds[2] - bounds[0], bounds[3] - bounds[1]);
    if width <= 0.0 || height <= 0.0 {
        return Err(io::Error::other("MuPDF image regions have empty bounds"));
    }

    let mut regions = Vec::new();
    if let Some(images) = value["images"].as_array() {
        for image in images {
            let Some([left, top, right, bottom]) = rect(image) else {
                continue;
            };
            let region = ImageRegion {
                left: ((left - bounds[0]) / width).clamp(0.0, 1.0) as f32,
                top: ((top - bounds[1]) / height).clamp(0.0, 1.0) as f32,
                right: ((right - bounds[0]) / width).clamp(0.0, 1.0) as f32,
                bottom: ((bottom - bounds[1]) / height).clamp(0.0, 1.0) as f32,
            };
            if region.right > region.left && region.bottom > region.top {
                regions.push(region);
            }
        }
    }
    Ok(regions)
}

pub(super) fn check_cancelled(cancelled: &AtomicBool) -> io::Result<()> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "PDF render cancelled",
        ));
    }

    Ok(())
}

struct RasterProcess(Child);

impl RasterProcess {
    fn wait(&mut self, cancelled: &AtomicBool) -> io::Result<()> {
        let deadline = Instant::now() + RASTER_TIMEOUT;

        loop {
            check_cancelled(cancelled)?;

            if let Some(status) = self.0.try_wait()? {
                if status.success() {
                    return Ok(());
                }

                return Err(io::Error::other(format!(
                    "MuPDF mutool draw failed ({status})"
                )));
            }

            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "MuPDF mutool draw timed out",
                ));
            }

            thread::sleep(PROCESS_POLL_INTERVAL);
        }
    }
}

impl Drop for RasterProcess {
    fn drop(&mut self) {
        // Reap the subprocess on cancellation, timeout, or a failed status check.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_regions_normalize_against_page_bounds() {
        let regions = parse_image_regions(
            br#"{"bounds":[10,20,410,820],"images":[[110,220,310,620],[0,0,10,20],"junk"]}"#,
        )
        .unwrap();
        assert_eq!(regions.len(), 1);
        let region = regions[0];
        assert!((region.left - 0.25).abs() < 0.001);
        assert!((region.top - 0.25).abs() < 0.001);
        assert!((region.right - 0.75).abs() < 0.001);
        assert!((region.bottom - 0.75).abs() < 0.001);
    }

    #[test]
    fn image_regions_reject_missing_bounds() {
        assert!(parse_image_regions(br#"{"images":[]}"#).is_err());
        assert!(parse_image_regions(b"not json").is_err());
    }
}
