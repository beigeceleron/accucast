//! Putting a console together for `boot` and `run` (its CPU core, boot ROM, flash, drive,
//! controllers and VMU), and the files that go into and out of it: save states, the VMU's
//! card, the flash, RAM and sound.

use anyhow::{Context, Result};
use accucast_core::machine::Machine;
use accucast_pvr::system::System;
use std::path::PathBuf;

use crate::options::{Options, Vmu};
use crate::recording::{self, write_input};

/// A machine with the CPU core `core` (one of [`crate::options::CORES`]).
pub(crate) fn new_machine(core: &str) -> Result<Machine<System>> {
    let mut m = Machine::new(System::new()?);
    if core != "ref" {
        let mut f = accucast_core::sh4::fast::FastCore::new();
        f.jit = core == "fast";
        f.no_chain = std::env::var_os("ACCUCAST_NO_CHAIN").is_some();
        m.fast = Some(Box::new(f));
    }
    Ok(m)
}

/// Read the boot ROM image: the machine does not run without one.
pub(crate) fn read_bios(path: &PathBuf) -> Result<Vec<u8>> {
    let image = std::fs::read(path).with_context(|| format!("reading the boot ROM {} (the console does not start without one; without --bios it is looked for in bios/ in the current directory, then in $DC_BIOS_DIR)", path.display()))?;
    anyhow::ensure!(image.len() == accucast_core::memmap::BOOT_ROM_SIZE, "{}: a boot ROM image is {} bytes, not {}", path.display(), accucast_core::memmap::BOOT_ROM_SIZE, image.len());
    Ok(image)
}

/// Read the console's flash image.
pub(crate) fn read_flash(path: &PathBuf) -> Result<Vec<u8>> {
    let image = std::fs::read(path).with_context(|| format!("reading the flash image {} (without --flash it is looked for in bios/ in the current directory, then in $DC_BIOS_DIR)", path.display()))?;
    anyhow::ensure!(image.len() == accucast_core::memmap::FLASH_SIZE, "{}: a flash image is {} bytes, not {}", path.display(), accucast_core::memmap::FLASH_SIZE, image.len());
    Ok(image)
}

/// Read the disc at `dir` (a `.gdi`, a `.cdi` or a directory: [`accucast_core::gdrom::Disc`]).
pub(crate) fn read_disc(dir: &std::path::Path) -> Result<accucast_core::gdrom::Disc> {
    accucast_core::gdrom::Disc::load(dir).with_context(|| format!("reading the disc {}", dir.display()))
}

/// `--drive`'s profile (its value parser has checked the name).
pub(crate) fn drive_profile(name: &str) -> accucast_core::gdrom::Profile {
    accucast_core::gdrom::Profile::named(name).expect("--drive takes only the profiles' names")
}

/// A drive with the disc in it, timed by `profile`.
pub(crate) fn drive(disc: &std::path::Path, profile: accucast_core::gdrom::Profile) -> Result<accucast_core::gdrom::Gdrom> {
    let mut g = accucast_core::gdrom::Gdrom::new(Some(read_disc(disc)?));
    g.profile = profile;
    Ok(g)
}

/// The emulated Broadband Adapter's MAC address: Sega's prefix, as on the adapters.
pub(crate) const BBA_MAC: [u8; 6] = [0x00, 0xD0, 0xF1, 0x00, 0x00, 0x01];

/// Each port's controller pad, if a controller is plugged in.
pub(crate) type Pads = [Option<accucast_core::maple::controller::Pad>; 4];

/// Controllers in the first `pads` ports and, unless `vmu` is [`Vmu::None`], a VMU in A1
/// (the card in the file if it exists, else a freshly formatted one). Returns the card and
/// each port's pad.
pub(crate) fn plug_maple(m: &mut Machine<System>, pads: usize, vmu: &Vmu) -> Result<(Option<accucast_core::maple::vmu::CardRef>, Pads)> {
    use accucast_core::maple::vmu::Card;
    let mut pad_of: Pads = Default::default();
    for (i, (port, pad)) in m.mem().dc.maple.ports.iter_mut().zip(pad_of.iter_mut()).take(pads).enumerate() {
        use accucast_core::maple::controller::{Controller, Firmware};
        // As the HIL console's pads: the 1999 firmware in A, the 1998 in B.
        let (c, p) = Controller::new();
        let c = if i == 1 { c.with_firmware(Firmware::V1010) } else { c };
        *port = Some(Box::new(c));
        *pad = Some(p);
    }
    if pads == 0 || *vmu == Vmu::None {
        return Ok((None, pad_of));
    }
    let card = match vmu {
        Vmu::Card(p) if p.exists() => {
            let image = std::fs::read(p).with_context(|| format!("reading {}", p.display()))?;
            Card::from_image(image).with_context(|| format!("{}: a VMU image is 131072 bytes", p.display()))?
        }
        _ => Card::formatted_now(),
    };
    let (dev, handle) = accucast_core::maple::vmu::Vmu::new(card);
    m.mem().dc.maple.slots[0][0] = Some(Box::new(dev));
    Ok((Some(handle), pad_of))
}

/// Play the controller input script at `path` on the ports' pads.
pub(crate) fn play_input(m: &mut Machine<System>, path: &std::path::Path, pads: Pads) -> Result<Vec<(u64, PathBuf)>> {
    use accucast_core::maple::script;
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let (text, saves) = recording::state_saves(&text, path)?;
    let events = script::parse(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    if let Some(e) = events.iter().find(|e| pads[e.port].is_none()) {
        anyhow::bail!("{}: port {} has no controller (--pads)", path.display(), (b'A' + e.port as u8) as char);
    }
    say!("controller input: {} changes from {}", events.len(), path.display());
    m.mem().dc.maple.script = Some(script::Script::new(events, pads));
    Ok(saves)
}

/// Write the console's state to `path`, zstd-compressed.
pub(crate) fn write_state(m: &mut Machine<System>, path: &std::path::Path) -> Result<()> {
    let t0 = std::time::Instant::now();
    let raw = accucast_pvr::system::save_state(m);
    let packed = zstd::encode_all(raw.as_slice(), 3).context("compressing the state")?;
    std::fs::write(path, &packed).with_context(|| format!("writing {}", path.display()))?;
    say!(
        "save state at {:.4} s ({} cycles, {} steps) to {} ({:.1} MB, {:.2} s)",
        m.cycles as f64 / accucast_core::spg::CPU_HZ as f64,
        m.cycles,
        m.steps,
        path.display(),
        packed.len() as f64 / 1e6,
        t0.elapsed().as_secs_f64()
    );
    // An input recording can come back to here.
    let now = m.cycles;
    if let Some(r) = &mut m.mem().dc.maple.record {
        r.saved(path, now);
    }
    Ok(())
}

/// Put the console in the state `path` holds ([`write_state`]).
pub(crate) fn read_state(m: &mut Machine<System>, path: &std::path::Path) -> Result<()> {
    let packed = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let raw = zstd::decode_all(packed.as_slice()).with_context(|| format!("{}: not a compressed save state", path.display()))?;
    accucast_pvr::system::load_state(m, &raw).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    say!("loaded the state in {}: {:.4} s console ({} cycles, {} steps)", path.display(), m.cycles as f64 / accucast_core::spg::CPU_HZ as f64, m.cycles, m.steps);
    // An input recording goes back to a state saved while it ran; any other state is
    // not one its script leads to, and ends it.
    let now = m.cycles;
    let maple = &mut m.mem().dc.maple;
    let pads = maple.pads_seen();
    if maple.record.as_mut().is_some_and(|r| !r.loaded(path, now, pads)) {
        let mut r = maple.record.take().unwrap();
        r.note(&format!("ended: {} was loaded, a state not saved during this recording", path.display()));
        write_input(&mut r)?;
        say!("input recording to {} ended: the state loaded was not saved during it", r.path.display());
    }
    Ok(())
}

/// Write the VMU's card back to its file if the program changed it.
pub(crate) fn save_vmu(card: &Option<accucast_core::maple::vmu::CardRef>, vmu: &Vmu) -> Result<()> {
    if let (Some(card), Vmu::Card(p)) = (card, vmu) {
        let c = card.borrow();
        if c.dirty || !p.exists() {
            std::fs::write(p, &c.flash).with_context(|| format!("writing {}", p.display()))?;
            say!("VMU card saved to {}", p.display());
        }
    }
    Ok(())
}

/// Write the console's flash back to its file if asked and the console changed it.
pub(crate) fn save_flash(m: &mut System, o: &Options) -> Result<()> {
    let dc = &mut m.dc;
    if o.save_flash && dc.flash_chip.dirty {
        std::fs::write(&o.flash, &dc.flash).with_context(|| format!("writing {}", o.flash.display()))?;
        dc.flash_chip.dirty = false;
        say!("flash saved to {}", o.flash.display());
    }
    Ok(())
}

/// System RAM (16 MB) as the CPU sees it, through its caches.
pub(crate) fn ram(m: &mut Machine<System>) -> Vec<u8> {
    use accucast_core::sh4::Bus;
    let mut out = Vec::with_capacity(16 << 20);
    for i in (0..0x100_0000u32).step_by(4) {
        out.extend(m.bus.read32(0x8C00_0000 + i).to_le_bytes());
    }
    out
}

/// System RAM ([`ram`]) to a file.
pub(crate) fn write_ram(m: &mut Machine<System>, p: &std::path::Path) -> Result<()> {
    std::fs::write(p, ram(m)).with_context(|| format!("writing {}", p.display()))
}

/// 16-bit stereo samples at 44100 Hz as a WAV file.
pub(crate) fn write_wav(path: &std::path::Path, samples: &[[i16; 2]]) -> Result<()> {
    let data = samples.len() as u32 * 4;
    let mut out = Vec::with_capacity(44 + data as usize);
    out.extend(b"RIFF");
    out.extend((36 + data).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(44100u32.to_le_bytes());
    out.extend((44100u32 * 4).to_le_bytes());
    out.extend(4u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(data.to_le_bytes());
    for s in samples {
        out.extend(s[0].to_le_bytes());
        out.extend(s[1].to_le_bytes());
    }
    std::fs::write(path, out).with_context(|| format!("writing {}", path.display()))
}

/// Say what the program touched that has no behaviour: on-chip registers, and the first
/// unmapped accesses.
pub(crate) fn say_unmodelled(m: &mut Machine<System>) {
    let touched = &m.bus.mem.touched;
    if !touched.is_empty() {
        say!("on-chip registers without behaviour ({}):", touched.len());
        for (a, t) in touched {
            say!("  {a:08x} reads {:>8} writes {:>6} last {:08x}", t.reads, t.writes, t.last_write);
        }
    }
    let un = &m.mem().dc.unmapped;
    if !un.is_empty() {
        say!("unmapped accesses (first {}):", un.len());
        for (a, k) in un {
            say!("  {a:08x} {k:?}");
        }
    }
}
