use crate::platform::android::is_android_content_uri;
#[cfg(target_os = "android")]
use crate::platform::android::{
    get_android_cached_lut_path, read_android_content_uri, resolve_android_content_uri_name,
};
use anyhow::anyhow;
use image::{DynamicImage, GenericImageView, Rgb, Rgb32FImage};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{File, copy, create_dir_all};
use std::io::{BufRead, BufReader, Cursor};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use walkdir::WalkDir;

use base64::{Engine as _, engine::general_purpose};
use mozjpeg_rs::{Encoder, Preset};
use serde_json::Value;
use tauri::{AppHandle, Manager, State, ipc::Channel};

use crate::app::state::AppState;
use crate::decode::as_shot::as_shot;
use crate::decode::baseline_exposure::BaselineOptions;
use crate::export::tasks::ensure_export_not_cancelled;
use crate::render::adjustment_utils::mark_baseline_exposure;
use crate::render::gpu::context::GpuContext;
use crate::render::gpu::output::process_and_get_dynamic_image;
use crate::render::gpu::processor::RenderRequest;
use crate::render::options::{RenderOptions, resolve_render_options_from_handle};
use crate::render::preview::prepare_preview_source;
use crate::render::source::RenderSource;
use crate::render::uniforms::{AllAdjustments, get_all_adjustments_from_json};

#[derive(Debug, Clone)]
pub struct Lut {
    pub size: u32,
    pub data: Vec<f32>,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
}

impl Lut {
    fn byte_size(&self) -> usize {
        self.data.len() * std::mem::size_of::<f32>()
    }

    fn texel(&self, r: usize, g: usize, b: usize) -> [f32; 3] {
        let size = self.size as usize;
        let i = ((b * size + g) * size + r) * 3;
        [self.data[i], self.data[i + 1], self.data[i + 2]]
    }

    pub fn domain_uniforms(&self) -> [[f32; 4]; 2] {
        [self.domain_min, self.domain_max].map(|[r, g, b]| [r, g, b, 0.0])
    }

    pub fn sample_tetrahedral(&self, rgb: [f32; 3]) -> [f32; 3] {
        let rgb = if self.domain_min == [0.0; 3] && self.domain_max == [1.0; 3] {
            rgb
        } else {
            std::array::from_fn(|c| {
                (rgb[c] - self.domain_min[c]) / (self.domain_max[c] - self.domain_min[c])
            })
        };
        self.sample_normalized(rgb)
    }

    fn sample_normalized(&self, rgb: [f32; 3]) -> [f32; 3] {
        let max = (self.size - 1) as f32;
        let mut base = [0usize; 3];
        let mut next = [0usize; 3];
        let mut f = [0f32; 3];
        for c in 0..3 {
            let scaled = rgb[c].clamp(0.0, 1.0) * max;
            let floor = scaled.floor();
            base[c] = floor as usize;
            next[c] = (base[c] + 1).min(self.size as usize - 1);
            f[c] = scaled - floor;
        }
        let at = |r: bool, g: bool, b: bool| {
            self.texel(
                if r { next[0] } else { base[0] },
                if g { next[1] } else { base[1] },
                if b { next[2] } else { base[2] },
            )
        };
        let (fr, fg, fb) = (f[0], f[1], f[2]);
        let c000 = at(false, false, false);
        let c111 = at(true, true, true);
        let (w, c1, c2) = if fr > fg {
            if fg > fb {
                (
                    [1.0 - fr, fr - fg, fg - fb, fb],
                    at(true, false, false),
                    at(true, true, false),
                )
            } else if fr > fb {
                (
                    [1.0 - fr, fr - fb, fb - fg, fg],
                    at(true, false, false),
                    at(true, false, true),
                )
            } else {
                (
                    [1.0 - fb, fb - fr, fr - fg, fg],
                    at(false, false, true),
                    at(true, false, true),
                )
            }
        } else if fb > fg {
            (
                [1.0 - fb, fb - fg, fg - fr, fr],
                at(false, false, true),
                at(false, true, true),
            )
        } else if fb > fr {
            (
                [1.0 - fg, fg - fb, fb - fr, fr],
                at(false, true, false),
                at(false, true, true),
            )
        } else {
            (
                [1.0 - fg, fg - fr, fr - fb, fb],
                at(false, true, false),
                at(true, true, false),
            )
        };
        std::array::from_fn(|c| c000[c] * w[0] + c1[c] * w[1] + c2[c] * w[2] + c111[c] * w[3])
    }

    fn resampled(&self, size: u32) -> Lut {
        if self.size <= size {
            return self.clone();
        }
        let step = 1.0 / (size - 1) as f32;
        let mut data = Vec::with_capacity((size * size * size * 3) as usize);
        for b in 0..size {
            for g in 0..size {
                for r in 0..size {
                    data.extend(self.sample_normalized([
                        r as f32 * step,
                        g as f32 * step,
                        b as f32 * step,
                    ]));
                }
            }
        }
        Lut {
            size,
            data,
            domain_min: self.domain_min,
            domain_max: self.domain_max,
        }
    }
}

pub const LUT_CACHE_BUDGET_BYTES: usize = 256 * 1024 * 1024;
pub const SWATCH_LUT_CACHE_BUDGET_BYTES: usize = 64 * 1024 * 1024;
const SWATCH_LUT_SIZE: u32 = 33;

pub struct LutCache {
    entries: HashMap<String, (Arc<Lut>, u64)>,
    loading: HashMap<String, Arc<Mutex<()>>>,
    clock: u64,
    bytes: usize,
    budget: usize,
}

impl LutCache {
    pub fn new(budget: usize) -> Self {
        Self {
            entries: HashMap::new(),
            loading: HashMap::new(),
            clock: 0,
            bytes: 0,
            budget,
        }
    }

    fn get(&mut self, path: &str) -> Option<Arc<Lut>> {
        self.clock += 1;
        let clock = self.clock;
        self.entries.get_mut(path).map(|(lut, last_used)| {
            *last_used = clock;
            lut.clone()
        })
    }

    fn peek(&self, path: &str) -> Option<Arc<Lut>> {
        self.entries.get(path).map(|(lut, _)| lut.clone())
    }

    fn insert(&mut self, path: String, lut: Arc<Lut>) {
        self.clock += 1;
        self.bytes += lut.byte_size();
        if let Some((old, _)) = self.entries.insert(path, (lut, self.clock)) {
            self.bytes -= old.byte_size();
        }
        while self.bytes > self.budget && self.entries.len() > 1 {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, last_used))| *last_used)
                .map(|(path, _)| path.clone())
            else {
                break;
            };
            if let Some((evicted, _)) = self.entries.remove(&oldest) {
                self.bytes -= evicted.byte_size();
            }
        }
    }

    fn remove(&mut self, path: &str) {
        if let Some((lut, _)) = self.entries.remove(path) {
            self.bytes -= lut.byte_size();
        }
    }

    fn insert_if_room(&mut self, path: &str, lut: Arc<Lut>) {
        if !self.entries.contains_key(path) && self.bytes + lut.byte_size() <= self.budget {
            self.insert(path.to_string(), lut);
        }
    }
}

fn get_or_load(
    cache: &Mutex<LutCache>,
    path: &str,
    load: impl FnOnce() -> Result<Lut, String>,
) -> Result<Arc<Lut>, String> {
    let gate = {
        let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(lut) = cache.get(path) {
            return Ok(lut);
        }
        cache.loading.entry(path.to_string()).or_default().clone()
    };
    let _loading = gate.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(lut) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(path) {
        return Ok(lut);
    }
    let result = load().map(Arc::new);
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    cache.loading.remove(path);
    if let Ok(lut) = &result {
        cache.insert(path.to_string(), lut.clone());
    }
    result
}

fn get_swatch_lut(state: &State<AppState>, path: &str) -> Result<Arc<Lut>, String> {
    get_or_load(&state.swatch_lut_cache, path, || {
        let cached = state
            .lut_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .peek(path);
        let full = match cached {
            Some(lut) => lut,
            None => {
                let lut = Arc::new(parse_lut_file(path).map_err(|e| e.to_string())?);
                state
                    .lut_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert_if_room(path, lut.clone());
                lut
            }
        };
        Ok(full.resampled(SWATCH_LUT_SIZE))
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LutEntry {
    pub name: String,
    pub path: String,
    pub is_built_in: bool,
    pub folder: Option<String>,
    /// The file's header says it takes a camera log in and gives the same log out (a look for log footage, such as the
    /// HDR-adapted V-Log looks), so it belongs in the log-in, log-out mode.
    pub log_to_log: bool,
}

/// Numbers read from a look's output, used to tag it (black and white, muted, warm, cool).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LutTraits {
    pub path: String,
    /// Mean spread between the largest and smallest channel over the middle of the cube.
    pub colourfulness: f32,
    /// Mean red minus blue along the grey axis: positive is a warm cast, negative a cool one.
    pub tint: f32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LutPreviewRequest {
    pub path: String,
    pub is_built_in: bool,
}

#[derive(Serialize)]
pub struct LutParseResult {
    pub size: u32,
}

#[derive(Serialize)]
pub struct LutPreview {
    pub path: String,
    pub thumb: Option<String>,
}

fn strip_verbatim(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s).to_string())
}

fn film_luts_dir(app_handle: &AppHandle) -> Option<PathBuf> {
    app_handle
        .path()
        .resolve("resources/film_luts", tauri::path::BaseDirectory::Resource)
        .ok()
        .map(|p| strip_verbatim(&p))
}

pub fn get_luts_dir(app_data_dir: &Path) -> anyhow::Result<PathBuf> {
    let luts_dir = app_data_dir.join("luts");
    if !luts_dir.exists() {
        create_dir_all(&luts_dir)?;
    }
    Ok(luts_dir)
}

/// A look works in V-Log on both sides when its header says so, or when its name ends in `_HDR` (the suffix of the
/// converted looks, whose headers may have been lost).
fn declares_log_in_log_out(path: &Path) -> bool {
    let named = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.to_ascii_lowercase().ends_with("_hdr"));
    named || header_declares_log_in_log_out(path)
}

fn header_declares_log_in_log_out(path: &Path) -> bool {
    use std::io::BufRead;
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    std::io::BufReader::new(file)
        .lines()
        .take(16)
        .map_while(Result::ok)
        .take_while(|line| {
            let line = line.trim_start();
            line.starts_with('#') || line.starts_with("TITLE") || line.is_empty()
        })
        .any(|line| {
            let line = line.to_lowercase();
            line.contains("log") && line.contains("input and output")
        })
}

pub fn lut_traits(lut: &Lut) -> (f32, f32) {
    let size = lut.size as usize;
    let at = |i: usize| ((i as f32 / 8.0) * (size - 1) as f32).round() as usize;
    let (mut chroma, mut count) = (0.0f32, 0u32);
    for b in 2..7 {
        for g in 2..7 {
            for r in 2..7 {
                let [x, y, z] = lut.texel(at(r), at(g), at(b));
                chroma += x.max(y).max(z) - x.min(y).min(z);
                count += 1;
            }
        }
    }
    let tint = (2..7)
        .map(|i| {
            let [r, _, b] = lut.texel(at(i), at(i), at(i));
            r - b
        })
        .sum::<f32>()
        / 5.0;
    (chroma / count.max(1) as f32, tint)
}

static TRAITS: std::sync::OnceLock<Mutex<HashMap<(String, u64), LutTraits>>> = std::sync::OnceLock::new();

/// Reads the colour character of each look from its numbers. Results are remembered per file and modification time, so only
/// new or changed looks are parsed again.
#[tauri::command]
pub fn describe_luts(paths: Vec<String>) -> Vec<LutTraits> {
    let cache = TRAITS.get_or_init(Default::default);
    paths
        .into_iter()
        .filter_map(|path| {
            let modified = std::fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            let key = (path.clone(), modified);
            if let Some(found) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
                return Some(found.clone());
            }
            let lut = parse_lut_file(&path).ok()?;
            if lut.size < 2 {
                return None;
            }
            let (colourfulness, tint) = lut_traits(&lut);
            let traits = LutTraits { path, colourfulness, tint };
            cache.lock().unwrap_or_else(|e| e.into_inner()).insert(key, traits.clone());
            Some(traits)
        })
        .collect()
}

pub fn list_luts_in_dir(dir: &Path, is_built_in: bool) -> anyhow::Result<Vec<LutEntry>> {
    let mut entries: Vec<LutEntry> = Vec::new();
    if !dir.exists() {
        return Ok(entries);
    }

    for entry in WalkDir::new(dir)
        .min_depth(1)
        .max_depth(6)
        .into_iter()
        .filter_map(Result::ok)
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let extension = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();

        let is_supported = matches!(
            extension.as_str(),
            "cube" | "3dl" | "png" | "jpg" | "jpeg" | "tiff"
        );

        if !is_supported {
            continue;
        }

        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("LUT")
            .to_string();

        let folder = path
            .parent()
            .and_then(|parent| parent.strip_prefix(dir).ok())
            .filter(|relative| !relative.as_os_str().is_empty())
            .map(|relative| relative.to_string_lossy().replace('\\', "/"));

        entries.push(LutEntry {
            name,
            path: strip_verbatim(path).to_string_lossy().into_owned(),
            is_built_in,
            folder,
            log_to_log: extension == "cube" && declares_log_in_log_out(path),
        });
    }

    entries.sort_by(|a, b| {
        a.folder
            .as_deref()
            .unwrap_or("")
            .to_lowercase()
            .cmp(&b.folder.as_deref().unwrap_or("").to_lowercase())
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(entries)
}

fn sanitize_lut_folder(folder: &str) -> anyhow::Result<PathBuf> {
    let mut relative = PathBuf::new();
    for component in folder.split(['/', '\\']) {
        let component = component.trim();
        if component.is_empty() || component == "." {
            continue;
        }
        if component == ".." || component.contains(':') {
            return Err(anyhow!("Invalid LUT folder name"));
        }
        relative.push(component);
    }
    if relative.as_os_str().is_empty() {
        return Err(anyhow!("Invalid LUT folder name"));
    }
    Ok(relative)
}

pub fn unique_destination(dir: &Path, stem: &str, extension: &str) -> PathBuf {
    let mut candidate = dir.join(format!("{}.{}", stem, extension));
    let mut suffix = 1;
    while candidate.exists() && suffix < 1000 {
        candidate = dir.join(format!("{} ({}).{}", stem, suffix, extension));
        suffix += 1;
    }
    candidate
}

pub fn import_luts_to_dir(
    dir: &Path,
    source_paths: &[String],
    folder: Option<&str>,
) -> anyhow::Result<Vec<LutEntry>> {
    let destination_dir = match folder {
        Some(folder) if !folder.trim().is_empty() => {
            let relative = sanitize_lut_folder(folder)?;
            let destination = dir.join(relative);
            create_dir_all(&destination)?;
            destination
        }
        _ => dir.to_path_buf(),
    };

    for source in source_paths {
        if let Err(error) = parse_lut_file(source) {
            log::warn!("Skipping invalid LUT '{}': {}", source, error);
            continue;
        }

        #[cfg(target_os = "android")]
        if is_android_content_uri(source) {
            if let Err(error) = import_android_lut(source) {
                log::error!("Failed to import LUT from '{}': {}", source, error);
            }
            continue;
        }

        let source_path = Path::new(source);
        let stem = source_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("LUT");
        let extension = source_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("cube")
            .to_lowercase();
        let destination = unique_destination(&destination_dir, stem, &extension);
        if let Err(error) = copy(source_path, &destination) {
            log::error!("Failed to copy LUT '{}': {}", source, error);
        }
    }
    list_luts_in_dir(dir, false)
}

#[cfg(target_os = "android")]
fn import_android_lut(source: &str) -> anyhow::Result<()> {
    let resolved_name = resolve_android_content_uri_name(source)
        .map_err(|e| anyhow!("Failed to resolve content URI: {}", e))?;
    let stem = Path::new(&resolved_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("LUT")
        .to_string();
    let extension = Path::new(&resolved_name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("cube")
        .to_lowercase();
    let bytes = read_android_content_uri(source)
        .map_err(|e| anyhow!("Failed to read content URI: {}", e))?;

    let cache_path = get_android_cached_lut_path(source, &extension)?;
    let cache_dir = cache_path
        .parent()
        .ok_or_else(|| anyhow!("Invalid cache path"))?
        .to_path_buf();
    let destination = unique_destination(&cache_dir, &stem, &extension);
    std::fs::write(&destination, &bytes)?;
    Ok(())
}

fn parse_cube(reader: impl BufRead) -> anyhow::Result<Lut> {
    let mut size: Option<u32> = None;
    let mut data: Vec<f32> = Vec::new();
    let mut line_num = 0;
    let mut domain_min = None;
    let mut domain_max = None;

    for line in reader.lines() {
        line_num += 1;
        let line = line?;
        let trimmed = line.split('#').next().unwrap_or_default().trim();

        if trimmed.is_empty() {
            continue;
        }

        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.is_empty() {
            continue;
        }

        match parts[0].to_uppercase().as_str() {
            "TITLE" => continue,
            "DOMAIN_MIN" | "DOMAIN_MAX" => {
                if parts.len() != 4 {
                    return Err(anyhow!(
                        "{} requires exactly three components on line {}",
                        parts[0],
                        line_num
                    ));
                }
                let mut values = [0.0; 3];
                for (value, part) in values.iter_mut().zip(&parts[1..]) {
                    *value = part
                        .parse::<f32>()
                        .map_err(|_| anyhow!("Invalid domain component on line {}", line_num))?;
                    if !value.is_finite() {
                        return Err(anyhow!("Non-finite domain component on line {}", line_num));
                    }
                }
                let target = if parts[0].eq_ignore_ascii_case("DOMAIN_MIN") {
                    &mut domain_min
                } else {
                    &mut domain_max
                };
                if target.replace(values).is_some() {
                    return Err(anyhow!(
                        "Duplicate {} header on line {}",
                        parts[0],
                        line_num
                    ));
                }
            }

            "LUT_3D_SIZE" => {
                if parts.len() < 2 {
                    return Err(anyhow!(
                        "Malformed LUT_3D_SIZE on line {}: '{}'",
                        line_num,
                        line
                    ));
                }
                size = Some(parts[1].parse().map_err(|e| {
                    anyhow!(
                        "Failed to parse LUT_3D_SIZE on line {}: '{}'. Error: {}",
                        line_num,
                        line,
                        e
                    )
                })?);
            }
            _ => {
                if size.is_some() {
                    if parts.len() < 3 {
                        return Err(anyhow!(
                            "Invalid data line on line {}: '{}'. Expected 3 float values, found {}",
                            line_num,
                            line,
                            parts.len()
                        ));
                    }
                    let r: f32 = parts[0].parse().map_err(|e| {
                        anyhow!(
                            "Failed to parse R value on line {}: '{}'. Error: {}",
                            line_num,
                            line,
                            e
                        )
                    })?;
                    let g: f32 = parts[1].parse().map_err(|e| {
                        anyhow!(
                            "Failed to parse G value on line {}: '{}'. Error: {}",
                            line_num,
                            line,
                            e
                        )
                    })?;
                    let b: f32 = parts[2].parse().map_err(|e| {
                        anyhow!(
                            "Failed to parse B value on line {}: '{}'. Error: {}",
                            line_num,
                            line,
                            e
                        )
                    })?;
                    data.push(r);
                    data.push(g);
                    data.push(b);
                }
            }
        }
    }

    let lut_size = size.ok_or(anyhow!("LUT_3D_SIZE not found in .cube file"))?;
    if lut_size < 2 {
        return Err(anyhow!("3D LUT size must be at least 2"));
    }
    let domain_min = domain_min.unwrap_or([0.0; 3]);
    let domain_max = domain_max.unwrap_or([1.0; 3]);
    for channel in 0..3 {
        let span = domain_max[channel] - domain_min[channel];
        if domain_min[channel] >= domain_max[channel]
            || !span.is_finite()
            || !(1.0 / span).is_finite()
        {
            return Err(anyhow!(
                "LUT domain bounds must be finite, strictly ordered and have a representable span (component {})",
                channel
            ));
        }
    }
    let expected_len = (lut_size as usize)
        .checked_pow(3)
        .and_then(|n| n.checked_mul(3))
        .ok_or_else(|| anyhow!("LUT size exceeds supported bounds"))?;
    if data.len() != expected_len {
        return Err(anyhow!(
            "LUT data size mismatch. Expected {} float values (for size {}), but found {}. The file may be corrupt or incomplete.",
            expected_len,
            lut_size,
            data.len()
        ));
    }

    Ok(Lut {
        size: lut_size,
        data,
        domain_min,
        domain_max,
    })
}

fn parse_3dl(reader: impl BufRead) -> anyhow::Result<Lut> {
    let mut data: Vec<f32> = Vec::new();

    for line in reader.lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() == 3 {
            let r: f32 = parts[0].parse()?;
            let g: f32 = parts[1].parse()?;
            let b: f32 = parts[2].parse()?;
            data.push(r);
            data.push(g);
            data.push(b);
        }
    }

    let total_values = data.len();
    if total_values == 0 {
        return Err(anyhow!("No data found in 3DL file"));
    }
    let num_entries = total_values / 3;
    let size = (num_entries as f64).cbrt().round() as u32;

    if size * size * size != num_entries as u32 {
        return Err(anyhow!(
            "Invalid 3DL LUT data size: the number of entries ({}) is not a perfect cube.",
            num_entries
        ));
    }

    Ok(Lut {
        size,
        data,
        domain_min: [0.0; 3],
        domain_max: [1.0; 3],
    })
}

fn parse_hald(image: DynamicImage) -> anyhow::Result<Lut> {
    let (width, height) = image.dimensions();
    if width != height {
        return Err(anyhow!(
            "HALD image must be square, but dimensions are {}x{}",
            width,
            height
        ));
    }

    let total_pixels = width * height;
    let size = (total_pixels as f64).cbrt().round() as u32;

    if size * size * size != total_pixels {
        return Err(anyhow!(
            "Invalid HALD image dimensions: total pixels ({}) is not a perfect cube.",
            total_pixels
        ));
    }

    let mut data = Vec::with_capacity((total_pixels * 3) as usize);
    let rgb_image = image.to_rgb8();

    for pixel in rgb_image.pixels() {
        data.push(pixel[0] as f32 / 255.0);
        data.push(pixel[1] as f32 / 255.0);
        data.push(pixel[2] as f32 / 255.0);
    }

    Ok(Lut {
        size,
        data,
        domain_min: [0.0; 3],
        domain_max: [1.0; 3],
    })
}

pub fn parse_lut_file(path_str: &str) -> anyhow::Result<Lut> {
    let normalized_path_str = path_str.strip_prefix(r"\\?\").unwrap_or(path_str);

    if normalized_path_str.starts_with(r"\\") || normalized_path_str.starts_with("//") {
        return Err(anyhow!("Network paths (UNC) are not allowed for LUTs"));
    }

    let path = std::path::Path::new(path_str);
    if path
        .components()
        .any(|component| component == std::path::Component::ParentDir)
    {
        return Err(anyhow!("Directory traversal (..) is not allowed"));
    }

    if let Some(std::path::Component::Prefix(prefix)) = path.components().next() {
        match prefix.kind() {
            std::path::Prefix::UNC(_, _)
            | std::path::Prefix::VerbatimUNC(_, _)
            | std::path::Prefix::DeviceNS(_) => {
                return Err(anyhow!("Device/UNC prefix paths are not allowed"));
            }
            _ => {}
        }
    }

    let (extension, bytes): (String, Option<Vec<u8>>) =
        if cfg!(target_os = "android") && is_android_content_uri(path_str) {
            #[cfg(target_os = "android")]
            {
                let resolved_name = resolve_android_content_uri_name(path_str)
                    .unwrap_or_else(|_| path_str.to_string());
                let ext = Path::new(&resolved_name)
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("cube")
                    .to_lowercase();
                let uri_bytes = read_android_content_uri(path_str).map_err(|e| anyhow!("{}", e))?;
                (ext, Some(uri_bytes))
            }
            #[cfg(not(target_os = "android"))]
            {
                (String::new(), None)
            }
        } else {
            let ext = Path::new(path_str)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_lowercase();
            (ext, None)
        };

    match extension.as_str() {
        "cube" => {
            if let Some(b) = bytes {
                parse_cube(BufReader::new(Cursor::new(b)))
            } else {
                let file = File::open(path_str)?;
                parse_cube(BufReader::new(file))
            }
        }
        "3dl" => {
            if let Some(b) = bytes {
                parse_3dl(BufReader::new(Cursor::new(b)))
            } else {
                let file = File::open(path_str)?;
                parse_3dl(BufReader::new(file))
            }
        }
        "png" | "jpg" | "jpeg" | "tiff" => {
            let img = if let Some(b) = bytes {
                image::load_from_memory(&b)?
            } else {
                image::open(path_str)?
            };
            parse_hald(img)
        }
        _ => Err(anyhow!("Unsupported LUT file format: {}", extension)),
    }
}

pub fn generate_identity_lut_image(size: u32) -> DynamicImage {
    let width = size;
    let height = size * size;
    let mut img = Rgb32FImage::new(width, height);

    for z in 0..size {
        for y in 0..size {
            for x in 0..size {
                let r = x as f32 / (size - 1) as f32;
                let g = y as f32 / (size - 1) as f32;
                let b = z as f32 / (size - 1) as f32;

                img.put_pixel(x, z * size + y, Rgb([r, g, b]));
            }
        }
    }

    DynamicImage::ImageRgb32F(img)
}

pub fn convert_image_to_cube_lut(image: &DynamicImage, size: u32) -> Result<Vec<u8>, String> {
    let f32_image = image.to_rgb32f();
    let mut out = String::new();

    out.push_str(&format!("LUT_3D_SIZE {}\n", size));
    out.push_str("DOMAIN_MIN 0.0 0.0 0.0\n");
    out.push_str("DOMAIN_MAX 1.0 1.0 1.0\n");

    for z in 0..size {
        for y in 0..size {
            for x in 0..size {
                let pixel = f32_image.get_pixel(x, z * size + y);
                out.push_str(&format!(
                    "{:.6} {:.6} {:.6}\n",
                    pixel[0].clamp(0.0, 1.0),
                    pixel[1].clamp(0.0, 1.0),
                    pixel[2].clamp(0.0, 1.0)
                ));
            }
        }
    }

    Ok(out.into_bytes())
}

pub fn get_or_load_lut(state: &State<AppState>, path: &str) -> Result<Arc<Lut>, String> {
    get_or_load(&state.lut_cache, path, || {
        parse_lut_file(path).map_err(|e| e.to_string())
    })
}

#[tauri::command]
pub fn list_luts(app_handle: AppHandle) -> Result<Vec<LutEntry>, String> {
    let mut all_luts = Vec::new();

    if let Some(resource_path) = film_luts_dir(&app_handle)
        && let Ok(built_in) = list_luts_in_dir(&resource_path, true)
    {
        all_luts.extend(built_in);
    }

    let data_dir = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?;
    let luts_dir = get_luts_dir(&data_dir).map_err(|e| e.to_string())?;

    #[cfg(target_os = "android")]
    {
        if let Ok(user_luts) = list_luts_in_dir(&luts_dir, false) {
            all_luts.extend(user_luts);
        }
        if let Ok(cached) = list_luts_in_cache() {
            all_luts.extend(cached);
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        if let Ok(user_luts) = list_luts_in_dir(&luts_dir, false) {
            all_luts.extend(user_luts);
        }
    }

    Ok(all_luts)
}

#[cfg(target_os = "android")]
fn get_lut_cache_dir() -> anyhow::Result<PathBuf> {
    let cache_path = get_android_cached_lut_path("_", "tmp")?;
    cache_path
        .parent()
        .ok_or_else(|| anyhow!("Invalid cache path"))
        .map(|p| p.to_path_buf())
}

#[cfg(target_os = "android")]
fn list_luts_in_cache() -> anyhow::Result<Vec<LutEntry>> {
    let cache_dir = get_lut_cache_dir()?;

    if !cache_dir.exists() {
        return Ok(Vec::new());
    }

    let mut entries: Vec<LutEntry> = Vec::new();
    for entry in std::fs::read_dir(&cache_dir)? {
        let path = entry?.path();
        let extension = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();

        let is_supported = matches!(
            extension.as_str(),
            "cube" | "3dl" | "png" | "jpg" | "jpeg" | "tiff"
        );

        if is_supported {
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("LUT")
                .to_string();
            entries.push(LutEntry {
                name,
                path: strip_verbatim(&path).to_string_lossy().into_owned(),
                is_built_in: false,
                folder: None,
            });
        }
    }
    entries.sort_by_key(|a| a.name.to_lowercase());
    Ok(entries)
}

#[tauri::command]
pub fn import_luts(
    app_handle: AppHandle,
    source_paths: Vec<String>,
    folder: Option<String>,
) -> Result<Vec<LutEntry>, String> {
    let data_dir = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?;
    let luts_dir = get_luts_dir(&data_dir).map_err(|e| e.to_string())?;
    import_luts_to_dir(&luts_dir, &source_paths, folder.as_deref()).map_err(|e| e.to_string())?;

    list_luts(app_handle)
}

/// Moves LUT files already in the library into `folder` (the library root for `None`). Paths outside the library are
/// refused. Returns (old path, new path) for every file moved, so callers can follow favourites and the current look.
pub fn move_luts_in_dir(
    dir: &Path,
    paths: &[String],
    folder: Option<&str>,
) -> anyhow::Result<Vec<(String, String)>> {
    // compare real locations, so `..` segments and letter case cannot slip a path past the library check
    let root = std::fs::canonicalize(dir).map(|p| strip_verbatim(&p)).unwrap_or_else(|_| strip_verbatim(dir));
    let destination_dir = match folder {
        Some(folder) if !folder.trim().is_empty() => root.join(sanitize_lut_folder(folder)?),
        _ => root.clone(),
    };
    let mut moved = Vec::new();
    for path in paths {
        let source = std::fs::canonicalize(path)
            .map(|p| strip_verbatim(&p))
            .map_err(|_| anyhow!("'{}' is not a LUT in the library", path))?;
        if !source.starts_with(&root) || !source.is_file() {
            return Err(anyhow!("'{}' is not a LUT in the library", path));
        }
        if source.parent() == Some(destination_dir.as_path()) {
            continue;
        }
        create_dir_all(&destination_dir)?;
        let stem = source.file_stem().and_then(|s| s.to_str()).unwrap_or("LUT");
        let extension = source.extension().and_then(|s| s.to_str()).unwrap_or("cube");
        let target = unique_destination(&destination_dir, stem, extension);
        std::fs::rename(&source, &target)?;
        // drop folders the move left empty (never the library root)
        let mut parent = source.parent().map(Path::to_path_buf);
        while let Some(folder) = parent {
            if folder == root || !folder.starts_with(&root) || std::fs::remove_dir(&folder).is_err() {
                break;
            }
            parent = folder.parent().map(Path::to_path_buf);
        }
        moved.push((path.clone(), target.to_string_lossy().to_string()));
    }
    Ok(moved)
}

#[derive(serde::Serialize)]
pub struct MovedLuts {
    pub moved: Vec<(String, String)>,
    pub entries: Vec<LutEntry>,
}

#[tauri::command]
pub fn move_luts(
    app_handle: AppHandle,
    paths: Vec<String>,
    folder: Option<String>,
) -> Result<MovedLuts, String> {
    let data_dir = app_handle.path().app_data_dir().map_err(|e| e.to_string())?;
    let luts_dir = get_luts_dir(&data_dir).map_err(|e| e.to_string())?;
    let moved = move_luts_in_dir(&luts_dir, &paths, folder.as_deref()).map_err(|e| e.to_string())?;
    let state = app_handle.state::<AppState>();
    for cache in [&state.lut_cache, &state.swatch_lut_cache] {
        let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        for (from, _) in &moved {
            cache.remove(from);
        }
    }
    Ok(MovedLuts { moved, entries: list_luts(app_handle)? })
}

#[cfg(test)]
mod move_tests {
    use super::*;

    #[test]
    fn moves_between_folders_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("a.cube"), "x").unwrap();
        std::fs::create_dir(root.join("old")).unwrap();
        std::fs::write(root.join("old").join("b.cube"), "x").unwrap();
        std::fs::write(root.join("old").join("a.cube"), "y").unwrap();
        let a = root.join("a.cube").to_string_lossy().to_string();
        let ob = root.join("old").join("b.cube").to_string_lossy().to_string();
        let oa = root.join("old").join("a.cube").to_string_lossy().to_string();

        let moved = move_luts_in_dir(root, &[a, ob.clone()], Some("Film/Warm")).unwrap();
        assert_eq!(moved.len(), 2);
        assert!(root.join("Film").join("Warm").join("a.cube").is_file());
        assert!(root.join("Film").join("Warm").join("b.cube").is_file());
        assert!(root.join("old").join("a.cube").is_file(), "untouched file stays");

        // a name clash gets a suffix, and emptied folders are removed
        let moved = move_luts_in_dir(root, &[oa], Some("Film/Warm")).unwrap();
        assert!(moved[0].1.contains("a (1).cube"));
        assert!(!root.join("old").exists());

        // back to the root; outside paths and traversal are refused
        move_luts_in_dir(root, &[root.join("Film").join("Warm").join("b.cube").to_string_lossy().to_string()], None).unwrap();
        assert!(root.join("b.cube").is_file());
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("c.cube"), "x").unwrap();
        assert!(move_luts_in_dir(root, &[outside.path().join("c.cube").to_string_lossy().to_string()], None).is_err());
        assert!(move_luts_in_dir(root, &[], Some("../escape")).is_err());
        // a source that leaves the library through `..` is refused too
        let sneaky = root.join("..").join(outside.path().file_name().unwrap()).join("c.cube");
        assert!(move_luts_in_dir(root, &[sneaky.to_string_lossy().to_string()], None).is_err());
    }
}

#[tauri::command]
pub fn open_luts_folder(app_handle: AppHandle) -> Result<(), String> {
    let data_dir = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?;
    let luts_dir = get_luts_dir(&data_dir).map_err(|e| e.to_string())?;
    let luts_dir_str = luts_dir.to_string_lossy().to_string();

    #[cfg(target_os = "windows")]
    {
        Command::new("explorer")
            .arg(&luts_dir_str)
            .spawn()
            .map_err(|e| e.to_string())?;
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(&luts_dir_str)
            .spawn()
            .map_err(|e| e.to_string())?;
    }

    #[cfg(target_os = "linux")]
    {
        Command::new("xdg-open")
            .arg(&luts_dir_str)
            .spawn()
            .map_err(|e| e.to_string())?;
    }

    Ok(())
}

#[tauri::command]
pub fn remove_lut(app_handle: AppHandle, path: String) -> Result<Vec<LutEntry>, String> {
    let data_dir = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?;
    let luts_dir = strip_verbatim(&get_luts_dir(&data_dir).map_err(|e| e.to_string())?);
    let target_path = strip_verbatim(Path::new(&path));

    if let Some(resource_path) = film_luts_dir(&app_handle)
        && target_path.starts_with(&resource_path)
    {
        return Err("Cannot delete built-in film emulations".to_string());
    }

    #[cfg(target_os = "android")]
    {
        let cache_dir = strip_verbatim(&get_lut_cache_dir().map_err(|e| e.to_string())?);
        if !target_path.starts_with(&luts_dir) && !target_path.starts_with(&cache_dir) {
            return Err(
                "Access denied: Cannot remove files outside the user LUT directory".to_string(),
            );
        }
    }
    #[cfg(not(target_os = "android"))]
    if !target_path.starts_with(&luts_dir) {
        return Err(
            "Access denied: Cannot remove files outside the user LUT directory".to_string(),
        );
    }

    if target_path.exists() {
        std::fs::remove_file(&target_path).map_err(|e| e.to_string())?;
    } else {
        return Err("LUT file not found".to_string());
    }
    let state = app_handle.state::<AppState>();
    for cache in [&state.lut_cache, &state.swatch_lut_cache] {
        cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&path);
    }

    list_luts(app_handle)
}

fn render_lut_swatch(
    context: &crate::render::gpu::context::GpuContext,
    state: &State<AppState>,
    source: &crate::render::source::RenderSource,
    adjustments: AllAdjustments,
    lut_path: &str,
) -> Option<String> {
    let lut = get_swatch_lut(state, lut_path).ok()?;
    let processed = process_and_get_dynamic_image(
        context,
        state,
        source,
        RenderRequest {
            adjustments,
            mask_bitmaps: &[],
            mask_cache_key: None,
            lut: Some(lut),
            roi: None,
            hsl_probe: false,
            motion_blur: Default::default(),
        },
        "generate_lut_previews",
    )
    .ok()?;

    let rgb = processed.to_rgb8();
    let (width, height) = rgb.dimensions();
    let bytes = Encoder::new(Preset::BaselineFastest)
        .quality(80)
        .encode_rgb(&rgb.into_vec(), width, height)
        .ok()?;
    Some(format!(
        "data:image/jpeg;base64,{}",
        general_purpose::STANDARD.encode(&bytes)
    ))
}

static LUT_PREVIEW_RUN: AtomicU64 = AtomicU64::new(0);

#[tauri::command]
pub async fn generate_lut_previews(
    luts: Vec<LutPreviewRequest>,
    size: u32,
    on_preview: Channel<LutPreview>,
    app_handle: AppHandle,
) -> Result<(), String> {
    let run = LUT_PREVIEW_RUN.fetch_add(1, Ordering::SeqCst) + 1;
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_handle.state::<AppState>();
        let context = crate::render::gpu::context::get_or_init_gpu_context(&state, &app_handle)?;
        let loaded_image = state
            .original_image
            .lock()
            .unwrap()
            .clone()
            .ok_or("No original image loaded for LUT previews")?;
        let is_raw = loaded_image.is_raw;
        let generation = state.load_image_generation.load(Ordering::SeqCst);

        let base_json = serde_json::json!({});
        let preview =
            prepare_preview_source(&state, &context, &loaded_image, &base_json, size, None)?;
        let source = preview.render_source(&base_json);

        let render = resolve_render_options_from_handle(&app_handle, is_raw);

        for request in luts {
            if LUT_PREVIEW_RUN.load(Ordering::SeqCst) != run
                || state.load_image_generation.load(Ordering::SeqCst) != generation
            {
                return Err("LUT previews cancelled".to_string());
            }
            let mut swatch_lut_json = serde_json::json!({
                "lutPath": "preview",
                "lutIntensity": 100,
                "lutIsSceneReferred": request.is_built_in,
                "sectionVisibility": { "effects": true }
            });
            mark_baseline_exposure(&mut swatch_lut_json);
            let swatch_adjustments = get_all_adjustments_from_json(
                &swatch_lut_json,
                is_raw,
                loaded_image.as_shot,
                render,
            );

            let thumb =
                render_lut_swatch(&context, &state, &source, swatch_adjustments, &request.path);
            on_preview
                .send(LutPreview {
                    path: request.path,
                    thumb,
                })
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn load_and_parse_lut(
    path: String,
    app_handle: AppHandle,
) -> Result<LutParseResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_handle.state::<AppState>();
        let lut = get_or_load_lut(&state, &path)?;
        Ok(LutParseResult { size: lut.size })
    })
    .await
    .map_err(|e| e.to_string())?
}

pub fn export_adjustments_as_lut(
    js_adjustments: &Value,
    source_path_str: &str,
    context: &Arc<GpuContext>,
    state: &tauri::State<AppState>,
    app_handle: &tauri::AppHandle,
    cancellation_token: &AtomicBool,
) -> Result<Vec<u8>, String> {
    ensure_export_not_cancelled(cancellation_token)?;
    let lut_size = 33;
    let identity_image = generate_identity_lut_image(lut_size);

    let render = RenderOptions {
        baseline: BaselineOptions::default(),
        ..resolve_render_options_from_handle(app_handle, false)
    };
    let mut all_adjustments =
        get_all_adjustments_from_json(js_adjustments, false, as_shot(source_path_str), render);

    all_adjustments.global.show_clipping = 0;
    all_adjustments.global.vignette_amount = 0.0;
    all_adjustments.global.grain_amount = 0.0;
    all_adjustments.global.grain_softness = 0.0;
    all_adjustments.global.sharpness = 0.0;
    all_adjustments.global.clarity = 0.0;
    all_adjustments.global.dehaze = 0.0;
    all_adjustments.global.structure = 0.0;
    all_adjustments.global.centré = 0.0;
    all_adjustments.global.glow_amount = 0.0;
    all_adjustments.global.pixelate = 0.0;
    all_adjustments.global.halation_amount = 0.0;
    all_adjustments.global.flare_amount = 0.0;
    all_adjustments.global.luma_noise_reduction = 0.0;
    all_adjustments.global.color_noise_reduction = 0.0;
    all_adjustments.global.chromatic_aberration_red_cyan = 0.0;
    all_adjustments.global.chromatic_aberration_blue_yellow = 0.0;

    let lut_path = js_adjustments["lutPath"].as_str();
    let lut = lut_path.and_then(|p| get_or_load_lut(state, p).ok());
    let processed_lut = process_and_get_dynamic_image(
        context,
        state,
        &RenderSource::plain(&identity_image),
        RenderRequest {
            adjustments: all_adjustments,
            mask_bitmaps: &[],
            mask_cache_key: None,
            lut,
            roi: None,
            hsl_probe: false,
            motion_blur: Default::default(),
        },
        "export_lut",
    )?;
    ensure_export_not_cancelled(cancellation_token)?;

    let cube_lut = convert_image_to_cube_lut(&processed_lut, lut_size)?;
    ensure_export_not_cancelled(cancellation_token)?;
    Ok(cube_lut)
}

#[cfg(test)]
mod header_tests {
    use super::*;

    #[test]
    fn log_in_log_out_header_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let hdr = dir.path().join("hdr.cube");
        std::fs::write(&hdr, "TITLE \"x\"
# HDR adaptation; input AND output: Panasonic V-Log / V-Gamut (code values 0-1).
LUT_3D_SIZE 2
").unwrap();
        let sdr = dir.path().join("sdr.cube");
        std::fs::write(&sdr, "TITLE \"x\"
# some SDR look
LUT_3D_SIZE 2
").unwrap();
        assert!(header_declares_log_in_log_out(&hdr));
        assert!(!header_declares_log_in_log_out(&sdr));
    }

    #[test]
    fn hdr_suffix_marks_a_look_without_a_header() {
        let dir = tempfile::tempdir().unwrap();
        let named = dir.path().join("Look_HDR.cube");
        let plain = dir.path().join("Look.cube");
        write_cube(&named, |r, g, b| [r, g, b]);
        write_cube(&plain, |r, g, b| [r, g, b]);
        // strip the header comment from both: only the name can tell them apart
        for path in [&named, &plain] {
            let text = std::fs::read_to_string(path).unwrap().replace("# V-Log input and output
", "");
            std::fs::write(path, text).unwrap();
        }
        assert!(declares_log_in_log_out(&named));
        assert!(!declares_log_in_log_out(&plain));
    }

    fn write_cube(path: &Path, map: impl Fn(f32, f32, f32) -> [f32; 3]) {
        let n = 9;
        let mut text = format!("# V-Log input and output
LUT_3D_SIZE {n}
");
        for b in 0..n {
            for g in 0..n {
                for r in 0..n {
                    let [x, y, z] = map(r as f32 / (n - 1) as f32, g as f32 / (n - 1) as f32, b as f32 / (n - 1) as f32);
                    text.push_str(&format!("{x:.6} {y:.6} {z:.6}
"));
                }
            }
        }
        std::fs::write(path, text).unwrap();
    }

    /// A monochrome look reads as colourless and a strongly toned one does not.
    #[test]
    fn traits_tell_monochrome_from_colour() {
        let dir = tempfile::tempdir().unwrap();
        let mono = dir.path().join("mono.cube");
        let teal = dir.path().join("teal.cube");
        write_cube(&mono, |r, g, b| {
            let l = (r + g + b) / 3.0;
            [l, l, l]
        });
        write_cube(&teal, |r, g, b| {
            let l = (r + g + b) / 3.0;
            [l * 0.7, l + 0.1 * (g - l), l * 1.25 + 0.2 * (b - l)]
        });
        let (mono_colour, _) = lut_traits(&parse_lut_file(mono.to_str().unwrap()).unwrap());
        let (teal_colour, teal_tint) = lut_traits(&parse_lut_file(teal.to_str().unwrap()).unwrap());
        println!("mono {mono_colour:.3}, teal {teal_colour:.3} tint {teal_tint:.3}");
        assert!(mono_colour < 0.06, "monochrome colourfulness {mono_colour}");
        assert!(teal_colour > mono_colour + 0.05, "teal {teal_colour} vs mono {mono_colour}");
    }
}
