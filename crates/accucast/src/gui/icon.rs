//! The windows' icon: the hedgehog in `assets/logo/painting` (by Sinyk, CC BY-SA 4.0; the
//! credit is in `NOTICE` and the About window).
//!
//! On Windows the icon is a resource of the .exe's (`build.rs`), which SDL gives every
//! window: Windows then has each size as it was drawn. Elsewhere SDL is given the
//! pictures here, and the desktop scales them.

use sdl3::iostream::IOStream;
use sdl3::surface::Surface;
use sdl3::video::Window;

/// The icon, and the same at twice the size for a desktop that scales its windows.
const ICON: &[u8] = include_bytes!("../../../../assets/logo/painting/hedgehog-painting-face-128.png");
const ICON_2X: &[u8] = include_bytes!("../../../../assets/logo/painting/hedgehog-painting-face-256.png");

fn load() -> Result<Surface<'static>, sdl3::Error> {
    let png = |bytes| Surface::load_png_io(&mut IOStream::from_bytes(bytes)?);
    let (icon, twice) = (png(ICON)?, png(ICON_2X)?);
    // (The icon keeps a reference of its own to the larger one.)
    match unsafe { sdl3::sys::surface::SDL_AddSurfaceAlternateImage(icon.raw(), twice.raw()) } {
        true => Ok(icon),
        false => Err(sdl3::get_error()),
    }
}

/// Give `window` the icon. A desktop that takes none from a program (some Wayland ones)
/// is left at that.
pub fn set(window: &mut Window) {
    if cfg!(all(windows, target_env = "gnu")) {
        return;
    }
    match load() {
        Ok(icon) => {
            window.set_icon(&icon);
        }
        Err(e) => say!("window: no icon: {e}"),
    }
}

#[cfg(test)]
mod tests {
    /// The pictures built in read as PNGs, the larger one twice the other.
    #[test]
    fn the_icon_loads() {
        let icon = super::load().unwrap();
        assert_eq!((icon.width(), icon.height()), (128, 128));
        assert!(unsafe { sdl3::sys::surface::SDL_SurfaceHasAlternateImages(icon.raw()) });
        let twice = super::Surface::load_png_io(&mut super::IOStream::from_bytes(super::ICON_2X).unwrap()).unwrap();
        assert_eq!((twice.width(), twice.height()), (256, 256));
    }
}
