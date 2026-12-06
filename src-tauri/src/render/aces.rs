//! ACES 2.0 output transform as lookup tables.
//!
//! The ACES 2.0 view of the OCIO config Blender ships (scene-linear Rec.2020 in, Rec.2100-PQ display light out) is baked by
//! `tools/aces/bake_aces2.py` into `aces/aces2.bin` for five peaks: SDR 100 nits and HDR 500, 1000, 2000 and 4000 nits.
//! Every table stores display light divided by 100 nits as the OCIO view reports it. Blender shows that figure on a
//! display whose 1.0 is 203 nits, exactly like RapidRAW's working space, so the table value is used as is.
//! The input axis is a log shaper, `(log2(max(c, 2^lo)) - lo) / (hi - lo)`, so the tables stay accurate in the shadows.
use half::f16;
use std::io::Read;
use std::sync::LazyLock;

static PACKED: &[u8] = include_bytes!("aces/aces2.bin");

pub struct AcesTables {
    /// Points per axis of every table.
    pub size: u32,
    /// Peak luminance in nits of each table, ascending.
    pub peaks: Vec<f32>,
    pub lo: f32,
    pub hi: f32,
    /// RGBA half floats, tables stacked along the blue axis: [table][blue][green][red].
    pub texels: Vec<f16>,
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
}

fn decode(packed: &[u8]) -> Result<AcesTables, String> {
    if packed.get(..4) != Some(b"AC2L") {
        return Err("Not an ACES table file".into());
    }
    let size = word(packed, 4);
    let tables = word(packed, 8) as usize;
    let lo = f32::from_bits(word(packed, 12));
    let hi = f32::from_bits(word(packed, 16));
    let peaks: Vec<f32> = (0..tables).map(|i| f32::from_bits(word(packed, 20 + 4 * i))).collect();
    let length_at = 20 + 4 * tables;
    let length = word(packed, length_at) as usize;
    let body = packed
        .get(length_at + 4..length_at + 4 + length)
        .ok_or("Truncated ACES table file")?;
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(body)
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    let samples = (size as usize).pow(3) * 3;
    if raw.len() != samples * 2 * tables {
        return Err("ACES table size mismatch".into());
    }
    let mut texels = Vec::with_capacity(samples / 3 * 4 * tables);
    for table in raw.chunks_exact(samples * 2) {
        let (low, high) = table.split_at(samples);
        for i in (0..samples).step_by(3) {
            for channel in 0..3 {
                texels.push(f16::from_bits(u16::from(low[i + channel]) | u16::from(high[i + channel]) << 8));
            }
            texels.push(f16::ONE);
        }
    }
    Ok(AcesTables { size, peaks, lo, hi, texels })
}

pub fn tables() -> &'static AcesTables {
    static TABLES: LazyLock<AcesTables> = LazyLock::new(|| decode(PACKED).expect("bundled ACES tables are valid"));
    &TABLES
}

#[cfg(test)]
mod tests {
    use super::*;
    const GREY_2000: f32 = 0.1574643850326538;

    #[test]
    fn bundled_tables_decode_and_match_the_shader_constants() {
        let tables = tables();
        assert_eq!(tables.size, 65);
        assert_eq!(tables.peaks, vec![100.0, 500.0, 1000.0, 2000.0, 4000.0]);
        assert_eq!((tables.lo, tables.hi), (-14.0, 7.0));
        let shader = include_str!("../shaders/shader.wgsl");
        for constant in ["ACES_LO: f32 = -14.0", "ACES_HI: f32 = 7.0", "ACES_SIZE: f32 = 65.0", "ACES_TABLES: f32 = 5.0"] {
            assert!(shader.contains(constant), "shader.wgsl lacks {constant}");
        }
        // 18 % grey in the 2000 nit table, as OCIO reports it
        let n = tables.size as usize;
        let index = |r: usize, g: usize, b: usize| ((3 * n + b) * n + g) * n + r;
        let axis = ((0.18f32.log2() - tables.lo) / (tables.hi - tables.lo) * (n - 1) as f32).round() as usize;
        let value = tables.texels[index(axis, axis, axis) * 4 + 1].to_f32();
        assert!((value - GREY_2000).abs() < 0.04, "grey 18 % reads {value}");
    }

    #[test]
    fn tables_reproduce_the_fixture_colours() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/aces_parity.json")).unwrap();
        let inputs: Vec<[f64; 3]> = serde_json::from_value(fixture["inputs"].clone()).unwrap();
        let want: Vec<[f64; 3]> = serde_json::from_value(fixture["peaks"]["2000"].clone()).unwrap();
        for (input, want) in inputs.iter().zip(&want) {
            let v = sample(3, *input);
            for c in 0..3 {
                assert!((v[c] - want[c]).abs() < 0.03 + 0.05 * want[c], "input {input:?} channel {c}: table {} vs OCIO {}", v[c], want[c]);
            }
        }
    }
}

/// CPU reference of the shader's table lookup: trilinear in one table.
#[cfg(test)]
pub fn sample(table: usize, input: [f64; 3]) -> [f64; 3] {
    let tables = tables();
    let n = tables.size as usize;
    let texel = |r: usize, g: usize, b: usize, c: usize| tables.texels[(((table * n + b) * n + g) * n + r) * 4 + c].to_f32() as f64;
    let at = input.map(|v| {
        ((v.max(2f64.powf(f64::from(tables.lo))).log2() - f64::from(tables.lo)) / f64::from(tables.hi - tables.lo)
            * (n - 1) as f64)
            .clamp(0.0, (n - 1) as f64)
    });
    let lo = at.map(|v| (v.floor() as usize).min(n - 2));
    let f = [at[0] - lo[0] as f64, at[1] - lo[1] as f64, at[2] - lo[2] as f64];
    let mut out = [0.0; 3];
    for (c, out) in out.iter_mut().enumerate() {
        for corner in 0..8 {
            let (dr, dg, db) = (corner & 1, corner >> 1 & 1, corner >> 2 & 1);
            let w = [
                if dr == 1 { f[0] } else { 1.0 - f[0] },
                if dg == 1 { f[1] } else { 1.0 - f[1] },
                if db == 1 { f[2] } else { 1.0 - f[2] },
            ];
            *out += w[0] * w[1] * w[2] * texel(lo[0] + dr, lo[1] + dg, lo[2] + db, c);
        }
    }
    out
}
