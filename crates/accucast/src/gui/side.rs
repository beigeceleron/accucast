//! Windows beside the picture's.
//!
//! A [`SideWindow`] is an OS window of its own, filled by one [`Panel`]. It is built from
//! the same parts as the main window, one of each to itself: a present thread
//! ([`vulkan::present`], on its own surface and device, with no picture, so the panel's
//! triangles are drawn on black) and a Dear ImGui context ([`Ui`]). The main thread gives
//! it the SDL events that carry its window's id ([`SideWindow::event`]) and has it draw
//! once each time round its loop ([`SideWindow::frame`]). It never reaches the machine:
//! what the console computes is the same with it open or not.
//!
//! Which there are is [`Side`]; the View menu shows and closes each. To add one: a
//! variant there, and its panel in [`panel`].

use super::menu::Side;
use super::ui::{Overlay, Ui};
use super::vulkan;
use crate::present;
use anyhow::{Context, Result, anyhow};
use ash::vk;
use sdl3::event::{Event, WindowEvent};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;

/// What a side window shows: drawn to fill the window (`ui.io().display_size`).
pub trait Panel {
    fn draw(&mut self, ui: &imgui::Ui);
}

/// The panel of each side window.
pub fn panel(side: Side) -> Box<dyn Panel> {
    match side {
        Side::Tools => Box::new(super::tools::Tools::default()),
        Side::Vmu(port) => Box::new(super::vmu::VmuWindow::new(port as usize)),
    }
}

pub struct SideWindow {
    pub side: Side,
    window: sdl3::video::Window,
    vk: Arc<vulkan::Instance>,
    surface: vk::SurfaceKHR,
    shared: Arc<vulkan::Shared>,
    waker: present::Waker,
    /// Never published to: the window has no picture.
    _publisher: present::Publisher,
    presenter: Option<JoinHandle<Result<()>>>,
    ui: Ui,
    panel: Box<dyn Panel>,
    /// The triangles last given to the present thread.
    shown: Option<Arc<Overlay>>,
}

impl SideWindow {
    /// Open `side`'s window, on the Vulkan instance the main window's surface is on.
    pub fn open(video: &sdl3::VideoSubsystem, vk: &Arc<vulkan::Instance>, side: Side) -> Result<Self> {
        let (title, size) = side.window();
        let mut window = video.window(&title, size.0, size.1).vulkan().resizable().high_pixel_density().build().with_context(|| format!("opening the {} window", title))?;
        super::icon::set(&mut window);
        let surface = unsafe { window.vulkan_create_surface(vk.instance.handle()) }.map_err(|e| anyhow!("making the window's Vulkan surface: {e}"))?;
        let (publisher, latest) = present::frames();
        let waker = latest.waker();
        let shared = Arc::new(vulkan::Shared::default());
        shared.set_size(window.size_in_pixels());
        let (ui, atlas) = Ui::new(Some(video.clipboard()));
        let _ = shared.atlas.set(atlas);
        let presenter = {
            let (vk, shared) = (vk.clone(), shared.clone());
            std::thread::Builder::new().name("present-side".into()).spawn(move || vulkan::present(&vk, surface, latest, &shared, None))
        };
        let presenter = match presenter {
            Ok(p) => p,
            Err(e) => {
                unsafe { vk.destroy_surface(surface) };
                return Err(e.into());
            }
        };
        Ok(Self { side, window, vk: vk.clone(), surface, shared, waker, _publisher: publisher, presenter: Some(presenter), ui, panel: panel(side), shown: None })
    }

    /// SDL's id for the window: its events carry it.
    pub fn id(&self) -> u32 {
        self.window.id()
    }

    /// An event of this window's (but a request to close it, which is the caller's).
    pub fn event(&mut self, e: &Event) {
        match e {
            Event::Window { win_event: WindowEvent::PixelSizeChanged(w, h), .. } => {
                self.shared.set_size(((*w).max(0) as u32, (*h).max(0) as u32));
                self.waker.wake();
            }
            Event::Window { win_event: WindowEvent::Exposed, .. } => {
                self.shared.redraw.store(true, Ordering::Relaxed);
                self.waker.wake();
            }
            _ => {}
        }
        self.ui.event(e);
    }

    /// Draw the panel, and give it to the present thread if it changed. (Twice: what
    /// input or new content changed is laid out in the first.)
    pub fn frame(&mut self) {
        let (pt, px) = (self.window.size(), self.window.size_in_pixels());
        let size = [pt.0.max(1) as f32, pt.1.max(1) as f32];
        let scale = [px.0 as f32 / size[0], px.1 as f32 / size[1]];
        let mut overlay = Overlay::default();
        for _ in 0..2 {
            overlay = self.ui.frame_of(size, scale, |ui| self.panel.draw(ui)).0;
        }
        if self.shown.as_deref() != Some(&overlay) {
            let o = Arc::new(overlay);
            self.shown = Some(o.clone());
            *self.shared.overlay.lock().unwrap() = Some(o);
            self.shared.redraw.store(true, Ordering::Relaxed);
            self.waker.wake();
        }
    }

    /// A text field of the panel's has the keyboard.
    pub fn typing(&self) -> bool {
        self.ui.typing()
    }

    /// Its present thread has ended (it could not go on): the window is to be closed.
    pub fn failed(&self) -> bool {
        self.presenter.as_ref().is_none_or(|p| p.is_finished())
    }
}

impl Drop for SideWindow {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.waker.wake();
        if let Some(p) = self.presenter.take() {
            match p.join() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => say!("window: {}: {e:#}", self.side.window().0),
                Err(_) => say!("window: {}: its present thread panicked", self.side.window().0),
            }
        }
        // (The window itself goes after this, with the fields.)
        unsafe { self.vk.destroy_surface(self.surface) };
    }
}
