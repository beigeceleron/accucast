//! Putting a console together for `boot` and `run` (its CPU core, boot ROM, flash, drive,
//! controllers and VMU), and the files that go into and out of it: save states, the VMU's
//! card, the flash, RAM and sound.

use anyhow::{Context, Result};
use accucast_core::machine::Machine;
use accucast_pvr::system::System;
use std::path::PathBuf;

use crate::options::{Options, Port, Vmu};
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

/// The controller for `port`, driven by `pad`. As the HIL console's pads: the 1999 firmware
/// in A, the 1998 in B.
pub(crate) fn controller(port: usize, pad: accucast_core::maple::controller::Pad) -> accucast_core::maple::controller::Controller {
    use accucast_core::maple::controller::{Controller, Firmware};
    let c = Controller::with_pad(pad);
    if port == 1 { c.with_firmware(Firmware::V1010) } else { c }
}

/// With a window: each controller plugged in ([`plug_maple`]'s `pad_of`) is driven by the
/// window's pad for its port from here on.
pub(crate) fn drive_pads(m: &mut Machine<System>, pads: [accucast_core::maple::controller::Pad; 4], pad_of: &mut Pads) {
    for (i, pad) in pads.into_iter().enumerate() {
        if pad_of[i].is_some() {
            m.mem().dc.maple.ports[i] = Some(Box::new(controller(i, pad.clone())));
            pad_of[i] = Some(pad);
        }
    }
}

/// Each port's VMU card, if a VMU is plugged into its controller.
pub(crate) type Cards = [Option<accucast_core::maple::vmu::CardRef>; 4];

/// A controller in each port that has one and, in its first slot, the port's VMU (the
/// card in the file if it exists, else a freshly formatted one). Returns each port's card
/// and pad.
pub(crate) fn plug_maple(m: &mut Machine<System>, ports: &[Port; 4]) -> Result<(Cards, Pads)> {
    use accucast_core::maple::vmu::Card;
    let mut pad_of: Pads = Default::default();
    let mut cards: Cards = Default::default();
    for (i, port) in ports.iter().enumerate().filter(|(_, p)| p.pad) {
        let p = accucast_core::maple::controller::Pad::new();
        m.mem().dc.maple.ports[i] = Some(Box::new(controller(i, p.clone())));
        pad_of[i] = Some(p);
        let card = match &port.vmu {
            Vmu::None => continue,
            Vmu::Card(p) if p.exists() => {
                let image = std::fs::read(p).with_context(|| format!("reading {}", p.display()))?;
                Card::from_image(image).with_context(|| format!("{}: a VMU image is 131072 bytes", p.display()))?
            }
            _ => Card::formatted_now(),
        };
        let (dev, handle) = accucast_core::maple::vmu::Vmu::new(card);
        m.mem().dc.maple.slots[i][0] = Some(Box::new(dev));
        cards[i] = Some(handle);
    }
    Ok((cards, pad_of))
}

/// Play the controller input script at `path` on the ports' pads.
pub(crate) fn play_input(m: &mut Machine<System>, path: &std::path::Path, pads: Pads) -> Result<Vec<(u64, PathBuf)>> {
    use accucast_core::maple::script;
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let (text, saves) = recording::state_saves(&text, path)?;
    let events = script::parse(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    if let Some(e) = events.iter().find(|e| pads[e.port].is_none()) {
        anyhow::bail!("{}: port {} has no controller (--pads, --ports)", path.display(), (b'A' + e.port as u8) as char);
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

/// Write each VMU's card back to its file if the program changed it.
pub(crate) fn save_vmu(cards: &Cards, ports: &[Port; 4]) -> Result<()> {
    for (i, (card, port)) in cards.iter().zip(ports).enumerate() {
        if let (Some(card), Vmu::Card(p)) = (card, &port.vmu) {
            let c = card.borrow();
            if c.dirty || !p.exists() {
                std::fs::write(p, &c.flash).with_context(|| format!("writing {}", p.display()))?;
                say!("VMU card ({}1) saved to {}", crate::options::letter(i), p.display());
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::first_ports;

    /// Each port gets what its options say: a controller, and a VMU in its first slot only
    /// with one; each card goes back to its own file.
    #[test]
    fn each_port_is_plugged_as_its_options_say() {
        // (No machine without Vulkan: nothing to plug into.)
        let Ok(mut m) = new_machine("ref") else { return };
        let dir = std::env::temp_dir().join(format!("accucast-ports-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, c, d) = (dir.join("a.vmu"), dir.join("c.vmu"), dir.join("d.vmu"));
        let mut image = accucast_core::maple::vmu::Card::formatted_now().flash.to_vec();
        image[5] = 0x5A;
        std::fs::write(&c, &image).unwrap();
        let mut ports = first_ports(3, Vmu::Card(a.clone()));
        ports[1].vmu = Vmu::Blank;
        ports[2].vmu = Vmu::Card(c.clone());
        ports[1].pad = false;
        ports[3].vmu = Vmu::Card(d.clone());
        let (cards, pads) = plug_maple(&mut m, &ports).unwrap();
        let maple = &m.mem().dc.maple;
        assert_eq!(maple.ports.each_ref().map(|p| p.is_some()), [true, false, true, false]);
        assert_eq!(maple.slots.each_ref().map(|s| s[0].is_some()), [true, false, true, false]);
        assert!(maple.slots.iter().all(|s| s[1].is_none()));
        assert_eq!(pads.each_ref().map(|p| p.is_some()), [true, false, true, false]);
        assert_eq!(cards.each_ref().map(|c| c.is_some()), [true, false, true, false]);
        // C's card is its file's; A's, with no file yet, a fresh one.
        assert_eq!(cards[2].as_ref().unwrap().borrow().flash[5], 0x5A);
        // A's file is made; C's, unchanged, is left; then written once the card changes.
        std::fs::write(&c, b"as it was").unwrap();
        save_vmu(&cards, &ports).unwrap();
        assert_eq!(std::fs::read(&a).unwrap().len(), 131072);
        assert_eq!(std::fs::read(&c).unwrap(), b"as it was");
        assert!(!d.exists());
        cards[2].as_ref().unwrap().borrow_mut().dirty = true;
        save_vmu(&cards, &ports).unwrap();
        assert_eq!(std::fs::read(&c).unwrap()[5], 0x5A);
        std::fs::remove_dir_all(&dir).unwrap();
        // A window's pads take over the controllers plugged in, each its own port's.
        let host: [accucast_core::maple::controller::Pad; 4] = Default::default();
        let mut pad_of = pads;
        drive_pads(&mut m, host.clone(), &mut pad_of);
        for (i, h) in host.iter().enumerate() {
            h.update(|mut s| {
                s.ltrig = 10 + i as u8;
                s
            });
        }
        assert_eq!(pad_of.each_ref().map(|p| p.as_ref().map(|p| p.get().ltrig)), [Some(10), None, Some(12), None]);
        let maple = &m.mem().dc.maple;
        assert_eq!(maple.ports.each_ref().map(|p| p.is_some()), [true, false, true, false]);
        assert!(maple.slots[0][0].is_some() && maple.slots[2][0].is_some());
        // A file that is no card stops the boot.
        let bad = std::env::temp_dir().join(format!("accucast-ports-bad-{}", std::process::id()));
        std::fs::write(&bad, b"short").unwrap();
        let mut ports = first_ports(2, Vmu::None);
        ports[1].vmu = Vmu::Card(bad.clone());
        assert!(plug_maple(&mut m, &ports).is_err());
        std::fs::remove_file(&bad).unwrap();
    }
}
