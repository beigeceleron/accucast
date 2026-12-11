use anyhow::{Context, Result, bail, ensure};
use accucast_core::pvr_regs::{self, PVR_REG_DUMP_SIZE, RegDump};
use accucast_core::vram::VRAM_SIZE;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FixtureMeta {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Which KOS test program produced it.
    #[serde(default)]
    pub source: String,
    /// ISO-8601 capture date.
    #[serde(default)]
    pub captured: String,
    /// Result of the on-hardware determinism check (re-render == KOS render).
    #[serde(default)]
    pub hw_rerender_matches: Option<bool>,
    /// Free-form findings about this capture (kept across re-captures by
    /// hand; `capture` does not write it).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
}

impl FixtureMeta {
    /// Hardware itself produced a different image when re-rendering the
    /// same VRAM/register state, so the output is not a bit-exact target.
    pub fn is_nondeterministic(&self) -> bool {
        self.hw_rerender_matches == Some(false)
    }
}

pub struct Fixture {
    pub dir: PathBuf,
    pub meta: FixtureMeta,
    pub pvr_regs: Vec<u8>,
    pub vram_pre: Vec<u8>,
    pub vram_post: Vec<u8>,
    /// The TA parameter stream the CPU sent (`ta_stream.bin`, captured by newer
    /// suite builds; see `hil/tests/common/hil_ta_log.h`), as 32-bit words.
    pub ta_stream: Option<Vec<u32>>,
    /// The framebuffer as the console rendered it in other runs (`repeat_<k>.rgba.zst`,
    /// decoded RGBA8 in the write layout, from `capture --repeat`): what the console's
    /// own run-to-run variation is. Empty when the scene was captured once.
    pub repeats: Vec<Vec<u8>>,
}

const FILES: [&str; 3] = ["pvr_regs.bin", "vram_pre.bin", "vram_post.bin"];
/// Stored when the capture has it.
const OPTIONAL: [&str; 1] = ["ta_stream.bin"];

fn read_maybe_zst(dir: &Path, base: &str) -> Result<Vec<u8>> {
    let zst = dir.join(format!("{base}.zst"));
    if zst.exists() {
        let raw = fs::read(&zst).with_context(|| format!("reading {}", zst.display()))?;
        return zstd::decode_all(&raw[..]).with_context(|| format!("decoding {}", zst.display()));
    }
    let plain = dir.join(base);
    fs::read(&plain).with_context(|| format!("reading {}", plain.display()))
}

impl Fixture {
    pub fn load(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        let meta: FixtureMeta = match fs::read(dir.join("meta.json")) {
            Ok(b) => serde_json::from_slice(&b)?,
            Err(_) => FixtureMeta {
                name: dir.file_name().unwrap_or_default().to_string_lossy().into(),
                ..Default::default()
            },
        };
        let f = Self {
            pvr_regs: read_maybe_zst(&dir, FILES[0])?,
            vram_pre: read_maybe_zst(&dir, FILES[1])?,
            vram_post: read_maybe_zst(&dir, FILES[2])?,
            ta_stream: read_maybe_zst(&dir, OPTIONAL[0]).ok().map(|b| {
                b.chunks_exact(4)
                    .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
                    .collect()
            }),
            repeats: (2..)
                .map_while(|k| {
                    let p = dir.join(format!("repeat_{k}.rgba.zst"));
                    fs::read(&p).ok().and_then(|raw| zstd::decode_all(&raw[..]).ok())
                })
                .collect(),
            dir,
            meta,
        };
        f.validate()?;
        Ok(f)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.pvr_regs.len() == PVR_REG_DUMP_SIZE,
            "pvr_regs.bin is {} bytes",
            self.pvr_regs.len()
        );
        ensure!(
            self.vram_pre.len() == VRAM_SIZE,
            "vram_pre.bin is {} bytes",
            self.vram_pre.len()
        );
        ensure!(
            self.vram_post.len() == VRAM_SIZE,
            "vram_post.bin is {} bytes",
            self.vram_post.len()
        );
        let id = self.regs().get(pvr_regs::ID);
        if id != pvr_regs::HOLLY_PVR_ID {
            bail!(
                "PVR ID register is {id:#010x}, expected {:#010x}",
                pvr_regs::HOLLY_PVR_ID
            );
        }
        Ok(())
    }

    pub fn regs(&self) -> RegDump<'_> {
        RegDump(&self.pvr_regs)
    }

    /// Store another run's framebuffer (`raw_dir`'s `<prefix>.vram_post.bin`) as the
    /// fixture's next repeat. It must be the same render: the run's TA stream, through
    /// the TA model, must build the parameters and object lists the fixture's console
    /// did (the streams themselves differ in words the TA ignores, such as unused
    /// header words holding whatever was on the stack). Returns the repeat's number.
    pub fn add_repeat(&self, raw_dir: &Path, prefix: &str) -> Result<usize> {
        let name = |base: &str| if prefix.is_empty() { base.to_string() } else { format!("{prefix}.{base}") };
        if self.ta_stream.is_some() {
            let theirs = read_maybe_zst(raw_dir, &name(OPTIONAL[0])).context("the run's TA stream")?;
            let theirs: Vec<u32> = theirs.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
            let root = self.dir.parent().context("the fixtures' directory")?;
            let r = crate::tareplay::replay_stream(&self.meta.name, root, theirs)?;
            ensure!(
                r.param_diff == 0 && r.ol_diff == 0 && r.ignored == 0,
                "{}: the run's TA stream builds other lists (param diff {}, ol diff {}, ignored {})",
                self.meta.name,
                r.param_diff,
                r.ol_diff,
                r.ignored
            );
        }
        let post = read_maybe_zst(raw_dir, &name(FILES[2]))?;
        let rgba = crate::fb::FbLayout::from_write_regs(self.regs()).decode_rgba8(&post)?;
        let k = self.repeats.len() + 2;
        fs::write(self.dir.join(format!("repeat_{k}.rgba.zst")), zstd::encode_all(&rgba[..], 19)?)?;
        Ok(k)
    }

    /// Store a raw capture directory as a compressed fixture. `prefix` selects
    /// `<prefix>.<file>` (suite captures) instead of `<file>`.
    pub fn import(raw_dir: &Path, prefix: &str, out_dir: &Path, meta: &FixtureMeta) -> Result<()> {
        fs::create_dir_all(out_dir)?;
        for base in FILES {
            let src = if prefix.is_empty() {
                base.to_string()
            } else {
                format!("{prefix}.{base}")
            };
            let data = read_maybe_zst(raw_dir, &src)?;
            let packed = zstd::encode_all(&data[..], 19)?;
            fs::write(out_dir.join(format!("{base}.zst")), packed)?;
        }
        for base in OPTIONAL {
            let src = if prefix.is_empty() {
                base.to_string()
            } else {
                format!("{prefix}.{base}")
            };
            if let Ok(data) = read_maybe_zst(raw_dir, &src) {
                fs::write(
                    out_dir.join(format!("{base}.zst")),
                    zstd::encode_all(&data[..], 19)?,
                )?;
            }
        }
        fs::write(out_dir.join("meta.json"), serde_json::to_vec_pretty(meta)?)?;
        // Validate what we wrote.
        Self::load(out_dir)?;
        Ok(())
    }

    /// Scene prefixes present in a raw capture directory (`""` for an
    /// unprefixed single capture).
    pub fn raw_prefixes(raw_dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(raw_dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.strip_suffix("vram_post.bin")
                    .map(|p| p.trim_end_matches('.').to_string())
            })
            .collect();
        v.sort();
        v
    }

    /// All fixture directories under `root` (each containing `meta.json`).
    pub fn discover(root: &Path) -> Vec<PathBuf> {
        let mut v: Vec<_> = fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.join("meta.json").exists())
            .collect();
        v.sort();
        v
    }
}
