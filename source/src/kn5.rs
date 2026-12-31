//! Native Assetto Corsa `.kn5` binary parser + CSP `ext_config.ini` assembler for the 3D Showroom.
//!
//! Reads the car's primary LOD `.kn5`, applies skin texture overrides from `skins/<skin>/`,
//! and honors CSP `extension/ext_config.ini` + `skins/<skin>/ext_config.ini` rules:
//! - `[MODEL_REPLACEMENT_...]` (`FILE`, `SKINS`, `HIDE`, `INSERT`, `INSERT_IN`/`INSERT_AFTER`, `OFFSET`, `ROTATION`, `SCALE`)
//! - `[MESH_ADJUSTMENT_...]` (`MESHES`, `IS_RENDERABLE = 0`)
//! - `[SHADER_REPLACEMENT_...]` (`MATERIALS`, `RESOURCE_n` / `RESOURCE_FILE_n`, `PROP_n`)
//!
//! Packs the resolved geometry into a compact binary payload (`[u32 json_len][json][pad][verts+indices]`)
//! and returns the referenced texture blobs for instant in-memory serving over `/api/car/tex`.

use anyhow::{anyhow, bail, Result};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

// ------------------------------------------------------------------ binary reader

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or_else(|| anyhow!("kn5 offset overflow"))?;
        if end > self.data.len() {
            bail!("unexpected EOF in kn5 at {} (need {} bytes, len {})", self.pos, n, self.data.len());
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn i32(&mut self) -> Result<i32> {
        let b = self.take(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u32(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn f32(&mut self) -> Result<f32> {
        let b = self.take(4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn string(&mut self) -> Result<String> {
        let len = self.i32()?;
        if len < 0 || len > 4096 {
            bail!("invalid kn5 string length {len}");
        }
        let b = self.take(len as usize)?;
        Ok(String::from_utf8_lossy(b).into_owned())
    }

    fn mat4(&mut self) -> Result<[f32; 16]> {
        let mut m = [0.0f32; 16];
        for v in &mut m {
            *v = self.f32()?;
        }
        Ok(m)
    }
}

// ------------------------------------------------------------------ KN5 AST

#[derive(Debug, Clone)]
pub struct Kn5Material {
    pub name: String,
    pub shader: String,
    pub blend_mode: u8,
    pub alpha_tested: bool,
    pub ambient: f32,
    pub diffuse: f32,
    pub specular: f32,
    pub spec_exp: f32,
    pub emissive: [f32; 3],
    pub fresnel_max: f32,
    pub fresnel_c: f32,
    pub fresnel_exp: f32,
    pub colored_refl: f32,
    pub extra_sharp_refl: f32,
    pub reflection_mode: u8, // AC isAdditive: 0=normal, 1=additive refl, 2=colored metallic refl
    pub uv_mult: f32,        // AC diffuseMult on ksPerPixelNM_UVMult (UV repeat, NOT brightness!)
    pub brightness_adj: f32, // CSP Material_CarPaint BrightnessAdjustment
    pub sun_spec: f32,
    pub sun_spec_exp: f32,
    pub force_transparent: Option<bool>,
    pub alpha_ref: f32,
    pub use_detail: f32,
    pub detail_uv_mult: f32,
    pub diffuse_tex: Option<String>,
    pub detail_tex: Option<String>,
    pub maps_tex: Option<String>,
    pub normal_tex: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Kn5Mesh {
    pub name: String,
    pub active: bool,
    pub is_visible: bool,
    pub is_transparent: bool,
    pub is_renderable: bool,
    pub material_id: usize,
    /// Interleaved [x, y, z, nx, ny, nz, u, v] per vertex.
    pub verts: Vec<[f32; 8]>,
    pub indices: Vec<u16>,
}

#[derive(Debug, Clone)]
pub enum Kn5NodeKind {
    Dummy([f32; 16]),
    Mesh(Kn5Mesh),
}

#[derive(Debug, Clone)]
pub struct Kn5Node {
    pub name: String,
    pub active: bool,
    pub kind: Kn5NodeKind,
    pub children: Vec<Kn5Node>,
}

pub struct Kn5File {
    #[allow(dead_code)]
    pub version: i32,
    pub textures: HashMap<String, Vec<u8>>, // lowercase filename -> bytes
    pub materials: Vec<Kn5Material>,
    pub root: Kn5Node,
}

pub fn parse_kn5(data: &[u8]) -> Result<Kn5File> {
    if data.len() < 14 || &data[..6] != b"sc6969" {
        bail!("unsupported or encrypted kn5 file");
    }
    let mut r = Reader::new(data);
    r.take(6)?;
    let version = r.i32()?;
    if !(2..=8).contains(&version) {
        bail!("unsupported kn5 version {version}");
    }
    if version >= 6 {
        let _extra = r.i32()?;
    }

    // Textures
    let tex_count = r.i32()?;
    if tex_count < 0 || tex_count > 10_000 {
        bail!("invalid texture count {tex_count}");
    }
    let mut textures: HashMap<String, Vec<u8>> = HashMap::with_capacity(tex_count as usize);
    for _ in 0..tex_count {
        let active = r.i32()?;
        let name = r.string()?;
        if active > 0 {
            let sz = r.u32()? as usize;
            if sz > 128 * 1024 * 1024 {
                bail!("texture '{name}' too large ({sz} bytes)");
            }
            let bytes = r.take(sz)?.to_vec();
            let key = name.to_ascii_lowercase();
            if bytes.is_empty() && textures.get(&key).map(|v| !v.is_empty()).unwrap_or(false) {
                continue;
            }
            textures.insert(key, bytes);
        }
    }

    // Materials
    let mat_count = r.i32()?;
    if mat_count < 0 || mat_count > 10_000 {
        bail!("invalid material count {mat_count}");
    }
    let mut materials = Vec::with_capacity(mat_count as usize);
    for _ in 0..mat_count {
        let name = r.string()?;
        let shader = r.string()?;
        let blend_mode = r.u8()?;
        let alpha_tested = r.u8()? != 0;
        if version >= 5 {
            let _depth_mode = r.i32()?;
        }
        let prop_count = r.i32()?;
        if prop_count < 0 || prop_count > 1000 {
            bail!("invalid material property count {prop_count}");
        }
        let mut ambient = 0.4f32;
        let mut diffuse = 0.5f32;
        let mut specular = 0.3f32;
        let mut spec_exp = 30.0f32;
        let mut emissive = [0.0f32; 3];
        let mut fresnel_max = 0.4f32;
        let mut fresnel_c = 0.04f32;
        let mut fresnel_exp = 5.0f32;
        let mut colored_refl = 0.0f32;
        let mut extra_sharp_refl = 0.0f32;
        let mut reflection_mode = 0u8;
        let mut uv_mult = 1.0f32;
        let mut brightness_adj = 1.0f32;
        let mut sun_spec = 0.0f32;
        let mut sun_spec_exp = 60.0f32;
        let mut alpha_ref = 0.5f32;
        let mut use_detail = 0.0f32;
        let mut detail_uv_mult = 1.0f32;
        for _ in 0..prop_count {
            let pname = r.string()?;
            let v1 = r.f32()?;
            let _v2 = [r.f32()?, r.f32()?];
            let v3 = [r.f32()?, r.f32()?, r.f32()?];
            let _v4 = [r.f32()?, r.f32()?, r.f32()?, r.f32()?];
            match pname.as_str() {
                "ksAmbient" => ambient = v1,
                "ksDiffuse" => diffuse = v1,
                "ksSpecular" => specular = v1,
                "ksSpecularEXP" => spec_exp = v1,
                "ksEmissive" => emissive = v3,
                "fresnelMaxLevel" => fresnel_max = v1,
                "fresnelC" => fresnel_c = v1,
                "fresnelEXP" => fresnel_exp = v1,
                "extColoredReflection" | "extColoredBaseReflection" => colored_refl = v1,
                "extExtraSharpLocalReflections" => extra_sharp_refl = v1,
                "isAdditive" => reflection_mode = v1.round().clamp(0.0, 2.0) as u8,
                "diffuseMult" => uv_mult = if v1.abs() > 0.001 { v1 } else { 1.0 },
                "brightnessAdjustment" => brightness_adj = v1.clamp(0.15, 2.0),
                "sunSpecular" => sun_spec = v1,
                "sunSpecularEXP" => sun_spec_exp = v1,
                "ksAlphaRef" => alpha_ref = v1,
                "useDetail" => use_detail = v1,
                "detailUVMultiplier" => detail_uv_mult = v1,
                _ => {}
            }
        }
        let tex_map_count = r.i32()?;
        if tex_map_count < 0 || tex_map_count > 256 {
            bail!("invalid texture map count {tex_map_count}");
        }
        let mut diffuse_tex: Option<String> = None;
        let mut detail_tex: Option<String> = None;
        let mut maps_tex: Option<String> = None;
        let mut normal_tex: Option<String> = None;
        let mut first_tex: Option<String> = None;
        for _ in 0..tex_map_count {
            let slot_name = r.string()?;
            let _slot = r.i32()?;
            let tex_name = r.string()?;
            if tex_name.is_empty() {
                continue;
            }
            if first_tex.is_none() {
                first_tex = Some(tex_name.clone());
            }
            if slot_name.eq_ignore_ascii_case("txDiffuse") {
                diffuse_tex = Some(tex_name);
            } else if slot_name.eq_ignore_ascii_case("txDetail") {
                detail_tex = Some(tex_name);
            } else if slot_name.eq_ignore_ascii_case("txMaps") {
                maps_tex = Some(tex_name);
            } else if slot_name.eq_ignore_ascii_case("txNormal") {
                normal_tex = Some(tex_name);
            }
        }
        if diffuse_tex.is_none() {
            diffuse_tex = first_tex;
        }
        materials.push(Kn5Material {
            name,
            shader,
            blend_mode,
            alpha_tested,
            ambient,
            diffuse,
            specular,
            spec_exp,
            emissive,
            fresnel_max,
            fresnel_c,
            fresnel_exp,
            colored_refl,
            extra_sharp_refl,
            reflection_mode,
            uv_mult,
            brightness_adj,
            sun_spec,
            sun_spec_exp,
            force_transparent: None,
            alpha_ref,
            use_detail,
            detail_uv_mult,
            diffuse_tex,
            detail_tex,
            maps_tex,
            normal_tex,
        });
    }

    let root = read_node(&mut r, 0)?;
    Ok(Kn5File { version, textures, materials, root })
}

fn read_node(r: &mut Reader<'_>, depth: usize) -> Result<Kn5Node> {
    if depth > 64 {
        bail!("kn5 node hierarchy too deep");
    }
    let nclass = r.i32()?;
    let name = r.string()?;
    let child_count = r.i32()?;
    if child_count < 0 || child_count > 50_000 {
        bail!("invalid child count {child_count} on node '{name}'");
    }
    let active = r.u8()? != 0;

    let kind = match nclass {
        1 => {
            let mat = r.mat4()?;
            Kn5NodeKind::Dummy(mat)
        }
        2 => {
            let _cast_shadows = r.u8()?;
            let is_visible = r.u8()? != 0;
            let is_transparent = r.u8()? != 0;
            let vcount = r.i32()?;
            if vcount < 0 || vcount > 2_000_000 {
                bail!("invalid vertex count {vcount} on '{name}'");
            }
            let raw_v = r.take(vcount as usize * 44)?;
            let mut verts = Vec::with_capacity(vcount as usize);
            for chunk in raw_v.chunks_exact(44) {
                verts.push([
                    f32::from_le_bytes(chunk[0..4].try_into().unwrap()),
                    f32::from_le_bytes(chunk[4..8].try_into().unwrap()),
                    f32::from_le_bytes(chunk[8..12].try_into().unwrap()),
                    f32::from_le_bytes(chunk[12..16].try_into().unwrap()),
                    f32::from_le_bytes(chunk[16..20].try_into().unwrap()),
                    f32::from_le_bytes(chunk[20..24].try_into().unwrap()),
                    f32::from_le_bytes(chunk[24..28].try_into().unwrap()),
                    f32::from_le_bytes(chunk[28..32].try_into().unwrap()),
                ]);
            }
            let icount = r.i32()?;
            if icount < 0 || icount > 6_000_000 {
                bail!("invalid index count {icount} on '{name}'");
            }
            let raw_i = r.take(icount as usize * 2)?;
            let mut indices = Vec::with_capacity(icount as usize);
            for chunk in raw_i.chunks_exact(2) {
                indices.push(u16::from_le_bytes([chunk[0], chunk[1]]));
            }
            let material_id = r.u32()? as usize;
            let _layer = r.u32()?;
            let _lod_in = r.f32()?;
            let _lod_out = r.f32()?;
            let _bsphere = r.take(16)?;
            let is_renderable = r.u8()? != 0;
            Kn5NodeKind::Mesh(Kn5Mesh {
                name: name.clone(),
                active,
                is_visible,
                is_transparent,
                is_renderable,
                material_id,
                verts,
                indices,
            })
        }
        3 => {
            let _cast_shadows = r.u8()?;
            let is_visible = r.u8()? != 0;
            let is_transparent = r.u8()? != 0;
            let bcount = r.i32()?;
            if bcount < 0 || bcount > 10_000 {
                bail!("invalid bone count {bcount} on '{name}'");
            }
            for _ in 0..bcount {
                let _bname = r.string()?;
                let _bmat = r.take(64)?;
            }
            let vcount = r.i32()?;
            if vcount < 0 || vcount > 2_000_000 {
                bail!("invalid skinned vertex count {vcount} on '{name}'");
            }
            let raw_v = r.take(vcount as usize * 76)?;
            let mut verts = Vec::with_capacity(vcount as usize);
            for chunk in raw_v.chunks_exact(76) {
                verts.push([
                    f32::from_le_bytes(chunk[0..4].try_into().unwrap()),
                    f32::from_le_bytes(chunk[4..8].try_into().unwrap()),
                    f32::from_le_bytes(chunk[8..12].try_into().unwrap()),
                    f32::from_le_bytes(chunk[12..16].try_into().unwrap()),
                    f32::from_le_bytes(chunk[16..20].try_into().unwrap()),
                    f32::from_le_bytes(chunk[20..24].try_into().unwrap()),
                    f32::from_le_bytes(chunk[24..28].try_into().unwrap()),
                    f32::from_le_bytes(chunk[28..32].try_into().unwrap()),
                ]);
            }
            let icount = r.i32()?;
            if icount < 0 || icount > 6_000_000 {
                bail!("invalid skinned index count {icount} on '{name}'");
            }
            let raw_i = r.take(icount as usize * 2)?;
            let mut indices = Vec::with_capacity(icount as usize);
            for chunk in raw_i.chunks_exact(2) {
                indices.push(u16::from_le_bytes([chunk[0], chunk[1]]));
            }
            let material_id = r.u32()? as usize;
            let _layer = r.u32()?;
            let _lod_in = r.f32()?;
            let _lod_out = r.f32()?;
            Kn5NodeKind::Mesh(Kn5Mesh {
                name: name.clone(),
                active,
                is_visible,
                is_transparent,
                is_renderable: true,
                material_id,
                verts,
                indices,
            })
        }
        other => bail!("unknown kn5 node class {other} on '{name}'"),
    };

    let mut children = Vec::with_capacity(child_count as usize);
    for _ in 0..child_count {
        children.push(read_node(r, depth + 1)?);
    }
    Ok(Kn5Node { name, active, kind, children })
}

// ------------------------------------------------------------------ 4x4 row-vector math

const IDENTITY: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0,
    0.0, 1.0, 0.0, 0.0,
    0.0, 0.0, 1.0, 0.0,
    0.0, 0.0, 0.0, 1.0,
];

/// Row-vector multiplication: v * (A * B) == (v * A) * B.
/// So for child local matrix `L` under parent world matrix `P`, `world = mat4_mul(L, P)`.
fn mat4_mul(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for r in 0..4 {
        for c in 0..4 {
            out[r * 4 + c] = a[r * 4] * b[c]
                + a[r * 4 + 1] * b[4 + c]
                + a[r * 4 + 2] * b[8 + c]
                + a[r * 4 + 3] * b[12 + c];
        }
    }
    out
}

fn mat4_trs(offset: [f32; 3], rot_deg: [f32; 3], scale: [f32; 3]) -> [f32; 16] {
    // CSP MODEL_REPLACEMENT / custom_rims.ini uses ROTATION = yaw(Y), pitch(X), roll(Z) in degrees.
    let (ry, rx, rz) = (
        rot_deg[0].to_radians(),
        rot_deg[1].to_radians(),
        rot_deg[2].to_radians(),
    );
    let (sx, cx) = rx.sin_cos();
    let (sy, cy) = ry.sin_cos();
    let (sz, cz) = rz.sin_cos();

    let ms = [
        scale[0], 0.0, 0.0, 0.0,
        0.0, scale[1], 0.0, 0.0,
        0.0, 0.0, scale[2], 0.0,
        0.0, 0.0, 0.0, 1.0,
    ];
    let mrx = [
        1.0, 0.0, 0.0, 0.0,
        0.0, cx, sx, 0.0,
        0.0, -sx, cx, 0.0,
        0.0, 0.0, 0.0, 1.0,
    ];
    let mry = [
        cy, 0.0, -sy, 0.0,
        0.0, 1.0, 0.0, 0.0,
        sy, 0.0, cy, 0.0,
        0.0, 0.0, 0.0, 1.0,
    ];
    let mrz = [
        cz, sz, 0.0, 0.0,
        -sz, cz, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        0.0, 0.0, 0.0, 1.0,
    ];
    let mt = [
        1.0, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        offset[0], offset[1], offset[2], 1.0,
    ];
    let r = mat4_mul(&mat4_mul(&mrz, &mrx), &mry);
    mat4_mul(&mat4_mul(&ms, &r), &mt)
}

fn mat3_det(m: &[f32; 16]) -> f32 {
    m[0] * (m[5] * m[10] - m[6] * m[9])
        - m[1] * (m[4] * m[10] - m[6] * m[8])
        + m[2] * (m[4] * m[9] - m[5] * m[8])
}

fn transform_pos(p: [f32; 3], m: &[f32; 16]) -> [f32; 3] {
    [
        p[0] * m[0] + p[1] * m[4] + p[2] * m[8] + m[12],
        p[0] * m[1] + p[1] * m[5] + p[2] * m[9] + m[13],
        p[0] * m[2] + p[1] * m[6] + p[2] * m[10] + m[14],
    ]
}

fn transform_normal(n: [f32; 3], m: &[f32; 16]) -> [f32; 3] {
    // Inverse-transpose of upper-left 3x3 (handles non-uniform scale & mirrors).
    let c00 = m[5] * m[10] - m[6] * m[9];
    let c01 = -(m[4] * m[10] - m[6] * m[8]);
    let c02 = m[4] * m[9] - m[5] * m[8];
    let c10 = -(m[1] * m[10] - m[2] * m[9]);
    let c11 = m[0] * m[10] - m[2] * m[8];
    let c12 = -(m[0] * m[9] - m[1] * m[8]);
    let c20 = m[1] * m[6] - m[2] * m[5];
    let c21 = -(m[0] * m[6] - m[2] * m[4]);
    let c22 = m[0] * m[5] - m[1] * m[4];
    let det = m[0] * c00 + m[1] * c01 + m[2] * c02;
    let (nx, ny, nz) = if det.abs() > 1e-8 {
        let sign = if det < 0.0 { -1.0 } else { 1.0 };
        (
            (n[0] * c00 + n[1] * c10 + n[2] * c20) * sign,
            (n[0] * c01 + n[1] * c11 + n[2] * c21) * sign,
            (n[0] * c02 + n[1] * c12 + n[2] * c22) * sign,
        )
    } else {
        (
            n[0] * m[0] + n[1] * m[4] + n[2] * m[8],
            n[0] * m[1] + n[1] * m[5] + n[2] * m[9],
            n[0] * m[2] + n[1] * m[6] + n[2] * m[10],
        )
    };
    let len = (nx * nx + ny * ny + nz * nz).sqrt();
    if len > 1e-6 {
        [nx / len, ny / len, nz / len]
    } else {
        [0.0, 1.0, 0.0]
    }
}

// ------------------------------------------------------------------ CSP ext_config.ini

#[derive(Debug, Clone)]
struct InsertRule {
    file: String,
    insert_in: Option<String>,
    insert_after: Option<String>,
    offset: [f32; 3],
    rotation: [f32; 3],
    scale: [f32; 3],
    base_dir: PathBuf,
}

#[derive(Debug, Clone)]
struct ShaderOverride {
    materials: Vec<String>,
    meshes: Vec<String>,
    shader: Option<String>,
    blend_mode: Option<u8>,
    alpha_tested: Option<bool>,
    is_transparent: Option<bool>,
    resources: Vec<(String, PathBuf, String)>, // (slot_lower, base_dir, filename)
    props: Vec<(String, Vec<f32>)>,
}

#[derive(Debug, Default)]
struct CspConfig {
    hide_base: Vec<String>,
    hide_all: Vec<String>,
    inserts: Vec<InsertRule>,
    shader_overrides: Vec<ShaderOverride>,
}

/// CSP wildcard matching: case-insensitive, both `*` and `?` match 0-or-more arbitrary chars
/// (matching CSP's `RIM_LF?` -> `RIM_LF`, `RIM_LF_MESH`, `RIM_LF_INNER_MESH` convention).
pub fn csp_match(pattern: &str, text: &str) -> bool {
    let p: Vec<u8> = pattern.trim().bytes().map(|b| b.to_ascii_lowercase()).collect();
    let t: Vec<u8> = text.trim().bytes().map(|b| b.to_ascii_lowercase()).collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == b'*' || p[pi] == b'?') {
            star_p = Some(pi);
            pi += 1;
            star_t = ti;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && (p[pi] == b'*' || p[pi] == b'?') {
        pi += 1;
    }
    pi == p.len()
}

fn split_csv(s: &str) -> Vec<String> {
    s.split(',')
        .map(|part| part.trim().trim_matches('"').to_string())
        .filter(|part| !part.is_empty())
        .collect()
}

fn parse_vec3(s: &str, default: [f32; 3]) -> [f32; 3] {
    let nums: Vec<f32> = s
        .split(',')
        .filter_map(|p| p.trim().parse::<f32>().ok())
        .collect();
    match nums.as_slice() {
        [x, y, z, ..] => [*x, *y, *z],
        [x] => [*x, *x, *x],
        _ => default,
    }
}

fn parse_multi_ini(text: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut sections: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut current: Option<(String, Vec<(String, String)>)> = None;
    for raw in text.lines() {
        let line = match raw.find(';') {
            Some(i) => &raw[..i],
            None => raw,
        }
        .trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if let Some(sec) = current.take() {
                sections.push(sec);
            }
            let name = line[1..line.len() - 1].trim().to_ascii_uppercase();
            current = Some((name, Vec::new()));
        } else if let Some((k, v)) = line.split_once('=') {
            if let Some((_, ref mut kvs)) = current {
                kvs.push((k.trim().to_ascii_uppercase(), v.trim().to_string()));
            }
        }
    }
    if let Some(sec) = current {
        sections.push(sec);
    }
    sections
}

fn kv_get<'a>(kvs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    kvs.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn kv_all<'a>(kvs: &'a [(String, String)], key: &str) -> Vec<&'a str> {
    kvs.iter().filter(|(k, _)| k == key).map(|(_, v)| v.as_str()).collect()
}

fn section_matches_file_and_skin(kvs: &[(String, String)], primary_kn5_name: &str, skin: &str) -> bool {
    if let Some(files) = kv_get(kvs, "FILE") {
        let list = split_csv(files);
        if !list.is_empty() && !list.iter().any(|pat| csp_match(pat, primary_kn5_name)) {
            return false;
        }
    }
    if let Some(skins) = kv_get(kvs, "SKINS") {
        let list = split_csv(skins);
        if !list.is_empty() && !list.iter().any(|pat| csp_match(pat, skin)) {
            return false;
        }
    }
    if kv_get(kvs, "ACTIVE").map(|v| v.trim() == "0").unwrap_or(false) {
        return false;
    }
    true
}

fn kv_bool(kvs: &[(String, String)], key: &str) -> bool {
    kv_get(kvs, key)
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false)
}

fn parse_one_or_two_f32(s: &str, default_pair: (f32, f32)) -> (f32, f32) {
    let nums: Vec<f32> = s
        .split(',')
        .filter_map(|p| p.trim().parse::<f32>().ok())
        .collect();
    match nums.as_slice() {
        [a, b, ..] => (*a, *b),
        [a] => (*a, *a),
        _ => default_pair,
    }
}

fn read_tyres_dims(car_dir: &Path) -> ((f32, f32), (f32, f32)) {
    let mut front = (0.276f32, 0.238f32);
    let mut rear = (0.276f32, 0.238f32);
    let Ok(text) = fs::read_to_string(car_dir.join("data/tyres.ini")) else {
        return (front, rear);
    };
    for (sec, kvs) in parse_multi_ini(&text) {
        if sec == "FRONT" {
            if let Some(r) = kv_get(&kvs, "RIM_RADIUS").and_then(|v| v.parse::<f32>().ok()).filter(|&v| v > 0.01) {
                front.0 = r;
            }
            if let Some(w) = kv_get(&kvs, "WIDTH").and_then(|v| v.parse::<f32>().ok()).filter(|&v| v > 0.01) {
                front.1 = w;
            }
        } else if sec == "REAR" {
            if let Some(r) = kv_get(&kvs, "RIM_RADIUS").and_then(|v| v.parse::<f32>().ok()).filter(|&v| v > 0.01) {
                rear.0 = r;
            }
            if let Some(w) = kv_get(&kvs, "WIDTH").and_then(|v| v.parse::<f32>().ok()).filter(|&v| v > 0.01) {
                rear.1 = w;
            }
        }
    }
    (front, rear)
}

fn parse_ext_config_into(
    path: &Path,
    car_dir: &Path,
    primary_kn5_name: &str,
    skin: &str,
    out: &mut CspConfig,
    depth: usize,
) {
    if depth > 2 {
        return;
    }
    let Ok(text) = fs::read_to_string(path) else { return };
    let base_dir = path.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
    for (sec, kvs) in parse_multi_ini(&text) {
        if let Some(inc) = sec.strip_prefix("INCLUDE:") {
            let rel = inc.trim();
            if !rel.is_empty() && !rel.to_ascii_lowercase().starts_with("common/") && !rel.contains("..") {
                let inc_path = base_dir.join(rel);
                if inc_path.is_file() {
                    parse_ext_config_into(&inc_path, car_dir, primary_kn5_name, skin, out, depth + 1);
                }
            }
            continue;
        }
        if sec == "INCLUDE" {
            for rel in kv_all(&kvs, "INCLUDE") {
                let rel = rel.trim();
                if !rel.is_empty() && !rel.to_ascii_lowercase().starts_with("common/") && !rel.contains("..") {
                    let inc_path = base_dir.join(rel);
                    if inc_path.is_file() {
                        parse_ext_config_into(&inc_path, car_dir, primary_kn5_name, skin, out, depth + 1);
                    }
                }
            }
            continue;
        }
        if sec == "REPLACERIMS" || sec.starts_with("REPLACERIMS_") {
            // Standard CSP template from [INCLUDE: common/custom_rims.ini]
            if !section_matches_file_and_skin(&kvs, primary_kn5_name, skin) {
                continue;
            }
            for h in kv_all(&kvs, "ORIGINALRIMS") {
                out.hide_base.extend(split_csv(h));
            }
            if let Some(model_raw) = kv_get(&kvs, "MODEL") {
                let parts = split_csv(model_raw);
                if let Some(ins_file) = parts.first().filter(|s| !s.is_empty()) {
                    let model_r = parts
                        .get(1)
                        .and_then(|s| s.parse::<f32>().ok())
                        .filter(|&v| v > 0.001)
                        .unwrap_or(0.276);
                    let model_w = parts
                        .get(2)
                        .and_then(|s| s.parse::<f32>().ok())
                        .filter(|&v| v > 0.001)
                        .unwrap_or(0.238);
                    let ((tyre_fr, tyre_fw), (tyre_rr, tyre_rw)) = read_tyres_dims(car_dir);
                    let (r_front, r_rear) = kv_get(&kvs, "RADIUS")
                        .map(|s| parse_one_or_two_f32(s, (tyre_fr, tyre_rr)))
                        .unwrap_or((tyre_fr, tyre_rr));
                    let (w_front, w_rear) = kv_get(&kvs, "WIDTH")
                        .map(|s| parse_one_or_two_f32(s, (tyre_fw, tyre_rw)))
                        .unwrap_or((tyre_fw, tyre_rw));
                    let (off_front, off_rear) = kv_get(&kvs, "OFFSET")
                        .map(|s| parse_one_or_two_f32(s, (0.0, 0.0)))
                        .unwrap_or((0.0, 0.0));
                    let front_only = kv_bool(&kvs, "FRONTONLY");
                    let rear_only = kv_bool(&kvs, "REARONLY");

                    for (is_front, radius, width, off) in [
                        (true, r_front, w_front, off_front),
                        (false, r_rear, w_rear, off_rear),
                    ] {
                        if (front_only && !is_front) || (rear_only && is_front) {
                            continue;
                        }
                        let sx = (width / model_w).clamp(0.1, 10.0);
                        let syz = (radius / model_r).clamp(0.1, 10.0);
                        for is_right in [false, true] {
                            let target = match (is_right, is_front) {
                                (false, true) => "WHEEL_LF",
                                (true, true) => "WHEEL_RF",
                                (false, false) => "WHEEL_LR",
                                (true, false) => "WHEEL_RR",
                            };
                            out.inserts.push(InsertRule {
                                file: ins_file.clone(),
                                insert_in: Some(target.to_string()),
                                insert_after: None,
                                offset: [if is_right { -off } else { off }, 0.0, 0.0],
                                rotation: [if is_right { 180.0 } else { 0.0 }, 0.0, 0.0],
                                scale: [sx, syz, syz],
                                base_dir: base_dir.clone(),
                            });
                        }
                    }
                }
            }
            continue;
        }
        if sec.starts_with("MODEL_REPLACEMENT") {
            if !section_matches_file_and_skin(&kvs, primary_kn5_name, skin) {
                continue;
            }
            for h in kv_all(&kvs, "HIDE") {
                out.hide_base.extend(split_csv(h));
            }
            if let Some(ins) = kv_get(&kvs, "INSERT") {
                let ins_file = ins.trim().trim_matches('"').to_string();
                if !ins_file.is_empty() {
                    let insert_in = kv_get(&kvs, "INSERT_IN")
                        .map(|s| s.trim().trim_matches('"').to_string())
                        .filter(|s| !s.is_empty());
                    let insert_after = kv_get(&kvs, "INSERT_AFTER")
                        .map(|s| s.trim().trim_matches('"').to_string())
                        .filter(|s| !s.is_empty());
                    let offset = kv_get(&kvs, "OFFSET")
                        .map(|s| parse_vec3(s, [0.0, 0.0, 0.0]))
                        .unwrap_or([0.0, 0.0, 0.0]);
                    let rotation = kv_get(&kvs, "ROTATION")
                        .map(|s| parse_vec3(s, [0.0, 0.0, 0.0]))
                        .unwrap_or([0.0, 0.0, 0.0]);
                    let scale = kv_get(&kvs, "SCALE")
                        .map(|s| parse_vec3(s, [1.0, 1.0, 1.0]))
                        .unwrap_or([1.0, 1.0, 1.0]);
                    out.inserts.push(InsertRule {
                        file: ins_file,
                        insert_in,
                        insert_after,
                        offset,
                        rotation,
                        scale,
                        base_dir: base_dir.clone(),
                    });
                }
            }
        } else if sec.starts_with("MESH_ADJUSTMENT") {
            if !section_matches_file_and_skin(&kvs, primary_kn5_name, skin) {
                continue;
            }
            let is_hidden = kv_get(&kvs, "IS_RENDERABLE").map(|v| v.trim() == "0").unwrap_or(false)
                || kv_get(&kvs, "IS_ACTIVE").map(|v| v.trim() == "0").unwrap_or(false);
            if is_hidden {
                for m in kv_all(&kvs, "MESHES") {
                    out.hide_all.extend(split_csv(m));
                }
            }
        } else if sec.starts_with("SHADER_REPLACEMENT") {
            if !section_matches_file_and_skin(&kvs, primary_kn5_name, skin) {
                continue;
            }
            let mut materials = Vec::new();
            for m in kv_all(&kvs, "MATERIALS") {
                materials.extend(split_csv(m));
            }
            let mut meshes = Vec::new();
            for m in kv_all(&kvs, "MESHES") {
                meshes.extend(split_csv(m));
            }
            if materials.is_empty() && meshes.is_empty() {
                continue;
            }
            let shader = kv_get(&kvs, "SHADER")
                .map(|s| s.trim().trim_matches('"').to_string())
                .filter(|s| !s.is_empty());
            let mut blend_mode: Option<u8> = None;
            let mut alpha_tested: Option<bool> = None;
            if let Some(bm) = kv_get(&kvs, "BLEND_MODE") {
                match bm.trim().to_ascii_uppercase().as_str() {
                    "OPAQUE" | "0" => { blend_mode = Some(0); alpha_tested = Some(false); }
                    "ALPHA_BLEND" | "1" => { blend_mode = Some(1); }
                    "ALPHA_TEST" | "2" => { blend_mode = Some(2); alpha_tested = Some(true); }
                    _ => {}
                }
            }
            let is_transparent = kv_get(&kvs, "IS_TRANSPARENT").and_then(|v| match v.trim() {
                "1" | "true" | "TRUE" => Some(true),
                "0" | "false" | "FALSE" => Some(false),
                _ => None,
            });

            // Collect RESOURCE_n / RESOURCE_FILE_n / RESOURCE_TEXTURE_n and inline `RESOURCE_n = slot, file`
            let mut resources = Vec::new();
            let mut res_slots: HashMap<String, String> = HashMap::new();
            let mut res_files: HashMap<String, String> = HashMap::new();
            for (k, v) in &kvs {
                if let Some(sfx) = k.strip_prefix("RESOURCE_FILE_").or_else(|| k.strip_prefix("RESOURCE_TEXTURE_")) {
                    res_files.insert(sfx.to_string(), v.trim().trim_matches('"').to_string());
                } else if let Some(sfx) = k.strip_prefix("RESOURCE_") {
                    if let Some((slot_raw, file_raw)) = v.split_once(',') {
                        let slot = slot_raw.trim().to_ascii_lowercase();
                        let file = file_raw.trim().trim_matches('"').to_string();
                        if !file.is_empty() && matches!(slot.as_str(), "txdiffuse" | "txdetail" | "txmaps" | "txnormal") {
                            resources.push((slot, base_dir.clone(), file));
                        }
                    } else {
                        res_slots.insert(sfx.to_string(), v.trim().to_ascii_lowercase());
                    }
                }
            }
            for (sfx, slot) in res_slots {
                if let Some(file) = res_files.get(&sfx) {
                    if !file.is_empty() && matches!(slot.as_str(), "txdiffuse" | "txdetail" | "txmaps" | "txnormal") {
                        resources.push((slot, base_dir.clone(), file.clone()));
                    }
                }
            }

            // Collect ALL PROP_* lines (including repeated `PROP_...` used by 9,000+ CSP configs!)
            let mut props = Vec::new();
            for (k, val) in &kvs {
                if !k.starts_with("PROP_") {
                    continue;
                }
                let parts: Vec<&str> = val.split(',').map(|s| s.trim()).collect();
                if parts.len() >= 2 {
                    let pname = parts[0].to_string();
                    let nums: Vec<f32> = parts[1..].iter().filter_map(|p| p.parse::<f32>().ok()).collect();
                    if !nums.is_empty() {
                        props.push((pname, nums));
                    }
                }
            }
            if shader.is_some() || blend_mode.is_some() || is_transparent.is_some() || !resources.is_empty() || !props.is_empty() {
                out.shader_overrides.push(ShaderOverride {
                    materials,
                    meshes,
                    shader,
                    blend_mode,
                    alpha_tested,
                    is_transparent,
                    resources,
                    props,
                });
            }
        } else if sec.starts_with("MATERIAL_CARPAINT") {
            if !section_matches_file_and_skin(&kvs, primary_kn5_name, skin) {
                continue;
            }
            let mut materials = Vec::new();
            for m in kv_all(&kvs, "CARPAINTMATERIAL") {
                materials.extend(split_csv(m));
            }
            for m in kv_all(&kvs, "MATERIALS") {
                materials.extend(split_csv(m));
            }
            if !materials.is_empty() {
                let mut props = Vec::new();
                if sec.contains("METALLIC") || sec.contains("CHAMELEON") || sec.contains("FLAKES") {
                    props.push(("extColoredReflection".to_string(), vec![0.40]));
                    props.push(("extExtraSharpLocalReflections".to_string(), vec![0.75]));
                }
                if sec.contains("MATTE") {
                    props.push(("fresnelMaxLevel".to_string(), vec![0.12]));
                    props.push(("ksSpecularEXP".to_string(), vec![16.0]));
                }
                if let Some(ba) = kv_get(&kvs, "BRIGHTNESSADJUSTMENT").and_then(|v| v.parse::<f32>().ok()) {
                    props.push(("brightnessAdjustment".to_string(), vec![ba]));
                }
                if let Some(fm) = kv_get(&kvs, "FRESNELMAX").and_then(|v| v.parse::<f32>().ok()) {
                    props.push(("fresnelMaxLevel".to_string(), vec![fm.clamp(0.02, 1.0)]));
                }
                if let Some(fc) = kv_get(&kvs, "FRESNELC").and_then(|v| v.parse::<f32>().ok()) {
                    props.push(("fresnelC".to_string(), vec![fc.clamp(0.01, 0.5)]));
                }
                if let Some(cs) = kv_get(&kvs, "COLOREDSPECULAR").and_then(|v| v.parse::<f32>().ok()) {
                    props.push(("extColoredReflection".to_string(), vec![cs.clamp(0.0, 1.0)]));
                }
                if !props.is_empty() {
                    out.shader_overrides.push(ShaderOverride {
                        materials,
                        meshes: Vec::new(),
                        shader: None,
                        blend_mode: None,
                        alpha_tested: None,
                        is_transparent: None,
                        resources: Vec::new(),
                        props,
                    });
                }
            }
        } else if sec.starts_with("MATERIAL_ADJUSTMENT") {
            if !section_matches_file_and_skin(&kvs, primary_kn5_name, skin) {
                continue;
            }
            let has_cond = kv_get(&kvs, "CONDITION").is_some();
            let mut materials = Vec::new();
            for m in kv_all(&kvs, "MATERIALS") {
                materials.extend(split_csv(m));
            }
            let mut meshes = Vec::new();
            for m in kv_all(&kvs, "MESHES") {
                meshes.extend(split_csv(m));
            }
            if materials.is_empty() && meshes.is_empty() {
                continue;
            }
            let mut props = Vec::new();
            for i in 0..=8 {
                if let Some(pname) = kv_get(&kvs, &format!("KEY_{i}")) {
                    let vkey = if has_cond { format!("VALUE_{i}_OFF") } else { format!("VALUE_{i}") };
                    if let Some(vstr) = kv_get(&kvs, &vkey) {
                        let nums: Vec<f32> = vstr.split(',').filter_map(|p| p.trim().parse::<f32>().ok()).collect();
                        if !nums.is_empty() {
                            props.push((pname.trim().to_string(), nums));
                        }
                    }
                }
            }
            if !props.is_empty() {
                out.shader_overrides.push(ShaderOverride {
                    materials,
                    meshes,
                    shader: None,
                    blend_mode: None,
                    alpha_tested: None,
                    is_transparent: None,
                    resources: Vec::new(),
                    props,
                });
            }
        }
    }
}

fn parse_blurred_objects(car_dir: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(car_dir.join("data/blurred_objects.ini")) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (sec, kvs) in parse_multi_ini(&text) {
        if sec.starts_with("OBJECT_") {
            let min_speed: f32 = kv_get(&kvs, "MIN_SPEED").and_then(|v| v.parse().ok()).unwrap_or(0.0);
            if min_speed > 0.0 {
                if let Some(name) = kv_get(&kvs, "NAME") {
                    out.push(name.trim().to_string());
                }
            }
        }
    }
    out
}

// ------------------------------------------------------------------ Scene assembly

pub fn find_primary_kn5(car_dir: &Path) -> Result<PathBuf> {
    if let Ok(text) = fs::read_to_string(car_dir.join("data/lods.ini")) {
        for (sec, kvs) in parse_multi_ini(&text) {
            if sec == "LOD_0" {
                if let Some(file) = kv_get(&kvs, "FILE") {
                    let candidate = car_dir.join(file.trim());
                    if candidate.is_file() {
                        return Ok(candidate);
                    }
                }
            }
        }
    }
    let car_id = car_dir.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let direct = car_dir.join(format!("{car_id}.kn5"));
    if direct.is_file() {
        return Ok(direct);
    }
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in fs::read_dir(car_dir)?.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else { continue };
        let lower = name.to_ascii_lowercase();
        if !lower.ends_with(".kn5")
            || lower == "collider.kn5"
            || lower.contains("_lod_b")
            || lower.contains("_lod_c")
            || lower.contains("_lod_d")
        {
            continue;
        }
        let sz = entry.metadata().map(|m| m.len()).unwrap_or(0);
        if best.as_ref().map(|(b, _)| sz > *b).unwrap_or(true) {
            best = Some((sz, p));
        }
    }
    best.map(|(_, p)| p).ok_or_else(|| anyhow!("no primary .kn5 found in {}", car_dir.display()))
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// Fast O(1) check whether a `.kn5` file is encrypted (CSP `__AC_SHADERS_PATCH_KN5ENC` footer
/// or non-standard header magic/version). Decrypted files with plain tool watermarks like
/// `AC_CENTRALE_DECRYPT` return `false`.
pub fn is_kn5_encrypted(path: &Path) -> bool {
    let Ok(mut f) = fs::File::open(path) else { return false };
    let Ok(meta) = f.metadata() else { return false };
    let len = meta.len();
    if len < 14 {
        return true;
    }
    let mut hdr = [0u8; 14];
    if f.read_exact(&mut hdr).is_err() {
        return false;
    }
    if &hdr[..6] != b"sc6969" {
        return true;
    }
    let ver = i32::from_le_bytes([hdr[6], hdr[7], hdr[8], hdr[9]]);
    if !(2..=8).contains(&ver) {
        return true;
    }
    let tail_len = len.min(256) as usize;
    if f.seek(SeekFrom::End(-(tail_len as i64))).is_err() {
        return false;
    }
    let mut tail = vec![0u8; tail_len];
    if f.read_exact(&mut tail).is_err() {
        return false;
    }
    contains_subslice(&tail, b"__AC_SHADERS_PATCH_KN5ENC") || contains_subslice(&tail, b"KN5ENC")
}

/// Sentinel error message returned when a car's 3D model is encrypted or has crystal-scrambled geometry.
pub const ENCRYPTED_3D_SENTINEL: &str = "__ENCRYPTED_3D__";

/// Checks whether a car's primary `.kn5` (the model loaded by the 3D showroom) is encrypted.
pub fn is_car_dir_encrypted(car_dir: &Path) -> bool {
    match find_primary_kn5(car_dir) {
        Ok(p) => is_kn5_encrypted(&p),
        Err(_) => false,
    }
}

/// Detects CSP/AC crystal-scrambled geometry (including files whose footer tag was stripped by
/// failed decryptors such as `AC_CENTRALE_DECRYPT`, leaving vertex normals randomly sign-flipped).
/// Clean cars score ~0–2% inverted pairs / ~0–0.5% normal cancellation; scrambled cars score ~73% / ~58%.
pub fn is_kn5_geometry_scrambled(kn5: &Kn5File) -> bool {
    const MAX_SAMPLE_TRIS: usize = 2000;
    let mut total = 0usize;
    let mut neg_dot = 0usize;
    let mut cancel = 0usize;

    fn walk(node: &Kn5Node, total: &mut usize, neg_dot: &mut usize, cancel: &mut usize) {
        if *total >= MAX_SAMPLE_TRIS || !node.active || is_static_hidden_name(&node.name) {
            return;
        }
        if let Kn5NodeKind::Mesh(m) = &node.kind {
            if m.active && m.is_visible && m.is_renderable && m.verts.len() >= 3 && m.indices.len() >= 3 {
                let tri_count = m.indices.len() / 3;
                let step = (tri_count / 250).max(1) * 3;
                let mut t = 0usize;
                while t + 2 < m.indices.len() && *total < MAX_SAMPLE_TRIS {
                    let i0 = m.indices[t] as usize;
                    let i1 = m.indices[t + 1] as usize;
                    let i2 = m.indices[t + 2] as usize;
                    t += step;
                    if i0 >= m.verts.len() || i1 >= m.verts.len() || i2 >= m.verts.len() {
                        continue;
                    }
                    let v0 = m.verts[i0];
                    let v1 = m.verts[i1];
                    let v2 = m.verts[i2];
                    let n0 = [v0[3], v0[4], v0[5]];
                    let n1 = [v1[3], v1[4], v1[5]];
                    let n2 = [v2[3], v2[4], v2[5]];
                    let l0 = (n0[0] * n0[0] + n0[1] * n0[1] + n0[2] * n0[2]).sqrt();
                    let l1 = (n1[0] * n1[0] + n1[1] * n1[1] + n1[2] * n1[2]).sqrt();
                    let l2 = (n2[0] * n2[0] + n2[1] * n2[1] + n2[2] * n2[2]).sqrt();
                    if !l0.is_finite() || !l1.is_finite() || !l2.is_finite() || l0 < 0.1 || l1 < 0.1 || l2 < 0.1 {
                        continue;
                    }
                    *total += 1;
                    let d01 = (n0[0] * n1[0] + n0[1] * n1[1] + n0[2] * n1[2]) / (l0 * l1);
                    let d12 = (n1[0] * n2[0] + n1[1] * n2[1] + n1[2] * n2[2]) / (l1 * l2);
                    let d20 = (n2[0] * n0[0] + n2[1] * n0[1] + n2[2] * n0[2]) / (l2 * l0);
                    if d01 < -0.2 || d12 < -0.2 || d20 < -0.2 {
                        *neg_dot += 1;
                    }
                    let ax = (n0[0] / l0 + n1[0] / l1 + n2[0] / l2) / 3.0;
                    let ay = (n0[1] / l0 + n1[1] / l1 + n2[1] / l2) / 3.0;
                    let az = (n0[2] / l0 + n1[2] / l1 + n2[2] / l2) / 3.0;
                    if (ax * ax + ay * ay + az * az).sqrt() < 0.45 {
                        *cancel += 1;
                    }
                }
            }
        }
        for ch in &node.children {
            walk(ch, total, neg_dot, cancel);
            if *total >= MAX_SAMPLE_TRIS {
                break;
            }
        }
    }

    walk(&kn5.root, &mut total, &mut neg_dot, &mut cancel);
    total >= 100 && neg_dot * 100 >= total * 35 && cancel * 100 >= total * 25
}

fn is_static_hidden_name(name: &str) -> bool {
    let u = name.to_ascii_uppercase();
    u.contains("_BLUR")
        || u.starts_with("BLUR_")
        || u.starts_with("DAMAGE_GLASS")
        || u == "CINTURE_ON"
        || u.starts_with("COLLIDER")
        || u.starts_with("AC_CREW")
        || u.starts_with("LIGHT_BEAM")
}

fn matches_any(patterns: &[String], name: &str) -> bool {
    patterns.iter().any(|p| csp_match(p, name))
}

fn collect_node_transforms(
    node: &Kn5Node,
    parent: &[f32; 16],
    world_map: &mut HashMap<String, [f32; 16]>,
    dummy_parent_map: &mut HashMap<String, [f32; 16]>,
    mesh_parent_map: &mut HashMap<String, [f32; 16]>,
) {
    let key = node.name.to_ascii_lowercase();
    let world = match &node.kind {
        Kn5NodeKind::Dummy(m) => {
            dummy_parent_map.entry(key.clone()).or_insert(*parent);
            mat4_mul(m, parent)
        }
        Kn5NodeKind::Mesh(_) => {
            mesh_parent_map.entry(key.clone()).or_insert(*parent);
            *parent
        }
    };
    world_map.entry(key).or_insert(world);
    for ch in &node.children {
        collect_node_transforms(ch, &world, world_map, dummy_parent_map, mesh_parent_map);
    }
}

/// Returns true when an inserted `.kn5` contains top-level AC physics wheel rig nodes
/// (`WHEEL_LF`..`WHEEL_RR`). In Assetto Corsa, these nodes are always positioned in car-root
/// space regardless of where `INSERT_AFTER` places them in the scene graph (e.g. under a
/// rotated `CAR` dummy like in `ac_legends_gtc_porsche_911_swb`).
fn is_ac_car_root_rig(root: &Kn5Node) -> bool {
    fn has_wheel_node(node: &Kn5Node, depth: usize) -> bool {
        let u = node.name.trim().to_ascii_uppercase();
        if matches!(u.as_str(), "WHEEL_LF" | "WHEEL_RF" | "WHEEL_LR" | "WHEEL_RR") {
            return true;
        }
        depth < 2 && node.children.iter().any(|ch| has_wheel_node(ch, depth + 1))
    }
    has_wheel_node(root, 0)
}

#[derive(Serialize)]
struct OutMaterial {
    name: String,
    shader: String,
    diffuse_tex: Option<String>,
    detail_tex: Option<String>,
    maps_tex: Option<String>,
    normal_tex: Option<String>,
    use_detail: f32,
    detail_uv_mult: f32,
    ambient: f32,
    diffuse: f32,
    specular: f32,
    spec_exp: f32,
    emissive: [f32; 3],
    fresnel_max: f32,
    fresnel_c: f32,
    fresnel_exp: f32,
    colored_refl: f32,
    extra_sharp_refl: f32,
    reflection_mode: u8,
    uv_mult: f32,
    brightness_adj: f32,
    sun_spec: f32,
    sun_spec_exp: f32,
    blend: u8,
    alpha_test: bool,
    alpha_ref: f32,
    kind: &'static str,
}

#[derive(Serialize)]
struct OutMesh {
    name: String,
    mat: usize,
    v_off: usize,
    v_count: usize,
    i_off: usize,
    i_count: usize,
    transparent: bool,
}

#[derive(Serialize)]
struct OutHeader {
    bbox: [f32; 6],
    materials: Vec<OutMaterial>,
    meshes: Vec<OutMesh>,
}

pub struct BuiltShowroomCar {
    pub payload: Vec<u8>,
    pub textures: BTreeMap<String, Vec<u8>>, // lowercase texture name -> raw bytes
    pub mesh_count: usize,
    pub tri_count: usize,
}

fn is_glass_shader(shader: &str) -> bool {
    let sh = shader.to_ascii_lowercase();
    sh.contains("windscreen") || sh.contains("glass")
}

fn classify_material(m: &Kn5Material) -> &'static str {
    let sh = m.shader.to_ascii_lowercase();
    let nm = m.name.to_ascii_lowercase();
    if is_glass_shader(&m.shader)
        || (m.blend_mode == 1
            && (nm.contains("glass")
                || nm.contains("window")
                || nm.contains("windscreen")
                || nm.contains("lens")
                || nm.contains("visor")
                || nm.contains("vetro")))
    {
        "glass"
    } else if sh.contains("tyre") || nm.contains("tyre") || nm.contains("tire") || nm.contains("rubber") {
        "rubber"
    } else if m.alpha_tested
        || nm.contains("grill")
        || nm.contains("mesh")
        || nm.contains("vent")
        || nm.contains("carbon")
        || nm.contains("underbody")
        || nm.contains("plastic")
        || nm.contains("leather")
        || nm.contains("alcantara")
        || nm.contains("carpet")
        || nm.contains("fabric")
        || nm.contains("seat")
        || nm.contains("dash")
    {
        "matte"
    } else if (nm.contains("chrome") || nm.contains("mirror") || nm.contains("cromo"))
        && !nm.contains("paint")
        && !nm.contains("body")
        && !nm.contains("livery")
    {
        "chrome"
    } else if sh.contains("carpaint")
        || sh.contains("damage_dirt")
        || nm.contains("body")
        || nm.contains("paint")
        || nm.contains("chassi")
        || nm.contains("livery")
        || nm.contains("skin")
        || (sh.contains("multimap") && (m.fresnel_max >= 0.14 || m.fresnel_c >= 0.14))
        || (m.fresnel_max >= 0.35 && m.fresnel_c < 0.45)
    {
        "paint"
    } else if m.fresnel_c >= 0.45 && m.fresnel_max >= 0.90 && m.specular >= 0.7 {
        "chrome"
    } else if m.emissive[0] > 0.5 || m.emissive[1] > 0.5 || m.emissive[2] > 0.5 {
        "light"
    } else {
        "matte"
    }
}

fn resolve_extra_file(rule_base: &Path, car_dir: &Path, skin: &str, filename: &str) -> Option<PathBuf> {
    let candidates = [
        car_dir.join("skins").join(skin).join(filename),
        rule_base.join(filename),
        car_dir.join("extension").join(filename),
        car_dir.join(filename),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

fn is_dummy_tex(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    let stem = Path::new(&l).file_stem().and_then(|s| s.to_str()).unwrap_or(&l);
    matches!(stem, "flat_nm" | "flat-nm" | "flatnm" | "null" | "blank" | "none")
}

fn mat_selector_matches(pattern: &str, mat: &Kn5Material) -> bool {
    let trimmed = pattern.trim();
    if let Some(sh_pat) = trimmed.strip_prefix("shader:").or_else(|| trimmed.strip_prefix("SHADER:")) {
        return csp_match(sh_pat, &mat.shader);
    }
    csp_match(trimmed, &mat.name)
}

fn apply_single_override(
    mat: &mut Kn5Material,
    ov: &ShaderOverride,
    car_dir: &Path,
    skin: &str,
    tex_pool: &mut HashMap<String, Vec<u8>>,
) {
    if let Some(ref sh) = ov.shader {
        mat.shader = sh.clone();
        let shl = sh.to_ascii_lowercase();
        if shl.contains("perpixelat") || shl.ends_with("_at") {
            mat.alpha_tested = true;
        }
        if shl.contains("windscreen") || shl.contains("alpha") {
            mat.blend_mode = 1;
        }
    }
    if let Some(bm) = ov.blend_mode {
        mat.blend_mode = bm;
    }
    if let Some(at) = ov.alpha_tested {
        mat.alpha_tested = at;
    }
    if let Some(tr) = ov.is_transparent {
        mat.force_transparent = Some(tr);
    }
    for (slot, base_dir, fname) in &ov.resources {
        if let Some(path) = resolve_extra_file(base_dir, car_dir, skin, fname) {
            if let Ok(bytes) = fs::read(&path) {
                let key = fname.to_ascii_lowercase();
                tex_pool.insert(key.clone(), bytes);
                match slot.as_str() {
                    "txdiffuse" => mat.diffuse_tex = Some(key),
                    "txdetail" => mat.detail_tex = Some(key),
                    "txmaps" => mat.maps_tex = Some(key),
                    "txnormal" => mat.normal_tex = Some(key),
                    _ => {}
                }
            }
        }
    }
    for (pname, vals) in &ov.props {
        match pname.as_str() {
            "ksAmbient" if !vals.is_empty() => mat.ambient = vals[0],
            "ksDiffuse" if !vals.is_empty() => mat.diffuse = vals[0],
            "ksSpecular" if !vals.is_empty() => mat.specular = vals[0],
            "ksSpecularEXP" if !vals.is_empty() => mat.spec_exp = vals[0],
            "ksAlphaRef" if !vals.is_empty() => mat.alpha_ref = vals[0],
            "fresnelMaxLevel" if !vals.is_empty() => mat.fresnel_max = vals[0],
            "fresnelC" if !vals.is_empty() => mat.fresnel_c = vals[0],
            "fresnelEXP" if !vals.is_empty() => mat.fresnel_exp = vals[0].clamp(0.5, 16.0),
            "extColoredReflection" | "extColoredBaseReflection" if !vals.is_empty() => mat.colored_refl = vals[0].clamp(0.0, 1.0),
            "extExtraSharpLocalReflections" if !vals.is_empty() => mat.extra_sharp_refl = vals[0].clamp(0.0, 2.0),
            "isAdditive" if !vals.is_empty() => mat.reflection_mode = vals[0].round().clamp(0.0, 2.0) as u8,
            "diffuseMult" if !vals.is_empty() => mat.uv_mult = if vals[0].abs() > 0.001 { vals[0] } else { 1.0 },
            "brightnessAdjustment" if !vals.is_empty() => mat.brightness_adj = vals[0].clamp(0.15, 2.0),
            "sunSpecular" if !vals.is_empty() => mat.sun_spec = vals[0].clamp(0.0, 20.0),
            "sunSpecularEXP" if !vals.is_empty() => mat.sun_spec_exp = vals[0].clamp(2.0, 512.0),
            "useDetail" if !vals.is_empty() => mat.use_detail = vals[0],
            "detailUVMultiplier" if !vals.is_empty() => mat.detail_uv_mult = vals[0],
            "ksEmissive" if vals.len() >= 3 => mat.emissive = [vals[0], vals[1], vals[2]],
            "ksEmissive" if vals.len() == 1 => mat.emissive = [vals[0], vals[0], vals[0]],
            _ => {}
        }
    }
}

fn apply_shader_overrides(
    mats: &mut Vec<Kn5Material>,
    root: &mut Kn5Node,
    overrides: &[ShaderOverride],
    car_dir: &Path,
    skin: &str,
    tex_pool: &mut HashMap<String, Vec<u8>>,
) {
    // 1. Material-wide overrides (no MESHES filter)
    for ov in overrides {
        if !ov.meshes.is_empty() {
            continue;
        }
        for mat in mats.iter_mut() {
            if ov.materials.iter().any(|p| mat_selector_matches(p, mat)) {
                apply_single_override(mat, ov, car_dir, skin, tex_pool);
            }
        }
    }
    // 2. Mesh-targeted overrides (clone material per affected mesh so sibling meshes stay intact)
    let mesh_ovs: Vec<&ShaderOverride> = overrides.iter().filter(|ov| !ov.meshes.is_empty()).collect();
    if mesh_ovs.is_empty() {
        return;
    }
    fn walk_mesh_ov(
        node: &mut Kn5Node,
        mats: &mut Vec<Kn5Material>,
        mesh_ovs: &[&ShaderOverride],
        car_dir: &Path,
        skin: &str,
        tex_pool: &mut HashMap<String, Vec<u8>>,
    ) {
        if let Kn5NodeKind::Mesh(ref mut mesh) = node.kind {
            let matching: Vec<&&ShaderOverride> = mesh_ovs
                .iter()
                .filter(|ov| {
                    let mesh_ok = ov.meshes.iter().any(|p| csp_match(p, &mesh.name));
                    let mat_ok = ov.materials.is_empty()
                        || mats
                            .get(mesh.material_id)
                            .map(|m| ov.materials.iter().any(|p| mat_selector_matches(p, m)))
                            .unwrap_or(false);
                    mesh_ok && mat_ok
                })
                .collect();
            if !matching.is_empty() {
                if let Some(base) = mats.get(mesh.material_id).cloned() {
                    let mut cloned = base;
                    for ov in matching {
                        apply_single_override(&mut cloned, ov, car_dir, skin, tex_pool);
                    }
                    let new_id = mats.len();
                    mats.push(cloned);
                    mesh.material_id = new_id;
                }
            }
        }
        for ch in &mut node.children {
            walk_mesh_ov(ch, mats, mesh_ovs, car_dir, skin, tex_pool);
        }
    }
    walk_mesh_ov(root, mats, &mesh_ovs, car_dir, skin, tex_pool);
}

fn load_skin_texture_overrides(
    car_dir: &Path,
    skin: &str,
    tex_pool: &mut HashMap<String, Vec<u8>>,
) {
    let skin_dir = car_dir.join("skins").join(skin);
    let Ok(rd) = fs::read_dir(&skin_dir) else { return };
    let mut stem_to_keys: HashMap<String, Vec<String>> = HashMap::new();
    for k in tex_pool.keys() {
        let stem = Path::new(k).file_stem().and_then(|s| s.to_str()).unwrap_or(k).to_ascii_lowercase();
        stem_to_keys.entry(stem).or_default().push(k.clone());
    }
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(fname) = p.file_name().and_then(|s| s.to_str()) else { continue };
        let lower = fname.to_ascii_lowercase();
        if !(lower.ends_with(".dds") || lower.ends_with(".png") || lower.ends_with(".jpg") || lower.ends_with(".jpeg")) {
            continue;
        }
        if lower == "preview.jpg" || lower == "preview.png" || lower == "livery.png" || lower == "livery.jpg" {
            continue;
        }
        files.push((lower, p));
    }
    // Process non-DDS first so DDS always wins on stem fallback (e.g. skin has both ext_bodyao.dds & ext_bodyao.png).
    files.sort_by_key(|(l, _)| if l.ends_with(".dds") { 1 } else { 0 });
    let exact_names: BTreeSet<String> = files.iter().map(|(l, _)| l.clone()).collect();
    for (lower, p) in files {
        let Ok(bytes) = fs::read(&p) else { continue };
        if bytes.is_empty() {
            continue;
        }
        tex_pool.insert(lower.clone(), bytes.clone());
        let stem = Path::new(&lower).file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
        if let Some(keys) = stem_to_keys.get(&stem) {
            for k in keys {
                if k != &lower && !exact_names.contains(k) {
                    tex_pool.insert(k.clone(), bytes.clone());
                }
            }
        }
    }
}

struct EmitCtx<'a> {
    materials_offset: usize,
    materials: &'a [Kn5Material],
    hide_patterns: &'a [String],
    out_meshes: &'a mut Vec<OutMesh>,
    bin_buf: &'a mut Vec<u8>,
    mesh_bounds: &'a mut Vec<([f32; 3], [f32; 3], usize)>,
    tri_count: &'a mut usize,
}

fn compute_robust_bbox(bounds: &[([f32; 3], [f32; 3], usize)]) -> [f32; 6] {
    let default_bbox = [-1.0, 0.0, -2.0, 1.0, 1.2, 2.0];
    // Filter out collapsed/degenerate point-meshes and extreme >20m stray artifacts
    let valid: Vec<&([f32; 3], [f32; 3], usize)> = bounds
        .iter()
        .filter(|(mn, mx, vc)| {
            *vc > 0
                && mn.iter().all(|v| v.is_finite() && v.abs() < 20.0)
                && mx.iter().all(|v| v.is_finite() && v.abs() < 20.0)
                && ((mx[0] - mn[0]) + (mx[1] - mn[1]) + (mx[2] - mn[2])) > 1e-3
        })
        .collect();
    if valid.is_empty() {
        return default_bbox;
    }
    let total_v: usize = valid.iter().map(|(_, _, vc)| *vc).sum();
    let wmedian = |axis: usize| -> f32 {
        let mut pts: Vec<(f32, usize)> = valid.iter().map(|(mn, mx, vc)| ((mn[axis] + mx[axis]) * 0.5, *vc)).collect();
        pts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let half = total_v / 2;
        let mut acc = 0usize;
        for (val, w) in pts {
            acc += w;
            if acc >= half {
                return val;
            }
        }
        0.0
    };
    let med = [wmedian(0), wmedian(1), wmedian(2)];
    let mut bbox = [f32::INFINITY, f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    let mut used = false;
    for (mn, mx, vc) in &valid {
        let small = *vc * 20 < total_v; // < 5% of total vertices
        let cx = (mn[0] + mx[0]) * 0.5;
        let cy = (mn[1] + mx[1]) * 0.5;
        let cz = (mn[2] + mx[2]) * 0.5;
        let outlier = small
            && ((cx - med[0]).abs() > 3.5
                || (cy - med[1]) > 3.0
                || (cy - med[1]) < -2.2
                || (cz - med[2]).abs() > 5.5
                || (mx[0] - med[0]).abs() > 4.2
                || (mn[0] - med[0]).abs() > 4.2
                || (mx[1] - med[1]) > 3.8
                || (mn[1] - med[1]) < -2.5
                || (mx[2] - med[2]).abs() > 6.5
                || (mn[2] - med[2]).abs() > 6.5);
        if outlier {
            continue;
        }
        for k in 0..3 {
            bbox[k] = bbox[k].min(mn[k]);
            bbox[k + 3] = bbox[k + 3].max(mx[k]);
        }
        used = true;
    }
    if !used {
        for (mn, mx, _) in &valid {
            for k in 0..3 {
                bbox[k] = bbox[k].min(mn[k]);
                bbox[k + 3] = bbox[k + 3].max(mx[k]);
            }
        }
    }
    if bbox[0].is_finite() { bbox } else { default_bbox }
}

fn is_static_rim_node(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_uppercase().as_str(),
        "RIM_LF" | "RIM_RF" | "RIM_LR" | "RIM_RR"
    )
}

fn emit_node(node: &Kn5Node, parent: &[f32; 16], ctx: &mut EmitCtx<'_>) {
    // At standstill (showroom), AC's blurred_objects system forces static RIM_LF..RR active even if exported inactive.
    let active = node.active || is_static_rim_node(&node.name);
    if !active || is_static_hidden_name(&node.name) || matches_any(ctx.hide_patterns, &node.name) {
        return;
    }
    let world = match &node.kind {
        Kn5NodeKind::Dummy(m) => mat4_mul(m, parent),
        Kn5NodeKind::Mesh(mesh) => {
            if mesh.active && mesh.is_visible && mesh.is_renderable && !mesh.verts.is_empty() && mesh.indices.len() >= 3 {
                let mat_idx = mesh.material_id.min(ctx.materials.len().saturating_sub(1));
                let mat = ctx.materials.get(mat_idx);
                // Hide crash-damage broken glass overlay meshes in showroom.
                if mat.map(|m| m.shader.eq_ignore_ascii_case("ksBrokenGlass")).unwrap_or(false) {
                    return;
                }
                // Only render in the alpha-blend transparent pass when the material actually uses
                // alpha blending (blend_mode == 1) or a glass/alpha shader. Never treat AC's
                // `isAdditive` (reflection blend mode) as alpha transparency!
                let transparent = match mat.and_then(|m| m.force_transparent) {
                    Some(false) => false,
                    Some(true) => mat.map(|m| m.blend_mode == 1 || is_glass_shader(&m.shader)).unwrap_or(false),
                    None => mat.map(|m| m.blend_mode == 1 || is_glass_shader(&m.shader)).unwrap_or(false),
                };
                let flip_winding = mat3_det(parent) < 0.0;

                // Align vertex offset to 4 bytes
                while ctx.bin_buf.len() % 4 != 0 {
                    ctx.bin_buf.push(0);
                }
                let v_off = ctx.bin_buf.len();
                let tri_indices = (mesh.indices.len() / 3) * 3;
                // Only vertices actually referenced by drawn triangles may contribute to the
                // bounding box — many 3ds Max / ksEditor exports retain thousands of orphan
                // unreferenced vertices in `mesh.verts` that otherwise drag `minY` below the tires.
                let mut used_verts = vec![false; mesh.verts.len()];
                let mut used_count = 0usize;
                for &idx in &mesh.indices[..tri_indices] {
                    let i = idx as usize;
                    if i < used_verts.len() && !used_verts[i] {
                        used_verts[i] = true;
                        used_count += 1;
                    }
                }
                let mut local_min = [f32::INFINITY; 3];
                let mut local_max = [f32::NEG_INFINITY; 3];
                for (vi, v) in mesh.verts.iter().enumerate() {
                    let p = transform_pos([v[0], v[1], v[2]], parent);
                    let n = transform_normal([v[3], v[4], v[5]], parent);
                    if used_verts[vi] {
                        for k in 0..3 {
                            if p[k].is_finite() {
                                local_min[k] = local_min[k].min(p[k]);
                                local_max[k] = local_max[k].max(p[k]);
                            }
                        }
                    }
                    for f in [p[0], p[1], p[2], n[0], n[1], n[2], v[6], v[7]] {
                        ctx.bin_buf.extend_from_slice(&f.to_le_bytes());
                    }
                }
                if local_min[0].is_finite() && !transparent && used_count > 0 {
                    ctx.mesh_bounds.push((local_min, local_max, used_count));
                }

                let i_off = ctx.bin_buf.len();
                if flip_winding {
                    for tri in mesh.indices[..tri_indices].chunks_exact(3) {
                        ctx.bin_buf.extend_from_slice(&tri[0].to_le_bytes());
                        ctx.bin_buf.extend_from_slice(&tri[2].to_le_bytes());
                        ctx.bin_buf.extend_from_slice(&tri[1].to_le_bytes());
                    }
                } else {
                    for &idx in &mesh.indices[..tri_indices] {
                        ctx.bin_buf.extend_from_slice(&idx.to_le_bytes());
                    }
                }
                *ctx.tri_count += tri_indices / 3;
                ctx.out_meshes.push(OutMesh {
                    name: mesh.name.clone(),
                    mat: ctx.materials_offset + mat_idx,
                    v_off,
                    v_count: mesh.verts.len(),
                    i_off,
                    i_count: tri_indices,
                    transparent,
                });
            }
            *parent
        }
    };
    for ch in &node.children {
        emit_node(ch, &world, ctx);
    }
}

/// Build the complete 3D showroom scene for a car and skin, applying CSP `ext_config.ini` rules.
pub fn build_showroom_car(ac_root: &Path, car_id: &str, skin: &str) -> Result<BuiltShowroomCar> {
    build_showroom_car_opts(ac_root, car_id, skin, false)
}

/// Same as `build_showroom_car`, with an option to bypass encrypted/scrambled-geometry rejection
/// when the user explicitly requests 3D for an encrypted car.
pub fn build_showroom_car_opts(
    ac_root: &Path,
    car_id: &str,
    skin: &str,
    allow_encrypted: bool,
) -> Result<BuiltShowroomCar> {
    let car_dir = ac_root.join("content/cars").join(car_id);
    if !car_dir.is_dir() {
        bail!("car folder not found: {car_id}");
    }
    let primary_path = find_primary_kn5(&car_dir)?;
    if !allow_encrypted && is_kn5_encrypted(&primary_path) {
        bail!("{ENCRYPTED_3D_SENTINEL}");
    }
    let primary_name = primary_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();

    let raw = fs::read(&primary_path)?;
    let mut primary = parse_kn5(&raw)?;
    if !allow_encrypted && is_kn5_geometry_scrambled(&primary) {
        bail!("{ENCRYPTED_3D_SENTINEL}");
    }

    // Parse CSP ext_config.ini (car extension first, then skin-specific override) + blurred_objects.ini
    let mut csp = CspConfig::default();
    csp.hide_base.extend(parse_blurred_objects(&car_dir));
    parse_ext_config_into(&car_dir.join("extension/ext_config.ini"), &car_dir, &primary_name, skin, &mut csp, 0);
    if !skin.is_empty() {
        parse_ext_config_into(&car_dir.join("skins").join(skin).join("ext_config.ini"), &car_dir, &primary_name, skin, &mut csp, 0);
    }

    // Collect world & parent transforms of every node in the primary KN5:
    // - INSERT_IN attaches as a child of the target (uses target's world transform)
    // - INSERT_AFTER attaches as a sibling of the target (uses target mesh's parent transform,
    //   falling back to target dummy's parent transform if no mesh shares the name).
    let mut node_transforms: HashMap<String, [f32; 16]> = HashMap::new();
    let mut dummy_parent_transforms: HashMap<String, [f32; 16]> = HashMap::new();
    let mut mesh_parent_transforms: HashMap<String, [f32; 16]> = HashMap::new();
    collect_node_transforms(
        &primary.root,
        &IDENTITY,
        &mut node_transforms,
        &mut dummy_parent_transforms,
        &mut mesh_parent_transforms,
    );

    // Master texture pool: start with primary KN5 embedded textures
    let mut tex_pool: HashMap<String, Vec<u8>> = std::mem::take(&mut primary.textures);

    // Parse inserted KN5 files from CSP [MODEL_REPLACEMENT_...]
    let mut inserted_kn5s: Vec<(Kn5File, [f32; 16])> = Vec::new();
    for rule in &csp.inserts {
        let Some(ins_path) = resolve_extra_file(&rule.base_dir, &car_dir, skin, &rule.file) else {
            continue;
        };
        let Ok(ins_raw) = fs::read(&ins_path) else { continue };
        let Ok(mut ins_kn5) = parse_kn5(&ins_raw) else { continue };
        // Merge inserted textures (don't clobber existing unless absent; skin overrides run after!)
        for (k, v) in std::mem::take(&mut ins_kn5.textures) {
            tex_pool.entry(k).or_insert(v);
        }
        let anchor = if let Some(ref target) = rule.insert_in {
            node_transforms.get(&target.to_ascii_lowercase()).copied().unwrap_or(IDENTITY)
        } else if is_ac_car_root_rig(&ins_kn5.root) {
            IDENTITY
        } else if let Some(ref target) = rule.insert_after {
            let key = target.to_ascii_lowercase();
            mesh_parent_transforms
                .get(&key)
                .or_else(|| dummy_parent_transforms.get(&key))
                .copied()
                .unwrap_or(IDENTITY)
        } else {
            IDENTITY
        };
        let local_trs = mat4_trs(rule.offset, rule.rotation, rule.scale);
        let world = mat4_mul(&local_trs, &anchor);
        inserted_kn5s.push((ins_kn5, world));
    }

    // Apply skin texture overrides (livery, rims, decals, etc.) on top of all embedded textures
    if !skin.is_empty() {
        load_skin_texture_overrides(&car_dir, skin, &mut tex_pool);
    }

    // Apply CSP [SHADER_REPLACEMENT_...] & [MATERIAL_ADJUSTMENT_...] to both primary & inserted models
    apply_shader_overrides(&mut primary.materials, &mut primary.root, &csp.shader_overrides, &car_dir, skin, &mut tex_pool);
    for (ins, _) in &mut inserted_kn5s {
        apply_shader_overrides(&mut ins.materials, &mut ins.root, &csp.shader_overrides, &car_dir, skin, &mut tex_pool);
    }

    // Emit geometry
    let mut all_materials: Vec<OutMaterial> = Vec::new();
    let mut out_meshes: Vec<OutMesh> = Vec::new();
    let mut bin_buf: Vec<u8> = Vec::new();
    let mut mesh_bounds: Vec<([f32; 3], [f32; 3], usize)> = Vec::new();
    let mut tri_count = 0usize;

    let mut base_hide = csp.hide_base.clone();
    base_hide.extend(csp.hide_all.iter().cloned());

    let push_mats = |src: &[Kn5Material], dst: &mut Vec<OutMaterial>| -> usize {
        let off = dst.len();
        for m in src {
            let clean_opt = |o: &Option<String>| -> Option<String> {
                o.as_ref().map(|s| s.to_ascii_lowercase()).filter(|s| !is_dummy_tex(s))
            };
            dst.push(OutMaterial {
                name: m.name.clone(),
                shader: m.shader.clone(),
                diffuse_tex: m.diffuse_tex.as_ref().map(|s| s.to_ascii_lowercase()).filter(|s| !s.is_empty()),
                detail_tex: if m.use_detail > 0.01 { clean_opt(&m.detail_tex) } else { None },
                maps_tex: clean_opt(&m.maps_tex),
                normal_tex: clean_opt(&m.normal_tex),
                use_detail: m.use_detail,
                detail_uv_mult: if m.detail_uv_mult.abs() > 0.001 { m.detail_uv_mult } else { 1.0 },
                ambient: m.ambient,
                diffuse: m.diffuse,
                specular: m.specular,
                spec_exp: m.spec_exp,
                emissive: m.emissive,
                fresnel_max: m.fresnel_max,
                fresnel_c: m.fresnel_c,
                fresnel_exp: m.fresnel_exp,
                colored_refl: m.colored_refl,
                extra_sharp_refl: m.extra_sharp_refl,
                reflection_mode: m.reflection_mode,
                uv_mult: if m.shader.to_ascii_lowercase().contains("uvmult") { m.uv_mult } else { 1.0 },
                brightness_adj: m.brightness_adj,
                sun_spec: m.sun_spec,
                sun_spec_exp: m.sun_spec_exp,
                blend: m.blend_mode,
                alpha_test: m.alpha_tested,
                alpha_ref: m.alpha_ref,
                kind: classify_material(m),
            });
        }
        off
    };

    let base_mat_off = push_mats(&primary.materials, &mut all_materials);
    {
        let mut ctx = EmitCtx {
            materials_offset: base_mat_off,
            materials: &primary.materials,
            hide_patterns: &base_hide,
            out_meshes: &mut out_meshes,
            bin_buf: &mut bin_buf,
            mesh_bounds: &mut mesh_bounds,
            tri_count: &mut tri_count,
        };
        emit_node(&primary.root, &IDENTITY, &mut ctx);
    }

    for (ins, world) in &inserted_kn5s {
        let ins_mat_off = push_mats(&ins.materials, &mut all_materials);
        let mut ctx = EmitCtx {
            materials_offset: ins_mat_off,
            materials: &ins.materials,
            hide_patterns: &csp.hide_all,
            out_meshes: &mut out_meshes,
            bin_buf: &mut bin_buf,
            mesh_bounds: &mut mesh_bounds,
            tri_count: &mut tri_count,
        };
        emit_node(&ins.root, world, &mut ctx);
    }

    let bbox = compute_robust_bbox(&mesh_bounds);

    if out_meshes.is_empty() {
        bail!("no renderable meshes in {}", primary_name);
    }

    // Keep only textures actually referenced by emitted meshes so RAM stays lean.
    let used_mats: BTreeSet<usize> = out_meshes.iter().map(|m| m.mat).collect();
    let mut used_textures: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut collect_tex = |tname: &str| {
        if used_textures.contains_key(tname) {
            return;
        }
        if let Some(bytes) = tex_pool.get(tname) {
            if !bytes.is_empty() {
                used_textures.insert(tname.to_string(), bytes.clone());
                return;
            }
        }
        let fallback = car_dir.join("texture").join(tname);
        if let Ok(bytes) = fs::read(&fallback) {
            if !bytes.is_empty() {
                used_textures.insert(tname.to_string(), bytes);
                return;
            }
        }
        if tex_pool.contains_key(tname) {
            used_textures.insert(tname.to_string(), Vec::new());
        }
    };
    for mat_idx in used_mats {
        if let Some(m) = all_materials.get(mat_idx) {
            if let Some(ref s) = m.diffuse_tex { collect_tex(s); }
            if let Some(ref s) = m.detail_tex { collect_tex(s); }
            if let Some(ref s) = m.maps_tex { collect_tex(s); }
            if let Some(ref s) = m.normal_tex { collect_tex(s); }
        }
    }

    let header = OutHeader { bbox, materials: all_materials, meshes: out_meshes };
    let header_bytes = serde_json::to_vec(&header)?;
    let pad = (4 - (header_bytes.len() % 4)) % 4;
    let mut payload = Vec::with_capacity(4 + header_bytes.len() + pad + bin_buf.len());
    payload.extend_from_slice(&((header_bytes.len() + pad) as u32).to_le_bytes());
    payload.extend_from_slice(&header_bytes);
    payload.resize(payload.len() + pad, b' ');
    payload.extend_from_slice(&bin_buf);

    Ok(BuiltShowroomCar {
        payload,
        textures: used_textures,
        mesh_count: header.meshes.len(),
        tri_count,
    })
}

/// Checks whether a car's geometry and shader overrides are independent of the chosen skin
/// (i.e. switching skins only swaps texture files inside `skins/<skin>/`).
pub fn car_skin_is_independent(ac_root: &Path, car_id: &str, skin: &str) -> bool {
    let car_dir = ac_root.join("content/cars").join(car_id);
    if !skin.is_empty() && car_dir.join("skins").join(skin).join("ext_config.ini").is_file() {
        return false;
    }
    let ext_cfg = car_dir.join("extension/ext_config.ini");
    if let Ok(text) = fs::read_to_string(&ext_cfg) {
        let up = text.to_ascii_uppercase();
        if up.contains("SKINS") || up.contains("RESOURCE_FILE_") {
            return false;
        }
    }
    true
}

fn hash_file_meta(h: &mut u64, p: &Path) {
    let mix = |h: &mut u64, v: u64| {
        *h ^= v;
        *h = h.wrapping_mul(0x100000001b3);
    };
    match fs::metadata(p) {
        Ok(m) => {
            mix(h, m.len());
            let mt = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            mix(h, mt);
        }
        Err(_) => mix(h, 0),
    }
}

/// Fast metadata fingerprint for disk-cache invalidation (KN5 + ext_config + blurred_objects).
pub fn car_source_fingerprint(ac_root: &Path, car_id: &str, skin: &str, skin_independent: bool) -> u64 {
    let car_dir = ac_root.join("content/cars").join(car_id);
    let mut h: u64 = 0xcbf29ce484222325;
    if let Ok(kn5_path) = find_primary_kn5(&car_dir) {
        for &b in kn5_path.to_string_lossy().as_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        hash_file_meta(&mut h, &kn5_path);
    }
    hash_file_meta(&mut h, &car_dir.join("extension/ext_config.ini"));
    hash_file_meta(&mut h, &car_dir.join("extension/materials.ini"));
    hash_file_meta(&mut h, &car_dir.join("data/blurred_objects.ini"));
    hash_file_meta(&mut h, &car_dir.join("data/tyres.ini"));
    if !skin_independent && !skin.is_empty() {
        hash_file_meta(&mut h, &car_dir.join("skins").join(skin).join("ext_config.ini"));
    }
    h
}

/// Lists texture keys inside `base_textures` that `skin` would override (without reading file bodies).
fn skin_override_files(car_dir: &Path, skin: &str) -> Vec<(String, PathBuf)> {
    let skin_dir = car_dir.join("skins").join(skin);
    let Ok(rd) = fs::read_dir(&skin_dir) else { return Vec::new() };
    let mut files = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(fname) = p.file_name().and_then(|s| s.to_str()) else { continue };
        let lower = fname.to_ascii_lowercase();
        if !(lower.ends_with(".dds") || lower.ends_with(".png") || lower.ends_with(".jpg") || lower.ends_with(".jpeg")) {
            continue;
        }
        if lower == "preview.jpg" || lower == "preview.png" || lower == "livery.png" || lower == "livery.jpg" {
            continue;
        }
        files.push((lower, p));
    }
    files.sort_by_key(|(l, _)| if l.ends_with(".dds") { 1 } else { 0 });
    files
}

fn stem_index(base_textures: &BTreeMap<String, Vec<u8>>) -> HashMap<String, Vec<String>> {
    let mut stem_to_keys: HashMap<String, Vec<String>> = HashMap::new();
    for k in base_textures.keys() {
        let stem = Path::new(k).file_stem().and_then(|s| s.to_str()).unwrap_or(k).to_ascii_lowercase();
        stem_to_keys.entry(stem).or_default().push(k.clone());
    }
    stem_to_keys
}

/// Reads skin texture overrides for keys present in `base_textures` (exact match + DDS-winning stem fallback).
pub fn skin_overrides_map(
    ac_root: &Path,
    car_id: &str,
    skin: &str,
    base_textures: &BTreeMap<String, Vec<u8>>,
) -> BTreeMap<String, Vec<u8>> {
    if skin.is_empty() || base_textures.is_empty() {
        return BTreeMap::new();
    }
    let car_dir = ac_root.join("content/cars").join(car_id);
    let files = skin_override_files(&car_dir, skin);
    if files.is_empty() {
        return BTreeMap::new();
    }
    let stem_to_keys = stem_index(base_textures);
    let exact_names: BTreeSet<String> = files.iter().map(|(l, _)| l.clone()).collect();
    let mut out = BTreeMap::new();
    for (lower, p) in files {
        let mut targets = Vec::new();
        if base_textures.contains_key(&lower) {
            targets.push(lower.clone());
        }
        let stem = Path::new(&lower).file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
        if let Some(keys) = stem_to_keys.get(&stem) {
            for k in keys {
                if k != &lower && !exact_names.contains(k) {
                    targets.push(k.clone());
                }
            }
        }
        if targets.is_empty() {
            continue;
        }
        let Ok(bytes) = fs::read(&p) else { continue };
        if bytes.is_empty() {
            continue;
        }
        for t in targets {
            out.insert(t, bytes.clone());
        }
    }
    out
}

/// Computes the exact texture delta needed when switching from `prev_skin` to `new_skin`
/// on the same skin-independent car (new skin textures + base reverts for keys no longer overridden).
pub fn skin_delta_textures(
    ac_root: &Path,
    car_id: &str,
    prev_skin: &str,
    new_skin: &str,
    base_textures: &BTreeMap<String, Vec<u8>>,
) -> BTreeMap<String, Vec<u8>> {
    let mut delta = skin_overrides_map(ac_root, car_id, new_skin, base_textures);
    if !prev_skin.is_empty() && prev_skin != new_skin {
        let car_dir = ac_root.join("content/cars").join(car_id);
        let prev_files = skin_override_files(&car_dir, prev_skin);
        if !prev_files.is_empty() {
            let stem_to_keys = stem_index(base_textures);
            let exact_names: BTreeSet<String> = prev_files.iter().map(|(l, _)| l.clone()).collect();
            for (lower, _) in prev_files {
                if base_textures.contains_key(&lower) && !delta.contains_key(&lower) {
                    if let Some(b) = base_textures.get(&lower) {
                        delta.insert(lower.clone(), b.clone());
                    }
                }
                let stem = Path::new(&lower).file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
                if let Some(keys) = stem_to_keys.get(&stem) {
                    for k in keys {
                        if k != &lower && !exact_names.contains(k) && !delta.contains_key(k) {
                            if let Some(b) = base_textures.get(k) {
                                delta.insert(k.clone(), b.clone());
                            }
                        }
                    }
                }
            }
        }
    }
    delta
}

/// Packs a texture map into a single binary buffer:
/// `[u32 count]` followed by `[u16 name_len][name_utf8][u32 data_len][raw_bytes]` per entry.
pub fn pack_tex_bundle(textures: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let est: usize = 4 + textures.iter().map(|(k, v)| 6 + k.len() + v.len()).sum::<usize>();
    let mut out = Vec::with_capacity(est);
    out.extend_from_slice(&(textures.len() as u32).to_le_bytes());
    for (name, bytes) in textures {
        let nb = name.as_bytes();
        let nlen = nb.len().min(u16::MAX as usize);
        out.extend_from_slice(&(nlen as u16).to_le_bytes());
        out.extend_from_slice(&nb[..nlen]);
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(bytes);
    }
    out
}

/// Packs geometry payload + all referenced textures into one atomic `PC3B` HTTP response:
/// `[4B "PC3B"][1B flags][u32 payload_len][payload][packed_tex_bundle]`
pub fn pack_model_and_textures(
    payload: &[u8],
    textures: &BTreeMap<String, Vec<u8>>,
    skin_fast: bool,
) -> Vec<u8> {
    let tex_est: usize = 4 + textures.iter().map(|(k, v)| 6 + k.len() + v.len()).sum::<usize>();
    let mut out = Vec::with_capacity(9 + payload.len() + tex_est);
    out.extend_from_slice(b"PC3B");
    out.push(if skin_fast { 1 } else { 0 });
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out.extend_from_slice(&(textures.len() as u32).to_le_bytes());
    for (name, bytes) in textures {
        let nb = name.as_bytes();
        let nlen = nb.len().min(u16::MAX as usize);
        out.extend_from_slice(&(nlen as u16).to_le_bytes());
        out.extend_from_slice(&nb[..nlen]);
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(bytes);
    }
    out
}

// ------------------------------------------------------------------ On-disk mini 3D cache

const DISK_CACHE_MAGIC: &[u8; 4] = b"PCC3";
const DISK_CACHE_VER: u32 = 12;
const MAX_DISK_CACHE_BYTES: u64 = 320 * 1024 * 1024;
const TARGET_DISK_CACHE_BYTES: u64 = 256 * 1024 * 1024;

pub fn cache3d_dir() -> PathBuf {
    crate::play::exe_dir().join("cache3d")
}

fn disk_cache_filename(cache_key: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in cache_key.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    let clean: String = cache_key
        .chars()
        .take(40)
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    format!("{clean}_{h:016x}.pcc3d")
}

pub fn load_disk_cache(cache_key: &str, expected_fp: u64) -> Option<(Vec<u8>, BTreeMap<String, Vec<u8>>)> {
    let path = cache3d_dir().join(disk_cache_filename(cache_key));
    let raw = fs::read(&path).ok()?;
    if raw.len() < 24 || &raw[0..4] != DISK_CACHE_MAGIC {
        return None;
    }
    let ver = u32::from_le_bytes(raw[4..8].try_into().ok()?);
    if ver != DISK_CACHE_VER {
        return None;
    }
    let fp = u64::from_le_bytes(raw[8..16].try_into().ok()?);
    if fp != expected_fp {
        let _ = fs::remove_file(&path);
        return None;
    }
    let plen = u32::from_le_bytes(raw[16..20].try_into().ok()?) as usize;
    let mut pos = 20usize;
    if pos + plen + 4 > raw.len() {
        return None;
    }
    let payload = raw[pos..pos + plen].to_vec();
    pos += plen;
    let tcnt = u32::from_le_bytes(raw[pos..pos + 4].try_into().ok()?) as usize;
    pos += 4;
    let mut textures = BTreeMap::new();
    for _ in 0..tcnt {
        if pos + 2 > raw.len() {
            return None;
        }
        let nlen = u16::from_le_bytes(raw[pos..pos + 2].try_into().ok()?) as usize;
        pos += 2;
        if pos + nlen + 4 > raw.len() {
            return None;
        }
        let name = String::from_utf8_lossy(&raw[pos..pos + nlen]).into_owned();
        pos += nlen;
        let dlen = u32::from_le_bytes(raw[pos..pos + 4].try_into().ok()?) as usize;
        pos += 4;
        if pos + dlen > raw.len() {
            return None;
        }
        textures.insert(name, raw[pos..pos + dlen].to_vec());
        pos += dlen;
    }
    Some((payload, textures))
}

pub fn save_disk_cache(cache_key: &str, fp: u64, payload: &[u8], textures: &BTreeMap<String, Vec<u8>>) {
    let dir = cache3d_dir();
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let final_path = dir.join(disk_cache_filename(cache_key));
    let tmp_path = dir.join(format!("{}.tmp", disk_cache_filename(cache_key)));
    let tex_est: usize = 4 + textures.iter().map(|(k, v)| 6 + k.len() + v.len()).sum::<usize>();
    let mut buf = Vec::with_capacity(20 + payload.len() + tex_est);
    buf.extend_from_slice(DISK_CACHE_MAGIC);
    buf.extend_from_slice(&DISK_CACHE_VER.to_le_bytes());
    buf.extend_from_slice(&fp.to_le_bytes());
    buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    buf.extend_from_slice(payload);
    buf.extend_from_slice(&(textures.len() as u32).to_le_bytes());
    for (name, bytes) in textures {
        let nb = name.as_bytes();
        let nlen = nb.len().min(u16::MAX as usize);
        buf.extend_from_slice(&(nlen as u16).to_le_bytes());
        buf.extend_from_slice(&nb[..nlen]);
        buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(bytes);
    }
    if fs::write(&tmp_path, &buf).is_ok() {
        let _ = fs::rename(&tmp_path, &final_path);
        enforce_disk_cache_quota(&dir);
    } else {
        let _ = fs::remove_file(&tmp_path);
    }
}

fn enforce_disk_cache_quota(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut entries: Vec<(PathBuf, u64, u64)> = Vec::new();
    let mut total = 0u64;
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) != Some("pcc3d") {
            continue;
        }
        if let Ok(m) = e.metadata() {
            let sz = m.len();
            let mt = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            total = total.saturating_add(sz);
            entries.push((p, sz, mt));
        }
    }
    if total <= MAX_DISK_CACHE_BYTES {
        return;
    }
    entries.sort_by_key(|(_, _, mt)| *mt);
    for (p, sz, _) in entries {
        if total <= TARGET_DISK_CACHE_BYTES {
            break;
        }
        if fs::remove_file(&p).is_ok() {
            total = total.saturating_sub(sz);
        }
    }
}

pub fn cache3d_stats() -> (usize, u64) {
    let dir = cache3d_dir();
    let Ok(rd) = fs::read_dir(&dir) else { return (0, 0) };
    let mut count = 0usize;
    let mut bytes = 0u64;
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) == Some("pcc3d") {
            if let Ok(m) = e.metadata() {
                count += 1;
                bytes = bytes.saturating_add(m.len());
            }
        }
    }
    (count, bytes)
}

pub fn clear_disk_cache() -> std::io::Result<()> {
    let dir = cache3d_dir();
    if let Ok(rd) = fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            if matches!(p.extension().and_then(|s| s.to_str()), Some("pcc3d") | Some("pchdr") | Some("tmp")) {
                let _ = fs::remove_file(p);
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ Real AC Showroom HDRI Extractor

fn f32_to_f16(v: f32) -> u16 {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    let clamped = v.min(65000.0);
    let bits = clamped.to_bits();
    let exp = ((bits >> 23) & 0xff) as i32 - 127;
    let mant = bits & 0x007f_ffff;
    if exp < -24 {
        0
    } else if exp < -14 {
        let shift = (-14 - exp) as u32;
        ((0x0080_0000 | mant) >> (shift + 13)) as u16
    } else if exp > 15 {
        0x7bff
    } else {
        (((exp + 15) as u16) << 10) | ((mant >> 13) as u16)
    }
}

/// Streams a real 32-bit float equirectangular HDRI (`D3DFMT_A32B32G32R32F`) directly out of
/// Assetto Corsa's built-in showroom `.kn5` (`industrial`, `hangar`, `beach`), downsamples to
/// `1024x512` `RGBA16F` with auto-calibrated photographic exposure and sun-hotspot extraction,
/// and caches the compact 4 MB result in `cache3d/env_<name>_v1.pchdr`.
pub fn load_showroom_hdri(ac_root: &Path, env_name: &str) -> Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};

    let (clean_name, rel_path) = match env_name {
        "parking" => ("parking", "content/showroom/industrial/industrial.kn5"),
        "hangar" => ("hangar", "content/showroom/Hangar/hangar.kn5"),
        "beach" => ("beach", "content/showroom/beach/beach.kn5"),
        _ => bail!("unknown showroom env: {env_name}"),
    };

    let cache_path = cache3d_dir().join(format!("env_{clean_name}_v1.pchdr"));
    if let Ok(cached) = fs::read(&cache_path) {
        if cached.len() > 32 && &cached[0..4] == b"PCE1" {
            return Ok(cached);
        }
    }

    let kn5_path = ac_root.join(rel_path);
    let mut f = fs::File::open(&kn5_path).map_err(|e| anyhow!("showroom KN5 missing ({}): {e}", kn5_path.display()))?;
    let mut magic = [0u8; 6];
    f.read_exact(&mut magic)?;
    if &magic != b"sc6969" {
        bail!("invalid showroom KN5 header");
    }
    let mut i4 = [0u8; 4];
    f.read_exact(&mut i4)?;
    let ver = i32::from_le_bytes(i4);
    if ver >= 6 {
        f.seek(SeekFrom::Current(4))?;
    }
    f.read_exact(&mut i4)?;
    let tex_count = i32::from_le_bytes(i4).max(0) as usize;

    let mut found: Option<(u64, usize, usize)> = None;
    for _ in 0..tex_count {
        f.seek(SeekFrom::Current(4))?; // active
        f.read_exact(&mut i4)?;
        let nlen = i32::from_le_bytes(i4).max(0) as i64;
        f.seek(SeekFrom::Current(nlen))?;
        f.read_exact(&mut i4)?;
        let dlen = u32::from_le_bytes(i4) as u64;
        let tex_start = f.stream_position()?;
        if dlen >= 128 {
            let mut hdr = [0u8; 128];
            f.read_exact(&mut hdr)?;
            if &hdr[0..4] == b"DDS " {
                let h = u32::from_le_bytes(hdr[12..16].try_into().unwrap()) as usize;
                let w = u32::from_le_bytes(hdr[16..20].try_into().unwrap()) as usize;
                let fourcc = u32::from_le_bytes(hdr[84..88].try_into().unwrap());
                // D3DFMT_A32B32G32R32F == 116 (0x74)
                if fourcc == 116 && w >= 512 && h >= 256 && dlen >= 128 + (w as u64) * (h as u64) * 16 {
                    found = Some((tex_start + 128, w, h));
                    break;
                }
            }
        }
        f.seek(SeekFrom::Start(tex_start + dlen))?;
    }

    let Some((data_off, src_w, src_h)) = found else {
        bail!("no float32 HDRI panorama found in {}", kn5_path.display());
    };

    const DST_W: usize = 1024;
    const DST_H: usize = 512;
    let mut rgb_f32 = vec![0.0f32; DST_W * DST_H * 3];
    let mut row_a = vec![0u8; src_w * 16];
    let mut row_b = vec![0u8; src_w * 16];

    let mut sum_lum = 0.0f64;
    let mut lum_cnt = 0u64;

    for dy in 0..DST_H {
        let sy0 = ((dy * src_h) / DST_H).min(src_h - 1);
        let sy1 = (sy0 + (src_h / (DST_H * 2)).max(1)).min(src_h - 1);
        f.seek(SeekFrom::Start(data_off + (sy0 as u64) * (src_w as u64) * 16))?;
        f.read_exact(&mut row_a)?;
        f.seek(SeekFrom::Start(data_off + (sy1 as u64) * (src_w as u64) * 16))?;
        f.read_exact(&mut row_b)?;

        let step_x = (src_w / DST_W).max(1);
        for dx in 0..DST_W {
            let sx0 = ((dx * src_w) / DST_W).min(src_w - 1);
            let sx1 = (sx0 + (step_x / 2).max(1)).min(src_w - 1);
            let mut acc = [0.0f32; 3];
            for (rbuf, sx) in [(&row_a, sx0), (&row_a, sx1), (&row_b, sx0), (&row_b, sx1)] {
                let off = sx * 16;
                let r = f32::from_le_bytes(rbuf[off..off + 4].try_into().unwrap());
                let g = f32::from_le_bytes(rbuf[off + 4..off + 8].try_into().unwrap());
                let b = f32::from_le_bytes(rbuf[off + 8..off + 12].try_into().unwrap());
                if r.is_finite() && g.is_finite() && b.is_finite() {
                    acc[0] += r.clamp(0.0, 200.0);
                    acc[1] += g.clamp(0.0, 200.0);
                    acc[2] += b.clamp(0.0, 200.0);
                }
            }
            let r = acc[0] * 0.25;
            let g = acc[1] * 0.25;
            let b = acc[2] * 0.25;
            let idx = (dy * DST_W + dx) * 3;
            rgb_f32[idx] = r;
            rgb_f32[idx + 1] = g;
            rgb_f32[idx + 2] = b;
            let lum = 0.299 * r as f64 + 0.587 * g as f64 + 0.114 * b as f64;
            sum_lum += lum;
            lum_cnt += 1;
        }
    }

    // Auto-calibrate exposure to crisp daylight photographic range
    let mean_lum = (sum_lum / lum_cnt.max(1) as f64).max(0.02);
    let target_lum = match clean_name {
        "parking" => 0.44,
        "hangar" => 0.36,
        _ => 0.40,
    };
    let gain = (target_lum / mean_lum).clamp(1.0, 5.2) as f32;

    // Locate brightest sun hotspot in the upper hemisphere (10%..46% from zenith)
    let mut best_lum = -1.0f32;
    let mut best_dx = DST_W / 2;
    let mut best_dy = DST_H / 4;
    let mut best_col = [1.8f32, 1.72, 1.58];
    for dy in (DST_H / 12)..(DST_H * 46 / 100) {
        for dx in 0..DST_W {
            let idx = (dy * DST_W + dx) * 3;
            let r = rgb_f32[idx] * gain;
            let g = rgb_f32[idx + 1] * gain;
            let b = rgb_f32[idx + 2] * gain;
            let lum = 0.299 * r + 0.587 * g + 0.114 * b;
            if lum > best_lum {
                best_lum = lum;
                best_dx = dx;
                best_dy = dy;
                let maxc = r.max(g).max(b).max(0.01);
                best_col = [r / maxc, g / maxc, b / maxc];
            }
        }
    }

    let u = (best_dx as f32 + 0.5) / (DST_W as f32);
    let v = (best_dy as f32 + 0.5) / (DST_H as f32);
    let phi = (u - 0.5) * std::f32::consts::TAU;
    let theta = v * std::f32::consts::PI;
    let sun_dir = [theta.sin() * phi.cos(), theta.cos().max(0.28), theta.sin() * phi.sin()];
    let slen = (sun_dir[0] * sun_dir[0] + sun_dir[1] * sun_dir[1] + sun_dir[2] * sun_dir[2]).sqrt().max(0.001);
    let sun_dir = [sun_dir[0] / slen, sun_dir[1] / slen, sun_dir[2] / slen];

    // Pack PCE1 header (32 bytes) + RGBA16F pixel buffer
    let mut out = Vec::with_capacity(32 + DST_W * DST_H * 8);
    out.extend_from_slice(b"PCE1");
    out.extend_from_slice(&(DST_W as u16).to_le_bytes());
    out.extend_from_slice(&(DST_H as u16).to_le_bytes());
    for fval in sun_dir {
        out.extend_from_slice(&fval.to_le_bytes());
    }
    for fval in best_col {
        out.extend_from_slice(&fval.to_le_bytes());
    }
    let one_f16 = f32_to_f16(1.0).to_le_bytes();
    for p in rgb_f32.chunks_exact(3) {
        out.extend_from_slice(&f32_to_f16(p[0] * gain).to_le_bytes());
        out.extend_from_slice(&f32_to_f16(p[1] * gain).to_le_bytes());
        out.extend_from_slice(&f32_to_f16(p[2] * gain).to_le_bytes());
        out.extend_from_slice(&one_f16);
    }

    // Persist compact 4 MB HDRI cache on disk so future launches load in < 3 ms
    let _ = fs::create_dir_all(cache3d_dir());
    let tmp = cache3d_dir().join(format!("env_{clean_name}_v1.tmp"));
    if fs::write(&tmp, &out).is_ok() {
        let _ = fs::rename(&tmp, &cache_path);
    }
    Ok(out)
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

    fn push_str(buf: &mut Vec<u8>, s: &str) {
        buf.extend_from_slice(&(s.len() as i32).to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
    }

    fn make_synthetic_kn5(mesh_name: &str, mat_name: &str, tex_name: &str) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(b"sc6969");
        b.extend_from_slice(&5i32.to_le_bytes()); // v5
        // 1 texture
        b.extend_from_slice(&1i32.to_le_bytes());
        b.extend_from_slice(&1i32.to_le_bytes());
        push_str(&mut b, tex_name);
        let tex_bytes = b"DDS_FAKE";
        b.extend_from_slice(&(tex_bytes.len() as u32).to_le_bytes());
        b.extend_from_slice(tex_bytes);
        // 1 material
        b.extend_from_slice(&1i32.to_le_bytes());
        push_str(&mut b, mat_name);
        push_str(&mut b, "ksPerPixelMultiMap");
        b.push(0); // blend
        b.push(0); // alpha_tested
        b.extend_from_slice(&0i32.to_le_bytes()); // depth_mode
        b.extend_from_slice(&1i32.to_le_bytes()); // 1 prop
        push_str(&mut b, "ksDiffuse");
        b.extend_from_slice(&0.75f32.to_le_bytes());
        b.extend_from_slice(&[0u8; 36]); // v2+v3+v4
        b.extend_from_slice(&1i32.to_le_bytes()); // 1 tex map
        push_str(&mut b, "txDiffuse");
        b.extend_from_slice(&0i32.to_le_bytes());
        push_str(&mut b, tex_name);
        // root dummy node (1 child)
        b.extend_from_slice(&1i32.to_le_bytes());
        push_str(&mut b, "ROOT");
        b.extend_from_slice(&1i32.to_le_bytes());
        b.push(1);
        for f in IDENTITY {
            b.extend_from_slice(&f.to_le_bytes());
        }
        // child mesh node (3 verts, 3 indices)
        b.extend_from_slice(&2i32.to_le_bytes());
        push_str(&mut b, mesh_name);
        b.extend_from_slice(&0i32.to_le_bytes());
        b.push(1); // active
        b.extend_from_slice(&[1, 1, 0]); // cast_shadow, is_visible, is_transparent
        b.extend_from_slice(&3i32.to_le_bytes()); // 3 verts
        for v in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            for f in [v[0], v[1], v[2], 0.0, 0.0, 1.0, 0.5, 0.5, 1.0, 0.0, 0.0] {
                b.extend_from_slice(&f.to_le_bytes());
            }
        }
        b.extend_from_slice(&3i32.to_le_bytes()); // 3 indices
        for idx in [0u16, 1, 2] {
            b.extend_from_slice(&idx.to_le_bytes());
        }
        b.extend_from_slice(&0u32.to_le_bytes()); // mat_id
        b.extend_from_slice(&0u32.to_le_bytes()); // layer
        b.extend_from_slice(&0.0f32.to_le_bytes()); // lod_in
        b.extend_from_slice(&0.0f32.to_le_bytes()); // lod_out
        b.extend_from_slice(&[0u8; 16]); // bsphere
        b.push(1); // is_renderable
        b
    }

    #[test]
    fn csp_wildcard_matches_prefix_and_glob() {
        assert!(csp_match("RIM_LF?", "RIM_LF"));
        assert!(csp_match("RIM_LF?", "RIM_LF_INNER_MESH"));
        assert!(csp_match("TYRE_RF?", "TYRE_RF_MESH"));
        assert!(!csp_match("RIM_LF?", "RIM_RF_MESH"));
        assert!(csp_match("*767b*", "gcp_mazda_767B.kn5"));
    }

    #[test]
    fn synthetic_kn5_and_ext_config_hide_insert_and_shader_override_work() {
        let tmp = std::env::temp_dir().join(format!("corsa_kn5_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let car_dir = tmp.join("content/cars/test_car");
        fs::create_dir_all(car_dir.join("extension")).unwrap();
        fs::create_dir_all(car_dir.join("skins/gold_skin")).unwrap();

        fs::write(car_dir.join("test_car.kn5"), make_synthetic_kn5("RIM_LF_OLD", "MAT_BASE", "base.dds")).unwrap();
        fs::write(car_dir.join("extension/new_wheel.kn5"), make_synthetic_kn5("GCP_BR_RIM", "gcp_br_rims", "orig_rim.dds")).unwrap();
        fs::write(car_dir.join("extension/gold_rim.png"), b"PNG_GOLD").unwrap();
        fs::write(
            car_dir.join("extension/ext_config.ini"),
            "[MODEL_REPLACEMENT_...]\nFILE = test_car.kn5\nSKINS = gold_skin\nHIDE = RIM_LF?\n\n\
             [MODEL_REPLACEMENT_...]\nFILE = test_car.kn5\nSKINS = gold_skin\nINSERT = new_wheel.kn5\nINSERT_IN = ROOT\nOFFSET = 1, 2, 3\n\n\
             [SHADER_REPLACEMENT_...]\nMATERIALS = gcp_br_rims\nRESOURCE_0 = txDiffuse\nRESOURCE_FILE_0 = gold_rim.png\n",
        )
        .unwrap();

        let built = build_showroom_car(&tmp, "test_car", "gold_skin").unwrap();
        assert_eq!(built.mesh_count, 1);
        assert_eq!(built.tri_count, 1);
        assert_eq!(built.textures.get("gold_rim.png").map(|v| v.as_slice()), Some(&b"PNG_GOLD"[..]));
        // Parse header back to confirm hidden mesh is gone and inserted mesh is present
        let hlen = u32::from_le_bytes(built.payload[0..4].try_into().unwrap()) as usize;
        let hdr: serde_json::Value = serde_json::from_slice(&built.payload[4..4 + hlen]).unwrap();
        assert_eq!(hdr["meshes"][0]["name"], "GCP_BR_RIM");
        // Verify OFFSET = 1, 2, 3 shifted vertex 0 from (0,0,0) to (1,2,3)
        let bin = &built.payload[4 + hlen..];
        let x = f32::from_le_bytes(bin[0..4].try_into().unwrap());
        let y = f32::from_le_bytes(bin[4..8].try_into().unwrap());
        let z = f32::from_le_bytes(bin[8..12].try_into().unwrap());
        assert!((x - 1.0).abs() < 1e-5 && (y - 2.0).abs() < 1e-5 && (z - 3.0).abs() < 1e-5);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn real_mazda_767b_applies_csp_roof_scoop_bbs_wheels_gold_rims_and_hides_cover() {
        let ac = Path::new(r"E:\Steam\steamapps\common\assettocorsa");
        if !ac.join("content/cars/gcp_mazda_767B/gcp_mazda_767B.kn5").is_file() {
            return;
        }
        let built = build_showroom_car(ac, "gcp_mazda_767B", "brasil_edition_55").unwrap();
        let hlen = u32::from_le_bytes(built.payload[0..4].try_into().unwrap()) as usize;
        let hdr: serde_json::Value = serde_json::from_slice(&built.payload[4..4 + hlen]).unwrap();
        let names: Vec<&str> = hdr["meshes"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["name"].as_str())
            .collect();
        assert!(names.contains(&"GCP_767B_ROOF_SCOOP_OUTER"), "roof scoop missing");
        let bbs_count = names.iter().filter(|&&n| n == "GCP_BR_RIM").count();
        assert_eq!(bbs_count, 4, "expected 4 BBS rims, got {bbs_count}");
        assert!(!names.contains(&"RIM_LF_INNER_MESH"), "front aero cover should be hidden");
        assert!(!names.contains(&"RIM_RF_INNER_MESH"), "front aero cover should be hidden");
        assert!(!names.contains(&"GCP_BR_COVER"), "skin ext_config should hide GCP_BR_COVER");
        assert!(!names.iter().any(|n| n.to_ascii_uppercase().contains("_BLUR")), "blur meshes should be hidden");
        assert!(built.textures.contains_key("gcp_bbs_rims_gold_match.png"), "gold rim texture missing");
        let skin_chassi = fs::read(ac.join("content/cars/gcp_mazda_767B/skins/brasil_edition_55/chassi_787b.dds")).unwrap();
        assert_eq!(built.textures.get("chassi_787b.dds"), Some(&skin_chassi), "skin livery override not applied");
        let bbox = hdr["bbox"].as_array().unwrap();
        let width = bbox[3].as_f64().unwrap() - bbox[0].as_f64().unwrap();
        let height = bbox[4].as_f64().unwrap() - bbox[1].as_f64().unwrap();
        let length = bbox[5].as_f64().unwrap() - bbox[2].as_f64().unwrap();
        assert!(width > 1.5 && width < 2.6, "unexpected width {width}");
        assert!(height > 0.8 && height < 1.8, "unexpected height {height}");
        assert!(length > 3.8 && length < 5.5, "unexpected length {length}");
        eprintln!(
            "Mazda 767B OK: {} meshes, {} tris, {} textures, payload {:.2} MB, bbox {:.2}x{:.2}x{:.2}m",
            built.mesh_count,
            built.tri_count,
            built.textures.len(),
            built.payload.len() as f64 / (1024.0 * 1024.0),
            width,
            height,
            length
        );
    }

    #[test]
    fn real_rx_vision_gt3_applies_multimap_detail_skin_texture() {
        let ac = Path::new(r"E:\Steam\steamapps\common\assettocorsa");
        if !ac.join("content/cars/hmrzk_mazda_rx_vision_gt3/hmrzk_mazda_rx_vision_gt3.kn5").is_file() {
            return;
        }
        let built = build_showroom_car(ac, "hmrzk_mazda_rx_vision_gt3", "00_soul_red_metallic").unwrap();
        let hlen = u32::from_le_bytes(built.payload[0..4].try_into().unwrap()) as usize;
        let hdr: serde_json::Value = serde_json::from_slice(&built.payload[4..4 + hlen]).unwrap();
        let body = hdr["materials"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == "EXT_BODY")
            .expect("EXT_BODY material missing");
        assert!(body["use_detail"].as_f64().unwrap() >= 1.0);
        assert_eq!(body["detail_tex"].as_str(), Some("metal_detail.dds"));
        assert_eq!(body["maps_tex"].as_str(), Some("ext_bodyao_diff.dds"));
        let skin_detail = fs::read(ac.join("content/cars/hmrzk_mazda_rx_vision_gt3/skins/00_soul_red_metallic/metal_detail.dds")).unwrap();
        assert_eq!(built.textures.get("metal_detail.dds"), Some(&skin_detail), "skin metal_detail.dds not applied");
    }

    #[test]
    fn csp_repeated_prop_ellipsis_meshes_and_shader_override_work() {
        let tmp = std::env::temp_dir().join(format!("corsa_kn5_sh_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let car_dir = tmp.join("content/cars/sh_car");
        fs::create_dir_all(car_dir.join("extension")).unwrap();
        fs::write(car_dir.join("sh_car.kn5"), make_synthetic_kn5("BODY_PANEL", "MAT_BODY", "body.dds")).unwrap();
        fs::write(
            car_dir.join("extension/ext_config.ini"),
            "[SHADER_REPLACEMENT_...]\nMESHES = BODY_PANEL\nSHADER = ksWindscreen\n\
             PROP_... = fresnelEXP, 3.2\nPROP_... = extColoredReflection, 0.8\n\
             PROP_... = extExtraSharpLocalReflections, 1.0\nPROP_... = diffuseMult, 1.35\n",
        )
        .unwrap();
        let built = build_showroom_car(&tmp, "sh_car", "").unwrap();
        let hlen = u32::from_le_bytes(built.payload[0..4].try_into().unwrap()) as usize;
        let hdr: serde_json::Value = serde_json::from_slice(&built.payload[4..4 + hlen]).unwrap();
        let m_idx = hdr["meshes"][0]["mat"].as_u64().unwrap() as usize;
        let mat = &hdr["materials"][m_idx];
        assert_eq!(mat["shader"], "ksWindscreen");
        assert_eq!(mat["kind"], "glass");
        assert!((mat["fresnel_exp"].as_f64().unwrap() - 3.2).abs() < 1e-4);
        assert!((mat["colored_refl"].as_f64().unwrap() - 0.8).abs() < 1e-4);
        assert!((mat["extra_sharp_refl"].as_f64().unwrap() - 1.0).abs() < 1e-4);
        assert!((mat["uv_mult"].as_f64().unwrap() - 1.0).abs() < 1e-4);
        assert_eq!(hdr["meshes"][0]["transparent"], true);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn real_is_additive_cars_render_opaque_not_xray_ghosts() {
        let ac = Path::new(r"E:\Steam\steamapps\common\assettocorsa");
        for (car_id, mat_needle) in [
            ("1968_dodge_dart_hood_scoop", "car_Paint_1"),
            ("dodge_ram_1500", "EXT_CARPAINT"),
            ("GCP_bg_mercedes_amg_one", "carpaint1"),
        ] {
            if !ac.join("content/cars").join(car_id).is_dir() {
                continue;
            }
            let built = build_showroom_car(ac, car_id, "").unwrap();
            let hlen = u32::from_le_bytes(built.payload[0..4].try_into().unwrap()) as usize;
            let hdr: serde_json::Value = serde_json::from_slice(&built.payload[4..4 + hlen]).unwrap();
            let mats = hdr["materials"].as_array().unwrap();
            let meshes = hdr["meshes"].as_array().unwrap();
            let body_meshes: Vec<_> = meshes
                .iter()
                .filter(|m| {
                    let mid = m["mat"].as_u64().unwrap() as usize;
                    mats.get(mid)
                        .and_then(|mt| mt["name"].as_str())
                        .map(|n| n.eq_ignore_ascii_case(mat_needle))
                        .unwrap_or(false)
                })
                .collect();
            assert!(!body_meshes.is_empty(), "{car_id}: expected body meshes for {mat_needle}");
            for m in body_meshes {
                assert_eq!(m["transparent"], false, "{car_id}: {mat_needle} must be opaque, not transparent");
            }
        }
    }

    #[test]
    fn bundle_packing_and_skin_delta_work() {
        let tmp = std::env::temp_dir().join(format!("corsa_kn5_delta_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let car_dir = tmp.join("content/cars/delta_car");
        fs::create_dir_all(car_dir.join("skins/s1")).unwrap();
        fs::create_dir_all(car_dir.join("skins/s2")).unwrap();
        fs::write(car_dir.join("delta_car.kn5"), make_synthetic_kn5("BODY", "MAT_BODY", "body.dds")).unwrap();
        fs::write(car_dir.join("skins/s1/body.dds"), b"S1_BODY").unwrap();
        fs::write(car_dir.join("skins/s1/rim.dds"), b"S1_RIM").unwrap();
        fs::write(car_dir.join("skins/s2/body.dds"), b"S2_BODY").unwrap();

        assert!(car_skin_is_independent(&tmp, "delta_car", "s1"));
        let mut base = BTreeMap::new();
        base.insert("body.dds".into(), b"BASE_BODY".to_vec());
        base.insert("rim.dds".into(), b"BASE_RIM".to_vec());

        // Switching s1 -> s2 should send S2_BODY and revert rim.dds back to BASE_RIM
        let delta = skin_delta_textures(&tmp, "delta_car", "s1", "s2", &base);
        assert_eq!(delta.get("body.dds").map(|v| v.as_slice()), Some(&b"S2_BODY"[..]));
        assert_eq!(delta.get("rim.dds").map(|v| v.as_slice()), Some(&b"BASE_RIM"[..]));

        let packed = pack_model_and_textures(b"GEOM", &delta, true);
        assert_eq!(&packed[0..4], b"PC3B");
        assert_eq!(packed[4], 1);
        assert_eq!(u32::from_le_bytes(packed[5..9].try_into().unwrap()), 4);
        assert_eq!(&packed[9..13], b"GEOM");
        assert_eq!(u32::from_le_bytes(packed[13..17].try_into().unwrap()), 2);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn real_suzuki_escudo_replaces_rims_and_loads_donor_textures() {
        let ac = Path::new(r"E:\Steam\steamapps\common\assettocorsa");
        if !ac.join("content/cars/GT2_Ps1_Suzuki_escudo_pp_98_Tribute/extension/wheel_pub_lf.kn5").is_file() {
            return;
        }
        let built = build_showroom_car(ac, "GT2_Ps1_Suzuki_escudo_pp_98_Tribute", "Suzuki").unwrap();
        let hlen = u32::from_le_bytes(built.payload[0..4].try_into().unwrap()) as usize;
        let hdr: serde_json::Value = serde_json::from_slice(&built.payload[4..4 + hlen]).unwrap();
        let mats = hdr["materials"].as_array().unwrap();
        let meshes = hdr["meshes"].as_array().unwrap();
        let names: Vec<&str> = meshes.iter().filter_map(|m| m["name"].as_str()).collect();

        // Stock rims (rim_barrel_*, rim_paint*, rim_metals*) and tyres (tire_gravel_*) must be hidden by [ReplaceRims]
        assert!(!names.iter().any(|n| n.starts_with("rim_barrel")), "stock rim_barrel_* should be hidden");
        assert!(!names.iter().any(|n| n.starts_with("rim_paint")), "stock rim_paint* should be hidden");
        assert!(!names.iter().any(|n| csp_match("tire_gravel_?", n)), "stock tire_gravel_? should be hidden");

        // Donor wheel meshes (material RIM + Tyre) must appear 4 times (LF, RF, LR, RR)
        let donor_rim_meshes: Vec<_> = meshes
            .iter()
            .filter(|m| {
                let mid = m["mat"].as_u64().unwrap() as usize;
                mats.get(mid).and_then(|mt| mt["name"].as_str()) == Some("RIM")
            })
            .collect();
        let donor_tyre_meshes: Vec<_> = meshes
            .iter()
            .filter(|m| {
                let mid = m["mat"].as_u64().unwrap() as usize;
                mats.get(mid).and_then(|mt| mt["name"].as_str()) == Some("Tyre")
            })
            .collect();
        assert_eq!(donor_rim_meshes.len(), 4, "expected 4 donor RIM meshes, got {}", donor_rim_meshes.len());
        assert_eq!(donor_tyre_meshes.len(), 4, "expected 4 donor Tyre meshes, got {}", donor_tyre_meshes.len());

        // Check that donor textures from inline `RESOURCE_0 = txDiffuse, donor_tex/...` loaded
        assert!(built.textures.contains_key("donor_tex/rim_ao.dds"), "missing donor_tex/rim_ao.dds");
        assert!(built.textures.contains_key("donor_tex/rim_detail.dds"), "missing donor_tex/rim_detail.dds");
        assert!(built.textures.contains_key("donor_tex/gomma_base.dds"), "missing donor_tex/gomma_base.dds");

        // Verify left/right wheel centers span symmetrically across X and Z
        let bin = &built.payload[4 + hlen..];
        let mut xs = Vec::new();
        let mut zs = Vec::new();
        for m in &donor_tyre_meshes {
            let v_off = m["v_off"].as_u64().unwrap() as usize;
            let v_cnt = m["v_count"].as_u64().unwrap() as usize;
            let (mut sx, mut sz) = (0.0f64, 0.0f64);
            for i in 0..v_cnt {
                let o = v_off + i * 32;
                sx += f32::from_le_bytes(bin[o..o + 4].try_into().unwrap()) as f64;
                sz += f32::from_le_bytes(bin[o + 8..o + 12].try_into().unwrap()) as f64;
            }
            xs.push(sx / v_cnt as f64);
            zs.push(sz / v_cnt as f64);
        }
        let left_cnt = xs.iter().filter(|&&x| x > 0.3).count();
        let right_cnt = xs.iter().filter(|&&x| x < -0.3).count();
        assert_eq!(left_cnt, 2, "expected 2 wheels on +X side, xs={xs:?}");
        assert_eq!(right_cnt, 2, "expected 2 wheels on -X side, xs={xs:?}");
        let front_cnt = zs.iter().filter(|&&z| z > 0.3).count();
        let rear_cnt = zs.iter().filter(|&&z| z < -0.3).count();
        assert_eq!(front_cnt, 2, "expected 2 front wheels, zs={zs:?}");
        assert_eq!(rear_cnt, 2, "expected 2 rear wheels, zs={zs:?}");
        eprintln!("Suzuki Escudo ReplaceRims OK: xs={xs:?}, zs={zs:?}, textures={}", built.textures.len());
    }

    #[test]
    fn real_mv_agusta_preserves_duplicate_nonempty_textures() {
        let ac = Path::new(r"E:\Steam\steamapps\common\assettocorsa");
        if !ac.join("content/cars/MV_Agusta/MV_Agusta.kn5").is_file() {
            return;
        }
        let built = build_showroom_car(ac, "MV_Agusta", "01").unwrap();
        // Valid DDS textures must not be clobbered by trailing 0-byte duplicate entries in the KN5
        for key in ["2016_gloves_diff.dds", "helmet_1990.dds", "alcantara_h.dds", "monobike_u1_basecolor.jpg", "monobike_u2_basecolor.jpg"] {
            let len = built.textures.get(key).map(|v| v.len()).unwrap_or(0);
            assert!(len > 1000, "expected non-empty texture {key}, got {len} bytes");
        }
        // Tires material uses 0-byte motor.png and must classify as rubber
        let hlen = u32::from_le_bytes(built.payload[0..4].try_into().unwrap()) as usize;
        let hdr: serde_json::Value = serde_json::from_slice(&built.payload[4..4 + hlen]).unwrap();
        let tires_mat = hdr["materials"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"].as_str() == Some("tires"))
            .expect("missing tires material");
        assert_eq!(tires_mat["kind"].as_str(), Some("rubber"));
    }

    #[test]
    fn kn5_encryption_detection_catches_csp_kn5enc_and_ignores_decrypted_cars() {
        let dir = std::env::temp_dir().join(format!("pc_kn5_enc_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);

        let plain = dir.join("plain.kn5");
        let mut p_bytes = b"sc6969".to_vec();
        p_bytes.extend_from_slice(&6i32.to_le_bytes());
        p_bytes.extend_from_slice(&0i32.to_le_bytes());
        p_bytes.extend_from_slice(&[0u8; 64]);
        fs::write(&plain, &p_bytes).unwrap();
        assert!(!is_kn5_encrypted(&plain));

        let decrypted = dir.join("decrypted.kn5");
        let mut d_bytes = p_bytes.clone();
        d_bytes.extend_from_slice(b"AC_CENTRALE_DECRYPT");
        fs::write(&decrypted, &d_bytes).unwrap();
        assert!(!is_kn5_encrypted(&decrypted));

        let csp_enc = dir.join("csp_enc.kn5");
        let mut e_bytes = p_bytes.clone();
        e_bytes.extend_from_slice(b"__AC_SHADERS_PATCH_KN5ENC_v1__\x01\x00\x00\x00");
        fs::write(&csp_enc, &e_bytes).unwrap();
        assert!(is_kn5_encrypted(&csp_enc));

        let bad_magic = dir.join("bad_magic.kn5");
        fs::write(&bad_magic, b"ENC999\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00").unwrap();
        assert!(is_kn5_encrypted(&bad_magic));

        let _ = fs::remove_dir_all(&dir);

        // Verify geometric crystal detector on clean vs sign-scrambled normals
        let mut clean_verts = Vec::new();
        let mut scr_verts = Vec::new();
        let mut indices = Vec::new();
        for i in 0..150u16 {
            let b = i * 3;
            clean_verts.push([0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
            clean_verts.push([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0]);
            clean_verts.push([0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
            scr_verts.push([0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
            scr_verts.push([1.0, 0.0, 0.0, 0.0, -1.0, 0.0, 1.0, 0.0]);
            scr_verts.push([0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
            indices.extend_from_slice(&[b, b + 1, b + 2]);
        }
        let mk = |verts: Vec<[f32; 8]>| Kn5File {
            version: 6,
            textures: HashMap::new(),
            materials: Vec::new(),
            root: Kn5Node {
                name: "root".into(),
                active: true,
                kind: Kn5NodeKind::Mesh(Kn5Mesh {
                    name: "body".into(),
                    active: true,
                    is_visible: true,
                    is_transparent: false,
                    is_renderable: true,
                    material_id: 0,
                    verts,
                    indices: indices.clone(),
                }),
                children: Vec::new(),
            },
        };
        assert!(!is_kn5_geometry_scrambled(&mk(clean_verts)));
        assert!(is_kn5_geometry_scrambled(&mk(scr_verts)));

        // Optional real-disk check for a known crystal-scrambled car vs its clean counterpart
        let ac = Path::new(r"E:\Steam\steamapps\common\assettocorsa");
        let scr_polo = ac.join("content/cars/acdz_ramy_polo_2014/vw_polo_gti_2014.kn5");
        let clean_polo = ac.join("content/cars/vw_polo_gti_2014/vw_polo_gti_2014.kn5");
        if scr_polo.is_file() && clean_polo.is_file() {
            let p_scr = parse_kn5(&fs::read(&scr_polo).unwrap()).unwrap();
            let p_cln = parse_kn5(&fs::read(&clean_polo).unwrap()).unwrap();
            assert!(is_kn5_geometry_scrambled(&p_scr));
            assert!(!is_kn5_geometry_scrambled(&p_cln));
        }
    }

    #[test]
    fn real_ferrari_499p_carpaint_classifies_as_paint_not_chrome() {
        let ac = Path::new(r"E:\Steam\steamapps\common\assettocorsa");
        if !ac.join("content/cars/ferrari_499p_2023/ferrari_499p.kn5").is_file() {
            return;
        }
        let built = build_showroom_car(ac, "ferrari_499p_2023", "Skin00").unwrap();
        let hlen = u32::from_le_bytes(built.payload[0..4].try_into().unwrap()) as usize;
        let hdr: serde_json::Value = serde_json::from_slice(&built.payload[4..4 + hlen]).unwrap();
        let paint_mat = hdr["materials"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"].as_str() == Some("EXT_CARPAINT"))
            .expect("missing EXT_CARPAINT material");
        assert_eq!(paint_mat["kind"].as_str(), Some("paint"));
    }

    #[test]
    fn real_nissan_pulsar_ignores_floating_outlier_mesh_in_bbox() {
        let ac = Path::new(r"E:\Steam\steamapps\common\assettocorsa");
        if !ac.join("content/cars/jtc_bk_nissan_pulsar_gtir_1990_jtc_1992/bk_nissan_pulsar_gtir_1990.kn5").is_file() {
            return;
        }
        let built = build_showroom_car(ac, "jtc_bk_nissan_pulsar_gtir_1990_jtc_1992", "NisPul").unwrap();
        let hlen = u32::from_le_bytes(built.payload[0..4].try_into().unwrap()) as usize;
        let hdr: serde_json::Value = serde_json::from_slice(&built.payload[4..4 + hlen]).unwrap();
        let bb: Vec<f64> = hdr["bbox"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        let cx = (bb[0] + bb[3]) * 0.5;
        let sy = bb[4] - bb[1];
        assert!(sy < 2.2 && sy > 0.8, "expected normal car height without 7m outlier, got bbox={bb:?}");
        assert!(cx.abs() < 0.3, "expected centered X without -2.75m outlier, got bbox={bb:?}");
    }

    #[test]
    fn real_bmw_inactive_rims_and_insert_after_transforms_work() {
        let ac = Path::new(r"E:\Steam\steamapps\common\assettocorsa");
        // 1. BMW M4 GT4: RIM_LF..RR exported inactive in KN5 must still render
        if ac.join("content/cars/gt4_bmw_m4/bmw_m4.kn5").is_file() {
            let built = build_showroom_car(ac, "gt4_bmw_m4", "").unwrap();
            let hlen = u32::from_le_bytes(built.payload[0..4].try_into().unwrap()) as usize;
            let hdr: serde_json::Value = serde_json::from_slice(&built.payload[4..4 + hlen]).unwrap();
            let rim_cnt = hdr["meshes"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["name"].as_str().map(|s| s.starts_with("RIM_")).unwrap_or(false))
                .count();
            assert!(rim_cnt >= 4, "expected static RIM_LF..RR meshes to render, got {rim_cnt}");
        }
        // 2. BMW M3 Evo DTM: INSERT_AFTER=DISC_LF must keep BBS20 wheels centered on the car (not offset by DISC_LF)
        if ac.join("content/cars/t78_m3evo89_dtm/t78_m3evo89_lodA.kn5").is_file() {
            let built = build_showroom_car(ac, "t78_m3evo89_dtm", "13_agoeser").unwrap();
            let hlen = u32::from_le_bytes(built.payload[0..4].try_into().unwrap()) as usize;
            let hdr: serde_json::Value = serde_json::from_slice(&built.payload[4..4 + hlen]).unwrap();
            let bb: Vec<f64> = hdr["bbox"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
            let cx = (bb[0] + bb[3]) * 0.5;
            assert!(cx.abs() < 0.25, "expected M3 DTM wheels centered via INSERT_AFTER parent, got bbox={bb:?}");
        }
        // 3. BMW M1 Rally: INSERT_AFTER=WHEEL_LF keeps copiloto inside cabin instead of on the hood
        if ac.join("content/cars/rfc_bmw_m1_rally/bmwm1.kn5").is_file() {
            let built = build_showroom_car(ac, "rfc_bmw_m1_rally", "").unwrap();
            let hlen = u32::from_le_bytes(built.payload[0..4].try_into().unwrap()) as usize;
            let hdr: serde_json::Value = serde_json::from_slice(&built.payload[4..4 + hlen]).unwrap();
            let bin = &built.payload[4 + hlen..];
            let cop = hdr["meshes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["name"].as_str().map(|s| s.to_ascii_lowercase().contains("copilote")).unwrap_or(false))
                .expect("expected copiloto mesh");
            let v_off = cop["v_off"].as_u64().unwrap() as usize;
            let z = f32::from_le_bytes(bin[v_off + 8..v_off + 12].try_into().unwrap());
            assert!(z < 0.9, "expected copiloto seated inside cabin (z < 0.9), not on front wheel/hood, got z={z}");
        }
    }

    #[test]
    fn real_porsche_911_swb_wheels_sit_on_ground_not_roof() {
        let ac = Path::new(r"E:\Steam\steamapps\common\assettocorsa");
        if ac.join("content/cars/ac_legends_gtc_porsche_911_swb/porsche_911swb.kn5").is_file() {
            let built = build_showroom_car(ac, "ac_legends_gtc_porsche_911_swb", "47_daytona_1969").unwrap();
            let hlen = u32::from_le_bytes(built.payload[0..4].try_into().unwrap()) as usize;
            let hdr: serde_json::Value = serde_json::from_slice(&built.payload[4..4 + hlen]).unwrap();
            let bin = &built.payload[4 + hlen..];
            let bb: Vec<f64> = hdr["bbox"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
            assert!(
                bb[1] > -0.15 && bb[4] < 1.55,
                "expected Porsche 911 SWB bbox without roof/underground wheels, got bbox={bb:?}"
            );
            let mut tire_meshes = 0usize;
            for m in hdr["meshes"].as_array().unwrap() {
                let name = m["name"].as_str().unwrap_or("");
                if name.to_ascii_lowercase().contains("geo_tire") {
                    tire_meshes += 1;
                    let v_off = m["v_off"].as_u64().unwrap() as usize;
                    let v_count = m["v_count"].as_u64().unwrap() as usize;
                    let (mut min_y, mut max_y) = (f32::INFINITY, f32::NEG_INFINITY);
                    for i in 0..v_count {
                        let o = v_off + i * 32;
                        let y = f32::from_le_bytes(bin[o + 4..o + 8].try_into().unwrap());
                        min_y = min_y.min(y);
                        max_y = max_y.max(y);
                    }
                    assert!(
                        min_y > -0.1 && max_y < 0.8,
                        "expected tire {name} on ground (y in [-0.1, 0.8]), got [{min_y}, {max_y}]"
                    );
                }
            }
            assert_eq!(tire_meshes, 4, "expected 4 torq_thrust_magnesium tire meshes");
        }

        // Also verify INSERT_AFTER mesh-parent preference on C8 Z06 70th badge (stays on door, not shifted +0.85m)
        if ac.join("content/cars/GCP_jw_chevrolet_c8_zo6_z07/jw_chevrolet_c8_zo6_z07.kn5").is_file() {
            let built = build_showroom_car(ac, "GCP_jw_chevrolet_c8_zo6_z07", "G1W_white_pearl_70th").unwrap();
            let hlen = u32::from_le_bytes(built.payload[0..4].try_into().unwrap()) as usize;
            let hdr: serde_json::Value = serde_json::from_slice(&built.payload[4..4 + hlen]).unwrap();
            let bin = &built.payload[4 + hlen..];
            if let Some(m) = hdr["meshes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["name"].as_str() == Some("GEO_DOOR_L_SUB2"))
            {
                let v_off = m["v_off"].as_u64().unwrap() as usize;
                let x = f32::from_le_bytes(bin[v_off..v_off + 4].try_into().unwrap());
                assert!(x.abs() < 1.1, "expected 70th door badge on door (|x| < 1.1), got x={x}");
            }
        }
    }

    #[test]
    fn real_porsche_993_gt2_ignores_orphan_vertices_and_sits_on_ground() {
        let ac = Path::new(r"E:\Steam\steamapps\common\assettocorsa");
        if !ac.join("content/cars/rms_993_gt2_evo/rms_993_gt2_evo.kn5").is_file() {
            return;
        }
        let built = build_showroom_car(ac, "rms_993_gt2_evo", "00ALMS_Konrad").unwrap();
        let hlen = u32::from_le_bytes(built.payload[0..4].try_into().unwrap()) as usize;
        let hdr: serde_json::Value = serde_json::from_slice(&built.payload[4..4 + hlen]).unwrap();
        let bb: Vec<f64> = hdr["bbox"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        // Tires sit at y = -0.140; orphan vertices in bonnet_pin3/engine_cover_pin1 reached -0.587 / -2.974.
        assert!(
            bb[1] > -0.20 && bb[1] < -0.08,
            "expected Porsche 993 GT2 minY at tire contact (~-0.14), not floating via orphan verts, got bbox={bb:?}"
        );
    }

    #[test]
    fn real_trophy_truck_opaque_perpixelalpha_tires_render_solid_rubber() {
        let ac = Path::new(r"E:\Steam\steamapps\common\assettocorsa");
        if !ac.join("content/cars/trophy_truck/trophytruck.kn5").is_file() {
            return;
        }
        let built = build_showroom_car(ac, "trophy_truck", "OC3D").unwrap();
        let hlen = u32::from_le_bytes(built.payload[0..4].try_into().unwrap()) as usize;
        let hdr: serde_json::Value = serde_json::from_slice(&built.payload[4..4 + hlen]).unwrap();
        let mats = hdr["materials"].as_array().unwrap();
        let mut checked = 0usize;
        for m in hdr["meshes"].as_array().unwrap() {
            let name = m["name"].as_str().unwrap_or("");
            if name.starts_with("TYRE_") {
                checked += 1;
                assert_eq!(m["transparent"].as_bool(), Some(false), "tire {name} should be opaque when blend_mode=0");
                let mat = &mats[m["mat"].as_u64().unwrap() as usize];
                assert_eq!(mat["kind"].as_str(), Some("rubber"), "tire {name} should classify as rubber, not glass");
            }
        }
        assert_eq!(checked, 4, "expected 4 TYRE_* meshes on trophy_truck");
    }

    #[test]
    fn real_zenith_1912_bike_renders_body_inside_driver_node() {
        let ac = Path::new(r"E:\Steam\steamapps\common\assettocorsa");
        if !ac.join("content/cars/Zenith_1912_VT/Zenith_1912_VT.kn5").is_file() {
            return;
        }
        let built = build_showroom_car(ac, "Zenith_1912_VT", "01").unwrap();
        let hlen = u32::from_le_bytes(built.payload[0..4].try_into().unwrap()) as usize;
        let hdr: serde_json::Value = serde_json::from_slice(&built.payload[4..4 + hlen]).unwrap();
        let body_meshes = hdr["meshes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["name"].as_str().map(|s| s.starts_with("DRIVER:suit_SUB3")).unwrap_or(false))
            .count();
        assert!(body_meshes >= 20, "expected Zenith 1912 bike frame/engine meshes under DRIVER:suit to render, got {body_meshes}");
    }
}
