//! Renders synthetic patches through the real main shader on a GPU and compares them, so the log-to-log look branch is
//! executed rather than only read. Every comparison goes through the same pipeline and tone mapper on both sides, so no
//! tone-map model is needed: a V-Log look that adds one stop must equal the same picture rendered with its light doubled
//! and no look, at 0, 50 and 100 % intensity. Skips quietly when no GPU adapter is available.
//! Reference maths: tools/parity/vlog_pq_reference.py (Panasonic V-Log).
use crate::adjustments::lut_processing::Lut;
use crate::app::settings::AppSettings;
use crate::app::state::GpuImageEntry;
use crate::decode::as_shot::AsShot;
use crate::render::gpu::compute::upload_image;
use crate::render::gpu::context::GpuContext;
use crate::render::gpu::processor::{
    GpuProcessor, GuidedNeeds, RenderOutputPrecision, RenderRequest, RenderedPixels,
};
use crate::render::options::resolve_render_options;
use crate::render::uniforms::get_all_adjustments_from_json;
use image::{DynamicImage, ImageBuffer, Rgb};
use std::sync::Arc;

const SIZE: u32 = 32;

fn vlog_encode(x: f64) -> f64 {
    if x < 0.01 {
        5.6 * x + 0.125
    } else {
        0.241514 * (x + 0.00873).log10() + 0.598206
    }
}

fn vlog_decode(v: f64) -> f64 {
    if v < 0.181 {
        (v - 0.125) / 5.6
    } else {
        10f64.powf((v - 0.598206) / 0.241514) - 0.00873
    }
}

/// A cube in V-Gamut / V-Log code values that adds `stops` of exposure to scene light, [blue][green][red][rgb].
fn exposure_cube(size: u32, stops: f64) -> Lut {
    let gain = 2f64.powf(stops);
    let mut data = Vec::with_capacity((size * size * size * 3) as usize);
    let max = (size - 1) as f64;
    for b in 0..size {
        for g in 0..size {
            for r in 0..size {
                for code in [r, g, b] {
                    data.push(
                        vlog_encode(vlog_decode(code as f64 / max) * gain).clamp(0.0, 1.0) as f32,
                    );
                }
            }
        }
    }
    Lut {
        size,
        data,
        domain_min: [0.0; 3],
        domain_max: [1.0; 3],
    }
}

fn context() -> Option<GpuContext> {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    descriptor.backends = if cfg!(windows) {
        wgpu::Backends::DX12
    } else if cfg!(target_os = "macos") {
        wgpu::Backends::METAL
    } else {
        wgpu::Backends::VULKAN
    };
    let instance = wgpu::Instance::new(descriptor);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .ok()?;
    let info = adapter.get_info();
    let mut required_features = wgpu::Features::empty();
    if adapter
        .features()
        .contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
    {
        required_features |= wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
    }
    let limits = adapter.limits();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("Parity Device"),
        required_features,
        required_limits: limits.clone(),
        experimental_features: wgpu::ExperimentalFeatures::default(),
        memory_hints: wgpu::MemoryHints::Performance,
        trace: wgpu::Trace::Off,
        default_queue: wgpu::QueueDescriptor::default(),
    }))
    .ok()?;
    Some(GpuContext {
        instance,
        adapter,
        device: Arc::new(device),
        queue: Arc::new(queue),
        limits,
        backend: info.backend,
        display: Default::default(),
        viewer_display: Default::default(),
        pipelines: Default::default(),
        compute: Default::default(),
        motion_blur: Default::default(),
    })
}

fn srgb_encode(linear: f32) -> f32 {
    if linear <= 0.0031308 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
}

/// Patches: a grey ramp plus mild colours that stay inside V-Gamut after the matrix, so the look never meets a gamut
/// clip. `scale` multiplies the light. A float image is read as working-space primaries with an sRGB transfer (the plain
/// render maps input to output unchanged), so the light is scaled in linear and then encoded: that is what makes "double the light" mean one stop.
fn patches(scale: f32) -> DynamicImage {
    let mut buffer = ImageBuffer::<Rgb<f32>, Vec<f32>>::new(SIZE, SIZE);
    for (i, pixel) in buffer.pixels_mut().enumerate() {
        let level = 0.01 + 0.45 * (i as f32 / (SIZE * SIZE) as f32);
        let tint = [
            (i % 7) as f32 * 0.02,
            (i % 5) as f32 * 0.015,
            (i % 3) as f32 * 0.025,
        ];
        *pixel = Rgb([
            srgb_encode(level * (1.0 + tint[0]) * scale),
            srgb_encode(level * (1.0 + tint[1]) * scale),
            srgb_encode(level * (1.0 + tint[2]) * scale),
        ]);
    }
    DynamicImage::ImageRgb32F(buffer)
}

fn render(
    context: &GpuContext,
    image: &DynamicImage,
    adjustments: &serde_json::Value,
    lut: Option<Arc<Lut>>,
) -> Vec<u8> {
    let options = resolve_render_options(&AppSettings::default(), false);
    match render_with(context, image, adjustments, lut, options, RenderOutputPrecision::EightBit) {
        RenderedPixels::U8(pixels) => pixels,
        RenderedPixels::U16(_) => panic!("expected 8-bit output"),
    }
}

fn render_with(
    context: &GpuContext,
    image: &DynamicImage,
    adjustments: &serde_json::Value,
    lut: Option<Arc<Lut>>,
    render_options: crate::render::options::RenderOptions,
    precision: RenderOutputPrecision,
) -> RenderedPixels {
    let processor = GpuProcessor::new(context.clone(), 256, 256).expect("processor");
    let slot = upload_image(context, image);
    let (width, height) = (slot.size.0, slot.size.1);
    let none = GuidedNeeds {
        sharpen: false,
        dehaze: false,
    };
    let guided = processor.build_guided_coeffs(&slot.view, width, height, 0, false, none);
    let entry = GpuImageEntry {
        id: 1,
        texture: slot.texture.clone(),
        texture_view: slot.view.clone(),
        gf_coeffs_view: guided.coeffs,
        tone_base_view: guided.tone_base,
        haze_view: guided.haze,
        airlight_view: guided.airlight,
        is_raw: 0,
        footage: false,
        needs: none,
        width,
        height,
        scale: 1.0,
        transform_key: 0,
        source_identity: 0,
        noise_key: 0,
    };
    let all = get_all_adjustments_from_json(adjustments, false, AsShot::reference(), render_options);
    let mask = processor.mask_view(&[], width, height, None);
    let request = RenderRequest {
        adjustments: all,
        mask_bitmaps: &[],
        mask_cache_key: None,
        lut,
        roi: None,
        hsl_probe: false,
        motion_blur: Default::default(),
    };
    processor
        .run(&entry, &mask, request, false, precision)
        .expect("render")
        .0
}

fn worst_difference(a: &[u8], b: &[u8]) -> u8 {
    a.iter()
        .zip(b)
        .map(|(x, y)| x.abs_diff(*y))
        .max()
        .unwrap_or(0)
}

#[test]
fn log_to_log_look_equals_the_same_exposure_applied_to_the_picture() {
    let Some(context) = context() else {
        assert!(
            std::env::var_os("RAPIDRAW_REQUIRE_GPU").is_none(),
            "no GPU adapter, but RAPIDRAW_REQUIRE_GPU is set"
        );
        println!("skipped: no GPU adapter");
        return;
    };
    let plain = serde_json::json!({ "sectionVisibility": { "effects": true } });
    let look = |intensity: u32| {
        serde_json::json!({
            "lutPath": "parity",
            "lutIntensity": intensity,
            "lutLogToLog": true,
            "sectionVisibility": { "effects": true }
        })
    };
    let cube = Arc::new(exposure_cube(65, 1.0));
    let base = patches(1.0);
    let reference = render(&context, &base, &plain, None);

    // sanity: the renderer reacts to light at all, so a pass is not two identical flat images
    let doubled = render(&context, &patches(2.0), &plain, None);
    assert!(
        worst_difference(&reference, &doubled) > 20,
        "doubling the light changed nothing"
    );

    // 0 % intensity skips the look: identical to no look
    let zero = render(&context, &base, &look(0), Some(cube.clone()));
    assert_eq!(
        worst_difference(&reference, &zero),
        0,
        "0 % intensity must not change the picture"
    );

    // 100 %: the look adds one stop, so it equals the picture with double the light
    let full = render(&context, &base, &look(100), Some(cube.clone()));
    let error = worst_difference(&full, &doubled);
    println!("100 % log-to-log versus doubled light: worst difference {error} of 255");
    assert!(error <= 3, "100 % look differs from doubled light by {error}");

    // 50 %: scene-linear mix, one and a half times the light
    let half = render(&context, &base, &look(50), Some(cube));
    let one_and_half = render(&context, &patches(1.5), &plain, None);
    let error = worst_difference(&half, &one_and_half);
    println!("50 % log-to-log versus 1.5x light: worst difference {error} of 255");
    assert!(error <= 3, "50 % look differs from 1.5x light by {error}");
}

/// A cube that adds one stop to the red channel of V-Gamut only: [blue][green][red][rgb].
fn red_boost_cube(size: u32) -> Lut {
    let mut data = Vec::with_capacity((size * size * size * 3) as usize);
    let max = (size - 1) as f64;
    for b in 0..size {
        for g in 0..size {
            for r in 0..size {
                for (channel, code) in [r, g, b].into_iter().enumerate() {
                    let gain = if channel == 0 { 2.0 } else { 1.0 };
                    data.push(vlog_encode(vlog_decode(code as f64 / max) * gain).clamp(0.0, 1.0) as f32);
                }
            }
        }
    }
    Lut {
        size,
        data,
        domain_min: [0.0; 3],
        domain_max: [1.0; 3],
    }
}

fn srgb_decode(encoded: f32) -> f32 {
    if encoded <= 0.04045 {
        encoded / 12.92
    } else {
        ((encoded + 0.055) / 1.055).powf(2.4)
    }
}

/// The colour check: the look is applied in V-Gamut, so its result in the working space is
/// M^-1 diag(2,1,1) M c. The expected picture is built on the CPU with the independent V-Gamut matrix from the parity
/// fixture (written from Panasonic's primaries), then rendered without a look; both go through the same pipeline.
#[test]
fn colour_look_goes_through_v_gamut() {
    check_vgamut_look(red_boost_cube(65), |s| [s[0] * 2.0, s[1], s[2]]);
}

/// A cube that rotates the channels (out = g, b, r) mixes channels, which a per-channel gain cannot expose: wrong cube
/// axis order, a transposed matrix or a swapped sampling coordinate all show up here. The V-Log curve is the same for every
/// channel, so the result in scene light is the same rotation.
#[test]
fn channel_rotation_look_goes_through_v_gamut() {
    check_vgamut_look(rotation_cube(33), |s| [s[1], s[2], s[0]]);
}

fn rotation_cube(size: u32) -> Lut {
    let mut data = Vec::with_capacity((size * size * size * 3) as usize);
    let max = (size - 1) as f32;
    for b in 0..size {
        for g in 0..size {
            for r in 0..size {
                data.extend([g as f32 / max, b as f32 / max, r as f32 / max]);
            }
        }
    }
    Lut { size, data, domain_min: [0.0; 3], domain_max: [1.0; 3] }
}

fn check_vgamut_look(cube: Lut, scene_look: impl Fn([f64; 3]) -> [f64; 3]) {
    let Some(context) = context() else {
        assert!(
            std::env::var_os("RAPIDRAW_REQUIRE_GPU").is_none(),
            "no GPU adapter, but RAPIDRAW_REQUIRE_GPU is set"
        );
        println!("skipped: no GPU adapter");
        return;
    };
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/vlog_parity.json")).unwrap();
    let rows: Vec<Vec<f64>> = fixture["vgamut_to_rec2020"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row.as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect())
        .collect();
    // vgamut_to_rec2020 is the reference matrix M^-1 (V-Gamut to working); its inverse is M
    let to_working = glam::DMat3::from_cols_array(&[
        rows[0][0], rows[1][0], rows[2][0], rows[0][1], rows[1][1], rows[2][1], rows[0][2], rows[1][2], rows[2][2],
    ]);
    let to_vgamut = to_working.inverse();

    let base = patches(1.0);
    let mut expected = ImageBuffer::<Rgb<f32>, Vec<f32>>::new(SIZE, SIZE);
    for (pixel, source) in expected.pixels_mut().zip(base.to_rgb32f().pixels()) {
        let linear = glam::Vec3::new(srgb_decode(source[0]), srgb_decode(source[1]), srgb_decode(source[2]));
        let working = linear;
        let scene = to_vgamut * glam::DVec3::new(working.x as f64, working.y as f64, working.z as f64);
        let out = scene_look([scene.x, scene.y, scene.z]);
        let graded = to_working * glam::DVec3::new(out[0], out[1], out[2]);
        let back = glam::Vec3::new(graded.x as f32, graded.y as f32, graded.z as f32);
        *pixel = Rgb([srgb_encode(back.x), srgb_encode(back.y), srgb_encode(back.z)]);
    }
    let plain = serde_json::json!({ "sectionVisibility": { "effects": true } });
    let look = serde_json::json!({
        "lutPath": "parity", "lutIntensity": 100, "lutLogToLog": true, "sectionVisibility": { "effects": true }
    });
    let want = render(&context, &DynamicImage::ImageRgb32F(expected), &plain, None);
    let got = render(&context, &base, &look, Some(Arc::new(cube)));
    let error = worst_difference(&got, &want);
    println!("look versus the reference V-Gamut chain: worst difference {error} of 255");
    // the red boost must actually change the picture, so a pass is not two identical images
    let untouched = render(&context, &base, &plain, None);
    assert!(worst_difference(&untouched, &want) > 8, "the look changed nothing");
    assert!(error <= 3, "V-Gamut chain differs from the reference by {error}");
}

/// The export's PQ stage (`vd_encode_hdr`, the shader that runs on every exported HDR frame) against the fixture's ST 2084
/// points, which the independent Python reference computed. A grey patch of `nits / 203` linear light (1.0 is reference
/// white) in Rec.2020 must come out at the fixture's PQ value.
#[test]
fn export_pq_stage_matches_the_st2084_fixture() {
    use crate::render::color_space::OutputColorSpace;
    use crate::video::gpu::{encode_hdr, slot_image};
    let Some(context) = context() else {
        assert!(
            std::env::var_os("RAPIDRAW_REQUIRE_GPU").is_none(),
            "no GPU adapter, but RAPIDRAW_REQUIRE_GPU is set"
        );
        println!("skipped: no GPU adapter");
        return;
    };
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/vlog_parity.json")).unwrap();
    let points: Vec<(f64, f64)> = fixture["pq"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["nits"].as_f64().unwrap(), p["pq"].as_f64().unwrap()))
        .collect();
    let curve = OutputColorSpace::Rec2020.curve();
    let mut buffer = ImageBuffer::<Rgb<f32>, Vec<f32>>::new(points.len() as u32, 1);
    for ((x, _, pixel), (nits, _)) in buffer.enumerate_pixels_mut().zip(&points) {
        let _ = x;
        let encoded = curve.encode((*nits / 203.0) as f32);
        *pixel = Rgb([encoded, encoded, encoded]);
    }
    let slot = upload_image(&context, &DynamicImage::ImageRgb32F(buffer));
    let encoded = crate::render::gpu::compute::encode(&context, |enc| {
        encode_hdr(enc, &slot, OutputColorSpace::Rec2020, true).detach()
    })
    .expect("encode");
    let image = slot_image(&context, &encoded).expect("read back").to_rgb32f();
    for (i, (nits, want)) in points.iter().enumerate() {
        let got = image.get_pixel(i as u32, 0);
        for channel in 0..3 {
            let error = (got[channel] as f64 - want).abs();
            println!("{nits} nits: shader PQ {} fixture {want:.5}", got[channel]);
            assert!(error < 0.004, "{nits} nits channel {channel}: shader {} vs fixture {want}", got[channel]);
        }
    }
}

/// The video decode stage (`vd_to_working`, which every project and clip frame goes through) for V-Log footage, against the
/// fixture: grey frames at the fixture's 10-bit codes in both range flags must come out as the reference's linear light.
/// A black or washed-out preview shows up here.
#[test]
fn video_frames_decode_v_log_to_the_reference() {
    use crate::video::camera_log::{CameraInput, CameraLog};
    use crate::video::ffmpeg::VideoColor;
    use crate::video::gpu::{convert, slot_image};
    let Some(context) = context() else {
        assert!(
            std::env::var_os("RAPIDRAW_REQUIRE_GPU").is_none(),
            "no GPU adapter, but RAPIDRAW_REQUIRE_GPU is set"
        );
        println!("skipped: no GPU adapter");
        return;
    };
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/vlog_parity.json")).unwrap();
    let layout = crate::video::encoders::packed_layout("yuv420p10le").expect("layout");
    let size = (16u32, 16u32);
    let mut checked = 0;
    for case in fixture["vlog"].as_array().unwrap() {
        let codes: Vec<f64> = case["codes"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        if codes[0] != codes[1] || codes[1] != codes[2] {
            continue;
        }
        let want = case["working"][0].as_f64().unwrap();
        if want < 0.003 {
            continue;
        }
        let full_range = case["full_range"].as_bool().unwrap();
        let color = VideoColor {
            matrix: Some("bt709"),
            camera: Some(CameraInput::Log(CameraLog::VLog)),
            layout,
            full_range,
            chroma_left: true,
            ..Default::default()
        };
        let pixels = (size.0 * size.1) as usize;
        let mut raw = Vec::new();
        for _ in 0..pixels {
            raw.extend((codes[0] as u16).to_le_bytes());
        }
        for _ in 0..pixels / 2 {
            raw.extend(512u16.to_le_bytes());
        }
        let slot = convert(&context, &color, size, &raw).expect("convert");
        let image = slot_image(&context, &slot).expect("read back").to_rgb32f();
        let got = srgb_decode(image.get_pixel(8, 8)[1]) as f64;
        let error = (got - want).abs() / want;
        println!("code {} full={full_range}: shader {got:.5} reference {want:.5} ({:.2}% off)", codes[0], error * 100.0);
        assert!(error < 0.03, "code {} full={full_range}: shader {got} vs reference {want}", codes[0]);
        checked += 1;
    }
    assert!(checked >= 6, "only {checked} cases checked");
}

/// The ACES 2.0 shader against a CPU lookup in the same tables (`aces::tests` checks the tables against the OCIO views).
/// A float test image is read as working-space (Rec.2020) primaries. The SDR table goes through the 8-bit sRGB path
/// (so the expected light is converted to sRGB primaries), the HDR peaks through a half-float Rec.2020 export at the matching headroom,
/// including peaks between two tables (log interpolation).
#[test]
fn aces_tone_mapper_matches_the_tables() {
    use crate::render::color_space::OutputColorSpace;
    use crate::render::hdr::Headroom;
    let Some(context) = context() else {
        assert!(
            std::env::var_os("RAPIDRAW_REQUIRE_GPU").is_none(),
            "no GPU adapter, but RAPIDRAW_REQUIRE_GPU is set"
        );
        println!("skipped: no GPU adapter");
        return;
    };
    const REC2020_TO_SRGB: [[f64; 3]; 3] = [
        [1.660491, -0.587641, -0.072850],
        [-0.124550, 1.132900, -0.008349],
        [-0.018151, -0.100579, 1.118730],
    ];
    let inputs: Vec<[f64; 3]> = vec![
        [0.0, 0.0, 0.0], [0.002, 0.002, 0.002], [0.01, 0.01, 0.01], [0.05, 0.05, 0.05], [0.18, 0.18, 0.18],
        [0.5, 0.5, 0.5], [1.0, 1.0, 1.0], [3.0, 3.0, 3.0], [12.0, 12.0, 12.0], [0.5, 0.1, 0.05],
        [0.05, 0.4, 0.1], [0.05, 0.1, 0.6], [1.5, 0.8, 0.1], [0.2, 0.3, 0.5], [0.6, 0.55, 0.1], [3.0, 0.3, 0.3],
    ];
    let rec2020 = inputs.clone();
    let mut buffer = ImageBuffer::<Rgb<f32>, Vec<f32>>::new(inputs.len() as u32, 1);
    for (pixel, input) in buffer.pixels_mut().zip(&inputs) {
        *pixel = Rgb(input.map(|v| srgb_encode(v as f32)));
    }
    let image = DynamicImage::ImageRgb32F(buffer);
    let adjustments = serde_json::json!({ "toneMapper": "aces" });
    let options = resolve_render_options(&AppSettings::default(), false);

    let RenderedPixels::U8(pixels) =
        render_with(&context, &image, &adjustments, None, options, RenderOutputPrecision::EightBit)
    else {
        panic!("expected 8-bit output")
    };
    for (i, input) in rec2020.iter().enumerate() {
        let want = crate::render::aces::sample(0, *input);
        let want = REC2020_TO_SRGB.map(|row| row[0] * want[0] + row[1] * want[1] + row[2] * want[2]);
        for channel in 0..3 {
            let expected = srgb_encode(want[channel].clamp(0.0, 1.0) as f32) * 255.0;
            let got = f32::from(pixels[i * 4 + channel]);
            println!("SDR {:?} channel {channel}: shader {got} table {expected:.1}", inputs[i]);
            assert!((got - expected).abs() <= 3.0, "SDR {:?} channel {channel}: {got} vs {expected}", inputs[i]);
        }
    }

    let curve = OutputColorSpace::Rec2020.curve();
    let peaks = crate::render::aces::tables().peaks.clone();
    for peak in [500.0f32, 1000.0, 1500.0, 2000.0, 3000.0, 4000.0] {
        let mut options = options;
        options.output_space = OutputColorSpace::Rec2020;
        options.headroom = Headroom::from_peak_nits(peak);
        let headroom = f64::from(options.headroom.ratio());
        let effective = (headroom * 203.0).clamp(100.0, 4000.0);
        let lower = (0..peaks.len() - 2).rev().find(|&i| effective >= f64::from(peaks[i])).unwrap_or(0);
        let t = (effective / f64::from(peaks[lower])).log2() / (f64::from(peaks[lower + 1]) / f64::from(peaks[lower])).log2();
        let RenderedPixels::U16(pixels) =
            render_with(&context, &image, &adjustments, None, options, RenderOutputPrecision::Float)
        else {
            panic!("expected half-float output")
        };
        for (i, input) in rec2020.iter().enumerate() {
            let (a, b) = (crate::render::aces::sample(lower, *input), crate::render::aces::sample(lower + 1, *input));
            for channel in 0..3 {
                let expected = (a[channel] + (b[channel] - a[channel]) * t).clamp(0.0, headroom);
                let got = f64::from(curve.decode(half::f16::from_bits(pixels[i * 4 + channel]).to_f32()));
                println!("{peak} nits {:?} channel {channel}: shader {got:.4} table {expected:.4}", inputs[i]);
                assert!((got - expected).abs() <= 0.01 + 0.06 * expected, "{peak} nits {:?} channel {channel}: {got} vs {expected}", inputs[i]);
            }
        }
    }
}
