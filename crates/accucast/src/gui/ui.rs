//! The menu, drawn with Dear ImGui (`imgui-rs`) on the main thread: SDL's mouse and keys
//! into it, the menu bar and its windows made from [`Menu`] and what the window knows
//! ([`View`]), and the triangles that makes ([`Overlay`]) handed to the present thread,
//! which draws them over the picture ([`super::vulkan`]).
//!
//! Dear ImGui and its built-in font (ProggyClean) are MIT; the bindings are MIT or Apache-2.0
//! (notices in `NOTICE`).

use super::assign::{Inputs, PadId, Want};
use super::bind::{Capture, Control, KeyMap, MAX_DEAD_ZONE, Maps, PadMap};
use super::keys;
use super::menu::{AUTO, Action, Form, Menu, Side, Target, VMUS};
use super::session::State;
use crate::encoders::{AudioCodec, Codec, Quality};
use crate::options::{CORES, DRIVES, Options, PORTS, VIDEO_MODES, letter};
use imgui::{Condition, DrawCmd, DrawCmdParams, DrawVert, Key, MouseButton};
use sdl3::event::{Event, WindowEvent};
use sdl3::keyboard::{Mod, Scancode};
use std::time::Instant;

/// The menu's triangles for one frame, in window points (`size` across).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overlay {
    pub size: [f32; 2],
    pub vertices: Vec<DrawVert>,
    pub indices: Vec<u16>,
    pub draws: Vec<Draw>,
}

/// Indices to draw: `count` from `first`, their vertices from `base`, clipped to `clip`
/// (left, top, right, bottom, in points).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Draw {
    pub clip: [f32; 4],
    pub first: u32,
    pub count: u32,
    pub base: i32,
}

/// The font's glyphs, RGBA, for the present thread's texture.
pub struct Atlas {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// What the menu shows besides its own state.
pub struct View<'a> {
    pub state: &'a State,
    /// What the console was last booted with.
    pub running: Option<&'a Options>,
    /// The gamepads plugged in: as the settings name them, and what they call themselves.
    pub gamepads: &'a [(PadId, String)],
    /// What drives each port's controller, as chosen.
    pub inputs: &'a Inputs,
    /// Which key, button or axis works each control.
    pub maps: &'a Maps,
    /// The gamepad driving each port now.
    pub driving: [Option<PadId>; PORTS],
    /// Each port's pad has something pressed or pushed now.
    pub pressed: [bool; PORTS],
    pub fullscreen: bool,
    /// The controllers' input is being written down as a script.
    pub recording: bool,
    /// The hardware encoders that work, by label (`None`: still being looked for).
    pub encoders: Option<&'a Result<Vec<String>, String>>,
    /// The windows open beside this one.
    pub sides: &'a [Side],
}

/// Dear ImGui's state for one window. Each window has its own; Dear ImGui works on one
/// at a time, so a context is made current for a call ([`Ui::with`]) and put away after.
pub struct Ui {
    ctx: Option<imgui::SuspendedContext>,
    last: Instant,
    /// A text field had the keyboard in the last frame.
    typing: bool,
}

/// Held while a context is current: Dear ImGui has one current context in the process.
static CURRENT: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The system clipboard (SDL's) for pasting paths into the form.
struct Clipboard(sdl3::clipboard::ClipboardUtil);

impl imgui::ClipboardBackend for Clipboard {
    fn get(&mut self) -> Option<String> {
        self.0.clipboard_text().ok()
    }
    fn set(&mut self, value: &str) {
        let _ = self.0.set_clipboard_text(value);
    }
}

/// Destroying a context makes it current for a moment: under the lock, like any use.
impl Drop for Ui {
    fn drop(&mut self) {
        let _one = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        self.ctx = None;
    }
}

impl Ui {
    /// The context, its font, and with `clipboard` copy and paste.
    pub fn new(clipboard: Option<sdl3::clipboard::ClipboardUtil>) -> (Self, Atlas) {
        let ctx = {
            let _one = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
            imgui::SuspendedContext::create()
        };
        let mut ui = Self { ctx: Some(ctx), last: Instant::now(), typing: false };
        let atlas = ui.with(|ctx| {
            // No imgui.ini: nothing is written beside the user's files.
            ctx.set_ini_filename(None);
            if let Some(c) = clipboard {
                ctx.set_clipboard_backend(Clipboard(c));
            }
            let fonts = ctx.fonts();
            let t = fonts.build_rgba32_texture();
            let atlas = Atlas { width: t.width, height: t.height, rgba: t.data.to_vec() };
            fonts.tex_id = imgui::TextureId::new(1);
            atlas
        });
        (ui, atlas)
    }

    /// Do `f` with this window's context current.
    fn with<R>(&mut self, f: impl FnOnce(&mut imgui::Context) -> R) -> R {
        let _one = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        let mut ctx = self.ctx.take().expect("the context is put back after each use").activate().expect("no context is current while none holds the lock");
        let r = f(&mut ctx);
        self.ctx = Some(ctx.suspend());
        r
    }

    /// A text field has the keyboard (as of the last frame).
    pub fn typing(&self) -> bool {
        self.typing
    }

    /// SDL's input into Dear ImGui (the main window's only while the menu shows).
    pub fn event(&mut self, e: &Event) {
        self.with(|ctx| Self::input(ctx.io_mut(), e))
    }

    fn input(io: &mut imgui::Io, e: &Event) {
        match e {
            Event::MouseMotion { x, y, .. } => io.add_mouse_pos_event([*x, *y]),
            Event::MouseButtonDown { mouse_btn, .. } | Event::MouseButtonUp { mouse_btn, .. } => {
                let b = match mouse_btn {
                    sdl3::mouse::MouseButton::Left => MouseButton::Left,
                    sdl3::mouse::MouseButton::Right => MouseButton::Right,
                    sdl3::mouse::MouseButton::Middle => MouseButton::Middle,
                    _ => return,
                };
                io.add_mouse_button_event(b, matches!(e, Event::MouseButtonDown { .. }));
            }
            Event::MouseWheel { x, y, .. } => io.add_mouse_wheel_event([*x, *y]),
            Event::Window { win_event: WindowEvent::MouseLeave, .. } => io.add_mouse_pos_event([-f32::MAX, -f32::MAX]),
            Event::TextInput { text, .. } => text.chars().for_each(|c| io.add_input_character(c)),
            Event::KeyDown { scancode: Some(sc), keymod, .. } | Event::KeyUp { scancode: Some(sc), keymod, .. } => {
                let down = matches!(e, Event::KeyDown { .. });
                io.add_key_event(Key::ModCtrl, keymod.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD));
                io.add_key_event(Key::ModShift, keymod.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD));
                io.add_key_event(Key::ModAlt, keymod.intersects(Mod::LALTMOD | Mod::RALTMOD));
                io.add_key_event(Key::ModSuper, keymod.intersects(Mod::LGUIMOD | Mod::RGUIMOD));
                if let Some(k) = key(*sc) {
                    io.add_key_event(k, down);
                }
            }
            _ => {}
        }
    }

    /// One frame of the menu in a window `size` points across with `scale` pixels to the
    /// point: its triangles, and what the user asked for in it.
    pub fn frame(&mut self, size: [f32; 2], scale: [f32; 2], menu: &mut Menu, view: &View) -> (Overlay, Vec<Action>) {
        self.frame_of(size, scale, |ui| {
            let mut actions = Vec::new();
            draw(ui, menu, view, &mut actions);
            actions
        })
    }

    /// One frame of what `draw` draws, in a window `size` points across with `scale`
    /// pixels to the point: its triangles, and what `draw` returned.
    pub fn frame_of<R>(&mut self, size: [f32; 2], scale: [f32; 2], draw: impl FnOnce(&imgui::Ui) -> R) -> (Overlay, R) {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().max(1e-4);
        self.last = now;
        let (o, r, typing) = self.with(|ctx| {
            let io = ctx.io_mut();
            io.delta_time = dt;
            io.display_size = size;
            io.display_framebuffer_scale = scale;
            let r = draw(ctx.new_frame());
            let typing = ctx.io().want_text_input;
            (Self::triangles(ctx.render(), size), r, typing)
        });
        self.typing = typing;
        (o, r)
    }

    /// A frame's draw lists as one [`Overlay`].
    fn triangles(dd: &imgui::DrawData, size: [f32; 2]) -> Overlay {
        let mut o = Overlay { size, ..Default::default() };
        let at = dd.display_pos;
        for list in dd.draw_lists() {
            let (base, first) = (o.vertices.len() as i32, o.indices.len() as u32);
            o.vertices.extend_from_slice(list.vtx_buffer());
            o.indices.extend_from_slice(list.idx_buffer());
            for cmd in list.commands() {
                if let DrawCmd::Elements { count, cmd_params: DrawCmdParams { clip_rect: c, vtx_offset, idx_offset, .. } } = cmd {
                    let clip = [c[0] - at[0], c[1] - at[1], c[2] - at[0], c[3] - at[1]];
                    o.draws.push(Draw { clip, first: first + idx_offset as u32, count: count as u32, base: base + vtx_offset as i32 });
                }
            }
        }
        o
    }
}

/// Dear ImGui's key for the keys a text field uses (and its shortcuts).
fn key(sc: Scancode) -> Option<Key> {
    Some(match sc {
        Scancode::Tab => Key::Tab,
        Scancode::Left => Key::LeftArrow,
        Scancode::Right => Key::RightArrow,
        Scancode::Up => Key::UpArrow,
        Scancode::Down => Key::DownArrow,
        Scancode::PageUp => Key::PageUp,
        Scancode::PageDown => Key::PageDown,
        Scancode::Home => Key::Home,
        Scancode::End => Key::End,
        Scancode::Insert => Key::Insert,
        Scancode::Delete => Key::Delete,
        Scancode::Backspace => Key::Backspace,
        Scancode::Space => Key::Space,
        Scancode::Return => Key::Enter,
        Scancode::KpEnter => Key::KeypadEnter,
        Scancode::Escape => Key::Escape,
        Scancode::A => Key::A,
        Scancode::C => Key::C,
        Scancode::V => Key::V,
        Scancode::X => Key::X,
        Scancode::Y => Key::Y,
        Scancode::Z => Key::Z,
        _ => return None,
    })
}

const RED: [f32; 4] = [1.0, 0.45, 0.4, 1.0];
const GREEN: [f32; 4] = [0.35, 0.9, 0.45, 1.0];
const GREY: [f32; 4] = [0.55, 0.55, 0.55, 1.0];
const YELLOW: [f32; 4] = [1.0, 0.85, 0.3, 1.0];

/// The menu bar and whichever of its windows are open.
fn draw(ui: &imgui::Ui, menu: &mut Menu, view: &View, actions: &mut Vec<Action>) {
    let running = view.state.running();
    let paused = matches!(view.state, State::Running { paused: true, .. });
    ui.main_menu_bar(|| {
        ui.menu(tr!("console.menu"), || {
            if ui.menu_item(tr!("console.open_program")) {
                actions.push(Action::Browse(Target::OpenProgram));
            }
            ui.separator();
            if ui.menu_item_config(tr!("console.pause")).shortcut("P").selected(paused).enabled(running).build() {
                actions.push(Action::Pause(!paused));
            }
            ui.separator();
            if ui.menu_item_config(tr!("console.quick_save")).shortcut("F5").enabled(running).build() {
                actions.push(Action::QuickSave);
            }
            if ui.menu_item_config(tr!("console.quick_load")).shortcut("F8").enabled(running).build() {
                actions.push(Action::QuickLoad);
            }
            if ui.menu_item_config(tr!("console.save_state")).enabled(running).build() {
                actions.push(Action::Browse(Target::SaveState));
            }
            if ui.menu_item_config(tr!("console.load_state")).enabled(running).build() {
                actions.push(Action::Browse(Target::LoadState));
            }
            ui.separator();
            // Each VMU's card, by where the VMU is; with none, the lines greyed.
            let vmus: Vec<usize> = (0..PORTS).filter(|&p| running && view.running.is_some_and(|o| *o.ports[p].plugged_vmu() != crate::options::Vmu::None)).collect();
            for &p in &vmus {
                if ui.menu_item(tr!("console.save_vmu_port", port = letter(p))) {
                    actions.push(Action::Browse(Target::VmuSave(p as u8)));
                }
                if ui.menu_item(tr!("console.load_vmu_port", port = letter(p))) {
                    actions.push(Action::Browse(Target::VmuLoad(p as u8)));
                }
            }
            if vmus.is_empty() {
                ui.menu_item_config(tr!("console.save_vmu")).enabled(false).build();
                ui.menu_item_config(tr!("console.load_vmu")).enabled(false).build();
            }
            ui.separator();
            // The player's input as an `--input` script, to the SH-4 cycle.
            if ui.menu_item_config(tr!("console.record_input")).enabled(running && !view.recording).build() {
                actions.push(Action::Browse(Target::InputRecord));
            }
            if ui.menu_item_config(tr!("console.restart_record_input")).enabled(view.running.is_some()).build() {
                actions.push(Action::Browse(Target::InputRecordRestart));
            }
            if ui.menu_item_config(tr!("console.stop_recording")).enabled(running && view.recording).build() {
                actions.push(Action::StopRecording);
            }
            // A recording made so: the console booted as its header says, and played.
            if ui.menu_item(tr!("console.play_recording")) {
                actions.push(Action::Browse(Target::InputPlay));
            }
            ui.separator();
            if let Some(o) = view.running
                && ui.menu_item(tr!("console.restart"))
            {
                actions.push(Action::Boot(o.clone()));
            }
            if ui.menu_item(tr!("console.settings")) {
                menu.settings = true;
            }
            ui.separator();
            if ui.menu_item(tr!("console.quit")) {
                actions.push(Action::Quit);
            }
        });
        ui.menu(tr!("view.menu"), || {
            if ui.menu_item_config(tr!("view.fullscreen")).shortcut("F11").selected(view.fullscreen).build() {
                actions.push(Action::Fullscreen(!view.fullscreen));
            }
            ui.menu_with_enabled(tr!("view.window_size"), !view.fullscreen, || {
                for (label, s) in [(tr!("view.size_1"), 1.0), (tr!("view.size_1_5"), 1.5), (tr!("view.size_2"), 2.0), (tr!("view.size_3"), 3.0)] {
                    if ui.menu_item(label) {
                        actions.push(Action::Scale(s));
                    }
                }
            });
            if ui.menu_item_config(tr!("view.hide_menu")).shortcut("Esc").enabled(running).build() {
                menu.toggle(running);
            }
            ui.separator();
            // Windows of their own beside this one: shown and closed here.
            for side in Side::listed(view.running, view.sides) {
                if ui.menu_item_config(side.label()).selected(view.sides.contains(&side)).build() {
                    actions.push(Action::Side(side));
                }
            }
            if !view.running.is_some_and(|o| o.ports.iter().any(|p| *p.plugged_vmu() != crate::options::Vmu::None)) {
                ui.text_disabled(tr!("view.no_vmu"));
            }
        });
        ui.menu(tr!("controllers_menu.menu"), || {
            if ui.menu_item(tr!("controllers_menu.controllers")) {
                menu.controllers = true;
            }
            if ui.menu_item(tr!("controllers_menu.mapping")) {
                menu.mapping = true;
            }
        });
        ui.menu(tr!("help.menu"), || {
            if ui.menu_item(tr!("help.about")) {
                menu.about = true;
            }
        });
        // The console's state at the right.
        let status = match view.state {
            State::Idle => tr!("status.idle").to_string(),
            State::Running { paused: true, .. } => tr!("status.paused").to_string(),
            State::Running { speed, host, .. } => {
                let running = tr!("status.running", host = format_args!("{:.0}", host * 100.0), real = format_args!("{:.0}", speed * 100.0));
                if view.recording { format!("{}{running}", tr!("status.recording")) } else { running }
            }
            State::Ended => tr!("status.ended").to_string(),
            State::Failed(_) => tr!("status.failed").to_string(),
        };
        // With the last note if both fit; else the note, else the state alone.
        let mut lines = vec![status];
        if let Some(n) = &menu.note {
            lines.insert(0, n.clone());
            lines.insert(0, format!("{n}   |   {}", lines[1]));
        }
        for line in lines {
            let x = ui.window_size()[0] - ui.calc_text_size(&line)[0] - 12.0;
            if x > ui.cursor_pos()[0] {
                ui.set_cursor_pos([x, ui.cursor_pos()[1]]);
                ui.text_disabled(&line);
                break;
            }
        }
    });
    if menu.settings {
        settings(ui, menu, view, actions);
    }
    if menu.controllers {
        controllers(ui, menu, view, actions);
    }
    if menu.mapping {
        mapping(ui, menu, view, actions);
    }
    if menu.about {
        about(ui, menu, actions);
    }
}

/// Where the icon's painting is, and the licence it and the icon are under (as in
/// `NOTICE`).
const ICON_PAGE: &str = "https://commons.wikimedia.org/wiki/File:Hedgehog2_2019.1.22.png";
const ICON_LICENSE: &str = "https://creativecommons.org/licenses/by-sa/4.0/";

/// The About window: what accucast is, whose picture its icon is, what is built in.
fn about(ui: &imgui::Ui, menu: &mut Menu, actions: &mut Vec<Action>) {
    let size = ui.io().display_size;
    ui.window(tr_id!("about.title")).opened(&mut menu.about).always_auto_resize(true).collapsible(false).position([size[0] / 2.0, size[1] / 2.0], Condition::Appearing).position_pivot([0.5, 0.5]).build(|| {
        ui.text(tr!("about.what"));
        ui.text(tr!("about.license"));
        ui.separator();
        ui.text(tr!("about.icon"));
        ui.text(tr!("about.icon_license"));
        ui.text_disabled(tr!("about.icon_changes"));
        for (label, url) in [(tr!("about.icon_page"), ICON_PAGE), (tr!("about.icon_license_page"), ICON_LICENSE)] {
            if ui.button(label) {
                actions.push(Action::OpenPage(url));
            }
            ui.same_line();
            ui.text_disabled(url);
        }
        ui.separator();
        ui.text(tr!("about.built_with"));
        ui.text_disabled(tr!("about.notices"));
    });
}

/// The mappings the Mapping window can show: the keyboard's, each model of gamepad
/// plugged in, each model with a mapping kept that is not, and the one it shows now
/// whatever it is. By the model's GUID (`None`: the keyboard), with a label.
pub fn map_sources(view: &View, now: &Option<String>) -> Vec<(Option<String>, String)> {
    let mut sources = vec![(None, tr!("mapping.keyboard").to_string())];
    for (id, name) in view.gamepads {
        if !sources.iter().any(|(g, _)| g.as_ref() == Some(&id.guid)) {
            sources.push((Some(id.guid.clone()), name.clone()));
        }
    }
    let named = |guid: &str| view.maps.pads.get(guid).map(|p| p.1.as_str()).filter(|n| !n.is_empty()).unwrap_or(tr!("mapping.a_gamepad")).to_string();
    for guid in view.maps.pads.keys().chain(now) {
        if !sources.iter().any(|(g, _)| g.as_ref() == Some(guid)) {
            sources.push((Some(guid.clone()), tr!("common.not_plugged_in", name = named(guid))));
        }
    }
    sources
}

/// What works `c` in the mapping of `source`, in words; `None`, nothing.
pub fn bound(maps: &Maps, source: &Option<String>, c: Control) -> Option<String> {
    match source {
        None => maps.keyboard.0[c as usize].map(keys::name),
        Some(guid) => maps.pad(guid).map[c as usize].map(|i| i.label().to_string()),
    }
}

/// The Mapping window: which key, button or axis works each of the controller's controls,
/// for the keyboard or a model of gamepad. "Change" waits for the next key or gamepad
/// input (the window's loop binds it: `mod.rs`); a change takes effect at once and is kept.
fn mapping(ui: &imgui::Ui, menu: &mut Menu, view: &View, actions: &mut Vec<Action>) {
    use imgui::{TableColumnFlags, TableColumnSetup, TableFlags};
    let mut open = true;
    let Menu { map_source, capture, map_note, .. } = menu;
    ui.window(tr_id!("mapping.title")).opened(&mut open).always_auto_resize(true).collapsible(false).position([60.0, 50.0], Condition::Appearing).build(|| {
        let sources = map_sources(view, map_source);
        let now = sources.iter().position(|(g, _)| g == map_source).unwrap_or(0);
        ui.align_text_to_frame_padding();
        ui.text(tr!("mapping.for"));
        ui.same_line();
        ui.set_next_item_width(330.0);
        if let Some(_c) = ui.begin_combo("##source", &sources[now].1) {
            for (n, (guid, label)) in sources.iter().enumerate() {
                if ui.selectable_config(format!("{label}##{n}")).selected(n == now).build() && n != now {
                    (*map_source, *capture, *map_note) = (guid.clone(), None, None);
                }
            }
        }
        // A gamepad's inputs are taken from it: it has to be plugged in to change them.
        let here = map_source.as_ref().is_none_or(|g| view.gamepads.iter().any(|(id, _)| &id.guid == g));
        let name = map_source.as_ref().and_then(|g| view.gamepads.iter().find(|(id, _)| &id.guid == g)).map(|(_, n)| n.as_str()).unwrap_or_default();
        // The mappings with this source's control `c` set to nothing, or all as at first.
        let changed = |change: &dyn Fn(&mut KeyMap, &mut PadMap)| {
            let mut maps = view.maps.clone();
            let mut pad = map_source.as_ref().map(|g| maps.pad(g)).unwrap_or_default();
            change(&mut maps.keyboard, &mut pad);
            if let Some(g) = map_source.as_ref() {
                let kept = maps.pads.get(g).map(|p| p.1.clone()).unwrap_or_default();
                maps.set_pad(g, if name.is_empty() { &kept } else { name }, pad);
            }
            Action::Maps(maps)
        };
        let column = |name: &'static str, width: f32| {
            let mut c = TableColumnSetup::new(name);
            c.flags = TableColumnFlags::WIDTH_FIXED;
            c.init_width_or_weight = width;
            c
        };
        let columns = [column(tr!("mapping.controller"), 150.0), column(if map_source.is_none() { tr!("mapping.key") } else { tr!("mapping.button_or_axis") }, 230.0), column("", 130.0)];
        if let Some(_t) = ui.begin_table_header_with_flags("controls", columns, TableFlags::ROW_BG | TableFlags::BORDERS_INNER_H | TableFlags::PAD_OUTER_X) {
            for c in Control::ALL {
                let _id = ui.push_id_usize(c as usize);
                ui.table_next_row();
                ui.table_next_column();
                ui.align_text_to_frame_padding();
                ui.text(c.label());
                ui.table_next_column();
                ui.align_text_to_frame_padding();
                let input = bound(view.maps, map_source, c);
                match (capture.is_some_and(|cap| cap.control == c), &input) {
                    (true, _) => ui.text_colored(YELLOW, if map_source.is_none() { tr!("mapping.press_key") } else { tr!("mapping.press_button") }),
                    (false, Some(i)) => ui.text(i),
                    (false, None) => ui.text_disabled(tr!("mapping.nothing")),
                }
                ui.table_next_column();
                ui.disabled(!here, || {
                    if ui.button(tr!("mapping.change")) {
                        (*capture, *map_note) = (Some(Capture { control: c, all: false }), None);
                    }
                });
                ui.same_line();
                ui.disabled(input.is_none(), || {
                    if ui.button(tr!("mapping.clear")) {
                        (*capture, *map_note) = (None, None);
                        actions.push(changed(&|k, p| (k.0[c as usize], p.map[c as usize]) = if map_source.is_none() { (None, p.map[c as usize]) } else { (k.0[c as usize], None) }));
                    }
                });
            }
        }
        if let Some(g) = map_source.as_ref() {
            // The dead zone, as a share of the stick's travel.
            let mut zone = (view.maps.pad(g).dead_zone as f32 / 327.67).round() as i32;
            ui.set_next_item_width(200.0);
            if ui.slider_config(tr!("mapping.dead_zone"), 0, MAX_DEAD_ZONE * 100 / 32767).display_format("%d%%").build(&mut zone) {
                actions.push(changed(&|_, p| p.dead_zone = (zone * 32767 / 100).clamp(0, MAX_DEAD_ZONE)));
            }
            if !here {
                ui.text_disabled(tr!("mapping.plug_in"));
            }
        }
        if let Some(n) = map_note.as_deref() {
            ui.text_wrapped(n);
        }
        ui.separator();
        ui.disabled(!here, || {
            if ui.button(tr!("mapping.set_all")) {
                (*capture, *map_note) = (Some(Capture { control: Control::ALL[0], all: true }), None);
            }
        });
        ui.same_line();
        if ui.button(tr!("mapping.default")) {
            (*capture, *map_note) = (None, None);
            actions.push(changed(&|k, p| if map_source.is_none() { *k = KeyMap::default() } else { *p = PadMap::default() }));
        }
        ui.text_disabled(tr!("mapping.own_keys"));
    });
    menu.mapping = open;
    if !open {
        (menu.capture, menu.map_note) = (None, None);
    }
}

/// How the form differs from the running console's settings, and the button that boots
/// with it: the foot of the settings window and of the Controllers window.
fn boot_row(ui: &imgui::Ui, form: &mut Form, message: &mut Option<String>, view: &View, actions: &mut Vec<Action>) {
    let pending = form.pending(view.running);
    match &pending {
        Err(e) => ui.text_colored(RED, e),
        Ok(_) if view.running.is_none() => ui.text_disabled(tr!("boot.none_running")),
        Ok(c) if c.is_empty() => ui.text_disabled(tr!("boot.same")),
        Ok(c) => ui.text(tr!("boot.changed", list = c.join(", "))),
    }
    let label = if view.running.is_some() { tr!("boot.restart") } else { tr!("boot.boot") };
    ui.disabled(pending.is_err(), || {
        if ui.button(label)
            && let Ok(o) = form.options()
        {
            *message = None;
            actions.push(Action::Boot(o));
        }
    });
    if let Some(r) = view.running {
        ui.same_line();
        if ui.button(tr!("boot.revert")) {
            *form = Form::from(r);
        }
    }
}

/// What the form plugs into the ports, in a line: `A (VMU), C`, or `none`.
pub fn plugged(form: &Form) -> String {
    let ports: Vec<String> = form.ports.iter().enumerate().filter(|(_, p)| p.pad).map(|(i, p)| format!("{}{}", letter(i), if p.vmu != 0 { tr!("settings.with_vmu") } else { "" })).collect();
    if ports.is_empty() { tr!("settings.no_controllers").into() } else { ports.join(", ") }
}

/// The choices of gamepad for `port`, each with its label: whichever is free (saying which
/// that is now), none, each gamepad plugged in (saying whose it is, if another port's),
/// and the port's own named one if it is not plugged in.
pub fn gamepad_choices(port: usize, view: &View) -> Vec<(String, Want, String)> {
    let name_of = |id: &PadId| view.gamepads.iter().find(|(p, _)| p == id).map(|(_, n)| n.as_str());
    let auto = match (&view.inputs.want[port], view.driving[port].as_ref().and_then(name_of)) {
        (Want::Auto, Some(n)) => tr!("controllers.any_free_now", name = n),
        _ => tr!("controllers.any_free").to_string(),
    };
    let mut c = vec![(auto, Want::Auto, String::new()), (tr!("controllers.no_gamepad").to_string(), Want::None, String::new())];
    for (id, name) in view.gamepads {
        // Two of a model are told apart by their place.
        let twin = view.gamepads.iter().filter(|(p, _)| p.guid == id.guid).count() > 1;
        let nth = if twin { format!(" #{}", id.nth + 1) } else { String::new() };
        let other = (0..PORTS).find(|&p| p != port && view.driving[p].as_ref() == Some(id));
        let whose = other.map(|p| tr!("controllers.driving_port", port = letter(p))).unwrap_or_default();
        c.push((format!("{name}{nth}{whose}"), Want::This(id.clone()), name.clone()));
    }
    if let Want::This(id) = &view.inputs.want[port]
        && name_of(id).is_none()
    {
        let name = if view.inputs.names[port].is_empty() { tr!("controllers.gamepad_chosen") } else { &view.inputs.names[port] };
        c.push((tr!("common.not_plugged_in", name = name), Want::This(id.clone()), view.inputs.names[port].clone()));
    }
    c
}

/// The Controllers window: what is plugged into each port (the console's side, which takes
/// effect when it boots again) and what drives each controller (the host's, which takes
/// effect at once and is kept).
fn controllers(ui: &imgui::Ui, menu: &mut Menu, view: &View, actions: &mut Vec<Action>) {
    use imgui::{TableColumnFlags, TableColumnSetup, TableFlags};
    let mut open = true;
    let Menu { form, message, moved, mapping, map_source, .. } = menu;
    let size = ui.io().display_size;
    ui.window(tr_id!("controllers.title")).opened(&mut open).always_auto_resize(true).collapsible(false).position([size[0] / 2.0, size[1] / 2.0], Condition::Appearing).position_pivot([0.5, 0.5]).build(|| {
        let column = |name: &'static str, width: f32| {
            let mut c = TableColumnSetup::new(name);
            c.flags = TableColumnFlags::WIDTH_FIXED;
            c.init_width_or_weight = width;
            c
        };
        let columns = [column(tr!("controllers.port"), 44.0), column(tr!("controllers.controller"), 112.0), column(tr!("controllers.driven_by"), 420.0), column(tr!("controllers.vmu_column"), 300.0)];
        if let Some(_t) = ui.begin_table_header_with_flags("ports", columns, TableFlags::ROW_BG | TableFlags::BORDERS_INNER_H | TableFlags::PAD_OUTER_X) {
            for port in 0..PORTS {
                let _id = ui.push_id_usize(port);
                let p = &mut form.ports[port];
                ui.table_next_row();
                ui.table_next_column();
                // The port's letter, and a light that is on while its pad has anything
                // pressed: which gamepad is whose, at a press.
                ui.align_text_to_frame_padding();
                ui.text(format!(" {}", letter(port)));
                ui.same_line();
                let at = ui.cursor_screen_pos();
                let h = ui.frame_height();
                let centre = [at[0] + 6.0, at[1] + h / 2.0];
                let draw = ui.get_window_draw_list();
                if view.pressed[port] {
                    draw.add_circle(centre, 5.0, GREEN).filled(true).build();
                } else {
                    draw.add_circle(centre, 5.0, GREY).build();
                }
                ui.dummy([12.0, h]);
                ui.table_next_column();
                ui.checkbox("##pad", &mut p.pad);
                ui.same_line();
                ui.text_disabled(if p.pad { tr!("controllers.plugged_in") } else { tr!("controllers.not_plugged") });
                ui.table_next_column();
                // (What drives the controller the form plugs in: with none, nothing to say.)
                ui.disabled(!p.pad, || {
                    let mut keyboard = view.inputs.keyboard == Some(port);
                    if ui.checkbox(tr!("controllers.keyboard"), &mut keyboard) {
                        let mut i = view.inputs.clone();
                        i.set_keyboard(port, keyboard);
                        actions.push(Action::Input(i));
                    }
                    ui.same_line();
                    let choices = gamepad_choices(port, view);
                    let now = choices.iter().rposition(|(_, w, _)| *w == view.inputs.want[port]).unwrap_or(0);
                    ui.set_next_item_width(240.0);
                    if let Some(_c) = ui.begin_combo("##gamepad", &choices[now].0) {
                        for (n, (label, want, name)) in choices.iter().enumerate() {
                            if ui.selectable_config(format!("{label}##{n}")).selected(n == now).build() && n != now {
                                let mut i = view.inputs.clone();
                                *moved = i.choose(port, want.clone(), name).map(|from| tr!("controllers.moved", name = name, from = letter(from), to = letter(port)));
                                actions.push(Action::Input(i));
                            }
                        }
                    }
                    // Its mapping: the gamepad's that drives it, else the keyboard's.
                    ui.same_line();
                    if ui.button(tr!("controllers.mapping")) {
                        *mapping = true;
                        *map_source = view.driving[port].as_ref().map(|id| id.guid.clone());
                    }
                });
                ui.table_next_column();
                ui.disabled(!p.pad, || {
                    ui.set_next_item_width(200.0);
                    ui.combo_simple_string("##vmu", &mut p.vmu, &VMUS.map(|vmu| vmu()));
                    if p.vmu == 2 {
                        ui.set_next_item_width(220.0);
                        ui.input_text("##card", &mut p.vmu_path).hint(tr!("controllers.card_hint")).build();
                        ui.same_line();
                        if ui.button(tr!("common.file")) {
                            actions.push(Action::Browse(Target::Vmu(port as u8)));
                        }
                        let path = p.vmu_path.trim();
                        if !path.is_empty() && !std::path::Path::new(path).exists() {
                            ui.text_disabled(tr!("controllers.new_card"));
                        }
                    }
                });
            }
        }
        if let Some(m) = moved.as_deref() {
            ui.text_wrapped(m);
        }
        if view.gamepads.is_empty() {
            ui.text_disabled(tr!("controllers.no_gamepads"));
        }
        ui.text_disabled(tr!("controllers.when"));
        let mut background = view.inputs.background;
        if ui.checkbox(tr!("controllers.background"), &mut background) {
            let mut i = view.inputs.clone();
            i.background = background;
            actions.push(Action::Input(i));
        }
        ui.separator();
        boot_row(ui, form, message, view, actions);
    });
    menu.controllers = open;
    if !open {
        menu.moved = None;
    }
}

/// The settings window: what the console boots with next.
fn settings(ui: &imgui::Ui, menu: &mut Menu, view: &View, actions: &mut Vec<Action>) {
    let mut open = true;
    let Menu { form, message, controllers, .. } = menu;
    ui.window(tr_id!("settings.title")).opened(&mut open).always_auto_resize(true).collapsible(false).position([20.0, 40.0], Condition::Appearing).build(|| {
        ui.text_disabled(tr!("settings.when"));
        ui.separator();
        file(ui, tr!("settings.disc"), &mut form.disc, Some(Target::Disc), actions);
        ui.same_line();
        if ui.button(tr!("settings.folder")) {
            actions.push(Action::Browse(Target::DiscFolder));
        }
        ui.same_line();
        if ui.button(tr!("settings.no_disc")) {
            form.disc.clear();
        }
        if form.disc.trim().is_empty() {
            ui.text_disabled(tr!("settings.no_disc_note"));
        }
        file(ui, tr!("settings.program"), &mut form.program, Some(Target::Program), actions);
        ui.same_line();
        if ui.button(tr!("settings.no_program")) {
            form.program.clear();
        }
        if !form.program.trim().is_empty() {
            ui.text_disabled(tr!("settings.program_note"));
            ui.disabled(!form.dcload, || file(ui, tr!("settings.pc_root"), &mut form.pc_root, Some(Target::PcRoot), actions));
            ui.checkbox(tr!("settings.dcload"), &mut form.dcload);
        }
        file(ui, tr!("settings.bios"), &mut form.bios, Some(Target::Bios), actions);
        file(ui, tr!("settings.flash"), &mut form.flash, Some(Target::Flash), actions);
        ui.set_next_item_width(160.0);
        ui.combo_simple_string(tr!("settings.drive"), &mut form.drive, &DRIVES);
        ui.set_next_item_width(160.0);
        ui.combo_simple_string(tr!("settings.core"), &mut form.core, &CORES);
        ui.checkbox(tr!("settings.fixed_clock"), &mut form.fixed_clock);
        if form.fixed_clock {
            ui.same_line();
            ui.set_next_item_width(140.0);
            ui.input_text("##clock", &mut form.clock).build();
        }
        ui.checkbox(tr!("settings.save_flash"), &mut form.save_flash);
        // What is plugged into the ports, in a line; the Controllers window changes it.
        ui.align_text_to_frame_padding();
        ui.text(tr!("settings.controllers", list = plugged(form)));
        ui.same_line();
        if ui.button(tr!("settings.controllers_button")) {
            *controllers = true;
        }
        ui.checkbox(tr!("settings.bba"), &mut form.bba);
        if form.bba {
            ui.same_line();
            ui.set_next_item_width(140.0);
            ui.input_text("##net", &mut form.net).build();
        }
        ui.checkbox(tr!("settings.record"), &mut form.record);
        if form.record {
            file(ui, tr!("settings.video"), &mut form.video, Some(Target::Video), actions);
            ui.checkbox(tr!("settings.border"), &mut form.border);
            ui.same_line();
            ui.set_next_item_width(100.0);
            ui.input_text(tr!("settings.size"), &mut form.size).build();
            recording(ui, form, view.encoders);
        }
        ui.separator();
        boot_row(ui, form, message, view, actions);
        if let Some(m) = message.as_deref() {
            // Wrapped within the form's width (the window sizes itself to its contents).
            let _wrap = ui.push_text_wrap_pos_with_pos(700.0);
            ui.text_colored(RED, m);
        }
    });
    menu.settings = open;
}

/// A file's field: its label, the path, and a button for a dialog; "(not found)" when the
/// path names nothing (a video is written, so it need not exist).
/// How the recording is encoded: its mode, a direct one's encoder, codec, quality and
/// scale (only the encoders that work here), and the sound's codec.
fn recording(ui: &imgui::Ui, form: &mut Form, encoders: Option<&Result<Vec<String>, String>>) {
    ui.set_next_item_width(160.0);
    ui.combo_simple_string(tr!("settings.encoding"), &mut form.video_mode, &VIDEO_MODES);
    match form.video_mode {
        0 => ui.text_disabled(tr!("settings.standard_note")),
        1 => ui.text_disabled(tr!("settings.lossless_note")),
        _ => match encoders {
            None => ui.text_disabled(tr!("settings.encoders_looking")),
            Some(Err(e)) => ui.text_colored(RED, tr!("settings.encoders_error", error = e)),
            Some(Ok(list)) if list.is_empty() => ui.text_colored(RED, tr!("settings.encoders_none")),
            Some(Ok(list)) => {
                let mut choices = vec![AUTO.to_string()];
                choices.extend(list.iter().cloned());
                // An encoder from the command line that is not here stays, to be refused at boot.
                if !choices.contains(&form.encoder) {
                    choices.push(form.encoder.clone());
                }
                let mut at = choices.iter().position(|c| *c == form.encoder).unwrap_or(0);
                ui.set_next_item_width(260.0);
                if ui.combo_simple_string(tr!("settings.encoder"), &mut at, &choices) {
                    form.encoder = choices[at].clone();
                }
                if form.encoder == AUTO {
                    let codecs: Vec<&str> = Codec::ALL.iter().map(|c| c.name()).collect();
                    ui.set_next_item_width(160.0);
                    ui.combo_simple_string(tr!("settings.codec"), &mut form.codec, &codecs);
                }
                ui.set_next_item_width(160.0);
                ui.combo_simple_string(tr!("settings.quality"), &mut form.quality, &Quality::ALL.map(|q| format!("{q:?}").to_lowercase()));
                ui.set_next_item_width(160.0);
                ui.slider(tr!("settings.scale"), 1, 4, &mut form.scale);
                ui.text_disabled(tr!("settings.scale_note"));
            }
        },
    }
    let mut sounds = vec![tr!("settings.sound_of_mode", codec = if form.video_mode == 1 { "flac" } else { "aac" })];
    sounds.extend(AudioCodec::ALL.map(|a| format!("{a:?}").to_lowercase()));
    ui.set_next_item_width(160.0);
    ui.combo_simple_string(tr!("settings.sound"), &mut form.sound, &sounds);
}

fn file(ui: &imgui::Ui, label: &str, path: &mut String, browse: Option<Target>, actions: &mut Vec<Action>) {
    let _id = ui.push_id(label);
    ui.align_text_to_frame_padding();
    ui.text(label);
    ui.same_line_with_pos(80.0);
    ui.set_next_item_width(420.0);
    let hint = if browse == Some(Target::PcRoot) { tr!("settings.pc_root_hint") } else { "" };
    ui.input_text("##path", path).hint(hint).build();
    if let Some(t) = browse {
        ui.same_line();
        let label = match t {
            Target::Video => tr!("settings.save_as"),
            Target::PcRoot => tr!("settings.folder"),
            _ => tr!("common.file"),
        };
        if ui.button(label) {
            actions.push(Action::Browse(t));
        }
    }
    if browse != Some(Target::Video) && !path.trim().is_empty() && !std::path::Path::new(path.trim()).exists() {
        ui.same_line();
        ui.text_colored(RED, tr!("settings.not_found"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view<'a>(state: &'a State, running: Option<&'a Options>) -> View<'a> {
        static INPUTS: std::sync::LazyLock<Inputs> = std::sync::LazyLock::new(|| Inputs::from_host(&Default::default()));
        static MAPS: std::sync::LazyLock<Maps> = std::sync::LazyLock::new(Maps::default);
        View { state, running, gamepads: &[], inputs: &INPUTS, maps: &MAPS, driving: Default::default(), pressed: [false; PORTS], fullscreen: false, recording: false, encoders: None, sides: &[] }
    }

    /// While the controllers' input is being recorded the bar says so.
    #[test]
    fn the_bar_says_input_is_recorded() {
        let (mut ui, _) = Ui::new(None);
        let o = Options::no_disc("ref");
        let mut menu = Menu::new(&o, true);
        let state = State::Running { paused: false, speed: 1.0, host: 1.0 };
        let mut drawn = |recording| {
            let v = View { recording, ..view(&state, Some(&o)) };
            // (Wide, so that the bar has room for the words however long they are.)
            ui.frame([2400.0, 720.0], [1.0, 1.0], &mut menu, &v);
            let (overlay, actions) = ui.frame([2400.0, 720.0], [1.0, 1.0], &mut menu, &v);
            assert!(actions.is_empty());
            overlay.indices.len()
        };
        let (plain, recording) = (drawn(false), drawn(true));
        // The words saying so more: two triangles a letter.
        assert_eq!(recording, plain + tr!("status.recording").replace(' ', "").len() * 6);
    }

    /// The About window credits the icon as its licence asks: the painter, the painting's
    /// page, the licence and what was changed.
    #[test]
    fn the_about_window_credits_the_icon() {
        assert!(tr!("about.icon").contains("Sinyk") && tr!("about.icon_license").contains("CC BY-SA 4.0"));
        let notice = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../NOTICE")).unwrap();
        assert!(notice.contains(ICON_PAGE) && notice.contains(ICON_LICENSE));
        let (mut ui, _) = Ui::new(None);
        let mut menu = Menu::new(&Options::no_disc("ref"), true);
        let v = view(&State::Idle, None);
        let mut drawn = |about| {
            menu.about = about;
            ui.frame([1280.0, 720.0], [1.0, 1.0], &mut menu, &v);
            let (overlay, actions) = ui.frame([1280.0, 720.0], [1.0, 1.0], &mut menu, &v);
            assert!(actions.is_empty() && menu.about == about);
            overlay.indices.len()
        };
        let shut = drawn(false);
        // (Two triangles a letter: at least the addresses are there to read.)
        assert!(drawn(true) > shut + (ICON_PAGE.len() + ICON_LICENSE.len()) * 6);
    }

    /// What is plugged in, in the settings window's line.
    #[test]
    fn the_ports_in_a_line() {
        let mut o = Options::no_disc("ref");
        o.ports = crate::options::first_ports(0, crate::options::Vmu::Blank);
        // (A's VMU with no controller is not plugged in.)
        assert_eq!(plugged(&Form::from(&o)), tr!("settings.no_controllers"));
        o.ports[0].pad = true;
        o.ports[2].pad = true;
        assert_eq!(plugged(&Form::from(&o)), format!("A{}, C", tr!("settings.with_vmu")));
    }

    /// A port's choices of gamepad say which is free, whose each one is, and keep a named
    /// one that is not plugged in.
    #[test]
    fn a_ports_choices_of_gamepad() {
        let pad = |guid: &str, nth| PadId { guid: guid.into(), nth };
        let state = State::Idle;
        let gamepads = [(pad("x", 0), "X Pad".to_string()), (pad("p", 0), "P Pad".to_string()), (pad("x", 1), "X Pad".to_string())];
        let mut inputs = Inputs::from_host(&Default::default());
        inputs.choose(1, Want::This(pad("x", 1)), "X Pad");
        inputs.choose(2, Want::This(pad("gone", 0)), "Old Pad");
        inputs.choose(3, Want::This(pad("gone", 3)), "");
        let v = View { gamepads: &gamepads, inputs: &inputs, driving: [Some(pad("x", 0)), Some(pad("x", 1)), None, None], ..view(&state, None) };
        let labels = |port| gamepad_choices(port, &v).into_iter().map(|(l, ..)| l).collect::<Vec<_>>();
        let (none, driving) = (tr!("controllers.no_gamepad"), |port| tr!("controllers.driving_port", port = port));
        assert_eq!(labels(0), [tr!("controllers.any_free_now", name = "X Pad").as_str(), none, "X Pad #1", "P Pad", &format!("X Pad #2{}", driving('B'))]);
        assert_eq!(labels(1), [tr!("controllers.any_free"), none, &format!("X Pad #1{}", driving('A')), "P Pad", "X Pad #2"]);
        assert_eq!(labels(2)[5], tr!("common.not_plugged_in", name = "Old Pad"));
        assert_eq!(labels(3)[5], tr!("common.not_plugged_in", name = tr!("controllers.gamepad_chosen")));
        let c = gamepad_choices(1, &v);
        assert_eq!((&c[0].1, &c[1].1, &c[4].1, c[4].2.as_str()), (&Want::Auto, &Want::None, &Want::This(pad("x", 1)), "X Pad"));
        assert_eq!(gamepad_choices(2, &v)[5].1, Want::This(pad("gone", 0)));
    }

    /// The Controllers window draws, with and without a console, asking nothing of the
    /// window without input; its rows are there for each port.
    #[test]
    fn the_controllers_window_draws() {
        let (mut ui, _) = Ui::new(None);
        let mut o = Options::no_disc("ref");
        o.ports[2] = crate::options::Port { pad: true, vmu: crate::options::Vmu::Card("/nowhere/c.vmu".into()) };
        let state = State::Idle;
        let mut size = |controllers: bool, running: Option<&Options>, pressed| {
            let mut menu = Menu::new(&o, true);
            menu.controllers = controllers;
            let v = View { pressed, ..view(&state, running) };
            ui.frame([1280.0, 900.0], [1.0, 1.0], &mut menu, &v);
            let (overlay, actions) = ui.frame([1280.0, 900.0], [1.0, 1.0], &mut menu, &v);
            assert!(actions.is_empty());
            assert!(menu.controllers == controllers);
            overlay.indices.len()
        };
        let (closed, open) = (size(false, Some(&o), [false; PORTS]), size(true, Some(&o), [false; PORTS]));
        assert!(open > closed + 1000, "{open} {closed}");
        // A port's light on: a filled circle in place of a ring, so other triangles.
        assert_ne!(size(true, Some(&o), [true, false, false, false]), open);
        // With no console: "No console is running." in place of "Same as the console's.",
        // and no button to go back to its settings.
        assert_ne!(size(true, None, [false; PORTS]), open);
    }

    /// The Mapping window's sources: the keyboard, each model plugged in once, and models
    /// with a mapping kept (or shown) that are not plugged in.
    #[test]
    fn the_mappings_there_are_to_show() {
        let pad = |guid: &str, nth| PadId { guid: guid.into(), nth };
        let state = State::Idle;
        let gamepads = [(pad("x", 0), "X Pad".to_string()), (pad("p", 0), "P Pad".to_string()), (pad("x", 1), "X Pad".to_string())];
        let mut maps = Maps::default();
        maps.bind_pad("old", "Old Pad", Control::A, crate::gui::bind::PadInput::Button(9));
        maps.bind_pad("p", "P Pad", Control::A, crate::gui::bind::PadInput::Button(9));
        maps.bind_pad("anon", "", Control::A, crate::gui::bind::PadInput::Button(9));
        maps.bind_key(Control::B, 44);
        let v = View { gamepads: &gamepads, maps: &maps, ..view(&state, None) };
        let s = |now: Option<&str>| map_sources(&v, &now.map(String::from)).into_iter().map(|(g, l)| (g.unwrap_or_default(), l)).collect::<Vec<_>>();
        let t = |g: &str, l: &str| (g.to_string(), l.to_string());
        let away = |name: &str| tr!("common.not_plugged_in", name = name);
        assert_eq!(s(None), [t("", tr!("mapping.keyboard")), t("x", "X Pad"), t("p", "P Pad"), t("anon", &away(tr!("mapping.a_gamepad"))), t("old", &away("Old Pad"))]);
        assert_eq!(s(Some("x")).len(), 5);
        assert_eq!(s(Some("new"))[5], t("new", &away(tr!("mapping.a_gamepad"))));
        // What works a control, in words.
        assert_eq!(bound(&maps, &None, Control::B), Some("Space".into()));
        assert_eq!(bound(&maps, &None, Control::A), Some("Z".into()));
        assert_eq!(bound(&maps, &Some("p".into()), Control::A), Some(tr!("buttons.left_shoulder").into()));
        assert_eq!(bound(&maps, &Some("x".into()), Control::StickUp), Some(tr!("axes.left_y_minus").into()));
        maps.keyboard.0[Control::A as usize] = None;
        assert_eq!(bound(&maps, &None, Control::A), None);
    }

    /// The Mapping window draws for the keyboard and for a gamepad, asks nothing without
    /// input, and shows the control it waits for.
    #[test]
    fn the_mapping_window_draws() {
        let (mut ui, _) = Ui::new(None);
        let o = Options::no_disc("ref");
        let state = State::Idle;
        let gamepads = [(PadId { guid: "x".into(), nth: 0 }, "X Pad".to_string())];
        let mut size = |source: Option<&str>, capture: Option<Capture>, plugged: bool| {
            let mut menu = Menu::new(&o, true);
            (menu.mapping, menu.map_source, menu.capture) = (true, source.map(String::from), capture);
            let v = View { gamepads: if plugged { &gamepads } else { &[] }, ..view(&state, Some(&o)) };
            ui.frame([1280.0, 900.0], [1.0, 1.0], &mut menu, &v);
            let (overlay, actions) = ui.frame([1280.0, 900.0], [1.0, 1.0], &mut menu, &v);
            assert!(actions.is_empty());
            assert!(menu.mapping && menu.capture == capture);
            overlay.indices.len()
        };
        let keyboard = size(None, None, true);
        assert!(keyboard > 3000, "{keyboard}");
        // A gamepad's has other words and a slider.
        assert_ne!(size(Some("x"), None, true), keyboard);
        // Waiting for a key for A: its line says so in place of "Z".
        let waiting = size(None, Some(Capture { control: Control::A, all: false }), true);
        assert_eq!(waiting, keyboard + (tr!("mapping.press_key").replace(' ', "").len() - 1) * 6);
        // Not plugged in: a line says to plug it in.
        assert!(size(Some("x"), None, false) > size(Some("x"), None, true));
    }

    /// A frame: the menu bar is drawn, all its triangles index vertices there are, and
    /// nothing is asked of the window without input.
    #[test]
    fn a_frame_draws_the_menu() {
        let (mut ui, atlas) = Ui::new(None);
        assert_eq!(atlas.rgba.len(), (atlas.width * atlas.height * 4) as usize);
        let o = Options::no_disc("ref");
        let mut menu = Menu::new(&o, false);
        let state = State::Idle;
        let (overlay, actions) = ui.frame([960.0, 720.0], [1.0, 1.0], &mut menu, &view(&state, None));
        assert!(actions.is_empty());
        assert!(!overlay.draws.is_empty());
        for d in &overlay.draws {
            for &i in &overlay.indices[d.first as usize..(d.first + d.count) as usize] {
                assert!(((d.base + i as i32) as usize) < overlay.vertices.len());
            }
        }
        // Once laid out (a window sizes itself in its first frame), the same state gives the
        // same triangles, so an unchanged menu is not drawn again.
        let (settled, _) = ui.frame([960.0, 720.0], [1.0, 1.0], &mut menu, &view(&state, None));
        let (again, _) = ui.frame([960.0, 720.0], [1.0, 1.0], &mut menu, &view(&state, None));
        assert_eq!(settled, again);
        // The settings window is open (nothing is running): more than the bar alone.
        menu.settings = false;
        let (bar, _) = ui.frame([960.0, 720.0], [1.0, 1.0], &mut menu, &view(&state, None));
        assert!(bar.indices.len() < settled.indices.len());
    }

    /// A direct recording's controls draw in every state of the encoder search, and only
    /// with encoders found are the encoder, codec, quality and scale shown.
    #[test]
    fn direct_recording_controls() {
        let (mut ui, _) = Ui::new(None);
        let o = Options::no_disc("ref");
        let mut menu = Menu::new(&o, false);
        menu.form.record = true;
        menu.form.video_mode = 2;
        let state = State::Idle;
        let found = Ok(vec!["h264_vaapi:/dev/dri/renderD128".to_string(), "av1_qsv".to_string()]);
        let none = Ok(vec![]);
        let failed = Err("running ffmpeg: not found".to_string());
        let mut sizes = Vec::new();
        for encoders in [None, Some(&failed), Some(&none), Some(&found)] {
            let v = View { encoders, ..view(&state, None) };
            // The first frame lays the window out.
            ui.frame([960.0, 720.0], [1.0, 1.0], &mut menu, &v);
            let (overlay, actions) = ui.frame([960.0, 720.0], [1.0, 1.0], &mut menu, &v);
            assert!(actions.is_empty());
            sizes.push(overlay.indices.len());
        }
        assert!(sizes[3] > sizes[2] && sizes[3] > sizes[0], "{sizes:?}");
    }

    /// Clicking the menu bar's "Console" and then its "Pause" asks for a pause.
    #[test]
    fn clicking_pause() {
        let (mut ui, _) = Ui::new(None);
        let o = Options::no_disc("ref");
        let mut menu = Menu::new(&o, true);
        let state = State::Running { paused: false, speed: 1.0, host: 1.0 };
        let v = view(&state, Some(&o));
        let mut frame = |ui: &mut Ui, at: Option<[f32; 2]>, down: bool| {
            if let Some(p) = at {
                ui.with(|c| c.io_mut().add_mouse_pos_event(p));
            }
            ui.with(|c| c.io_mut().add_mouse_button_event(MouseButton::Left, down));
            ui.frame([960.0, 720.0], [1.0, 1.0], &mut menu, &v).1
        };
        // "Console" is the bar's first item; "Pause" the second in its menu, past a separator.
        frame(&mut ui, Some([20.0, 8.0]), false);
        frame(&mut ui, None, true);
        frame(&mut ui, None, false);
        frame(&mut ui, Some([30.0, 53.0]), false);
        let mut got = frame(&mut ui, None, true);
        got.extend(frame(&mut ui, None, false));
        assert_eq!(got, [Action::Pause(true)]);
    }
}
